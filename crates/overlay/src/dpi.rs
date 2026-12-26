//! Per-Monitor DPI Awareness V2 bootstrap and physical monitor enumeration.

use acu_core::{AcuError, ErrorCode, MonitorInfo, PhysicalRect, STANDARD_DPI};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

static DPI_INIT_ONCE: Once = Once::new();
static DPI_V2_SUCCEEDED: AtomicBool = AtomicBool::new(false);

/// Safely and idempotently enables Per-Monitor DPI Awareness V2 for the current process.
///
/// Must be called before creating any Win32 windows. If a manifest or earlier caller
/// already configured Per-Monitor V2 (`ERROR_ACCESS_DENIED`), this still succeeds safely.
pub fn ensure_dpi_awareness_v2() -> bool {
    DPI_INIT_ONCE.call_once(|| unsafe {
        let res = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        match res {
            Ok(()) => {
                DPI_V2_SUCCEEDED.store(true, Ordering::Release);
            }
            Err(err) => {
                // ERROR_ACCESS_DENIED (0x80070005) means DPI awareness was already set
                // via application manifest or an earlier call in this process.
                let already_set = err.code().0 as u32 == 0x8007_0005;
                if already_set {
                    DPI_V2_SUCCEEDED.store(true, Ordering::Release);
                    tracing::debug!(
                        "Per-Monitor DPI Awareness already initialized by manifest or caller"
                    );
                } else {
                    tracing::warn!("SetProcessDpiAwarenessContext(PMv2) failed: {err}");
                }
            }
        }
    });
    DPI_V2_SUCCEEDED.load(Ordering::Acquire)
}

/// Enumerate all active physical monitors in virtual desktop physical pixels (including
/// negative coordinates on secondary monitors positioned left of or above the primary monitor).
pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>, AcuError> {
    ensure_dpi_awareness_v2();

    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let ptr = &mut monitors as *mut Vec<MonitorInfo>;

    let ok =
        unsafe { EnumDisplayMonitors(None, None, Some(enum_monitor_proc), LPARAM(ptr as isize)) };

    if !ok.as_bool() && monitors.is_empty() {
        return Err(AcuError::new(
            ErrorCode::InternalError,
            "EnumDisplayMonitors failed and returned no monitors",
        ));
    }

    // Sort primary monitor first, then deterministic by (left, top).
    monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.bounds.left.cmp(&b.bounds.left))
            .then_with(|| a.bounds.top.cmp(&b.bounds.top))
    });

    Ok(monitors)
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprc_monitor: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    if lparam.0 == 0 {
        return BOOL(0);
    }
    let out = &mut *(lparam.0 as *mut Vec<MonitorInfo>);

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _).as_bool() {
        return BOOL(1);
    }

    let mut dpi_x = STANDARD_DPI;
    let mut dpi_y = STANDARD_DPI;
    let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
    if dpi_x == 0 {
        dpi_x = STANDARD_DPI;
    }
    if dpi_y == 0 {
        dpi_y = STANDARD_DPI;
    }

    let name_len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let device_name = String::from_utf16_lossy(&info.szDevice[..name_len]);
    let monitor_id = if device_name.is_empty() {
        format!("MONITOR_{}", out.len())
    } else {
        device_name
    };

    let rc = info.monitorInfo.rcMonitor;
    let work = info.monitorInfo.rcWork;
    let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;

    out.push(MonitorInfo {
        monitor_id,
        is_primary,
        bounds: PhysicalRect::new(rc.left, rc.top, rc.right, rc.bottom),
        work_area: PhysicalRect::new(work.left, work.top, work.right, work.bottom),
        dpi_x,
        dpi_y,
        scale_factor: dpi_x as f64 / STANDARD_DPI as f64,
    });

    BOOL(1)
}
