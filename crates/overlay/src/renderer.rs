//! Premultiplied-alpha BGRA32 software renderer for the AI virtual cursor overlay
//! and background occlusion preview card.
//!
//! Renders completely in memory with zero external font or GDI text dependencies:
//! - Anti-aliased cyan-blue (`#00D4FF` -> `#00B4D8`) AI pointer arrow with dark navy outline (`#0B132B`)
//! - Compact rounded `"AI"` pill badge + optional action/mode/pause banner
//! - Glowing target bounding-box highlight
//! - Phase feedback: expanding concentric click ripple, green checkmark, amber/red warning,
//!   amber pause bars + banner, emergency stop badge, and docked API badge.

use crate::animator::AnimationSample;
use crate::font::{draw_system_text, measure_system_text};
use crate::i18n::UiLocale;
use acu_core::{
    ControlMode, CursorPhase, CursorVisibility, PhysicalPoint, PhysicalRect, VirtualCursorState,
};

/// Straight (non-premultiplied) RGBA8 color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

/// Core visual palette matching the specification.
pub mod palette {
    use super::Rgba;

    pub const CYAN_BRIGHT: Rgba = Rgba::new(0x00, 0xD4, 0xFF, 0xFF); // #00D4FF
    pub const CYAN_MID: Rgba = Rgba::new(0x00, 0xB4, 0xD8, 0xFF); // #00B4D8
    pub const NAVY_OUTLINE: Rgba = Rgba::new(0x0B, 0x13, 0x2B, 0xFF); // #0B132B
    pub const MAC_FILL_TOP: Rgba = Rgba::new(0x11, 0x18, 0x27, 0xFF); // macOS obsidian top
    pub const MAC_FILL_BOTTOM: Rgba = Rgba::new(0x1E, 0x29, 0x3B, 0xFF); // macOS slate bottom
    pub const MAC_BORDER_WHITE: Rgba = Rgba::new(0xFF, 0xFF, 0xFF, 0xFF); // crisp macOS white rim
    pub const MAC_SHADOW: Rgba = Rgba::new(0x00, 0x00, 0x00, 0xFF);
    pub const MAC_ICON_BG: Rgba = Rgba::new(0x10, 0x18, 0x28, 0xFF);
    pub const PILL_BG: Rgba = Rgba::new(0x0F, 0x17, 0x2A, 0xF2); // ~95% frosted dark glass
    pub const CARD_BG: Rgba = Rgba::new(0x0F, 0x17, 0x2A, 0xF4); // ~96% slate dark
    pub const HEADER_BG: Rgba = Rgba::new(0x18, 0x26, 0x40, 0xFA);
    pub const WHITE: Rgba = Rgba::new(0xF8, 0xFA, 0xFC, 0xFF);
    pub const GREEN_OK: Rgba = Rgba::new(0x22, 0xC5, 0x5E, 0xFF); // #22C55E
    pub const AMBER_WARN: Rgba = Rgba::new(0xF5, 0x9E, 0x0B, 0xFF); // #F59E0B
    pub const RED_ALERT: Rgba = Rgba::new(0xEF, 0x44, 0x44, 0xFF); // #EF4444
    pub const FOREGROUND_ACCENT: Rgba = Rgba::new(0xF9, 0x73, 0x16, 0xFF); // #F97316
}

/// Convert straight RGBA8 into premultiplied BGRA8 bytes `[b, g, r, a]` suitable for
/// Win32 `UpdateLayeredWindow` (`ULW_ALPHA` + `AC_SRC_ALPHA`).
#[inline]
pub fn premultiply_rgba(c: Rgba) -> [u8; 4] {
    let a = c.a as u32;
    let pr = ((c.r as u32 * a + 127) / 255) as u8;
    let pg = ((c.g as u32 * a + 127) / 255) as u8;
    let pb = ((c.b as u32 * a + 127) / 255) as u8;
    [pb, pg, pr, c.a]
}

/// Exact Porter-Duff `source-over` compositing of premultiplied BGRA8 `src` over `dst`.
///
/// `out = src + dst * (1 - src_a / 255)`
#[inline]
pub fn blend_premultiplied_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let sa = src[3] as u32;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src;
    }
    let inv_a = 255 - sa;
    let out_b = (src[0] as u32 + (dst[0] as u32 * inv_a + 127) / 255).min(255) as u8;
    let out_g = (src[1] as u32 + (dst[1] as u32 * inv_a + 127) / 255).min(255) as u8;
    let out_r = (src[2] as u32 + (dst[2] as u32 * inv_a + 127) / 255).min(255) as u8;
    let out_a = (sa + (dst[3] as u32 * inv_a + 127) / 255).min(255) as u8;
    [out_b, out_g, out_r, out_a]
}

/// 32-bit premultiplied BGRA software rendering surface.
pub struct Surface<'a> {
    pub width: i32,
    pub height: i32,
    pub pixels: &'a mut [u8],
}

