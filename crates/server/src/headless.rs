//! Deterministic in-memory headless backend & overlay for `--self-test-headless`,
//! unit tests, and stdio MCP JSON-RPC protocol tests.
//!
//! Simulates `acu-test-app.exe` (Edit, Apply button, Result label, CheckBox,
//! Password field, Pure-Canvas panel) plus `notepad.exe` without touching any real
//! Windows desktop windows, focus, cursor, or disk files.

use acu_core::{
    ActionAdapter, ActionKind, ActionTier, AcuError, CaptureFrame, CaptureMethod, ControlMode,
    CursorPhase, DesktopBackend, ElementLocator, ElementSource, ErrorCode, IsolationSnapshot,
    LocalControlEvent, LocatedTarget, MonitorInfo, OcrLine, OcrResult, OcrWord, OutcomeStatus,
    OverlayController, PhysicalPoint, PhysicalRect, PreviewSnapshot, UiElement, UiPattern, UiRole,
    VirtualCursorState, WindowIdentity, WindowInfo, WindowOcclusion,
};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

#[derive(Debug, Clone)]
pub struct HeadlessState {
    pub monitors: Vec<MonitorInfo>,
    pub windows: Vec<WindowInfo>,
    pub input_text: String,
    pub apply_count: u32,
    pub result_text: String,
    pub checkbox_checked: bool,
    pub high_impact_approve: bool,
    pub simulate_isolation_leak_on_next_action: bool,
    pub simulate_window_shift_during_animation: bool,
    pub foreground_hwnd: u64,
    pub foreground_focus_hwnd: u64,
    pub real_cursor_pos: PhysicalPoint,
    pub clipboard_seq: u32,
}

impl Default for HeadlessState {
    fn default() -> Self {
        let test_app_id = WindowIdentity::new(0x0002_0001, 2002, 133_500_000_000);
        let notepad_id = WindowIdentity::new(0x0001_0001, 1001, 133_400_000_000);
        Self {
            monitors: vec![MonitorInfo {
                monitor_id: "\\\\.\\DISPLAY1".into(),
                is_primary: true,
                bounds: PhysicalRect::new(0, 0, 2560, 1600),
                work_area: PhysicalRect::new(0, 0, 2560, 1528),
                dpi_x: 144,
                dpi_y: 144,
                scale_factor: 1.5,
            }],
            windows: vec![
                WindowInfo {
                    identity: notepad_id.clone(),
                    title: "Untitled - Notepad".into(),
                    class_name: "Notepad".into(),
                    process_name: "notepad.exe".into(),
                    app_version: Some("11.2409".into()),
                    bounds: PhysicalRect::new(50, 50, 900, 700),
                    client_bounds: PhysicalRect::new(58, 90, 892, 692),
                    viewport_bounds: None,
                    monitor_id: "\\\\.\\DISPLAY1".into(),
                    dpi: 144,
                    is_foreground: true,
                    is_minimized: false,
                    is_elevated: false,
                    occlusion: WindowOcclusion::Visible,
                    occluded_ratio: 0.0,
                },
                WindowInfo {
                    identity: test_app_id,
                    title: "Antigravity Computer-Use Test App".into(),
                    class_name: "AcuTestApp".into(),
                    process_name: "acu-test-app.exe".into(),
                    app_version: Some("0.1.0".into()),
                    bounds: PhysicalRect::new(960, 120, 1660, 720),
                    client_bounds: PhysicalRect::new(968, 160, 1652, 712),
                    viewport_bounds: None,
                    monitor_id: "\\\\.\\DISPLAY1".into(),
                    dpi: 144,
                    is_foreground: false,
                    is_minimized: false,
                    is_elevated: false,
                    occlusion: WindowOcclusion::Visible,
                    occluded_ratio: 0.0,
                },
            ],
            input_text: String::new(),
            apply_count: 0,
            result_text: "Ready".into(),
            checkbox_checked: false,
            high_impact_approve: false,
            simulate_isolation_leak_on_next_action: false,
            simulate_window_shift_during_animation: false,
            foreground_hwnd: notepad_id.hwnd,
            foreground_focus_hwnd: 0x0001_0002,
            real_cursor_pos: PhysicalPoint::new(300, 300),
            clipboard_seq: 42,
        }
    }
}

