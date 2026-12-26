//! Non-activating Occluded Background Preview Window (`"后台 / Background"`).
//!
//! When the target window is occluded (`CursorVisibility::BackgroundPreview`), we NEVER
//! draw misleading click animations on top of occluding user windows. Instead, we display
//! this compact, topmost, non-activating, click-through preview card in the corner of the
//! primary monitor work area showing the `PreviewSnapshot` thumbnail with the AI cursor
//! and target bounding-box highlight accurately mapped into thumbnail coordinates.

use crate::animator::AnimationSample;
use crate::i18n::UiLocale;
use crate::registry::global_registry;
use crate::renderer::{palette, Surface};
use acu_core::{
    AcuError, CursorPhase, ErrorCode, PhysicalPoint, PhysicalRect, PreviewSnapshot,
    VirtualCursorState,
};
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
    WDA_EXCLUDEFROMCAPTURE, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const PREVIEW_CLASS_NAME: PCWSTR = w!("AcuBackgroundPreviewWindowClass");
static REGISTER_PREVIEW_CLASS: Once = Once::new();

/// Pure-Rust geometry layout for the occluded Background Preview card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewLayout {
    /// Outer window rect in virtual desktop physical pixels.
    pub window_rect: PhysicalRect,
    /// DPI scale factor numerator/100 (e.g. 150 for 1.5x).
    pub dpi_scale_pct: u32,
    /// Height of the `"后台 / Background"` header bar in card-local pixels.
    pub header_height: i32,
    /// Padding around the thumbnail viewport in card-local pixels.
    pub padding: i32,
    /// Available thumbnail viewport in card-local pixels.
    pub viewport_rect: PhysicalRect,
}

impl PreviewLayout {
    /// Compute a DPI-aware corner preview layout docked near the bottom-right of `work_area`.
    pub fn for_work_area(work_area: PhysicalRect, dpi_scale: f32) -> Self {
        let s = dpi_scale.clamp(0.75, 3.0);
        let card_w = (360.0 * s).round() as i32;
        let card_h = (264.0 * s).round() as i32;
        let margin = (20.0 * s).round() as i32;

        let max_w = (work_area.width() - margin * 2).max(160);
        let max_h = (work_area.height() - margin * 2).max(140);
        let w = card_w.min(max_w);
        let h = card_h.min(max_h);

        let left = work_area.right - w - margin;
        let top = work_area.bottom - h - margin;

        let header_height = (34.0 * s).round() as i32;
        let padding = (8.0 * s).round() as i32;
        let viewport_rect = PhysicalRect::new(
            padding,
            header_height + padding,
            (w - padding).max(padding + 1),
            (h - padding).max(header_height + padding + 1),
        );

        Self {
            window_rect: PhysicalRect::from_xywh(left, top, w, h),
            dpi_scale_pct: (s * 100.0).round() as u32,
            header_height,
            padding,
            viewport_rect,
        }
    }

    /// Aspect-preserving destination rectangle inside `viewport_rect` for a thumbnail of size `(thumb_w, thumb_h)`.
    pub fn fit_thumbnail_rect(&self, thumb_w: u32, thumb_h: u32) -> PhysicalRect {
        let vw = self.viewport_rect.width().max(1) as f64;
        let vh = self.viewport_rect.height().max(1) as f64;
        let tw = thumb_w.max(1) as f64;
        let th = thumb_h.max(1) as f64;

        let scale = (vw / tw).min(vh / th);
        let fitted_w = ((tw * scale).round() as i32).clamp(1, self.viewport_rect.width().max(1));
        let fitted_h = ((th * scale).round() as i32).clamp(1, self.viewport_rect.height().max(1));

        let off_x = self.viewport_rect.left + (self.viewport_rect.width() - fitted_w) / 2;
        let off_y = self.viewport_rect.top + (self.viewport_rect.height() - fitted_h) / 2;
        PhysicalRect::from_xywh(off_x, off_y, fitted_w, fitted_h)
    }

