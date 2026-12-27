//! Atomic 7-step ct execution, post-action verification, and wait_for polling on ComputerUseEngine.

use super::*;

impl ComputerUseEngine {
    // ========================================================================
    // Tool 5: act — Strict 7-Step Closed-Loop Pipeline
    // ========================================================================

    pub async fn act(&self, params: ActParams) -> Result<ActionResult, AcuError> {
        let _guard = self.op_lock.lock().await;

        if params.action_id.trim().is_empty() {
            return Err(AcuError::new(
                ErrorCode::InternalError,
                "`action_id` is required and must be a non-empty unique idempotency key.",
            ));
        }

        // STEP 1A: Idempotency check BEFORE any side effect (never re-execute!).
        if let Some(cached) = self
            .idempotency
            .lock()
            .unwrap()
            .get(&params.session_id, &params.action_id)
        {
            return Ok(cached);
        }

        // STEP 1B: Session runnable & state_id freshness.
        let (target_identity, mode, observed, cdp_adapter, mut cancel_rx) = {
            let guard = self.session.lock().unwrap();
            let active = guard.as_ref().ok_or_else(|| {
                AcuError::new(ErrorCode::SessionNotFound, "Active session not found.")
            })?;
            if active.state.session_id != params.session_id {
                return Err(AcuError::new(
                    ErrorCode::SessionNotFound,
                    "Session ID does not match the active session.",
                ));
            }
            if let Err(err) = active.state.ensure_runnable() {
                let res = ActionResult::blocked(
                    &params.action_id,
                    err.code(),
                    HighImpactKind::None,
                    err.message(),
                );
                return Ok(res);
            }
            let obs = match active.state.validate_state_id(&params.state_id) {
                Ok(o) => o.clone(),
                Err(err) => {
                    return Ok(ActionResult::stale(&params.action_id, err.message()));
                }
            };
            (
                active.state.target_identity.clone(),
                active.state.mode,
                obs,
                active.cdp_adapter.clone(),
                active.cancel_tx.subscribe(),
            )
        };

        // STEP 1C: Live target liveness, WindowIdentity, and geometry check.
        let live_window = match self.backend.inspect_window(&target_identity) {
            Ok(w) => w,
            Err(err) => {
                let res = ActionResult::stale(
                    &params.action_id,
                    format!("Target window changed or closed: {}", err.message()),
                );
                return Ok(res);
            }
        };
        if live_window.identity != target_identity {
            return Ok(ActionResult::stale(
                &params.action_id,
                "Target window identity (HWND/PID/creation_time) changed before execution.",
            ));
        }
        if bounds_drifted(observed.window.bounds, live_window.bounds) {
            if !live_window.bounds.is_empty() {
                let sync_cursor = VirtualCursorState {
                    session_id: Some(params.session_id.clone()),
                    target_window: Some(target_identity.clone()),
                    target_element_id: None,
                    target_bbox: Some(live_window.bounds),
                    position: live_window.bounds.center(),
                    phase: CursorPhase::Idle,
                    visibility: VirtualCursorState::resolve_visibility(live_window.occlusion, true),
                    mode,
                    occlusion: live_window.occlusion,
                    action_label: Some("窗口尺寸已更新".into()),
                    pause_reason: None,
                };
                let _ = self.overlay.update_state(sync_cursor, 0);
            }
            return Ok(ActionResult::stale(
                &params.action_id,
                "Target window moved or resized since `observe`. Call `observe` to refresh state_id.",
            ));
        }

        // STEP 2: Locate target from observed snapshot / adapters.
        let located = match self
            .locate_target(
                &live_window,
                &observed.elements,
                &params.target,
                cdp_adapter.as_ref(),
            )
            .await?
        {
            Some(loc) => loc,
            None => {
                let res = ActionResult {
                    action_id: params.action_id.clone(),
                    status: OutcomeStatus::Failed,
                    tier_used: None,
                    replayed_from_idempotency_cache: false,
                    isolation_preserved: true,
                    new_state_id: None,
                    high_impact: HighImpactKind::None,
                    retry_safe: true,
                    message: format!("Target element could not be located: {:?}", params.target),
                    error_code: Some(ErrorCode::ElementNotFound),
                    post_observation_summary: None,
                };
                self.record_idempotency(&params.session_id, &params.action_id, &res);
                return Ok(res);
            }
        };

        // STEP 3: Decide via PolicyEngine (NEVER trust model's high_impact_confirmed!).
        let has_cdp = cdp_adapter.is_some();
        let decision = {
            let policy = self.policy.read().unwrap();
            policy.decide(
                mode,
                &live_window,
                located.element.as_ref(),
                &params.action,
                has_cdp,
            )
        };

        let mut auto_probe_candidate: Option<(String, UiRole, UiPattern)> = None;

        let (selected_tier, high_impact) = match decision {
            PolicyDecision::Proceed { tier, high_impact } => (tier, high_impact),
            PolicyDecision::RequiresForeground { reason } => {
                let msg = format!(
                    "{reason} Available modes: independent (active), foreground_collaboration (requires explicit local user consent via system tray)."
                );
                let res = ActionResult::blocked(
                    &params.action_id,
                    ErrorCode::RequiresForeground,
                    HighImpactKind::None,
                    msg,
                );
                self.record_idempotency(&params.session_id, &params.action_id, &res);
                return Ok(res);
            }
            PolicyDecision::Unsupported { code, reason } => {
                let maybe_probe = if code == ErrorCode::UnverifiedControlCapability
                    && mode == ControlMode::Independent
                    && self.auto_probe_enabled.load(Ordering::Acquire)
                {
                    if let (Some(el), Some(req_pat)) = (
                        located.element.as_ref(),
                        params.action.required_uia_pattern(),
                    ) {
                        let eff_pat = if el.supported_patterns.contains(&req_pat) {
                            Some(req_pat)
                        } else if matches!(params.action, ActionKind::Select { .. })
                            && el.supported_patterns.contains(&UiPattern::ExpandCollapse)
                        {
                            Some(UiPattern::ExpandCollapse)
                        } else {
                            None
                        };
                        let is_safe_kind = !el.is_password
                            && classify_high_impact(Some(el), &params.action)
                                == HighImpactKind::None;
                        if let Some(pat) = eff_pat.filter(|_| is_safe_kind) {
                            let eligible = self.policy.read().unwrap().allowlist.can_auto_probe(
                                &live_window.process_name,
                                live_window.app_version.as_deref(),
                                el.role,
                                pat,
                            );
                            if eligible {
                                Some((live_window.process_name.clone(), el.role, pat))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                if let Some((proc_name, role, pat)) = maybe_probe {
                    info!(
                        process = %proc_name,
                        ?role,
                        pattern = ?pat,
                        "Safe Auto-Probe enabled for unverified control; executing single isolated UIA trial"
                    );
                    auto_probe_candidate = Some((proc_name, role, pat));
                    (ActionTier::UiaPattern, HighImpactKind::None)
                } else {
                    let res = ActionResult::blocked(
                        &params.action_id,
                        code,
                        HighImpactKind::None,
                        reason,
                    );
                    self.record_idempotency(&params.session_id, &params.action_id, &res);
                    return Ok(res);
                }
            }
            PolicyDecision::RequiresUserConfirmation {
                tier,
                high_impact,
                summary,
            } => {
                // Independent local user confirmation out-of-band (NEVER trust params.high_impact_confirmed!)
                let confirmed = self
                    .backend
                    .request_local_high_impact_confirmation(&summary)
                    .await
                    .unwrap_or(false);
                if !confirmed {
                    let _ = self
                        .overlay
                        .trigger_feedback(CursorPhase::Failed, Some("已拒绝高风险操作".into()));
                    let res = ActionResult::blocked(
                        &params.action_id,
                        ErrorCode::HighImpactDenied,
                        high_impact,
                        format!("High-impact action denied by local user: {summary}"),
                    );
                    self.record_idempotency(&params.session_id, &params.action_id, &res);
                    return Ok(res);
                }
                (tier, high_impact)
            }
        };

        // STEP 4: Present (animate AI cursor / occluded "后台" preview / API edge-dock)
        //         + MANDATORY TOCTOU re-verify AFTER animation completes!
        let short_label = params
            .label
            .as_deref()
            .or(params.intent.as_deref())
            .map(|s| sanitize_untrusted_text(s, 48))
            .unwrap_or_else(|| params.action.short_label().to_string());

        let has_spatial = !located.target_bbox.is_empty()
            && !(selected_tier == ActionTier::AppApiOrCdp
                && located.target_bbox.width() == 0
                && located.target_bbox.height() == 0);
        let visibility = VirtualCursorState::resolve_visibility(live_window.occlusion, has_spatial);

        if visibility == CursorVisibility::BackgroundPreview {
            self.update_occluded_preview(
                &target_identity,
                &observed.elements,
                Some(located.target_bbox),
                located.target_point,
                Some(&short_label),
            )
            .await;
        } else {
            let _ = self.overlay.update_background_preview(None);
        }

        let present_state = VirtualCursorState {
            session_id: Some(params.session_id.clone()),
            target_window: Some(target_identity.clone()),
            target_element_id: located.element.as_ref().map(|e| e.element_id.clone()),
            target_bbox: Some(located.target_bbox),
            position: located.target_point,
            phase: CursorPhase::Moving,
            visibility,
            mode,
            occlusion: live_window.occlusion,
            action_label: Some(match visibility {
                CursorVisibility::BackgroundPreview => format!("后台 · {short_label}"),
                CursorVisibility::DockedEdge => format!("API · {short_label}"),
                _ => {
                    if mode.allows_foreground_input() {
                        format!("接管中 · {short_label}")
                    } else {
                        format!("AI · {short_label}")
                    }
                }
            }),
            pause_reason: None,
        };
        if let Some(ref el) = located.element {
            let mut guard = self.session.lock().unwrap();
            if let Some(active) = guard.as_mut() {
                if active.state.session_id == params.session_id {
                    active.last_highlighted_element_id = Some(el.element_id.clone());
                }
            }
        }

        let anim_start = Instant::now();
        let overlay_clone = Arc::clone(&self.overlay);
        let anim_ms = self.effective_animate_ms();
        let _ =
            tokio::task::spawn_blocking(move || overlay_clone.update_state(present_state, anim_ms))
                .await;

        let remaining = Duration::from_millis(anim_ms as u64).saturating_sub(anim_start.elapsed());
        if !remaining.is_zero() {
            let sleep_fut = tokio::time::sleep(remaining);
            tokio::select! {
                _ = sleep_fut => {}
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        let res = ActionResult::blocked(
                            &params.action_id,
                            ErrorCode::SessionPaused,
                            high_impact,
                            "Action aborted during cursor animation due to local pause/emergency stop.",
                        );
                        self.record_idempotency(&params.session_id, &params.action_id, &res);
                        return Ok(res);
                    }
                }
            }
        }

        // POST-ANIMATION TOCTOU RE-VERIFICATION (before executing any real action!)
        if let Err(err) = self.check_session_runnable(&params.session_id) {
            let res =
                ActionResult::blocked(&params.action_id, err.code(), high_impact, err.message());
            self.record_idempotency(&params.session_id, &params.action_id, &res);
            return Ok(res);
        }
        let post_anim_window = match self.backend.inspect_window(&target_identity) {
            Ok(w) => w,
            Err(err) => {
                let _ = self
                    .overlay
                    .trigger_feedback(CursorPhase::Failed, Some("窗口已变化".into()));
                return Ok(ActionResult::stale(
                    &params.action_id,
                    format!("Post-animation TOCTOU check failed: {}", err.message()),
                ));
            }
        };
        if post_anim_window.identity != target_identity
            || bounds_drifted(live_window.bounds, post_anim_window.bounds)
            || post_anim_window.is_minimized
            || post_anim_window.occlusion == WindowOcclusion::MinimizedOrCloaked
        {
            let _ = self
                .overlay
                .trigger_feedback(CursorPhase::Failed, Some("目标已移动".into()));
            return Ok(ActionResult::stale(
                &params.action_id,
                "Post-animation TOCTOU check detected window move/resize/minimize/identity change. Aborted before Act; call `observe` to refresh.",
            ));
        }

        // STEP 5: Capture pre-action IsolationSnapshot, execute single atomic action,
        //         capture post-action IsolationSnapshot & enforce Independent Mode invariant!
        let acting_phase = match (&params.action, selected_tier) {
            (_, ActionTier::AppApiOrCdp) => CursorPhase::ApiOperating,
            (ActionKind::SetValue { .. }, _) => CursorPhase::Typing,
            _ => CursorPhase::Clicking,
        };
        let _ = self
            .overlay
            .trigger_feedback(acting_phase, Some(short_label.clone()));

        let pre_exec_iso = self.backend.snapshot_isolation(&target_identity)?;

        // In explicitly authorized Foreground Collaboration Mode, ensure the approved target window
        // is actually in the foreground before injecting real mouse/keyboard input so clicks never
        // land on an overlapping window.
        if mode.allows_foreground_input()
            && selected_tier == ActionTier::ForegroundCoords
            && !post_anim_window.is_foreground
        {
            acu_windows_desktop::bring_window_to_foreground(target_identity.hwnd);
            tokio::time::sleep(Duration::from_millis(60)).await;
        }

        let exec_target = LocatedTarget {
            recommended_tier: selected_tier,
            ..located.clone()
        };
        let exec_outcome = self
            .dispatch_action(
                &post_anim_window,
                &exec_target,
                &params.action,
                mode,
                selected_tier,
                cdp_adapter.as_ref(),
            )
            .await;

        let post_exec_iso = self.backend.snapshot_isolation(&target_identity)?;

        // Enforce strict Independent Mode isolation invariant!
        if mode == ControlMode::Independent {
            if let Err(iso_err) = self
                .backend
                .verify_isolation_preserved(&pre_exec_iso, &post_exec_iso)
            {
                warn!(
                    process = %post_anim_window.process_name,
                    error = %iso_err.message(),
                    "Independent mode isolation violation detected! Tainting capability and pausing session."
                );
                // Immediately taint (app, role, pattern) in CapabilityAllowlist!
                if let (Some(el), Some(pat)) = (
                    located.element.as_ref(),
                    params.action.required_uia_pattern(),
                ) {
                    let eff_pat = if el.supported_patterns.contains(&pat) {
                        pat
                    } else if matches!(params.action, ActionKind::Select { .. })
                        && el.supported_patterns.contains(&UiPattern::ExpandCollapse)
                    {
                        UiPattern::ExpandCollapse
                    } else {
                        pat
                    };
                    self.policy.write().unwrap().allowlist.taint(
                        &post_anim_window.process_name,
                        el.role,
                        eff_pat,
                    );
                }

                // Immediately pause session!
                {
                    let mut guard = self.session.lock().unwrap();
                    if let Some(active) = guard.as_mut() {
                        active
                            .state
                            .pause(format!("Isolation violated: {}", iso_err.message()));
                    }
                }
                let _ = self
                    .overlay
                    .trigger_feedback(CursorPhase::Paused, Some("已暂停: 隔离违规".into()));

                let res = ActionResult {
                    action_id: params.action_id.clone(),
                    status: OutcomeStatus::Failed,
                    tier_used: Some(selected_tier),
                    replayed_from_idempotency_cache: false,
                    isolation_preserved: false,
                    new_state_id: None,
                    high_impact,
                    retry_safe: false,
                    message: format!(
                        "Independent Mode isolation violated ({}). Capability tainted and session paused.",
                        iso_err.message()
                    ),
                    error_code: Some(ErrorCode::IsolationViolated),
                    post_observation_summary: None,
                };
                self.record_idempotency(&params.session_id, &params.action_id, &res);
                return Ok(res);
            }
        }

        let (adapter_status, exec_detail) = match exec_outcome {
            Ok(pair) => pair,
            Err(err) => {
                let _ = self
                    .overlay
                    .trigger_feedback(CursorPhase::Failed, Some("执行失败".into()));
                let res = ActionResult {
                    action_id: params.action_id.clone(),
                    status: OutcomeStatus::Failed,
                    tier_used: Some(selected_tier),
                    replayed_from_idempotency_cache: false,
                    isolation_preserved: true,
                    new_state_id: None,
                    high_impact,
                    retry_safe: OutcomeStatus::Failed.is_retry_safe(high_impact),
                    message: err.message().to_string(),
                    error_code: Some(err.code()),
                    post_observation_summary: None,
                };
                self.record_idempotency(&params.session_id, &params.action_id, &res);
                return Ok(res);
            }
        };

        // If this action ran as a Safe Auto-Probe trial and PASSED isolation verification cleanly,
        // ask the user out-of-band whether to permanently save this capability to `allowlist.json`.
        if let Some((proc_name, role, pattern)) = auto_probe_candidate {
            let prompt = match acu_overlay::i18n::UiLocale::system() {
                acu_overlay::i18n::UiLocale::ZhHans => format!(
                    "独立模式安全试探成功（零焦点抢占）：是否将 '{}' 的控件能力 ({:?}, {:?}) 永久加入白名单 allowlist.json？",
                    proc_name, role, pattern
                ),
                acu_overlay::i18n::UiLocale::ZhHant => format!(
                    "獨立模式安全試探成功（零焦點搶占）：是否將 '{}' 的控制項能力 ({:?}, {:?}) 永久加入白名單 allowlist.json？",
                    proc_name, role, pattern
                ),
                _ => format!(
                    "Safe Auto-Probe succeeded with zero focus steal: permanently add '{}' ({:?}, {:?}) to allowlist.json?",
                    proc_name, role, pattern
                ),
            };
            let approved = self
                .backend
                .request_local_high_impact_confirmation(&prompt)
                .await
                .unwrap_or(false);
            if approved {
                let key = CapabilityKey::new(proc_name.clone(), "*", role, pattern);
                self.policy.write().unwrap().allowlist.allow(key.clone());
                if let Some(ref path) = self.allowlist_path {
                    let existing = std::fs::read_to_string(path).unwrap_or_default();
                    match CapabilityAllowlist::append_allowed_key_to_json(&existing, key) {
                        Ok(updated_json) => {
                            if let Some(parent) = path.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            if let Err(err) = std::fs::write(path, updated_json) {
                                warn!(
                                    path = %path.display(),
                                    %err,
                                    "Failed persisting auto-probed capability to allowlist.json"
                                );
                            } else {
                                info!(
                                    path = %path.display(),
                                    process = %proc_name,
                                    ?role,
                                    ?pattern,
                                    "Persisted auto-probed capability to allowlist.json"
                                );
                            }
                        }
                        Err(err) => {
                            warn!(
                                path = %path.display(),
                                %err,
                                "Failed updating allowlist.json after auto-probe approval"
                            );
                        }
                    }
                }
            }
        }

        // STEP 6: Post-action verification (UIA/DOM readback with bounded timeout).
        let (final_status, new_state_id, post_summary) = self
            .verify_post_action(
                &params.session_id,
                &target_identity,
                &located,
                &params.action,
                params.verify.as_ref(),
                adapter_status,
                cdp_adapter.as_ref(),
                &mut cancel_rx,
            )
            .await;

        let feedback_phase = match final_status {
            OutcomeStatus::Verified => CursorPhase::Verified,
            OutcomeStatus::Blocked | OutcomeStatus::Failed | OutcomeStatus::UnknownOutcome => {
                CursorPhase::Failed
            }
            OutcomeStatus::StaleState => CursorPhase::Idle,
        };
        let feedback_label = match final_status {
            OutcomeStatus::Verified => Some(format!("✓ {short_label}")),
            OutcomeStatus::UnknownOutcome => Some("结果未知 — 请先 observe".into()),
            _ => Some(format!("! {short_label}")),
        };
        let _ = self
            .overlay
            .trigger_feedback(feedback_phase, feedback_label);

        // STEP 7: Record result in IdempotencyStore & compute strict retry_safe flag.
        let retry_safe = final_status.is_retry_safe(high_impact);
        let message = match final_status {
            OutcomeStatus::Verified => format!("Action verified: {exec_detail}"),
            OutcomeStatus::UnknownOutcome => format!(
                "Action dispatched ({exec_detail}), but post-action verification timed out or remained ambiguous. NEVER auto-retry without calling `observe` first!"
            ),
            OutcomeStatus::Failed => format!("Action failed verification: {exec_detail}"),
            OutcomeStatus::Blocked => format!("Action blocked: {exec_detail}"),
            OutcomeStatus::StaleState => format!("State became stale: {exec_detail}"),
        };

        let result = ActionResult {
            action_id: params.action_id.clone(),
            status: final_status,
            tier_used: Some(selected_tier),
            replayed_from_idempotency_cache: false,
            isolation_preserved: true,
            new_state_id,
            high_impact,
            retry_safe,
            message,
            error_code: None,
            post_observation_summary: post_summary,
        };

        self.record_idempotency(&params.session_id, &params.action_id, &result);
        Ok(result)
    }

    // ========================================================================
    // Tool 6: wait_for
    // ========================================================================

    pub async fn wait_for(&self, params: WaitForParams) -> Result<WaitForOutput, AcuError> {
        let (target_identity, mut cancel_rx, initial_state_id, cdp_adapter) = {
            let guard = self.session.lock().unwrap();
            let active = guard.as_ref().ok_or_else(|| {
                AcuError::new(ErrorCode::SessionNotFound, "Active session not found.")
            })?;
            if active.state.session_id != params.session_id {
                return Err(AcuError::new(
                    ErrorCode::SessionNotFound,
                    "Session ID mismatch.",
                ));
            }
            active.state.ensure_runnable()?;
            (
                active.state.target_identity.clone(),
                active.cancel_tx.subscribe(),
                active
                    .state
                    .latest_observation
                    .as_ref()
                    .map(|o| o.state_id.clone()),
                active.cdp_adapter.clone(),
            )
        };

        let timeout = Duration::from_millis(params.timeout_ms.clamp(100, 30_000));
        let poll_interval = Duration::from_millis(params.poll_interval_ms.clamp(50, 1000));
        let start = Instant::now();

        let mut initial_fingerprint: Option<String> = None;

        loop {
            if *cancel_rx.borrow() || self.emergency_latched.load(Ordering::SeqCst) {
                return Ok(WaitForOutput {
                    matched: false,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    state_id: initial_state_id.unwrap_or_default(),
                    matched_element: None,
                    cancelled_reason: Some(
                        "Cancelled due to pause, stop, or emergency stop.".into(),
                    ),
                    window_title: String::new(),
                });
            }

            let mut live_win = self.backend.inspect_window(&target_identity)?;
            live_win.title = sanitize_untrusted_text(&live_win.title, 256);
            let mut elements = self
                .collect_elements(&live_win, 6, cdp_adapter.as_ref())
                .await?;
            for el in &mut elements {
                enforce_password_redaction(el);
            }

            let matched_el = if let Some(ref loc) = params.target {
                self.locate_target(&live_win, &elements, loc, cdp_adapter.as_ref())
                    .await?
                    .and_then(|lt| lt.element)
            } else {
                None
            };

            let satisfied = match params.condition {
                WaitCondition::Exists => matched_el.is_some(),
                WaitCondition::Gone => matched_el.is_none(),
                WaitCondition::Enabled => matched_el.as_ref().is_some_and(|e| e.enabled),
                WaitCondition::Checked => matched_el.as_ref().is_some_and(|e| {
                    e.state_flags
                        .iter()
                        .any(|f| f.eq_ignore_ascii_case("checked"))
                }),
                WaitCondition::Unchecked => matched_el.as_ref().is_some_and(|e| {
                    e.state_flags
                        .iter()
                        .any(|f| f.eq_ignore_ascii_case("unchecked"))
                        || !e
                            .state_flags
                            .iter()
                            .any(|f| f.eq_ignore_ascii_case("checked"))
                }),
                WaitCondition::WindowTitleContains => {
                    let needle = params.text.as_deref().unwrap_or("").to_lowercase();
                    !needle.is_empty() && live_win.title.to_lowercase().contains(&needle)
                }
                WaitCondition::TextContains => {
                    let needle = params.text.as_deref().unwrap_or("").to_lowercase();
                    if needle.is_empty() {
                        false
                    } else if let Some(ref el) = matched_el {
                        element_contains_text(el, &needle)
                    } else {
                        elements.iter().any(|el| element_contains_text(el, &needle))
                    }
                }
                WaitCondition::ValueEquals => {
                    let expected = params.text.as_deref().unwrap_or("");
                    matched_el.as_ref().is_some_and(|el| {
                        el.value_preview.as_deref() == Some(expected) || el.name == expected
                    })
                }
                WaitCondition::StateChanged => {
                    let fp = compute_elements_fingerprint(&live_win.title, &elements);
                    match initial_fingerprint {
                        None => {
                            initial_fingerprint = Some(fp);
                            false
                        }
                        Some(ref first) => first != &fp,
                    }
                }
            };

            let state_id = {
                let mut guard = self.session.lock().unwrap();
                if let Some(active) = guard.as_mut() {
                    if active.state.session_id == params.session_id {
                        active
                            .state
                            .record_observation(live_win.clone(), elements.clone(), None)
                            .unwrap_or_default()
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                }
            };

            if satisfied {
                return Ok(WaitForOutput {
                    matched: true,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    state_id,
                    matched_element: matched_el,
                    cancelled_reason: None,
                    window_title: live_win.title,
                });
            }

            if start.elapsed() >= timeout {
                return Ok(WaitForOutput {
                    matched: false,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    state_id,
                    matched_element: matched_el,
                    cancelled_reason: None,
                    window_title: live_win.title,
                });
            }

            let remaining = timeout.saturating_sub(start.elapsed());
            let step = poll_interval.min(remaining);
            tokio::select! {
                _ = tokio::time::sleep(step) => {}
                _ = cancel_rx.changed() => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn verify_post_action(
        &self,
        session_id: &str,
        identity: &WindowIdentity,
        located: &LocatedTarget,
        action: &ActionKind,
        expectation: Option<&VerificationExpectation>,
        adapter_status: OutcomeStatus,
        cdp_adapter: Option<&Arc<dyn CdpSessionAdapter>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> (OutcomeStatus, Option<String>, Option<String>) {
        let timeout_ms = expectation
            .and_then(|e| e.timeout_ms)
            .unwrap_or(1500)
            .clamp(100, 10_000);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);

        // If caller specified an explicit VerificationExpectation, poll until matched or timeout.
        if let Some(exp) = expectation {
            loop {
                if *cancel_rx.borrow() || self.emergency_latched.load(Ordering::SeqCst) {
                    return (
                        OutcomeStatus::UnknownOutcome,
                        None,
                        Some("Verification interrupted by local stop/pause.".into()),
                    );
                }

                if let Ok(mut live_win) = self.backend.inspect_window(identity) {
                    live_win.title = sanitize_untrusted_text(&live_win.title, 256);
                    if let Ok(mut elements) = self.collect_elements(&live_win, 6, cdp_adapter).await
                    {
                        for el in &mut elements {
                            enforce_password_redaction(el);
                        }
                        let matched = self
                            .check_expectation(&live_win, &elements, exp, cdp_adapter)
                            .await;
                        if matched {
                            let new_sid =
                                self.save_refreshed_observation(session_id, live_win, elements);
                            return (
                                OutcomeStatus::Verified,
                                new_sid,
                                Some("Post-action expectation matched.".into()),
                            );
                        }
                    }
                }

                if Instant::now() >= deadline {
                    return (
                        OutcomeStatus::UnknownOutcome,
                        None,
                        Some(format!(
                            "Verification timed out after {timeout_ms}ms without observing expected state."
                        )),
                    );
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(80)) => {}
                    _ = cancel_rx.changed() => {}
                }
            }
        }

        // No explicit VerificationExpectation: perform a fast single readback to refresh state_id
        // and confirm SetValue / Toggle readback when applicable.
        if let Ok(mut live_win) = self.backend.inspect_window(identity) {
            live_win.title = sanitize_untrusted_text(&live_win.title, 256);
            if let Ok(mut elements) = self.collect_elements(&live_win, 6, cdp_adapter).await {
                for el in &mut elements {
                    enforce_password_redaction(el);
                }
                let mut summary = None;
                let mut status = adapter_status;

                if let Some(ref orig_el) = located.element {
                    if let Some(refreshed) =
                        elements.iter().find(|e| e.element_id == orig_el.element_id)
                    {
                        match action {
                            ActionKind::SetValue { text } => {
                                if refreshed.value_preview.as_deref() == Some(text.as_str()) {
                                    status = OutcomeStatus::Verified;
                                    summary = Some(format!(
                                        "Readback confirmed value on '{}'",
                                        refreshed.name
                                    ));
                                }
                            }
                            ActionKind::Toggle { desired_state } => {
                                let is_checked = refreshed
                                    .state_flags
                                    .iter()
                                    .any(|f| f.eq_ignore_ascii_case("checked"));
                                if desired_state.is_none() || *desired_state == Some(is_checked) {
                                    status = OutcomeStatus::Verified;
                                    summary = Some(format!(
                                        "Readback confirmed toggle={} on '{}'",
                                        is_checked, refreshed.name
                                    ));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                let new_sid = self.save_refreshed_observation(session_id, live_win, elements);
                return (status, new_sid, summary);
            }
        }

        (adapter_status, None, None)
    }

    async fn check_expectation(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        exp: &VerificationExpectation,
        cdp_adapter: Option<&Arc<dyn CdpSessionAdapter>>,
    ) -> bool {
        let target_el = if let Some(ref loc) = exp.target {
            self.locate_target(window, elements, loc, cdp_adapter)
                .await
                .ok()
                .flatten()
                .and_then(|t| t.element)
        } else {
            None
        };

        if let Some(ref needle) = exp.expect_text_contains {
            let needle_lc = needle.to_lowercase();
            let text_ok = if let Some(ref el) = target_el {
                element_contains_text(el, &needle_lc)
            } else {
                elements
                    .iter()
                    .any(|e| element_contains_text(e, &needle_lc))
            };
            if !text_ok {
                return false;
            }
        }

        if let Some(expected_checked) = exp.expect_checked {
            let Some(ref el) = target_el else {
                return false;
            };
            let is_checked = el
                .state_flags
                .iter()
                .any(|f| f.eq_ignore_ascii_case("checked"));
            if is_checked != expected_checked {
                return false;
            }
        }

        true
    }
}
