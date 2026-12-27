//! Hybrid Locate/Act Router (`HybridRouter`).
//!
//! Strictly separates **Locate** (finding a target via DOM, UIA, OCR, or physical coords)
//! from **Decide** (choosing the highest-priority permitted tier under `ControlMode` and
//! `PolicyEngine`) and **Act** (executing one atomic action on the chosen tier).
//!
//! Tier Priority:
//! 1. Tier 1 (`ActionTier::AppApiOrCdp`): User-authorized loopback Browser CDP / native API.
//! 2. Tier 2 (`ActionTier::UiaPattern`): Verified non-focus-stealing allowlisted UIA patterns.
//! 3. Tier 3 (`ActionTier::AppCommand`): Scoped app commands (system hotkeys Foreground-only).
//! 4. Tier 4 (`ActionTier::ForegroundCoords`): Real mouse/keyboard input (Foreground-only).
//!
//! Safety Guarantees:
//! - NEVER auto-falls back from `ControlMode::Independent` to `ControlMode::ForegroundCollaboration`.
//! - NEVER retries `OutcomeStatus::UnknownOutcome` (nor any high-impact dispatched action).
//! - Fully mockable via `Arc<dyn ActionAdapter>` for deterministic unit testing of every branch.

use acu_core::{
    ActionAdapter, ActionKind, ActionTier, AcuError, CapabilityAllowlist, ControlMode,
    DesktopBackend, ElementLocator, ErrorCode, HighImpactKind, LocatedTarget, OutcomeStatus,
    PolicyDecision, PolicyEngine, UiElement, UiPattern, UiRole, WindowInfo,
};
use std::sync::Arc;

use crate::uia::UiaAdapter;
use crate::visual::VisualForegroundAdapter;
use crate::win32_native::Win32NativeAdapter;

/// Decision produced by Step 3 (Decide) after locating a target.
#[derive(Debug, Clone)]
pub enum RouteDecision {
    /// Approved to execute on `tier`.
    Proceed {
        tier: ActionTier,
        target: LocatedTarget,
        high_impact: HighImpactKind,
    },
    /// Blocked in `Independent` mode; caller must ask the local user to authorize
    /// Foreground Collaboration Mode via the tray/control panel.
    RequiresForeground {
        reason: String,
        available_modes: Vec<ControlMode>,
        target: LocatedTarget,
    },
    /// Approved tier, but classified as high-impact and requires independent local user confirmation.
    RequiresUserConfirmation {
        tier: ActionTier,
        target: LocatedTarget,
        high_impact: HighImpactKind,
        summary: String,
    },
    /// Blocked / unsupported due to elevation, password guard, unverified capability, or v1 boundary.
    Unsupported {
        code: ErrorCode,
        reason: String,
        target: Option<LocatedTarget>,
    },
}

/// Result of executing a single routed action through `HybridRouter::execute_decision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedExecution {
    pub status: OutcomeStatus,
    pub tier_used: Option<ActionTier>,
    pub high_impact: HighImpactKind,
    pub retry_safe: bool,
    pub message: String,
    pub error_code: Option<ErrorCode>,
    pub available_modes: Vec<ControlMode>,
}

/// Coordinates Locate, Policy Decision, and Tiered Execution across all 4 adapter tiers.
pub struct HybridRouter {
    policy: PolicyEngine,
    tier1_cdp: Option<Arc<dyn ActionAdapter>>,
    tier2_uia: Arc<dyn ActionAdapter>,
    tier3_command: Option<Arc<dyn ActionAdapter>>,
    tier4_visual: Arc<dyn ActionAdapter>,
}

impl HybridRouter {
    /// Construct a production router backed by `DesktopBackend` (Tier 2 UIA + Tier 3 Win32 helper + Tier 4 Visual/Foreground)
    /// and an optional Tier 1 authorized CDP adapter.
    pub fn with_desktop_backend(
        desktop: Arc<dyn DesktopBackend>,
        tier1_cdp: Option<Arc<dyn ActionAdapter>>,
        policy: PolicyEngine,
    ) -> Self {
        Self {
            policy,
            tier1_cdp,
            tier2_uia: Arc::new(UiaAdapter::new(Arc::clone(&desktop))),
            tier3_command: Some(Arc::new(Win32NativeAdapter::new())),
            tier4_visual: Arc::new(VisualForegroundAdapter::new(desktop)),
        }
    }

