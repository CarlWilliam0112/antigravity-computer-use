//! Win32 window discovery, process-bound `WindowIdentity`, UIPI elevation detection,
//! DWM extended bounds, cloaked-window filtering, and Z-order occlusion analysis.

use crate::dpi::{dpi_for_monitor, enumerate_monitors, init_per_monitor_dpi_v2};
use acu_core::{
    compute_occlusion, sanitize_untrusted_text, AcuError, ErrorCode, MonitorInfo, PhysicalPoint,
    PhysicalRect, WindowIdentity, WindowInfo, WindowOcclusion, STANDARD_DPI,
};
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, HWND, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetClientRect, GetForegroundWindow,
    GetLayeredWindowAttributes, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    SendMessageTimeoutW, GWL_EXSTYLE, GW_HWNDPREV, GW_OWNER, HTTRANSPARENT,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SMTO_ABORTIFHUNG, WM_NCHITTEST, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

#[inline]
pub(crate) fn hwnd_to_u64(hwnd: HWND) -> u64 {
    hwnd.0 as usize as u64
}

#[inline]
pub(crate) fn u64_to_hwnd(val: u64) -> HWND {
    HWND(val as usize as *mut c_void)
}

/// Convert Win32 `FILETIME` to 100-ns ticks since 1601-01-01 UTC.
#[inline]
fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Returns `true` if the current process itself is elevated.
pub fn is_current_process_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let elevated = query_token_elevation(token);
        let _ = CloseHandle(token);
        elevated
    }
}

unsafe fn query_token_elevation(token: HANDLE) -> bool {
    let mut elevation = TOKEN_ELEVATION::default();
    let mut return_len = 0u32;
    let ok = GetTokenInformation(
        token,
        TokenElevation,
        Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
        size_of::<TOKEN_ELEVATION>() as u32,
        &mut return_len,
    );
    ok.is_ok() && elevation.TokenIsElevated != 0
}

#[derive(Debug, Clone)]
pub(crate) struct ProcessMetadata {
    pub pid: u32,
    pub creation_time_100ns: u64,
    pub process_name: String,
    pub is_elevated: bool,
}

/// Extract PID, process creation time, executable basename, and UIPI elevation flag for `hwnd`.
pub(crate) fn query_process_metadata(hwnd: HWND) -> Result<ProcessMetadata, AcuError> {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return Err(AcuError::new(
            ErrorCode::WindowNotFound,
            format!("HWND 0x{:X} has no associated PID", hwnd_to_u64(hwnd)),
        ));
    }

    let current_pid = unsafe { GetCurrentProcessId() };
    let self_elevated = is_current_process_elevated();

    let hproc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
    let Ok(hproc) = hproc else {
        // Access denied on another process typically means UIPI / higher elevation / PPL.
        return Ok(ProcessMetadata {
            pid,
            creation_time_100ns: 1, // Non-zero sentinel so callers know process is protected
            process_name: format!("pid_{pid}.exe"),
            is_elevated: pid != current_pid && !self_elevated,
        });
    };

    let mut creation = FILETIME::default();
    let mut exit_t = FILETIME::default();
    let mut kernel_t = FILETIME::default();
    let mut user_t = FILETIME::default();
    let creation_time_100ns = unsafe {
        if GetProcessTimes(
            hproc,
            &mut creation,
            &mut exit_t,
            &mut kernel_t,
            &mut user_t,
        )
        .is_ok()
        {
            filetime_to_u64(creation).max(1)
        } else {
            1
        }
    };

    let mut name_buf = vec![0u16; 1024];
    let mut name_len = name_buf.len() as u32;
    let process_name = unsafe {
        if QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_WIN32,
            PWSTR(name_buf.as_mut_ptr()),
            &mut name_len,
        )
        .is_ok()
        {
            let full = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string()
        } else {
            format!("pid_{pid}.exe")
        }
    };

    let is_elevated = unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(hproc, TOKEN_QUERY, &mut token).is_ok() {
            let target_elevated = query_token_elevation(token);
            let _ = CloseHandle(token);
            // UIPI blocks automation ONLY when target is elevated and our process is NOT elevated.
            target_elevated && !self_elevated
        } else {
            // If we could open PROCESS_QUERY_LIMITED_INFORMATION but cannot query token,
            // it's usually an elevated/protected process when we are non-elevated.
            pid != current_pid && !self_elevated
        }
    };

    unsafe {
        let _ = CloseHandle(hproc);
    }

    Ok(ProcessMetadata {
        pid,
        creation_time_100ns,
        process_name,
        is_elevated,
    })
}

