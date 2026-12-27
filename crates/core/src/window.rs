use crate::geometry::PhysicalRect;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Immutable process-bound window identity used to prevent HWND/PID recycling races.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct WindowIdentity {
    /// Raw Win32 HWND serialized as u64 (pointer-sized integer).
    pub hwnd: u64,
    pub pid: u32,
    /// Process creation timestamp from `GetProcessTimes` (100-ns intervals since 1601-01-01 UTC).
    pub process_creation_time_100ns: u64,
}

impl WindowIdentity {
    pub const fn new(hwnd: u64, pid: u32, process_creation_time_100ns: u64) -> Self {
        Self {
            hwnd,
            pid,
            process_creation_time_100ns,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.hwnd != 0 && self.pid != 0 && self.process_creation_time_100ns != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowOcclusion {
    /// Target window (or target element rect) is fully unobscured on screen.
    #[default]
    Visible,
    /// Target window is partially covered by one or more higher Z-order windows.
    PartiallyOccluded,
    /// Target window (or target element rect) is completely covered by higher Z-order windows.
    FullyOccluded,
    /// Target window is minimized (`IsIconic`) or cloaked (`DWMWA_CLOAKED`).
    MinimizedOrCloaked,
}

impl WindowOcclusion {
    pub fn is_occluded(self) -> bool {
        matches!(self, Self::PartiallyOccluded | Self::FullyOccluded)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WindowInfo {
    pub identity: WindowIdentity,
    /// Untrusted window title (always wrapped in `UntrustedObservationEnvelope` on MCP output).
    pub title: String,
    pub class_name: String,
    pub process_name: String,
    pub app_version: Option<String>,
    /// `DWMWA_EXTENDED_FRAME_BOUNDS` in virtual desktop physical pixels.
    pub bounds: PhysicalRect,
    pub client_bounds: PhysicalRect,
    /// Exact physical screen rect of the browser's web content viewport
    /// (`Chrome_RenderWidgetHostHWND` or `Intermediate D3D Window`), if present.
    #[serde(default)]
    pub viewport_bounds: Option<PhysicalRect>,
    pub monitor_id: String,
    pub dpi: u32,
    pub is_foreground: bool,
    pub is_minimized: bool,
    pub is_elevated: bool,
    pub occlusion: WindowOcclusion,
    /// Fraction of window area covered by higher Z-order windows (`0.0..=1.0`).
    pub occluded_ratio: f32,
}

/// Compute occlusion status and covered area ratio for `target_rect` given a list of higher Z-order window bounds.
/// Uses an exact coordinate-compression sweep over the union of occluding rectangles (no double-counting overlaps).
pub fn compute_occlusion(
    target_rect: PhysicalRect,
    higher_z_rects: &[PhysicalRect],
) -> (WindowOcclusion, f32) {
    let target_area = target_rect.area();
    if target_area <= 0 {
        return (WindowOcclusion::MinimizedOrCloaked, 1.0);
    }

    let clipped: Vec<PhysicalRect> = higher_z_rects
        .iter()
        .filter_map(|r| target_rect.intersect(r))
        .collect();
    if clipped.is_empty() {
        return (WindowOcclusion::Visible, 0.0);
    }

    // Exact union area via X coordinate sweep
    let mut xs: Vec<i32> = Vec::with_capacity(clipped.len() * 2);
    for r in &clipped {
        xs.push(r.left);
        xs.push(r.right);
    }
    xs.sort_unstable();
    xs.dedup();

    let mut covered_area: i64 = 0;
    let mut y_intervals: Vec<(i32, i32)> = Vec::new();
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        if x1 <= x0 {
            continue;
        }
        y_intervals.clear();
        for r in &clipped {
            if r.left <= x0 && r.right >= x1 {
                y_intervals.push((r.top, r.bottom));
            }
        }
        if y_intervals.is_empty() {
            continue;
        }
        y_intervals.sort_unstable();
        let mut merged_y: i64 = 0;
        let mut cur_start = y_intervals[0].0;
        let mut cur_end = y_intervals[0].1;
        for &(s, e) in &y_intervals[1..] {
            if s <= cur_end {
                cur_end = cur_end.max(e);
            } else {
                merged_y += (cur_end - cur_start) as i64;
                cur_start = s;
                cur_end = e;
            }
        }
        merged_y += (cur_end - cur_start) as i64;
        covered_area += (x1 - x0) as i64 * merged_y;
    }

    let ratio = (covered_area as f64 / target_area as f64).clamp(0.0, 1.0) as f32;
    let status = if ratio <= 0.001 {
        WindowOcclusion::Visible
    } else if ratio >= 0.995 {
        WindowOcclusion::FullyOccluded
    } else {
        WindowOcclusion::PartiallyOccluded
    };
    (status, ratio)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occlusion_union_does_not_double_count_overlapping_occluders() {
        let target = PhysicalRect::new(0, 0, 100, 100); // area = 10_000
        let occ1 = PhysicalRect::new(0, 0, 60, 100);
        let occ2 = PhysicalRect::new(40, 0, 100, 100); // overlaps occ1 on [40,60]
        let (status, ratio) = compute_occlusion(target, &[occ1, occ2]);
        assert_eq!(status, WindowOcclusion::FullyOccluded);
        assert!((ratio - 1.0).abs() < 1e-4);

        let partial = PhysicalRect::new(50, 0, 150, 100); // covers right half
        let (status2, ratio2) = compute_occlusion(target, &[partial]);
        assert_eq!(status2, WindowOcclusion::PartiallyOccluded);
        assert!((ratio2 - 0.5).abs() < 1e-4);
    }

    #[test]
    fn window_info_viewport_bounds_defaults_when_omitted_in_json() {
        let legacy_json = serde_json::json!({
            "identity": { "hwnd": 100, "pid": 42, "process_creation_time_100ns": 12345 },
            "title": "Edge",
            "class_name": "Chrome_WidgetWin_1",
            "process_name": "msedge.exe",
            "app_version": null,
            "bounds": { "left": 0, "top": 0, "right": 1200, "bottom": 900 },
            "client_bounds": { "left": 8, "top": 32, "right": 1192, "bottom": 892 },
            "monitor_id": "mon_0",
            "dpi": 96,
            "is_foreground": true,
            "is_minimized": false,
            "is_elevated": false,
            "occlusion": "visible",
            "occluded_ratio": 0.0
        });
        let parsed: WindowInfo =
            serde_json::from_value(legacy_json).expect("legacy WindowInfo JSON should parse");
        assert_eq!(parsed.viewport_bounds, None);

        let mut with_vp = parsed.clone();
        with_vp.viewport_bounds = Some(PhysicalRect::new(8, 110, 1192, 892));
        let roundtrip: WindowInfo =
            serde_json::from_str(&serde_json::to_string(&with_vp).unwrap()).unwrap();
        assert_eq!(
            roundtrip.viewport_bounds,
            Some(PhysicalRect::new(8, 110, 1192, 892))
        );
    }
}
