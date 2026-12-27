use crate::action::{ActionKind, ActionTier, OutcomeStatus};
use crate::cursor::{CursorPhase, PreviewSnapshot, VirtualCursorState};
use crate::element::{ElementLocator, OcrResult, UiElement};
use crate::error::AcuError;
use crate::geometry::{MonitorInfo, PhysicalPoint, PhysicalRect};
use crate::mode::ControlMode;
use crate::policy::IsolationSnapshot;
use crate::window::{WindowIdentity, WindowInfo, WindowOcclusion};
use async_trait::async_trait;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMethod {
    PrintWindowRenderFullContent,
    WindowsGraphicsCapture,
    DesktopMonitorBitBlt,
}

#[derive(Debug, Clone)]
pub struct CaptureFrame {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8 pixels in RAM only (zero disk persistence by default).
    pub rgba_pixels: Vec<u8>,
    pub capture_origin: PhysicalRect,
    pub frame_hash_sha256: [u8; 32],
    pub used_overlay_hide_fallback: bool,
    pub capture_method: CaptureMethod,
}

#[derive(Debug, Clone)]
pub struct LocatedTarget {
    pub element: Option<UiElement>,
    pub target_point: PhysicalPoint,
    pub target_bbox: PhysicalRect,
    pub recommended_tier: ActionTier,
    pub occlusion: WindowOcclusion,
}

#[derive(Debug, Clone)]
pub struct LocalControlEvent {
    pub kind: LocalControlEventKind,
}

#[derive(Debug, Clone)]
pub enum LocalControlEventKind {
    PauseRequested { reason: String },
    ResumeRequested,
    EmergencyStopTriggered { source: String },
    ModeChangedLocally { new_mode: ControlMode },
    UserInterventionDetected,
    TargetWindowResized { hwnd: u64, bounds: PhysicalRect },
    AnimationSpeedChanged { animate_ms: u32 },
    AutoProbeSettingChanged { enabled: bool },
}

/// Implemented by `acu-windows-desktop`.
#[async_trait]
pub trait DesktopBackend: Send + Sync {
    fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>, AcuError>;
    fn list_windows(&self) -> Result<Vec<WindowInfo>, AcuError>;
    fn inspect_window(&self, identity: &WindowIdentity) -> Result<WindowInfo, AcuError>;
    fn verify_window_identity(&self, identity: &WindowIdentity) -> Result<(), AcuError>;
    fn snapshot_isolation(&self, target: &WindowIdentity) -> Result<IsolationSnapshot, AcuError>;
    fn verify_isolation_preserved(
        &self,
        before: &IsolationSnapshot,
        after: &IsolationSnapshot,
    ) -> Result<(), AcuError>;

    /// Query UIA elements on dedicated COM MTA worker thread (with timeout & restart isolation).
    async fn inspect_uia_tree(
        &self,
        identity: &WindowIdentity,
        max_depth: usize,
    ) -> Result<Vec<UiElement>, AcuError>;

    /// Execute a verified UIA pattern on dedicated COM MTA worker thread.
    async fn execute_uia_action(
        &self,
        identity: &WindowIdentity,
        element: &UiElement,
        action: &ActionKind,
    ) -> Result<String, AcuError>;

    /// Capture window (preferring PrintWindow PW_RENDERFULLCONTENT / WGC) excluding overlay HWNDs.
    async fn capture_window(
        &self,
        identity: &WindowIdentity,
        overlay_hwnds: &[u64],
        hide_overlay_cb: Option<&(dyn Fn(bool) + Send + Sync)>,
    ) -> Result<CaptureFrame, AcuError>;

    /// Run Windows.Media.Ocr on a captured frame (in-memory).
    async fn run_ocr(
        &self,
        frame: &CaptureFrame,
        preferred_lang: Option<&str>,
    ) -> Result<OcrResult, AcuError>;

    fn list_ocr_languages(&self) -> Vec<String>;

    /// Foreground Collaboration Mode ONLY: SendInput click/drag/scroll/hotkey.
    async fn execute_foreground_input(&self, action: &ActionKind) -> Result<(), AcuError>;

    /// Enable/disable low-level mouse/keyboard intervention hook (active ONLY in ForegroundCollaboration).
    fn set_user_intervention_monitor(&self, enabled: bool) -> Result<(), AcuError>;

    /// Native local confirmation dialog for High-Impact actions (runs out-of-band from MCP).
    async fn request_local_high_impact_confirmation(&self, summary: &str)
        -> Result<bool, AcuError>;
}

/// Implemented by `acu-overlay`.
pub trait OverlayController: Send + Sync {
    /// Returns all overlay & preview HWNDs so capture engine can verify exclusion / fallback hide.
    fn overlay_hwnds(&self) -> Vec<u64>;
    /// Immediately hide or restore overlay windows (used only if `WDA_EXCLUDEFROMCAPTURE` self-test fails).
    fn set_capture_hidden(&self, hidden: bool);
    /// Push updated cursor state and smoothly animate to `state.position`.
    fn update_state(&self, state: VirtualCursorState, animate_ms: u32) -> Result<(), AcuError>;
    /// Update the non-activating `"后台"` (Background) occlusion preview thumbnail.
    fn update_background_preview(&self, preview: Option<PreviewSnapshot>) -> Result<(), AcuError>;
    /// Trigger visual ripple / checkmark / warning / pause feedback.
    fn trigger_feedback(&self, phase: CursorPhase, label: Option<String>) -> Result<(), AcuError>;
    /// Subscribe to local tray/panel/hotkey control events.
    fn subscribe_control_events(&self) -> tokio::sync::broadcast::Receiver<LocalControlEvent>;
    /// Report configured emergency-stop hotkey & any conflict detected at registration.
    fn emergency_hotkey_status(&self) -> (String, Option<String>);
    /// Current animation duration in milliseconds for virtual cursor movement.
    fn animation_duration_ms(&self) -> u32 {
        260
    }
    /// Whether Safe Auto-Probe for unverified controls is locally enabled.
    fn auto_probe_enabled(&self) -> bool {
        false
    }
}

/// Implemented by `acu-adapters` (separates Locate from Act).
#[async_trait]
pub trait ActionAdapter: Send + Sync {
    fn tier(&self) -> ActionTier;
    async fn locate(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
    ) -> Result<Option<LocatedTarget>, AcuError>;
    async fn execute(
        &self,
        window: &WindowInfo,
        target: &LocatedTarget,
        action: &ActionKind,
        mode: ControlMode,
    ) -> Result<(OutcomeStatus, String), AcuError>;
}

/// Documented v2 extension boundary for `ControlMode::Isolation` (NOT implemented in v1).
#[async_trait]
pub trait IsolationBackend: Send + Sync {
    async fn create_isolated_desktop(&self, name: &str) -> Result<String, AcuError>;
    async fn destroy_isolated_desktop(&self, desktop_id: &str) -> Result<(), AcuError>;
}
