//! High-clarity native Windows system-font text rasterizer for premultiplied-alpha
//! layered overlay surfaces (`UpdateLayeredWindow`).
//!
//! Queries Windows' own UI message font (`SystemParametersInfoW(SPI_GETNONCLIENTMETRICS)`
//! -> `lfMessageFont`, e.g. `Microsoft YaHei UI` on Chinese Windows 11 or `Segoe UI` on
//! English Windows 11), renders anti-aliased grayscale coverage (`ANTIALIASED_QUALITY`)
//! into a temporary 32-bit DIBSection, and composites exact Porter-Duff coverage onto
//! `Surface` with zero black fringes and full Unicode/CJK support.

use crate::renderer::{Rgba, Surface};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::OnceLock;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_TOP, FW_NORMAL,
    FW_SEMIBOLD, HFONT, HGDIOBJ, LOGFONTW, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

static SYSTEM_UI_FONT_BASE: OnceLock<LOGFONTW> = OnceLock::new();

/// Query and cache the OS's native system UI font (`lfMessageFont`).
fn system_ui_font_base() -> &'static LOGFONTW {
    SYSTEM_UI_FONT_BASE.get_or_init(|| {
        let mut ncm = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETNONCLIENTMETRICS,
                ncm.cbSize,
                Some(&mut ncm as *mut NONCLIENTMETRICSW as *mut c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
        };
        if ok && ncm.lfMessageFont.lfFaceName[0] != 0 {
            return ncm.lfMessageFont;
        }
        // Fallback: Segoe UI (Windows automatically links CJK glyphs via Microsoft YaHei UI)
        let mut lf = LOGFONTW::default();
        for (slot, unit) in lf.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *slot = unit;
        }
        lf
    })
}

unsafe fn create_system_hfont(font_px: i32, semibold: bool) -> HFONT {
    let mut lf = *system_ui_font_base();
    lf.lfHeight = -(font_px.clamp(10, 64));
    lf.lfWidth = 0;
    lf.lfWeight = if semibold {
        FW_SEMIBOLD.0 as i32
    } else {
        FW_NORMAL.0 as i32
    };
    lf.lfItalic = 0;
    lf.lfUnderline = 0;
    lf.lfStrikeOut = 0;
    // Grayscale AA (not ClearType RGB subpixel) produces pure alpha coverage for transparent overlays.
    lf.lfQuality = ANTIALIASED_QUALITY;
    CreateFontIndirectW(&lf)
}

/// Measure the exact pixel width & height of `text` using the native Windows system UI font.
pub fn measure_system_text(text: &str, font_px: i32, semibold: bool) -> Option<(i32, i32)> {
    if text.is_empty() {
        return Some((0, font_px.max(10)));
    }
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let hfont = create_system_hfont(font_px, semibold);
        if hfont.is_invalid() {
            let _ = DeleteDC(hdc);
            return None;
        }
        let prev = SelectObject(hdc, HGDIOBJ(hfont.0));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT::default();
        let h = DrawTextW(
            hdc,
            &mut wide,
            &mut rc,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX | DT_LEFT | DT_TOP,
        );
        SelectObject(hdc, prev);
        let _ = DeleteObject(HGDIOBJ(hfont.0));
        let _ = DeleteDC(hdc);
        if h <= 0 {
            return None;
        }
        Some(((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1)))
    }
}

/// Rasterize `text` using the native Windows system UI font and composite it cleanly onto `surface`
/// with smooth grayscale anti-aliased alpha coverage.
pub fn draw_system_text(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    text: &str,
    font_px: i32,
    semibold: bool,
    color: Rgba,
) -> bool {
    if text.is_empty() {
        return true;
    }
    let Some((tw, th)) = measure_system_text(text, font_px, semibold) else {
        return false;
    };
    let buf_w = (tw + 4).max(1);
    let buf_h = (th + 4).max(1);

    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return false;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: buf_w,
                biHeight: -buf_h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc);
            return false;
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
            let _ = DeleteDC(hdc);
            return false;
        }

        let prev_bmp = SelectObject(hdc, HGDIOBJ(hbmp.0));
        let hfont = create_system_hfont(font_px, semibold);
        if hfont.is_invalid() {
            SelectObject(hdc, prev_bmp);
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
            let _ = DeleteDC(hdc);
            return false;
        }
        let prev_font = SelectObject(hdc, HGDIOBJ(hfont.0));

        // Clear DIB to pure black so rendered white glyph luminance equals exact coverage.
        let byte_len = (buf_w as usize) * (buf_h as usize) * 4;
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, byte_len);
        pixels.fill(0);

        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF)); // pure white

        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT {
            left: 1,
            top: 1,
            right: buf_w,
            bottom: buf_h,
        };
        let drawn_h = DrawTextW(
            hdc,
            &mut wide,
            &mut rc,
            DT_SINGLELINE | DT_NOPREFIX | DT_LEFT | DT_TOP,
        );

        // Read back rendered luminance and composite onto target premultiplied Surface.
        if drawn_h > 0 {
            let slice = std::slice::from_raw_parts(bits as *const u8, byte_len);
            for py in 0..buf_h {
                let dst_y = y + py - 1;
                if dst_y < 0 || dst_y >= surface.height {
                    continue;
                }
                for px in 0..buf_w {
                    let dst_x = x + px - 1;
                    if dst_x < 0 || dst_x >= surface.width {
                        continue;
                    }
                    let idx = ((py as usize) * (buf_w as usize) + (px as usize)) * 4;
                    let lum = slice[idx].max(slice[idx + 1]).max(slice[idx + 2]);
                    if lum > 0 {
                        // Subtle stem-darkening gamma (0.86) yields crisp DirectWrite-like strokes on dark pills.
                        let cov = (lum as f32 / 255.0).powf(0.86);
                        surface.blend_pixel(dst_x, dst_y, color, cov);
                    }
                }
            }
        }

        SelectObject(hdc, prev_font);
        SelectObject(hdc, prev_bmp);
        let _ = DeleteObject(HGDIOBJ(hfont.0));
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        let _ = DeleteDC(hdc);
        drawn_h > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_native_system_text_with_cjk_and_ascii() {
        let mut buf = vec![0u8; 240 * 60 * 4];
        let mut surface = Surface::from_slice(240, 60, &mut buf);
        let measured = measure_system_text("AI 独立模式 · 测试", 18, true);
        assert!(measured.is_some());
        let (w, h) = measured.unwrap();
        assert!(w > 40 && h >= 14);
        assert!(draw_system_text(
            &mut surface,
            8,
            8,
            "AI 独立模式 · 测试",
            18,
            true,
            Rgba::new(255, 255, 255, 255)
        ));
        let lit_pixels = surface
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 20)
            .count();
        assert!(lit_pixels > 50, "expected crisp rendered text pixels");
    }
}
