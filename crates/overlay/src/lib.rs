//! `acu-overlay`: Per-monitor click-through AI virtual cursor overlay, occluded background
//! preview window, local system tray control panel, and global emergency-stop hotkey.

pub mod animator;
pub mod control_bar;
pub mod dpi;
pub mod font;
pub mod hotkey;
pub mod i18n;
pub mod preview;
pub mod registry;
pub mod renderer;
pub mod settings;
pub mod thread;
pub mod tray;
pub mod window;

pub use acu_core::{
    ControlMode, CursorPhase, CursorVisibility, LocalControlEvent, LocalControlEventKind,
    OverlayController, PreviewSnapshot, VirtualCursorState,
};
pub use animator::{ease_out_cubic, AnimationSample, CursorAnimator};
pub use dpi::{ensure_dpi_awareness_v2, enumerate_monitors};
pub use preview::{map_window_point_to_thumbnail, map_window_rect_to_thumbnail, PreviewLayout};
pub use registry::{all_overlay_hwnds, global_registry, is_overlay_hwnd, OverlayHwndRegistry};
pub use renderer::{blend_premultiplied_over, premultiply_rgba, Rgba, Surface};
pub use settings::{
    allowlist_file_path, ensure_config_files_exist, settings_file_path, user_config_dir,
    AnimationSpeedPreset, CursorSizePreset, CursorTheme, HotkeyPreset, OverlaySettings,
};
pub use thread::OverlayConfig;

use crate::thread::{OverlayCommand, OverlayThread};
use acu_core::{AcuError, ErrorCode};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use windows::core::PCWSTR;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_ICONWARNING, MB_SETFOREGROUND,
    MB_TOPMOST, MB_YESNO,
};

/// Environment variable that ONLY automated local test harnesses may set (`"1"` or `"true"`)
/// to auto-approve local user authorization prompts in headless/CI tests.
/// NEVER controllable from MCP tool arguments!
pub const TEST_AUTO_APPROVE_ENV: &str = "ACU_LOCAL_TEST_AUTO_APPROVE";

/// Thread-safe handle to the Win32 virtual cursor overlay, preview window, system tray,
/// and global Emergency Stop hotkey. Implements `acu_core::OverlayController`.
pub struct OverlayManager {
    inner: Mutex<OverlayThread>,
}

impl OverlayManager {
    /// Start the overlay subsystem with full production defaults (DPI V2, per-monitor overlays,
    /// occluded background preview window, system tray menu, and global Emergency Stop hotkey).
    pub fn new() -> Result<Self, AcuError> {
        Self::with_config(OverlayConfig::default())
    }

    /// Start the overlay subsystem with custom configuration (e.g. disabling tray/hotkey in tests).
    pub fn with_config(config: OverlayConfig) -> Result<Self, AcuError> {
        ensure_dpi_awareness_v2();
        let thread = OverlayThread::spawn(config)?;
        Ok(Self {
            inner: Mutex::new(thread),
        })
    }

    /// Runtime query showing whether `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`
    /// succeeded on all overlay and preview windows.
    ///
    /// When `false`, capture engines should invoke `set_temporarily_hidden(true)` before
    /// desktop capture and `set_temporarily_hidden(false)` immediately afterward.
    pub fn is_capture_exclusion_active(&self) -> bool {
        self.inner
            .lock()
            .map(|t| t.shared().wda_excluded_all.load(Ordering::Acquire))
            .unwrap_or(false)
    }

    /// Temporarily hide or restore all overlay and preview windows synchronously, calling
    /// `DwmFlush()` when hiding so DWM presents a clean frame before capture fallback runs.
    pub fn set_temporarily_hidden(&self, hidden: bool) {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        let sent = self
            .inner
            .lock()
            .ok()
            .and_then(|t| {
                t.send(OverlayCommand::SetCaptureHidden {
                    hidden,
                    done_tx: tx,
                })
                .ok()
            })
            .is_some();
        if sent {
            let _ = rx.recv_timeout(Duration::from_millis(500));
        }
    }

