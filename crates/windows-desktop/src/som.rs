//! In-memory sensitive-region black-box redaction, Set-of-Mark (SoM) rendering,
//! image scaling with exact `ImageMapping`, and PNG encoding.
//!
//! ZERO disk persistence: all image buffers stay strictly in RAM.

use acu_core::{
    AcuError, CaptureFrame, ErrorCode, ImageMapping, OcrResult, PhysicalRect, UiElement,
};
use image::codecs::png::PngEncoder;
use image::imageops::{resize, FilterType};
use image::{ColorType, ImageEncoder, Rgba, RgbaImage};

/// Collect physical bounding rectangles of all sensitive elements (e.g. password fields)
/// that MUST be masked with solid black rectangles before encoding or sending to the model.
pub fn collect_sensitive_rects(elements: &[UiElement]) -> Vec<PhysicalRect> {
    elements
        .iter()
        .filter(|e| e.is_password && !e.bounds.is_empty())
        .map(|e| e.bounds)
        .collect()
}

/// Mask every physical rectangle in `sensitive_rects` with opaque solid black (`[0, 0, 0, 255]`)
/// in-place on an RGBA8 image buffer. Returns the number of rectangles that overlapped the image.
pub fn redact_sensitive_rects(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    capture_origin: PhysicalRect,
    sensitive_rects: &[PhysicalRect],
) -> usize {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return 0;
    }
    let mapping = ImageMapping::direct(capture_origin, width, height);
    let mut masked_count = 0usize;

    for &phys_rect in sensitive_rects {
        if phys_rect.is_empty() {
            continue;
        }
        let img_rect = mapping.physical_rect_to_image(phys_rect);
        // Add a 2-pixel safety margin around password fields to avoid border anti-alias leaks.
        let x0 = (img_rect.left - 2).clamp(0, width as i32) as u32;
        let y0 = (img_rect.top - 2).clamp(0, height as i32) as u32;
        let x1 = (img_rect.right + 2).clamp(0, width as i32) as u32;
        let y1 = (img_rect.bottom + 2).clamp(0, height as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        masked_count += 1;
        for y in y0..y1 {
            let row_start = (y as usize * width as usize + x0 as usize) * 4;
            let row_end = (y as usize * width as usize + x1 as usize) * 4;
            for px in rgba[row_start..row_end].as_chunks_mut::<4>().0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
                px[3] = 255;
            }
        }
    }

    masked_count
}

/// Options for producing an in-memory observation PNG from a `CaptureFrame`.
#[derive(Debug, Clone)]
pub struct ObservationImageOptions {
    /// Maximum output image width in pixels (aspect ratio preserved).
    pub max_width: u32,
    /// Optional exact target canvas `(width, height)` for letterboxed output.
    pub letterbox_canvas: Option<(u32, u32)>,
    /// Draw Set-of-Mark numbered bounding boxes onto the output copy.
    pub include_som: bool,
    /// Additional sensitive physical rects to redact (in addition to password `UiElement`s).
    pub extra_sensitive_rects: Vec<PhysicalRect>,
}

impl Default for ObservationImageOptions {
    fn default() -> Self {
        Self {
            max_width: 1280,
            letterbox_canvas: None,
            include_som: true,
            extra_sensitive_rects: Vec::new(),
        }
    }
}

/// Output of rendering an in-memory observation screenshot.
#[derive(Debug, Clone)]
pub struct RenderedObservationImage {
    /// PNG bytes strictly in RAM.
    pub png_bytes: Vec<u8>,
    /// Exact affine mapping between image pixels and virtual desktop physical coordinates.
    pub mapping: ImageMapping,
    /// Count of sensitive/password rectangles masked with solid black.
    pub redacted_regions_count: usize,
}