    /// Map a point from `PreviewSnapshot` pixel space `(0..thumb_w, 0..thumb_h)` into card-local pixel coordinates.
    pub fn map_snapshot_point(
        &self,
        pt: PhysicalPoint,
        thumb_w: u32,
        thumb_h: u32,
    ) -> PhysicalPoint {
        let fitted = self.fit_thumbnail_rect(thumb_w, thumb_h);
        let sx = fitted.width() as f64 / thumb_w.max(1) as f64;
        let sy = fitted.height() as f64 / thumb_h.max(1) as f64;
        let cx = fitted.left + ((pt.x as f64) * sx).round() as i32;
        let cy = fitted.top + ((pt.y as f64) * sy).round() as i32;
        PhysicalPoint::new(
            cx.clamp(fitted.left, fitted.right.saturating_sub(1)),
            cy.clamp(fitted.top, fitted.bottom.saturating_sub(1)),
        )
    }

    /// Map a rectangle from `PreviewSnapshot` pixel space into card-local pixel coordinates.
    pub fn map_snapshot_rect(
        &self,
        rect: PhysicalRect,
        thumb_w: u32,
        thumb_h: u32,
    ) -> PhysicalRect {
        let fitted = self.fit_thumbnail_rect(thumb_w, thumb_h);
        let sx = fitted.width() as f64 / thumb_w.max(1) as f64;
        let sy = fitted.height() as f64 / thumb_h.max(1) as f64;
        let left = (fitted.left + ((rect.left as f64) * sx).round() as i32)
            .clamp(fitted.left, fitted.right);
        let top =
            (fitted.top + ((rect.top as f64) * sy).round() as i32).clamp(fitted.top, fitted.bottom);
        let right =
            (fitted.left + ((rect.right as f64) * sx).round() as i32).clamp(left, fitted.right);
        let bottom =
            (fitted.top + ((rect.bottom as f64) * sy).round() as i32).clamp(top, fitted.bottom);
        PhysicalRect::new(left, top, right, bottom)
    }
}

/// Map a virtual desktop physical point inside `window_bounds` into `PreviewSnapshot` thumbnail pixels.
pub fn map_window_point_to_thumbnail(
    pt: PhysicalPoint,
    window_bounds: PhysicalRect,
    thumb_w: u32,
    thumb_h: u32,
) -> PhysicalPoint {
    let win_w = window_bounds.width().max(1) as f64;
    let win_h = window_bounds.height().max(1) as f64;
    let x = (((pt.x - window_bounds.left) as f64) * (thumb_w.max(1) as f64) / win_w).round() as i32;
    let y = (((pt.y - window_bounds.top) as f64) * (thumb_h.max(1) as f64) / win_h).round() as i32;
    PhysicalPoint::new(
        x.clamp(0, thumb_w.saturating_sub(1) as i32),
        y.clamp(0, thumb_h.saturating_sub(1) as i32),
    )
}

/// Map a virtual desktop physical rectangle inside `window_bounds` into `PreviewSnapshot` thumbnail pixels.
pub fn map_window_rect_to_thumbnail(
    rect: PhysicalRect,
    window_bounds: PhysicalRect,
    thumb_w: u32,
    thumb_h: u32,
) -> PhysicalRect {
    let win_w = window_bounds.width().max(1) as f64;
    let win_h = window_bounds.height().max(1) as f64;
    let tw = thumb_w.max(1) as f64;
    let th = thumb_h.max(1) as f64;

    let left = (((rect.left - window_bounds.left) as f64) * tw / win_w)
        .round()
        .clamp(0.0, tw) as i32;
    let top = (((rect.top - window_bounds.top) as f64) * th / win_h)
        .round()
        .clamp(0.0, th) as i32;
    let right = (((rect.right - window_bounds.left) as f64) * tw / win_w)
        .round()
        .clamp(left as f64, tw) as i32;
    let bottom = (((rect.bottom - window_bounds.top) as f64) * th / win_h)
        .round()
        .clamp(top as f64, th) as i32;
    PhysicalRect::new(left, top, right, bottom)
}

