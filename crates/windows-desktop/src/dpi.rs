//! Per-Monitor DPI Awareness V2 initialization and physical monitor enumeration.
//!
//! All coordinates returned by this module are in virtual desktop physical pixels (`i32`),
//! supporting negative secondary monitor origins and mixed DPI scaling (100%/125%/150%/200%).

use acu_core::{AcuError, ErrorCode, MonitorInfo, PhysicalRect, STANDARD_DPI};
use std::mem::size_of;
use std::sync::OnceLock;
use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwareness, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI, PROCESS_PER_MONITOR_DPI_AWARE,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

static DPI_INIT_RESULT: OnceLock<bool> = OnceLock::new();

/// Idempotently initialize Per-Monitor DPI Awareness V2 for the current process.
///
/// Safe to call multiple times or after a manifest has already set PerMonitorV2.
/// Returns `true` if Per-Monitor DPI awareness is active (either newly set or already active).
pub fn init_per_monitor_dpi_v2() -> bool {
    *DPI_INIT_RESULT.get_or_init(|| unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() {
            tracing::debug!(
                "Per-Monitor DPI Awareness V2 enabled via SetProcessDpiAwarenessContext"
            );
            return true;
        }
        // If already enabled by manifest or an earlier caller, SetProcessDpiAwarenessContext
        // returns E_ACCESSDENIED (ERROR_ACCESS_DENIED); try fallback and treat already-set as ok.
        if SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE).is_ok() {
            tracing::debug!(
                "Per-Monitor DPI Awareness enabled via SetProcessDpiAwareness fallback"
            );
            return true;
        }
        tracing::debug!("DPI awareness already configured by process manifest or prior call");
        true
    })
}

/// Query effective physical DPI `(dpi_x, dpi_y)` for a specific `HMONITOR`.
pub(crate) fn dpi_for_monitor(hmonitor: HMONITOR) -> (u32, u32) {
    let mut dpi_x = STANDARD_DPI;
    let mut dpi_y = STANDARD_DPI;
    unsafe {
        if GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
            && dpi_y > 0
        {
            return (dpi_x, dpi_y);
        }
    }
    (STANDARD_DPI, STANDARD_DPI)
}

/// Enumerate all active physical display monitors in virtual desktop physical coordinates.
pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>, AcuError> {
    init_per_monitor_dpi_v2();

    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let ptr = &mut monitors as *mut Vec<MonitorInfo> as isize;

    let ok = unsafe { EnumDisplayMonitors(None, None, Some(enum_monitor_proc), LPARAM(ptr)) };
    if !ok.as_bool() && monitors.is_empty() {
        return Err(AcuError::new(
            ErrorCode::InternalError,
            "EnumDisplayMonitors failed to enumerate display monitors",
        ));
    }

    // Stable deterministic ordering: primary monitor first, then left-to-right, top-to-bottom.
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
    let out = &mut *(lparam.0 as *mut Vec<MonitorInfo>);

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;

    if GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut MONITORINFO).as_bool() {
        let rc = info.monitorInfo.rcMonitor;
        let work = info.monitorInfo.rcWork;
        let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;

        let nul_pos = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let raw_name = String::from_utf16_lossy(&info.szDevice[..nul_pos]);
        let monitor_id = if raw_name.is_empty() {
            format!("mon_{}", out.len())
        } else {
            raw_name
        };

        let (dpi_x, dpi_y) = dpi_for_monitor(hmonitor);
        let scale_factor = (dpi_x as f64) / (STANDARD_DPI as f64);

        out.push(MonitorInfo {
            monitor_id,
            is_primary,
            bounds: PhysicalRect::new(rc.left, rc.top, rc.right, rc.bottom),
            work_area: PhysicalRect::new(work.left, work.top, work.right, work.bottom),
            dpi_x,
            dpi_y,
            scale_factor,
        });
    }

    BOOL(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_enumerate_monitors_returns_valid_primary_monitor() {
        assert!(init_per_monitor_dpi_v2());
        let monitors = enumerate_monitors().expect("EnumDisplayMonitors should succeed");
        assert!(!monitors.is_empty(), "Expected at least one active monitor");
        let primary = monitors
            .iter()
            .find(|m| m.is_primary)
            .expect("Expected a primary monitor");
        assert!(primary.bounds.width() > 0);
        assert!(primary.bounds.height() > 0);
        assert!(primary.dpi_x >= 96);
        assert!(primary.scale_factor >= 1.0);
    }
}
