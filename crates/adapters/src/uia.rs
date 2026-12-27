//! Tier 2 UI Automation Pattern Adapter (`ActionTier::UiaPattern`).
//!
//! Delegates live UIA execution to `acu_core::DesktopBackend` (which executes on a dedicated
//! COM MTA worker thread with timeouts and restartable hang isolation). Never activates
//! target windows or moves the real OS mouse cursor.

use acu_core::{
    ActionAdapter, ActionKind, ActionTier, AcuError, ControlMode, DesktopBackend, ElementLocator,
    ElementSource, ErrorCode, LocatedTarget, OutcomeStatus, UiElement, WindowInfo,
};
use async_trait::async_trait;
use std::sync::Arc;

pub struct UiaAdapter {
    desktop: Arc<dyn DesktopBackend>,
}

impl UiaAdapter {
    pub fn new(desktop: Arc<dyn DesktopBackend>) -> Self {
        Self { desktop }
    }
}

#[async_trait]
impl ActionAdapter for UiaAdapter {
    fn tier(&self) -> ActionTier {
        ActionTier::UiaPattern
    }

    async fn locate(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
    ) -> Result<Option<LocatedTarget>, AcuError> {
        // Tier 2 locates UIA-sourced elements (not raw coordinates or CSS selectors).
        if matches!(
            locator,
            ElementLocator::CssSelector { .. } | ElementLocator::PhysicalCoords { .. }
        ) {
            return Ok(None);
        }

        let uia_elements: Vec<UiElement> = elements
            .iter()
            .filter(|e| e.source == ElementSource::Uia)
            .cloned()
            .collect();

        let matched = crate::router::locate_in_elements(&uia_elements, locator)?;
        Ok(matched.map(|el| {
            let bbox = el.bounds;
            let recommended_tier = if el.supported_patterns.is_empty() {
                ActionTier::ForegroundCoords
            } else {
                ActionTier::UiaPattern
            };
            LocatedTarget {
                element: Some(el),
                target_point: bbox.center(),
                target_bbox: bbox,
                recommended_tier,
                occlusion: window.occlusion,
            }
        }))
    }