/// Extract live `WindowIdentity { hwnd, pid, process_creation_time_100ns }` for `hwnd`.
pub fn extract_window_identity(hwnd: HWND) -> Result<WindowIdentity, AcuError> {
    if hwnd.0.is_null() || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
        return Err(AcuError::new(
            ErrorCode::WindowNotFound,
            format!("Window 0x{:X} no longer exists", hwnd_to_u64(hwnd)),
        ));
    }
    let meta = query_process_metadata(hwnd)?;
    Ok(WindowIdentity::new(
        hwnd_to_u64(hwnd),
        meta.pid,
        meta.creation_time_100ns,
    ))
}

/// Verify that `identity` still points to the exact same live HWND + PID + process creation time.
pub fn verify_window_identity(identity: &WindowIdentity) -> Result<(), AcuError> {
    let hwnd = u64_to_hwnd(identity.hwnd);
    if hwnd.0.is_null() || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
        return Err(AcuError::new(
            ErrorCode::WindowNotFound,
            format!("Window 0x{:X} was closed or destroyed", identity.hwnd),
        ));
    }
    let live = extract_window_identity(hwnd)?;
    // Allow <= 10_000 ticks (1 ms) tolerance on `process_creation_time_100ns` because JSON/JS
    // MCP hosts serialize 64-bit timestamps as IEEE-754 f64 (15 significant digits in scientific
    // notation can round ~500 ticks of 57-bit FILETIME ~1.34e17), while remaining 100% immune to PID reuse.
    let same_process = live.hwnd == identity.hwnd
        && live.pid == identity.pid
        && live
            .process_creation_time_100ns
            .abs_diff(identity.process_creation_time_100ns)
            <= 10_000;
    if !same_process {
        return Err(AcuError::new(
            ErrorCode::WindowIdentityMismatch,
            format!(
                "Window identity mismatch for 0x{:X}: expected pid={} ct={}, got pid={} ct={}",
                identity.hwnd,
                identity.pid,
                identity.process_creation_time_100ns,
                live.pid,
                live.process_creation_time_100ns
            ),
        ));
    }
    Ok(())
}

/// Check whether DWM considers `hwnd` cloaked (e.g., suspended UWP app or window on another virtual desktop).
pub(crate) fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

/// Accurate visible visual bounds via `DWMWA_EXTENDED_FRAME_BOUNDS` with fallback to `GetWindowRect`.
pub(crate) fn get_extended_window_bounds(hwnd: HWND) -> Option<PhysicalRect> {
    let mut rect = RECT::default();
    let got_dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut c_void,
            size_of::<RECT>() as u32,
        )
        .is_ok()
    };
    if got_dwm && rect.right > rect.left && rect.bottom > rect.top {
        return Some(PhysicalRect::new(
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
        ));
    }
    unsafe {
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            return Some(PhysicalRect::new(
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
            ));
        }
    }
    None
}

/// Raw Win32 `GetWindowRect` (includes invisible DWM resize borders; needed to align `PrintWindow`).
pub(crate) fn get_raw_window_rect(hwnd: HWND) -> Option<PhysicalRect> {
    let mut rect = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            return Some(PhysicalRect::new(
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
            ));
        }
    }
    None
}

