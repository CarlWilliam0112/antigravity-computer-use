use crate::geometry::{PhysicalPoint, PhysicalRect};
use crate::mode::ControlMode;
use crate::window::{WindowIdentity, WindowOcclusion};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum CursorPhase {
    #[default]
    Idle,
    Moving,
    Highlighting,
    Clicking,
    Typing,
    ApiOperating,
    Verified,
    Failed,
    Paused,
    EmergencyStopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum CursorVisibility {
    #[default]
    Hidden,
    /// Drawn directly on per-monitor transparent overlay at target physical coordinates.
    DesktopOverlay,
    /// Target is occluded: drawn inside non-activating `"后台"` (Background) thumbnail preview window.
    BackgroundPreview,
    /// Pure API/CDP/window-scoped op: docked at target window edge/status bar with action label.
    DockedEdge,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewSnapshot {
    pub width: u32,
    pub height: u32,
    /// Premultiplied or straight BGRA32 thumbnail buffer (in-memory only; never serialized over MCP).
    #[serde(skip)]
    pub bgra_pixels: Vec<u8>,
    /// Target element rect in thumbnail pixel coordinates.
    pub highlight_in_preview: Option<PhysicalRect>,
    /// AI cursor tip in thumbnail pixel coordinates.
    pub cursor_in_preview: PhysicalPoint,
    /// Concise header/action label shown in preview window (e.g. `"后台 · Apply"`).
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
pub struct VirtualCursorState {
    pub session_id: Option<String>,
    pub target_window: Option<WindowIdentity>,
    pub target_element_id: Option<String>,
    pub target_bbox: Option<PhysicalRect>,
    pub position: PhysicalPoint,
    pub phase: CursorPhase,
    pub visibility: CursorVisibility,
    pub mode: ControlMode,
    pub occlusion: WindowOcclusion,
    /// Concise badge/status label (e.g., `"AI"`, `"后台 · Apply"`, `"已暂停: 用户接管"`).
    pub action_label: Option<String>,
    pub pause_reason: Option<String>,
}

impl VirtualCursorState {
    /// Choose the appropriate `CursorVisibility` given occlusion and whether the operation is spatial.
    pub fn resolve_visibility(
        occlusion: WindowOcclusion,
        has_spatial_target: bool,
    ) -> CursorVisibility {
        match occlusion {
            WindowOcclusion::MinimizedOrCloaked => CursorVisibility::BackgroundPreview,
            WindowOcclusion::PartiallyOccluded | WindowOcclusion::FullyOccluded => {
                CursorVisibility::BackgroundPreview
            }
            WindowOcclusion::Visible => {
                if has_spatial_target {
                    CursorVisibility::DesktopOverlay
                } else {
                    CursorVisibility::DockedEdge
                }
            }
        }
    }
}
