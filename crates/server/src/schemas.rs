//! MCP tool input/output DTOs with `schemars::JsonSchema` derives for all 10 tools.

use acu_core::{
    ActionKind, ControlMode, CursorVisibility, ElementLocator, ErrorCode, ImageMapping,
    MonitorInfo, OcrResult, PhysicalPoint, PhysicalRect, SessionStatus, UiElement,
    VerificationExpectation, WindowIdentity, WindowInfo, WindowOcclusion,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// ============================================================================
// Tool 1: list_windows
// ============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListWindowsParams {
    /// Optional case-insensitive process name substring filter (e.g. "acu-test-app").
    #[serde(default, alias = "app_filter")]
    pub filter_process: Option<String>,
    /// Optional case-insensitive window title substring filter.
    #[serde(default)]
    pub filter_title: Option<String>,
    /// Include minimized windows in the returned list (default: false).
    #[serde(default)]
    pub include_minimized: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListWindowsData {
    pub monitors: Vec<MonitorInfo>,
    pub windows: Vec<WindowInfo>,
    pub emergency_hotkey: String,
    pub emergency_hotkey_conflict: Option<String>,
    pub available_ocr_languages: Vec<String>,
}

// ============================================================================
// Tool 2: start_session
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StartSessionParams {
    /// Target Win32 HWND (from `list_windows`).
    pub hwnd: u64,
    /// Target OS process ID (from `list_windows`).
    pub pid: u32,
    /// Target process creation timestamp in 100-ns intervals since 1601-01-01 UTC.
    pub process_creation_time_100ns: u64,
    /// Requested mode (`independent` default). Mode escalation to `foreground_collaboration`
    /// is NEVER granted from this parameter alone; it requires explicit out-of-band local user consent.
    #[serde(default)]
    pub requested_mode: Option<ControlMode>,
    /// Optional loopback `ws://127.0.0.1:<port>/...` for a user-authorized dedicated browser instance.
    #[serde(default, alias = "cdp_endpoint")]
    pub cdp_ws_url: Option<String>,
    /// Optional user-authorized CDP target page ID.
    #[serde(default)]
    pub cdp_target_id: Option<String>,
    /// Whether to display the independent visible AI cursor overlay (default: true).
    #[serde(default = "default_true")]
    pub show_cursor: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CapabilitySummary {
    pub independent_mode_supported: bool,
    pub foreground_collaboration_available_locally: bool,
    pub cdp_attached: bool,
    pub available_ocr_languages: Vec<String>,
    pub overlay_capture_exclusion_active: bool,
    pub overlay_hwnd_count: usize,
    pub emergency_hotkey: String,
    pub emergency_hotkey_conflict: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StartSessionOutput {
    pub session_id: String,
    pub mode: ControlMode,
    pub effective_mode: ControlMode,
    pub status: SessionStatus,
    pub target_window: WindowInfo,
    pub cursor_visible: bool,
    pub emergency_hotkey: String,
    pub capabilities: CapabilitySummary,
    pub notice: Option<String>,
}

// ============================================================================
// Tool 3: observe
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObserveScope {
    /// Window metadata & occlusion only (fast).
    Window,
    /// Window metadata + UIA/DOM element tree (no screenshot unless explicitly requested).
    Controls,
    /// Window metadata + screenshot/OCR (minimal element inspection).
    Visual,
    /// Full observation: window + UIA/DOM controls + screenshot (+ optional SoM/OCR).
    #[default]
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ObserveParams {
    pub session_id: String,
    /// Observation scope (`window`, `controls`, `visual`, `full`; default: `full`).
    #[serde(default)]
    pub scope: ObserveScope,
    /// Include an overlay-excluded, password-redacted PNG image (`Content::image`).
    #[serde(default, alias = "include_image")]
    pub include_screenshot: Option<bool>,
    /// Overlay Set-of-Mark numeric badges on the returned screenshot copy (default: true).
    #[serde(default = "default_true")]
    pub include_som: bool,
    /// Run Windows.Media.Ocr on the captured image (default: false).
    #[serde(default)]
    pub include_ocr: bool,
    /// Optional BCP-47 language tag (e.g. "zh-Hans-CN", "en-US"). Omit to auto-select installed pack.
    #[serde(default)]
    pub ocr_language: Option<String>,
    /// Maximum UIA tree traversal depth (1..=12, default: 6).
    #[serde(default = "default_uia_depth")]
    pub max_uia_depth: usize,
    /// Maximum encoded screenshot width in pixels (320..=1920, default: 1280).
    #[serde(default = "default_max_image_width")]
    pub max_image_width: u32,
    /// Optional virtual-desktop physical pixel rectangle to crop and zoom at high resolution
    /// before scaling (preserves exact coordinate mapping and mandatory password redaction).
    #[serde(default)]
    pub crop_rect: Option<PhysicalRect>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FrameIntegrityReport {
    pub capture_method: String,
    pub wda_excluded: bool,
    pub used_overlay_hide_fallback: bool,
    pub redacted_regions_count: usize,
    pub is_stale: bool,
    pub frame_hash_sha256: String,
    pub image_mapping: ImageMapping,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ObserveData {
    pub state_id: String,
    pub session_id: String,
    pub mode: ControlMode,
    pub status: SessionStatus,
    pub target_window: WindowInfo,
    pub occlusion: WindowOcclusion,
    pub elements: Vec<UiElement>,
    pub ocr: Option<OcrResult>,
    pub frame_integrity: Option<FrameIntegrityReport>,
    pub warnings: Vec<String>,
}

// ============================================================================
// Tool 4: point_at
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct ImagePoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PointAtParams {
    pub session_id: String,
    /// Optional expected `state_id` for freshness and geometry validation.
    #[serde(default)]
    pub state_id: Option<String>,
    /// Target element or physical coordinate locator.
    #[serde(default)]
    pub target: Option<ElementLocator>,
    /// Optional screenshot-local pixel point mapped via the latest observation's `ImageMapping`.
    #[serde(default)]
    pub image_point: Option<ImagePoint>,
    /// Short label displayed next to the AI virtual cursor (max 48 chars).
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PointAtOutput {
    pub located: bool,
    pub position: PhysicalPoint,
    pub target_bbox: PhysicalRect,
    pub visibility: CursorVisibility,
    pub occlusion: WindowOcclusion,
    pub isolation_preserved: bool,
    pub matched_element_id: Option<String>,
    pub message: String,
}

// ============================================================================
// Tool 5: act
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ActParams {
    pub session_id: String,
    /// Must match the latest observed `state_id` (TOCTOU freshness guard).
    pub state_id: String,
    /// Required caller-generated unique token/UUID for idempotency deduplication.
    pub action_id: String,
    /// Optional concise intent description for audit logs and cursor badge.
    #[serde(default)]
    pub intent: Option<String>,
    /// Target element or coordinate locator.
    pub target: ElementLocator,
    /// Single atomic action to perform.
    pub action: ActionKind,
    /// Optional post-action verification expectation.
    #[serde(default, alias = "expected_outcome")]
    pub verify: Option<VerificationExpectation>,
    /// Short label displayed next to the AI cursor (max 48 chars).
    #[serde(default)]
    pub label: Option<String>,
    /// Ignored for security: server NEVER trusts model-claimed confirmation.
    /// High-impact actions ALWAYS trigger independent local user confirmation.
    #[serde(default)]
    pub high_impact_confirmed: Option<bool>,
}

// ============================================================================
// Tool 6: wait_for
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitCondition {
    #[serde(alias = "control_appears")]
    Exists,
    Gone,
    TextContains,
    ValueEquals,
    WindowTitleContains,
    Enabled,
    Checked,
    Unchecked,
    StateChanged,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WaitForParams {
    pub session_id: String,
    #[serde(default)]
    pub target: Option<ElementLocator>,
    pub condition: WaitCondition,
    #[serde(default, alias = "expected_value")]
    pub text: Option<String>,
    /// Maximum wait timeout in milliseconds (100..=30000, default: 5000).
    #[serde(default = "default_wait_timeout_ms")]
    pub timeout_ms: u64,
    /// Poll interval in milliseconds (50..=1000, default: 150).
    #[serde(default = "default_poll_interval_ms")]
    pub poll_interval_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WaitForOutput {
    pub matched: bool,
    pub elapsed_ms: u64,
    pub state_id: String,
    pub matched_element: Option<UiElement>,
    pub cancelled_reason: Option<String>,
    pub window_title: String,
}

// ============================================================================
// Tool 7: stop_session
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StopSessionParams {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StopSessionOutput {
    pub stopped: bool,
    pub session_id: String,
    pub buffers_cleared: bool,
    pub keys_released: bool,
}

// ============================================================================
// Tool 8: verify_image_pipeline
// ============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct VerifyImagePipelineParams {
    /// Optional deterministic seed for automated tests; omit for OS cryptographic randomness.
    #[serde(default)]
    pub seed: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct VerifyImagePipelineOutput {
    pub challenge_id: String,
    pub width: u32,
    pub height: u32,
    pub shape_count: usize,
    pub answer_sha256: String,
    pub instruction: String,
}

// ============================================================================
// Tool 9: launch_browser
// ============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct LaunchBrowserParams {
    /// Browser preference: `"auto"` (default, prefers Edge then Chrome), `"edge"`, or `"chrome"`.
    #[serde(default)]
    pub browser: Option<String>,
    /// Optional initial URL (`http://`, `https://`, or `about:blank` only).
    #[serde(default)]
    pub url: Option<String>,
    /// Optional isolated profile tag under `%TEMP%` (never touches your personal browser profile).
    #[serde(default)]
    pub profile_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LaunchBrowserOutput {
    pub browser: String,
    pub pid: u32,
    pub port: u16,
    pub profile_dir: String,
    pub window_identity: Option<WindowIdentity>,
    pub window_title: Option<String>,
    pub cdp_ws_url: String,
    pub cdp_target_id: String,
    pub page_url: String,
    pub page_title: String,
    pub next_step_hint: String,
}

// ============================================================================
// Tool 10: launch_electron_app
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LaunchElectronAppParams {
    /// Absolute path to an existing local Electron desktop application `.exe` executable.
    pub app_path: String,
    /// Optional extra command-line arguments (non-loopback `--remote-debugging-address` is rejected).
    #[serde(default)]
    pub args: Option<Vec<String>>,
    /// Optional isolated profile tag under `%TEMP%` (never touches your personal app profile).
    #[serde(default)]
    pub profile_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LaunchElectronAppOutput {
    pub app_name: String,
    pub pid: u32,
    pub port: u16,
    pub profile_dir: String,
    pub window_identity: Option<WindowIdentity>,
    pub window_title: Option<String>,
    pub cdp_ws_url: String,
    pub cdp_target_id: String,
    pub page_url: String,
    pub page_title: String,
    pub next_step_hint: String,
}

// ============================================================================
// Error payload helper
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ToolErrorPayload {
    pub error_code: ErrorCode,
    pub message: String,
}

fn default_true() -> bool {
    true
}

fn default_uia_depth() -> usize {
    6
}

fn default_max_image_width() -> u32 {
    1280
}

fn default_wait_timeout_ms() -> u64 {
    5000
}

fn default_poll_interval_ms() -> u64 {
    150
}
