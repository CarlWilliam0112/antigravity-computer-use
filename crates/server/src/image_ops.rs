//! In-memory screenshot processing:
//! - Password / sensitive region opaque black-box redaction
//! - Set-of-Mark (`SoM`) bounding boxes and numbered badges (embedded 5x7 pixel font)
//! - Aspect-preserving downscaling with exact `ImageMapping`
//! - BGRA32 thumbnail generation for the occluded `"后台"` (`BackgroundPreview`) window
//!
//! Zero disk I/O is performed anywhere in this module.

use acu_core::{
    CaptureFrame, ElementSource, ImageMapping, PhysicalPoint, PhysicalRect, PreviewSnapshot,
    UiElement, UiRole,
};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use image::{imageops::FilterType, ImageBuffer, ImageFormat, Rgba};
use std::collections::HashSet;
use std::io::Cursor;

pub struct ProcessedScreenshot {
    pub png_base64: String,
    pub image_mapping: ImageMapping,
    pub redacted_regions_count: usize,
    pub som_count: usize,
}

/// Process a raw `CaptureFrame` purely in memory:
/// 1. Redact every `is_password == true` element rectangle with opaque black boxes.
/// 2. Optionally crop to `crop_rect` (clamped to `frame.capture_origin`) for high-res zoom.
/// 3. Optionally downscale to `max_image_width` preserving aspect ratio.
/// 4. Optionally draw Set-of-Mark numeric tags on interactive non-password UIA/CDP (cyan)
///    and OCR text (amber) elements (and populate `som_id` on `elements`).
/// 5. Encode directly to PNG in RAM and base64-encode for MCP `Content::image`.
pub fn process_observation_screenshot(
    frame: &CaptureFrame,
    elements: &mut [UiElement],
    include_som: bool,
    max_image_width: u32,
    crop_rect: Option<PhysicalRect>,
) -> anyhow::Result<ProcessedScreenshot> {
    let clamped_max_w = max_image_width.clamp(320, 1920);
    let mut img = rgba_buffer_from_frame(frame)?;

    let full_mapping = ImageMapping::direct(frame.capture_origin, frame.width, frame.height);

    // Step 1: Mandatory password redaction BEFORE any cropping, downscaling, or SoM drawing.
    let mut redacted_regions_count = 0usize;
    for el in elements.iter() {
        if el.is_password && !el.bounds.is_empty() {
            let img_rect = full_mapping.physical_rect_to_image(el.bounds);
            fill_rect(&mut img, img_rect, Rgba([0, 0, 0, 255]));
            stroke_rect(&mut img, img_rect, 1, Rgba([64, 64, 64, 255]));
            redacted_regions_count += 1;
        }
    }

    // Step 1.5: Optional localized high-resolution zoom crop.
    let mut effective_origin = frame.capture_origin;
    if let Some(req_crop) = crop_rect {
        if let Some(phys_crop) = req_crop.intersect(&frame.capture_origin) {
            let img_crop = full_mapping.physical_rect_to_image(phys_crop);
            let cx = img_crop.left.clamp(0, img.width().saturating_sub(1) as i32) as u32;
            let cy = img_crop.top.clamp(0, img.height().saturating_sub(1) as i32) as u32;
            let cw = (img_crop.width().max(0) as u32).min(img.width().saturating_sub(cx));
            let ch = (img_crop.height().max(0) as u32).min(img.height().saturating_sub(cy));
            if cw >= 16 && ch >= 16 {
                img = image::imageops::crop_imm(&img, cx, cy, cw, ch).to_image();
                effective_origin = phys_crop;
            }
        }
    }

    // Step 2: Optional aspect-preserving downscale (or keep crisp native crop size).
    let src_w = img.width().max(1);
    let src_h = img.height().max(1);
    let (out_w, out_h) = if src_w > clamped_max_w {
        let ratio = clamped_max_w as f64 / src_w as f64;
        let nh = ((src_h as f64 * ratio).round() as u32).max(1);
        (clamped_max_w, nh)
    } else {
        (src_w, src_h)
    };

    if out_w != img.width() || out_h != img.height() {
        img = image::imageops::resize(&img, out_w, out_h, FilterType::Triangle);
    }

    let image_mapping = ImageMapping::direct(effective_origin, out_w, out_h);

    // Step 3: Optional Set-of-Mark annotation (never tags password fields; never collides with
    // pre-assigned IDs from UIA/CDP; supports OCR text elements with distinct amber badges;
    // skips passive non-interactive UIA Window/Text/ScrollBar/Pane labels).
    let mut som_count = 0usize;
    if include_som {
        let mut used_ids: HashSet<u32> = HashSet::new();
        let mut next_id: u32 = elements.iter().filter_map(|e| e.som_id).max().unwrap_or(0) + 1;

        for el in elements.iter_mut() {
            if el.is_password || el.offscreen || el.bounds.is_empty() {
                el.som_id = None;
                continue;
            }
            if el.bounds.intersect(&effective_origin).is_none() {
                continue;
            }
            let is_ocr = el.source == ElementSource::Ocr;
            if !is_ocr
                && el.som_id.is_none()
                && el.supported_patterns.is_empty()
                && matches!(
                    el.role,
                    UiRole::Window | UiRole::Text | UiRole::ScrollBar | UiRole::Pane
                )
            {
                continue;
            }

            let som_id = match el.som_id {
                Some(existing) if existing > 0 && used_ids.insert(existing) => existing,
                _ => {
                    while used_ids.contains(&next_id) {
                        next_id += 1;
                    }
                    let assigned = next_id;
                    used_ids.insert(assigned);
                    next_id += 1;
                    assigned
                }
            };
            el.som_id = Some(som_id);

            let rect = image_mapping.physical_rect_to_image(el.bounds);
            if rect.width() >= 4 && rect.height() >= 4 {
                let border_color = if is_ocr {
                    Rgba([245, 158, 11, 255]) // warm amber for OCR SoM targets
                } else {
                    Rgba([0, 212, 255, 255]) // cyan for UIA/CDP targets
                };
                stroke_rect(&mut img, rect, 2, border_color);
                draw_som_badge(&mut img, rect.left, rect.top, som_id);
                som_count += 1;
            }
        }
    }

    // Step 4: Encode directly to PNG in RAM.
    let mut png_bytes = Vec::with_capacity(32 * 1024);
    img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;
    let png_base64 = BASE64_STANDARD.encode(&png_bytes);

    Ok(ProcessedScreenshot {
        png_base64,
        image_mapping,
        redacted_regions_count,
        som_count,
    })
}