pub struct HeadlessDesktopBackend {
    pub state: Arc<Mutex<HeadlessState>>,
    pub overlay_hwnds_seen_in_capture: Arc<Mutex<Vec<u64>>>,
    pub foreground_inputs: Arc<Mutex<Vec<ActionKind>>>,
    pub intervention_monitor_enabled: Arc<Mutex<bool>>,
}

impl HeadlessDesktopBackend {
    pub fn new() -> Self {
        Self::with_state(HeadlessState::default())
    }

    pub fn with_state(state: HeadlessState) -> Self {
        Self {
            state: Arc::new(Mutex::new(state)),
            overlay_hwnds_seen_in_capture: Arc::new(Mutex::new(Vec::new())),
            foreground_inputs: Arc::new(Mutex::new(Vec::new())),
            intervention_monitor_enabled: Arc::new(Mutex::new(false)),
        }
    }

    pub fn test_app_identity(&self) -> WindowIdentity {
        let st = self.state.lock().unwrap();
        st.windows
            .iter()
            .find(|w| w.process_name.eq_ignore_ascii_case("acu-test-app.exe"))
            .unwrap()
            .identity
            .clone()
    }
}

impl Default for HeadlessDesktopBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl DesktopBackend for HeadlessDesktopBackend {
    fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>, AcuError> {
        Ok(self.state.lock().unwrap().monitors.clone())
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>, AcuError> {
        Ok(self.state.lock().unwrap().windows.clone())
    }

    fn inspect_window(&self, identity: &WindowIdentity) -> Result<WindowInfo, AcuError> {
        let st = self.state.lock().unwrap();
        let win = st
            .windows
            .iter()
            .find(|w| w.identity.hwnd == identity.hwnd)
            .ok_or_else(|| AcuError::new(ErrorCode::WindowNotFound, "Window not found"))?;
        if &win.identity != identity {
            return Err(AcuError::new(
                ErrorCode::WindowIdentityMismatch,
                "Window PID or process creation time mismatch",
            ));
        }
        Ok(win.clone())
    }

    fn verify_window_identity(&self, identity: &WindowIdentity) -> Result<(), AcuError> {
        self.inspect_window(identity).map(|_| ())
    }

    fn snapshot_isolation(&self, target: &WindowIdentity) -> Result<IsolationSnapshot, AcuError> {
        let st = self.state.lock().unwrap();
        let actual_target = st
            .windows
            .iter()
            .find(|w| w.identity.hwnd == target.hwnd)
            .map(|w| w.identity.clone())
            .unwrap_or_else(|| target.clone());
        Ok(IsolationSnapshot {
            foreground_hwnd: st.foreground_hwnd,
            foreground_focus_hwnd: st.foreground_focus_hwnd,
            real_cursor_pos: st.real_cursor_pos,
            clipboard_sequence_number: st.clipboard_seq,
            target_identity: actual_target,
        })
    }

    fn verify_isolation_preserved(
        &self,
        before: &IsolationSnapshot,
        after: &IsolationSnapshot,
    ) -> Result<(), AcuError> {
        before.verify_preserved(after).map_err(|v| {
            AcuError::new(
                ErrorCode::IsolationViolated,
                format!("Isolation violated: {}", v.reasons.join("; ")),
            )
        })
    }

    async fn inspect_uia_tree(
        &self,
        identity: &WindowIdentity,
        _max_depth: usize,
    ) -> Result<Vec<UiElement>, AcuError> {
        let win = self.inspect_window(identity)?;
        let st = self.state.lock().unwrap();
        let base_x = win.client_bounds.left;
        let base_y = win.client_bounds.top;

        Ok(vec![
            UiElement {
                element_id: "uia_edit_input".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Edit,
                name: "Test Input Box".into(),
                automation_id: Some("101".into()),
                class_name: Some("Edit".into()),
                uia_runtime_id: Some("42.101".into()),
                cdp_backend_node_id: None,
                bounds: PhysicalRect::from_xywh(base_x + 20, base_y + 20, 320, 36),
                enabled: true,
                offscreen: false,
                is_password: false,
                value_preview: Some(st.input_text.clone()),
                state_flags: vec![],
                supported_patterns: vec![UiPattern::Value],
            },
            UiElement {
                element_id: "uia_btn_apply".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Button,
                name: "Apply".into(),
                automation_id: Some("102".into()),
                class_name: Some("Button".into()),
                uia_runtime_id: Some("42.102".into()),
                cdp_backend_node_id: None,
                bounds: PhysicalRect::from_xywh(base_x + 360, base_y + 20, 110, 36),
                enabled: true,
                offscreen: false,
                is_password: false,
                value_preview: None,
                state_flags: vec![],
                supported_patterns: vec![UiPattern::Invoke],
            },
            UiElement {
                element_id: "uia_lbl_result".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Text,
                name: st.result_text.clone(),
                automation_id: Some("103".into()),
                class_name: Some("Static".into()),
                uia_runtime_id: Some("42.103".into()),
                cdp_backend_node_id: None,
                bounds: PhysicalRect::from_xywh(base_x + 20, base_y + 72, 480, 32),
                enabled: true,
                offscreen: false,
                is_password: false,
                value_preview: Some(st.result_text.clone()),
                state_flags: vec![],
                supported_patterns: vec![],
            },
            UiElement {
                element_id: "uia_chk_option".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::CheckBox,
                name: "Enable Option".into(),
                automation_id: Some("104".into()),
                class_name: Some("Button".into()),
                uia_runtime_id: Some("42.104".into()),
                cdp_backend_node_id: None,
                bounds: PhysicalRect::from_xywh(base_x + 20, base_y + 120, 180, 30),
                enabled: true,
                offscreen: false,
                is_password: false,
                value_preview: None,
                state_flags: if st.checkbox_checked {
                    vec!["checked".into()]
                } else {
                    vec!["unchecked".into()]
                },
                supported_patterns: vec![UiPattern::Toggle],
            },
            UiElement {
                element_id: "uia_pwd_secret".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Edit,
                name: "Password Field".into(),
                automation_id: Some("107".into()),
                class_name: Some("Edit".into()),
                uia_runtime_id: Some("42.107".into()),
                cdp_backend_node_id: None,
                bounds: PhysicalRect::from_xywh(base_x + 20, base_y + 170, 260, 34),
                enabled: true,
                offscreen: false,
                is_password: true,
                value_preview: None,
                state_flags: vec!["password".into()],
                supported_patterns: vec![],
            },
            UiElement {
                element_id: "uia_pure_canvas".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Custom,
                name: "Pure Canvas (No UIA)".into(),
                automation_id: Some("108".into()),
                class_name: Some("AcuPureCanvas".into()),
                uia_runtime_id: Some("42.108".into()),
                cdp_backend_node_id: None,
                bounds: PhysicalRect::from_xywh(base_x + 20, base_y + 220, 280, 120),
                enabled: true,
                offscreen: false,
                is_password: false,
                value_preview: None,
                state_flags: vec![],
                supported_patterns: vec![],
            },
            UiElement {
                element_id: "uia_btn_delete".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Button,
                name: "Delete All Records".into(),
                automation_id: Some("109".into()),
                class_name: Some("Button".into()),
                uia_runtime_id: Some("42.109".into()),
                cdp_backend_node_id: None,
                bounds: PhysicalRect::from_xywh(base_x + 360, base_y + 120, 150, 36),
                enabled: true,
                offscreen: false,
                is_password: false,
                value_preview: None,
                state_flags: vec![],
                supported_patterns: vec![UiPattern::Invoke],
            },
        ])
    }

    async fn execute_uia_action(
        &self,
        identity: &WindowIdentity,
        element: &UiElement,
        action: &ActionKind,
    ) -> Result<String, AcuError> {
        self.verify_window_identity(identity)?;
        let mut st = self.state.lock().unwrap();
        if st.simulate_isolation_leak_on_next_action {
            st.simulate_isolation_leak_on_next_action = false;
            st.foreground_hwnd = identity.hwnd;
        }
        match (element.element_id.as_str(), action) {
            ("uia_edit_input", ActionKind::SetValue { text }) => {
                st.input_text = text.clone();
                Ok(format!("SetValue('{}')", text))
            }
            ("uia_btn_apply", ActionKind::Invoke) => {
                st.apply_count += 1;
                let toggle = if st.checkbox_checked { "On" } else { "Off" };
                st.result_text = format!(
                    "Applied #{}: {} | Toggle: {}",
                    st.apply_count, st.input_text, toggle
                );
                Ok(format!("Invoked Apply -> {}", st.result_text))
            }
            ("uia_chk_option", ActionKind::Toggle { desired_state }) => {
                st.checkbox_checked = desired_state.unwrap_or(!st.checkbox_checked);
                Ok(format!("Toggled checkbox to {}", st.checkbox_checked))
            }
            ("uia_btn_delete", ActionKind::Invoke) => {
                st.input_text.clear();
                st.result_text = "Deleted".into();
                Ok("Invoked Delete All Records".into())
            }
            _ => Err(AcuError::new(
                ErrorCode::ElementNotFound,
                format!(
                    "Unsupported headless UIA action {:?} on {}",
                    action.short_label(),
                    element.element_id
                ),
            )),
        }
    }

    async fn capture_window(
        &self,
        identity: &WindowIdentity,
        overlay_hwnds: &[u64],
        _hide_overlay_cb: Option<&(dyn Fn(bool) + Send + Sync)>,
    ) -> Result<CaptureFrame, AcuError> {
        let win = self.inspect_window(identity)?;
        *self.overlay_hwnds_seen_in_capture.lock().unwrap() = overlay_hwnds.to_vec();

        let w = (win.bounds.width().max(64) as u32).min(700);
        let h = (win.bounds.height().max(64) as u32).min(600);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        // Synthetic gradient background (guaranteed non-black)
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = 36 + ((x % 40) as u8);
                rgba[idx + 1] = 44 + ((y % 40) as u8);
                rgba[idx + 2] = 62;
                rgba[idx + 3] = 255;
            }
        }
        let mut hasher = Sha256::new();
        hasher.update(&rgba);
        hasher.update(self.state.lock().unwrap().result_text.as_bytes());
        let hash: [u8; 32] = hasher.finalize().into();

