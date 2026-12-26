use crate::element::{ElementLocator, UiElement, UiPattern};
use crate::error::ErrorCode;
use crate::geometry::PhysicalPoint;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionTier {
    /// Tier 1: Native App API / authorized Browser CDP DOM.
    AppApiOrCdp,
    /// Tier 2: Verified non-focus-stealing UIA patterns.
    UiaPattern,
    /// Tier 3: App commands / scoped hotkeys (system hotkeys require ForegroundCollaboration).
    AppCommand,
    /// Tier 4: Real mouse/keyboard coordinate input (ForegroundCollaboration ONLY).
    ForegroundCoords,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActionKind {
    /// Invoke a button/control (UIA InvokePattern, CDP click, or Foreground click).
    Invoke,
    /// Set text value without moving keyboard focus in Independent mode (UIA ValuePattern / CDP setValue).
    SetValue { text: String },
    /// Toggle a checkbox/switch (UIA TogglePattern / CDP).
    Toggle { desired_state: Option<bool> },
    /// Select an item in a ComboBox/List/Tab (UIA SelectionItemPattern / ExpandCollapse / CDP).
    Select { item_text: Option<String> },
    /// Scroll a scrollable container (UIA ScrollPattern / CDP / Foreground wheel).
    Scroll { delta_x: i32, delta_y: i32 },
    /// Explicit coordinate click (BLOCKED in Independent mode; requires ForegroundCollaboration).
    ClickCoords {
        point: PhysicalPoint,
        #[serde(default)]
        button: MouseButton,
        #[serde(default)]
        double_click: bool,
    },
    /// Explicit drag (BLOCKED in Independent mode; requires ForegroundCollaboration).
    DragCoords {
        from: PhysicalPoint,
        to: PhysicalPoint,
        #[serde(default)]
        button: MouseButton,
    },
    /// Send key chord (system hotkeys BLOCKED in Independent mode; requires ForegroundCollaboration).
    SendHotkey { keys: Vec<String> },
}

impl ActionKind {
    /// Required UIA pattern when executing via Tier 2 (`ActionTier::UiaPattern`).
    pub fn required_uia_pattern(&self) -> Option<UiPattern> {
        match self {
            Self::Invoke => Some(UiPattern::Invoke),
            Self::SetValue { .. } => Some(UiPattern::Value),
            Self::Toggle { .. } => Some(UiPattern::Toggle),
            Self::Select { .. } => Some(UiPattern::SelectionItem),
            Self::Scroll { .. } => Some(UiPattern::Scroll),
            Self::ClickCoords { .. } | Self::DragCoords { .. } | Self::SendHotkey { .. } => None,
        }
    }

    /// True if this action intrinsically requires real foreground OS input (`SendInput`).
    pub fn intrinsically_requires_foreground(&self) -> bool {
        matches!(
            self,
            Self::ClickCoords { .. } | Self::DragCoords { .. } | Self::SendHotkey { .. }
        )
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Invoke => "Invoke",
            Self::SetValue { .. } => "SetValue",
            Self::Toggle { .. } => "Toggle",
            Self::Select { .. } => "Select",
            Self::Scroll { .. } => "Scroll",
            Self::ClickCoords { .. } => "Click",
            Self::DragCoords { .. } => "Drag",
            Self::SendHotkey { .. } => "Hotkey",
        }
    }
}

/// Actions classified as high-impact require independent local user confirmation
/// and must NEVER be auto-retried on `UnknownOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum HighImpactKind {
    #[default]
    None,
    SendOrSubmit,
    PaymentOrTransfer,
    DeleteOrDestructive,
    CloseOrTerminate,
    SystemSettingOrInstall,
}