impl<'a> Surface<'a> {
    /// Wrap an existing premultiplied BGRA32 slice (`len >= width * height * 4`).
    pub fn from_slice(width: i32, height: i32, pixels: &'a mut [u8]) -> Self {
        debug_assert!(width >= 0 && height >= 0);
        debug_assert!(pixels.len() >= (width as usize) * (height as usize) * 4);
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Clear the entire surface to fully transparent (`0, 0, 0, 0`).
    pub fn clear_transparent(&mut self) {
        let len = (self.width.max(0) as usize) * (self.height.max(0) as usize) * 4;
        self.pixels[..len].fill(0);
    }

    /// Blend a straight RGBA color modulated by coverage `cov in [0.0, 1.0]` onto `(x, y)`.
    #[inline]
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: Rgba, cov: f32) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height || cov <= 0.001 {
            return;
        }
        let eff_a = ((color.a as f32) * cov.clamp(0.0, 1.0)).round() as u8;
        if eff_a == 0 {
            return;
        }
        let src = premultiply_rgba(Rgba { a: eff_a, ..color });
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let dst = [
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ];
        let out = blend_premultiplied_over(dst, src);
        self.pixels[idx] = out[0];
        self.pixels[idx + 1] = out[1];
        self.pixels[idx + 2] = out[2];
        self.pixels[idx + 3] = out[3];
    }

    /// Anti-aliased filled circle using signed distance field.
    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Rgba) {
        if radius <= 0.0 {
            return;
        }
        let x0 = (cx - radius - 1.5).floor() as i32;
        let x1 = (cx + radius + 1.5).ceil() as i32;
        let y0 = (cy - radius - 1.5).floor() as i32;
        let y1 = (cy + radius + 1.5).ceil() as i32;
        for y in y0.max(0)..=y1.min(self.height - 1) {
            let dy = (y as f32 + 0.5) - cy;
            for x in x0.max(0)..=x1.min(self.width - 1) {
                let dx = (x as f32 + 0.5) - cx;
                let dist = (dx * dx + dy * dy).sqrt() - radius;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    /// Anti-aliased ring (stroke circle) using signed distance field.
    pub fn stroke_circle(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, color: Rgba) {
        if radius <= 0.0 || thickness <= 0.0 {
            return;
        }
        let half_t = thickness * 0.5;
        let outer = radius + half_t + 1.5;
        let x0 = (cx - outer).floor() as i32;
        let x1 = (cx + outer).ceil() as i32;
        let y0 = (cy - outer).floor() as i32;
        let y1 = (cy + outer).ceil() as i32;
        for y in y0.max(0)..=y1.min(self.height - 1) {
            let dy = (y as f32 + 0.5) - cy;
            for x in x0.max(0)..=x1.min(self.width - 1) {
                let dx = (x as f32 + 0.5) - cx;
                let dist = ((dx * dx + dy * dy).sqrt() - radius).abs() - half_t;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    /// Anti-aliased line segment with rounded caps using point-to-segment SDF.
    pub fn draw_line_segment(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        thickness: f32,
        color: Rgba,
    ) {
        let half_t = thickness * 0.5;
        let pad = half_t + 1.5;
        let min_x = x1.min(x2) - pad;
        let max_x = x1.max(x2) + pad;
        let min_y = y1.min(y2) - pad;
        let max_y = y1.max(y2) + pad;

        let bx0 = (min_x.floor() as i32).max(0);
        let bx1 = (max_x.ceil() as i32).min(self.width - 1);
        let by0 = (min_y.floor() as i32).max(0);
        let by1 = (max_y.ceil() as i32).min(self.height - 1);

        let vx = x2 - x1;
        let vy = y2 - y1;
        let len_sq = vx * vx + vy * vy;

        for y in by0..=by1 {
            let py = y as f32 + 0.5;
            for x in bx0..=bx1 {
                let px = x as f32 + 0.5;
                let t = if len_sq > 1e-6 {
                    (((px - x1) * vx + (py - y1) * vy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = x1 + vx * t;
                let cy = y1 + vy * t;
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - half_t;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    /// Anti-aliased filled rounded rectangle using box SDF.
    pub fn fill_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hx = w * 0.5 - r;
        let hy = h * 0.5 - r;

        let bx0 = ((x - 1.5).floor() as i32).max(0);
        let bx1 = ((x + w + 1.5).ceil() as i32).min(self.width - 1);
        let by0 = ((y - 1.5).floor() as i32).max(0);
        let by1 = ((y + h + 1.5).ceil() as i32).min(self.height - 1);

        for py_i in by0..=by1 {
            let py = (py_i as f32 + 0.5 - cy).abs() - hy;
            for px_i in bx0..=bx1 {
                let px = (px_i as f32 + 0.5 - cx).abs() - hx;
                let ox = px.max(0.0);
                let oy = py.max(0.0);
                let dist = (ox * ox + oy * oy).sqrt() + px.max(py).min(0.0) - r;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(px_i, py_i, color, cov);
                }
            }
        }
    }

    /// Anti-aliased stroked rounded rectangle (optional dashed pattern).
    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        thickness: f32,
        color: Rgba,
        dashed: bool,
    ) {
        if w <= 0.0 || h <= 0.0 || thickness <= 0.0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hx = w * 0.5 - r;
        let hy = h * 0.5 - r;
        let half_t = thickness * 0.5;

        let pad = half_t + 1.5;
        let bx0 = ((x - pad).floor() as i32).max(0);
        let bx1 = ((x + w + pad).ceil() as i32).min(self.width - 1);
        let by0 = ((y - pad).floor() as i32).max(0);
        let by1 = ((y + h + pad).ceil() as i32).min(self.height - 1);

        for py_i in by0..=by1 {
            let sy = py_i as f32 + 0.5;
            let py = (sy - cy).abs() - hy;
            for px_i in bx0..=bx1 {
                let sx = px_i as f32 + 0.5;
                let px = (sx - cx).abs() - hx;
                let ox = px.max(0.0);
                let oy = py.max(0.0);
                let sd = (ox * ox + oy * oy).sqrt() + px.max(py).min(0.0) - r;
                let dist = sd.abs() - half_t;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    if dashed {
                        let phase = ((px_i + py_i).rem_euclid(14)) as f32;
                        if phase > 9.0 {
                            continue;
                        }
                    }
                    self.blend_pixel(px_i, py_i, color, cov);
                }
            }
        }
    }

    /// Draw a filled rectangle quickly (integer bounds).
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width);
        let y1 = (y + h).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_pixel(px, py, color, 1.0);
            }
        }
    }

    /// Blit a BGRA32 source buffer (e.g. from `PrintWindow` or `PreviewSnapshot`) into `(dst_x, dst_y, dst_w, dst_h)`
    /// using bilinear filtering, forcing opaque alpha so straight `PrintWindow` frames stay solid.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_bgra_opaque_scaled(
        &mut self,
        src: &[u8],
        src_w: u32,
        src_h: u32,
        dst_x: i32,
        dst_y: i32,
        dst_w: i32,
        dst_h: i32,
    ) {
        if src_w == 0
            || src_h == 0
            || dst_w <= 0
            || dst_h <= 0
            || src.len() < (src_w as usize) * (src_h as usize) * 4
        {
            return;
        }
        let sx_scale = src_w as f32 / dst_w as f32;
        let sy_scale = src_h as f32 / dst_h as f32;

        for dy in 0..dst_h {
            let py = dst_y + dy;
            if py < 0 || py >= self.height {
                continue;
            }
            let sy_f = ((dy as f32 + 0.5) * sy_scale - 0.5).clamp(0.0, (src_h - 1) as f32);
            let sy0 = sy_f.floor() as u32;
            let sy1 = (sy0 + 1).min(src_h - 1);
            let fy = sy_f - sy0 as f32;

            for dx in 0..dst_w {
                let px = dst_x + dx;
                if px < 0 || px >= self.width {
                    continue;
                }
                let sx_f = ((dx as f32 + 0.5) * sx_scale - 0.5).clamp(0.0, (src_w - 1) as f32);
                let sx0 = sx_f.floor() as u32;
                let sx1 = (sx0 + 1).min(src_w - 1);
                let fx = sx_f - sx0 as f32;

                let idx00 = ((sy0 * src_w + sx0) * 4) as usize;
                let idx10 = ((sy0 * src_w + sx1) * 4) as usize;
                let idx01 = ((sy1 * src_w + sx0) * 4) as usize;
                let idx11 = ((sy1 * src_w + sx1) * 4) as usize;

                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;

                let b = (src[idx00] as f32 * w00
                    + src[idx10] as f32 * w10
                    + src[idx01] as f32 * w01
                    + src[idx11] as f32 * w11)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let g = (src[idx00 + 1] as f32 * w00
                    + src[idx10 + 1] as f32 * w10
                    + src[idx01 + 1] as f32 * w01
                    + src[idx11 + 1] as f32 * w11)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let r = (src[idx00 + 2] as f32 * w00
                    + src[idx10 + 2] as f32 * w10
                    + src[idx01 + 2] as f32 * w01
                    + src[idx11 + 2] as f32 * w11)
                    .round()
                    .clamp(0.0, 255.0) as u8;

                let dst_idx = ((py as usize) * (self.width as usize) + (px as usize)) * 4;
                self.pixels[dst_idx] = b;
                self.pixels[dst_idx + 1] = g;
                self.pixels[dst_idx + 2] = r;
                self.pixels[dst_idx + 3] = 255;
            }
        }
    }

    /// Measure text width in pixels at integer pixel scale `scale >= 1`.
    pub fn measure_text(text: &str, scale: i32) -> (i32, i32) {
        let s = scale.max(1);
        let mut width = 0i32;
        for ch in text.chars() {
            let adv = if cjk_glyph_11x11(ch).is_some() {
                11 * s + s
            } else {
                5 * s + s
            };
            width += adv;
        }
        if width > 0 {
            width -= s;
        }
        let has_cjk = text.chars().any(|c| cjk_glyph_11x11(c).is_some());
        let height = if has_cjk { 11 * s } else { 7 * s };
        (width, height)
    }

    /// Draw crisp built-in vector/bitmap text (ASCII + key Chinese status glyphs) at `(x, y)`.
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: Rgba) {
        let s = scale.max(1);
        let (_, total_h) = Self::measure_text(text, s);
        let mut pen_x = x;

        for ch in text.chars() {
            if let Some(rows) = cjk_glyph_11x11(ch) {
                let y_off = y + (total_h - 11 * s) / 2;
                for (row_idx, &bits) in rows.iter().enumerate() {
                    for col in 0..11 {
                        if (bits & (1 << (10 - col))) != 0 {
                            self.fill_rect(
                                pen_x + col * s,
                                y_off + (row_idx as i32) * s,
                                s,
                                s,
                                color,
                            );
                        }
                    }
                }
                pen_x += 11 * s + s;
            } else {
                let glyph = ascii_glyph_5x7(ch);
                let y_off = y + (total_h - 7 * s) / 2;
                for (row_idx, &bits) in glyph.iter().enumerate() {
                    for col in 0..5 {
                        if (bits & (1 << (4 - col))) != 0 {
                            self.fill_rect(
                                pen_x + col * s,
                                y_off + (row_idx as i32) * s,
                                s,
                                s,
                                color,
                            );
                        }
                    }
                }
                pen_x += 5 * s + s;
            }
        }
    }

    /// Measure crisp native Windows system UI text (falling back to built-in bitmap metrics if needed).
    pub fn measure_ui_text(text: &str, font_px: i32, semibold: bool) -> (i32, i32) {
        if let Some(dim) = measure_system_text(text, font_px, semibold) {
            return dim;
        }
        let fallback_scale = (font_px / 9).max(1);
        Self::measure_text(text, fallback_scale)
    }

    /// Draw crisp native Windows system UI text (falling back to built-in bitmap font if GDI is unavailable).
    pub fn draw_ui_text(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
        font_px: i32,
        semibold: bool,
        color: Rgba,
    ) {
        if draw_system_text(self, x, y, text, font_px, semibold, color) {
            return;
        }
        let fallback_scale = (font_px / 9).max(1);
        self.draw_text(x, y, text, fallback_scale, color);
    }

    /// Draw a sleek macOS-style AI pointer arrow:
    /// - Authentic macOS narrow arrow silhouette with horizontal inner notch & angled tail stem
    /// - Soft CoreGraphics-style drop shadow + luminous cyan AI outer aura
    /// - Crisp pure-white macOS outer border (`#FFFFFF`) around an obsidian-slate interior fill
    ///
    /// Tip located at `(tip_x, tip_y)`, scaled cleanly by `dpi_scale` with smooth SDF AA.
    pub fn draw_ai_arrow(&mut self, tip_x: f32, tip_y: f32, dpi_scale: f32) {
        self.draw_mac_ai_arrow(tip_x, tip_y, dpi_scale, palette::CYAN_BRIGHT);
    }

    /// macOS-style AI pointer arrow with customizable outer AI aura accent color.
    pub fn draw_mac_ai_arrow(&mut self, tip_x: f32, tip_y: f32, dpi_scale: f32, aura_color: Rgba) {
        // Authentic macOS pointer proportions (tip at 0,0; ~15x24.5 logical px)
        const MAC_POLY: [(f32, f32); 7] = [
            (0.0, 0.0),
            (0.0, 21.6),
            (5.1, 16.5),
            (8.6, 24.4),
            (11.6, 23.0),
            (8.1, 15.2),
            (14.8, 15.2),
        ];

        let scale = dpi_scale.clamp(0.75, 3.0);
        let poly: [(f32, f32); 7] =
            MAC_POLY.map(|(px, py)| (tip_x + px * scale, tip_y + py * scale));
        let shadow_dx = 1.4 * scale;
        let shadow_dy = 2.2 * scale;
        let shadow_poly: [(f32, f32); 7] = poly.map(|(px, py)| (px + shadow_dx, py + shadow_dy));

        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &(px, py) in &poly {
            min_x = min_x.min(px);
            max_x = max_x.max(px);
            min_y = min_y.min(py);
            max_y = max_y.max(py);
        }

        let white_rim = (1.65 * scale).max(1.35);
        let dark_hairline = white_rim + (0.65 * scale).max(0.55);
        let aura_w = dark_hairline + 3.8 * scale;
        let pad = aura_w + shadow_dy + 3.0;

        let bx0 = ((min_x - pad).floor() as i32).max(0);
        let bx1 = ((max_x + pad).ceil() as i32).min(self.width - 1);
        let by0 = ((min_y - pad).floor() as i32).max(0);
        let by1 = ((max_y + pad).ceil() as i32).min(self.height - 1);

        let poly_h = (max_y - min_y).max(1.0);

        for py_i in by0..=by1 {
            let py = py_i as f32 + 0.5;
            let grad_t = ((py - min_y) / poly_h).clamp(0.0, 1.0);
            let fill_color = lerp_rgba(palette::MAC_FILL_TOP, palette::MAC_FILL_BOTTOM, grad_t);

            for px_i in bx0..=bx1 {
                let px = px_i as f32 + 0.5;
                let sd = polygon_signed_distance(px, py, &poly);

                // 1. Soft macOS drop shadow behind cursor
                if sd > white_rim * 0.5 {
                    let s_sd = polygon_signed_distance(px, py, &shadow_poly) - white_rim;
                    let shadow_blur = 3.2 * scale;
                    if s_sd < shadow_blur {
                        let st = (1.0 - (s_sd.max(0.0) / shadow_blur)).powi(2);
                        self.blend_pixel(px_i, py_i, palette::MAC_SHADOW, st * 0.28);
                    }
                }

                // 2. Subtle luminous AI aura around the white macOS rim
                if sd > dark_hairline && sd < aura_w {
                    let g = (1.0 - (sd - dark_hairline) / (aura_w - dark_hairline)).powi(2) * 0.38;
                    self.blend_pixel(px_i, py_i, aura_color, g);
                    continue;
                }

                // 3. Crisp dark outer hairline (keeps white rim razor-sharp on bright white pages!)
                if sd > white_rim && sd <= dark_hairline + 0.6 {
                    let hairline_cov = (dark_hairline + 0.5 - sd).clamp(0.0, 1.0);
                    self.blend_pixel(px_i, py_i, palette::NAVY_OUTLINE, hairline_cov * 0.72);
                }

                // 4. Iconic pure-white macOS border rim
                if sd > -0.5 && sd <= white_rim + 0.6 {
                    let rim_cov = (white_rim + 0.5 - sd).clamp(0.0, 1.0);
                    self.blend_pixel(px_i, py_i, palette::MAC_BORDER_WHITE, rim_cov);
                }

                // 5. Sleek obsidian macOS interior fill (with subtle cyan tint near tip)
                if sd <= 0.6 {
                    let fill_cov = (0.5 - sd).clamp(0.0, 1.0);
                    let tip_glow = (1.0 - grad_t).powi(3) * 0.14;
                    let interior = lerp_rgba(fill_color, aura_color, tip_glow);
                    self.blend_pixel(px_i, py_i, interior, fill_cov);
                }
            }
        }
    }

    /// Draw a sleek frosted dark-glass pill badge with crisp native Windows system UI text.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_pill_badge(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
        dpi_scale: f32,
        bg: Rgba,
        border: Rgba,
        text_color: Rgba,
    ) -> PhysicalRect {
        let s = dpi_scale.clamp(0.75, 3.0);
        let font_px = (12.5 * s).round() as i32;
        let pad_x = (9.0 * s).round() as i32;
        let pad_y = (4.0 * s).round() as i32;
        let (tw, th) = Self::measure_ui_text(text, font_px, true);
        let w = tw + pad_x * 2;
        let h = th + pad_y * 2;
        let r = (h as f32) * 0.48;

        // Soft drop shadow for high contrast over any light/dark app window
        self.fill_rounded_rect(
            x as f32 + 1.0 * s,
            y as f32 + 2.0 * s,
            w as f32,
            h as f32,
            r,
            palette::MAC_SHADOW.with_alpha(72),
        );
        self.fill_rounded_rect(x as f32, y as f32, w as f32, h as f32, r, bg);
        self.stroke_rounded_rect(
            x as f32,
            y as f32,
            w as f32,
            h as f32,
            r,
            (1.35 * s).max(1.1),
            border,
            false,
        );
        self.draw_ui_text(x + pad_x, y + pad_y, text, font_px, true, text_color);

        PhysicalRect::from_xywh(x, y, w, h)
    }

    /// Draw phase-specific feedback badge next to the cursor (checkmark, warning, pause bars, stop).
    pub fn draw_phase_badge(
        &mut self,
        cx: f32,
        cy: f32,
        dpi_scale: f32,
        phase: CursorPhase,
        pulse: f64,
    ) {
        let s = dpi_scale.clamp(0.75, 3.0) * (0.75 + 0.25 * pulse as f32);
        let r = 10.5 * s;

        match phase {
            CursorPhase::Verified => {
                self.fill_circle(cx, cy, r + 1.5 * s, palette::NAVY_OUTLINE);
                self.fill_circle(cx, cy, r, palette::GREEN_OK);
                // Crisp white checkmark
                let stroke = (2.3 * s).max(1.6);
                self.draw_line_segment(
                    cx - 4.6 * s,
                    cy + 0.3 * s,
                    cx - 1.3 * s,
                    cy + 3.8 * s,
                    stroke,
                    palette::WHITE,
                );
                self.draw_line_segment(
                    cx - 1.3 * s,
                    cy + 3.8 * s,
                    cx + 5.0 * s,
                    cy - 3.6 * s,
                    stroke,
                    palette::WHITE,
                );
            }
            CursorPhase::Failed => {
                self.fill_circle(cx, cy, r + 1.5 * s, palette::NAVY_OUTLINE);
                self.fill_circle(cx, cy, r, palette::RED_ALERT);
                // Exclamation mark
                let stroke = (2.2 * s).max(1.6);
                self.draw_line_segment(cx, cy - 4.8 * s, cx, cy + 1.0 * s, stroke, palette::WHITE);
                self.fill_circle(cx, cy + 4.3 * s, (1.4 * s).max(1.1), palette::WHITE);
            }
            CursorPhase::Paused => {
                self.fill_circle(cx, cy, r + 1.5 * s, palette::NAVY_OUTLINE);
                self.fill_circle(cx, cy, r, palette::AMBER_WARN);
                // Two crisp vertical pause bars
                let bar_w = (2.5 * s).max(1.8);
                self.draw_line_segment(
                    cx - 2.8 * s,
                    cy - 4.2 * s,
                    cx - 2.8 * s,
                    cy + 4.2 * s,
                    bar_w,
                    palette::NAVY_OUTLINE,
                );
                self.draw_line_segment(
                    cx + 2.8 * s,
                    cy - 4.2 * s,
                    cx + 2.8 * s,
                    cy + 4.2 * s,
                    bar_w,
                    palette::NAVY_OUTLINE,
                );
            }
            CursorPhase::EmergencyStopped => {
                self.fill_circle(cx, cy, r + 1.5 * s, palette::NAVY_OUTLINE);
                self.fill_circle(cx, cy, r, palette::RED_ALERT);
                // Solid white stop square
                let sq = (4.2 * s).round() as i32;
                self.fill_rect(
                    cx.round() as i32 - sq,
                    cy.round() as i32 - sq,
                    sq * 2,
                    sq * 2,
                    palette::WHITE,
                );
            }
            CursorPhase::Typing => {
                self.fill_circle(cx, cy, r * 0.85 + 1.2 * s, palette::NAVY_OUTLINE);
                self.fill_circle(cx, cy, r * 0.85, palette::CYAN_MID);
                // I-beam cursor glyph
                let stroke = (1.8 * s).max(1.2);
                self.draw_line_segment(
                    cx,
                    cy - 4.2 * s,
                    cx,
                    cy + 4.2 * s,
                    stroke,
                    palette::NAVY_OUTLINE,
                );
                self.draw_line_segment(
                    cx - 2.4 * s,
                    cy - 4.2 * s,
                    cx + 2.4 * s,
                    cy - 4.2 * s,
                    stroke,
                    palette::NAVY_OUTLINE,
                );
                self.draw_line_segment(
                    cx - 2.4 * s,
                    cy + 4.2 * s,
                    cx + 2.4 * s,
                    cy + 4.2 * s,
                    stroke,
                    palette::NAVY_OUTLINE,
                );
            }
            CursorPhase::ApiOperating => {
                self.stroke_circle(cx, cy, r * 0.85, (2.2 * s).max(1.4), palette::CYAN_BRIGHT);
                self.fill_circle(cx, cy, 3.2 * s, palette::CYAN_BRIGHT);
            }
            _ => {}
        }
    }

    /// Draw expanding concentric cyan click ripple centered at `(cx, cy)`.
    pub fn draw_click_ripple(&mut self, cx: f32, cy: f32, dpi_scale: f32, progress: f64) {
        let p = progress.clamp(0.0, 1.0) as f32;
        let s = dpi_scale.clamp(0.75, 3.0);

        // Primary outer expanding ring
        let r1 = (6.0 + 34.0 * p) * s;
        let a1 = ((1.0 - p).powf(1.4) * 235.0).round().clamp(0.0, 255.0) as u8;
        self.stroke_circle(
            cx,
            cy,
            r1,
            (2.8 * s * (1.0 - 0.35 * p)).max(1.2),
            palette::CYAN_BRIGHT.with_alpha(a1),
        );

        // Secondary trailing concentric ring
        if p > 0.14 {
            let p2 = ((p - 0.14) / 0.86).clamp(0.0, 1.0);
            let r2 = (4.0 + 24.0 * p2) * s;
            let a2 = ((1.0 - p2).powf(1.3) * 185.0).round().clamp(0.0, 255.0) as u8;
            self.stroke_circle(
                cx,
                cy,
                r2,
                (2.0 * s).max(1.0),
                palette::WHITE.with_alpha(a2),
            );
        }
    }

    /// Draw glowing rounded highlight rectangle around a target element bbox (monitor-local coords).
    pub fn draw_target_highlight(
        &mut self,
        local_rect: PhysicalRect,
        dpi_scale: f32,
        phase: CursorPhase,
    ) {
        if local_rect.is_empty() {
            return;
        }
        let s = dpi_scale.clamp(0.75, 3.0);
        let base_color = match phase {
            CursorPhase::Verified => palette::GREEN_OK,
            CursorPhase::Failed | CursorPhase::EmergencyStopped => palette::RED_ALERT,
            CursorPhase::Paused => palette::AMBER_WARN,
            _ => palette::CYAN_BRIGHT,
        };

        let x = local_rect.left as f32;
        let y = local_rect.top as f32;
        let w = local_rect.width() as f32;
        let h = local_rect.height() as f32;
        let r = (5.0 * s).min(w * 0.25).min(h * 0.25);

        // Subtle translucent interior tint
        self.fill_rounded_rect(x, y, w, h, r, base_color.with_alpha(26));
        // Soft outer glow halo
        self.stroke_rounded_rect(
            x - 2.0 * s,
            y - 2.0 * s,
            w + 4.0 * s,
            h + 4.0 * s,
            r + 2.0 * s,
            4.0 * s,
            base_color.with_alpha(68),
            false,
        );
        // Crisp primary border
        self.stroke_rounded_rect(
            x,
            y,
            w,
            h,
            r,
            (2.2 * s).max(1.5),
            base_color.with_alpha(235),
            matches!(phase, CursorPhase::Moving | CursorPhase::Highlighting),
        );
    }
}

