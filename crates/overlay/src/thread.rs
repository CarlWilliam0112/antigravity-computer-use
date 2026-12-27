//! Dedicated Win32 GUI message-loop thread owning all overlay windows, the occluded
//! background preview window, system tray icon, and global Emergency Stop hotkey.
//!
//! Threading guarantees:
//! - Completely decoupled from tokio and MCP stdio I/O.
//! - Awakened immediately via `PostMessageW(host_hwnd, WM_APP_CMD, ...)` when commands arrive.
//! - Uses a 60fps `WM_TIMER` ONLY while an animation is active; kills the timer when stationary
//!   so idle CPU usage is 0%.

use crate::animator::{CursorAnimator, ANIMATION_TICK_MS};
use crate::control_bar::{FloatingBarAction, FloatingControlBar, WM_APP_BAR_ACTION};
use crate::dpi::{ensure_dpi_awareness_v2, enumerate_monitors};
use crate::hotkey::{EmergencyHotkey, EMERGENCY_HOTKEY_ID};
use crate::i18n::UiLocale;
use crate::preview::BackgroundPreviewWindow;
use crate::registry::global_registry;
use crate::settings::{ensure_config_files_exist, AnimationSpeedPreset, OverlaySettings};
use crate::tray::{TrayAction, TrayController, WM_APP_TRAY};
use crate::window::MonitorOverlayWindow;
use acu_core::{
    AcuError, ControlMode, CursorPhase, CursorVisibility, ErrorCode, LocalControlEvent,
    LocalControlEventKind, MonitorInfo, PhysicalRect, PreviewSnapshot, VirtualCursorState,
};
use std::cell::Cell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Once, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow, KillTimer, PostMessageW,
    PostQuitMessage, RegisterClassExW, SetTimer, SetWindowLongPtrW, TranslateMessage,
    EVENT_OBJECT_LOCATIONCHANGE, GWLP_USERDATA, HWND_MESSAGE, MSG, OBJID_WINDOW, WINDOW_EX_STYLE,
    WINDOW_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_CONTEXTMENU,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
};

const HOST_CLASS_NAME: PCWSTR = w!("AcuOverlayHostMessageWindowClass");
static REGISTER_HOST_CLASS: Once = Once::new();

const WM_APP_CMD: u32 = WM_APP + 0x10;
const WM_APP_TARGET_MOVED: u32 = WM_APP + 0x13;
const TIMER_ANIMATION_ID: usize = 0xAC02;
const TIMER_RESIZE_DEBOUNCE_ID: usize = 0xAC03;
const RESIZE_DEBOUNCE_MS: u32 = 300;

thread_local! {
    static GUI_HOST_HWND: Cell<isize> = const { Cell::new(0) };
}

unsafe extern "system" fn target_location_win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event == EVENT_OBJECT_LOCATIONCHANGE
        && id_object == OBJID_WINDOW.0
        && id_child == 0
        && !hwnd.is_invalid()
    {
        let host_raw = GUI_HOST_HWND.with(|c| c.get());
        if host_raw != 0 {
            let host = HWND(host_raw as *mut std::ffi::c_void);
            let _ = PostMessageW(
                Some(host),
                WM_APP_TARGET_MOVED,
                WPARAM(hwnd.0 as usize),
                LPARAM(0),
            );
        }
    }
}

fn query_live_window_bounds(hwnd_u64: u64) -> Option<PhysicalRect> {
    let hwnd = HWND(hwnd_u64 as *mut std::ffi::c_void);
    if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return None;
    }
    let mut rect = RECT::default();
    let dwm_ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
    };
    if !dwm_ok && unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return None;
    }
    Some(PhysicalRect::new(
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
    ))
}

/// Configuration for `OverlayManager`.
#[derive(Debug, Clone)]
pub struct OverlayConfig {
    /// Install the Windows system tray icon & local control menu (default `true`).
    pub enable_tray: bool,
    /// Register the global Win32 Emergency Stop hotkey (default `true`).
    pub enable_hotkey: bool,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            enable_tray: true,
            enable_hotkey: true,
        }
    }
}

/// Commands dispatched from any caller thread to the dedicated Win32 GUI thread.
pub enum OverlayCommand {
    UpdateState {
        state: VirtualCursorState,
        animate_ms: u32,
        /// Fired once the initial frame is rendered (or once motion settles when animating).
        done_tx: Option<mpsc::SyncSender<()>>,
    },
    UpdateBackgroundPreview {
        preview: Option<PreviewSnapshot>,
        done_tx: Option<mpsc::SyncSender<()>>,
    },
    TriggerFeedback {
        phase: CursorPhase,
        label: Option<String>,
    },
    SetCaptureHidden {
        hidden: bool,
        done_tx: mpsc::SyncSender<()>,
    },
    ClearSession {
        done_tx: Option<mpsc::SyncSender<()>>,
    },
    RefreshMonitors {
        done_tx: Option<mpsc::SyncSender<()>>,
    },
    Shutdown {
        done_tx: mpsc::SyncSender<()>,
    },
}