/// Render the entire occluded Background Preview card onto `surface` (premultiplied BGRA32).
pub fn render_preview_card(
    surface: &mut Surface<'_>,
    layout: &PreviewLayout,
    preview: &PreviewSnapshot,
    state: &VirtualCursorState,
    sample: &AnimationSample,
) {
    surface.clear_transparent();
    let s = (layout.dpi_scale_pct as f32 / 100.0).clamp(0.75, 3.0);
    let w = surface.width as f32;
    let h = surface.height as f32;
    let radius = 12.0 * s;

    // 1. Rounded dark card background + header bar + glowing border
    surface.fill_rounded_rect(0.0, 0.0, w, h, radius, palette::CARD_BG);
    surface.fill_rounded_rect(
        2.0,
        2.0,
        (w - 4.0).max(1.0),
        (layout.header_height as f32).min(h),
        (radius - 2.0).max(2.0),
        palette::HEADER_BG,
    );

    let border_color = match state.phase {
        CursorPhase::Verified => palette::GREEN_OK,
        CursorPhase::Failed | CursorPhase::EmergencyStopped => palette::RED_ALERT,
        CursorPhase::Paused => palette::AMBER_WARN,
        _ => palette::CYAN_BRIGHT,
    };
    surface.stroke_rounded_rect(
        1.0,
        1.0,
        (w - 2.0).max(1.0),
        (h - 2.0).max(1.0),
        radius,
        (2.0 * s).max(1.5),
        border_color,
        false,
    );

    // 2. Explicit "后台 / Background" header badge + optional action label
    let dot_r = 4.5 * s;
    let header_mid_y = layout.header_height as f32 * 0.5;
    surface.fill_circle(14.0 * s, header_mid_y, dot_r, border_color);

    let locale = UiLocale::system();
    let header_prefix = locale.preview_header();
    let header_title = match preview.label.as_deref().or(state.action_label.as_deref()) {
        Some(lbl) if !lbl.trim().is_empty() => {
            let clean: String = lbl.trim().chars().take(20).collect();
            format!("{header_prefix} · {clean}")
        }
        _ => header_prefix.to_string(),
    };

    let font_px = (13.0 * s).round() as i32;
    let (_, th) = Surface::measure_ui_text(&header_title, font_px, true);
    let text_y = ((layout.header_height - th) / 2).max(2);
    surface.draw_ui_text(
        (24.0 * s).round() as i32,
        text_y,
        &header_title,
        font_px,
        true,
        palette::WHITE,
    );

    // 3. Thumbnail content viewport backdrop + blitted PreviewSnapshot
    let vp = layout.viewport_rect;
    surface.fill_rounded_rect(
        vp.left as f32,
        vp.top as f32,
        vp.width() as f32,
        vp.height() as f32,
        (6.0 * s).max(3.0),
        palette::NAVY_OUTLINE,
    );

    let fitted = layout.fit_thumbnail_rect(preview.width, preview.height);
    if !preview.bgra_pixels.is_empty() && preview.width > 0 && preview.height > 0 {
        surface.blit_bgra_opaque_scaled(
            &preview.bgra_pixels,
            preview.width,
            preview.height,
            fitted.left,
            fitted.top,
            fitted.width(),
            fitted.height(),
        );
    }

    // 4. Target highlight rect mapped accurately onto thumbnail
    if let Some(hl) = preview.highlight_in_preview {
        let mapped_hl = layout.map_snapshot_rect(hl, preview.width, preview.height);
        surface.draw_target_highlight(mapped_hl, (s * 0.85).max(0.75), state.phase);
    }

    // 5. AI virtual cursor + optional click ripple & phase badge mapped onto thumbnail
    let cursor_pt =
        layout.map_snapshot_point(preview.cursor_in_preview, preview.width, preview.height);
    let cursor_scale = (s * 0.72).clamp(0.65, 1.8);
    if let Some(rp) = sample.ripple_progress {
        surface.draw_click_ripple(cursor_pt.x as f32, cursor_pt.y as f32, cursor_scale, rp);
    }
    surface.draw_ai_arrow(cursor_pt.x as f32, cursor_pt.y as f32, cursor_scale);

    // Small "AI" pill next to cursor inside preview (clamped inside card)
    let pill_x = (cursor_pt.x + (14.0 * cursor_scale).round() as i32)
        .clamp(vp.left, (vp.right - (42.0 * s).round() as i32).max(vp.left));
    let pill_y = (cursor_pt.y + (10.0 * cursor_scale).round() as i32)
        .clamp(vp.top, (vp.bottom - (22.0 * s).round() as i32).max(vp.top));
    surface.draw_pill_badge(
        pill_x,
        pill_y,
        "AI",
        (s * 0.75).max(0.75),
        palette::PILL_BG,
        border_color,
        palette::WHITE,
    );

    if matches!(
        state.phase,
        CursorPhase::Verified
            | CursorPhase::Failed
            | CursorPhase::Paused
            | CursorPhase::EmergencyStopped
    ) {
        let bx = (vp.right as f32 - 16.0 * s).max(vp.left as f32 + 16.0 * s);
        let by = (vp.top as f32 + 16.0 * s).min(vp.bottom as f32 - 16.0 * s);
        surface.draw_phase_badge(bx, by, s * 0.9, state.phase, sample.feedback_progress);
    }
}

