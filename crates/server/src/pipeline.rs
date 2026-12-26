//! 7-step closed-loop execution pipeline (`Observe -> Locate -> Decide -> Present -> Act -> Verify -> Recover`)
//! and server-owned session lifecycle manager.

use crate::headless::BackendActionAdapter;
use crate::image_ops::{build_preview_snapshot, process_observation_screenshot};
use crate::schemas::{
    ActParams, CapabilitySummary, FrameIntegrityReport, LaunchBrowserOutput, LaunchBrowserParams,
    ListWindowsData, ListWindowsParams, ObserveData, ObserveParams, ObserveScope, PointAtOutput,
    PointAtParams, StartSessionOutput, StartSessionParams, StopSessionOutput, StopSessionParams,
    WaitCondition, WaitForOutput, WaitForParams,
};
use crate::verify_image::hex_lower;
use acu_core::{
    enforce_password_redaction, sanitize_untrusted_text, ActionAdapter, ActionKind, ActionResult,
    ActionTier, AcuError, CdpBinding, ControlMode, CursorPhase, CursorVisibility, DesktopBackend,
    ElementLocator, ElementSource, ErrorCode, HighImpactKind, IdempotencyStore, ImageMapping,
    LocalControlEvent, LocalControlEventKind, LocatedTarget, OutcomeStatus, OverlayController,
    PhysicalPoint, PhysicalRect, PolicyDecision, PolicyEngine, SessionConfig, SessionState,
    SessionStatus, UiElement, UiPattern, UiRole, UntrustedObservationEnvelope,
    VerificationExpectation, VirtualCursorState, WindowIdentity, WindowInfo, WindowOcclusion,
};
use async_trait::async_trait;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Mutex as AsyncMutex};
use tracing::{info, warn};

/// Maximum physical-pixel drift allowed between `observe` and post-animation TOCTOU re-verify.
const TOCTOU_MAX_DRIFT_PX: i32 = 8;

/// Dynamic Tier 1 CDP adapter handle exposing both `ActionAdapter` and `observe_dom`.
#[async_trait]
pub trait CdpSessionAdapter: ActionAdapter {
    async fn observe_dom(&self, window: &WindowInfo) -> Result<Vec<UiElement>, AcuError>;
}

/// Factory trait so `acu-adapters`'s concrete `CdpAdapter` can be attached dynamically
/// when a session supplies a user-authorized loopback `CdpBinding`.
#[async_trait]
pub trait CdpAdapterFactory: Send + Sync {
    async fn connect(&self, binding: &CdpBinding) -> Result<Arc<dyn CdpSessionAdapter>, AcuError>;
}

struct ActiveSession {
    state: SessionState,
    latest_image_mapping: Option<ImageMapping>,
    cdp_adapter: Option<Arc<dyn CdpSessionAdapter>>,
    cancel_tx: watch::Sender<bool>,
}

struct RunnableSessionSnapshot {
    target_identity: WindowIdentity,
    mode: ControlMode,
    status: SessionStatus,
    prev_frame_hash: Option<[u8; 32]>,
    cdp_adapter: Option<Arc<dyn CdpSessionAdapter>>,
}

pub struct ComputerUseEngine {
    backend: Arc<dyn DesktopBackend>,
    overlay: Arc<dyn OverlayController>,
    extra_adapters: RwLock<Vec<Arc<dyn ActionAdapter>>>,
    fallback_adapter: Arc<dyn ActionAdapter>,
    cdp_factory: Option<Arc<dyn CdpAdapterFactory>>,
    capture_exclusion_query: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    stop_cleanup_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    policy: RwLock<PolicyEngine>,
    /// User's locally authorized control mode via System Tray / Floating Control Bar.
    /// Defaults to `ControlMode::Independent`; NEVER mutable by MCP parameters alone.
    local_authorized_mode: RwLock<ControlMode>,
    session: Mutex<Option<ActiveSession>>,
    idempotency: Mutex<IdempotencyStore>,
    emergency_latched: AtomicBool,
    emergency_reason: Mutex<Option<String>>,
    /// Serializes mutating operations (`act`, `point_at`, `start_session`, `stop_session`).
    op_lock: AsyncMutex<()>,
    animate_ms: u32,
}