    /// Hide cursor & background preview and reset session state (e.g., on `stop_session` or cancel).
    pub fn clear_session(&self) -> Result<(), AcuError> {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        {
            let guard = self.inner.lock().map_err(|_| {
                AcuError::new(ErrorCode::InternalError, "OverlayManager mutex poisoned")
            })?;
            guard.send(OverlayCommand::ClearSession { done_tx: Some(tx) })?;
        }
        let _ = rx.recv_timeout(Duration::from_millis(500));
        Ok(())
    }

    /// Re-enumerate physical monitors and rebuild per-monitor overlay windows.
    pub fn refresh_monitors(&self) -> Result<(), AcuError> {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        {
            let guard = self.inner.lock().map_err(|_| {
                AcuError::new(ErrorCode::InternalError, "OverlayManager mutex poisoned")
            })?;
            guard.send(OverlayCommand::RefreshMonitors { done_tx: Some(tx) })?;
        }
        let _ = rx.recv_timeout(Duration::from_secs(2));
        Ok(())
    }

    /// Return the latest `VirtualCursorState` known to the overlay manager.
    pub fn current_state(&self) -> VirtualCursorState {
        self.inner
            .lock()
            .ok()
            .and_then(|t| t.shared().latest_state.read().ok().map(|s| s.clone()))
            .unwrap_or_default()
    }

    /// Programmatically inject a `LocalControlEvent` (e.g. from local control UI or tests).
    pub fn emit_local_control_event(&self, kind: LocalControlEventKind) {
        if let Ok(guard) = self.inner.lock() {
            let _ = guard.shared().control_tx.send(LocalControlEvent { kind });
        }
    }

    /// Request explicit local user authorization (for session start or mode escalation).
    ///
    /// - NEVER relies on MCP tool parameters.
    /// - Only auto-approves when the local process environment explicitly sets
    ///   `ACU_LOCAL_TEST_AUTO_APPROVE=1` (intended strictly for local automated test harnesses).
    /// - Otherwise shows a native out-of-band Win32 confirmation dialog (`MessageBoxW`) on a
    ///   helper thread so the dedicated overlay GUI thread never blocks.
    pub fn request_local_authorization(
        &self,
        summary: &str,
        requested_mode: ControlMode,
    ) -> Result<bool, AcuError> {
        if is_test_auto_approve_enabled() {
            tracing::info!(
                mode = ?requested_mode,
                "Local authorization auto-approved via {TEST_AUTO_APPROVE_ENV}"
            );
            return Ok(true);
        }

        let locale = i18n::UiLocale::system();
        let title = locale.auth_dialog_title();
        let body = locale.auth_dialog_body(requested_mode, summary);
        let is_warning = requested_mode == ControlMode::ForegroundCollaboration;

        show_local_confirmation_dialog(title, &body, is_warning)
    }

    /// Request independent local user confirmation for a high-impact action (Send/Pay/Delete/Close).
    pub fn request_high_impact_confirmation(&self, summary: &str) -> Result<bool, AcuError> {
        if is_test_auto_approve_enabled() {
            tracing::info!(
                "High-impact confirmation auto-approved via {TEST_AUTO_APPROVE_ENV}: {summary}"
            );
            return Ok(true);
        }

        let locale = i18n::UiLocale::system();
        let title = locale.high_impact_dialog_title();
        let body = locale.high_impact_dialog_body(summary);
        show_local_confirmation_dialog(title, &body, true)
    }

    /// Current virtual cursor animation duration in milliseconds (reflects Normal vs Demo preset).
    pub fn animation_duration_ms(&self) -> u32 {
        self.inner
            .lock()
            .ok()
            .map(|t| t.shared().animate_ms.load(Ordering::Acquire))
            .unwrap_or_else(|| AnimationSpeedPreset::default().animate_ms())
    }