    /// Construct a router with explicit pluggable adapters (ideal for custom backends & unit tests).
    pub fn from_adapters(
        policy: PolicyEngine,
        tier1_cdp: Option<Arc<dyn ActionAdapter>>,
        tier2_uia: Arc<dyn ActionAdapter>,
        tier3_command: Option<Arc<dyn ActionAdapter>>,
        tier4_visual: Arc<dyn ActionAdapter>,
    ) -> Self {
        Self {
            policy,
            tier1_cdp,
            tier2_uia,
            tier3_command,
            tier4_visual,
        }
    }

    pub fn policy(&self) -> &PolicyEngine {
        &self.policy
    }

    pub fn policy_mut(&mut self) -> &mut PolicyEngine {
        &mut self.policy
    }

    pub fn allowlist_mut(&mut self) -> &mut CapabilityAllowlist {
        &mut self.policy.allowlist
    }

    pub fn set_tier1_adapter(&mut self, adapter: Option<Arc<dyn ActionAdapter>>) {
        self.tier1_cdp = adapter;
    }

    pub fn has_authorized_cdp(&self) -> bool {
        self.tier1_cdp.is_some()
    }

    /// Runtime safeguard: immediately taint an `(app, role, pattern)` tuple that violated isolation.
    pub fn taint_capability(&mut self, process_name: &str, role: UiRole, pattern: UiPattern) {
        self.policy.allowlist.taint(process_name, role, pattern);
    }

    /// Step 2 (Locate): Resolve `locator` into a `LocatedTarget` using the highest-priority
    /// available locator tier without performing any action or mutating OS state.
    pub async fn locate(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
    ) -> Result<LocatedTarget, AcuError> {
        // 1. Explicit physical coordinates always locate via Tier 4 (Locate is allowed in Independent
        //    mode for `point_at`; Act will still be blocked by PolicyEngine in Independent mode).
        if matches!(locator, ElementLocator::PhysicalCoords { .. }) {
            if let Some(t) = self.tier4_visual.locate(window, elements, locator).await? {
                return Ok(t);
            }
        }

        // 2. Tier 1 (Authorized CDP / App API)
        if let Some(ref cdp) = self.tier1_cdp {
            if let Some(t) = cdp.locate(window, elements, locator).await? {
                return Ok(t);
            }
        } else if matches!(locator, ElementLocator::CssSelector { .. }) {
            return Err(AcuError::new(
                ErrorCode::CdpNotAuthorized,
                "CssSelector locator requires an authorized loopback Browser CDP session.",
            ));
        }

        // 3. Tier 2 (UIA)
        if let Some(t) = self.tier2_uia.locate(window, elements, locator).await? {
            return Ok(t);
        }

        // 4. Tier 3 (App Command)
        if let Some(ref cmd) = self.tier3_command {
            if let Some(t) = cmd.locate(window, elements, locator).await? {
                return Ok(t);
            }
        }

        // 5. Tier 4 (OCR / Visual / Custom fallback)
        if let Some(t) = self.tier4_visual.locate(window, elements, locator).await? {
            return Ok(t);
        }

        Err(AcuError::new(
            ErrorCode::ElementNotFound,
            format!("Could not locate target matching {:?}.", locator),
        ))
    }

    /// Step 3 (Decide): Evaluate `PolicyEngine` for a previously located target and action.
    /// NEVER auto-falls back from `Independent` to `ForegroundCollaboration`.
    pub fn decide(
        &self,
        mode: ControlMode,
        window: &WindowInfo,
        target: LocatedTarget,
        action: &ActionKind,
    ) -> RouteDecision {
        let decision = self.policy.decide(
            mode,
            window,
            target.element.as_ref(),
            action,
            self.tier1_cdp.is_some(),
        );

        match decision {
            PolicyDecision::Proceed { tier, high_impact } => {
                // Verify the selected tier actually has a registered adapter
                if tier == ActionTier::AppApiOrCdp && self.tier1_cdp.is_none() {
                    return RouteDecision::Unsupported {
                        code: ErrorCode::CdpNotAuthorized,
                        reason: "Tier 1 CDP adapter is not connected.".into(),
                        target: Some(target),
                    };
                }
                RouteDecision::Proceed {
                    tier,
                    target,
                    high_impact,
                }
            }
            PolicyDecision::RequiresForeground { reason } => RouteDecision::RequiresForeground {
                reason,
                available_modes: vec![ControlMode::ForegroundCollaboration],
                target,
            },
            PolicyDecision::RequiresUserConfirmation {
                tier,
                high_impact,
                summary,
            } => RouteDecision::RequiresUserConfirmation {
                tier,
                target,
                high_impact,
                summary,
            },
            PolicyDecision::Unsupported { code, reason } => RouteDecision::Unsupported {
                code,
                reason,
                target: Some(target),
            },
        }
    }

