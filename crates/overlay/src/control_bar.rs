//! Modern semi-transparent top-center floating mini control bar.
//!
//! Shown automatically while an AI session is active (when `show_floating_bar = true`).
//! Uses `WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` +
//! `WDA_EXCLUDEFROMCAPTURE` + `WM_MOUSEACTIVATE => MA_NOACTIVATE` so:
//! - Clicking Mode / Pause / Emergency Stop buttons NEVER steals keyboard focus from the user's app.
//! - Model screenshots NEVER see the floating bar (`WDA_EXCLUDEFROMCAPTURE` + registered overlay HWND).
//! - `list_windows` automatically excludes it via `OverlayHwndRegistry`.

use crate::i18n::UiLocale;
use crate::registry::global_registry;
use crate::renderer::{palette, Rgba, Surface};
use acu_core::{AcuError, ControlMode, CursorPhase, ErrorCode, PhysicalRect, VirtualCursorState};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, ScreenToClient, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongPtrW, LoadCursorW,
    PostMessageW, RegisterClassExW, SetCursor, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW,
    IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_ERASEBKGND, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_SETCURSOR, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const BAR_CLASS_NAME: PCWSTR = w!("AcuFloatingControlBarWindowClass");
static REGISTER_BAR_CLASS: Once = Once::new();

/// Message posted to the overlay host window when a user clicks a button on the floating bar.
/// `wparam` carries a `FloatingBarAction` discriminant.
pub const WM_APP_BAR_ACTION: u32 = WM_APP + 0x12;

#[repr(usize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatingBarAction {
    ToggleMode = 1,
    TogglePause = 2,
    EmergencyStop = 3,
}

impl FloatingBarAction {
    pub fn from_wparam(w: usize) -> Option<Self> {
        match w {
            1 => Some(Self::ToggleMode),
            2 => Some(Self::TogglePause),
            3 => Some(Self::EmergencyStop),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct BarHitZones {
    host_hwnd: usize,
    mode_btn: PhysicalRect,
    pause_btn: PhysicalRect,
    stop_btn: PhysicalRect,
}

/// Top-center non-activating floating mini control bar owned by the GUI thread.
pub struct FloatingControlBar {
    hwnd: HWND,
    work_area: PhysicalRect,
    dpi_scale: f32,
    width: i32,
    height: i32,
    left: i32,
    top: i32,
    mem_dc: HDC,
    dib_bitmap: HBITMAP,
    dib_bits: *mut u8,
    wda_excluded: bool,
    visible: bool,
    hit_zones: Box<BarHitZones>,
}

impl FloatingControlBar {
    pub fn create(
        host_hwnd: HWND,
        work_area: PhysicalRect,
        dpi_scale: f32,
    ) -> Result<Self, AcuError> {
        let s = dpi_scale.clamp(0.75, 3.0);
        let width = ((520.0 * s).round() as i32).min((work_area.width() - 24).max(260));
        let height = (40.0 * s).round() as i32;
        let left = work_area.left + (work_area.width() - width) / 2;
        let top = work_area.top + (10.0 * s).round() as i32;

        let hinstance = unsafe {
            GetModuleHandleW(None)
                .map(|m| HINSTANCE(m.0))
                .map_err(|e| AcuError::new(ErrorCode::InternalError, e.to_string()))?
        };

        REGISTER_BAR_CLASS.call_once(|| unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(control_bar_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: BAR_CLASS_NAME,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        });

        let ex_style = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                BAR_CLASS_NAME,
                w!("Antigravity AI Control Bar"),
                WS_POPUP,
                left,
                top,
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
                    format!("CreateWindowExW failed for floating control bar: {e}"),
                )
            })?
        };

        global_registry().register(hwnd.0 as u64);