impl HighImpactKind {
    pub fn is_high_impact(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Classify whether a target element + action represents a high-impact side-effecting operation.
pub fn classify_high_impact(element: Option<&UiElement>, action: &ActionKind) -> HighImpactKind {
    if let ActionKind::SendHotkey { keys } = action {
        let joined = keys
            .iter()
            .map(|k| k.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join("+");
        if joined.contains("alt+f4") || joined.contains("ctrl+w") {
            return HighImpactKind::CloseOrTerminate;
        }
        if joined.contains("shift+delete") {
            return HighImpactKind::DeleteOrDestructive;
        }
    }

    // Setting text in an input field alone is non-destructive; submitting/invoking/clicking is checked by label.
    if matches!(
        action,
        ActionKind::SetValue { .. } | ActionKind::Scroll { .. }
    ) {
        return HighImpactKind::None;
    }

    let Some(el) = element else {
        return HighImpactKind::None;
    };

    let hay = format!(
        "{} {}",
        el.name.to_lowercase(),
        el.automation_id.as_deref().unwrap_or("").to_lowercase()
    );

    const PAYMENT_KW: &[&str] = &[
        "pay", "purchase", "buy now", "transfer", "checkout", "wire", "支付", "付款", "转账",
        "下单", "购买",
    ];
    if PAYMENT_KW.iter().any(|kw| hay.contains(kw)) {
        return HighImpactKind::PaymentOrTransfer;
    }

    const DELETE_KW: &[&str] = &[
        "delete",
        "remove",
        "erase",
        "format",
        "wipe",
        "purge",
        "uninstall",
        "删除",
        "清空",
        "格式化",
        "卸载",
        "销毁",
    ];
    if DELETE_KW.iter().any(|kw| hay.contains(kw)) {
        return HighImpactKind::DeleteOrDestructive;
    }

    const SEND_KW: &[&str] = &[
        "send", "submit", "publish", "post", "dispatch", "发送", "提交", "发布",
    ];
    if SEND_KW.iter().any(|kw| hay.contains(kw)) {
        return HighImpactKind::SendOrSubmit;
    }

    const CLOSE_KW: &[&str] = &[
        "terminate",
        "kill process",
        "shut down",
        "restart",
        "关机",
        "重启",
    ];
    if CLOSE_KW.iter().any(|kw| hay.contains(kw)) {
        return HighImpactKind::CloseOrTerminate;
    }

    HighImpactKind::None
}

/// Final outcome status returned by Step 6 (Verify) of the 7-step pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    /// Post-action verification confirmed expected UIA/DOM/visual state transition.
    Verified,
    /// Action was refused before execution (policy, mode, capability, occlusion, high-impact denial, paused/stopped).
    Blocked,
    /// Target `state_id` or window geometry/identity changed before or after animation (TOCTOU guard).
    StaleState,
    /// Execution failed cleanly before side-effect completion.
    Failed,
    /// Action was dispatched but verification timed out or became ambiguous.
    /// CALLER MUST NEVER AUTO-RETRY non-idempotent actions!
    UnknownOutcome,
}

impl OutcomeStatus {
    /// Compute whether automatic retry is safe given the outcome status and high-impact class.
    /// NEVER true for `UnknownOutcome` or any high-impact action once dispatched!
    pub fn is_retry_safe(self, high_impact: HighImpactKind) -> bool {
        match self {
            Self::UnknownOutcome => false,
            Self::Verified => false,
            Self::Blocked => false,
            Self::StaleState => true, // Aborted BEFORE Act step; safe to re-observe & re-evaluate
            Self::Failed => !high_impact.is_high_impact(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
pub struct VerificationExpectation {
    /// Optional element to check after action completes.
    pub target: Option<ElementLocator>,
    /// Expected text substring in target name/value or result element.
    pub expect_text_contains: Option<String>,
    /// Expected toggle/selection state.
    pub expect_checked: Option<bool>,
    /// Maximum time to wait for post-action state verification (default 1500 ms, max 10000 ms).
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActionResult {
    pub action_id: String,
    pub status: OutcomeStatus,
    pub tier_used: Option<ActionTier>,
    pub replayed_from_idempotency_cache: bool,
    pub isolation_preserved: bool,
    pub new_state_id: Option<String>,
    pub high_impact: HighImpactKind,
    pub retry_safe: bool,
    pub message: String,
    pub error_code: Option<ErrorCode>,
    pub post_observation_summary: Option<String>,
}

impl ActionResult {
    pub fn blocked(
        action_id: impl Into<String>,
        code: ErrorCode,
        high_impact: HighImpactKind,
        message: impl Into<String>,
    ) -> Self {
        Self {
            action_id: action_id.into(),
            status: OutcomeStatus::Blocked,
            tier_used: None,
            replayed_from_idempotency_cache: false,
            isolation_preserved: true,
            new_state_id: None,
            high_impact,
            retry_safe: false,
            message: message.into(),
            error_code: Some(code),
            post_observation_summary: None,
        }
    }

    pub fn stale(action_id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            action_id: action_id.into(),
            status: OutcomeStatus::StaleState,
            tier_used: None,
            replayed_from_idempotency_cache: false,
            isolation_preserved: true,
            new_state_id: None,
            high_impact: HighImpactKind::None,
            retry_safe: true,
            message: message.into(),
            error_code: Some(ErrorCode::StaleState),
            post_observation_summary: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{ElementSource, UiRole};
    use crate::geometry::PhysicalRect;

    fn sample_button(name: &str) -> UiElement {
        UiElement {
            element_id: "uia_1".into(),
            som_id: Some(1),
            source: ElementSource::Uia,
            role: UiRole::Button,
            name: name.into(),
            automation_id: None,
            class_name: Some("Button".into()),
            uia_runtime_id: None,
            cdp_backend_node_id: None,
            bounds: PhysicalRect::new(0, 0, 80, 30),
            enabled: true,
            offscreen: false,
            is_password: false,
            value_preview: None,
            state_flags: vec![],
            supported_patterns: vec![UiPattern::Invoke],
        }
    }

    #[test]
    fn high_impact_classification_and_non_retry_policy() {
        let apply = sample_button("Apply");
        assert_eq!(
            classify_high_impact(Some(&apply), &ActionKind::Invoke),
            HighImpactKind::None
        );

        let send = sample_button("Send Email");
        assert_eq!(
            classify_high_impact(Some(&send), &ActionKind::Invoke),
            HighImpactKind::SendOrSubmit
        );

        let pay = sample_button("立即支付");
        assert_eq!(
            classify_high_impact(Some(&pay), &ActionKind::Invoke),
            HighImpactKind::PaymentOrTransfer
        );

        let del = sample_button("Delete Account");
        assert_eq!(
            classify_high_impact(Some(&del), &ActionKind::Invoke),
            HighImpactKind::DeleteOrDestructive
        );

        // UnknownOutcome is NEVER retry-safe regardless of impact
        assert!(!OutcomeStatus::UnknownOutcome.is_retry_safe(HighImpactKind::None));
        assert!(!OutcomeStatus::UnknownOutcome.is_retry_safe(HighImpactKind::SendOrSubmit));
        // StaleState happens before dispatch, so re-observe + retry is safe
        assert!(OutcomeStatus::StaleState.is_retry_safe(HighImpactKind::SendOrSubmit));
    }
}