/// Redact password/sensitive regions, optionally resize/letterbox, optionally draw Set-of-Mark
/// badges for UIA elements & OCR blocks, and encode to PNG strictly in memory.
pub fn render_observation_image(
    frame: &CaptureFrame,
    elements: &[UiElement],
    ocr: Option<&OcrResult>,
    options: &ObservationImageOptions,
) -> Result<RenderedObservationImage, AcuError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(AcuError::new(
            ErrorCode::CaptureProtectedOrBlack,
            "Cannot render zero-dimension capture frame",
        ));
    }

    // 1. Copy pixels and redact all sensitive regions at FULL native resolution BEFORE any scaling!
    let mut working = frame.rgba_pixels.clone();
    let mut sensitive = collect_sensitive_rects(elements);
    sensitive.extend_from_slice(&options.extra_sensitive_rects);
    let redacted_regions_count = redact_sensitive_rects(
        &mut working,
        frame.width,
        frame.height,
        frame.capture_origin,
        &sensitive,
    );

    let src_img = RgbaImage::from_raw(frame.width, frame.height, working).ok_or_else(|| {
        AcuError::new(
            ErrorCode::InternalError,
            "Capture frame RGBA buffer size mismatch",
        )
    })?;

    // 2. Resize / letterbox and compute exact ImageMapping.
    let (mut canvas, mapping) = if let Some((cw, ch)) = options.letterbox_canvas {
        let cw = cw.max(1);
        let ch = ch.max(1);
        let map = ImageMapping::letterboxed(frame.capture_origin, cw, ch);
        let scaled = resize(
            &src_img,
            map.content_width,
            map.content_height,
            FilterType::Triangle,
        );
        let mut out = RgbaImage::from_pixel(cw, ch, Rgba([12, 16, 24, 255]));
        image::imageops::overlay(
            &mut out,
            &scaled,
            map.letterbox_offset_x as i64,
            map.letterbox_offset_y as i64,
        );
        (out, map)
    } else if options.max_width > 0 && frame.width > options.max_width {
        let scale = options.max_width as f64 / frame.width as f64;
        let new_w = options.max_width.max(1);
        let new_h = ((frame.height as f64 * scale).round() as u32).max(1);
        let scaled = resize(&src_img, new_w, new_h, FilterType::Triangle);
        let map = ImageMapping::direct(frame.capture_origin, new_w, new_h);
        (scaled, map)
    } else {
        let map = ImageMapping::direct(frame.capture_origin, frame.width, frame.height);
        (src_img, map)
    };

    // 3. Draw Set-of-Mark annotations if requested (skipping password boxes so nothing reveals them).
    if options.include_som {
        draw_som_annotations(&mut canvas, &mapping, elements, ocr);
    }

    // 4. Encode strictly in memory to PNG.
    let png_bytes = encode_rgba_to_png(canvas.as_raw(), canvas.width(), canvas.height())?;

    Ok(RenderedObservationImage {
        png_bytes,
        mapping,
        redacted_regions_count,
    })
}

/// Encode an RGBA8 buffer to PNG bytes strictly in memory.
pub fn encode_rgba_to_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, AcuError> {
    let mut out = Vec::new();
    let encoder = PngEncoder::new(&mut out);
    encoder
        .write_image(rgba, width, height, ColorType::Rgba8.into())
        .map_err(|e| AcuError::new(ErrorCode::InternalError, format!("PNG encode failed: {e}")))?;
    Ok(out)
}

/// Draw crisp cyan/amber bounding boxes and numbered pill badges (`1`, `2`, ...) onto `img`.
pub fn draw_som_annotations(
    img: &mut RgbaImage,
    mapping: &ImageMapping,
    elements: &[UiElement],
    ocr: Option<&OcrResult>,
) {
    let cyan = Rgba([0, 212, 255, 255]);
    let dark_bg = Rgba([11, 25, 44, 235]);
    let white = Rgba([255, 255, 255, 255]);
    let ocr_amber = Rgba([255, 196, 0, 255]);

    for el in elements {
        if el.is_password || el.offscreen || el.bounds.is_empty() {
            continue;
        }
        let Some(som_id) = el.som_id else {
            continue;
        };
        let r = mapping.physical_rect_to_image(el.bounds);
        if r.width() < 4 || r.height() < 4 {
            continue;
        }
        draw_rect_outline(img, r, 2, cyan);
        draw_badge(
            img,
            r.left,
            r.top,
            &som_id.to_string(),
            dark_bg,
            cyan,
            white,
        );
    }

    if let Some(ocr_res) = ocr {
        for (idx, line) in ocr_res.lines.iter().enumerate() {
            if line.bounds.is_empty() {
                continue;
            }
            let r = mapping.physical_rect_to_image(line.bounds);
            if r.width() < 4 || r.height() < 4 {
                continue;
            }
            draw_rect_outline(img, r, 1, ocr_amber);
            let label = format!("T{}", idx + 1);
            draw_badge(img, r.left, r.top, &label, dark_bg, ocr_amber, white);
        }
    }
}

fn draw_rect_outline(img: &mut RgbaImage, rect: PhysicalRect, thickness: i32, color: Rgba<u8>) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let x0 = rect.left.clamp(0, w.saturating_sub(1));
    let y0 = rect.top.clamp(0, h.saturating_sub(1));
    let x1 = rect.right.clamp(0, w.saturating_sub(1));
    let y1 = rect.bottom.clamp(0, h.saturating_sub(1));
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    for t in 0..thickness {
        let top_y = (y0 + t).min(y1);
        let bot_y = (y1 - t).max(y0);
        for x in x0..=x1 {
            img.put_pixel(x as u32, top_y as u32, color);
            img.put_pixel(x as u32, bot_y as u32, color);
        }
        let left_x = (x0 + t).min(x1);
        let right_x = (x1 - t).max(x0);
        for y in y0..=y1 {
            img.put_pixel(left_x as u32, y as u32, color);
            img.put_pixel(right_x as u32, y as u32, color);
        }
    }
}

