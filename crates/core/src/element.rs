use crate::geometry::PhysicalRect;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiRole {
    Window,
    Button,
    Edit,
    Text,
    CheckBox,
    RadioButton,
    ComboBox,
    List,
    ListItem,
    MenuItem,
    TabItem,
    Hyperlink,
    Document,
    ScrollBar,
    Pane,
    Custom,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiPattern {
    Invoke,
    Value,
    Toggle,
    SelectionItem,
    ExpandCollapse,
    Scroll,
    CdpDom,
    AppCommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ElementSource {
    CdpDom,
    Uia,
    Ocr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiElement {
    /// Session-scoped stable handle for this observation (`uia_<idx>` or `cdp_<backend_id>` or `ocr_<idx>`).
    pub element_id: String,
    /// Optional Set-of-Mark numeric tag rendered on the annotated observation screenshot.
    pub som_id: Option<u32>,
    pub source: ElementSource,
    pub role: UiRole,
    pub name: String,
    pub automation_id: Option<String>,
    pub class_name: Option<String>,
    /// UIA RuntimeId serialized as dot-separated integers (e.g. `"42.198432.4.1"`).
    pub uia_runtime_id: Option<String>,
    /// CDP `backendDOMNodeId` if sourced from authorized browser CDP.
    pub cdp_backend_node_id: Option<i64>,
    pub bounds: PhysicalRect,
    pub enabled: bool,
    pub offscreen: bool,
    pub is_password: bool,
    /// Current value/text; ALWAYS `None` when `is_password == true` (never read or exposed).
    pub value_preview: Option<String>,
    /// Check/Toggle/Selection/Expanded state flags if applicable.
    pub state_flags: Vec<String>,
    pub supported_patterns: Vec<UiPattern>,
}

/// Structured locator used by `point_at`, `act`, and `wait_for`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum ElementLocator {
    /// Reference an element returned in the latest `observe` snapshot by `element_id`.
    ElementId { element_id: String },
    /// Reference a Set-of-Mark badge number from the latest `observe` screenshot.
    SomId { som_id: u32 },
    /// Match by UIA AutomationId and/or Role + Name substring.
    Semantic {
        role: Option<UiRole>,
        name: Option<String>,
        automation_id: Option<String>,
        index: Option<usize>,
    },
    /// Match inside an authorized CDP target page by CSS selector.
    CssSelector { selector: String },
    /// Virtual desktop physical pixel coordinate (Locate permitted; Act requires `ForegroundCollaboration`).
    PhysicalCoords { x: i32, y: i32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrWord {
    pub text: String,
    pub bounds: PhysicalRect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrLine {
    pub text: String,
    pub bounds: PhysicalRect,
    pub words: Vec<OcrWord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrResult {
    pub language_tag: String,
    pub lines: Vec<OcrLine>,
}
