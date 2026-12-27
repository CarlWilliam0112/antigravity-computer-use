//! `acu-windows-desktop`: Windows 11 desktop backend implementing `acu_core::DesktopBackend`.
//!
//! Capabilities:
//! - Per-Monitor DPI Awareness V2 initialization + physical monitor enumeration (including negative secondary coords)
//! - Window discovery (`DWMWA_EXTENDED_FRAME_BOUNDS`, `DWMWA_CLOAKED`, PID + `GetProcessTimes`, UIPI elevation, Z-order occlusion)
//! - Strictly read-only `IsolationSnapshot` capture & invariant verification
//! - Dedicated windowless COM MTA (`COINIT_MULTITHREADED`) UIA worker thread with `IUIAutomation2` timeouts, `IsHungAppWindow` guard, and automatic hang respawn
//! - Password safety (`CurrentIsPassword` + `ES_PASSWORD` never read and always solid-black redacted)
//! - In-memory `PrintWindow(PW_RENDERFULLCONTENT)` + BitBlt capture with `WDA_EXCLUDEFROMCAPTURE` verification, hide/`DwmFlush` fallback, black/DRM detection, and stale-frame hashing
//! - Dynamic `Windows.Media.Ocr` language discovery + physical bounding-box mapping
//! - In-memory Set-of-Mark annotation & PNG encoding (ZERO disk persistence)
//! - Strictly gated Foreground Collaboration `SendInput` executor with pressed-key tracking (`emergency_release_all_keys`) and `WH_MOUSE_LL`/`WH_KEYBOARD_LL` user-intervention detection.

pub mod capture;
pub mod dpi;
pub mod foreground_input;
pub mod isolation;
pub mod ocr;
pub mod som;
pub mod uia_patterns;
pub mod uia_worker;
pub mod window_enum;

pub use acu_core::{CaptureFrame, CaptureMethod, DesktopBackend};
pub use capture::{
    compute_frame_hash, is_black_or_protected_frame, verify_overlay_display_affinity,
    StaleFrameTracker,
};
pub use dpi::{enumerate_monitors, init_per_monitor_dpi_v2};
pub use foreground_input::{
    bring_window_to_foreground, emergency_release_all_keys, has_user_intervened,
    reset_user_intervention, set_intervention_notifier,
};
pub use ocr::list_ocr_languages;
pub use som::{
    collect_sensitive_rects, draw_som_annotations, encode_rgba_to_png, redact_sensitive_rects,
    render_observation_image, ObservationImageOptions, RenderedObservationImage,
};
pub use window_enum::{
    extract_window_identity, find_browser_viewport_bounds, is_current_process_elevated,
};

use acu_core::{
    ActionKind, AcuError, IsolationSnapshot, LocalControlEvent, MonitorInfo, OcrResult, UiElement,
    WindowIdentity, WindowInfo,
};
use async_trait::async_trait;
use std::sync::{Arc, RwLock};
use tokio::sync::broadcast;
use uia_worker::UiaWorkerPool;

type OverlayHwndProvider = Arc<dyn Fn() -> Vec<u64> + Send + Sync>;

/// Production Windows 11 implementation of `acu_core::DesktopBackend`.
pub struct WindowsDesktopBackend {
    uia_pool: UiaWorkerPool,
    overlay_hwnd_provider: RwLock<Option<OverlayHwndProvider>>,
    stale_tracker: StaleFrameTracker,
}

impl Default for WindowsDesktopBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsDesktopBackend {
    /// Initialize Per-Monitor DPI V2 and create a ready `WindowsDesktopBackend`
    /// with a dedicated COM MTA UIA worker thread.
    pub fn new() -> Self {
        init_per_monitor_dpi_v2();
        Self {
            uia_pool: UiaWorkerPool::default(),
            overlay_hwnd_provider: RwLock::new(None),
            stale_tracker: StaleFrameTracker::new(),
        }
    }

    /// Attach a dynamic provider returning all active plugin overlay & preview HWNDs
    /// so `list_windows` and occlusion calculation always exclude the plugin's own overlays.
    pub fn set_overlay_hwnd_provider(&self, provider: OverlayHwndProvider) {
        if let Ok(mut guard) = self.overlay_hwnd_provider.write() {
            *guard = Some(provider);
        }
    }

    /// Wire a broadcast sender to immediately receive `UserInterventionDetected` events
    /// while Foreground Collaboration monitoring is enabled.
    pub fn set_intervention_notifier(&self, tx: Option<broadcast::Sender<LocalControlEvent>>) {
        foreground_input::set_intervention_notifier(tx);
    }

    /// Immediately release any virtual keys held by the Foreground Collaboration executor.
    pub fn emergency_release_all_keys(&self) {
        foreground_input::emergency_release_all_keys();
    }

