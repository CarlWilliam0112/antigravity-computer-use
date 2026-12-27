//! 7-step closed-loop execution pipeline (`Observe -> Locate -> Decide -> Present -> Act -> Verify -> Recover`)
//! and server-owned session lifecycle manager.

use crate::headless::BackendActionAdapter;
use crate::image_ops::{build_preview_snapshot, process_observation_screenshot};
use crate::schemas::{
    ActParams, CapabilitySummary, FrameIntegrityReport, LaunchBrowserOutput, LaunchBrowserParams,
    LaunchElectronAppOutput, LaunchElectronAppParams, ListWindowsData, ListWindowsParams,
    ObserveData, ObserveParams, ObserveScope, PointAtOutput, PointAtParams, StartSessionOutput,
    StartSessionParams, StopSessionOutput, StopSessionParams, WaitCondition, WaitForOutput,
    WaitForParams,
};
use crate::verify_image::hex_lower;
use acu_core::{
    classify_high_impact, enforce_password_redaction, sanitize_untrusted_text, ActionAdapter,
    ActionKind, ActionResult, ActionTier, AcuError, CapabilityAllowlist, CapabilityKey, CdpBinding,
    ControlMode, CursorPhase, CursorVisibility, DesktopBackend, ElementLocator, ElementSource,
    ErrorCode, HighImpactKind, IdempotencyStore, ImageMapping, LocalControlEvent,
    LocalControlEventKind, LocatedTarget, OutcomeStatus, OverlayController, PhysicalPoint,
    PhysicalRect, PolicyDecision, PolicyEngine, SessionConfig, SessionState, SessionStatus,
    UiElement, UiPattern, UiRole, UntrustedObservationEnvelope, VerificationExpectation,
    VirtualCursorState, WindowIdentity, WindowInfo, WindowOcclusion,
};
use async_trait::async_trait;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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
    last_highlighted_element_id: Option<String>,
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
    shutdown_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    policy: RwLock<PolicyEngine>,
    allowlist_path: Option<PathBuf>,
    auto_probe_enabled: AtomicBool,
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
    live_animate_ms_override: AtomicU32,
}

impl ComputerUseEngine {
    pub fn new(
        backend: Arc<dyn DesktopBackend>,
        overlay: Arc<dyn OverlayController>,
        extra_adapters: Vec<Arc<dyn ActionAdapter>>,
        cdp_factory: Option<Arc<dyn CdpAdapterFactory>>,
    ) -> Arc<Self> {
        let initial_auto_probe = overlay.auto_probe_enabled();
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
            shutdown_hook: None,
            policy: RwLock::new(PolicyEngine::default()),
            allowlist_path: None,
            auto_probe_enabled: AtomicBool::new(initial_auto_probe),
            local_authorized_mode: RwLock::new(ControlMode::Independent),
            session: Mutex::new(None),
            idempotency: Mutex::new(IdempotencyStore::default()),
            emergency_latched: AtomicBool::new(false),
            emergency_reason: Mutex::new(None),
            op_lock: AsyncMutex::new(()),
            animate_ms: 260,
            live_animate_ms_override: AtomicU32::new(0),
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

    pub fn with_shutdown_hook(
        self: Arc<Self>,
        shutdown_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Arc<Self> {
        let engine = Arc::try_unwrap(self).unwrap_or_else(|arc| {
            panic!(
                "with_shutdown_hook must be called before cloning Arc (strong_count={})",
                Arc::strong_count(&arc)
            )
        });
        Arc::new(Self {
            shutdown_hook,
            ..engine
        })
    }

    pub fn with_allowlist_path(self: Arc<Self>, allowlist_path: PathBuf) -> Arc<Self> {
        let engine = Arc::try_unwrap(self).unwrap_or_else(|arc| {
            panic!(
                "with_allowlist_path must be called before cloning Arc (strong_count={})",
                Arc::strong_count(&arc)
            )
        });
        Arc::new(Self {
            allowlist_path: Some(allowlist_path),
            ..engine
        })
    }

    /// Compute the active cursor animation duration in milliseconds.
    /// Returns `0` when configured for headless/instantaneous tests (`animate_ms == 0`);
    /// otherwise obeys live tray speed changes (`AnimationSpeedChanged`) and `overlay.animation_duration_ms()`.
    pub fn effective_animate_ms(&self) -> u32 {
        if self.animate_ms == 0 {
            return 0;
        }
        let overridden = self.live_animate_ms_override.load(Ordering::Acquire);
        if overridden > 0 {
            return overridden;
        }
        let overlay_ms = self.overlay.animation_duration_ms();
        if overlay_ms > 0 {
            overlay_ms
        } else {
            self.animate_ms
        }
    }

    /// Whether Independent-Mode Safe Auto-Probe for unverified controls is currently enabled.
    pub fn auto_probe_enabled(&self) -> bool {
        self.auto_probe_enabled.load(Ordering::Acquire)
    }

    /// Gracefully tear down any active session, overlay resources (tray icon & global hotkey),
    /// and intervention hooks so the server exits cleanly with exit code 0.
    pub fn shutdown(&self) {
        {
            let mut active_slot = self.session.lock().unwrap();
            if let Some(mut active) = active_slot.take() {
                let _ = active.cancel_tx.send(true);
                let sid = active.state.session_id.clone();
                active.state.stop_and_wipe();
                active.latest_image_mapping = None;
                active.last_highlighted_element_id = None;
                active.cdp_adapter = None;
                self.idempotency.lock().unwrap().clear_session(&sid);
            }
        }
        let _ = self.backend.set_user_intervention_monitor(false);
        if let Some(ref hook) = self.stop_cleanup_hook {
            hook();
        }
        let _ = self.overlay.update_background_preview(None);
        if let Some(ref hook) = self.shutdown_hook {
            hook();
        }
    }

    /// Spawn background listener that reacts immediately to local tray/panel/hotkey/intervention events.
    pub fn spawn_local_control_listener(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let engine = Arc::clone(self);
        let mut rx = engine.overlay.subscribe_control_events();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if let LocalControlEventKind::TargetWindowResized { hwnd, bounds } = ev.kind
                        {
                            let engine_clone = Arc::clone(&engine);
                            tokio::spawn(async move {
                                engine_clone
                                    .refresh_observation_after_resize(hwnd, bounds)
                                    .await;
                            });
                        } else {
                            engine.handle_local_control_event(ev);
                        }
                    }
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
            LocalControlEventKind::TargetWindowResized { hwnd, bounds } => {
                info!(
                    hwnd = format!("0x{hwnd:X}"),
                    ?bounds,
                    "TargetWindowResized received synchronously (handled asynchronously by local control listener)"
                );
            }
            LocalControlEventKind::AnimationSpeedChanged { animate_ms } => {
                info!(animate_ms, "Cursor animation speed updated locally");
                self.live_animate_ms_override
                    .store(animate_ms, Ordering::Release);
            }
            LocalControlEventKind::AutoProbeSettingChanged { enabled } => {
                info!(
                    enabled,
                    "Independent-mode Safe Auto-Probe setting updated locally"
                );
                self.auto_probe_enabled.store(enabled, Ordering::Release);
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
}

mod act;
mod observe;
mod session;
#[cfg(test)]
mod tests;

impl ComputerUseEngine {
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