        Ok(CaptureFrame {
            width: w,
            height: h,
            rgba_pixels: rgba,
            capture_origin: win.bounds,
            frame_hash_sha256: hash,
            used_overlay_hide_fallback: false,
            capture_method: CaptureMethod::PrintWindowRenderFullContent,
        })
    }

    async fn run_ocr(
        &self,
        frame: &CaptureFrame,
        preferred_lang: Option<&str>,
    ) -> Result<OcrResult, AcuError> {
        if let Some(lang) = preferred_lang {
            if !lang.eq_ignore_ascii_case("zh-Hans-CN") {
                return Err(AcuError::new(
                    ErrorCode::OcrLanguageUnavailable,
                    format!("Requested OCR language '{lang}' unavailable; installed: [zh-Hans-CN]"),
                ));
            }
        }
        let result_text = self.state.lock().unwrap().result_text.clone();
        let bounds = PhysicalRect::from_xywh(
            frame.capture_origin.left + 20,
            frame.capture_origin.top + 72,
            240,
            24,
        );
        Ok(OcrResult {
            language_tag: "zh-Hans-CN".into(),
            lines: vec![OcrLine {
                text: result_text.clone(),
                bounds,
                words: vec![OcrWord {
                    text: result_text,
                    bounds,
                }],
            }],
        })
    }

    fn list_ocr_languages(&self) -> Vec<String> {
        vec!["zh-Hans-CN".into()]
    }

    async fn execute_foreground_input(&self, action: &ActionKind) -> Result<(), AcuError> {
        self.foreground_inputs.lock().unwrap().push(action.clone());
        Ok(())
    }

    fn set_user_intervention_monitor(&self, enabled: bool) -> Result<(), AcuError> {
        *self.intervention_monitor_enabled.lock().unwrap() = enabled;
        Ok(())
    }

    async fn request_local_high_impact_confirmation(
        &self,
        _summary: &str,
    ) -> Result<bool, AcuError> {
        Ok(self.state.lock().unwrap().high_impact_approve)
    }
}