    /// Execute a single atomic action on the explicitly decided `tier`.
    /// Note: For `RouteDecision::RequiresUserConfirmation`, caller (`acu-server`) MUST obtain
    /// independent local user confirmation BEFORE calling `execute_on_tier`.
    pub async fn execute_on_tier(
        &self,
        window: &WindowInfo,
        tier: ActionTier,
        target: &LocatedTarget,
        action: &ActionKind,
        mode: ControlMode,
        high_impact: HighImpactKind,
    ) -> RoutedExecution {
        // Defense-in-depth mode gate even if caller invokes `execute_on_tier` directly
        if tier == ActionTier::ForegroundCoords && !mode.allows_foreground_input() {
            return RoutedExecution {
                status: OutcomeStatus::Blocked,
                tier_used: None,
                high_impact,
                retry_safe: false,
                message:
                    "Blocked: ForegroundCoords tier is strictly forbidden in Independent Mode."
                        .into(),
                error_code: Some(ErrorCode::RequiresForeground),
                available_modes: vec![ControlMode::ForegroundCollaboration],
            };
        }

        let adapter: &dyn ActionAdapter = match tier {
            ActionTier::AppApiOrCdp => match self.tier1_cdp.as_deref() {
                Some(a) => a,
                None => {
                    return RoutedExecution {
                        status: OutcomeStatus::Blocked,
                        tier_used: None,
                        high_impact,
                        retry_safe: false,
                        message: "Tier 1 CDP adapter is unavailable.".into(),
                        error_code: Some(ErrorCode::CdpNotAuthorized),
                        available_modes: vec![],
                    };
                }
            },
            ActionTier::UiaPattern => self.tier2_uia.as_ref(),
            ActionTier::AppCommand => match self.tier3_command.as_deref() {
                Some(a) => a,
                None => {
                    return RoutedExecution {
                        status: OutcomeStatus::Blocked,
                        tier_used: None,
                        high_impact,
                        retry_safe: false,
                        message: "Tier 3 AppCommand adapter is not configured.".into(),
                        error_code: Some(ErrorCode::UnverifiedControlCapability),
                        available_modes: vec![],
                    };
                }
            },
            ActionTier::ForegroundCoords => self.tier4_visual.as_ref(),
        };

        // Execute ONCE — NEVER auto-retry UnknownOutcome or side-effecting failures!
        match adapter.execute(window, target, action, mode).await {
            Ok((status, message)) => {
                let error_code = match status {
                    OutcomeStatus::Verified => None,
                    OutcomeStatus::Blocked => Some(ErrorCode::UnverifiedControlCapability),
                    OutcomeStatus::StaleState => Some(ErrorCode::StaleState),
                    OutcomeStatus::Failed => Some(ErrorCode::InternalError),
                    OutcomeStatus::UnknownOutcome => Some(ErrorCode::UiaTimeout),
                };
                RoutedExecution {
                    status,
                    tier_used: Some(tier),
                    high_impact,
                    retry_safe: status.is_retry_safe(high_impact),
                    message,
                    error_code,
                    available_modes: vec![],
                }
            }
            Err(err) => {
                let code = err.code();
                let status = match code {
                    ErrorCode::RequiresForeground
                    | ErrorCode::UnverifiedControlCapability
                    | ErrorCode::PasswordFieldBlocked
                    | ErrorCode::ElevationMismatch
                    | ErrorCode::CdpNotAuthorized
                    | ErrorCode::HighImpactDenied
                    | ErrorCode::HighImpactConfirmationRequired
                    | ErrorCode::SessionPaused
                    | ErrorCode::EmergencyStopped => OutcomeStatus::Blocked,
                    ErrorCode::StaleState | ErrorCode::WindowIdentityMismatch => {
                        OutcomeStatus::StaleState
                    }
                    ErrorCode::UiaTimeout => OutcomeStatus::UnknownOutcome,
                    _ => OutcomeStatus::Failed,
                };
                let available_modes = if code == ErrorCode::RequiresForeground {
                    vec![ControlMode::ForegroundCollaboration]
                } else {
                    vec![]
                };
                RoutedExecution {
                    status,
                    tier_used: if status == OutcomeStatus::Blocked {
                        None
                    } else {
                        Some(tier)
                    },
                    high_impact,
                    retry_safe: status.is_retry_safe(high_impact),
                    message: err.message().to_string(),
                    error_code: Some(code),
                    available_modes,
                }
            }
        }
    }

