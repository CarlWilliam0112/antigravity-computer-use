use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Execution mode strictly enforced inside the Rust server.
/// NEVER mutable by an MCP tool parameter alone; upgrading from Independent to
/// ForegroundCollaboration requires explicit local user authorization (tray/UI/dialog).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    /// Default mode. Only App API, authorized CDP target page, and verified
    /// non-focus-stealing UIA patterns. Preserves user pointer, foreground window,
    /// keyboard focus, and clipboard. NEVER auto-falls back to ForegroundCollaboration.
    #[default]
    Independent,
    /// Optional mode requiring explicit local user consent. Allows real coordinate
    /// SendInput click/scroll/drag and system hotkeys with visible takeover banner
    /// and immediate pause upon user mouse/keyboard intervention.
    ForegroundCollaboration,
    /// Future extension boundary (virtual desktop / sandboxed session).
    /// Documented interface only; returns `ErrorCode::UnsupportedInV1` at runtime.
    Isolation,
}

impl ControlMode {
    pub fn allows_foreground_input(self) -> bool {
        matches!(self, Self::ForegroundCollaboration)
    }

    pub fn is_supported_v1(self) -> bool {
        !matches!(self, Self::Isolation)
    }
}
