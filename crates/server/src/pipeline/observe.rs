//! Observation, OCR/SoM projection, and non-mutating visual point_at preview on ComputerUseEngine.

use super::*;

impl ComputerUseEngine {
    // ========================================================================
    // Tool 3: observe
    // ========================================================================

    pub async fn observe(
        &self,
        params: ObserveParams,
    ) -> Result<(UntrustedObservationEnvelope<ObserveData>, Option<String>), AcuError> {
        let RunnableSessionSnapshot {
            target_identity,
            mode,
            status,
            prev_frame_hash,
            cdp_adapter,
        } = self.check_session_runnable(&params.session_id)?;

        let mut live_window = self.backend.inspect_window(&target_identity)?;
        if live_window.identity != target_identity {
            return Err(AcuError::new(
                ErrorCode::WindowIdentityMismatch,
                "Target window identity changed.",
            ));
        }

        let mut warnings = Vec::new();
        if live_window.is_minimized || live_window.occlusion == WindowOcclusion::MinimizedOrCloaked
        {
            warnings.push("minimized_or_cloaked".into());
        }
        if live_window.occlusion.is_occluded() {
            warnings.push("occluded".into());
        }
        if live_window.is_elevated {
            warnings.push("elevated_uipi".into());
        }

        let want_screenshot = params.include_screenshot.unwrap_or(matches!(
            params.scope,
            ObserveScope::Visual | ObserveScope::Full
        ));
        let want_controls =
            matches!(params.scope, ObserveScope::Controls | ObserveScope::Full) || want_screenshot;

        let max_depth = params.max_uia_depth.clamp(1, 12);
        let mut elements = if want_controls {
            self.collect_elements(&live_window, max_depth, cdp_adapter.as_ref())
                .await?
        } else {
            Vec::new()
        };

        // Mandatory password value scrubbing and untrusted-string sanitization.
        for el in &mut elements {
            enforce_password_redaction(el);
        }

        let mut ocr_result = None;
        let mut frame_integrity = None;
        let mut png_base64_out = None;
        let mut new_frame_hash = None;
        let mut new_image_mapping = None;

        if want_screenshot || params.include_ocr {
            let overlay_hwnds = self.overlay.overlay_hwnds();
            let overlay_ref = Arc::clone(&self.overlay);
            let hide_cb = move |hidden: bool| {
                overlay_ref.set_capture_hidden(hidden);
            };

            let frame = self
                .backend
                .capture_window(&target_identity, &overlay_hwnds, Some(&hide_cb))
                .await?;
            if !frame.capture_origin.is_empty() {
                live_window.bounds = frame.capture_origin;
            }

            let is_stale = prev_frame_hash == Some(frame.frame_hash_sha256);
            if is_stale {
                warnings.push("stale_frame".into());
            }
            new_frame_hash = Some(frame.frame_hash_sha256);

            if params.include_ocr {
                match self
                    .backend
                    .run_ocr(&frame, params.ocr_language.as_deref())
                    .await
                {
                    Ok(mut ocr) => {
                        for (ocr_idx, line) in ocr.lines.iter_mut().enumerate() {
                            line.text = sanitize_untrusted_text(&line.text, 512);
                            for w in &mut line.words {
                                w.text = sanitize_untrusted_text(&w.text, 128);
                            }
                            let trimmed = line.text.trim();
                            if trimmed.is_empty() || line.bounds.is_empty() {
                                continue;
                            }
                            // Safety: never promote OCR text overlapping a password field into elements!
                            let hits_password = elements.iter().any(|e| {
                                e.is_password && e.bounds.intersect(&line.bounds).is_some()
                            });
                            if hits_password {
                                continue;
                            }
                            // Deduplicate against interactive UIA/CDP controls that already closely cover the same center.
                            let line_center = line.bounds.center();
                            let covered_by_interactive = elements.iter().any(|e| {
                                e.source != ElementSource::Ocr
                                    && !e.supported_patterns.is_empty()
                                    && e.bounds.contains(line_center)
                                    && e.bounds.width() <= line.bounds.width() * 3 + 40
                                    && e.bounds.height() <= line.bounds.height() * 3 + 30
                            });
                            if !covered_by_interactive {
                                elements.push(UiElement {
                                    element_id: format!("ocr_{ocr_idx}"),
                                    som_id: None,
                                    source: ElementSource::Ocr,
                                    role: UiRole::Text,
                                    name: trimmed.to_string(),
                                    automation_id: None,
                                    class_name: Some("OcrLine".to_string()),
                                    uia_runtime_id: None,
                                    cdp_backend_node_id: None,
                                    bounds: line.bounds,
                                    enabled: true,
                                    offscreen: false,
                                    is_password: false,
                                    value_preview: None,
                                    state_flags: vec!["ocr_som".to_string()],
                                    supported_patterns: vec![],
                                });
                            }
                        }
                        ocr_result = Some(ocr);
                    }
                    Err(err) if err.code() == ErrorCode::OcrLanguageUnavailable => {
                        warnings.push(format!("ocr_language_unavailable: {}", err.message()));
                    }
                    Err(err) => return Err(err),
                }
            }

            if want_screenshot {
                let processed = process_observation_screenshot(
                    &frame,
                    &mut elements,
                    params.include_som,
                    params.max_image_width,
                    params.crop_rect,
                )
                .map_err(|e| AcuError::new(ErrorCode::InternalError, e.to_string()))?;

                new_image_mapping = Some(processed.image_mapping);
                frame_integrity = Some(FrameIntegrityReport {
                    capture_method: format!("{:?}", frame.capture_method),
                    wda_excluded: !frame.used_overlay_hide_fallback,
                    used_overlay_hide_fallback: frame.used_overlay_hide_fallback,
                    redacted_regions_count: processed.redacted_regions_count,
                    is_stale,
                    frame_hash_sha256: hex_lower(&frame.frame_hash_sha256),
                    image_mapping: processed.image_mapping,
                });
                png_base64_out = Some(processed.png_base64);
            }
        }

        live_window.title = sanitize_untrusted_text(&live_window.title, 256);

        let (state_id, show_cursor) = {
            let mut guard = self.session.lock().unwrap();
            let active = guard.as_mut().ok_or_else(|| {
                AcuError::new(
                    ErrorCode::SessionNotFound,
                    "Active session no longer exists.",
                )
            })?;
            if active.state.session_id != params.session_id {
                return Err(AcuError::new(
                    ErrorCode::SessionNotFound,
                    "Session ID mismatch.",
                ));
            }
            active.state.ensure_runnable()?;
            if new_image_mapping.is_some() {
                active.latest_image_mapping = new_image_mapping;
            }
            let show_cursor = active.state.show_cursor;
            let sid = active.state.record_observation(
                live_window.clone(),
                elements.clone(),
                new_frame_hash,
            )?;
            (sid, show_cursor)
        };

        // Keep on-screen overlay recognition bounds synchronized immediately with the latest window geometry.
        if show_cursor && !live_window.bounds.is_empty() {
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
                action_label: Some(if mode.allows_foreground_input() {
                    "AI 接管中".into()
                } else {
                    "AI".into()
                }),
                pause_reason: None,
            };
            let _ = self.overlay.update_state(sync_cursor, 0);
        }