pub type FeedbackLog = Arc<Mutex<Vec<(CursorPhase, Option<String>)>>>;

pub struct HeadlessOverlayController {
    pub states: Arc<Mutex<Vec<VirtualCursorState>>>,
    pub previews: Arc<Mutex<Vec<Option<PreviewSnapshot>>>>,
    pub feedback: FeedbackLog,
    pub capture_hidden: Arc<Mutex<bool>>,
    pub animate_ms: Arc<AtomicU32>,
    pub auto_probe: Arc<AtomicBool>,
    pub tx: broadcast::Sender<LocalControlEvent>,
    /// Optional hook to mutate `HeadlessState` right when cursor animates (to test TOCTOU).
    pub on_animate_hook: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl HeadlessOverlayController {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(64);
        Self {
            states: Arc::new(Mutex::new(Vec::new())),
            previews: Arc::new(Mutex::new(Vec::new())),
            feedback: Arc::new(Mutex::new(Vec::new())),
            capture_hidden: Arc::new(Mutex::new(false)),
            animate_ms: Arc::new(AtomicU32::new(0)),
            auto_probe: Arc::new(AtomicBool::new(false)),
            tx,
            on_animate_hook: None,
        }
    }

    pub fn emit_local_event(&self, event: LocalControlEvent) {
        let _ = self.tx.send(event);
    }

