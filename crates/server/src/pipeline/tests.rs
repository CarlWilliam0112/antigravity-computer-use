//! Pipeline integration & safety invariant unit tests.
use super::*;
use crate::headless::{HeadlessDesktopBackend, HeadlessOverlayController};
use acu_core::UiRole;

fn make_headless_engine() -> (
    Arc<ComputerUseEngine>,
    Arc<HeadlessDesktopBackend>,
    Arc<HeadlessOverlayController>,
) {
    let backend = Arc::new(HeadlessDesktopBackend::new());
    let overlay = Arc::new(HeadlessOverlayController::new());
    let engine = ComputerUseEngine::new(
        Arc::clone(&backend) as Arc<dyn DesktopBackend>,
        Arc::clone(&overlay) as Arc<dyn OverlayController>,
        Vec::new(),
        None,
    )
    .with_animate_ms(0);
    (engine, backend, overlay)
}

#[tokio::test]
async fn full_7_step_closed_loop_independent_mode_and_idempotency() {
    let (engine, backend, overlay) = make_headless_engine();

    // 1. list_windows excludes overlay HWND and returns notepad + test-app
    let listed = engine
        .list_windows(ListWindowsParams {
            filter_process: Some("acu-test-app".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(listed.untrusted_screen_data);
    assert_eq!(listed.data.windows.len(), 1);
    let test_win = &listed.data.windows[0];

    // 2. start_session enforces Independent mode even if model asks for ForegroundCollaboration
    let started = engine
        .start_session(StartSessionParams {
            hwnd: test_win.identity.hwnd,
            pid: test_win.identity.pid,
            process_creation_time_100ns: test_win.identity.process_creation_time_100ns,
            requested_mode: Some(ControlMode::ForegroundCollaboration),
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: true,
        })
        .await
        .unwrap();
    assert_eq!(started.effective_mode, ControlMode::Independent);
    assert!(started
        .notice
        .as_deref()
        .unwrap_or("")
        .contains("NOT authorized"));

    // Single active session enforcement
    let dup = engine
        .start_session(StartSessionParams {
            hwnd: test_win.identity.hwnd,
            pid: test_win.identity.pid,
            process_creation_time_100ns: test_win.identity.process_creation_time_100ns,
            requested_mode: None,
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: true,
        })
        .await;
    assert_eq!(dup.unwrap_err().code(), ErrorCode::SessionAlreadyActive);

    // 3. observe returns untrusted envelope + redacted PNG + SoM IDs
    let (obs, png_b64) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Full,
            include_screenshot: Some(true),
            include_som: true,
            include_ocr: true,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();
    assert!(obs.untrusted_screen_data);
    assert!(png_b64.is_some());
    assert_eq!(
        obs.data
            .frame_integrity
            .as_ref()
            .unwrap()
            .redacted_regions_count,
        1
    );
    // Password element must never have a value_preview
    let pwd = obs
        .data
        .elements
        .iter()
        .find(|e| e.element_id == "uia_pwd_secret")
        .unwrap();
    assert!(pwd.value_preview.is_none());

    // 4. point_at moves AI cursor only, preserving isolation
    let pt = engine
        .point_at(PointAtParams {
            session_id: started.session_id.clone(),
            state_id: Some(obs.data.state_id.clone()),
            target: Some(ElementLocator::ElementId {
                element_id: "uia_edit_input".into(),
            }),
            image_point: None,
            label: Some("Input".into()),
        })
        .await
        .unwrap();
    assert!(pt.located);
    assert!(pt.isolation_preserved);

    // 5. act: SetValue on Edit box
    let r1 = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: obs.data.state_id.clone(),
            action_id: "act-set-1".into(),
            intent: Some("Fill input".into()),
            target: ElementLocator::ElementId {
                element_id: "uia_edit_input".into(),
            },
            action: ActionKind::SetValue {
                text: "Hello Isolated World".into(),
            },
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(r1.status, OutcomeStatus::Verified);
    assert!(r1.isolation_preserved);
    let state_after_fill = r1.new_state_id.clone().unwrap();

    // 6. act: Invoke Apply with explicit VerificationExpectation
    let r2 = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: state_after_fill.clone(),
            action_id: "act-apply-1".into(),
            intent: Some("Click Apply".into()),
            target: ElementLocator::Semantic {
                role: Some(UiRole::Button),
                name: Some("Apply".into()),
                automation_id: None,
                index: None,
            },
            action: ActionKind::Invoke,
            verify: Some(VerificationExpectation {
                target: Some(ElementLocator::ElementId {
                    element_id: "uia_lbl_result".into(),
                }),
                expect_text_contains: Some("Applied #1: Hello Isolated World".into()),
                expect_checked: None,
                timeout_ms: Some(1000),
            }),
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(r2.status, OutcomeStatus::Verified);
    assert!(!r2.replayed_from_idempotency_cache);

    // Replaying same action_id MUST return cached result without incrementing apply_count!
    let r2_replay = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: "any-even-stale".into(),
            action_id: "act-apply-1".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert!(r2_replay.replayed_from_idempotency_cache);
    assert_eq!(backend.state.lock().unwrap().apply_count, 1);

    // 7. Pure-canvas panel MUST be blocked in Independent Mode (never auto-fallback!)
    let state_now = r2.new_state_id.clone().unwrap();
    let canvas_res = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: state_now.clone(),
            action_id: "act-canvas-1".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_pure_canvas".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(canvas_res.status, OutcomeStatus::Blocked);
    assert_eq!(canvas_res.error_code, Some(ErrorCode::RequiresForeground));

    // 8. High-impact Delete button MUST ignore model `high_impact_confirmed: Some(true)` and deny locally
    let del_res = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: state_now.clone(),
            action_id: "act-delete-1".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_delete".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: Some(true),
        })
        .await
        .unwrap();
    assert_eq!(del_res.status, OutcomeStatus::Blocked);
    assert_eq!(del_res.error_code, Some(ErrorCode::HighImpactDenied));
    assert_eq!(del_res.high_impact, HighImpactKind::DeleteOrDestructive);

    // 9. wait_for succeeds immediately on existing result label
    let wf = engine
        .wait_for(WaitForParams {
            session_id: started.session_id.clone(),
            target: Some(ElementLocator::ElementId {
                element_id: "uia_lbl_result".into(),
            }),
            condition: WaitCondition::TextContains,
            text: Some("Applied #1".into()),
            timeout_ms: 500,
            poll_interval_ms: 50,
        })
        .await
        .unwrap();
    assert!(wf.matched);

    // 10. stop_session clears overlay & session
    let stopped = engine
        .stop_session(StopSessionParams {
            session_id: started.session_id.clone(),
        })
        .await
        .unwrap();
    assert!(stopped.stopped);
    assert!(stopped.buffers_cleared);
    assert_eq!(
        overlay.states.lock().unwrap().last().unwrap().visibility,
        CursorVisibility::Hidden
    );
}

#[tokio::test]
async fn isolation_violation_taints_capability_and_pauses_session() {
    let (engine, backend, _overlay) = make_headless_engine();
    let id = backend.test_app_identity();

    let started = engine
        .start_session(StartSessionParams {
            hwnd: id.hwnd,
            pid: id.pid,
            process_creation_time_100ns: id.process_creation_time_100ns,
            requested_mode: None,
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: false,
        })
        .await
        .unwrap();

    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Controls,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();

    // Inject simulated focus steal on next UIA action
    backend
        .state
        .lock()
        .unwrap()
        .simulate_isolation_leak_on_next_action = true;

    let res = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: obs.data.state_id,
            action_id: "act-leak".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();

    assert_eq!(res.status, OutcomeStatus::Failed);
    assert!(!res.isolation_preserved);
    assert_eq!(res.error_code, Some(ErrorCode::IsolationViolated));
    assert!(!res.retry_safe);

    // Capability must now be tainted in PolicyEngine
    assert!(
        !engine.policy_engine().read().unwrap().allowlist.is_allowed(
            "acu-test-app.exe",
            Some("0.1.0"),
            UiRole::Button,
            UiPattern::Invoke
        )
    );

    // Subsequent observe must fail with SessionPaused
    let err = engine
        .observe(ObserveParams {
            session_id: started.session_id,
            scope: ObserveScope::Window,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::SessionPaused);
}

#[tokio::test]
async fn post_animation_toctou_aborts_before_act_when_window_moves() {
    let backend = Arc::new(HeadlessDesktopBackend::new());
    let backend_for_hook = Arc::clone(&backend);
    let mut overlay_raw = HeadlessOverlayController::new();
    overlay_raw.on_animate_hook = Some(Arc::new(move || {
        let mut st = backend_for_hook.state.lock().unwrap();
        if st.simulate_window_shift_during_animation {
            st.simulate_window_shift_during_animation = false;
            if let Some(win) = st
                .windows
                .iter_mut()
                .find(|w| w.process_name == "acu-test-app.exe")
            {
                win.bounds.left += 50;
                win.bounds.right += 50;
            }
        }
    }));
    let overlay = Arc::new(overlay_raw);
    let engine = ComputerUseEngine::new(
        Arc::clone(&backend) as Arc<dyn DesktopBackend>,
        Arc::clone(&overlay) as Arc<dyn OverlayController>,
        Vec::new(),
        None,
    )
    .with_animate_ms(0);

    let id = backend.test_app_identity();
    let started = engine
        .start_session(StartSessionParams {
            hwnd: id.hwnd,
            pid: id.pid,
            process_creation_time_100ns: id.process_creation_time_100ns,
            requested_mode: None,
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: false,
        })
        .await
        .unwrap();
    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Controls,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();

    backend
        .state
        .lock()
        .unwrap()
        .simulate_window_shift_during_animation = true;

    let res = engine
        .act(ActParams {
            session_id: started.session_id,
            state_id: obs.data.state_id,
            action_id: "act-toctou".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();

    assert_eq!(res.status, OutcomeStatus::StaleState);
    assert!(res.retry_safe);
    // Apply must NOT have been executed!
    assert_eq!(backend.state.lock().unwrap().apply_count, 0);
}

#[tokio::test]
async fn occluded_window_uses_background_preview_instead_of_desktop_overlay() {
    let (engine, backend, overlay) = make_headless_engine();
    let id = backend.test_app_identity();
    {
        let mut st = backend.state.lock().unwrap();
        let win = st.windows.iter_mut().find(|w| w.identity == id).unwrap();
        win.occlusion = WindowOcclusion::FullyOccluded;
        win.occluded_ratio = 1.0;
    }

    let started = engine
        .start_session(StartSessionParams {
            hwnd: id.hwnd,
            pid: id.pid,
            process_creation_time_100ns: id.process_creation_time_100ns,
            requested_mode: None,
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: true,
        })
        .await
        .unwrap();

    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Full,
            include_screenshot: Some(true),
            include_som: true,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();

    let pt = engine
        .point_at(PointAtParams {
            session_id: started.session_id,
            state_id: Some(obs.data.state_id),
            target: Some(ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            }),
            image_point: None,
            label: Some("Apply".into()),
        })
        .await
        .unwrap();

    assert_eq!(pt.visibility, CursorVisibility::BackgroundPreview);
    let previews = overlay.previews.lock().unwrap();
    let last_preview = previews.last().unwrap().as_ref().unwrap();
    assert!(last_preview.label.as_deref().unwrap().contains("后台"));
    assert!(!last_preview.bgra_pixels.is_empty());
}

#[tokio::test]
async fn emergency_stop_cancels_inflight_wait_and_latches_session() {
    let (engine, backend, _overlay) = make_headless_engine();
    let id = backend.test_app_identity();

    let started = engine
        .start_session(StartSessionParams {
            hwnd: id.hwnd,
            pid: id.pid,
            process_creation_time_100ns: id.process_creation_time_100ns,
            requested_mode: None,
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: false,
        })
        .await
        .unwrap();

    let engine_for_estop = Arc::clone(&engine);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        engine_for_estop.handle_local_control_event(LocalControlEvent {
            kind: LocalControlEventKind::EmergencyStopTriggered {
                source: "global_hotkey".into(),
            },
        });
    });

    let wf = engine
        .wait_for(WaitForParams {
            session_id: started.session_id.clone(),
            target: Some(ElementLocator::ElementId {
                element_id: "uia_lbl_result".into(),
            }),
            condition: WaitCondition::TextContains,
            text: Some("NEVER_APPEARS".into()),
            timeout_ms: 5000,
            poll_interval_ms: 50,
        })
        .await
        .unwrap();
    assert!(!wf.matched);
    assert!(wf.cancelled_reason.is_some());
    assert!(
        wf.elapsed_ms < 2000,
        "wait_for should cancel promptly on emergency stop"
    );

    // Starting a new session while emergency stop is latched MUST be blocked
    let _ = engine
        .stop_session(StopSessionParams {
            session_id: started.session_id,
        })
        .await;
    let blocked = engine
        .start_session(StartSessionParams {
            hwnd: id.hwnd,
            pid: id.pid,
            process_creation_time_100ns: id.process_creation_time_100ns,
            requested_mode: None,
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: false,
        })
        .await
        .unwrap_err();
    assert_eq!(blocked.code(), ErrorCode::EmergencyStopped);
}

#[tokio::test]
async fn local_foreground_mode_and_user_intervention_auto_pause() {
    let (engine, backend, _overlay) = make_headless_engine();
    let id = backend.test_app_identity();

    let started = engine
        .start_session(StartSessionParams {
            hwnd: id.hwnd,
            pid: id.pid,
            process_creation_time_100ns: id.process_creation_time_100ns,
            requested_mode: None,
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: false,
        })
        .await
        .unwrap();

    // Local user switches to ForegroundCollaboration via tray
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::ModeChangedLocally {
            new_mode: ControlMode::ForegroundCollaboration,
        },
    });
    assert!(*backend.intervention_monitor_enabled.lock().unwrap());

    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Controls,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();

    // Now pure-canvas action succeeds via Tier 4 ForegroundCoords
    let canvas_ok = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: obs.data.state_id,
            action_id: "act-fg-canvas".into(),
            intent: Some("Click canvas".into()),
            target: ElementLocator::ElementId {
                element_id: "uia_pure_canvas".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(canvas_ok.status, OutcomeStatus::Verified);
    assert_eq!(canvas_ok.tier_used, Some(ActionTier::ForegroundCoords));

    // User moves mouse/types -> immediate pause & intervention hook disabled
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::UserInterventionDetected,
    });
    assert!(!*backend.intervention_monitor_enabled.lock().unwrap());

    let paused_res = engine
        .act(ActParams {
            session_id: started.session_id,
            state_id: canvas_ok.new_state_id.unwrap_or_default(),
            action_id: "act-after-intervention".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_pure_canvas".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(paused_res.status, OutcomeStatus::Blocked);
    assert_eq!(paused_res.error_code, Some(ErrorCode::SessionPaused));
}

#[tokio::test]
async fn unknown_outcome_is_not_retry_safe_and_never_reexecutes_on_replay() {
    let (engine, backend, _overlay) = make_headless_engine();
    let id = backend.test_app_identity();

    let started = engine
        .start_session(StartSessionParams {
            hwnd: id.hwnd,
            pid: id.pid,
            process_creation_time_100ns: id.process_creation_time_100ns,
            requested_mode: None,
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: false,
        })
        .await
        .unwrap();
    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Controls,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();

    // Invoke Apply with an expectation that will time out -> UnknownOutcome!
    let r1 = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: obs.data.state_id.clone(),
            action_id: "act-unknown-1".into(),
            intent: Some("Apply".into()),
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: Some(VerificationExpectation {
                target: Some(ElementLocator::ElementId {
                    element_id: "uia_lbl_result".into(),
                }),
                expect_text_contains: Some("UNMATCHED_EXPECTATION".into()),
                expect_checked: None,
                timeout_ms: Some(120),
            }),
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(r1.status, OutcomeStatus::UnknownOutcome);
    assert!(!r1.retry_safe);
    assert_eq!(backend.state.lock().unwrap().apply_count, 1);

    // Retrying with the same action_id MUST replay UnknownOutcome without invoking Apply again!
    let r2 = engine
        .act(ActParams {
            session_id: started.session_id,
            state_id: obs.data.state_id,
            action_id: "act-unknown-1".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert!(r2.replayed_from_idempotency_cache);
    assert_eq!(r2.status, OutcomeStatus::UnknownOutcome);
    assert_eq!(backend.state.lock().unwrap().apply_count, 1);
}

#[tokio::test]
async fn local_resume_clears_emergency_stop_latch() {
    let (engine, _backend, _overlay) = make_headless_engine();
    let listed = engine.list_windows(ListWindowsParams::default()).unwrap();
    let win = &listed.data.windows[0];

    // Trigger local Emergency Stop -> latches engine and blocks new sessions
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::EmergencyStopTriggered {
            source: "floating_control_bar".into(),
        },
    });

    let blocked = engine
        .start_session(StartSessionParams {
            hwnd: win.identity.hwnd,
            pid: win.identity.pid,
            process_creation_time_100ns: win.identity.process_creation_time_100ns,
            requested_mode: Some(ControlMode::Independent),
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: true,
        })
        .await
        .unwrap_err();
    assert_eq!(blocked.code(), ErrorCode::EmergencyStopped);

    // Local tray ResumeRequested clears the emergency latch so a new session can start
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::ResumeRequested,
    });

    let started = engine
        .start_session(StartSessionParams {
            hwnd: win.identity.hwnd,
            pid: win.identity.pid,
            process_creation_time_100ns: win.identity.process_creation_time_100ns,
            requested_mode: Some(ControlMode::Independent),
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: true,
        })
        .await
        .unwrap();
    assert_eq!(started.effective_mode, ControlMode::Independent);
}