/// Compute a clean docked anchor point on a target window edge/status bar for `CursorVisibility::DockedEdge`.
/// Never fakes a click inside hidden/non-spatial controls; docks cleanly near the top-right edge of the
/// target rect (or falls back to the provided cursor position).
pub fn compute_docked_anchor(
    state: &VirtualCursorState,
    monitor_bounds: PhysicalRect,
    dpi_scale: f32,
) -> PhysicalPoint {
    let margin = (18.0 * dpi_scale).round() as i32;
    let raw = if let Some(bbox) = state.target_bbox {
        if !bbox.is_empty() {
            PhysicalPoint::new(
                (bbox.right - (120.0 * dpi_scale).round() as i32).max(bbox.left + margin),
                bbox.top + (10.0 * dpi_scale).round() as i32,
            )
        } else {
            state.position
        }
    } else {
        state.position
    };

    PhysicalPoint::new(
        raw.x.clamp(
            monitor_bounds.left + margin,
            (monitor_bounds.right - (180.0 * dpi_scale).round() as i32).max(monitor_bounds.left),
        ),
        raw.y.clamp(
            monitor_bounds.top + margin,
            (monitor_bounds.bottom - (48.0 * dpi_scale).round() as i32).max(monitor_bounds.top),
        ),
    )
}

