use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Standard Windows baseline DPI (100% scale).
pub const STANDARD_DPI: u32 = 96;

/// A point in virtual desktop physical pixels (Per-Monitor DPI V2).
/// Coordinates MAY be negative on secondary monitors positioned left of or above the primary monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
pub struct PhysicalPoint {
    pub x: i32,
    pub y: i32,
}

impl PhysicalPoint {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    /// Manhattan distance between two physical points.
    pub fn manhattan_distance(self, other: Self) -> i64 {
        (self.x as i64 - other.x as i64).abs() + (self.y as i64 - other.y as i64).abs()
    }

    /// Chebyshev (L-infinity / max-axis) distance in physical pixels.
    pub fn chebyshev_distance(self, other: Self) -> i64 {
        (self.x as i64 - other.x as i64)
            .abs()
            .max((self.y as i64 - other.y as i64).abs())
    }

    /// Euclidean distance in physical pixels.
    pub fn euclidean_distance(self, other: Self) -> f64 {
        let dx = (self.x as f64) - (other.x as f64);
        let dy = (self.y as f64) - (other.y as f64);
        (dx * dx + dy * dy).sqrt()
    }
}

/// An axis-aligned rectangle in virtual desktop physical pixels `[left, right) x [top, bottom)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
pub struct PhysicalRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PhysicalRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn from_xywh(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x.saturating_add(width),
            bottom: y.saturating_add(height),
        }
    }

    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    pub fn center(&self) -> PhysicalPoint {
        PhysicalPoint {
            x: self.left + self.width() / 2,
            y: self.top + self.height() / 2,
        }
    }

    pub fn contains(&self, pt: PhysicalPoint) -> bool {
        pt.x >= self.left && pt.x < self.right && pt.y >= self.top && pt.y < self.bottom
    }

    pub fn intersect(&self, other: &PhysicalRect) -> Option<PhysicalRect> {
        let r = PhysicalRect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        if r.is_empty() {
            None
        } else {
            Some(r)
        }
    }

    pub fn area(&self) -> i64 {
        (self.width() as i64) * (self.height() as i64)
    }
}

/// Physical monitor descriptor in virtual desktop coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MonitorInfo {
    pub monitor_id: String,
    pub is_primary: bool,
    /// Full physical bounds in virtual desktop pixels (may have negative left/top).
    pub bounds: PhysicalRect,
    /// Work area excluding taskbar in physical pixels.
    pub work_area: PhysicalRect,
    /// Raw DPI (96 = 100%, 120 = 125%, 144 = 150%, 192 = 200%).
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub scale_factor: f64,
}

impl MonitorInfo {
    /// Convert a monitor-relative logical point (96-DPI units) into virtual desktop physical pixels.
    pub fn logical_to_physical(&self, logical_x: f64, logical_y: f64) -> PhysicalPoint {
        let sx = (self.dpi_x.max(1) as f64) / (STANDARD_DPI as f64);
        let sy = (self.dpi_y.max(1) as f64) / (STANDARD_DPI as f64);
        PhysicalPoint {
            x: self.bounds.left + (logical_x * sx).round() as i32,
            y: self.bounds.top + (logical_y * sy).round() as i32,
        }
    }

    /// Convert a virtual desktop physical point into monitor-relative logical coordinates (96-DPI units).
    pub fn physical_to_logical(&self, pt: PhysicalPoint) -> (f64, f64) {
        let sx = (self.dpi_x.max(1) as f64) / (STANDARD_DPI as f64);
        let sy = (self.dpi_y.max(1) as f64) / (STANDARD_DPI as f64);
        (
            (pt.x - self.bounds.left) as f64 / sx,
            (pt.y - self.bounds.top) as f64 / sy,
        )
    }
}

/// Complete affine mapping between a captured/resized/letterboxed image and
/// virtual desktop physical coordinates.
///
/// Supports:
/// - Arbitrary crop origin (`capture_origin`, including negative secondary monitor coords)
/// - Uniform or non-uniform scaling (`content_width`, `content_height`)
/// - Optional letterbox padding (`letterbox_offset_x`, `letterbox_offset_y`)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImageMapping {
    /// Virtual desktop physical rectangle represented by the active image content.
    pub capture_origin: PhysicalRect,
    /// Total encoded image width (including any letterbox padding).
    pub image_width: u32,
    /// Total encoded image height (including any letterbox padding).
    pub image_height: u32,
    /// Horizontal offset (in image pixels) where the captured content begins.
    pub letterbox_offset_x: u32,
    /// Vertical offset (in image pixels) where the captured content begins.
    pub letterbox_offset_y: u32,
    /// Width (in image pixels) of the active captured content inside the image.
    pub content_width: u32,
    /// Height (in image pixels) of the active captured content inside the image.
    pub content_height: u32,
}