        let data = ObserveData {
            state_id,
            session_id: params.session_id,
            mode,
            status,
            occlusion: live_window.occlusion,
            target_window: live_window,
            elements,
            ocr: ocr_result,
            frame_integrity,
            warnings,
        };

        Ok((UntrustedObservationEnvelope::wrap(data), png_base64_out))
    }

    // ========================================================================
    // Tool 4: point_at
    // ========================================================================

    pub async fn point_at(&self, params: PointAtParams) -> Result<PointAtOutput, AcuError> {
        let _guard = self.op_lock.lock().await;
        let RunnableSessionSnapshot {
            target_identity,
            mode,
            cdp_adapter,
            ..
        } = self.check_session_runnable(&params.session_id)?;

        let (observed_opt, cached_mapping) = {
            let guard = self.session.lock().unwrap();
            let active = guard.as_ref().ok_or_else(|| {
                AcuError::new(ErrorCode::SessionNotFound, "Active session not found.")
            })?;
            if let Some(ref sid) = params.state_id {
                let obs = active.state.validate_state_id(sid)?;
                (Some(obs.clone()), active.latest_image_mapping)
            } else {
                (
                    active.state.latest_observation.clone(),
                    active.latest_image_mapping,
                )
            }
        };

        let live_window = self.backend.inspect_window(&target_identity)?;
        if let Some(ref obs) = observed_opt {
            if bounds_drifted(obs.window.bounds, live_window.bounds) {
                return Err(AcuError::new(
                    ErrorCode::StaleState,
                    "Target window moved or resized since last `observe`. Call `observe` to refresh.",
                ));
            }
        }

        let locator = match (params.target, params.image_point) {
            (Some(loc), _) => loc,
            (None, Some(img_pt)) => {
                let mapping = cached_mapping.ok_or_else(|| {
                    AcuError::new(
                        ErrorCode::StaleState,
                        "No screenshot ImageMapping cached; call `observe` with screenshot enabled before using `image_point`.",
                    )
                })?;
                let phys = mapping
                    .image_to_physical_checked(img_pt.x, img_pt.y)
                    .ok_or_else(|| {
                        AcuError::new(
                            ErrorCode::ElementNotFound,
                            "image_point falls outside active captured image content bounds.",
                        )
                    })?;
                ElementLocator::PhysicalCoords {
                    x: phys.x,
                    y: phys.y,
                }
            }
            (None, None) => {
                return Err(AcuError::new(
                    ErrorCode::ElementNotFound,
                    "Either `target` or `image_point` must be supplied to `point_at`.",
                ));
            }
        };

        let elements = match observed_opt {
            Some(ref obs) => obs.elements.clone(),
            None => {
                self.collect_elements(&live_window, 6, cdp_adapter.as_ref())
                    .await?
            }
        };

        let located = self
            .locate_target(&live_window, &elements, &locator, cdp_adapter.as_ref())
            .await?
            .ok_or_else(|| {
                AcuError::new(
                    ErrorCode::ElementNotFound,
                    format!("Could not locate target for point_at: {:?}", locator),
                )
            })?;

        let before_iso = self.backend.snapshot_isolation(&target_identity)?;

        let visibility = VirtualCursorState::resolve_visibility(live_window.occlusion, true);
        let label = params
            .label
            .as_deref()
            .map(|s| sanitize_untrusted_text(s, 48))
            .or_else(|| {
                located
                    .element
                    .as_ref()
                    .map(|e| sanitize_untrusted_text(&e.name, 48))
            });

        if visibility == CursorVisibility::BackgroundPreview {
            self.update_occluded_preview(
                &target_identity,
                &elements,
                Some(located.target_bbox),
                located.target_point,
                label.as_deref(),
            )
            .await;
        } else {
            let _ = self.overlay.update_background_preview(None);
        }

        let cursor_state = VirtualCursorState {
            session_id: Some(params.session_id.clone()),
            target_window: Some(target_identity.clone()),
            target_element_id: located.element.as_ref().map(|e| e.element_id.clone()),
            target_bbox: Some(located.target_bbox),
            position: located.target_point,
            phase: CursorPhase::Highlighting,
            visibility,
            mode,
            occlusion: live_window.occlusion,
            action_label: Some(match (visibility, label.as_deref()) {
                (CursorVisibility::BackgroundPreview, Some(l)) => format!("后台 · {l}"),
                (CursorVisibility::BackgroundPreview, None) => "后台".into(),
                (_, Some(l)) => format!("AI · {l}"),
                (_, None) => "AI".into(),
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
        tokio::task::spawn_blocking(move || overlay_clone.update_state(cursor_state, anim_ms))
            .await
            .map_err(|e| AcuError::new(ErrorCode::InternalError, e.to_string()))??;
        let remaining = Duration::from_millis(anim_ms as u64).saturating_sub(anim_start.elapsed());
        if !remaining.is_zero() {
            tokio::time::sleep(remaining).await;
        }

        let after_iso = self.backend.snapshot_isolation(&target_identity)?;
        let isolation_preserved = self
            .backend
            .verify_isolation_preserved(&before_iso, &after_iso)
            .is_ok();

        Ok(PointAtOutput {
            located: true,
            position: located.target_point,
            target_bbox: located.target_bbox,
            visibility,
            occlusion: live_window.occlusion,
            isolation_preserved,
            matched_element_id: located.element.map(|e| e.element_id),
            message: if visibility == CursorVisibility::BackgroundPreview {
                "Target window is occluded; rendered AI cursor in non-activating Background ('后台') preview with zero real input."
                    .into()
            } else {
                "Moved visible AI virtual cursor and highlighted target with zero real input."
                    .into()
            },
        })
    }

    /// Seamlessly refresh the active session's cached window geometry and UIA/CDP element bounds
    /// after a debounced user resize event, preserving the current `state_id` so subsequent `act`
    /// calls do not spuriously fail with `stale_state`, and re-targeting any active overlay highlight.
    ///
    /// Uses non-blocking `op_lock.try_lock()` so it NEVER stalls an active `act` or `point_at`.
    pub(crate) async fn refresh_observation_after_resize(
        &self,
        resized_hwnd: u64,
        _bounds: PhysicalRect,
    ) {
        let Ok(_guard) = self.op_lock.try_lock() else {
            return;
        };

        let (session_id, target_identity, mode, show_cursor, cdp_adapter, last_el_id) = {
            let guard = self.session.lock().unwrap();
            let Some(active) = guard.as_ref() else {
                return;
            };
            if active.state.target_identity.hwnd != resized_hwnd {
                return;
            }
            if active.state.ensure_runnable().is_err() {
                return;
            }
            (
                active.state.session_id.clone(),
                active.state.target_identity.clone(),
                active.state.mode,
                active.state.show_cursor,
                active.cdp_adapter.clone(),
                active.last_highlighted_element_id.clone(),
            )
        };

        let Ok(mut live_window) = self.backend.inspect_window(&target_identity) else {
            return;
        };
        if live_window.identity != target_identity
            || live_window.is_minimized
            || live_window.occlusion == WindowOcclusion::MinimizedOrCloaked
        {
            return;
        }
        live_window.title = sanitize_untrusted_text(&live_window.title, 256);

        let Ok(mut elements) = self
            .collect_elements(&live_window, 6, cdp_adapter.as_ref())
            .await
        else {
            return;
        };
        for el in &mut elements {
            enforce_password_redaction(el);
        }

        {
            let mut guard = self.session.lock().unwrap();
            let Some(active) = guard.as_mut() else {
                return;
            };
            if active.state.session_id != session_id
                || active.state.target_identity != target_identity
                || active.state.ensure_runnable().is_err()
            {
                return;
            }
            if let Some(ref mut obs) = active.state.latest_observation {
                // Preserve existing SoM IDs for matching element IDs across the in-place refresh.
                for el in &mut elements {
                    if let Some(prev) = obs
                        .elements
                        .iter()
                        .find(|p| p.element_id == el.element_id && p.som_id.is_some())
                    {
                        el.som_id = prev.som_id;
                    }
                }
                obs.window = live_window.clone();
                obs.elements = elements.clone();
            } else {
                let _ =
                    active
                        .state
                        .record_observation(live_window.clone(), elements.clone(), None);
            }
            active.latest_image_mapping = None;
        }

        if show_cursor && !live_window.bounds.is_empty() {
            let retargeted = last_el_id.as_deref().and_then(|id| {
                elements
                    .iter()
                    .find(|e| e.element_id == id && !e.bounds.is_empty())
            });

            let (target_element_id, target_bbox, position, phase) = match retargeted {
                Some(el) => (
                    Some(el.element_id.clone()),
                    Some(el.bounds),
                    el.bounds.center(),
                    CursorPhase::Highlighting,
                ),
                None => (
                    None,
                    Some(live_window.bounds),
                    live_window.bounds.center(),
                    CursorPhase::Idle,
                ),
            };

            let sync_cursor = VirtualCursorState {
                session_id: Some(session_id),
                target_window: Some(target_identity),
                target_element_id,
                target_bbox,
                position,
                phase,
                visibility: VirtualCursorState::resolve_visibility(live_window.occlusion, true),
                mode,
                occlusion: live_window.occlusion,
                action_label: Some(if mode.allows_foreground_input() {
                    "AI 接管中".into()
                } else {
                    "AI".into()
                }),
                pause_reason: None,
            };
            let _ = self.overlay.update_state(sync_cursor, 0);
        }
    }
}