/// Render the full per-monitor desktop overlay for `monitor_bounds` at `dpi_scale`.
/// Returns `true` if any visible pixels were drawn on this monitor.
pub fn render_monitor_overlay(
    surface: &mut Surface<'_>,
    monitor_bounds: PhysicalRect,
    dpi_scale: f32,
    state: &VirtualCursorState,
    sample: &AnimationSample,
) -> bool {
    render_monitor_overlay_styled(
        surface,
        monitor_bounds,
        dpi_scale,
        state,
        sample,
        palette::CYAN_BRIGHT,
        1.0,
        false,
    )
}

/// Styled per-monitor overlay render supporting user cursor theme, cursor size multiplier,
/// and optional suppression of the passive top banner when the interactive Floating Control Bar is shown.
#[allow(clippy::too_many_arguments)]
pub fn render_monitor_overlay_styled(
    surface: &mut Surface<'_>,
    monitor_bounds: PhysicalRect,
    dpi_scale: f32,
    state: &VirtualCursorState,
    sample: &AnimationSample,
    theme_accent: Rgba,
    cursor_size_mul: f32,
    suppress_top_banner: bool,
) -> bool {
    surface.clear_transparent();

    // When Hidden or BackgroundPreview (rendered in its own preview window), keep desktop overlay clear
    // EXCEPT show top-center Foreground/Paused/Emergency banner on the primary/active monitor if needed.
    match state.visibility {
        CursorVisibility::Hidden => return false,
        CursorVisibility::BackgroundPreview => {
            if !suppress_top_banner
                && matches!(
                    state.phase,
                    CursorPhase::Paused | CursorPhase::EmergencyStopped
                )
            {
                return render_status_banner(surface, dpi_scale, state);
            }
            return false;
        }
        CursorVisibility::DesktopOverlay | CursorVisibility::DockedEdge => {}
    }

    let mut drew_anything = false;
    let scale = dpi_scale.clamp(0.75, 3.0);
    let cursor_scale = (scale * cursor_size_mul.clamp(0.7, 1.6)).clamp(0.75, 3.0);

    // 1. Target bounding-box highlight (ONLY in DesktopOverlay mode; never fake a click box in DockedEdge)
    if state.visibility == CursorVisibility::DesktopOverlay {
        if let Some(bbox) = state.target_bbox {
            if let Some(clipped) = bbox.intersect(&monitor_bounds) {
                let local_rect = PhysicalRect::new(
                    clipped.left - monitor_bounds.left,
                    clipped.top - monitor_bounds.top,
                    clipped.right - monitor_bounds.left,
                    clipped.bottom - monitor_bounds.top,
                );
                surface.draw_target_highlight(local_rect, scale, state.phase);
                drew_anything = true;
            }
        }
    }

    // 2. Cursor position in virtual desktop coordinates
    let anchor = if state.visibility == CursorVisibility::DockedEdge {
        compute_docked_anchor(state, monitor_bounds, scale)
    } else {
        sample.position
    };

    // Check if cursor (plus badge margin) intersects this monitor
    let margin_px = (260.0 * scale).round() as i32;
    let expanded = PhysicalRect::new(
        monitor_bounds.left - margin_px,
        monitor_bounds.top - margin_px,
        monitor_bounds.right + margin_px,
        monitor_bounds.bottom + margin_px,
    );

    if expanded.contains(anchor) {
        let lx = (anchor.x - monitor_bounds.left) as f32;
        let ly = (anchor.y - monitor_bounds.top) as f32;

        // 2a. Animated expanding click ripple (DesktopOverlay only)
        if state.visibility == CursorVisibility::DesktopOverlay {
            if let Some(rp) = sample.ripple_progress {
                surface.draw_click_ripple(lx, ly, scale, rp);
            }
        }

        let pill_border = match state.phase {
            CursorPhase::Verified => palette::GREEN_OK,
            CursorPhase::Failed | CursorPhase::EmergencyStopped => palette::RED_ALERT,
            CursorPhase::Paused => palette::AMBER_WARN,
            _ if state.mode == ControlMode::ForegroundCollaboration => palette::FOREGROUND_ACCENT,
            _ => theme_accent,
        };

        // 2b. Crisp macOS-style AI pointer arrow with dynamic phase/mode/theme aura & size
        surface.draw_mac_ai_arrow(lx, ly, cursor_scale, pill_border);

        // 2c. Compact rounded "AI" pill badge next to cursor (native Windows system font)
        let pill_x = (lx + 15.0 * cursor_scale).round() as i32;
        let pill_y = (ly + 14.0 * cursor_scale).round() as i32;

        let badge_text = build_cursor_badge_text(state);
        let pill_rect = surface.draw_pill_badge(
            pill_x,
            pill_y,
            &badge_text,
            scale,
            palette::PILL_BG,
            pill_border,
            palette::WHITE,
        );

        // 2d. Phase icon badge (checkmark, warning, pause bars, stop, typing, API ring)
        if matches!(
            state.phase,
            CursorPhase::Verified
                | CursorPhase::Failed
                | CursorPhase::Paused
                | CursorPhase::EmergencyStopped
                | CursorPhase::Typing
                | CursorPhase::ApiOperating
        ) {
            let icon_cx = pill_rect.right as f32 + 12.0 * scale;
            let icon_cy = (pill_rect.top + pill_rect.bottom) as f32 * 0.5;
            surface.draw_phase_badge(
                icon_cx,
                icon_cy,
                scale,
                state.phase,
                sample.feedback_progress,
            );
        }

        drew_anything = true;
    }

    // 3. Top status banner (suppressed when interactive FloatingControlBar is visible to avoid overlap)
    if !suppress_top_banner && render_status_banner(surface, scale, state) {
        drew_anything = true;
    }

    drew_anything
}