/// Initialization summary returned synchronously when the GUI thread finishes startup.
pub struct InitSummary {
    pub host_hwnd: u64,
    pub wda_excluded_all: bool,
    pub hotkey_status: (String, Option<String>),
}

/// Shared state accessible from both caller threads and the GUI thread without blocking Win32.
pub struct SharedOverlayState {
    pub wda_excluded_all: AtomicBool,
    pub capture_hidden: AtomicBool,
    pub animate_ms: AtomicU32,
    pub auto_probe_enabled: AtomicBool,
    pub latest_state: RwLock<VirtualCursorState>,
    pub hotkey_status: RwLock<(String, Option<String>)>,
    pub control_tx: broadcast::Sender<LocalControlEvent>,
}

/// Handle to the running dedicated Win32 GUI message-loop thread.
pub struct OverlayThread {
    host_hwnd: u64,
    cmd_tx: mpsc::Sender<OverlayCommand>,
    shared: Arc<SharedOverlayState>,
    join_handle: Option<JoinHandle<()>>,
}

impl OverlayThread {
    /// Spawn the dedicated Win32 GUI thread and wait until all windows/tray/hotkey are initialized.
    pub fn spawn(config: OverlayConfig) -> Result<Self, AcuError> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<OverlayCommand>();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<InitSummary, AcuError>>(1);
        let (control_tx, _) = broadcast::channel::<LocalControlEvent>(64);

        let shared = Arc::new(SharedOverlayState {
            wda_excluded_all: AtomicBool::new(false),
            capture_hidden: AtomicBool::new(false),
            animate_ms: AtomicU32::new(AnimationSpeedPreset::default().animate_ms()),
            auto_probe_enabled: AtomicBool::new(false),
            latest_state: RwLock::new(VirtualCursorState::default()),
            hotkey_status: RwLock::new(("Initializing".to_string(), None)),
            control_tx,
        });

        let shared_for_thread = Arc::clone(&shared);
        let join_handle = thread::Builder::new()
            .name("acu-overlay-gui".to_string())
            .spawn(move || {
                run_gui_thread(config, cmd_rx, init_tx, shared_for_thread);
            })
            .map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("Failed to spawn acu-overlay-gui thread: {e}"),
                )
            })?;

        let summary = init_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| {
                AcuError::new(
                    ErrorCode::InternalError,
                    "Timed out waiting for acu-overlay-gui thread initialization",
                )
            })??;

        shared
            .wda_excluded_all
            .store(summary.wda_excluded_all, Ordering::Release);
        if let Ok(mut guard) = shared.hotkey_status.write() {
            *guard = summary.hotkey_status;
        }

        Ok(Self {
            host_hwnd: summary.host_hwnd,
            cmd_tx,
            shared,
            join_handle: Some(join_handle),
        })
    }

    pub fn shared(&self) -> &Arc<SharedOverlayState> {
        &self.shared
    }

    /// Enqueue a command and immediately wake up the Win32 `GetMessageW` loop.
    pub fn send(&self, cmd: OverlayCommand) -> Result<(), AcuError> {
        self.cmd_tx.send(cmd).map_err(|_| {
            AcuError::new(
                ErrorCode::InternalError,
                "Overlay GUI thread command channel is closed",
            )
        })?;
        unsafe {
            let hwnd = HWND(self.host_hwnd as *mut std::ffi::c_void);
            if !hwnd.is_invalid() {
                let _ = PostMessageW(Some(hwnd), WM_APP_CMD, WPARAM(0), LPARAM(0));
            }
        }
        Ok(())
    }

    /// Gracefully shut down the GUI thread, removing tray icon, hotkey, and all windows.
    pub fn shutdown(&mut self) {
        if let Some(handle) = self.join_handle.take() {
            let (tx, rx) = mpsc::sync_channel::<()>(1);
            if self.send(OverlayCommand::Shutdown { done_tx: tx }).is_ok() {
                let _ = rx.recv_timeout(Duration::from_secs(3));
            }
            let _ = handle.join();
        }
    }
}

