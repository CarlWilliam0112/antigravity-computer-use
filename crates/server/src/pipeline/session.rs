//! Session lifecycle & browser/Electron launcher methods on ComputerUseEngine.

use super::*;

impl ComputerUseEngine {
    // Tool 1: list_windows
    // ========================================================================

    pub fn list_windows(
        &self,
        params: ListWindowsParams,
    ) -> Result<UntrustedObservationEnvelope<ListWindowsData>, AcuError> {
        let monitors = self.backend.enumerate_monitors()?;
        let overlay_hwnds = self.overlay.overlay_hwnds();
        let raw_windows = self.backend.list_windows()?;

        let proc_filter = params
            .filter_process
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let title_filter = params
            .filter_title
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let mut windows = Vec::new();
        for mut w in raw_windows {
            if overlay_hwnds.contains(&w.identity.hwnd) {
                continue;
            }
            if !params.include_minimized
                && (w.is_minimized || w.occlusion == WindowOcclusion::MinimizedOrCloaked)
            {
                continue;
            }
            if let Some(ref pf) = proc_filter {
                if !w.process_name.to_ascii_lowercase().contains(pf) {
                    continue;
                }
            }
            if let Some(ref tf) = title_filter {
                if !w.title.to_ascii_lowercase().contains(tf) {
                    continue;
                }
            }
            w.title = sanitize_untrusted_text(&w.title, 256);
            windows.push(w);
        }

        let (emergency_hotkey, emergency_hotkey_conflict) = self.overlay.emergency_hotkey_status();
        let available_ocr_languages = self.backend.list_ocr_languages();

        Ok(UntrustedObservationEnvelope::wrap(ListWindowsData {
            monitors,
            windows,
            emergency_hotkey,
            emergency_hotkey_conflict,
            available_ocr_languages,
        }))
    }

    // ========================================================================
    // Tool 2: start_session
    // ========================================================================

    pub async fn start_session(
        &self,
        params: StartSessionParams,
    ) -> Result<StartSessionOutput, AcuError> {
        let _guard = self.op_lock.lock().await;

        if self.emergency_latched.load(Ordering::SeqCst) {
            let reason = self
                .emergency_reason
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| "Emergency Stop latched".into());
            return Err(AcuError::new(
                ErrorCode::EmergencyStopped,
                format!("Emergency Stop is latched ({reason}). Clear locally before starting a session."),
            ));
        }

        if let Some(ControlMode::Isolation) = params.requested_mode {
            return Err(AcuError::new(
                ErrorCode::UnsupportedInV1,
                "ControlMode::Isolation is a documented v2 extension boundary and not supported in v1.",
            ));
        }

        // Enforce single active desktop session at a time.
        {
            let active = self.session.lock().unwrap();
            if let Some(existing) = active.as_ref() {
                if existing.state.status != SessionStatus::Stopped {
                    return Err(AcuError::new(
                        ErrorCode::SessionAlreadyActive,
                        format!(
                            "Session '{}' is already active. Call `stop_session` first.",
                            existing.state.session_id
                        ),
                    ));
                }
            }
        }

        let identity =
            WindowIdentity::new(params.hwnd, params.pid, params.process_creation_time_100ns);
        let target_window = self.backend.inspect_window(&identity)?;

        let cdp_binding = match (params.cdp_ws_url, params.cdp_target_id) {
            (Some(ws_url), Some(target_id)) => {
                let binding = CdpBinding { ws_url, target_id };
                binding.validate()?;
                Some(binding)
            }
            (Some(_), None) | (None, Some(_)) => {
                return Err(AcuError::new(
                    ErrorCode::CdpNotAuthorized,
                    "Both `cdp_ws_url` and `cdp_target_id` are required for authorized CDP attachment.",
                ));
            }
            (None, None) => None,
        };

        // Optional local session authorization dialog (enabled when ACU_REQUIRE_SESSION_DIALOG=1
        // unless explicit local test harness override ACU_LOCAL_TEST_AUTO_APPROVE=1 is set).
        let require_dialog = std::env::var("ACU_REQUIRE_SESSION_DIALOG").as_deref() == Ok("1");
        let test_auto_approve = std::env::var("ACU_LOCAL_TEST_AUTO_APPROVE").as_deref() == Ok("1");
        if require_dialog && !test_auto_approve {
            let summary = format!(
                "Authorize Antigravity Computer-Use session (Independent Mode) for '{}' (PID {})?",
                target_window.process_name, target_window.identity.pid
            );
            let approved = self
                .backend
                .request_local_high_impact_confirmation(&summary)
                .await?;
            if !approved {
                return Err(AcuError::new(
                    ErrorCode::HighImpactDenied,
                    "Local user declined session authorization.",
                ));
            }
        }