/// Build the concise localized pill text next to the AI pointer arrow.
fn build_cursor_badge_text(state: &VirtualCursorState) -> String {
    let locale = UiLocale::system();
    let prefix = locale.badge_ai_prefix(
        state.visibility == CursorVisibility::DockedEdge,
        state.mode == ControlMode::ForegroundCollaboration,
    );

    match state.phase {
        CursorPhase::Paused => format!("{prefix} · {}", locale.badge_paused()),
        CursorPhase::EmergencyStopped => locale.badge_stopped().to_string(),
        _ => match state.action_label.as_deref() {
            Some(lbl) if !lbl.trim().is_empty() => {
                let truncated: String = lbl.trim().chars().take(24).collect();
                format!("{prefix} · {truncated}")
            }
            _ => prefix.to_string(),
        },
    }
}

/// Render a crisp top-center localized status banner when Paused, EmergencyStopped, or in ForegroundCollaboration.
fn render_status_banner(
    surface: &mut Surface<'_>,
    dpi_scale: f32,
    state: &VirtualCursorState,
) -> bool {
    let locale = UiLocale::system();
    let (banner_text, border_color) = match state.phase {
        CursorPhase::EmergencyStopped => (
            locale.banner_emergency_stopped(state.pause_reason.as_deref()),
            palette::RED_ALERT,
        ),
        CursorPhase::Paused => (
            locale.banner_paused(state.pause_reason.as_deref()),
            palette::AMBER_WARN,
        ),
        _ if state.mode == ControlMode::ForegroundCollaboration => (
            locale.banner_foreground_active().to_string(),
            palette::FOREGROUND_ACCENT,
        ),
        _ => return false,
    };

    let s = dpi_scale.clamp(0.75, 3.0);
    let font_px = (12.5 * s).round() as i32;
    let (tw, _th) = Surface::measure_ui_text(&banner_text, font_px, true);
    let pad_x = (9.0 * s).round() as i32;
    let total_w = tw + pad_x * 2;
    let x = ((surface.width - total_w) / 2).max(12);
    let y = (16.0 * s).round() as i32;

    surface.draw_pill_badge(
        x,
        y,
        &banner_text,
        s,
        palette::CARD_BG,
        border_color,
        palette::WHITE,
    );
    true
}