#[tokio::test]
async fn local_tray_mode_preauth_and_live_toggle() {
    let (engine, _backend, _overlay) = make_headless_engine();
    let listed = engine.list_windows(ListWindowsParams::default()).unwrap();
    let win = &listed.data.windows[0];

    // Local user pre-authorizes Foreground Collaboration via System Tray before start_session
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::ModeChangedLocally {
            new_mode: ControlMode::ForegroundCollaboration,
        },
    });

    let started = engine
        .start_session(StartSessionParams {
            hwnd: win.identity.hwnd,
            pid: win.identity.pid,
            process_creation_time_100ns: win.identity.process_creation_time_100ns,
            requested_mode: Some(ControlMode::ForegroundCollaboration),
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: true,
        })
        .await
        .unwrap();
    assert_eq!(started.effective_mode, ControlMode::ForegroundCollaboration);

    // User toggles back to Independent Mode live via Floating Control Bar / Tray
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::ModeChangedLocally {
            new_mode: ControlMode::Independent,
        },
    });
    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Window,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();
    assert_eq!(obs.data.mode, ControlMode::Independent);
}

#[tokio::test]
async fn auto_probe_passes_and_promotes_to_allowlist_and_json_file() {
    let backend = Arc::new(HeadlessDesktopBackend::new());
    let overlay = Arc::new(HeadlessOverlayController::new());
    let unverified_id = WindowIdentity::new(0x0003_0001, 3003, 133_600_000_000);
    {
        let mut st = backend.state.lock().unwrap();
        st.windows.push(WindowInfo {
            identity: unverified_id.clone(),
            title: "Calculator".into(),
            class_name: "ApplicationFrameWindow".into(),
            process_name: "calc.exe".into(),
            app_version: Some("11.2401".into()),
            bounds: PhysicalRect::new(400, 200, 900, 700),
            client_bounds: PhysicalRect::new(408, 240, 892, 692),
            viewport_bounds: None,
            monitor_id: "\\\\.\\DISPLAY1".into(),
            dpi: 144,
            is_foreground: false,
            is_minimized: false,
            is_elevated: false,
            occlusion: WindowOcclusion::Visible,
            occluded_ratio: 0.0,
        });
    }

    let tmp_allowlist =
        std::env::temp_dir().join(format!("acu-test-allowlist-{}.json", uuid::Uuid::new_v4()));

    let engine = ComputerUseEngine::new(
        Arc::clone(&backend) as Arc<dyn DesktopBackend>,
        Arc::clone(&overlay) as Arc<dyn OverlayController>,
        Vec::new(),
        None,
    )
    .with_allowlist_path(tmp_allowlist.clone())
    .with_animate_ms(0);

    let started = engine
        .start_session(StartSessionParams {
            hwnd: unverified_id.hwnd,
            pid: unverified_id.pid,
            process_creation_time_100ns: unverified_id.process_creation_time_100ns,
            requested_mode: Some(ControlMode::Independent),
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: false,
        })
        .await
        .unwrap();

    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Controls,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();

    // 1. With auto-probe disabled (default), unverified calc.exe Button/Invoke is blocked.
    let blocked = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: obs.data.state_id.clone(),
            action_id: "probe-blocked-1".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(blocked.status, OutcomeStatus::Blocked);
    assert_eq!(
        blocked.error_code,
        Some(ErrorCode::UnverifiedControlCapability)
    );
    assert_eq!(backend.state.lock().unwrap().apply_count, 0);

    // 2. Enable Safe Auto-Probe locally & approve saving to allowlist.json.
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::AutoProbeSettingChanged { enabled: true },
    });
    assert!(engine.auto_probe_enabled());
    backend.state.lock().unwrap().high_impact_approve = true;

    let probed = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: obs.data.state_id,
            action_id: "probe-pass-1".into(),
            intent: Some("Probe unverified button".into()),
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(probed.status, OutcomeStatus::Verified);
    assert!(probed.isolation_preserved);
    assert_eq!(backend.state.lock().unwrap().apply_count, 1);

    // Must be promoted in memory AND persisted to allowlist.json.
    assert!(engine.policy_engine().read().unwrap().allowlist.is_allowed(
        "calc.exe",
        Some("11.2401"),
        UiRole::Button,
        UiPattern::Invoke
    ));
    let saved_json = std::fs::read_to_string(&tmp_allowlist).expect("allowlist.json written");
    assert!(saved_json.contains("\"calc.exe\""));
    assert!(saved_json.contains("\"button\""));
    assert!(saved_json.contains("\"invoke\""));

    // 3. Even after disabling auto-probe again, the promoted control remains allowed.
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::AutoProbeSettingChanged { enabled: false },
    });
    let follow_up = engine
        .act(ActParams {
            session_id: started.session_id,
            state_id: probed.new_state_id.unwrap(),
            action_id: "probe-followup-1".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(follow_up.status, OutcomeStatus::Verified);
    assert_eq!(backend.state.lock().unwrap().apply_count, 2);

    let _ = std::fs::remove_file(&tmp_allowlist);
}

#[tokio::test]
async fn auto_probe_isolation_violation_permanently_taints_and_blocks_retry() {
    let (engine, backend, _overlay) = make_headless_engine();
    let rogue_id = WindowIdentity::new(0x0004_0001, 4004, 133_700_000_000);
    {
        let mut st = backend.state.lock().unwrap();
        st.windows.push(WindowInfo {
            identity: rogue_id.clone(),
            title: "Rogue Focus Stealer".into(),
            class_name: "RogueWindow".into(),
            process_name: "rogue-app.exe".into(),
            app_version: Some("1.0.0".into()),
            bounds: PhysicalRect::new(450, 220, 950, 720),
            client_bounds: PhysicalRect::new(458, 260, 942, 712),
            viewport_bounds: None,
            monitor_id: "\\\\.\\DISPLAY1".into(),
            dpi: 144,
            is_foreground: false,
            is_minimized: false,
            is_elevated: false,
            occlusion: WindowOcclusion::Visible,
            occluded_ratio: 0.0,
        });
    }

    let started = engine
        .start_session(StartSessionParams {
            hwnd: rogue_id.hwnd,
            pid: rogue_id.pid,
            process_creation_time_100ns: rogue_id.process_creation_time_100ns,
            requested_mode: Some(ControlMode::Independent),
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: false,
        })
        .await
        .unwrap();

    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Controls,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();

    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::AutoProbeSettingChanged { enabled: true },
    });
    backend
        .state
        .lock()
        .unwrap()
        .simulate_isolation_leak_on_next_action = true;

    let leaked = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: obs.data.state_id,
            action_id: "probe-leak-1".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(leaked.status, OutcomeStatus::Failed);
    assert!(!leaked.isolation_preserved);
    assert_eq!(leaked.error_code, Some(ErrorCode::IsolationViolated));

    // Capability must be permanently tainted and ineligible for auto-probe.
    {
        let policy = engine.policy_engine().read().unwrap();
        assert!(policy.allowlist.is_denied_or_tainted(
            "rogue-app.exe",
            Some("1.0.0"),
            UiRole::Button,
            UiPattern::Invoke
        ));
        assert!(!policy.allowlist.can_auto_probe(
            "rogue-app.exe",
            Some("1.0.0"),
            UiRole::Button,
            UiPattern::Invoke
        ));
    }

    // Resume locally and retry with auto-probe STILL enabled -> must be blocked without probing again!
    let count_before_retry = backend.state.lock().unwrap().apply_count;
    engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::ResumeRequested,
    });
    let (obs2, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Controls,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();
    let blocked_after_taint = engine
        .act(ActParams {
            session_id: started.session_id,
            state_id: obs2.data.state_id,
            action_id: "probe-leak-retry-2".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(blocked_after_taint.status, OutcomeStatus::Blocked);
    assert_eq!(
        blocked_after_taint.error_code,
        Some(ErrorCode::UnverifiedControlCapability)
    );
    assert_eq!(
        backend.state.lock().unwrap().apply_count,
        count_before_retry
    );
}

#[tokio::test]
async fn debounced_target_window_resized_auto_refreshes_element_bounds_and_overlay() {
    let (engine, backend, overlay) = make_headless_engine();
    let _listener = engine.spawn_local_control_listener();
    let id = backend.test_app_identity();

    let started = engine
        .start_session(StartSessionParams {
            hwnd: id.hwnd,
            pid: id.pid,
            process_creation_time_100ns: id.process_creation_time_100ns,
            requested_mode: Some(ControlMode::Independent),
            cdp_ws_url: None,
            cdp_target_id: None,
            show_cursor: true,
        })
        .await
        .unwrap();

    let (obs, _) = engine
        .observe(ObserveParams {
            session_id: started.session_id.clone(),
            scope: ObserveScope::Controls,
            include_screenshot: Some(false),
            include_som: false,
            include_ocr: false,
            ocr_language: None,
            max_uia_depth: 6,
            max_image_width: 1280,
            crop_rect: None,
        })
        .await
        .unwrap();
    let orig_apply_bounds = obs
        .data
        .elements
        .iter()
        .find(|e| e.element_id == "uia_btn_apply")
        .unwrap()
        .bounds;

    // Highlight uia_btn_apply so resize refresh should re-target its updated bounds.
    let _ = engine
        .point_at(PointAtParams {
            session_id: started.session_id.clone(),
            state_id: Some(obs.data.state_id.clone()),
            target: Some(ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            }),
            image_point: None,
            label: Some("Apply".into()),
        })
        .await
        .unwrap();

    // Simulate user moving & resizing the target window by (+120, +80) and +100px width.
    let new_bounds = {
        let mut st = backend.state.lock().unwrap();
        let win = st.windows.iter_mut().find(|w| w.identity == id).unwrap();
        win.bounds = PhysicalRect::new(
            win.bounds.left + 120,
            win.bounds.top + 80,
            win.bounds.right + 220,
            win.bounds.bottom + 140,
        );
        win.client_bounds = PhysicalRect::new(
            win.client_bounds.left + 120,
            win.client_bounds.top + 80,
            win.client_bounds.right + 220,
            win.client_bounds.bottom + 140,
        );
        win.bounds
    };
    let expected_new_apply_bounds = PhysicalRect::new(
        orig_apply_bounds.left + 120,
        orig_apply_bounds.top + 80,
        orig_apply_bounds.right + 120,
        orig_apply_bounds.bottom + 80,
    );

    // Emit debounced TargetWindowResized from overlay.
    overlay.emit_local_event(LocalControlEvent {
        kind: LocalControlEventKind::TargetWindowResized {
            hwnd: id.hwnd,
            bounds: new_bounds,
        },
    });

    // Wait briefly for the spawned async resize-refresh task to update overlay & observation.
    let mut refreshed_overlay = false;
    for _ in 0..40 {
        {
            let states = overlay.states.lock().unwrap();
            if let Some(last) = states.last() {
                if last.target_element_id.as_deref() == Some("uia_btn_apply")
                    && last.target_bbox == Some(expected_new_apply_bounds)
                {
                    refreshed_overlay = true;
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        refreshed_overlay,
        "Overlay should re-target uia_btn_apply to its resized bounds after TargetWindowResized"
    );

    // Next act using the ORIGINAL state_id succeeds seamlessly (no spurious stale_state!).
    let res = engine
        .act(ActParams {
            session_id: started.session_id,
            state_id: obs.data.state_id,
            action_id: "act-after-resize-1".into(),
            intent: Some("Invoke after resize".into()),
            target: ElementLocator::ElementId {
                element_id: "uia_btn_apply".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await
        .unwrap();
    assert_eq!(res.status, OutcomeStatus::Verified);
    assert_eq!(backend.state.lock().unwrap().apply_count, 1);
}

#[tokio::test]
async fn animation_speed_changed_updates_effective_animate_ms_live() {
    let backend = Arc::new(HeadlessDesktopBackend::new());
    let overlay = Arc::new(HeadlessOverlayController::new());
    overlay.set_animation_duration_ms(260);

    // Live-configured engine obeys overlay initial speed and live AnimationSpeedChanged events.
    let live_engine = ComputerUseEngine::new(
        Arc::clone(&backend) as Arc<dyn DesktopBackend>,
        Arc::clone(&overlay) as Arc<dyn OverlayController>,
        Vec::new(),
        None,
    )
    .with_animate_ms(260);
    assert_eq!(live_engine.effective_animate_ms(), 260);

    live_engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::AnimationSpeedChanged { animate_ms: 750 },
    });
    assert_eq!(live_engine.effective_animate_ms(), 750);

    live_engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::AnimationSpeedChanged { animate_ms: 260 },
    });
    assert_eq!(live_engine.effective_animate_ms(), 260);

    // Headless test engine configured with animate_ms=0 stays instantaneous (0ms) even if event arrives.
    let fast_engine = ComputerUseEngine::new(
        Arc::clone(&backend) as Arc<dyn DesktopBackend>,
        Arc::clone(&overlay) as Arc<dyn OverlayController>,
        Vec::new(),
        None,
    )
    .with_animate_ms(0);
    fast_engine.handle_local_control_event(LocalControlEvent {
        kind: LocalControlEventKind::AnimationSpeedChanged { animate_ms: 750 },
    });
    assert_eq!(fast_engine.effective_animate_ms(), 0);
}