/// Non-activating, click-through topmost Win32 window for the occluded Background Preview.
pub struct BackgroundPreviewWindow {
    hwnd: HWND,
    layout: PreviewLayout,
    mem_dc: HDC,
    dib_bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    dib_bits: *mut u8,
    visible: bool,
    wda_excluded: bool,
}

impl BackgroundPreviewWindow {
    /// Create the non-activating preview window (initially hidden) for the primary monitor work area.
    pub fn create(work_area: PhysicalRect, dpi_scale: f32) -> Result<Self, AcuError> {
        let hinstance = unsafe {
            let hmod = GetModuleHandleW(None).map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("GetModuleHandleW failed: {e}"),
                )
            })?;
            HINSTANCE(hmod.0)
        };

        REGISTER_PREVIEW_CLASS.call_once(|| unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(preview_wnd_proc),
                hInstance: hinstance,
                lpszClassName: PREVIEW_CLASS_NAME,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        });

        let layout = PreviewLayout::for_work_area(work_area, dpi_scale);
        let w = layout.window_rect.width().max(1);
        let h = layout.window_rect.height().max(1);

        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;

        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PREVIEW_CLASS_NAME,
                w!("Antigravity AI Background Preview"),
                WS_POPUP,
                layout.window_rect.left,
                layout.window_rect.top,
                w,
                h,
                None,
                None,
                Some(hinstance),
                None,
            )
            .map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("CreateWindowExW(preview) failed: {e}"),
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
                        "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed on preview window: {err}"
                    );
                    false
                }
            }
        };

        // Persistent 32-bit top-down BGRA DIBSection
        let (mem_dc, dib_bitmap, old_obj, dib_bits) = create_dib_surface(w, h)?;

        Ok(Self {
            hwnd,
            layout,
            mem_dc,
            dib_bitmap,
            old_obj,
            dib_bits,
            visible: false,
            wda_excluded,
        })
    }

    pub fn hwnd_u64(&self) -> u64 {
        self.hwnd.0 as u64
    }

    pub fn wda_excluded(&self) -> bool {
        self.wda_excluded
    }

    /// Render the preview snapshot and show the window without activating or stealing focus.
    pub fn render_and_show(
        &mut self,
        preview: &PreviewSnapshot,
        state: &VirtualCursorState,
        sample: &AnimationSample,
    ) {
        let w = self.layout.window_rect.width().max(1);
        let h = self.layout.window_rect.height().max(1);
        let byte_len = (w as usize) * (h as usize) * 4;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.dib_bits, byte_len) };

        let mut surface = Surface::from_slice(w, h, pixels);
        render_preview_card(&mut surface, &self.layout, preview, state, sample);

        let pt_dst = POINT {
            x: self.layout.window_rect.left,
            y: self.layout.window_rect.top,
        };
        let size = SIZE { cx: w, cy: h };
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

    /// Hide the preview window immediately without affecting focus.
    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }
}