impl Drop for OverlayThread {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Internal GUI-thread-owned runtime state stored behind `GWLP_USERDATA` on the host HWND.
struct GuiRuntime {
    host_hwnd: HWND,
    cmd_rx: mpsc::Receiver<OverlayCommand>,
    shared: Arc<SharedOverlayState>,
    monitors: Vec<MonitorInfo>,
    overlays: Vec<MonitorOverlayWindow>,
    preview_window: Option<BackgroundPreviewWindow>,
    control_bar: Option<FloatingControlBar>,
    preview_snapshot: Option<PreviewSnapshot>,
    state: VirtualCursorState,
    settings: OverlaySettings,
    animator: CursorAnimator,
    timer_running: bool,
    capture_hidden: bool,
    emergency_latched: bool,
    target_track_hook: Option<(u32, u64, HWINEVENTHOOK)>,
    last_tracked_window_bounds: Option<PhysicalRect>,
    pending_resize_notify: Option<(u64, PhysicalRect)>,
    pending_motion_waiter: Option<mpsc::SyncSender<()>>,
    tray: TrayController,
    hotkey: EmergencyHotkey,
    shutdown_reply: Option<mpsc::SyncSender<()>>,
}

impl GuiRuntime {
    fn all_wda_excluded(&self) -> bool {
        let overlays_ok =
            !self.overlays.is_empty() && self.overlays.iter().all(|w| w.wda_excluded());
        let preview_ok = self
            .preview_window
            .as_ref()
            .map(|p| p.wda_excluded())
            .unwrap_or(true);
        let bar_ok = self
            .control_bar
            .as_ref()
            .map(|b| b.wda_excluded())
            .unwrap_or(true);
        overlays_ok && preview_ok && bar_ok
    }

    fn recreate_windows(&mut self) {
        self.overlays.clear();
        self.preview_window = None;
        self.control_bar = None;

        match enumerate_monitors() {
            Ok(mons) if !mons.is_empty() => {
                self.monitors = mons;
            }
            Ok(_) => {
                tracing::warn!(
                    "enumerate_monitors returned empty list; retaining previous monitors"
                );
            }
            Err(e) => {
                tracing::warn!("enumerate_monitors failed during refresh: {e}");
            }
        }

        for mon in &self.monitors {
            match MonitorOverlayWindow::create(mon.clone()) {
                Ok(w) => self.overlays.push(w),
                Err(e) => {
                    tracing::error!(monitor = %mon.monitor_id, "Failed to create overlay window: {e}");
                }
            }
        }

        let primary_work = self
            .monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| self.monitors.first())
            .map(|m| (m.work_area, m.scale_factor as f32))
            .unwrap_or((PhysicalRect::new(0, 0, 1920, 1040), 1.0));

        match BackgroundPreviewWindow::create(primary_work.0, primary_work.1) {
            Ok(pw) => self.preview_window = Some(pw),
            Err(e) => {
                tracing::error!("Failed to create background preview window: {e}");
            }
        }

        match FloatingControlBar::create(self.host_hwnd, primary_work.0, primary_work.1) {
            Ok(bar) => self.control_bar = Some(bar),
            Err(e) => {
                tracing::error!("Failed to create floating control bar window: {e}");
            }
        }

        self.shared
            .wda_excluded_all
            .store(self.all_wda_excluded(), Ordering::Release);
    }