impl ImageMapping {
    /// Direct mapping without letterbox padding.
    pub fn direct(capture_origin: PhysicalRect, image_width: u32, image_height: u32) -> Self {
        Self {
            capture_origin,
            image_width,
            image_height,
            letterbox_offset_x: 0,
            letterbox_offset_y: 0,
            content_width: image_width,
            content_height: image_height,
        }
    }

    /// Aspect-preserving fit inside a target canvas `(canvas_width, canvas_height)` with centered letterboxing.
    pub fn letterboxed(
        capture_origin: PhysicalRect,
        canvas_width: u32,
        canvas_height: u32,
    ) -> Self {
        let src_w = capture_origin.width().max(1) as f64;
        let src_h = capture_origin.height().max(1) as f64;
        let dst_w = canvas_width.max(1) as f64;
        let dst_h = canvas_height.max(1) as f64;

        let scale = (dst_w / src_w).min(dst_h / src_h);
        let content_w = ((src_w * scale).round() as u32).clamp(1, canvas_width.max(1));
        let content_h = ((src_h * scale).round() as u32).clamp(1, canvas_height.max(1));
        let off_x = (canvas_width.saturating_sub(content_w)) / 2;
        let off_y = (canvas_height.saturating_sub(content_h)) / 2;

        Self {
            capture_origin,
            image_width: canvas_width,
            image_height: canvas_height,
            letterbox_offset_x: off_x,
            letterbox_offset_y: off_y,
            content_width: content_w,
            content_height: content_h,
        }
    }

    /// Map an image-local pixel `(sx, sy)` to virtual desktop physical coordinates.
    /// Returns `None` if `(sx, sy)` falls outside the active content area (e.g. inside letterbox bars).
    pub fn image_to_physical_checked(&self, sx: f64, sy: f64) -> Option<PhysicalPoint> {
        let rel_x = sx - self.letterbox_offset_x as f64;
        let rel_y = sy - self.letterbox_offset_y as f64;
        let cw = self.content_width.max(1) as f64;
        let ch = self.content_height.max(1) as f64;
        if rel_x < -0.5 || rel_y < -0.5 || rel_x > cw + 0.5 || rel_y > ch + 0.5 {
            return None;
        }
        let clamped_x = rel_x.clamp(0.0, cw);
        let clamped_y = rel_y.clamp(0.0, ch);
        let scale_x = self.capture_origin.width() as f64 / cw;
        let scale_y = self.capture_origin.height() as f64 / ch;
        Some(PhysicalPoint {
            x: self.capture_origin.left + (clamped_x * scale_x).round() as i32,
            y: self.capture_origin.top + (clamped_y * scale_y).round() as i32,
        })
    }

    /// Map an image-local pixel `(sx, sy)` to virtual desktop physical coordinates (clamping to content bounds).
    pub fn image_to_physical(&self, sx: f64, sy: f64) -> PhysicalPoint {
        let cw = self.content_width.max(1) as f64;
        let ch = self.content_height.max(1) as f64;
        let rel_x = (sx - self.letterbox_offset_x as f64).clamp(0.0, cw);
        let rel_y = (sy - self.letterbox_offset_y as f64).clamp(0.0, ch);
        let scale_x = self.capture_origin.width() as f64 / cw;
        let scale_y = self.capture_origin.height() as f64 / ch;
        PhysicalPoint {
            x: self.capture_origin.left + (rel_x * scale_x).round() as i32,
            y: self.capture_origin.top + (rel_y * scale_y).round() as i32,
        }
    }

    /// Map a virtual desktop physical point into image-local pixel coordinates.
    pub fn physical_to_image(&self, pt: PhysicalPoint) -> (f64, f64) {
        let cw = self.content_width.max(1) as f64;
        let ch = self.content_height.max(1) as f64;
        let orig_w = self.capture_origin.width().max(1) as f64;
        let orig_h = self.capture_origin.height().max(1) as f64;
        let sx =
            self.letterbox_offset_x as f64 + (pt.x - self.capture_origin.left) as f64 * cw / orig_w;
        let sy =
            self.letterbox_offset_y as f64 + (pt.y - self.capture_origin.top) as f64 * ch / orig_h;
        (sx, sy)
    }

    /// Map a virtual desktop physical rectangle into image-local pixel bounds.
    pub fn physical_rect_to_image(&self, rect: PhysicalRect) -> PhysicalRect {
        let (x1, y1) = self.physical_to_image(PhysicalPoint::new(rect.left, rect.top));
        let (x2, y2) = self.physical_to_image(PhysicalPoint::new(rect.right, rect.bottom));
        PhysicalRect::new(
            x1.round() as i32,
            y1.round() as i32,
            x2.round() as i32,
            y2.round() as i32,
        )
    }
}

/// Convenience helper: convert screenshot-local pixel `(sx, sy)` without letterboxing to virtual desktop physical coords.
pub fn image_to_physical(
    sx: f64,
    sy: f64,
    capture_origin: PhysicalRect,
    image_width: u32,
    image_height: u32,
) -> PhysicalPoint {
    ImageMapping::direct(capture_origin, image_width, image_height).image_to_physical(sx, sy)
}