    /// Convenience helper combining `locate` + `decide` + `execute_on_tier` for non-high-impact
    /// actions (used in tests and simple callers; `acu-server` runs each step explicitly around
    /// overlay presentation and post-animation TOCTOU re-verification).
    pub async fn route_and_execute(
        &self,
        mode: ControlMode,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
        action: &ActionKind,
    ) -> RoutedExecution {
        let target = match self.locate(window, elements, locator).await {
            Ok(t) => t,
            Err(e) => {
                return RoutedExecution {
                    status: OutcomeStatus::Failed,
                    tier_used: None,
                    high_impact: HighImpactKind::None,
                    retry_safe: true,
                    message: e.message().to_string(),
                    error_code: Some(e.code()),
                    available_modes: vec![],
                };
            }
        };

        match self.decide(mode, window, target, action) {
            RouteDecision::Proceed {
                tier,
                target,
                high_impact,
            } => {
                self.execute_on_tier(window, tier, &target, action, mode, high_impact)
                    .await
            }
            RouteDecision::RequiresForeground {
                reason,
                available_modes,
                ..
            } => RoutedExecution {
                status: OutcomeStatus::Blocked,
                tier_used: None,
                high_impact: HighImpactKind::None,
                retry_safe: false,
                message: reason,
                error_code: Some(ErrorCode::RequiresForeground),
                available_modes,
            },
            RouteDecision::RequiresUserConfirmation {
                high_impact,
                summary,
                ..
            } => RoutedExecution {
                status: OutcomeStatus::Blocked,
                tier_used: None,
                high_impact,
                retry_safe: false,
                message: summary,
                error_code: Some(ErrorCode::HighImpactConfirmationRequired),
                available_modes: vec![],
            },
            RouteDecision::Unsupported { code, reason, .. } => RoutedExecution {
                status: OutcomeStatus::Blocked,
                tier_used: None,
                high_impact: HighImpactKind::None,
                retry_safe: false,
                message: reason,
                error_code: Some(code),
                available_modes: vec![],
            },
        }
    }
}

/// Locate an element within a slice of `UiElement`s by `ElementId`, `SomId`, `Semantic`, or `CssSelector`.
pub fn locate_in_elements(
    elements: &[UiElement],
    locator: &ElementLocator,
) -> Result<Option<UiElement>, AcuError> {
    match locator {
        ElementLocator::ElementId { element_id } => Ok(elements
            .iter()
            .find(|e| e.element_id == *element_id)
            .cloned()),
        ElementLocator::SomId { som_id } => {
            Ok(elements.iter().find(|e| e.som_id == Some(*som_id)).cloned())
        }
        ElementLocator::CssSelector { selector } => Ok(elements
            .iter()
            .find(|e| e.automation_id.as_deref() == Some(selector.as_str()))
            .cloned()),
        ElementLocator::Semantic {
            role,
            name,
            automation_id,
            index,
        } => locate_semantic(
            elements,
            *role,
            name.as_deref(),
            automation_id.as_deref(),
            *index,
        ),
        ElementLocator::PhysicalCoords { .. } => Ok(None),
    }
}

