//! Tier 4 Visual / Coordinate / OCR Locator & Foreground-Only Executor.
//!
//! Separation of Locate from Act:
//! - `locate(...)` is permitted in ALL modes (e.g. `point_at` on OCR text, coordinates,
//!   or custom-painted pure-canvas controls).
//! - `execute(...)` is STRICTLY gated to `ControlMode::ForegroundCollaboration`. In
//!   `ControlMode::Independent`, `execute(...)` unconditionally refuses with
//!   `ErrorCode::RequiresForeground` and NEVER touches `DesktopBackend::execute_foreground_input`.

use acu_core::{
    ActionAdapter, ActionKind, ActionTier, AcuError, ControlMode, DesktopBackend, ElementLocator,
    ElementSource, ErrorCode, LocatedTarget, MouseButton, OutcomeStatus, PhysicalPoint,
    PhysicalRect, UiElement, WindowInfo,
};
use async_trait::async_trait;
use std::sync::Arc;

pub struct VisualForegroundAdapter {
    desktop: Arc<dyn DesktopBackend>,
}

impl VisualForegroundAdapter {
    pub fn new(desktop: Arc<dyn DesktopBackend>) -> Self {
        Self { desktop }
    }
}

#[async_trait]
impl ActionAdapter for VisualForegroundAdapter {
    fn tier(&self) -> ActionTier {
        ActionTier::ForegroundCoords
    }

    async fn locate(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
    ) -> Result<Option<LocatedTarget>, AcuError> {
        match locator {
            ElementLocator::PhysicalCoords { x, y } => {
                let pt = PhysicalPoint::new(*x, *y);
                let bbox = PhysicalRect::new(pt.x - 12, pt.y - 12, pt.x + 12, pt.y + 12);
                Ok(Some(LocatedTarget {
                    element: None,
                    target_point: pt,
                    target_bbox: bbox,
                    recommended_tier: ActionTier::ForegroundCoords,
                    occlusion: window.occlusion,
                }))
            }
            ElementLocator::CssSelector { .. } => Ok(None),
            _ => {
                // Prefer OCR elements, then any element without background patterns (e.g. Custom canvas)
                let ocr_only: Vec<UiElement> = elements
                    .iter()
                    .filter(|e| e.source == ElementSource::Ocr)
                    .cloned()
                    .collect();
                if let Some(el) = crate::router::locate_in_elements(&ocr_only, locator)? {
                    let bbox = el.bounds;
                    return Ok(Some(LocatedTarget {
                        element: Some(el),
                        target_point: bbox.center(),
                        target_bbox: bbox,
                        recommended_tier: ActionTier::ForegroundCoords,
                        occlusion: window.occlusion,
                    }));
                }

                // Fallback to locating any element in the snapshot (e.g. custom canvas) for visual targeting
                if let Some(el) = crate::router::locate_in_elements(elements, locator)? {
                    let bbox = el.bounds;
                    return Ok(Some(LocatedTarget {
                        element: Some(el),
                        target_point: bbox.center(),
                        target_bbox: bbox,
                        recommended_tier: ActionTier::ForegroundCoords,
                        occlusion: window.occlusion,
                    }));
                }
                Ok(None)
            }
        }
    }

    async fn execute(
        &self,
        _window: &WindowInfo,
        target: &LocatedTarget,
        action: &ActionKind,
        mode: ControlMode,
    ) -> Result<(OutcomeStatus, String), AcuError> {
        if !mode.allows_foreground_input() {
            return Err(AcuError::new(
                ErrorCode::RequiresForeground,
                "Tier 4 visual/coordinate execution is strictly blocked in Independent Mode. Local user authorization is required for Foreground Collaboration Mode.",
            ));
        }

        if let Some(el) = target.element.as_ref() {
            if el.is_password {
                return Err(AcuError::new(
                    ErrorCode::PasswordFieldBlocked,
                    "Password fields cannot be automated even in Foreground Collaboration Mode.",
                ));
            }
        }

        let concrete_action = match action {
            ActionKind::Invoke => ActionKind::ClickCoords {
                point: target.target_point,
                button: MouseButton::Left,
                double_click: false,
            },
            ActionKind::ClickCoords {
                point,
                button,
                double_click,
            } => {
                // Treat (0, 0) as a sentinel to click the resolved target center point.
                let resolved_pt = if point.x == 0 && point.y == 0 {
                    target.target_point
                } else {
                    *point
                };
                ActionKind::ClickCoords {
                    point: resolved_pt,
                    button: *button,
                    double_click: *double_click,
                }
            }
            ActionKind::DragCoords { .. }
            | ActionKind::SendHotkey { .. }
            | ActionKind::Scroll { .. } => action.clone(),
            ActionKind::Toggle { .. } | ActionKind::Select { .. } => ActionKind::ClickCoords {
                point: target.target_point,
                button: MouseButton::Left,
                double_click: false,
            },
            ActionKind::SetValue { text } => {
                // In explicitly authorized Foreground Collaboration Mode:
                // click the target input box, select any existing text (Ctrl+A), then type Unicode text.
                self.desktop
                    .execute_foreground_input(&ActionKind::ClickCoords {
                        point: target.target_point,
                        button: MouseButton::Left,
                        double_click: false,
                    })
                    .await?;
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                self.desktop
                    .execute_foreground_input(&ActionKind::SendHotkey {
                        keys: vec!["ctrl".into(), "a".into()],
                    })
                    .await?;
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                self.desktop
                    .execute_foreground_input(&ActionKind::SetValue { text: text.clone() })
                    .await?;
                return Ok((
                    OutcomeStatus::Verified,
                    format!(
                        "Focused ({}, {}) and typed {} chars in Foreground Collaboration mode",
                        target.target_point.x,
                        target.target_point.y,
                        text.chars().count()
                    ),
                ));
            }
        };

        self.desktop
            .execute_foreground_input(&concrete_action)
            .await?;

        Ok((
            OutcomeStatus::Verified,
            format!(
                "Executed foreground {} at ({}, {})",
                concrete_action.short_label(),
                target.target_point.x,
                target.target_point.y
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acu_core::{
        CaptureFrame, IsolationSnapshot, MonitorInfo, OcrResult, WindowIdentity, WindowOcclusion,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingForegroundDesktop {
        fg_calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl DesktopBackend for CountingForegroundDesktop {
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
                real_cursor_pos: PhysicalPoint::default(),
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
            Ok("ok".into())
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
            self.fg_calls.fetch_add(1, Ordering::SeqCst);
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

    #[tokio::test]
    async fn visual_adapter_never_dispatches_foreground_input_in_independent_mode() {
        let calls = Arc::new(AtomicUsize::new(0));
        let adapter = VisualForegroundAdapter::new(Arc::new(CountingForegroundDesktop {
            fg_calls: Arc::clone(&calls),
        }));
        let win = WindowInfo {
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
        };
        let target = adapter
            .locate(
                &win,
                &[],
                &ElementLocator::PhysicalCoords { x: 200, y: 200 },
            )
            .await
            .unwrap()
            .unwrap();

        let err = adapter
            .execute(&win, &target, &ActionKind::Invoke, ControlMode::Independent)
            .await
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::RequiresForeground);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let (status, _) = adapter
            .execute(
                &win,
                &target,
                &ActionKind::Invoke,
                ControlMode::ForegroundCollaboration,
            )
            .await
            .unwrap();
        assert_eq!(status, OutcomeStatus::Verified);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