/// Convenience helper: convert virtual desktop physical coords to screenshot-local pixel without letterboxing.
pub fn physical_to_image(
    pt: PhysicalPoint,
    capture_origin: PhysicalRect,
    image_width: u32,
    image_height: u32,
) -> (f64, f64) {
    ImageMapping::direct(capture_origin, image_width, image_height).physical_to_image(pt)
}

/// Find the monitor containing a physical point (falls back to nearest monitor if slightly outside).
pub fn find_monitor_for_point(monitors: &[MonitorInfo], pt: PhysicalPoint) -> Option<&MonitorInfo> {
    if let Some(m) = monitors.iter().find(|m| m.bounds.contains(pt)) {
        return Some(m);
    }
    monitors.iter().min_by_key(|m| {
        let cx = pt.x.clamp(m.bounds.left, m.bounds.right.saturating_sub(1));
        let cy = pt.y.clamp(m.bounds.top, m.bounds.bottom.saturating_sub(1));
        pt.manhattan_distance(PhysicalPoint::new(cx, cy))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_multi_dpi_and_negative_secondary_monitors_within_2px() {
        let dpis = [96u32, 120, 144, 192]; // 100%, 125%, 150%, 200%
        let origins = [
            PhysicalRect::new(0, 0, 2560, 1600),      // Primary 150%
            PhysicalRect::new(-1920, 0, 0, 1080),     // Left secondary monitor (negative X)
            PhysicalRect::new(-2560, -1440, 0, 0),    // Top-left secondary (negative X & Y)
            PhysicalRect::new(2560, -320, 4480, 760), // Right offset secondary (mixed)
        ];

        for &dpi in &dpis {
            for &origin in &origins {
                let monitor = MonitorInfo {
                    monitor_id: format!("mon_{}_{}", origin.left, dpi),
                    is_primary: origin.left == 0 && origin.top == 0,
                    bounds: origin,
                    work_area: origin,
                    dpi_x: dpi,
                    dpi_y: dpi,
                    scale_factor: dpi as f64 / STANDARD_DPI as f64,
                };

                // Test logical <-> physical round trip across interior grid
                for gx in [0.0, 0.17, 0.5, 0.83, 0.99] {
                    for gy in [0.0, 0.21, 0.5, 0.77, 0.99] {
                        let pt = PhysicalPoint::new(
                            origin.left + ((origin.width() as f64) * gx) as i32,
                            origin.top + ((origin.height() as f64) * gy) as i32,
                        );
                        let (lx, ly) = monitor.physical_to_logical(pt);
                        let back = monitor.logical_to_physical(lx, ly);
                        assert!(
                            pt.chebyshev_distance(back) <= 1,
                            "DPI {dpi} round-trip exceeded 1px: {pt:?} -> ({lx},{ly}) -> {back:?}"
                        );
                    }
                }

                // Test direct downscaled capture + letterboxed capture round trips <= 2 physical px
                let direct = ImageMapping::direct(origin, 1280, 800);
                let letterbox = ImageMapping::letterboxed(origin, 1280, 1024);

                for mapping in [direct, letterbox] {
                    for gx in [0.05, 0.25, 0.5, 0.75, 0.95] {
                        for gy in [0.05, 0.25, 0.5, 0.75, 0.95] {
                            let pt = PhysicalPoint::new(
                                origin.left + ((origin.width() as f64) * gx) as i32,
                                origin.top + ((origin.height() as f64) * gy) as i32,
                            );
                            let (sx, sy) = mapping.physical_to_image(pt);
                            // Simulate integer pixel quantization from a model returning integer image coords
                            let back = mapping
                                .image_to_physical_checked(sx.round(), sy.round())
                                .expect("mapped interior point must be inside content area");
                            assert!(
                                pt.chebyshev_distance(back) <= 2,
                                "Mapping round-trip exceeded 2px: origin={origin:?} pt={pt:?} img=({sx},{sy}) back={back:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn letterbox_rejects_bar_pixels_and_maps_cropped_window() {
        let window_crop = PhysicalRect::new(-1200, 120, -400, 520); // 800x400 (2:1)
        let mapping = ImageMapping::letterboxed(window_crop, 800, 800);
        assert_eq!(mapping.content_width, 800);
        assert_eq!(mapping.content_height, 400);
        assert_eq!(mapping.letterbox_offset_x, 0);
        assert_eq!(mapping.letterbox_offset_y, 200);

        // Top black bar pixel should be rejected by checked mapping
        assert!(mapping.image_to_physical_checked(400.0, 50.0).is_none());
        // Center of active image maps cleanly to center of negative-X window
        let center = mapping.image_to_physical_checked(400.0, 400.0).unwrap();
        assert_eq!(center, window_crop.center());
    }
}