    async fn execute(
        &self,
        window: &WindowInfo,
        target: &LocatedTarget,
        action: &ActionKind,
        _mode: ControlMode,
    ) -> Result<(OutcomeStatus, String), AcuError> {
        let el = target.element.as_ref().ok_or_else(|| {
            AcuError::new(
                ErrorCode::ElementNotFound,
                "UiaAdapter requires a located UIA element.",
            )
        })?;

        if el.is_password {
            return Err(AcuError::new(
                ErrorCode::PasswordFieldBlocked,
                "Password fields cannot be inspected or automated via UIA.",
            ));
        }

        if action.intrinsically_requires_foreground() {
            return Err(AcuError::new(
                ErrorCode::RequiresForeground,
                format!(
                    "Action '{}' cannot be executed via Tier 2 UIA patterns.",
                    action.short_label()
                ),
            ));
        }

        match self
            .desktop
            .execute_uia_action(&window.identity, el, action)
            .await
        {
            Ok(summary) => Ok((OutcomeStatus::Verified, summary)),
            Err(e) if e.code() == ErrorCode::UiaTimeout => {
                // Critical safety invariant: if a UIA call timed out after dispatch, the side
                // effect might already have occurred. Return UnknownOutcome so callers NEVER retry.
                Ok((
                    OutcomeStatus::UnknownOutcome,
                    format!(
                        "UIA action '{}' timed out after dispatch (do NOT auto-retry): {}",
                        action.short_label(),
                        e.message()
                    ),
                ))
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acu_core::{
        CaptureFrame, IsolationSnapshot, MonitorInfo, OcrResult, PhysicalRect, UiPattern, UiRole,
        WindowIdentity, WindowOcclusion,
    };

    struct StubDesktop {
        result: Result<String, ErrorCode>,
    }

    #[async_trait]
    impl DesktopBackend for StubDesktop {
        fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>, AcuError> {
            Ok(vec![])
        }
        fn list_windows(&self) -> Result<Vec<WindowInfo>, AcuError> {
            Ok(vec![])
        }
        fn inspect_window(&self, _id: &WindowIdentity) -> Result<WindowInfo, AcuError> {
            Err(AcuError::new(ErrorCode::WindowNotFound, "stub"))
        }
        fn verify_window_identity(&self, _id: &WindowIdentity) -> Result<(), AcuError> {
            Ok(())
        }
        fn snapshot_isolation(&self, id: &WindowIdentity) -> Result<IsolationSnapshot, AcuError> {
            Ok(IsolationSnapshot {
                foreground_hwnd: 1,
                foreground_focus_hwnd: 1,
                real_cursor_pos: acu_core::PhysicalPoint::default(),
                clipboard_sequence_number: 0,
                target_identity: id.clone(),
            })
        }
        fn verify_isolation_preserved(
            &self,
            _before: &IsolationSnapshot,
            _after: &IsolationSnapshot,
        ) -> Result<(), AcuError> {
            Ok(())
        }
        async fn inspect_uia_tree(
            &self,
            _id: &WindowIdentity,
            _max_depth: usize,
        ) -> Result<Vec<UiElement>, AcuError> {
            Ok(vec![])
        }
        async fn execute_uia_action(
            &self,
            _id: &WindowIdentity,
            _el: &UiElement,
            _action: &ActionKind,
        ) -> Result<String, AcuError> {
            match &self.result {
                Ok(msg) => Ok(msg.clone()),
                Err(code) => Err(AcuError::new(*code, "stub uia error")),
            }
        }
        async fn capture_window(
            &self,
            _id: &WindowIdentity,
            _overlay_hwnds: &[u64],
            _hide_cb: Option<&(dyn Fn(bool) + Send + Sync)>,
        ) -> Result<CaptureFrame, AcuError> {
            Err(AcuError::new(ErrorCode::InternalError, "stub"))
        }
        async fn run_ocr(
            &self,
            _frame: &CaptureFrame,
            _lang: Option<&str>,
        ) -> Result<OcrResult, AcuError> {
            Err(AcuError::new(ErrorCode::InternalError, "stub"))
        }
        fn list_ocr_languages(&self) -> Vec<String> {
            vec![]
        }
        async fn execute_foreground_input(&self, _action: &ActionKind) -> Result<(), AcuError> {
            Ok(())
        }
        fn set_user_intervention_monitor(&self, _enabled: bool) -> Result<(), AcuError> {
            Ok(())
        }
        async fn request_local_high_impact_confirmation(
            &self,
            _summary: &str,
        ) -> Result<bool, AcuError> {
            Ok(false)
        }
    }

    fn sample_win() -> WindowInfo {
        WindowInfo {
            identity: WindowIdentity::new(0x100, 10, 999),
            title: "Test".into(),
            class_name: "AcuTestAppMain".into(),
            process_name: "acu-test-app.exe".into(),
            app_version: None,
            bounds: PhysicalRect::new(0, 0, 500, 500),
            client_bounds: PhysicalRect::new(0, 0, 500, 500),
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

    #[tokio::test]
    async fn uia_timeout_maps_conservatively_to_unknown_outcome() {
        let adapter = UiaAdapter::new(Arc::new(StubDesktop {
            result: Err(ErrorCode::UiaTimeout),
        }));
        let win = sample_win();
        let el = UiElement {
            element_id: "uia_1".into(),
            som_id: None,
            source: ElementSource::Uia,
            role: UiRole::Button,
            name: "Apply".into(),
            automation_id: Some("102".into()),
            class_name: Some("Button".into()),
            uia_runtime_id: None,
            cdp_backend_node_id: None,
            bounds: PhysicalRect::new(10, 10, 90, 40),
            enabled: true,
            offscreen: false,
            is_password: false,
            value_preview: None,
            state_flags: vec![],
            supported_patterns: vec![UiPattern::Invoke],
        };
        let target = LocatedTarget {
            element: Some(el),
            target_point: acu_core::PhysicalPoint::new(50, 25),
            target_bbox: PhysicalRect::new(10, 10, 90, 40),
            recommended_tier: ActionTier::UiaPattern,
            occlusion: WindowOcclusion::Visible,
        };
        let (status, _) = adapter
            .execute(&win, &target, &ActionKind::Invoke, ControlMode::Independent)
            .await
            .unwrap();
        assert_eq!(status, OutcomeStatus::UnknownOutcome);
    }
}