        let wda_excluded =
            unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok() };

        let (mem_dc, dib_bitmap, dib_bits) = unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DestroyWindow(hwnd);
                global_registry().unregister(hwnd.0 as u64);
                return Err(AcuError::new(
                    ErrorCode::InternalError,
                    "CreateCompatibleDC failed for floating bar",
                ));
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(dc);
                    let _ = DestroyWindow(hwnd);
                    global_registry().unregister(hwnd.0 as u64);
                    return Err(AcuError::new(
                        ErrorCode::InternalError,
                        "CreateDIBSection failed for floating bar",
                    ));
                }
            };
            SelectObject(dc, HGDIOBJ(bmp.0));
            (dc, bmp, bits as *mut u8)
        };

        let hit_zones = Box::new(BarHitZones {
            host_hwnd: host_hwnd.0 as usize,
            ..Default::default()
        });
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (&*hit_zones as *const BarHitZones) as isize,
            );
        }

        Ok(Self {
            hwnd,
            work_area,
            dpi_scale: s,
            width,
            height,
            left,
            top,
            mem_dc,
            dib_bitmap,
            dib_bits,
            wda_excluded,
            visible: false,
            hit_zones,
        })
    }

    pub fn wda_excluded(&self) -> bool {
        self.wda_excluded
    }

    pub fn render_and_show(&mut self, state: &VirtualCursorState, accent: Rgba) {
        let byte_len = (self.width as usize) * (self.height as usize) * 4;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.dib_bits, byte_len) };
        let mut surface = Surface::from_slice(self.width, self.height, pixels);
        surface.clear_transparent();

        let s = self.dpi_scale;
        let w = self.width as f32;
        let h = self.height as f32;
        let radius = h * 0.48;

        let border_color = match state.phase {
            CursorPhase::EmergencyStopped | CursorPhase::Failed => palette::RED_ALERT,
            CursorPhase::Paused => palette::AMBER_WARN,
            _ if state.mode == ControlMode::ForegroundCollaboration => palette::FOREGROUND_ACCENT,
            _ => accent,
        };

        // Frosted dark-glass rounded pill bar + crisp border
        surface.fill_rounded_rect(1.0, 1.0, w - 2.0, h - 2.0, radius, palette::CARD_BG);
        surface.stroke_rounded_rect(
            1.0,
            1.0,
            w - 2.0,
            h - 2.0,
            radius,
            (1.5 * s).max(1.2),
            border_color.with_alpha(220),
            false,
        );

        let locale = UiLocale::system();
        let font_px = (12.0 * s).round() as i32;
        let btn_h = (24.0 * s).round() as i32;
        let btn_y = (self.height - btn_h) / 2;
        let gap = (6.0 * s).round() as i32;
        let pad_r = (10.0 * s).round() as i32;

        // Right-aligned interactive buttons: [Mode] [Pause/Resume] [Stop]
        let (mode_lbl, pause_lbl, stop_lbl) = match locale {
            UiLocale::ZhHans => (
                if state.mode == ControlMode::ForegroundCollaboration {
                    "切独立"
                } else {
                    "切前台"
                },
                if state.phase == CursorPhase::Paused {
                    "恢复"
                } else {
                    "暂停"
                },
                "急停",
            ),
            UiLocale::ZhHant => (
                if state.mode == ControlMode::ForegroundCollaboration {
                    "切獨立"
                } else {
                    "切前景"
                },
                if state.phase == CursorPhase::Paused {
                    "恢復"
                } else {
                    "暫停"
                },
                "急停",
            ),
            _ => (
                if state.mode == ControlMode::ForegroundCollaboration {
                    "Indep"
                } else {
                    "Fg"
                },
                if state.phase == CursorPhase::Paused {
                    "Resume"
                } else {
                    "Pause"
                },
                "Stop",
            ),
        };

        let mut cursor_x = self.width - pad_r;
        self.hit_zones.stop_btn = draw_bar_button(
            &mut surface,
            &mut cursor_x,
            btn_y,
            btn_h,
            stop_lbl,
            font_px,
            s,
            palette::RED_ALERT.with_alpha(220),
            palette::RED_ALERT,
            palette::WHITE,
        );
        cursor_x -= gap;

        self.hit_zones.pause_btn = draw_bar_button(
            &mut surface,
            &mut cursor_x,
            btn_y,
            btn_h,
            pause_lbl,
            font_px,
            s,
            Rgba::new(0x1E, 0x29, 0x3B, 0xF0),
            if state.phase == CursorPhase::Paused {
                palette::GREEN_OK
            } else {
                palette::AMBER_WARN
            },
            palette::WHITE,
        );
        cursor_x -= gap;

        self.hit_zones.mode_btn = draw_bar_button(
            &mut surface,
            &mut cursor_x,
            btn_y,
            btn_h,
            mode_lbl,
            font_px,
            s,
            Rgba::new(0x1E, 0x29, 0x3B, 0xF0),
            border_color,
            palette::WHITE,
        );

        // Left side: status dot + concise localized status text
        let dot_x = 16.0 * s;
        let mid_y = h * 0.5;
        surface.fill_circle(dot_x, mid_y, 4.5 * s, border_color);

        let mode_text = locale.mode_name(state.mode);
        let status_tail = match state.phase {
            CursorPhase::Paused => locale.badge_paused().to_string(),
            CursorPhase::EmergencyStopped => {
                locale.phase_name(CursorPhase::EmergencyStopped).to_string()
            }
            _ => state
                .action_label
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.trim().chars().take(16).collect())
                .unwrap_or_else(|| locale.phase_name(state.phase).to_string()),
        };
        let status_text = format!("AI {mode_text} · {status_tail}");
        let (_, th) = Surface::measure_ui_text(&status_text, font_px, true);
        let text_x = (27.0 * s).round() as i32;
        let text_y = ((self.height - th) / 2).max(2);
        // Clip text gently before the leftmost button
        let max_text_x = (cursor_x - gap).max(text_x);
        if max_text_x > text_x + 20 {
            surface.draw_ui_text(text_x, text_y, &status_text, font_px, true, palette::WHITE);
        }

        // Keep bar centered on work area
        self.left = self.work_area.left + (self.work_area.width() - self.width) / 2;
        let dst_pt = POINT {
            x: self.left,
            y: self.top,
        };
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let src_pt = POINT { x: 0, y: 0 };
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
                Some(&dst_pt),
                Some(&size),
                Some(self.mem_dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            if !self.visible {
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

    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bar_button(
    surface: &mut Surface<'_>,
    right_x: &mut i32,
    y: i32,
    h: i32,
    label: &str,
    font_px: i32,
    s: f32,
    bg: Rgba,
    border: Rgba,
    text_color: Rgba,
) -> PhysicalRect {
    let (tw, th) = Surface::measure_ui_text(label, font_px, true);
    let pad_x = (9.0 * s).round() as i32;
    let w = (tw + pad_x * 2).max((38.0 * s).round() as i32);
    let x = (*right_x - w).max(0);
    *right_x = x;

    let r = (h as f32) * 0.45;
    surface.fill_rounded_rect(x as f32, y as f32, w as f32, h as f32, r, bg);
    surface.stroke_rounded_rect(
        x as f32,
        y as f32,
        w as f32,
        h as f32,
        r,
        (1.2 * s).max(1.0),
        border,
        false,
    );
    let tx = x + (w - tw) / 2;
    let ty = y + (h - th) / 2;
    surface.draw_ui_text(tx, ty, label, font_px, true, text_color);

    PhysicalRect::from_xywh(x, y, w, h)
}

impl Drop for FloatingControlBar {
    fn drop(&mut self) {
        self.hide();
        global_registry().unregister(self.hwnd.0 as u64);
        unsafe {
            let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            if !self.dib_bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.dib_bitmap.0));
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

unsafe extern "system" fn control_bar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            let mut over_button = false;
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const BarHitZones;
            if !ptr.is_null() {
                let zones = &*ptr;
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                    let local = acu_core::PhysicalPoint::new(pt.x, pt.y);
                    over_button = zones.stop_btn.contains(local)
                        || zones.pause_btn.contains(local)
                        || zones.mode_btn.contains(local);
                }
            }
            let cursor_id = if over_button { IDC_HAND } else { IDC_ARROW };
            if let Ok(hcur) = LoadCursorW(None, cursor_id) {
                SetCursor(Some(hcur));
            }
            LRESULT(1)
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const BarHitZones;
            if !ptr.is_null() {
                let zones = &*ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let pt = acu_core::PhysicalPoint::new(x, y);
                let action = if zones.stop_btn.contains(pt) {
                    Some(FloatingBarAction::EmergencyStop)
                } else if zones.pause_btn.contains(pt) {
                    Some(FloatingBarAction::TogglePause)
                } else if zones.mode_btn.contains(pt) {
                    Some(FloatingBarAction::ToggleMode)
                } else {
                    None
                };
                if let Some(act) = action {
                    let host = HWND(zones.host_hwnd as *mut c_void);
                    if !host.is_invalid() {
                        let _ = PostMessageW(
                            Some(host),
                            WM_APP_BAR_ACTION,
                            WPARAM(act as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