    pub fn set_animation_duration_ms(&self, ms: u32) {
        self.animate_ms.store(ms, Ordering::Release);
    }

    pub fn set_auto_probe_enabled(&self, enabled: bool) {
        self.auto_probe.store(enabled, Ordering::Release);
    }
}

impl Default for HeadlessOverlayController {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayController for HeadlessOverlayController {
    fn overlay_hwnds(&self) -> Vec<u64> {
        vec![0xDEAD_BEEF]
    }

    fn set_capture_hidden(&self, hidden: bool) {
        *self.capture_hidden.lock().unwrap() = hidden;
    }

    fn update_state(&self, state: VirtualCursorState, _animate_ms: u32) -> Result<(), AcuError> {
        self.states.lock().unwrap().push(state);
        if let Some(ref hook) = self.on_animate_hook {
            hook();
        }
        Ok(())
    }

    fn update_background_preview(&self, preview: Option<PreviewSnapshot>) -> Result<(), AcuError> {
        self.previews.lock().unwrap().push(preview);
        Ok(())
    }

    fn trigger_feedback(&self, phase: CursorPhase, label: Option<String>) -> Result<(), AcuError> {
        self.feedback.lock().unwrap().push((phase, label));
        Ok(())
    }

    fn subscribe_control_events(&self) -> broadcast::Receiver<LocalControlEvent> {
        self.tx.subscribe()
    }

    fn emergency_hotkey_status(&self) -> (String, Option<String>) {
        ("Ctrl+Alt+Shift+Escape".into(), None)
    }

    fn animation_duration_ms(&self) -> u32 {
        self.animate_ms.load(Ordering::Acquire)
    }