impl Drop for BackgroundPreviewWindow {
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
                "CreateCompatibleDC failed for preview window",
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
                    format!("CreateDIBSection(preview) failed: {e}"),
                )
            })?;

        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(mem_dc);
            return Err(AcuError::new(
                ErrorCode::InternalError,
                "CreateDIBSection(preview) returned null pixel buffer",
            ));
        }

        let old_obj = SelectObject(mem_dc, HGDIOBJ(dib.0));
        Ok((mem_dc, dib, old_obj, bits as *mut u8))
    }
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_thumbnail_coordinate_mapping_preserves_aspect_and_handles_negative_windows() {
        // Negative-origin target window on a left secondary monitor (1000x500 -> 2:1 aspect)
        let win_bounds = PhysicalRect::new(-1400, 200, -400, 700);
        let target_btn = PhysicalRect::new(-900, 450, -700, 550); // right at center-ish

        // Thumbnail captured at 500x250
        let thumb_pt = map_window_point_to_thumbnail(target_btn.center(), win_bounds, 500, 250);
        // target_btn.center() = (-800, 500) -> relative (600, 300) of (1000, 500) -> (300, 150)
        assert_eq!(thumb_pt, PhysicalPoint::new(300, 150));

        let thumb_rect = map_window_rect_to_thumbnail(target_btn, win_bounds, 500, 250);
        assert_eq!(thumb_rect, PhysicalRect::new(250, 125, 350, 175));

        // Now map into a 150%-DPI preview card docked on a 2560x1540 work area
        let layout = PreviewLayout::for_work_area(PhysicalRect::new(0, 0, 2560, 1540), 1.5);
        assert!(layout.window_rect.right <= 2560);
        assert!(layout.window_rect.bottom <= 1540);

        let fitted = layout.fit_thumbnail_rect(500, 250);
        // Aspect ratio of fitted rect must remain ~2:1
        let aspect = fitted.width() as f64 / fitted.height() as f64;
        assert!(
            (aspect - 2.0).abs() < 0.03,
            "expected ~2.0 aspect, got {aspect}"
        );

        let card_pt = layout.map_snapshot_point(thumb_pt, 500, 250);
        assert!(fitted.contains(card_pt));

        let card_rect = layout.map_snapshot_rect(thumb_rect, 500, 250);
        assert!(card_rect.contains(card_pt));
        assert!(card_rect.left >= fitted.left && card_rect.right <= fitted.right);
        assert!(card_rect.top >= fitted.top && card_rect.bottom <= fitted.bottom);
    }

    #[test]
    fn render_preview_card_draws_header_thumbnail_and_cursor_valid_premultiplied() {
        let layout = PreviewLayout::for_work_area(PhysicalRect::new(0, 0, 1920, 1040), 1.0);
        let w = layout.window_rect.width();
        let h = layout.window_rect.height();
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut surface = Surface::from_slice(w, h, &mut buf);

        // Synthetic 160x100 gray BGRA thumbnail (with alpha=0 like raw PrintWindow sometimes leaves)
        let mut thumb = vec![0u8; 160 * 100 * 4];
        for px in thumb.as_chunks_mut::<4>().0 {
            px[0] = 60;
            px[1] = 70;
            px[2] = 80;
            px[3] = 0; // straight zero alpha should be forced opaque by blit_bgra_opaque_scaled
        }

        let snap = PreviewSnapshot {
            width: 160,
            height: 100,
            bgra_pixels: thumb,
            highlight_in_preview: Some(PhysicalRect::new(40, 30, 110, 60)),
            cursor_in_preview: PhysicalPoint::new(75, 45),
            label: Some("Apply".into()),
        };

        let state = VirtualCursorState {
            phase: CursorPhase::Clicking,
            visibility: acu_core::CursorVisibility::BackgroundPreview,
            action_label: Some("Apply".into()),
            ..Default::default()
        };
        let sample = AnimationSample {
            position: PhysicalPoint::new(75, 45),
            ripple_progress: Some(0.4),
            feedback_progress: 1.0,
            motion_complete: true,
            is_animating: true,
        };

        render_preview_card(&mut surface, &layout, &snap, &state, &sample);

        // Verify premultiplied alpha invariant on every single pixel
        for &[b, g, r, a] in buf.as_chunks::<4>().0 {
            assert!(b <= a && g <= a && r <= a);
        }
        // Verify thumbnail interior became opaque
        let fitted = layout.fit_thumbnail_rect(160, 100);
        let center = fitted.center();
        let idx = ((center.y * w + center.x) * 4) as usize;
        assert_eq!(buf[idx + 3], 255, "thumbnail pixels must render opaque");
    }
}
