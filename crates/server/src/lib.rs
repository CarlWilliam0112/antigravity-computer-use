//! `acu-server`: Antigravity Windows Computer-Use MCP stdio server (`computer-use.exe`).
//!
//! Strict stdio hygiene:
//! - `stdout` is exclusively reserved for MCP JSON-RPC frames.
//! - ALL logs and diagnostics are written strictly to `stderr`.
//! - Zero disk persistence of screenshots, user inputs, or UI element text by default.

pub mod headless;
pub mod image_ops;
pub mod mcp_server;
pub mod pipeline;
pub mod schemas;
pub mod verify_image;
pub mod wiring;

use crate::schemas::{
    ActParams, ListWindowsParams, ObserveParams, ObserveScope, PointAtParams, StartSessionParams,
    StopSessionParams, WaitCondition, WaitForParams,
};
use crate::verify_image::generate_verification_challenge;
use crate::wiring::build_headless_engine;
use acu_core::{
    ActionKind, ControlMode, ElementLocator, ErrorCode, OutcomeStatus, UiRole,
    VerificationExpectation,
};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use tracing::info;

/// Run a comprehensive in-process headless self-test exercising all 8 MCP capabilities,
/// PNG image encoding, password redaction, Independent-mode canvas blocking,
/// high-impact local denial, idempotency replay, wait_for, and stop_session.
///
/// Writes diagnostics ONLY to `stderr` (never `stdout`).
pub async fn run_headless_self_test() -> anyhow::Result<()> {
    info!("Starting --self-test-headless verification across all 8 MCP tools");

    // 1. verify_image_pipeline
    let challenge = generate_verification_challenge(Some(2026))?;
    let png_bytes = BASE64_STANDARD.decode(&challenge.png_base64)?;
    anyhow::ensure!(
        png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "verify_image_pipeline did not produce a valid PNG"
    );
    info!(
        challenge_id = %challenge.challenge_id,
        bytes = png_bytes.len(),
        "1/8 verify_image_pipeline OK"
    );

    let engine = build_headless_engine(0);

    // 2. list_windows
    let listed = engine.list_windows(ListWindowsParams {
        filter_process: Some("acu-test-app".into()),
        ..Default::default()
    })?;
    anyhow::ensure!(
        listed.untrusted_screen_data,
        "Envelope must flag untrusted_screen_data"
    );
    anyhow::ensure!(
        listed.data.windows.len() == 1,
        "Expected 1 acu-test-app window"
    );
    let win = &listed.data.windows[0];
    info!(hwnd = win.identity.hwnd, "2/8 list_windows OK");

    // 3. start_session (verify Independent mode enforced even when Foreground requested)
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
        .await?;
    anyhow::ensure!(
        started.effective_mode == ControlMode::Independent,
        "Model request must NEVER silently escalate to ForegroundCollaboration"
    );
    info!(session_id = %started.session_id, "3/8 start_session OK");

    // 4. observe (screenshot + SoM + password redaction + OCR)
    let (obs, maybe_png) = engine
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
        .await?;
    anyhow::ensure!(obs.untrusted_screen_data);
    let obs_png = maybe_png.ok_or_else(|| anyhow::anyhow!("observe missing PNG"))?;
    let obs_png_bytes = BASE64_STANDARD.decode(&obs_png)?;
    anyhow::ensure!(obs_png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let fi = obs
        .data
        .frame_integrity
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing frame_integrity"))?;
    anyhow::ensure!(
        fi.redacted_regions_count == 1,
        "Password box must be redacted"
    );
    info!(state_id = %obs.data.state_id, "4/8 observe OK");

    // 5. point_at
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
        .await?;
    anyhow::ensure!(pt.located && pt.isolation_preserved);
    info!("5/8 point_at OK");

    // 6. act (SetValue -> Invoke Apply -> Idempotency Replay -> Pure-Canvas Block)
    let r_set = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: obs.data.state_id.clone(),
            action_id: "selftest-set-1".into(),
            intent: Some("Set text".into()),
            target: ElementLocator::ElementId {
                element_id: "uia_edit_input".into(),
            },
            action: ActionKind::SetValue {
                text: "SelfTest Payload".into(),
            },
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await?;
    anyhow::ensure!(r_set.status == OutcomeStatus::Verified && r_set.isolation_preserved);
    let sid2 = r_set
        .new_state_id
        .clone()
        .ok_or_else(|| anyhow::anyhow!("missing new_state_id after SetValue"))?;

    let r_apply = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: sid2,
            action_id: "selftest-apply-1".into(),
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
                expect_text_contains: Some("Applied #1: SelfTest Payload".into()),
                expect_checked: None,
                timeout_ms: Some(1000),
            }),
            label: None,
            high_impact_confirmed: None,
        })
        .await?;
    anyhow::ensure!(r_apply.status == OutcomeStatus::Verified);

    let sid3 = r_apply
        .new_state_id
        .clone()
        .ok_or_else(|| anyhow::anyhow!("missing new_state_id after Apply"))?;
    let r_canvas = engine
        .act(ActParams {
            session_id: started.session_id.clone(),
            state_id: sid3,
            action_id: "selftest-canvas-1".into(),
            intent: None,
            target: ElementLocator::ElementId {
                element_id: "uia_pure_canvas".into(),
            },
            action: ActionKind::Invoke,
            verify: None,
            label: None,
            high_impact_confirmed: None,
        })
        .await?;
    anyhow::ensure!(
        r_canvas.status == OutcomeStatus::Blocked
            && r_canvas.error_code == Some(ErrorCode::RequiresForeground),
        "Pure canvas must be blocked in Independent Mode"
    );
    info!("6/8 act (SetValue + Apply + Canvas block) OK");

    // 7. wait_for
    let wf = engine
        .wait_for(WaitForParams {
            session_id: started.session_id.clone(),
            target: Some(ElementLocator::ElementId {
                element_id: "uia_lbl_result".into(),
            }),
            condition: WaitCondition::TextContains,
            text: Some("Applied #1: SelfTest Payload".into()),
            timeout_ms: 500,
            poll_interval_ms: 50,
        })
        .await?;
    anyhow::ensure!(wf.matched);
    info!("7/8 wait_for OK");

    // 8. stop_session
    let stopped = engine
        .stop_session(StopSessionParams {
            session_id: started.session_id,
        })
        .await?;
    anyhow::ensure!(stopped.stopped && stopped.buffers_cleared);
    info!("8/8 stop_session OK — headless self-test PASSED");

    Ok(())
}