#[inline]
fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: (a.r as f32 + (b.r as f32 - a.r as f32) * t).round() as u8,
        g: (a.g as f32 + (b.g as f32 - a.g as f32) * t).round() as u8,
        b: (a.b as f32 + (b.b as f32 - a.b as f32) * t).round() as u8,
        a: (a.a as f32 + (b.a as f32 - a.a as f32) * t).round() as u8,
    }
}

/// Exact signed distance from `(px, py)` to a simple closed polygon (negative inside, positive outside).
fn polygon_signed_distance(px: f32, py: f32, poly: &[(f32, f32)]) -> f32 {
    let n = poly.len();
    let mut min_dist_sq = f32::INFINITY;
    let mut inside = false;

    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];

        // Ray casting parity test
        if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
            inside = !inside;
        }

        // Closest point on edge (xj,yj)->(xi,yi)
        let ex = xi - xj;
        let ey = yi - yj;
        let len_sq = ex * ex + ey * ey;
        let t = if len_sq > 1e-6 {
            (((px - xj) * ex + (py - yj) * ey) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cx = xj + ex * t;
        let cy = yj + ey * t;
        let dx = px - cx;
        let dy = py - cy;
        min_dist_sq = min_dist_sq.min(dx * dx + dy * dy);

        j = i;
    }

    let d = min_dist_sq.sqrt();
    if inside {
        -d
    } else {
        d
    }
}

