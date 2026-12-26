//! `acu-core`: Pure-Rust shared domain types, coordinate math, policy engine,
//! session state machine, prompt-injection sanitization, and trait boundaries
//! for the Antigravity Windows Computer-Use MCP Plugin.

pub mod action;
pub mod cursor;
pub mod element;
pub mod error;
pub mod geometry;
pub mod mode;
pub mod policy;
pub mod sanitize;
pub mod session;
pub mod traits;
pub mod window;

pub use action::{
    classify_high_impact, ActionKind, ActionResult, ActionTier, HighImpactKind, MouseButton,
    OutcomeStatus, VerificationExpectation,
};
pub use cursor::{CursorPhase, CursorVisibility, PreviewSnapshot, VirtualCursorState};
pub use element::{
    ElementLocator, ElementSource, OcrLine, OcrResult, OcrWord, UiElement, UiPattern, UiRole,
};
pub use error::{AcuError, ErrorCode};
pub use geometry::{
    find_monitor_for_point, image_to_physical, physical_to_image, ImageMapping, MonitorInfo,
    PhysicalPoint, PhysicalRect, STANDARD_DPI,
};
pub use mode::ControlMode;
pub use policy::{
    CapabilityAllowlist, CapabilityKey, IsolationSnapshot, IsolationViolation, PolicyDecision,
    PolicyEngine,
};
pub use sanitize::{
    enforce_password_redaction, sanitize_untrusted_text, UntrustedObservationEnvelope,
    UNTRUSTED_SECURITY_NOTICE,
};
pub use session::{
    CdpBinding, IdempotencyStore, ObservedState, SessionConfig, SessionState, SessionStatus,
};
pub use traits::{
    ActionAdapter, CaptureFrame, CaptureMethod, DesktopBackend, IsolationBackend,
    LocalControlEvent, LocalControlEventKind, LocatedTarget, OverlayController,
};
pub use window::{compute_occlusion, WindowIdentity, WindowInfo, WindowOcclusion};