/// Build an in-memory BGRA32 thumbnail `PreviewSnapshot` for the non-activating `"后台"`
/// occlusion preview window, with password regions redacted and target highlight/cursor mapped.
pub fn build_preview_snapshot(
    frame: &CaptureFrame,
    elements: &[UiElement],
    target_bbox: Option<PhysicalRect>,
    cursor_physical: PhysicalPoint,
    label: Option<String>,
) -> anyhow::Result<PreviewSnapshot> {
    let mut img = rgba_buffer_from_frame(frame)?;
    let full_mapping = ImageMapping::direct(frame.capture_origin, frame.width, frame.height);

    // Always redact password fields in background preview thumbnails too.
    for el in elements {
        if el.is_password && !el.bounds.is_empty() {
            let r = full_mapping.physical_rect_to_image(el.bounds);
            fill_rect(&mut img, r, Rgba([0, 0, 0, 255]));
        }
    }

    const MAX_W: u32 = 360;
    const MAX_H: u32 = 240;
    let src_w = img.width().max(1) as f64;
    let src_h = img.height().max(1) as f64;
    let scale = (MAX_W as f64 / src_w).min(MAX_H as f64 / src_h).min(1.0);
    let dst_w = ((src_w * scale).round() as u32).clamp(1, MAX_W);
    let dst_h = ((src_h * scale).round() as u32).clamp(1, MAX_H);

    if dst_w != img.width() || dst_h != img.height() {
        img = image::imageops::resize(&img, dst_w, dst_h, FilterType::Triangle);
    }

    let thumb_mapping = ImageMapping::direct(frame.capture_origin, dst_w, dst_h);
    let highlight_in_preview = target_bbox.map(|b| thumb_mapping.physical_rect_to_image(b));
    let (cx, cy) = thumb_mapping.physical_to_image(cursor_physical);
    let cursor_in_preview = PhysicalPoint::new(
        (cx.round() as i32).clamp(0, dst_w.saturating_sub(1) as i32),
        (cy.round() as i32).clamp(0, dst_h.saturating_sub(1) as i32),
    );

    // Convert RGBA8 -> BGRA8 for Win32 DIB / UpdateLayeredWindow
    let raw_rgba = img.into_raw();
    let mut bgra_pixels = Vec::with_capacity(raw_rgba.len());
    for px in raw_rgba.as_chunks::<4>().0 {
        bgra_pixels.push(px[2]); // B
        bgra_pixels.push(px[1]); // G
        bgra_pixels.push(px[0]); // R
        bgra_pixels.push(px[3]); // A
    }

    Ok(PreviewSnapshot {
        width: dst_w,
        height: dst_h,
        bgra_pixels,
        highlight_in_preview,
        cursor_in_preview,
        label,
    })
}