    fn set_timer_active(&mut self, active: bool) {
        if active && !self.timer_running {
            unsafe {
                let _ = SetTimer(
                    Some(self.host_hwnd),
                    TIMER_ANIMATION_ID,
                    ANIMATION_TICK_MS,
                    None,
                );
            }
            self.timer_running = true;
        } else if !active && self.timer_running {
            unsafe {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_ANIMATION_ID);
            }
            self.timer_running = false;
        }
    }

    fn release_motion_waiter(&mut self) {
        if let Some(tx) = self.pending_motion_waiter.take() {
            let _ = tx.try_send(());
        }
    }

    fn render_frame(&mut self, now: Instant) {
        let sample = self.animator.sample(now);

        if sample.motion_complete {
            self.release_motion_waiter();
        }

        let accent = self.settings.cursor_theme.accent_color();
        let size_mul = self.settings.cursor_size.multiplier();
        let show_bar = !self.capture_hidden
            && self.settings.show_floating_bar
            && self.state.session_id.is_some()
            && self.state.visibility != CursorVisibility::Hidden;

        // Update all per-monitor desktop overlays
        for overlay in &mut self.overlays {
            overlay.render(
                &self.state,
                &sample,
                self.capture_hidden,
                accent,
                size_mul,
                show_bar,
            );
        }

        // Update or hide the top-center interactive Floating Control Bar
        if let Some(ref mut bar) = self.control_bar {
            if show_bar {
                bar.render_and_show(&self.state, accent);
            } else {
                bar.hide();
            }
        }

        // Update or hide the occluded Background Preview window
        if let Some(ref mut pw) = self.preview_window {
            let show_preview = !self.capture_hidden
                && self.state.visibility == CursorVisibility::BackgroundPreview
                && self.preview_snapshot.is_some();
            if show_preview {
                if let Some(ref snap) = self.preview_snapshot {
                    pw.render_and_show(snap, &self.state, &sample);
                }
            } else {
                pw.hide();
            }
        }

        // Keep 60fps timer active ONLY while animating and visible
        let need_timer = sample.is_animating
            && !self.capture_hidden
            && self.state.visibility != CursorVisibility::Hidden;
        self.set_timer_active(need_timer);
    }

    fn cancel_resize_debounce(&mut self) {
        if self.pending_resize_notify.take().is_some() {
            unsafe {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_RESIZE_DEBOUNCE_ID);
            }
        }
    }

    fn handle_resize_debounce_timer(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_RESIZE_DEBOUNCE_ID);
        }
        if let Some((hwnd, bounds)) = self.pending_resize_notify.take() {
            let _ = self.shared.control_tx.send(LocalControlEvent {
                kind: LocalControlEventKind::TargetWindowResized { hwnd, bounds },
            });
        }
    }

    fn unhook_target_location(&mut self) {
        if let Some((_, _, hook)) = self.target_track_hook.take() {
            if !hook.is_invalid() {
                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            }
        }
        self.last_tracked_window_bounds = None;
        self.cancel_resize_debounce();
    }

    fn sync_target_location_hook(&mut self) {
        let desired = if self.state.session_id.is_some()
            && self.state.visibility != CursorVisibility::Hidden
        {
            self.state
                .target_window
                .as_ref()
                .map(|id| (id.pid, id.hwnd))
        } else {
            None
        };

        match (desired, self.target_track_hook) {
            (None, Some(_)) => self.unhook_target_location(),
            (Some((pid, hwnd)), Some((cur_pid, cur_hwnd, _)))
                if pid == cur_pid && hwnd == cur_hwnd =>
            {
                if let Some(bounds) = query_live_window_bounds(hwnd) {
                    self.last_tracked_window_bounds = Some(bounds);
                }
            }
            (Some((pid, hwnd)), _) => {
                self.unhook_target_location();
                let hook = unsafe {
                    SetWinEventHook(
                        EVENT_OBJECT_LOCATIONCHANGE,
                        EVENT_OBJECT_LOCATIONCHANGE,
                        None,
                        Some(target_location_win_event_proc),
                        pid,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };
                if !hook.is_invalid() {
                    self.target_track_hook = Some((pid, hwnd, hook));
                }
                self.last_tracked_window_bounds = query_live_window_bounds(hwnd);
            }
            (None, None) => {}
        }
    }

    fn handle_target_window_moved_or_resized(&mut self, moved_hwnd: usize) {
        let Some(target_hwnd) = self.state.target_window.as_ref().map(|t| t.hwnd) else {
            return;
        };
        if target_hwnd as usize != moved_hwnd {
            return;
        }
        if self.state.session_id.is_none() || self.state.visibility == CursorVisibility::Hidden {
            return;
        }

        let hwnd = HWND(moved_hwnd as *mut std::ffi::c_void);
        if unsafe { IsIconic(hwnd).as_bool() } {
            if self.state.target_bbox.is_some() {
                self.state.target_bbox = None;
                self.render_frame(Instant::now());
            }
            return;
        }

        let Some(new_bounds) = query_live_window_bounds(target_hwnd) else {
            return;
        };
        if new_bounds.is_empty() {
            return;
        }
        let prev_bounds = self.last_tracked_window_bounds;
        if prev_bounds == Some(new_bounds) {
            return;
        }
        self.last_tracked_window_bounds = Some(new_bounds);

        // Schedule / reset 300ms debounced TargetWindowResized notification whenever bounds change.
        self.pending_resize_notify = Some((target_hwnd, new_bounds));
        unsafe {
            let _ = SetTimer(
                Some(self.host_hwnd),
                TIMER_RESIZE_DEBOUNCE_ID,
                RESIZE_DEBOUNCE_MS,
                None,
            );
        }

        let now = Instant::now();
        if unsafe { GetForegroundWindow() } == hwnd {
            self.state.visibility = CursorVisibility::DesktopOverlay;
            self.state.occlusion = acu_core::WindowOcclusion::Visible;
        }
        let size_changed = prev_bounds
            .map(|p| p.width() != new_bounds.width() || p.height() != new_bounds.height())
            .unwrap_or(true);

        if self.state.target_element_id.is_none() || size_changed {
            // Track the resized/moved window's full recognition region immediately.
            self.state.target_bbox = Some(new_bounds);
            let center = new_bounds.center();
            self.state.position = center;
            let _ = self.animator.set_target(center, 0, now);
        } else if let Some(prev) = prev_bounds {
            // Pure translation (same size): shift the highlighted element box by (dx, dy).
            let dx = new_bounds.left - prev.left;
            let dy = new_bounds.top - prev.top;
            if let Some(bbox) = self.state.target_bbox {
                self.state.target_bbox = Some(PhysicalRect::new(
                    bbox.left + dx,
                    bbox.top + dy,
                    bbox.right + dx,
                    bbox.bottom + dy,
                ));
            }
            let shifted = acu_core::PhysicalPoint::new(
                self.state.position.x + dx,
                self.state.position.y + dy,
            );
            self.state.position = shifted;
            let _ = self.animator.set_target(shifted, 0, now);
        }

        if let Ok(mut guard) = self.shared.latest_state.write() {
            *guard = self.state.clone();
        }
        self.render_frame(now);
    }

    fn update_tray_tooltip(&self) {
        let display_phase = if self.emergency_latched {
            CursorPhase::EmergencyStopped
        } else {
            self.state.phase
        };
        let tip = UiLocale::system().tray_tooltip(self.state.mode, display_phase);
        self.tray.update_tooltip(&tip);
    }

    fn drain_commands(&mut self) {
        let now = Instant::now();
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                OverlayCommand::UpdateState {
                    state,
                    animate_ms,
                    done_tx,
                } => {
                    // Release any superseded waiter before replacing it
                    self.release_motion_waiter();

                    let should_animate = animate_ms > 0
                        && !matches!(state.visibility, CursorVisibility::Hidden)
                        && !matches!(
                            state.phase,
                            CursorPhase::Idle | CursorPhase::EmergencyStopped
                        );

                    let motion_started = if state.visibility == CursorVisibility::Hidden {
                        self.animator.reset();
                        false
                    } else if should_animate {
                        self.animator.set_target(state.position, animate_ms, now)
                    } else {
                        self.animator.set_target(state.position, 0, now)
                    };

                    if state.phase != self.state.phase || state.phase == CursorPhase::Clicking {
                        self.animator.trigger_phase(state.phase, now);
                    }

                    self.state = state.clone();
                    self.sync_target_location_hook();
                    if let Ok(mut guard) = self.shared.latest_state.write() {
                        *guard = state;
                    }
                    self.update_tray_tooltip();

                    if motion_started {
                        self.pending_motion_waiter = done_tx;
                        self.render_frame(now);
                    } else {
                        self.render_frame(now);
                        if let Some(tx) = done_tx {
                            let _ = tx.try_send(());
                        }
                    }
                }
                OverlayCommand::UpdateBackgroundPreview { preview, done_tx } => {
                    self.preview_snapshot = preview;
                    self.render_frame(now);
                    if let Some(tx) = done_tx {
                        let _ = tx.try_send(());
                    }
                }
                OverlayCommand::TriggerFeedback { phase, label } => {
                    self.state.phase = phase;
                    if let Some(lbl) = label {
                        self.state.action_label = Some(lbl);
                    }
                    self.animator.trigger_phase(phase, now);
                    if let Ok(mut guard) = self.shared.latest_state.write() {
                        *guard = self.state.clone();
                    }
                    self.update_tray_tooltip();
                    self.render_frame(now);
                }
                OverlayCommand::SetCaptureHidden { hidden, done_tx } => {
                    self.capture_hidden = hidden;
                    self.shared.capture_hidden.store(hidden, Ordering::Release);
                    if hidden {
                        for overlay in &mut self.overlays {
                            overlay.hide();
                        }
                        if let Some(ref mut pw) = self.preview_window {
                            pw.hide();
                        }
                        if let Some(ref mut bar) = self.control_bar {
                            bar.hide();
                        }
                        self.set_timer_active(false);
                        // Ensure DWM compositor finishes presenting the hidden frame before capture!
                        unsafe {
                            let _ = DwmFlush();
                        }
                    } else {
                        self.render_frame(now);
                    }
                    let _ = done_tx.try_send(());
                }
                OverlayCommand::ClearSession { done_tx } => {
                    self.release_motion_waiter();
                    self.cancel_resize_debounce();
                    self.unhook_target_location();
                    self.animator.reset();
                    self.preview_snapshot = None;
                    self.state = VirtualCursorState::default();
                    if let Ok(mut guard) = self.shared.latest_state.write() {
                        *guard = self.state.clone();
                    }
                    self.update_tray_tooltip();
                    self.render_frame(now);
                    if let Some(tx) = done_tx {
                        let _ = tx.try_send(());
                    }
                }
                OverlayCommand::RefreshMonitors { done_tx } => {
                    self.recreate_windows();
                    self.render_frame(now);
                    if let Some(tx) = done_tx {
                        let _ = tx.try_send(());
                    }
                }
                OverlayCommand::Shutdown { done_tx } => {
                    self.release_motion_waiter();
                    self.cancel_resize_debounce();
                    self.unhook_target_location();
                    self.set_timer_active(false);
                    self.tray.remove();
                    self.hotkey.unregister();
                    self.overlays.clear();
                    self.preview_window = None;
                    self.control_bar = None;
                    self.shutdown_reply = Some(done_tx);
                    unsafe {
                        let _ = DestroyWindow(self.host_hwnd);
                    }
                    return;
                }
            }
        }
    }

    fn handle_emergency_stop(&mut self, source: &str) {
        let now = Instant::now();
        self.emergency_latched = true;
        self.release_motion_waiter();
        self.animator.cancel_all();
        self.state.phase = CursorPhase::EmergencyStopped;
        self.state.mode = ControlMode::Independent;
        self.state.pause_reason = Some(format!("Emergency Stop ({source})"));
        self.animator
            .trigger_phase(CursorPhase::EmergencyStopped, now);

        if let Ok(mut guard) = self.shared.latest_state.write() {
            *guard = self.state.clone();
        }

        self.update_tray_tooltip();
        let locale = UiLocale::system();
        self.tray.show_notification(
            locale.balloon_emergency_title(),
            &locale.banner_emergency_stopped(Some(source)),
            true,
        );
        self.render_frame(now);

        let _ = self.shared.control_tx.send(LocalControlEvent {
            kind: LocalControlEventKind::EmergencyStopTriggered {
                source: source.to_string(),
            },
        });
    }

    fn apply_control_event(&mut self, ev: LocalControlEvent) {
        match &ev.kind {
            LocalControlEventKind::EmergencyStopTriggered { source } => {
                self.handle_emergency_stop(source);
                return;
            }
            LocalControlEventKind::PauseRequested { reason } => {
                self.state.phase = CursorPhase::Paused;
                self.state.pause_reason = Some(reason.clone());
                self.animator
                    .trigger_phase(CursorPhase::Paused, Instant::now());
                if let Ok(mut guard) = self.shared.latest_state.write() {
                    *guard = self.state.clone();
                }
                self.update_tray_tooltip();
                self.render_frame(Instant::now());
            }
            LocalControlEventKind::ResumeRequested => {
                let was_latched = self.emergency_latched;
                self.emergency_latched = false;
                if was_latched
                    || self.state.phase == CursorPhase::Paused
                    || self.state.phase == CursorPhase::EmergencyStopped
                {
                    self.state.phase = CursorPhase::Idle;
                    self.state.pause_reason = None;
                    if let Ok(mut guard) = self.shared.latest_state.write() {
                        *guard = self.state.clone();
                    }
                    self.update_tray_tooltip();
                    self.render_frame(Instant::now());
                }
            }
            LocalControlEventKind::ModeChangedLocally { new_mode } => {
                self.state.mode = *new_mode;
                if let Ok(mut guard) = self.shared.latest_state.write() {
                    *guard = self.state.clone();
                }
                self.update_tray_tooltip();
                self.render_frame(Instant::now());
            }
            LocalControlEventKind::UserInterventionDetected
            | LocalControlEventKind::TargetWindowResized { .. }
            | LocalControlEventKind::AnimationSpeedChanged { .. }
            | LocalControlEventKind::AutoProbeSettingChanged { .. } => {}
        }
        let _ = self.shared.control_tx.send(ev);
    }

    fn handle_floating_bar_action(&mut self, action: FloatingBarAction) {
        let locale = UiLocale::system();
        let ev = match action {
            FloatingBarAction::ToggleMode => {
                let next_mode = if self.state.mode == ControlMode::ForegroundCollaboration {
                    ControlMode::Independent
                } else {
                    ControlMode::ForegroundCollaboration
                };
                LocalControlEvent {
                    kind: LocalControlEventKind::ModeChangedLocally {
                        new_mode: next_mode,
                    },
                }
            }
            FloatingBarAction::TogglePause => {
                if self.state.phase == CursorPhase::Paused {
                    LocalControlEvent {
                        kind: LocalControlEventKind::ResumeRequested,
                    }
                } else {
                    LocalControlEvent {
                        kind: LocalControlEventKind::PauseRequested {
                            reason: locale.tray_pause_reason().to_string(),
                        },
                    }
                }
            }
            FloatingBarAction::EmergencyStop => LocalControlEvent {
                kind: LocalControlEventKind::EmergencyStopTriggered {
                    source: "floating_control_bar".to_string(),
                },
            },
        };
        self.apply_control_event(ev);
    }

    fn handle_tray_menu(&mut self) {
        let (hk_label, _) = self.hotkey.status();
        if let Some(action) = self.tray.show_context_menu(
            self.state.mode,
            self.state.phase,
            self.emergency_latched,
            &hk_label,
            &self.settings,
        ) {
            match action {
                TrayAction::Control(ev) => self.apply_control_event(ev),
                TrayAction::ToggleFloatingBar => {
                    self.settings.show_floating_bar = !self.settings.show_floating_bar;
                    self.settings.save();
                    self.render_frame(Instant::now());
                }
                TrayAction::ToggleAutoProbe => {
                    self.settings.auto_probe_controls = !self.settings.auto_probe_controls;
                    self.settings.save();
                    let enabled = self.settings.auto_probe_controls;
                    self.shared
                        .auto_probe_enabled
                        .store(enabled, Ordering::Release);
                    let _ = self.shared.control_tx.send(LocalControlEvent {
                        kind: LocalControlEventKind::AutoProbeSettingChanged { enabled },
                    });
                }
                TrayAction::SetTheme(theme) => {
                    self.settings.cursor_theme = theme;
                    self.settings.save();
                    self.render_frame(Instant::now());
                }
                TrayAction::SetCursorSize(sz) => {
                    self.settings.cursor_size = sz;
                    self.settings.save();
                    self.render_frame(Instant::now());
                }
                TrayAction::SetAnimationSpeed(preset) => {
                    self.settings.animation_speed = preset;
                    self.settings.save();
                    let animate_ms = preset.animate_ms();
                    self.shared.animate_ms.store(animate_ms, Ordering::Release);
                    self.animator.set_speed_scale(preset.ripple_scale());
                    let _ = self.shared.control_tx.send(LocalControlEvent {
                        kind: LocalControlEventKind::AnimationSpeedChanged { animate_ms },
                    });
                }
                TrayAction::SetHotkey(preset) => {
                    self.settings.emergency_hotkey = preset;
                    self.settings.save();
                    if let Err(msg) = self.hotkey.re_register(preset) {
                        self.tray.show_notification(
                            UiLocale::system().balloon_hotkey_conflict_title(),
                            &msg,
                            true,
                        );
                    }
                    if let Ok(mut guard) = self.shared.hotkey_status.write() {
                        *guard = self.hotkey.status();
                    }
                }
                TrayAction::OpenConfigFolder => {
                    let dir = ensure_config_files_exist();
                    let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
                }
            }
        }
    }
}

