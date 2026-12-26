//! Per-monitor borderless, topmost, non-activating, click-through Win32 layered overlay window.
//!
//! Window invariants:
//! - Style: `WS_POPUP`
//! - ExStyle: `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`
//! - `WM_MOUSEACTIVATE` returns `MA_NOACTIVATE`
//! - `WM_NCHITTEST` returns `HTTRANSPARENT`
//! - Shown/repositioned strictly with `SW_SHOWNOACTIVATE` / `SWP_NOACTIVATE` (NEVER steals focus!)
//! - Applies `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` and exposes runtime status
//! - Tracks HWND in the lock-free `OverlayHwndRegistry`

use crate::animator::AnimationSample;
use crate::registry::global_registry;
use crate::renderer::{render_monitor_overlay_styled, Rgba, Surface};
use acu_core::{AcuError, ErrorCode, MonitorInfo, VirtualCursorState};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WDA_EXCLUDEFROMCAPTURE, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_SETFOCUS,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const OVERLAY_CLASS_NAME: PCWSTR = w!("AcuOverlayMonitorWindowClass");
static REGISTER_OVERLAY_CLASS: Once = Once::new();

/// One transparent click-through layered overlay window covering a single physical monitor.
pub struct MonitorOverlayWindow {
    pub monitor: MonitorInfo,
    hwnd: HWND,
    mem_dc: HDC,
    dib_bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    dib_bits: *mut u8,
    width: i32,
    height: i32,
    visible: bool,
    has_content: bool,
    wda_excluded: bool,
}

impl MonitorOverlayWindow {
    /// Create a per-monitor click-through layered overlay window covering `monitor.bounds`.
    pub fn create(monitor: MonitorInfo) -> Result<Self, AcuError> {
        let hinstance = unsafe {
            let hmod = GetModuleHandleW(None).map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("GetModuleHandleW failed: {e}"),
                )
            })?;
            HINSTANCE(hmod.0)
        };

        REGISTER_OVERLAY_CLASS.call_once(|| unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinstance,
                lpszClassName: OVERLAY_CLASS_NAME,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        });

        let width = monitor.bounds.width().max(1);
        let height = monitor.bounds.height().max(1);

        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;

        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                OVERLAY_CLASS_NAME,
                w!("Antigravity AI Virtual Cursor Overlay"),
                WS_POPUP,
                monitor.bounds.left,
                monitor.bounds.top,
                width,
                height,
                None,
                None,
                Some(hinstance),
                None,
            )
            .map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!(
                        "CreateWindowExW(overlay {}) failed: {e}",
                        monitor.monitor_id
                    ),
                )
            })?
        };

        global_registry().register(hwnd.0 as u64);

        let wda_excluded = unsafe {
            match SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(
                        hwnd = hwnd.0 as u64,
                        monitor = %monitor.monitor_id,
                        "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed: {err}"
                    );
                    false
                }
            }
        };

        let (mem_dc, dib_bitmap, old_obj, dib_bits) = create_dib_surface(width, height)?;

        let mut win = Self {
            monitor,
            hwnd,
            mem_dc,
            dib_bitmap,
            old_obj,
            dib_bits,
            width,
            height,
            visible: false,
            has_content: false,
            wda_excluded,
        };

        // Push an initial fully transparent frame so the layered surface is valid.
        win.commit_layered(false);
        Ok(win)
    }

    pub fn hwnd_u64(&self) -> u64 {
        self.hwnd.0 as u64
    }

    pub fn wda_excluded(&self) -> bool {
        self.wda_excluded
    }

    /// Render the current cursor/highlight/feedback state onto this monitor's DIB and commit
    /// via `UpdateLayeredWindow`. If nothing is visible on this monitor, clears and hides cleanly.
    pub fn render(
        &mut self,
        state: &VirtualCursorState,
        sample: &AnimationSample,
        hidden: bool,
        theme_accent: Rgba,
        cursor_size_mul: f32,
        suppress_top_banner: bool,
    ) {
        if hidden {
            self.hide();
            return;
        }

        let byte_len = (self.width as usize) * (self.height as usize) * 4;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.dib_bits, byte_len) };
        let mut surface = Surface::from_slice(self.width, self.height, pixels);

        let drew = render_monitor_overlay_styled(
            &mut surface,
            self.monitor.bounds,
            self.monitor.scale_factor as f32,
            state,
            sample,
            theme_accent,
            cursor_size_mul,
            suppress_top_banner,
        );

        if drew {
            self.has_content = true;
            self.commit_layered(true);
        } else if self.has_content || self.visible {
            self.has_content = false;
            self.commit_layered(false);
            self.hide();
        }
    }

    /// Hide this overlay window immediately without affecting focus.
    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }

    /// Commit the persistent premultiplied BGRA32 DIBSection using `UpdateLayeredWindow`.
    fn commit_layered(&mut self, show: bool) {
        let pt_dst = POINT {
            x: self.monitor.bounds.left,
            y: self.monitor.bounds.top,
        };
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&pt_dst),
                Some(&size),
                Some(self.mem_dc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            if show && !self.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                self.visible = true;
            }
        }
    }
}

impl Drop for MonitorOverlayWindow {
    fn drop(&mut self) {
        global_registry().unregister(self.hwnd.0 as u64);
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.dib_bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.dib_bitmap.0));
                }
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn create_dib_surface(w: i32, h: i32) -> Result<(HDC, HBITMAP, HGDIOBJ, *mut u8), AcuError> {
    unsafe {
        let mem_dc = CreateCompatibleDC(None);
        if mem_dc.is_invalid() {
            return Err(AcuError::new(
                ErrorCode::InternalError,
                "CreateCompatibleDC failed for monitor overlay",
            ));
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| {
                let _ = DeleteDC(mem_dc);
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("CreateDIBSection(overlay) failed: {e}"),
                )
            })?;

        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(mem_dc);
            return Err(AcuError::new(
                ErrorCode::InternalError,
                "CreateDIBSection(overlay) returned null pixel buffer",
            ));
        }

        let old_obj = SelectObject(mem_dc, HGDIOBJ(dib.0));
        Ok((mem_dc, dib, old_obj, bits as *mut u8))
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_SETFOCUS => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