fn rgba_buffer_from_frame(frame: &CaptureFrame) -> anyhow::Result<ImageBuffer<Rgba<u8>, Vec<u8>>> {
    let expected = (frame.width as usize)
        .saturating_mul(frame.height as usize)
        .saturating_mul(4);
    if frame.width == 0 || frame.height == 0 || frame.rgba_pixels.len() < expected {
        anyhow::bail!(
            "Invalid CaptureFrame dimensions {}x{} (buffer len {})",
            frame.width,
            frame.height,
            frame.rgba_pixels.len()
        );
    }
    ImageBuffer::from_raw(
        frame.width,
        frame.height,
        frame.rgba_pixels[..expected].to_vec(),
    )
    .ok_or_else(|| anyhow::anyhow!("Failed to construct RGBA ImageBuffer from CaptureFrame"))
}

fn fill_rect(img: &mut ImageBuffer<Rgba<u8>, Vec<u8>>, rect: PhysicalRect, color: Rgba<u8>) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let x0 = rect.left.clamp(0, w);
    let x1 = rect.right.clamp(0, w);
    let y0 = rect.top.clamp(0, h);
    let y1 = rect.bottom.clamp(0, h);
    for y in y0..y1 {
        for x in x0..x1 {
            img.put_pixel(x as u32, y as u32, color);
        }
    }
}

fn stroke_rect(
    img: &mut ImageBuffer<Rgba<u8>, Vec<u8>>,
    rect: PhysicalRect,
    thickness: i32,
    color: Rgba<u8>,
) {
    let t = thickness.max(1);
    fill_rect(
        img,
        PhysicalRect::new(rect.left, rect.top, rect.right, rect.top + t),
        color,
    );
    fill_rect(
        img,
        PhysicalRect::new(rect.left, rect.bottom - t, rect.right, rect.bottom),
        color,
    );
    fill_rect(
        img,
        PhysicalRect::new(rect.left, rect.top, rect.left + t, rect.bottom),
        color,
    );
    fill_rect(
        img,
        PhysicalRect::new(rect.right - t, rect.top, rect.right, rect.bottom),
        color,
    );
}

fn draw_som_badge(img: &mut ImageBuffer<Rgba<u8>, Vec<u8>>, x: i32, y: i32, id: u32) {
    let text = id.to_string();
    let pad_x = 3i32;
    let pad_y = 2i32;
    let glyph_w = 5i32;
    let glyph_h = 7i32;
    let spacing = 1i32;

    let badge_w = pad_x * 2 + (text.len() as i32) * (glyph_w + spacing) - spacing;
    let badge_h = pad_y * 2 + glyph_h;

    let bx = x.clamp(0, (img.width() as i32 - badge_w).max(0));
    let by = (y - badge_h)
        .max(0)
        .min((img.height() as i32 - badge_h).max(0));

    let bg = Rgba([11, 25, 44, 240]);
    let border = Rgba([0, 212, 255, 255]);
    let fg = Rgba([255, 255, 255, 255]);

    fill_rect(img, PhysicalRect::from_xywh(bx, by, badge_w, badge_h), bg);
    stroke_rect(
        img,
        PhysicalRect::from_xywh(bx, by, badge_w, badge_h),
        1,
        border,
    );

    let mut cursor_x = bx + pad_x;
    for ch in text.chars() {
        if let Some(rows) = digit_glyph_5x7(ch) {
            for (ry, &row_bits) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if (row_bits >> (4 - rx)) & 1 == 1 {
                        let px = cursor_x + rx;
                        let py = by + pad_y + ry as i32;
                        if px >= 0 && py >= 0 && px < img.width() as i32 && py < img.height() as i32
                        {
                            img.put_pixel(px as u32, py as u32, fg);
                        }
                    }
                }
            }
        }
        cursor_x += glyph_w + spacing;
    }
}