    /// Check whether a captured frame hash matches the previous frame for the same HWND.
    pub fn record_frame_hash(&self, hwnd: u64, hash: [u8; 32]) -> (bool, u32) {
        self.stale_tracker.record(hwnd, hash)
    }

    /// Clear in-memory stale frame tracking state (called on `stop_session`).
    pub fn clear_ephemeral_state(&self) {
        self.stale_tracker.clear();
        foreground_input::emergency_release_all_keys();
        let _ = foreground_input::set_user_intervention_monitor(false);
    }

    fn current_overlay_hwnds(&self) -> Vec<u64> {
        if let Ok(guard) = self.overlay_hwnd_provider.read() {
            if let Some(ref provider) = *guard {
                return provider();
            }
        }
        Vec::new()
    }
}

#[async_trait]
impl DesktopBackend for WindowsDesktopBackend {
    fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>, AcuError> {
        dpi::enumerate_monitors()
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>, AcuError> {
        let excluded = self.current_overlay_hwnds();
        window_enum::list_windows(&excluded)
    }

    fn inspect_window(&self, identity: &WindowIdentity) -> Result<WindowInfo, AcuError> {
        let excluded = self.current_overlay_hwnds();
        window_enum::inspect_window(identity, &excluded)
    }

    fn verify_window_identity(&self, identity: &WindowIdentity) -> Result<(), AcuError> {
        window_enum::verify_window_identity(identity)
    }

    fn snapshot_isolation(&self, target: &WindowIdentity) -> Result<IsolationSnapshot, AcuError> {
        isolation::snapshot_isolation(target)
    }

    fn verify_isolation_preserved(
        &self,
        before: &IsolationSnapshot,
        after: &IsolationSnapshot,
    ) -> Result<(), AcuError> {
        isolation::verify_isolation_preserved(before, after)
    }

    async fn inspect_uia_tree(
        &self,
        identity: &WindowIdentity,
        max_depth: usize,
    ) -> Result<Vec<UiElement>, AcuError> {
        self.uia_pool.inspect_tree(identity, max_depth).await
    }

    async fn execute_uia_action(
        &self,
        identity: &WindowIdentity,
        element: &UiElement,
        action: &ActionKind,
    ) -> Result<String, AcuError> {
        self.uia_pool
            .execute_action(identity, element, action)
            .await
    }

    async fn capture_window(
        &self,
        identity: &WindowIdentity,
        overlay_hwnds: &[u64],
        hide_overlay_cb: Option<&(dyn Fn(bool) + Send + Sync)>,
    ) -> Result<CaptureFrame, AcuError> {
        let mut combined = self.current_overlay_hwnds();
        combined.extend_from_slice(overlay_hwnds);
        capture::capture_window(identity, &combined, hide_overlay_cb).await
    }

    async fn run_ocr(
        &self,
        frame: &CaptureFrame,
        preferred_lang: Option<&str>,
    ) -> Result<OcrResult, AcuError> {
        ocr::run_ocr(frame, preferred_lang).await
    }

    fn list_ocr_languages(&self) -> Vec<String> {
        ocr::list_ocr_languages()
    }

    async fn execute_foreground_input(&self, action: &ActionKind) -> Result<(), AcuError> {
        foreground_input::execute_foreground_input(action).await
    }

    fn set_user_intervention_monitor(&self, enabled: bool) -> Result<(), AcuError> {
        foreground_input::set_user_intervention_monitor(enabled)
    }

    async fn request_local_high_impact_confirmation(
        &self,
        summary: &str,
    ) -> Result<bool, AcuError> {
        isolation::request_local_high_impact_confirmation(summary).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn backend_smoke_monitors_windows_isolation_and_uia_worker() {
        let backend = WindowsDesktopBackend::new();
        let monitors = backend.enumerate_monitors().expect("enumerate_monitors");
        assert!(!monitors.is_empty());

        let windows = backend.list_windows().expect("list_windows");
        assert!(!backend.list_ocr_languages().is_empty());

        // If at least one non-elevated visible window exists, test read-only snapshot_isolation
        // and verify it does NOT perturb cursor/focus/clipboard.
        if let Some(win) = windows.iter().find(|w| !w.is_elevated && !w.is_minimized) {
            let s1 = backend
                .snapshot_isolation(&win.identity)
                .expect("snapshot_isolation before");
            let s2 = backend
                .snapshot_isolation(&win.identity)
                .expect("snapshot_isolation after");
            assert_eq!(s1.foreground_hwnd, s2.foreground_hwnd);
            assert_eq!(s1.clipboard_sequence_number, s2.clipboard_sequence_number);
            assert_eq!(s1.target_identity, s2.target_identity);
        }
    }
}