    /// Whether Independent-Mode Safe Auto-Probe for unverified controls is locally enabled.
    pub fn auto_probe_enabled(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .map(|t| t.shared().auto_probe_enabled.load(Ordering::Acquire))
            .unwrap_or(false)
    }

    /// Explicitly shut down the overlay GUI thread and clean up all Win32 resources.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.shutdown();
        }
    }
}

impl OverlayController for OverlayManager {
    fn overlay_hwnds(&self) -> Vec<u64> {
        all_overlay_hwnds()
    }

    fn set_capture_hidden(&self, hidden: bool) {
        self.set_temporarily_hidden(hidden);
    }

    fn update_state(&self, state: VirtualCursorState, animate_ms: u32) -> Result<(), AcuError> {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        {
            let guard = self.inner.lock().map_err(|_| {
                AcuError::new(ErrorCode::InternalError, "OverlayManager mutex poisoned")
            })?;
            guard.send(OverlayCommand::UpdateState {
                state,
                animate_ms,
                done_tx: Some(tx),
            })?;
        }
        // Wait for animation to settle (bounded so an unexpected timer stall can never hang MCP)
        let wait_ms = (animate_ms as u64).saturating_add(350);
        let _ = rx.recv_timeout(Duration::from_millis(wait_ms));
        Ok(())
    }

    fn update_background_preview(&self, preview: Option<PreviewSnapshot>) -> Result<(), AcuError> {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        {
            let guard = self.inner.lock().map_err(|_| {
                AcuError::new(ErrorCode::InternalError, "OverlayManager mutex poisoned")
            })?;
            guard.send(OverlayCommand::UpdateBackgroundPreview {
                preview,
                done_tx: Some(tx),
            })?;
        }
        let _ = rx.recv_timeout(Duration::from_millis(500));
        Ok(())
    }

    fn trigger_feedback(&self, phase: CursorPhase, label: Option<String>) -> Result<(), AcuError> {
        let guard = self.inner.lock().map_err(|_| {
            AcuError::new(ErrorCode::InternalError, "OverlayManager mutex poisoned")
        })?;
        guard.send(OverlayCommand::TriggerFeedback { phase, label })
    }

    fn subscribe_control_events(&self) -> broadcast::Receiver<LocalControlEvent> {
        match self.inner.lock() {
            Ok(guard) => guard.shared().control_tx.subscribe(),
            Err(_) => {
                let (tx, rx) = broadcast::channel(1);
                drop(tx);
                rx
            }
        }
    }

    fn emergency_hotkey_status(&self) -> (String, Option<String>) {
        self.inner
            .lock()
            .ok()
            .and_then(|t| t.shared().hotkey_status.read().ok().map(|s| s.clone()))
            .unwrap_or_else(|| {
                (
                    "Unavailable".to_string(),
                    Some("Overlay unavailable".into()),
                )
            })
    }

    fn animation_duration_ms(&self) -> u32 {
        OverlayManager::animation_duration_ms(self)
    }

    fn auto_probe_enabled(&self) -> bool {
        OverlayManager::auto_probe_enabled(self)
    }
}

fn is_test_auto_approve_enabled() -> bool {
    parse_auto_approve_value(std::env::var(TEST_AUTO_APPROVE_ENV).ok().as_deref())
}