fn digit_glyph_5x7(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use acu_core::{CaptureMethod, ElementSource, UiPattern, UiRole};

    #[test]
    fn redacts_password_region_and_draws_som_without_tagging_password() {
        let w = 200u32;
        let h = 100u32;
        // Solid bright white capture
        let rgba_pixels = vec![255u8; (w * h * 4) as usize];
        let frame = CaptureFrame {
            width: w,
            height: h,
            rgba_pixels,
            capture_origin: PhysicalRect::new(100, 100, 300, 200),
            frame_hash_sha256: [1u8; 32],
            used_overlay_hide_fallback: false,
            capture_method: CaptureMethod::PrintWindowRenderFullContent,
        };

        let mut elements = vec![
            UiElement {
                element_id: "uia_edit".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Edit,
                name: "Input".into(),
                automation_id: None,
                class_name: Some("Edit".into()),
                uia_runtime_id: None,
                cdp_backend_node_id: None,
                bounds: PhysicalRect::new(110, 110, 190, 140),
                enabled: true,
                offscreen: false,
                is_password: false,
                value_preview: Some("abc".into()),
                state_flags: vec![],
                supported_patterns: vec![UiPattern::Value],
            },
            UiElement {
                element_id: "uia_pwd".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Edit,
                name: "Password".into(),
                automation_id: None,
                class_name: Some("Edit".into()),
                uia_runtime_id: None,
                cdp_backend_node_id: None,
                bounds: PhysicalRect::new(110, 150, 190, 180),
                enabled: true,
                offscreen: false,
                is_password: true,
                value_preview: None,
                state_flags: vec![],
                supported_patterns: vec![],
            },
        ];

        let processed =
            process_observation_screenshot(&frame, &mut elements, true, 1280, None).unwrap();
        assert_eq!(processed.redacted_regions_count, 1);
        assert_eq!(processed.som_count, 1);
        assert_eq!(elements[0].som_id, Some(1));
        assert_eq!(elements[1].som_id, None);

        let raw = BASE64_STANDARD.decode(&processed.png_base64).unwrap();
        let img = image::load_from_memory_with_format(&raw, ImageFormat::Png)
            .unwrap()
            .to_rgba8();
        // Interior pixel of password field (local x=50, y=65) must be solid black
        assert_eq!(*img.get_pixel(50, 65), Rgba([0, 0, 0, 255]));
    }

    #[test]
    fn som_ids_are_strictly_unique_with_preassigned_interactive_and_static_labels() {
        let w = 240u32;
        let h = 140u32;
        let frame = CaptureFrame {
            width: w,
            height: h,
            rgba_pixels: vec![200u8; (w * h * 4) as usize],
            capture_origin: PhysicalRect::new(0, 0, w as i32, h as i32),
            frame_hash_sha256: [2u8; 32],
            used_overlay_hide_fallback: false,
            capture_method: CaptureMethod::PrintWindowRenderFullContent,
        };

        let make_el =
            |id: &str, role: UiRole, som_id: Option<u32>, patterns: Vec<UiPattern>, y: i32| {
                UiElement {
                    element_id: id.into(),
                    som_id,
                    source: ElementSource::Uia,
                    role,
                    name: id.into(),
                    automation_id: None,
                    class_name: None,
                    uia_runtime_id: None,
                    cdp_backend_node_id: None,
                    bounds: PhysicalRect::from_xywh(10, y, 80, 20),
                    enabled: true,
                    offscreen: false,
                    is_password: false,
                    value_preview: None,
                    state_flags: vec![],
                    supported_patterns: patterns,
                }
            };

        // Mirrors real UIA output: interactive controls have pre-assigned som_id 1 & 2,
        // interleaved with static Text label (som_id: None) and custom canvas (som_id: None).
        let mut elements = vec![
            make_el("win", UiRole::Window, None, vec![], 0),
            make_el("edit_1", UiRole::Edit, Some(1), vec![UiPattern::Value], 10),
            make_el("static_lbl", UiRole::Text, None, vec![], 35),
            make_el(
                "btn_apply",
                UiRole::Button,
                Some(2),
                vec![UiPattern::Invoke],
                60,
            ),
            make_el("canvas", UiRole::Custom, None, vec![], 90),
        ];

        let processed =
            process_observation_screenshot(&frame, &mut elements, true, 1280, None).unwrap();
        assert_eq!(processed.som_count, 3);
        assert_eq!(elements[0].som_id, None); // passive Window skipped
        assert_eq!(elements[1].som_id, Some(1)); // preserved pre-assigned 1
        assert_eq!(elements[2].som_id, None); // passive Text skipped
        assert_eq!(elements[3].som_id, Some(2)); // preserved pre-assigned 2 (no collision!)
        assert_eq!(elements[4].som_id, Some(3)); // assigned next free ID 3

        let assigned: Vec<u32> = elements.iter().filter_map(|e| e.som_id).collect();
        let unique: HashSet<u32> = assigned.iter().copied().collect();
        assert_eq!(assigned.len(), unique.len(), "SoM IDs must never collide");
    }

    #[test]
    fn crop_rect_and_ocr_som_preserve_mapping_and_password_redaction() {
        let w = 400u32;
        let h = 300u32;
        let frame = CaptureFrame {
            width: w,
            height: h,
            rgba_pixels: vec![220u8; (w * h * 4) as usize],
            capture_origin: PhysicalRect::new(100, 200, 500, 500),
            frame_hash_sha256: [3u8; 32],
            used_overlay_hide_fallback: false,
            capture_method: CaptureMethod::PrintWindowRenderFullContent,
        };
        let mut elements = vec![
            UiElement {
                element_id: "ocr_0".into(),
                som_id: None,
                source: ElementSource::Ocr,
                role: UiRole::Text,
                name: "Create repository".into(),
                automation_id: None,
                class_name: Some("OcrLine".into()),
                uia_runtime_id: None,
                cdp_backend_node_id: None,
                bounds: PhysicalRect::new(220, 260, 340, 290),
                enabled: true,
                offscreen: false,
                is_password: false,
                value_preview: None,
                state_flags: vec!["ocr_som".into()],
                supported_patterns: vec![],
            },
            UiElement {
                element_id: "uia_pwd".into(),
                som_id: None,
                source: ElementSource::Uia,
                role: UiRole::Edit,
                name: "Password".into(),
                automation_id: None,
                class_name: None,
                uia_runtime_id: None,
                cdp_backend_node_id: None,
                bounds: PhysicalRect::new(220, 310, 340, 340),
                enabled: true,
                offscreen: false,
                is_password: true,
                value_preview: None,
                state_flags: vec![],
                supported_patterns: vec![],
            },
        ];

        let crop = PhysicalRect::new(200, 240, 400, 380);
        let processed =
            process_observation_screenshot(&frame, &mut elements, true, 1280, Some(crop)).unwrap();
        assert_eq!(processed.image_mapping.capture_origin, crop);
        assert_eq!(processed.image_mapping.image_width, 200);
        assert_eq!(processed.image_mapping.image_height, 140);
        assert_eq!(processed.redacted_regions_count, 1);
        assert_eq!(processed.som_count, 1);
        assert_eq!(elements[0].som_id, Some(1));
        assert_eq!(elements[1].som_id, None);

        let mapped = processed
            .image_mapping
            .image_to_physical_checked(80.0, 35.0)
            .unwrap();
        assert_eq!(mapped, PhysicalPoint::new(280, 275));
    }
}