        // Connect authorized CDP adapter if provided and factory is wired.
        let cdp_adapter = if let Some(ref binding) = cdp_binding {
            if let Some(ref factory) = self.cdp_factory {
                Some(factory.connect(binding).await?)
            } else {
                None
            }
        } else {
            None
        };

        // Session ALWAYS starts in server-enforced Independent Mode, pinning the exact live Win32 identity!
        let live_identity = target_window.identity.clone();
        let mut session_state = SessionState::start(SessionConfig {
            target_identity: live_identity.clone(),
            cdp: cdp_binding,
            show_cursor: params.show_cursor,
        })?;

        let mut notices: Vec<String> = Vec::new();
        if target_window.is_elevated {
            notices.push(
                "Target window is elevated (UIPI): non-elevated automation actions will be blocked with elevation_mismatch."
                    .into(),
            );
        }

        // NEVER escalate to ForegroundCollaboration from MCP parameters alone.
        // Grant ONLY if the user explicitly pre-authorized ForegroundCollaboration locally via
        // System Tray / Floating Control Bar, or approves an out-of-band native Windows dialog.
        let locally_preauthorized_fg =
            *self.local_authorized_mode.read().unwrap() == ControlMode::ForegroundCollaboration;
        if locally_preauthorized_fg
            || params.requested_mode == Some(ControlMode::ForegroundCollaboration)
        {
            let allow_fg_test_env =
                std::env::var("ACU_LOCAL_TEST_ALLOW_FOREGROUND").as_deref() == Ok("1");
            let fg_approved = if locally_preauthorized_fg || allow_fg_test_env {
                true
            } else {
                let prompt = match acu_overlay::i18n::UiLocale::system() {
                    acu_overlay::i18n::UiLocale::ZhHans => format!(
                        "授权「前台协作模式」（允许真实鼠标/键盘接管）操作 '{}' (PID {})？\n\n提示：将鼠标移至屏幕左上角或按 Ctrl+Alt+Shift+Esc 可随时强制停止。",
                        target_window.process_name, target_window.identity.pid
                    ),
                    acu_overlay::i18n::UiLocale::ZhHant => format!(
                        "授權「前景協作模式」（允許真實滑鼠/鍵盤接管）操作 '{}' (PID {})？\n\n提示：將滑鼠移至螢幕左上角或按 Ctrl+Alt+Shift+Esc 可隨時強制停止。",
                        target_window.process_name, target_window.identity.pid
                    ),
                    _ => format!(
                        "Authorize Foreground Collaboration Mode (real mouse/keyboard takeover) for '{}' (PID {})?\n\nTip: Move mouse to top-left corner or press Ctrl+Alt+Shift+Esc anytime to stop.",
                        target_window.process_name, target_window.identity.pid
                    ),
                };
                self.backend
                    .request_local_high_impact_confirmation(&prompt)
                    .await
                    .unwrap_or(false)
            };
            if fg_approved {
                session_state.set_mode_locally(ControlMode::ForegroundCollaboration)?;
                // User just explicitly authorized foreground takeover locally; bring the authorized window to front.
                acu_windows_desktop::bring_window_to_foreground(live_identity.hwnd);
                let _ = self.backend.set_user_intervention_monitor(true);
            } else {
                notices.push(
                    "Foreground Collaboration Mode was NOT authorized locally; session started in Independent Mode. User may switch locally via system tray."
                        .into(),
                );
            }
        }

        let effective_mode = session_state.mode;
        let session_id = session_state.session_id.clone();
        let status = session_state.status;
        let (cancel_tx, _) = watch::channel(false);