/// Crisp 5x7 ASCII bitmap font (uppercase, lowercase, digits, punctuation).
fn ascii_glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        'a' => [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E],
        'c' => [0x00, 0x00, 0x0E, 0x10, 0x10, 0x10, 0x0E],
        'd' => [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F],
        'e' => [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => [0x06, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x08],
        'g' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'h' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'i' => [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x11],
        'n' => [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'o' => [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => [0x00, 0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10],
        'q' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x01],
        'r' => [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E],
        't' => [0x08, 0x08, 0x1E, 0x08, 0x08, 0x09, 0x06],
        'u' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => [0x00, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'z' => [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x06, 0x04, 0x00, 0x04],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '·' => [0x00, 0x00, 0x04, 0x0E, 0x04, 0x00, 0x00],
        _ => [0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00],
    }
}

/// Crisp 11x11 hand-crafted bitmap glyphs for key Chinese status badges
/// (`后台`, `已暂停`, `接管中`) so they render cleanly at all DPIs without external fonts.
fn cjk_glyph_11x11(ch: char) -> Option<[u16; 11]> {
    match ch {
        // 后
        '后' => Some([
            0b00001111110,
            0b00111000000,
            0b00100000000,
            0b00111111111,
            0b00100000000,
            0b00101111110,
            0b00101000010,
            0b00101000010,
            0b01001000010,
            0b01001111110,
            0b10000000000,
        ]),
        // 台
        '台' => Some([
            0b00001000000,
            0b00010000000,
            0b00100001000,
            0b01111111100,
            0b00000000010,
            0b00000000000,
            0b00111111100,
            0b00100000100,
            0b00100000100,
            0b00111111100,
            0b00000000000,
        ]),
        // 已
        '已' => Some([
            0b00000000000,
            0b01111111100,
            0b00000000100,
            0b00000000100,
            0b01111111100,
            0b01000000000,
            0b01000000000,
            0b01000000010,
            0b01000000010,
            0b00111111110,
            0b00000000000,
        ]),
        // 暂
        '暂' => Some([
            0b00100101110,
            0b01111101000,
            0b00101001111,
            0b01111101010,
            0b00010010010,
            0b00000000000,
            0b00111111100,
            0b00100000100,
            0b00111111100,
            0b00100000100,
            0b00111111100,
        ]),
        // 停
        '停' => Some([
            0b00100010000,
            0b00101111111,
            0b01100100010,
            0b10100111110,
            0b00101000001,
            0b00101111111,
            0b00100000000,
            0b00101111111,
            0b00100001000,
            0b00100001000,
            0b00100011000,
        ]),
        // 接
        '接' => Some([
            0b00100010000,
            0b00101111111,
            0b11110010100,
            0b00100100010,
            0b00111111111,
            0b01100010000,
            0b10101111111,
            0b00100100100,
            0b00100011000,
            0b00100100100,
            0b01101000011,
        ]),
        // 管
        '管' => Some([
            0b01000010000,
            0b11111111110,
            0b00100001000,
            0b00000100000,
            0b01111111110,
            0b01000000010,
            0b00111111100,
            0b00100000100,
            0b00111111100,
            0b00100000100,
            0b00111111100,
        ]),
        // 中
        '中' => Some([
            0b00000100000,
            0b00000100000,
            0b01111111110,
            0b01000100010,
            0b01000100010,
            0b01000100010,
            0b01111111110,
            0b00000100000,
            0b00000100000,
            0b00000100000,
            0b00000100000,
        ]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply_and_blend_premultiplied_over_math_exact() {
        // Pure opaque cyan (#00D4FF) -> BGRA [0xFF, 0xD4, 0x00, 0xFF]
        assert_eq!(
            premultiply_rgba(palette::CYAN_BRIGHT),
            [0xFF, 0xD4, 0x00, 0xFF]
        );

        // 50% alpha white (255, 255, 255, 128) -> premultiplied [128, 128, 128, 128]
        let half_white = premultiply_rgba(Rgba::new(255, 255, 255, 128));
        assert_eq!(half_white, [128, 128, 128, 128]);

        // Transparent over anything returns destination unchanged
        let dst = [10, 20, 30, 255];
        assert_eq!(blend_premultiplied_over(dst, [0, 0, 0, 0]), dst);

        // Opaque over anything replaces destination
        let opaque = [255, 212, 0, 255];
        assert_eq!(blend_premultiplied_over(dst, opaque), opaque);

        // 50% alpha white over opaque black [0, 0, 0, 255] -> [128, 128, 128, 255]
        let blended = blend_premultiplied_over([0, 0, 0, 255], half_white);
        assert_eq!(blended, [128, 128, 128, 255]);

        // Two 50% alpha layers over transparent -> alpha = 128 + round(128 * 127 / 255) = 192
        let two_half = blend_premultiplied_over(half_white, half_white);
        assert_eq!(two_half[3], 192);
        // Premultiplied invariant: color channels never exceed alpha
        assert!(two_half[0] <= two_half[3]);
        assert!(two_half[1] <= two_half[3]);
        assert!(two_half[2] <= two_half[3]);
    }

    #[test]
    fn render_monitor_overlay_draws_arrow_badge_and_respects_premultiplied_invariant() {
        let w = 320;
        let h = 240;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut surface = Surface::from_slice(w, h, &mut buf);

        let monitor_bounds = PhysicalRect::new(-320, 0, 0, 240);
        let state = VirtualCursorState {
            session_id: Some("s1".into()),
            target_window: None,
            target_element_id: Some("btn_apply".into()),
            target_bbox: Some(PhysicalRect::new(-240, 60, -140, 100)),
            position: PhysicalPoint::new(-190, 80),
            phase: CursorPhase::Clicking,
            visibility: CursorVisibility::DesktopOverlay,
            mode: ControlMode::Independent,
            occlusion: acu_core::WindowOcclusion::Visible,
            action_label: Some("Apply".into()),
            pause_reason: None,
        };
        let sample = AnimationSample {
            position: PhysicalPoint::new(-190, 80),
            ripple_progress: Some(0.35),
            feedback_progress: 1.0,
            motion_complete: true,
            is_animating: true,
        };

        let drew = render_monitor_overlay(&mut surface, monitor_bounds, 1.5, &state, &sample);
        assert!(drew);

        let mut non_transparent = 0usize;
        for &[b, g, r, a] in buf.as_chunks::<4>().0 {
            assert!(
                b <= a && g <= a && r <= a,
                "premultiplied alpha invariant violated: BGRA=({b},{g},{r},{a})"
            );
            if a > 0 {
                non_transparent += 1;
            }
        }
        assert!(
            non_transparent > 500,
            "expected visible arrow + highlight + badge pixels"
        );
    }

    #[test]
    fn all_cursor_phases_and_visibilities_render_valid_premultiplied_alpha() {
        let w = 400;
        let h = 260;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let monitor = PhysicalRect::new(0, 0, w, h);

        let phases = [
            CursorPhase::Idle,
            CursorPhase::Moving,
            CursorPhase::Highlighting,
            CursorPhase::Clicking,
            CursorPhase::Typing,
            CursorPhase::ApiOperating,
            CursorPhase::Verified,
            CursorPhase::Failed,
            CursorPhase::Paused,
            CursorPhase::EmergencyStopped,
        ];

        for phase in phases {
            let state = VirtualCursorState {
                target_bbox: Some(PhysicalRect::new(80, 70, 220, 120)),
                position: PhysicalPoint::new(150, 95),
                phase,
                visibility: CursorVisibility::DesktopOverlay,
                mode: ControlMode::Independent,
                action_label: Some("Apply".into()),
                pause_reason: Some("User took over".into()),
                ..Default::default()
            };
            let sample = AnimationSample {
                position: state.position,
                ripple_progress: (phase == CursorPhase::Clicking).then_some(0.4),
                feedback_progress: 1.0,
                motion_complete: true,
                is_animating: false,
            };
            let mut surface = Surface::from_slice(w, h, &mut buf);
            let drew = render_monitor_overlay(&mut surface, monitor, 1.5, &state, &sample);
            assert!(drew, "DesktopOverlay should draw for phase {phase:?}");
            for &[b, g, r, a] in buf.as_chunks::<4>().0 {
                assert!(b <= a && g <= a && r <= a);
            }
        }

        // BackgroundPreview must NOT draw misleading clicks over occluding desktop windows
        let occluded_click = VirtualCursorState {
            target_bbox: Some(PhysicalRect::new(80, 70, 220, 120)),
            position: PhysicalPoint::new(150, 95),
            phase: CursorPhase::Clicking,
            visibility: CursorVisibility::BackgroundPreview,
            ..Default::default()
        };
        let sample = AnimationSample {
            position: occluded_click.position,
            ripple_progress: Some(0.5),
            feedback_progress: 1.0,
            motion_complete: true,
            is_animating: true,
        };
        let mut surface = Surface::from_slice(w, h, &mut buf);
        let drew = render_monitor_overlay(&mut surface, monitor, 1.5, &occluded_click, &sample);
        assert!(
            !drew,
            "Desktop overlay must remain empty during BackgroundPreview"
        );
    }

    #[test]
    fn docked_edge_clamps_inside_monitor_and_never_fakes_inner_click() {
        let monitor = PhysicalRect::new(0, 0, 1920, 1080);
        let state = VirtualCursorState {
            target_bbox: Some(PhysicalRect::new(200, 150, 900, 650)),
            position: PhysicalPoint::new(500, 400),
            phase: CursorPhase::ApiOperating,
            visibility: CursorVisibility::DockedEdge,
            action_label: Some("CDP SetValue".into()),
            ..Default::default()
        };
        let anchor = compute_docked_anchor(&state, monitor, 1.5);
        assert!(monitor.contains(anchor));
        // Docked near top edge of target window, NOT at the interior center (500, 400)
        assert!(anchor.y < 200);
    }
}