/// Semantic matcher preferring exact matches over substring matches, with explicit ambiguity checks.
pub(crate) fn locate_semantic(
    elements: &[UiElement],
    role: Option<UiRole>,
    name: Option<&str>,
    automation_id: Option<&str>,
    index: Option<usize>,
) -> Result<Option<UiElement>, AcuError> {
    if role.is_none() && name.is_none() && automation_id.is_none() {
        return Err(AcuError::new(
            ErrorCode::ElementNotFound,
            "Semantic locator requires at least one of role, name, or automation_id.",
        ));
    }

    let name_lc = name.map(|n| n.to_ascii_lowercase());
    let mut exact_matches: Vec<&UiElement> = Vec::new();
    let mut partial_matches: Vec<&UiElement> = Vec::new();

    for el in elements {
        if let Some(r) = role {
            if el.role != r {
                continue;
            }
        }
        if let Some(aid) = automation_id {
            if el.automation_id.as_deref() != Some(aid) {
                continue;
            }
        }
        if let Some(ref wanted) = name_lc {
            let el_name_lc = el.name.to_ascii_lowercase();
            if el_name_lc == *wanted {
                exact_matches.push(el);
            } else if el_name_lc.contains(wanted.as_str()) {
                partial_matches.push(el);
            }
        } else {
            exact_matches.push(el);
        }
    }

    let pool = if !exact_matches.is_empty() {
        exact_matches
    } else {
        partial_matches
    };

    if pool.is_empty() {
        return Ok(None);
    }

    if let Some(idx) = index {
        return Ok(pool.get(idx).copied().cloned());
    }

    if pool.len() == 1 {
        return Ok(Some(pool[0].clone()));
    }

    Err(AcuError::new(
        ErrorCode::AmbiguousLocator,
        format!(
            "Semantic locator matched {} elements; specify `index`, `element_id`, or `som_id` to disambiguate.",
            pool.len()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use acu_core::{ElementSource, PhysicalPoint, PhysicalRect, WindowIdentity, WindowOcclusion};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockAdapter {
        tier: ActionTier,
        source_filter: Option<ElementSource>,
        outcome: OutcomeStatus,
        calls: Arc<AtomicUsize>,
    }

    impl MockAdapter {
        fn new(
            tier: ActionTier,
            source_filter: Option<ElementSource>,
            outcome: OutcomeStatus,
        ) -> (Arc<Self>, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            let adapter = Arc::new(Self {
                tier,
                source_filter,
                outcome,
                calls: Arc::clone(&calls),
            });
            (adapter, calls)
        }
    }

    #[async_trait::async_trait]
    impl ActionAdapter for MockAdapter {
        fn tier(&self) -> ActionTier {
            self.tier
        }

        async fn locate(
            &self,
            window: &WindowInfo,
            elements: &[UiElement],
            locator: &ElementLocator,
        ) -> Result<Option<LocatedTarget>, AcuError> {
            if let ElementLocator::PhysicalCoords { x, y } = locator {
                if self.tier == ActionTier::ForegroundCoords {
                    let pt = PhysicalPoint::new(*x, *y);
                    return Ok(Some(LocatedTarget {
                        element: None,
                        target_point: pt,
                        target_bbox: PhysicalRect::new(pt.x - 5, pt.y - 5, pt.x + 5, pt.y + 5),
                        recommended_tier: ActionTier::ForegroundCoords,
                        occlusion: window.occlusion,
                    }));
                }
                return Ok(None);
            }

            let filtered: Vec<UiElement> = elements
                .iter()
                .filter(|e| self.source_filter.map(|s| e.source == s).unwrap_or(true))
                .cloned()
                .collect();
            let found = locate_in_elements(&filtered, locator)?;
            Ok(found.map(|el| {
                let bbox = el.bounds;
                LocatedTarget {
                    element: Some(el),
                    target_point: bbox.center(),
                    target_bbox: bbox,
                    recommended_tier: self.tier,
                    occlusion: window.occlusion,
                }
            }))
        }

        async fn execute(
            &self,
            _window: &WindowInfo,
            _target: &LocatedTarget,
            _action: &ActionKind,
            mode: ControlMode,
        ) -> Result<(OutcomeStatus, String), AcuError> {
            if self.tier == ActionTier::ForegroundCoords && !mode.allows_foreground_input() {
                return Err(AcuError::new(
                    ErrorCode::RequiresForeground,
                    "Mock foreground blocked in Independent mode",
                ));
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok((
                self.outcome,
                format!("mock {:?} -> {:?}", self.tier, self.outcome),
            ))
        }
    }

    fn test_window(proc_name: &str) -> WindowInfo {
        WindowInfo {
            identity: WindowIdentity::new(0x1001, 4321, 987_654_321),
            title: "Antigravity Computer-Use Test App".into(),
            class_name: "AcuTestApp".into(),
            process_name: proc_name.into(),
            app_version: Some("0.1.0".into()),
            bounds: PhysicalRect::new(0, 0, 800, 600),
            client_bounds: PhysicalRect::new(8, 32, 792, 592),
            viewport_bounds: None,
            monitor_id: "mon_0".into(),
            dpi: 144,
            is_foreground: false,
            is_minimized: false,
            is_elevated: false,
            occlusion: WindowOcclusion::Visible,
            occluded_ratio: 0.0,
        }
    }

    fn make_el(
        id: &str,
        source: ElementSource,
        role: UiRole,
        name: &str,
        automation_id: Option<&str>,
        patterns: Vec<UiPattern>,
    ) -> UiElement {
        UiElement {
            element_id: id.into(),
            som_id: None,
            source,
            role,
            name: name.into(),
            automation_id: automation_id.map(str::to_string),
            class_name: None,
            uia_runtime_id: None,
            cdp_backend_node_id: None,
            bounds: PhysicalRect::new(20, 40, 220, 70),
            enabled: true,
            offscreen: false,
            is_password: false,
            value_preview: None,
            state_flags: vec![],
            supported_patterns: patterns,
        }
    }

    #[tokio::test]
    async fn tier1_cdp_preferred_over_tier2_uia_when_available() {
        let (cdp, cdp_calls) = MockAdapter::new(
            ActionTier::AppApiOrCdp,
            Some(ElementSource::CdpDom),
            OutcomeStatus::Verified,
        );
        let (uia, uia_calls) = MockAdapter::new(
            ActionTier::UiaPattern,
            Some(ElementSource::Uia),
            OutcomeStatus::Verified,
        );
        let (vis, vis_calls) =
            MockAdapter::new(ActionTier::ForegroundCoords, None, OutcomeStatus::Verified);

        let router =
            HybridRouter::from_adapters(PolicyEngine::default(), Some(cdp), uia, None, vis);

        let win = test_window("msedge.exe");
        let elements = vec![
            make_el(
                "cdp_0",
                ElementSource::CdpDom,
                UiRole::Button,
                "Apply",
                Some("#apply"),
                vec![UiPattern::CdpDom],
            ),
            make_el(
                "uia_0",
                ElementSource::Uia,
                UiRole::Button,
                "Apply",
                Some("apply"),
                vec![UiPattern::Invoke],
            ),
        ];

        let res = router
            .route_and_execute(
                ControlMode::Independent,
                &win,
                &elements,
                &ElementLocator::Semantic {
                    role: Some(UiRole::Button),
                    name: Some("Apply".into()),
                    automation_id: None,
                    index: None,
                },
                &ActionKind::Invoke,
            )
            .await;

        assert_eq!(res.status, OutcomeStatus::Verified);
        assert_eq!(res.tier_used, Some(ActionTier::AppApiOrCdp));
        assert_eq!(cdp_calls.load(Ordering::SeqCst), 1);
        assert_eq!(uia_calls.load(Ordering::SeqCst), 0);
        assert_eq!(vis_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn tier1_unavailable_falls_back_cleanly_to_verified_tier2_uia() {
        let (uia, uia_calls) = MockAdapter::new(
            ActionTier::UiaPattern,
            Some(ElementSource::Uia),
            OutcomeStatus::Verified,
        );
        let (vis, vis_calls) =
            MockAdapter::new(ActionTier::ForegroundCoords, None, OutcomeStatus::Verified);

        let router = HybridRouter::from_adapters(PolicyEngine::default(), None, uia, None, vis);

        let win = test_window("acu-test-app.exe");
        let elements = vec![make_el(
            "uia_1",
            ElementSource::Uia,
            UiRole::Edit,
            "Input Box",
            Some("101"),
            vec![UiPattern::Value],
        )];

        let res = router
            .route_and_execute(
                ControlMode::Independent,
                &win,
                &elements,
                &ElementLocator::ElementId {
                    element_id: "uia_1".into(),
                },
                &ActionKind::SetValue {
                    text: "hello".into(),
                },
            )
            .await;

        assert_eq!(res.status, OutcomeStatus::Verified);
        assert_eq!(res.tier_used, Some(ActionTier::UiaPattern));
        assert_eq!(uia_calls.load(Ordering::SeqCst), 1);
        assert_eq!(vis_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn independent_mode_blocks_canvas_and_unverified_controls_without_auto_fallback() {
        let (uia, uia_calls) = MockAdapter::new(
            ActionTier::UiaPattern,
            Some(ElementSource::Uia),
            OutcomeStatus::Verified,
        );
        let (vis, vis_calls) =
            MockAdapter::new(ActionTier::ForegroundCoords, None, OutcomeStatus::Verified);

        let router = HybridRouter::from_adapters(PolicyEngine::default(), None, uia, None, vis);

        let win = test_window("acu-test-app.exe");
        let canvas = make_el(
            "uia_canvas",
            ElementSource::Uia,
            UiRole::Custom,
            "Pure Canvas (No UIA)",
            Some("108"),
            vec![],
        );

        // Independent mode MUST block pure canvas and NEVER call Foreground visual adapter
        let blocked = router
            .route_and_execute(
                ControlMode::Independent,
                &win,
                std::slice::from_ref(&canvas),
                &ElementLocator::ElementId {
                    element_id: "uia_canvas".into(),
                },
                &ActionKind::Invoke,
            )
            .await;
        assert_eq!(blocked.status, OutcomeStatus::Blocked);
        assert_eq!(blocked.error_code, Some(ErrorCode::RequiresForeground));
        assert_eq!(
            blocked.available_modes,
            vec![ControlMode::ForegroundCollaboration]
        );
        assert_eq!(vis_calls.load(Ordering::SeqCst), 0);
        assert_eq!(uia_calls.load(Ordering::SeqCst), 0);

        // ForegroundCollaboration mode explicitly permits Tier 4 execution on the same canvas
        let fg = router
            .route_and_execute(
                ControlMode::ForegroundCollaboration,
                &win,
                &[canvas],
                &ElementLocator::ElementId {
                    element_id: "uia_canvas".into(),
                },
                &ActionKind::Invoke,
            )
            .await;
        assert_eq!(fg.status, OutcomeStatus::Verified);
        assert_eq!(fg.tier_used, Some(ActionTier::ForegroundCoords));
        assert_eq!(vis_calls.load(Ordering::SeqCst), 1);

        // Unverified third-party app control is blocked in Independent mode
        let unknown_win = test_window("random-app.exe");
        let btn = make_el(
            "uia_ok",
            ElementSource::Uia,
            UiRole::Button,
            "Apply",
            None,
            vec![UiPattern::Invoke],
        );
        let unverified = router
            .route_and_execute(
                ControlMode::Independent,
                &unknown_win,
                &[btn],
                &ElementLocator::ElementId {
                    element_id: "uia_ok".into(),
                },
                &ActionKind::Invoke,
            )
            .await;
        assert_eq!(unverified.status, OutcomeStatus::Blocked);
        assert_eq!(
            unverified.error_code,
            Some(ErrorCode::UnverifiedControlCapability)
        );
    }

    #[tokio::test]
    async fn unknown_outcome_is_executed_exactly_once_and_never_retried() {
        let (uia, uia_calls) = MockAdapter::new(
            ActionTier::UiaPattern,
            Some(ElementSource::Uia),
            OutcomeStatus::UnknownOutcome,
        );
        let (vis, _) =
            MockAdapter::new(ActionTier::ForegroundCoords, None, OutcomeStatus::Verified);

        let router = HybridRouter::from_adapters(PolicyEngine::default(), None, uia, None, vis);

        let win = test_window("acu-test-app.exe");
        let apply_btn = make_el(
            "uia_apply",
            ElementSource::Uia,
            UiRole::Button,
            "Apply",
            Some("102"),
            vec![UiPattern::Invoke],
        );

        let res = router
            .route_and_execute(
                ControlMode::Independent,
                &win,
                &[apply_btn],
                &ElementLocator::ElementId {
                    element_id: "uia_apply".into(),
                },
                &ActionKind::Invoke,
            )
            .await;

        assert_eq!(res.status, OutcomeStatus::UnknownOutcome);
        assert!(!res.retry_safe, "UnknownOutcome must NEVER be retry-safe");
        assert_eq!(
            uia_calls.load(Ordering::SeqCst),
            1,
            "UnknownOutcome must NEVER be auto-retried"
        );
    }

    #[tokio::test]
    async fn locate_separated_from_act_allows_point_at_physical_coords_in_independent_mode() {
        let (uia, _) = MockAdapter::new(
            ActionTier::UiaPattern,
            Some(ElementSource::Uia),
            OutcomeStatus::Verified,
        );
        let (vis, vis_calls) =
            MockAdapter::new(ActionTier::ForegroundCoords, None, OutcomeStatus::Verified);

        let router = HybridRouter::from_adapters(PolicyEngine::default(), None, uia, None, vis);
        let win = test_window("acu-test-app.exe");

        // Locate succeeds for PhysicalCoords even in Independent mode (for `point_at`)
        let located = router
            .locate(
                &win,
                &[],
                &ElementLocator::PhysicalCoords { x: 320, y: 240 },
            )
            .await
            .unwrap();
        assert_eq!(located.target_point, PhysicalPoint::new(320, 240));

        // Decide blocks clicking those coordinates in Independent mode
        let decision = router.decide(
            ControlMode::Independent,
            &win,
            located,
            &ActionKind::ClickCoords {
                point: PhysicalPoint::new(320, 240),
                button: acu_core::MouseButton::Left,
                double_click: false,
            },
        );
        assert!(matches!(decision, RouteDecision::RequiresForeground { .. }));
        assert_eq!(vis_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn semantic_locator_detects_ambiguity_and_disambiguates_with_index() {
        let elements = vec![
            make_el(
                "uia_a",
                ElementSource::Uia,
                UiRole::Button,
                "Item",
                None,
                vec![UiPattern::Invoke],
            ),
            make_el(
                "uia_b",
                ElementSource::Uia,
                UiRole::Button,
                "Item",
                None,
                vec![UiPattern::Invoke],
            ),
        ];

        let err = locate_in_elements(
            &elements,
            &ElementLocator::Semantic {
                role: Some(UiRole::Button),
                name: Some("Item".into()),
                automation_id: None,
                index: None,
            },
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::AmbiguousLocator);

        let second = locate_in_elements(
            &elements,
            &ElementLocator::Semantic {
                role: Some(UiRole::Button),
                name: Some("Item".into()),
                automation_id: None,
                index: Some(1),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(second.element_id, "uia_b");
    }

    #[tokio::test]
    async fn runtime_taint_blocks_control_immediately_on_next_route() {
        let (uia, uia_calls) = MockAdapter::new(
            ActionTier::UiaPattern,
            Some(ElementSource::Uia),
            OutcomeStatus::Verified,
        );
        let (vis, _) =
            MockAdapter::new(ActionTier::ForegroundCoords, None, OutcomeStatus::Verified);

        let mut router = HybridRouter::from_adapters(PolicyEngine::default(), None, uia, None, vis);
        let win = test_window("acu-test-app.exe");
        let btn = make_el(
            "uia_apply",
            ElementSource::Uia,
            UiRole::Button,
            "Apply",
            Some("102"),
            vec![UiPattern::Invoke],
        );

        let first = router
            .route_and_execute(
                ControlMode::Independent,
                &win,
                std::slice::from_ref(&btn),
                &ElementLocator::ElementId {
                    element_id: "uia_apply".into(),
                },
                &ActionKind::Invoke,
            )
            .await;
        assert_eq!(first.status, OutcomeStatus::Verified);
        assert_eq!(uia_calls.load(Ordering::SeqCst), 1);

        // Simulate runtime isolation violation -> taint (acu-test-app.exe, Button, Invoke)
        router.taint_capability("acu-test-app.exe", UiRole::Button, UiPattern::Invoke);

        let second = router
            .route_and_execute(
                ControlMode::Independent,
                &win,
                &[btn],
                &ElementLocator::ElementId {
                    element_id: "uia_apply".into(),
                },
                &ActionKind::Invoke,
            )
            .await;
        assert_eq!(second.status, OutcomeStatus::Blocked);
        assert_eq!(
            second.error_code,
            Some(ErrorCode::UnverifiedControlCapability)
        );
        assert_eq!(uia_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn high_impact_action_requires_user_confirmation_and_does_not_auto_execute() {
        let (uia, uia_calls) = MockAdapter::new(
            ActionTier::UiaPattern,
            Some(ElementSource::Uia),
            OutcomeStatus::Verified,
        );
        let (vis, _) =
            MockAdapter::new(ActionTier::ForegroundCoords, None, OutcomeStatus::Verified);

        let router = HybridRouter::from_adapters(PolicyEngine::default(), None, uia, None, vis);
        let win = test_window("acu-test-app.exe");
        let delete_btn = make_el(
            "uia_del",
            ElementSource::Uia,
            UiRole::Button,
            "Delete Account",
            None,
            vec![UiPattern::Invoke],
        );

        let res = router
            .route_and_execute(
                ControlMode::Independent,
                &win,
                &[delete_btn],
                &ElementLocator::ElementId {
                    element_id: "uia_del".into(),
                },
                &ActionKind::Invoke,
            )
            .await;
        assert_eq!(res.status, OutcomeStatus::Blocked);
        assert_eq!(res.high_impact, HighImpactKind::DeleteOrDestructive);
        assert_eq!(
            res.error_code,
            Some(ErrorCode::HighImpactConfirmationRequired)
        );
        assert_eq!(uia_calls.load(Ordering::SeqCst), 0);
    }
}