        let overlay_hwnds = self.overlay.overlay_hwnds();
        if params.show_cursor {
            let init_cursor = VirtualCursorState {
                session_id: Some(session_id.clone()),
                target_window: Some(live_identity),
                target_element_id: None,
                target_bbox: Some(target_window.bounds),
                position: target_window.bounds.center(),
                phase: CursorPhase::Idle,
                visibility: VirtualCursorState::resolve_visibility(target_window.occlusion, true),
                mode: effective_mode,
                occlusion: target_window.occlusion,
                action_label: Some(if effective_mode.allows_foreground_input() {
                    "AI 接管中".into()
                } else {
                    "AI".into()
                }),
                pause_reason: None,
            };
            if let Err(err) = self.overlay.update_state(init_cursor, 0) {
                warn!(?err, "Initial overlay state update returned error");
            }
        }

        let cdp_attached = cdp_adapter.is_some();
        {
            let mut active = self.session.lock().unwrap();
            *active = Some(ActiveSession {
                state: session_state,
                latest_image_mapping: None,
                last_highlighted_element_id: None,
                cdp_adapter,
                cancel_tx,
            });
        }

        let (emergency_hotkey, emergency_hotkey_conflict) = self.overlay.emergency_hotkey_status();
        let available_ocr_languages = self.backend.list_ocr_languages();

        let mut sanitized_win = target_window;
        sanitized_win.title = sanitize_untrusted_text(&sanitized_win.title, 256);

        let capture_exclusion_active = self
            .capture_exclusion_query
            .as_ref()
            .map(|q| q())
            .unwrap_or(!overlay_hwnds.is_empty());