impl ComputerUseEngine {
    pub fn new(
        backend: Arc<dyn DesktopBackend>,
        overlay: Arc<dyn OverlayController>,
        extra_adapters: Vec<Arc<dyn ActionAdapter>>,
        cdp_factory: Option<Arc<dyn CdpAdapterFactory>>,
    ) -> Arc<Self> {
        let fallback_adapter: Arc<dyn ActionAdapter> =
            Arc::new(BackendActionAdapter::new(Arc::clone(&backend)));
        Arc::new(Self {
            backend,
            overlay,
            extra_adapters: RwLock::new(extra_adapters),
            fallback_adapter,
            cdp_factory,
            capture_exclusion_query: None,
            stop_cleanup_hook: None,
            policy: RwLock::new(PolicyEngine::default()),
            local_authorized_mode: RwLock::new(ControlMode::Independent),
            session: Mutex::new(None),
            idempotency: Mutex::new(IdempotencyStore::default()),
            emergency_latched: AtomicBool::new(false),
            emergency_reason: Mutex::new(None),
            op_lock: AsyncMutex::new(()),
            animate_ms: 260,
        })
    }

    pub fn with_animate_ms(self: Arc<Self>, animate_ms: u32) -> Arc<Self> {
        let engine = Arc::try_unwrap(self).unwrap_or_else(|arc| {
            panic!(
                "with_animate_ms must be called before cloning Arc (strong_count={})",
                Arc::strong_count(&arc)
            )
        });
        Arc::new(Self {
            animate_ms,
            ..engine
        })
    }