/// Client area bounds mapped into virtual desktop physical coordinates.
pub(crate) fn get_client_screen_bounds(hwnd: HWND, fallback: PhysicalRect) -> PhysicalRect {
    let mut client = RECT::default();
    unsafe {
        if GetClientRect(hwnd, &mut client).is_ok() {
            let mut tl = POINT {
                x: client.left,
                y: client.top,
            };
            let mut br = POINT {
                x: client.right,
                y: client.bottom,
            };
            if ClientToScreen(hwnd, &mut tl).as_bool() && ClientToScreen(hwnd, &mut br).as_bool() {
                let r = PhysicalRect::new(tl.x, tl.y, br.x, br.y);
                if !r.is_empty() {
                    return r;
                }
            }
        }
    }
    fallback
}

pub(crate) fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            return String::new();
        }
        sanitize_untrusted_text(&String::from_utf16_lossy(&buf[..copied as usize]), 256)
    }
}

pub(crate) fn get_window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    unsafe {
        let copied = GetClassNameW(hwnd, &mut buf);
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

struct BrowserViewportSearch {
    best_render_widget: Option<PhysicalRect>,
    best_d3d_window: Option<PhysicalRect>,
}

/// Find the real Chromium/Edge render widget child (`Chrome_RenderWidgetHostHWND` or
/// `Intermediate D3D Window` with a non-empty visible rect) via `EnumChildWindows` and
/// return its exact `GetWindowRect` in physical screen coordinates.
pub fn find_browser_viewport_bounds(hwnd: HWND) -> Option<PhysicalRect> {
    if hwnd.0.is_null()
        || unsafe { !IsWindow(Some(hwnd)).as_bool() }
        || unsafe { IsIconic(hwnd).as_bool() }
    {
        return None;
    }

    let mut search = BrowserViewportSearch {
        best_render_widget: None,
        best_d3d_window: None,
    };
    let ptr = &mut search as *mut BrowserViewportSearch as isize;
    let _ = unsafe { EnumChildWindows(Some(hwnd), Some(enum_browser_viewport_proc), LPARAM(ptr)) };

    search.best_render_widget.or(search.best_d3d_window)
}

unsafe extern "system" fn enum_browser_viewport_proc(child: HWND, lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(child).as_bool() {
        return BOOL(1);
    }

    let cls = get_window_class_name(child);
    let is_render_widget = cls == "Chrome_RenderWidgetHostHWND";
    let is_d3d_window = !is_render_widget && cls == "Intermediate D3D Window";
    if !is_render_widget && !is_d3d_window {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    if GetWindowRect(child, &mut rect).is_ok() {
        let phys = PhysicalRect::new(rect.left, rect.top, rect.right, rect.bottom);
        if !phys.is_empty() {
            let search = &mut *(lparam.0 as *mut BrowserViewportSearch);
            let slot = if is_render_widget {
                &mut search.best_render_widget
            } else {
                &mut search.best_d3d_window
            };
            let is_larger = match *slot {
                Some(cur) => phys.area() > cur.area(),
                None => true,
            };
            if is_larger {
                *slot = Some(phys);
            }
        }
    }

    BOOL(1)
}

/// Returns `true` if `hwnd` is a click-through transparent layered overlay (`WS_EX_LAYERED | WS_EX_TRANSPARENT`).
fn is_clickthrough_overlay_style(hwnd: HWND) -> bool {
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
    let has_layered = (ex & WS_EX_LAYERED.0) != 0;
    let has_transparent = (ex & WS_EX_TRANSPARENT.0) != 0;
    has_layered && has_transparent
}

/// Returns `true` if `hwnd` is a `WS_EX_LAYERED` window whose global alpha is nearly invisible (`alpha < 16`).
fn is_nearly_invisible_layered(hwnd: HWND, ex_style: u32) -> bool {
    if (ex_style & WS_EX_LAYERED.0) == 0 {
        return false;
    }
    let mut alpha: u8 = 255;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    unsafe {
        GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
            && (flags & LWA_ALPHA) != LAYERED_WINDOW_ATTRIBUTES_FLAGS(0)
            && alpha < 16
    }
}

/// Pack a screen-space `PhysicalPoint` (including negative secondary-monitor coordinates)
/// into a Win32 `WM_NCHITTEST` `LPARAM` (`MAKELPARAM(x, y)`).
#[inline]
fn pack_nchittest_lparam(pt: PhysicalPoint) -> LPARAM {
    let xy = ((pt.x as u16 as usize) | ((pt.y as u16 as usize) << 16)) as isize;
    LPARAM(xy)
}

/// Probe whether a `WS_EX_LAYERED | WS_EX_TOPMOST` window (such as a GPU/game HUD overlay
/// rendered via `UpdateLayeredWindow`) is genuinely click-through at `probe_point`.
fn is_layered_topmost_clickthrough_at(
    hwnd: HWND,
    ex_style: u32,
    probe_point: PhysicalPoint,
) -> bool {
    let is_layered_topmost = (ex_style & WS_EX_LAYERED.0) != 0 && (ex_style & WS_EX_TOPMOST.0) != 0;
    if !is_layered_topmost {
        return false;
    }
    let mut hit: usize = 0;
    let res = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NCHITTEST,
            WPARAM(0),
            pack_nchittest_lparam(probe_point),
            SMTO_ABORTIFHUNG,
            40,
            Some(&mut hit),
        )
    };
    res.0 != 0 && hit == (HTTRANSPARENT as isize as usize)
}

