use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable machine-readable error taxonomy across all 6 crates and MCP responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    SessionNotFound,
    SessionAlreadyActive,
    SessionPaused,
    EmergencyStopped,
    WindowNotFound,
    WindowIdentityMismatch,
    WindowMinimizedOrCloaked,
    ElevationMismatch,
    ElementNotFound,
    AmbiguousLocator,
    RequiresForeground,
    UnverifiedControlCapability,
    HighImpactConfirmationRequired,
    HighImpactDenied,
    StaleState,
    IsolationViolated,
    PasswordFieldBlocked,
    CaptureProtectedOrBlack,
    CaptureStaleFrame,
    UiaTimeout,
    CdpNotAuthorized,
    CdpConnectionFailed,
    OcrLanguageUnavailable,
    HotkeyConflict,
    UnsupportedInV1,
    InternalError,
}

#[derive(Debug, Error)]
pub enum AcuError {
    #[error("[{code:?}] {message}")]
    Coded { code: ErrorCode, message: String },
}

impl AcuError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Coded {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> ErrorCode {
        match self {
            AcuError::Coded { code, .. } => *code,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            AcuError::Coded { message, .. } => message,
        }
    }
}