        Ok(StartSessionOutput {
            session_id,
            mode: effective_mode,
            effective_mode,
            status,
            target_window: sanitized_win,
            cursor_visible: params.show_cursor,
            emergency_hotkey: emergency_hotkey.clone(),
            capabilities: CapabilitySummary {
                independent_mode_supported: true,
                foreground_collaboration_available_locally: true,
                cdp_attached,
                available_ocr_languages,
                overlay_capture_exclusion_active: capture_exclusion_active,
                overlay_hwnd_count: overlay_hwnds.len(),
                emergency_hotkey,
                emergency_hotkey_conflict,
            },
            notice: if notices.is_empty() {
                None
            } else {
                Some(notices.join(" "))
            },
        })
    }

    // ========================================================================
    // Tool 7: stop_session
    // ========================================================================

    pub async fn stop_session(
        &self,
        params: StopSessionParams,
    ) -> Result<StopSessionOutput, AcuError> {
        let _guard = self.op_lock.lock().await;

        let mut active_slot = self.session.lock().unwrap();
        let mut active = match active_slot.take() {
            Some(a) if a.state.session_id == params.session_id => a,
            Some(other) => {
                *active_slot = Some(other);
                return Err(AcuError::new(
                    ErrorCode::SessionNotFound,
                    format!("Session '{}' is not the active session.", params.session_id),
                ));
            }
            None => {
                return Err(AcuError::new(
                    ErrorCode::SessionNotFound,
                    format!("Session '{}' not found.", params.session_id),
                ));
            }
        };

        // Cancel any in-flight waits/animations immediately.
        let _ = active.cancel_tx.send(true);
        let was_foreground = active.state.mode.allows_foreground_input();
        active.state.stop_and_wipe();
        active.latest_image_mapping = None;
        active.last_highlighted_element_id = None;
        active.cdp_adapter = None;
        drop(active_slot);

        // Disable foreground intervention hook and release any held keys / ephemeral desktop state.
        let _ = self.backend.set_user_intervention_monitor(false);
        if let Some(ref hook) = self.stop_cleanup_hook {
            hook();
        }

        // Clear overlay cursor and background preview.
        let _ = self.overlay.update_background_preview(None);
        let hidden_state = VirtualCursorState {
            session_id: None,
            target_window: None,
            target_element_id: None,
            target_bbox: None,
            position: PhysicalPoint::default(),
            phase: CursorPhase::Idle,
            visibility: CursorVisibility::Hidden,
            mode: ControlMode::Independent,
            occlusion: WindowOcclusion::Visible,
            action_label: None,
            pause_reason: None,
        };
        let _ = self.overlay.update_state(hidden_state, 0);

        // Wipe idempotency store for this session.
        self.idempotency
            .lock()
            .unwrap()
            .clear_session(&params.session_id);

        Ok(StopSessionOutput {
            stopped: true,
            session_id: params.session_id,
            buffers_cleared: true,
            keys_released: was_foreground,
        })
    }

    // ========================================================================
    // Tool 9: launch_browser
    // ========================================================================

    pub async fn launch_browser(
        &self,
        params: LaunchBrowserParams,
    ) -> Result<LaunchBrowserOutput, AcuError> {
        let kind = acu_adapters::BrowserKind::parse(params.browser.as_deref());
        let launched = acu_adapters::launch_authorized_cdp_browser(
            kind,
            params.url.as_deref(),
            params.profile_name.as_deref(),
        )
        .await?;

        // Poll briefly for the newly launched browser's top-level Win32 window so callers
        // can pass `window_identity` + `cdp_ws_url` + `cdp_target_id` straight into `start_session`.
        let expected_proc = if launched.browser == "chrome" {
            "chrome.exe"
        } else {
            "msedge.exe"
        };
        let mut matched_window: Option<WindowInfo> = None;
        for _ in 0..15 {
            if let Ok(wins) = self.backend.list_windows() {
                if let Some(w) = wins.iter().find(|w| w.identity.pid == launched.pid) {
                    matched_window = Some(w.clone());
                    break;
                }
                if let Some(w) = wins.iter().find(|w| {
                    w.process_name.eq_ignore_ascii_case(expected_proc)
                        && (!launched.page_title.is_empty()
                            && w.title.contains(&launched.page_title))
                }) {
                    matched_window = Some(w.clone());
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        let (window_identity, window_title) = match matched_window {
            Some(w) => (
                Some(w.identity),
                Some(sanitize_untrusted_text(&w.title, 256)),
            ),
            None => (None, None),
        };

        Ok(LaunchBrowserOutput {
            browser: launched.browser,
            pid: launched.pid,
            port: launched.port,
            profile_dir: launched.profile_dir,
            window_identity,
            window_title,
            cdp_ws_url: launched.cdp_ws_url,
            cdp_target_id: launched.cdp_target_id,
            page_url: sanitize_untrusted_text(&launched.page_url, 512),
            page_title: sanitize_untrusted_text(&launched.page_title, 256),
            next_step_hint: "Call `start_session` with `window_identity` (or from `list_windows`), `cdp_ws_url`, `cdp_target_id`, and `requested_mode: \"independent\"` for non-intrusive background DOM automation."
                .to_string(),
        })
    }

    // ========================================================================
    // Tool 10: launch_electron_app
    // ========================================================================

    pub async fn launch_electron_app(
        &self,
        params: LaunchElectronAppParams,
    ) -> Result<LaunchElectronAppOutput, AcuError> {
        let extra_args = params.args.as_deref().unwrap_or(&[]);
        let launched = acu_adapters::launch_authorized_electron_app(
            &params.app_path,
            extra_args,
            params.profile_name.as_deref(),
        )
        .await?;

        let expected_proc = std::path::Path::new(&launched.executable_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();

        // Poll briefly for the newly launched Electron app's top-level Win32 window so callers
        // can pass `window_identity` + `cdp_ws_url` + `cdp_target_id` straight into `start_session`.
        let mut matched_window: Option<WindowInfo> = None;
        for _ in 0..15 {
            if let Ok(wins) = self.backend.list_windows() {
                if let Some(w) = wins.iter().find(|w| w.identity.pid == launched.pid) {
                    matched_window = Some(w.clone());
                    break;
                }
                if !expected_proc.is_empty() && !launched.page_title.is_empty() {
                    if let Some(w) = wins.iter().find(|w| {
                        w.process_name.eq_ignore_ascii_case(&expected_proc)
                            && w.title.contains(&launched.page_title)
                    }) {
                        matched_window = Some(w.clone());
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        let (window_identity, window_title) = match matched_window {
            Some(w) => (
                Some(w.identity),
                Some(sanitize_untrusted_text(&w.title, 256)),
            ),
            None => (None, None),
        };

        Ok(LaunchElectronAppOutput {
            app_name: launched.browser,
            pid: launched.pid,
            port: launched.port,
            profile_dir: launched.profile_dir,
            window_identity,
            window_title,
            cdp_ws_url: launched.cdp_ws_url,
            cdp_target_id: launched.cdp_target_id,
            page_url: sanitize_untrusted_text(&launched.page_url, 512),
            page_title: sanitize_untrusted_text(&launched.page_title, 256),
            next_step_hint: "Call `start_session` with `window_identity` (or from `list_windows`), `cdp_ws_url`, `cdp_target_id`, and `requested_mode: \"independent\"` for non-intrusive background Electron DOM automation."
                .to_string(),
        })
    }

    // ========================================================================
}