/// Compute exact Z-order occlusion for `hwnd` by walking `GetWindow(GW_HWNDPREV)` above it.
pub(crate) fn compute_window_z_occlusion(
    hwnd: HWND,
    target_bounds: PhysicalRect,
    excluded_hwnds: &HashSet<u64>,
) -> (WindowOcclusion, f32) {
    if unsafe { IsIconic(hwnd).as_bool() } || is_window_cloaked(hwnd) || target_bounds.is_empty() {
        return (WindowOcclusion::MinimizedOrCloaked, 1.0);
    }

    let target_center = target_bounds.center();
    let mut higher_rects = Vec::new();
    let mut cursor = unsafe { GetWindow(hwnd, GW_HWNDPREV) };
    let mut guard_steps = 0usize;

    while let Ok(prev) = cursor {
        if prev.0.is_null() || guard_steps > 2048 {
            break;
        }
        guard_steps += 1;

        let raw = hwnd_to_u64(prev);
        let ex = unsafe { GetWindowLongW(prev, GWL_EXSTYLE) as u32 };
        let is_clickthrough_style = (ex & WS_EX_LAYERED.0) != 0 && (ex & WS_EX_TRANSPARENT.0) != 0;

        let skip = excluded_hwnds.contains(&raw)
            || unsafe { !IsWindowVisible(prev).as_bool() }
            || unsafe { IsIconic(prev).as_bool() }
            || is_window_cloaked(prev)
            || is_clickthrough_style
            || is_nearly_invisible_layered(prev, ex);

        if !skip {
            let cls = get_window_class_name(prev);
            // Ignore Windows shell/desktop/IME helper windows that do not occlude user apps.
            let is_shell_helper = matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "EdgeUiInputTopWndClass"
                    | "Shell_InputSwitchTopLevelWindow"
                    | "MSCTFIME UI"
                    | "IME"
            );
            if !is_shell_helper {
                if let Some(bounds) = get_extended_window_bounds(prev) {
                    if let Some(overlap) = target_bounds.intersect(&bounds) {
                        // (c) Owned minor popups/tooltips via real Win32 GW_OWNER ownership.
                        let is_owned_minor_popup = unsafe { GetWindow(prev, GW_OWNER) }.ok()
                            == Some(hwnd)
                            && ((ex & WS_EX_TOOLWINDOW.0) != 0
                                || bounds.area().saturating_mul(4) < target_bounds.area());

                        // (d) For other WS_EX_LAYERED | WS_EX_TOPMOST windows (such as GPU/game
                        // overlays using UpdateLayeredWindow), probe click-through via WM_NCHITTEST.
                        let probe_pt = if bounds.contains(target_center) {
                            target_center
                        } else {
                            overlap.center()
                        };
                        let is_clickthrough_topmost = !is_owned_minor_popup
                            && is_layered_topmost_clickthrough_at(prev, ex, probe_pt);

                        if !is_owned_minor_popup && !is_clickthrough_topmost {
                            higher_rects.push(bounds);
                        }
                    }
                }
            }
        }

        cursor = unsafe { GetWindow(prev, GW_HWNDPREV) };
    }

    compute_occlusion(target_bounds, &higher_rects)
}