fn parse_auto_approve_value(val: Option<&str>) -> bool {
    val.map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

fn show_local_confirmation_dialog(
    title: &str,
    body: &str,
    warning: bool,
) -> Result<bool, AcuError> {
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let body_w: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();

    let (tx, rx) = mpsc::sync_channel::<bool>(1);
    std::thread::Builder::new()
        .name("acu-local-auth-dialog".to_string())
        .spawn(move || {
            let icon = if warning {
                MB_ICONWARNING
            } else {
                MB_ICONQUESTION
            };
            let flags = MB_YESNO | icon | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND;
            let res = unsafe {
                MessageBoxW(
                    None,
                    PCWSTR(body_w.as_ptr()),
                    PCWSTR(title_w.as_ptr()),
                    flags,
                )
            };
            let _ = tx.send(res == IDYES);
        })
        .map_err(|e| {
            AcuError::new(
                ErrorCode::InternalError,
                format!("Failed to spawn local confirmation dialog thread: {e}"),
            )
        })?;

    rx.recv().map_err(|_| {
        AcuError::new(
            ErrorCode::InternalError,
            "Local confirmation dialog closed unexpectedly",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use acu_core::{PhysicalPoint, PhysicalRect, WindowOcclusion};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowLongW, SendMessageW, GWL_EXSTYLE, HTTRANSPARENT,
        MA_NOACTIVATE, WM_MOUSEACTIVATE, WM_NCHITTEST, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    };

    #[test]
    fn auto_approve_env_parser_strictly_matches_explicit_truthy_values() {
        assert!(!parse_auto_approve_value(None));
        assert!(!parse_auto_approve_value(Some("")));
        assert!(!parse_auto_approve_value(Some("0")));
        assert!(!parse_auto_approve_value(Some("false")));
        assert!(parse_auto_approve_value(Some("1")));
        assert!(parse_auto_approve_value(Some("TRUE")));
        assert!(parse_auto_approve_value(Some(" yes ")));
    }

    #[test]
    fn live_overlay_lifecycle_preserves_foreground_and_cleans_up_hwnds() {
        let fg_before = unsafe { GetForegroundWindow() };

        let overlay = OverlayManager::with_config(OverlayConfig {
            enable_tray: false,
            enable_hotkey: false,
        })
        .expect("OverlayManager should initialize cleanly on interactive Windows desktop");

        let hwnds = overlay.overlay_hwnds();
        assert!(
            hwnds.len() >= 3,
            "expected at least host + 1 monitor overlay + preview HWND, got {}",
            hwnds.len()
        );
        for &h in &hwnds {
            assert!(
                is_overlay_hwnd(h),
                "HWND 0x{h:X} should be in lock-free registry"
            );
        }

        // Verify WDA_EXCLUDEFROMCAPTURE succeeded on Windows 11
        assert!(
            overlay.is_capture_exclusion_active(),
            "WDA_EXCLUDEFROMCAPTURE should succeed on Windows 11 overlay & preview windows"
        );

        // Verify global emergency stop hotkey status is reported
        let (hk_label, _hk_warn) = overlay.emergency_hotkey_status();
        assert!(!hk_label.is_empty());

        // Verify OverlayController speed & auto-probe accessors match OverlayManager
        assert!(matches!(overlay.animation_duration_ms(), 260 | 750));
        let ctrl: &dyn OverlayController = &overlay;
        assert_eq!(
            ctrl.animation_duration_ms(),
            overlay.animation_duration_ms()
        );
        assert_eq!(ctrl.auto_probe_enabled(), overlay.auto_probe_enabled());

        // Verify every layered overlay/preview window has click-through non-activating styles & hit-test responses,
        // and the interactive floating control bar has non-activating topmost styles without WS_EX_TRANSPARENT.
        let required_clickthrough_ex = (WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW
            | WS_EX_TOPMOST)
            .0 as i32;
        let required_bar_ex =
            (WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST).0 as i32;
        let mut verified_clickthrough_count = 0usize;
        let mut verified_bar_count = 0usize;
        for &h in &hwnds {
            let hwnd = HWND(h as *mut std::ffi::c_void);
            let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
            if (ex & WS_EX_LAYERED.0 as i32) != 0 {
                let mut cls_buf = [0u16; 128];
                let cls_len = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut cls_buf)
                };
                let cls_name = String::from_utf16_lossy(&cls_buf[..cls_len.max(0) as usize]);
                let ma = unsafe {
                    SendMessageW(hwnd, WM_MOUSEACTIVATE, Some(WPARAM(0)), Some(LPARAM(0)))
                };
                assert_eq!(ma.0, MA_NOACTIVATE as isize);

                if cls_name == "AcuFloatingControlBarWindowClass" {
                    assert_eq!(
                        ex & required_bar_ex,
                        required_bar_ex,
                        "Floating bar HWND 0x{h:X} missing required non-activating topmost styles (got 0x{ex:X})"
                    );
                    verified_bar_count += 1;
                } else {
                    assert_eq!(
                        ex & required_clickthrough_ex,
                        required_clickthrough_ex,
                        "Overlay/preview HWND 0x{h:X} missing required extended styles (got 0x{ex:X})"
                    );
                    let hit = unsafe {
                        SendMessageW(hwnd, WM_NCHITTEST, Some(WPARAM(0)), Some(LPARAM(0)))
                    };
                    assert_eq!(hit.0, HTTRANSPARENT as isize);
                    verified_clickthrough_count += 1;
                }
            }
        }
        assert!(
            verified_clickthrough_count >= 2,
            "expected at least 1 monitor overlay + 1 preview layered window"
        );
        assert_eq!(
            verified_bar_count, 1,
            "expected 1 interactive non-activating floating control bar window"
        );

        // Verify control event broadcast channel
        let mut rx = overlay.subscribe_control_events();
        overlay.emit_local_control_event(LocalControlEventKind::PauseRequested {
            reason: "unit test".into(),
        });
        let ev = rx.try_recv().expect("control event should be delivered");
        assert!(matches!(
            ev.kind,
            LocalControlEventKind::PauseRequested { .. }
        ));

        // Move cursor smoothly on desktop overlay without stealing foreground focus
        let state = VirtualCursorState {
            session_id: Some("test-session".into()),
            target_window: None,
            target_element_id: Some("btn_1".into()),
            target_bbox: Some(PhysicalRect::new(120, 120, 260, 170)),
            position: PhysicalPoint::new(190, 145),
            phase: CursorPhase::Moving,
            visibility: CursorVisibility::DesktopOverlay,
            mode: ControlMode::Independent,
            occlusion: WindowOcclusion::Visible,
            action_label: Some("Apply".into()),
            pause_reason: None,
        };
        overlay.update_state(state, 50).unwrap();
        overlay
            .trigger_feedback(CursorPhase::Verified, Some("Done".into()))
            .unwrap();

        // Test occluded BackgroundPreview window rendering without stealing foreground focus
        let preview_snap = PreviewSnapshot {
            width: 80,
            height: 60,
            bgra_pixels: vec![0x80; 80 * 60 * 4],
            highlight_in_preview: Some(PhysicalRect::new(10, 10, 50, 30)),
            cursor_in_preview: PhysicalPoint::new(30, 20),
            label: Some("Apply".into()),
        };
        overlay
            .update_background_preview(Some(preview_snap))
            .unwrap();
        overlay
            .update_state(
                VirtualCursorState {
                    position: PhysicalPoint::new(30, 20),
                    phase: CursorPhase::Clicking,
                    visibility: CursorVisibility::BackgroundPreview,
                    occlusion: WindowOcclusion::FullyOccluded,
                    action_label: Some("Apply".into()),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        overlay.update_background_preview(None).unwrap();

        // Hide and restore synchronously for capture fallback (with DwmFlush)
        overlay.set_temporarily_hidden(true);
        overlay.set_temporarily_hidden(false);

        // Foreground window MUST remain completely untouched!
        let fg_after = unsafe { GetForegroundWindow() };
        assert_eq!(
            fg_before, fg_after,
            "Overlay must NEVER steal foreground focus"
        );

        // Clean shutdown removes all registered HWNDs
        overlay.clear_session().unwrap();
        drop(overlay);

        for &h in &hwnds {
            assert!(
                !is_overlay_hwnd(h),
                "HWND 0x{h:X} should be unregistered after Drop"
            );
        }
    }
}