fn run_gui_thread(
    config: OverlayConfig,
    cmd_rx: mpsc::Receiver<OverlayCommand>,
    init_tx: mpsc::SyncSender<Result<InitSummary, AcuError>>,
    shared: Arc<SharedOverlayState>,
) {
    ensure_dpi_awareness_v2();

    let hinstance = match unsafe { GetModuleHandleW(None) } {
        Ok(hmod) => HINSTANCE(hmod.0),
        Err(e) => {
            let _ = init_tx.send(Err(AcuError::new(
                ErrorCode::InternalError,
                format!("GetModuleHandleW failed on GUI thread: {e}"),
            )));
            return;
        }
    };

    REGISTER_HOST_CLASS.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinstance,
            lpszClassName: HOST_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });

    // Note: use top-level hidden window (not HWND_MESSAGE) so it receives WM_DISPLAYCHANGE
    // and tray messages reliably across all Windows 11 configurations, while staying invisible
    // and excluded from list_windows via OverlayHwndRegistry.
    let host_hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            HOST_CLASS_NAME,
            w!("Antigravity Overlay Host"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(e) => {
            // Fallback to HWND_MESSAGE if regular hidden host creation ever fails
            match unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    HOST_CLASS_NAME,
                    w!("Antigravity Overlay Host"),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(hinstance),
                    None,
                )
            } {
                Ok(hwnd) => hwnd,
                Err(_) => {
                    let _ = init_tx.send(Err(AcuError::new(
                        ErrorCode::InternalError,
                        format!("Failed to create overlay host window: {e}"),
                    )));
                    return;
                }
            }
        }
    };

    global_registry().register(host_hwnd.0 as u64);

    let monitors = match enumerate_monitors() {
        Ok(m) if !m.is_empty() => m,
        _ => vec![MonitorInfo {
            monitor_id: "PRIMARY_FALLBACK".to_string(),
            is_primary: true,
            bounds: PhysicalRect::new(0, 0, 1920, 1080),
            work_area: PhysicalRect::new(0, 0, 1920, 1040),
            dpi_x: 96,
            dpi_y: 96,
            scale_factor: 1.0,
        }],
    };

    let settings = OverlaySettings::load_or_default();
    shared
        .animate_ms
        .store(settings.animation_speed.animate_ms(), Ordering::Release);
    shared
        .auto_probe_enabled
        .store(settings.auto_probe_controls, Ordering::Release);

    let mut animator = CursorAnimator::new();
    animator.set_speed_scale(settings.animation_speed.ripple_scale());

    let hotkey = if config.enable_hotkey {
        EmergencyHotkey::register_with_preferred(host_hwnd, settings.emergency_hotkey)
    } else {
        EmergencyHotkey::disabled(host_hwnd)
    };
    let hotkey_status = hotkey.status();

    let tray = if config.enable_tray {
        let locale = UiLocale::system();
        let t = TrayController::install(host_hwnd, locale.tray_initial_tooltip());
        // Only pop a Windows balloon notification if ALL hotkey candidates failed to register;
        // when a fallback hotkey succeeded cleanly, keep it quiet (visible in tray menu & list_windows).
        if !hotkey.is_registered() {
            if let Some(ref conflict) = hotkey_status.1 {
                t.show_notification(locale.balloon_hotkey_conflict_title(), conflict, true);
            }
        }
        t
    } else {
        TrayController::disabled(host_hwnd)
    };

    let mut runtime = Box::new(GuiRuntime {
        host_hwnd,
        cmd_rx,
        shared,
        monitors,
        overlays: Vec::new(),
        preview_window: None,
        control_bar: None,
        preview_snapshot: None,
        state: VirtualCursorState::default(),
        settings,
        animator,
        timer_running: false,
        capture_hidden: false,
        emergency_latched: false,
        target_track_hook: None,
        last_tracked_window_bounds: None,
        pending_resize_notify: None,
        pending_motion_waiter: None,
        tray,
        hotkey,
        shutdown_reply: None,
    });

    runtime.recreate_windows();

    let wda_excluded_all = runtime.all_wda_excluded();
    let runtime_ptr = Box::into_raw(runtime);
    GUI_HOST_HWND.with(|c| c.set(host_hwnd.0 as isize));
    unsafe {
        SetWindowLongPtrW(host_hwnd, GWLP_USERDATA, runtime_ptr as isize);
    }

    let _ = init_tx.send(Ok(InitSummary {
        host_hwnd: host_hwnd.0 as u64,
        wda_excluded_all,
        hotkey_status,
    }));

    // Dedicated Win32 message loop
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        SetWindowLongPtrW(host_hwnd, GWLP_USERDATA, 0);
    }

    // Reclaim runtime and run clean Drops (removes tray, unregisters hotkey, destroys windows)
    GUI_HOST_HWND.with(|c| c.set(0));
    let mut runtime = unsafe { Box::from_raw(runtime_ptr) };
    runtime.release_motion_waiter();
    runtime.unhook_target_location();
    runtime.tray.remove();
    runtime.hotkey.unregister();
    runtime.overlays.clear();
    runtime.preview_window = None;
    runtime.control_bar = None;
    global_registry().unregister(host_hwnd.0 as u64);

    if let Some(reply) = runtime.shutdown_reply.take() {
        let _ = reply.try_send(());
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GuiRuntime;
    if !ptr.is_null() {
        let runtime = &mut *ptr;
        match msg {
            WM_APP_CMD => {
                runtime.drain_commands();
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_ANIMATION_ID => {
                runtime.render_frame(Instant::now());
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_RESIZE_DEBOUNCE_ID => {
                runtime.handle_resize_debounce_timer();
                return LRESULT(0);
            }
            WM_HOTKEY if wparam.0 as i32 == EMERGENCY_HOTKEY_ID => {
                runtime.handle_emergency_stop("global_hotkey");
                return LRESULT(0);
            }
            WM_APP_TRAY => {
                let mouse_msg = (lparam.0 & 0xFFFF) as u32;
                if mouse_msg == WM_RBUTTONUP
                    || mouse_msg == WM_LBUTTONUP
                    || mouse_msg == WM_CONTEXTMENU
                {
                    runtime.handle_tray_menu();
                }
                return LRESULT(0);
            }
            WM_APP_BAR_ACTION => {
                if let Some(action) = FloatingBarAction::from_wparam(wparam.0) {
                    runtime.handle_floating_bar_action(action);
                }
                return LRESULT(0);
            }
            WM_APP_TARGET_MOVED => {
                runtime.handle_target_window_moved_or_resized(wparam.0);
                return LRESULT(0);
            }
            WM_DISPLAYCHANGE => {
                tracing::info!("WM_DISPLAYCHANGE received; rebuilding monitor overlay windows");
                runtime.recreate_windows();
                runtime.render_frame(Instant::now());
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    } else if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}