fn resolve_monitor_and_dpi(
    hwnd: HWND,
    bounds: PhysicalRect,
    monitors: &[MonitorInfo],
) -> (String, u32) {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let (dpi_x, _) = dpi_for_monitor(hmon);
    let center = bounds.center();
    if let Some(mon) = acu_core::find_monitor_for_point(monitors, center) {
        return (
            mon.monitor_id.clone(),
            dpi_x.max(mon.dpi_x).max(STANDARD_DPI),
        );
    }
    ("mon_0".to_string(), dpi_x.max(STANDARD_DPI))
}

fn build_window_info(
    hwnd: HWND,
    fg_hwnd: u64,
    monitors: &[MonitorInfo],
    excluded_hwnds: &HashSet<u64>,
) -> Result<WindowInfo, AcuError> {
    let meta = query_process_metadata(hwnd)?;
    let raw_hwnd = hwnd_to_u64(hwnd);
    let identity = WindowIdentity::new(raw_hwnd, meta.pid, meta.creation_time_100ns);

    let title = get_window_title(hwnd);
    let class_name = get_window_class_name(hwnd);
    let is_minimized = unsafe { IsIconic(hwnd).as_bool() };
    let bounds = get_extended_window_bounds(hwnd).unwrap_or_default();
    let client_bounds = get_client_screen_bounds(hwnd, bounds);
    let viewport_bounds = if is_minimized {
        None
    } else {
        find_browser_viewport_bounds(hwnd)
    };
    let (monitor_id, dpi) = resolve_monitor_and_dpi(hwnd, bounds, monitors);
    let (occlusion, occluded_ratio) = compute_window_z_occlusion(hwnd, bounds, excluded_hwnds);

    Ok(WindowInfo {
        identity,
        title,
        class_name,
        process_name: meta.process_name,
        app_version: None,
        bounds,
        client_bounds,
        viewport_bounds,
        monitor_id,
        dpi,
        is_foreground: raw_hwnd == fg_hwnd,
        is_minimized,
        is_elevated: meta.is_elevated,
        occlusion,
        occluded_ratio,
    })
}