fn draw_badge(
    img: &mut RgbaImage,
    x: i32,
    y: i32,
    text: &str,
    bg: Rgba<u8>,
    border: Rgba<u8>,
    fg: Rgba<u8>,
) {
    let char_w = 6i32; // 5px glyph + 1px spacing
    let char_h = 7i32;
    let pad_x = 3i32;
    let pad_y = 2i32;
    let badge_w = (text.len() as i32) * char_w - 1 + pad_x * 2;
    let badge_h = char_h + pad_y * 2;

    let max_x = (img.width() as i32).saturating_sub(badge_w).max(0);
    let max_y = (img.height() as i32).saturating_sub(badge_h).max(0);
    let bx = x.clamp(0, max_x);
    let by = (y - badge_h).max(0).clamp(0, max_y);

    // Fill background
    for py in by..(by + badge_h).min(img.height() as i32) {
        for px in bx..(bx + badge_w).min(img.width() as i32) {
            let is_border =
                px == bx || px == bx + badge_w - 1 || py == by || py == by + badge_h - 1;
            img.put_pixel(px as u32, py as u32, if is_border { border } else { bg });
        }
    }

    // Draw crisp 5x7 glyphs
    let mut cx = bx + pad_x;
    let cy = by + pad_y;
    for ch in text.chars() {
        let glyph = glyph_5x7(ch);
        for (row_idx, &row_bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if (row_bits >> (4 - col)) & 1 != 0 {
                    let px = cx + col;
                    let py = cy + row_idx as i32;
                    if px >= 0 && py >= 0 && (px as u32) < img.width() && (py as u32) < img.height()
                    {
                        img.put_pixel(px as u32, py as u32, fg);
                    }
                }
            }
        }
        cx += char_w;
    }
}

/// Minimal embedded 5x7 bitmap glyphs for SoM numbers & OCR tags (`0-9`, `T`, `#`).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'T' | 't' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acu_core::{CaptureMethod, ElementSource, UiRole};

    fn dummy_frame(w: u32, h: u32, origin: PhysicalRect) -> CaptureFrame {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for px in rgba.as_chunks_mut::<4>().0 {
            px[0] = 220;
            px[1] = 230;
            px[2] = 240;
            px[3] = 255;
        }
        CaptureFrame {
            width: w,
            height: h,
            rgba_pixels: rgba,
            capture_origin: origin,
            frame_hash_sha256: [1u8; 32],
            used_overlay_hide_fallback: false,
            capture_method: CaptureMethod::PrintWindowRenderFullContent,
        }
    }

    #[test]
    fn sensitive_password_regions_are_solid_black_masked() {
        let origin = PhysicalRect::new(100, 200, 500, 500);
        let frame = dummy_frame(400, 300, origin);
        let pwd = UiElement {
            element_id: "uia_pwd".into(),
            som_id: None,
            source: ElementSource::Uia,
            role: UiRole::Edit,
            name: "Password".into(),
            automation_id: Some("107".into()),
            class_name: Some("Edit".into()),
            uia_runtime_id: None,
            cdp_backend_node_id: None,
            bounds: PhysicalRect::new(150, 250, 250, 280),
            enabled: true,
            offscreen: false,
            is_password: true,
            value_preview: None,
            state_flags: vec![],
            supported_patterns: vec![],
        };

        let rendered = render_observation_image(
            &frame,
            &[pwd],
            None,
            &ObservationImageOptions {
                max_width: 400,
                letterbox_canvas: None,
                include_som: true,
                extra_sensitive_rects: vec![],
            },
        )
        .expect("render should succeed");

        assert_eq!(rendered.redacted_regions_count, 1);
        let decoded = image::load_from_memory(&rendered.png_bytes)
            .expect("valid PNG")
            .to_rgba8();
        // Inside password box (image local x=50..150, y=50..80) must be solid black
        assert_eq!(decoded.get_pixel(100, 65), &Rgba([0, 0, 0, 255]));
        // Outside password box remains light gray
        assert_eq!(decoded.get_pixel(10, 10), &Rgba([220, 230, 240, 255]));
    }

    #[test]
    fn som_renders_badges_and_preserves_mapping() {
        let origin = PhysicalRect::new(-1000, 0, -200, 600);
        let frame = dummy_frame(800, 600, origin);
        let btn = UiElement {
            element_id: "uia_1".into(),
            som_id: Some(1),
            source: ElementSource::Uia,
            role: UiRole::Button,
            name: "Apply".into(),
            automation_id: Some("102".into()),
            class_name: Some("Button".into()),
            uia_runtime_id: None,
            cdp_backend_node_id: None,
            bounds: PhysicalRect::new(-900, 100, -700, 160),
            enabled: true,
            offscreen: false,
            is_password: false,
            value_preview: None,
            state_flags: vec![],
            supported_patterns: vec![],
        };

        let rendered = render_observation_image(
            &frame,
            &[btn],
            None,
            &ObservationImageOptions {
                max_width: 400,
                letterbox_canvas: None,
                include_som: true,
                extra_sensitive_rects: vec![],
            },
        )
        .expect("SoM render should succeed");

        assert_eq!(rendered.mapping.image_width, 400);
        assert_eq!(rendered.mapping.image_height, 300);
        let decoded = image::load_from_memory(&rendered.png_bytes)
            .expect("valid PNG")
            .to_rgba8();
        // Top border of SoM box at scaled x = (-900 - -1000)/2 = 50, y = 100/2 = 50 should be cyan
        assert_eq!(decoded.get_pixel(60, 50), &Rgba([0, 212, 255, 255]));
    }
}