    pub fn with_hooks(
        self: Arc<Self>,
        capture_exclusion_query: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        stop_cleanup_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Arc<Self> {
        let engine = Arc::try_unwrap(self).unwrap_or_else(|arc| {
            panic!(
                "with_hooks must be called before cloning Arc (strong_count={})",
                Arc::strong_count(&arc)
            )
        });
        Arc::new(Self {
            capture_exclusion_query,
            stop_cleanup_hook,
            ..engine
        })
    }

    /// Spawn background listener that reacts immediately to local tray/panel/hotkey/intervention events.
    pub fn spawn_local_control_listener(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let engine = Arc::clone(self);
        let mut rx = engine.overlay.subscribe_control_events();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => engine.handle_local_control_event(ev),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!(skipped = n, "Local control event receiver lagged");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    /// Process a local user control event originating ONLY from the tray/hotkey/OS hook.
    pub fn handle_local_control_event(&self, event: LocalControlEvent) {
        match event.kind {
            LocalControlEventKind::PauseRequested { reason } => {
                info!(%reason, "Local pause requested");
                let mut guard = self.session.lock().unwrap();
                if let Some(active) = guard.as_mut() {
                    active.state.pause(reason.clone());
                    let _ = active.cancel_tx.send(true);
                    let _ = self.backend.set_user_intervention_monitor(false);
                    let _ = self
                        .overlay
                        .trigger_feedback(CursorPhase::Paused, Some(format!("已暂停: {reason}")));
                }
            }
            LocalControlEventKind::ResumeRequested => {
                info!("Local resume requested (clears pause and emergency-stop latch)");
                self.clear_emergency_latch_locally();
                let mut guard = self.session.lock().unwrap();
                if let Some(active) = guard.as_mut() {
                    if active.state.resume_locally().is_ok() {
                        let _ = active.cancel_tx.send(false);
                        let _ = self.backend.set_user_intervention_monitor(
                            active.state.mode.allows_foreground_input(),
                        );
                        let _ = self
                            .overlay
                            .trigger_feedback(CursorPhase::Idle, Some("AI".into()));
                    }
                }
            }
            LocalControlEventKind::EmergencyStopTriggered { source } => {
                warn!(%source, "EMERGENCY STOP triggered locally");
                self.emergency_latched.store(true, Ordering::SeqCst);
                *self.emergency_reason.lock().unwrap() = Some(source.clone());
                *self.local_authorized_mode.write().unwrap() = ControlMode::Independent;
                let _ = self.backend.set_user_intervention_monitor(false);
                if let Some(ref hook) = self.stop_cleanup_hook {
                    hook();
                }
                let mut guard = self.session.lock().unwrap();
                if let Some(active) = guard.as_mut() {
                    active.state.emergency_stop(source.clone());
                    let _ = active.cancel_tx.send(true);
                }
                let _ = self.overlay.update_background_preview(None);
                let _ = self.overlay.trigger_feedback(
                    CursorPhase::EmergencyStopped,
                    Some(format!("紧急停止: {source}")),
                );
            }
            LocalControlEventKind::ModeChangedLocally { new_mode } => {
                info!(?new_mode, "ControlMode changed locally by user");
                *self.local_authorized_mode.write().unwrap() = new_mode;
                let mut guard = self.session.lock().unwrap();
                if let Some(active) = guard.as_mut() {
                    if active.state.set_mode_locally(new_mode).is_ok() {
                        if new_mode.allows_foreground_input() {
                            acu_windows_desktop::bring_window_to_foreground(
                                active.state.target_identity.hwnd,
                            );
                        }
                        let _ = self
                            .backend
                            .set_user_intervention_monitor(new_mode.allows_foreground_input());
                        let label = if new_mode.allows_foreground_input() {
                            "AI 接管中"
                        } else {
                            "AI"
                        };
                        let _ = self
                            .overlay
                            .trigger_feedback(CursorPhase::Idle, Some(label.into()));
                    }
                }
            }
            LocalControlEventKind::UserInterventionDetected => {
                warn!("User mouse/keyboard intervention detected in Foreground mode -> pausing AI");
                let mut guard = self.session.lock().unwrap();
                if let Some(active) = guard.as_mut() {
                    active.state.pause("用户接管");
                    let _ = active.cancel_tx.send(true);
                    let _ = self.backend.set_user_intervention_monitor(false);
                    let _ = self
                        .overlay
                        .trigger_feedback(CursorPhase::Paused, Some("已暂停: 用户接管".into()));
                }
            }
        }
    }

    /// Clear local emergency-stop latch (callable ONLY from local control / test harness).
    pub fn clear_emergency_latch_locally(&self) {
        self.emergency_latched.store(false, Ordering::SeqCst);
        *self.emergency_reason.lock().unwrap() = None;
    }

    pub fn policy_engine(&self) -> &RwLock<PolicyEngine> {
        &self.policy
    }

    // ========================================================================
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

        let anim_start = Instant::now();
        let overlay_clone = Arc::clone(&self.overlay);
        let anim_ms = self.animate_ms;
        tokio::task::spawn_blocking(move || overlay_clone.update_state(cursor_state, anim_ms))
            .await
            .map_err(|e| AcuError::new(ErrorCode::InternalError, e.to_string()))??;
        let remaining =
            Duration::from_millis(self.animate_ms as u64).saturating_sub(anim_start.elapsed());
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
                let res =
                    ActionResult::blocked(&params.action_id, code, HighImpactKind::None, reason);
                self.record_idempotency(&params.session_id, &params.action_id, &res);
                return Ok(res);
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
        let anim_start = Instant::now();
        let overlay_clone = Arc::clone(&self.overlay);
        let anim_ms = self.animate_ms;
        let _ =
            tokio::task::spawn_blocking(move || overlay_clone.update_state(present_state, anim_ms))
                .await;

        let remaining =
            Duration::from_millis(self.animate_ms as u64).saturating_sub(anim_start.elapsed());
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
    // Internal helpers
    // ========================================================================

    fn check_session_runnable(
        &self,
        session_id: &str,
    ) -> Result<RunnableSessionSnapshot, AcuError> {
        let guard = self.session.lock().unwrap();
        let active = guard
            .as_ref()
            .ok_or_else(|| AcuError::new(ErrorCode::SessionNotFound, "No active session."))?;
        if active.state.session_id != session_id {
            return Err(AcuError::new(
                ErrorCode::SessionNotFound,
                format!("Session '{session_id}' not found."),
            ));
        }
        active.state.ensure_runnable()?;
        Ok(RunnableSessionSnapshot {
            target_identity: active.state.target_identity.clone(),
            mode: active.state.mode,
            status: active.state.status,
            prev_frame_hash: active
                .state
                .latest_observation
                .as_ref()
                .and_then(|o| o.last_frame_hash),
            cdp_adapter: active.cdp_adapter.clone(),
        })
    }

    async fn collect_elements(
        &self,
        window: &WindowInfo,
        max_depth: usize,
        cdp_adapter: Option<&Arc<dyn CdpSessionAdapter>>,
    ) -> Result<Vec<UiElement>, AcuError> {
        let mut elements = Vec::new();
        if let Some(adapter) = cdp_adapter {
            match adapter.observe_dom(window).await {
                Ok(dom_els) => elements.extend(dom_els),
                Err(err) => warn!(?err, "CDP DOM observation failed; continuing with UIA"),
            }
        }
        let uia_els = self
            .backend
            .inspect_uia_tree(&window.identity, max_depth)
            .await?;
        elements.extend(uia_els);
        Ok(elements)
    }

    async fn locate_target(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
        cdp_adapter: Option<&Arc<dyn CdpSessionAdapter>>,
    ) -> Result<Option<LocatedTarget>, AcuError> {
        // Priority 1: Authorized CDP adapter
        if let Some(cdp) = cdp_adapter {
            if let Some(found) = cdp.locate(window, elements, locator).await? {
                return Ok(Some(found));
            }
        }
        // Priority 2: Registered adapters from acu-adapters (cloned out of RwLock before await)
        let registered: Vec<Arc<dyn ActionAdapter>> = self.extra_adapters.read().unwrap().clone();
        for adapter in registered {
            if let Some(found) = adapter.locate(window, elements, locator).await? {
                return Ok(Some(found));
            }
        }
        // Priority 3: Built-in fallback locator over elements/coords
        self.fallback_adapter
            .locate(window, elements, locator)
            .await
    }

    async fn dispatch_action(
        &self,
        window: &WindowInfo,
        target: &LocatedTarget,
        action: &ActionKind,
        mode: ControlMode,
        selected_tier: ActionTier,
        cdp_adapter: Option<&Arc<dyn CdpSessionAdapter>>,
    ) -> Result<(OutcomeStatus, String), AcuError> {
        if selected_tier == ActionTier::AppApiOrCdp {
            if let Some(cdp) = cdp_adapter {
                return cdp.execute(window, target, action, mode).await;
            }
        }

        let registered: Vec<Arc<dyn ActionAdapter>> = self.extra_adapters.read().unwrap().clone();
        if let Some(adapter) = registered.into_iter().find(|a| a.tier() == selected_tier) {
            return adapter.execute(window, target, action, mode).await;
        }

        self.fallback_adapter
            .execute(window, target, action, mode)
            .await
    }

    async fn update_occluded_preview(
        &self,
        identity: &WindowIdentity,
        elements: &[UiElement],
        target_bbox: Option<PhysicalRect>,
        cursor_pt: PhysicalPoint,
        label: Option<&str>,
    ) {
        let overlay_hwnds = self.overlay.overlay_hwnds();
        if let Ok(frame) = self
            .backend
            .capture_window(identity, &overlay_hwnds, None)
            .await
        {
            let full_label = label
                .map(|l| format!("后台 · {l}"))
                .or_else(|| Some("后台".into()));
            if let Ok(snapshot) =
                build_preview_snapshot(&frame, elements, target_bbox, cursor_pt, full_label)
            {
                let _ = self.overlay.update_background_preview(Some(snapshot));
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

    fn save_refreshed_observation(
        &self,
        session_id: &str,
        window: WindowInfo,
        elements: Vec<UiElement>,
    ) -> Option<String> {
        let mut guard = self.session.lock().unwrap();
        let active = guard.as_mut()?;
        if active.state.session_id != session_id {
            return None;
        }
        active.state.record_observation(window, elements, None).ok()
    }

    fn record_idempotency(&self, session_id: &str, action_id: &str, result: &ActionResult) {
        self.idempotency
            .lock()
            .unwrap()
            .insert(session_id, action_id, result.clone());
    }
}

fn bounds_drifted(before: PhysicalRect, after: PhysicalRect) -> bool {
    (before.left - after.left).abs() > TOCTOU_MAX_DRIFT_PX
        || (before.top - after.top).abs() > TOCTOU_MAX_DRIFT_PX
        || (before.right - after.right).abs() > TOCTOU_MAX_DRIFT_PX
        || (before.bottom - after.bottom).abs() > TOCTOU_MAX_DRIFT_PX
}

fn element_contains_text(el: &UiElement, needle_lc: &str) -> bool {
    if el.name.to_lowercase().contains(needle_lc) {
        return true;
    }
    if let Some(ref val) = el.value_preview {
        if val.to_lowercase().contains(needle_lc) {
            return true;
        }
    }
    false
}

fn compute_elements_fingerprint(title: &str, elements: &[UiElement]) -> String {
    let mut s = String::from(title);
    for el in elements {
        s.push('|');
        s.push_str(&el.element_id);
        s.push(':');
        s.push_str(&el.name);
        if let Some(ref v) = el.value_preview {
            s.push('=');
            s.push_str(v);
        }
        for flag in &el.state_flags {
            s.push('#');
            s.push_str(flag);
        }
    }
    s
}

#[cfg(test)]
mod tests {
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
}