/// Enumerate all visible, non-cloaked, non-zero-size top-level windows,
/// excluding plugin overlay HWNDs.
pub fn list_windows(excluded_hwnds: &[u64]) -> Result<Vec<WindowInfo>, AcuError> {
    init_per_monitor_dpi_v2();
    let monitors = enumerate_monitors().unwrap_or_default();
    let excluded: HashSet<u64> = excluded_hwnds.iter().copied().collect();
    let fg_hwnd = hwnd_to_u64(unsafe { GetForegroundWindow() });

    let mut raw_hwnds: Vec<HWND> = Vec::new();
    let ptr = &mut raw_hwnds as *mut Vec<HWND> as isize;
    let _ = unsafe { EnumWindows(Some(enum_windows_proc), LPARAM(ptr)) };

    let mut out = Vec::new();
    for hwnd in raw_hwnds {
        let raw = hwnd_to_u64(hwnd);
        if excluded.contains(&raw) {
            continue;
        }
        if unsafe { !IsWindowVisible(hwnd).as_bool() } {
            continue;
        }
        if is_window_cloaked(hwnd) {
            continue;
        }
        if is_clickthrough_overlay_style(hwnd) {
            continue;
        }

        // Skip zero-size windows (unless minimized, which callers may choose to filter).
        let is_min = unsafe { IsIconic(hwnd).as_bool() };
        let Some(bounds) = get_extended_window_bounds(hwnd) else {
            continue;
        };
        if !is_min && (bounds.width() <= 1 || bounds.height() <= 1) {
            continue;
        }

        // Skip pure tool windows without titles (floating tooltips/IME/helper windows).
        let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
        let title = get_window_title(hwnd);
        if (ex & WS_EX_TOOLWINDOW.0) != 0 && title.is_empty() {
            continue;
        }

        let cls = get_window_class_name(hwnd);
        if matches!(
            cls.as_str(),
            "Progman" | "WorkerW" | "Windows.UI.Core.CoreWindow" if title.is_empty()
        ) {
            continue;
        }

        if let Ok(info) = build_window_info(hwnd, fg_hwnd, &monitors, &excluded) {
            out.push(info);
        }
    }

    Ok(out)
}

/// Inspect a specific window pinned by `WindowIdentity`, verifying identity first.
pub fn inspect_window(
    identity: &WindowIdentity,
    excluded_hwnds: &[u64],
) -> Result<WindowInfo, AcuError> {
    init_per_monitor_dpi_v2();
    verify_window_identity(identity)?;

    let hwnd = u64_to_hwnd(identity.hwnd);
    let monitors = enumerate_monitors().unwrap_or_default();
    let excluded: HashSet<u64> = excluded_hwnds.iter().copied().collect();
    let fg_hwnd = hwnd_to_u64(unsafe { GetForegroundWindow() });

    build_window_info(hwnd, fg_hwnd, &monitors, &excluded)
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<HWND>);
    out.push(hwnd);
    BOOL(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_list_windows_returns_valid_identities() {
        let wins = list_windows(&[]).expect("list_windows should succeed on live desktop");
        for w in &wins {
            assert!(w.identity.is_valid(), "invalid identity: {:?}", w.identity);
            assert!(!w.process_name.is_empty());
            assert!(w.dpi >= 96);
            assert!((0.0..=1.0).contains(&w.occluded_ratio));
            if let Some(vp) = w.viewport_bounds {
                assert!(
                    !vp.is_empty(),
                    "viewport_bounds must be non-empty when Some"
                );
            }
        }
    }

    #[test]
    fn find_browser_viewport_bounds_handles_null_hwnd() {
        assert_eq!(
            find_browser_viewport_bounds(HWND(std::ptr::null_mut())),
            None
        );
    }

    #[test]
    fn pack_nchittest_lparam_preserves_signed_negative_monitor_coords() {
        let lp = pack_nchittest_lparam(PhysicalPoint::new(-500, -200));
        let x = (lp.0 as u16) as i16 as i32;
        let y = ((lp.0 >> 16) as u16) as i16 as i32;
        assert_eq!((x, y), (-500, -200));

        let lp2 = pack_nchittest_lparam(PhysicalPoint::new(1920, 1080));
        let x2 = (lp2.0 as u16) as i16 as i32;
        let y2 = ((lp2.0 >> 16) as u16) as i16 as i32;
        assert_eq!((x2, y2), (1920, 1080));
    }

    #[test]
    fn verify_window_identity_rejects_bogus_hwnd() {
        let bogus = WindowIdentity::new(0xDEAD_BEEF, 999_999, 12345);
        let err = verify_window_identity(&bogus).unwrap_err();
        assert_eq!(err.code(), ErrorCode::WindowNotFound);
    }
}
