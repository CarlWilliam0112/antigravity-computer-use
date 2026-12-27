//! `acu-adapters`: Hybrid Locate/Act router and adapters across all 4 tiers:
//! - Tier 1 (`cdp`): User-authorized loopback Browser CDP DOM adapter.
//! - Tier 2 (`uia`): Verified non-focus-stealing UI Automation pattern adapter.
//! - Tier 3 (`win32_native`): Native Win32 safe inspection helper & optional AppCommand adapter.
//! - Tier 4 (`visual`): Screenshot/OCR/Coordinate locator & Foreground-only executor.

pub mod cdp;
pub mod router;
pub mod uia;
pub mod visual;
pub mod win32_native;

pub use acu_core::{ActionAdapter, ActionTier, LocatedTarget};
pub use cdp::{
    discover_loopback_targets, launch_authorized_cdp_browser, launch_authorized_electron_app,
    parse_loopback_ws_url, validate_launch_url, validate_target_url, verify_authorized_binding,
    BrowserKind, CdpAdapter, CdpClient, CdpTargetInfo, LaunchedBrowserInfo,
};
pub use router::{locate_in_elements, HybridRouter, RouteDecision, RoutedExecution};
pub use uia::UiaAdapter;
pub use visual::VisualForegroundAdapter;
pub use win32_native::{
    inspect_test_app_state, is_win32_password_control, read_control_text_safe, test_app_ids,
    TestAppDiagnosticState, Win32NativeAdapter,
};