    fn auto_probe_enabled(&self) -> bool {
        self.auto_probe.load(Ordering::Acquire)
    }
}

/// Default trait-based router adapter that dispatches Tier 2 UIA and Tier 4 Foreground
/// actions directly through `DesktopBackend`, used by headless tests and as a fallback
/// when sibling adapter crates are wrapped or composed.
pub struct BackendActionAdapter {
    backend: Arc<dyn DesktopBackend>,
}

impl BackendActionAdapter {
    pub fn new(backend: Arc<dyn DesktopBackend>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl ActionAdapter for BackendActionAdapter {
    fn tier(&self) -> ActionTier {
        ActionTier::UiaPattern
    }

    async fn locate(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
    ) -> Result<Option<LocatedTarget>, AcuError> {
        match locator {
            ElementLocator::ElementId { element_id } => {
                let Some(el) = elements.iter().find(|e| e.element_id == *element_id) else {
                    return Ok(None);
                };
                Ok(Some(LocatedTarget {
                    target_point: el.bounds.center(),
                    target_bbox: el.bounds,
                    recommended_tier: if el.source == ElementSource::CdpDom {
                        ActionTier::AppApiOrCdp
                    } else if !el.supported_patterns.is_empty() {
                        ActionTier::UiaPattern
                    } else {
                        ActionTier::ForegroundCoords
                    },
                    occlusion: window.occlusion,
                    element: Some(el.clone()),
                }))
            }
            ElementLocator::SomId { som_id } => {
                let Some(el) = elements.iter().find(|e| e.som_id == Some(*som_id)) else {
                    return Ok(None);
                };
                Ok(Some(LocatedTarget {
                    target_point: el.bounds.center(),
                    target_bbox: el.bounds,
                    recommended_tier: if !el.supported_patterns.is_empty() {
                        ActionTier::UiaPattern
                    } else {
                        ActionTier::ForegroundCoords
                    },
                    occlusion: window.occlusion,
                    element: Some(el.clone()),
                }))
            }
            ElementLocator::Semantic {
                role,
                name,
                automation_id,
                index,
            } => {
                let matches: Vec<&UiElement> = elements
                    .iter()
                    .filter(|el| {
                        if let Some(r) = role {
                            if el.role != *r {
                                return false;
                            }
                        }
                        if let Some(ref aid) = automation_id {
                            if el.automation_id.as_deref() != Some(aid.as_str()) {
                                return false;
                            }
                        }
                        if let Some(ref needle) = name {
                            if !el.name.to_lowercase().contains(&needle.to_lowercase()) {
                                return false;
                            }
                        }
                        true
                    })
                    .collect();
                let idx = index.unwrap_or(0);
                let Some(el) = matches.get(idx).copied() else {
                    return Ok(None);
                };
                Ok(Some(LocatedTarget {
                    target_point: el.bounds.center(),
                    target_bbox: el.bounds,
                    recommended_tier: if !el.supported_patterns.is_empty() {
                        ActionTier::UiaPattern
                    } else {
                        ActionTier::ForegroundCoords
                    },
                    occlusion: window.occlusion,
                    element: Some(el.clone()),
                }))
            }
            ElementLocator::CssSelector { .. } => Ok(None),
            ElementLocator::PhysicalCoords { x, y } => {
                let pt = PhysicalPoint::new(*x, *y);
                Ok(Some(LocatedTarget {
                    element: None,
                    target_point: pt,
                    target_bbox: PhysicalRect::from_xywh(*x - 16, *y - 16, 32, 32),
                    recommended_tier: ActionTier::ForegroundCoords,
                    occlusion: window.occlusion,
                }))
            }
        }
    }

    async fn execute(
        &self,
        window: &WindowInfo,
        target: &LocatedTarget,
        action: &ActionKind,
        mode: ControlMode,
    ) -> Result<(OutcomeStatus, String), AcuError> {
        if action.intrinsically_requires_foreground()
            || target.recommended_tier == ActionTier::ForegroundCoords
        {
            if !mode.allows_foreground_input() {
                return Err(AcuError::new(
                    ErrorCode::RequiresForeground,
                    "Foreground input blocked in Independent Mode.",
                ));
            }
            self.backend.execute_foreground_input(action).await?;
            return Ok((
                OutcomeStatus::Verified,
                format!("Executed foreground {:?}", action.short_label()),
            ));
        }

        let Some(ref el) = target.element else {
            return Err(AcuError::new(
                ErrorCode::ElementNotFound,
                "Missing UI element for UIA pattern execution.",
            ));
        };
        let detail = self
            .backend
            .execute_uia_action(&window.identity, el, action)
            .await?;
        Ok((OutcomeStatus::Verified, detail))
    }
}
