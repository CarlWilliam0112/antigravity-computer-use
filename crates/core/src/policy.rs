use crate::action::{classify_high_impact, ActionKind, ActionTier, HighImpactKind};
use crate::element::{ElementSource, UiElement, UiPattern, UiRole};
use crate::error::ErrorCode;
use crate::geometry::PhysicalPoint;
use crate::mode::ControlMode;
use crate::window::{WindowIdentity, WindowInfo};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CapabilityKey {
    /// Lowercase executable filename (e.g. `"acu-test-app.exe"`, `"notepad.exe"`).
    pub process_name: String,
    /// Exact version string or prefix wildcard (e.g. `"*"` or `"11.*"`).
    pub version_pattern: String,
    pub control_role: UiRole,
    pub pattern: UiPattern,
}

impl CapabilityKey {
    pub fn new(
        process_name: impl Into<String>,
        version_pattern: impl Into<String>,
        control_role: UiRole,
        pattern: UiPattern,
    ) -> Self {
        Self {
            process_name: process_name.into().to_ascii_lowercase(),
            version_pattern: version_pattern.into(),
            control_role,
            pattern,
        }
    }

    fn matches(
        &self,
        process_name: &str,
        app_version: Option<&str>,
        role: UiRole,
        pattern: UiPattern,
    ) -> bool {
        if self.control_role != role || self.pattern != pattern {
            return false;
        }
        let proc_lc = process_name.to_ascii_lowercase();
        if self.process_name != "*" && self.process_name != proc_lc {
            return false;
        }
        version_matches(&self.version_pattern, app_version)
    }
}

fn version_matches(pattern: &str, actual: Option<&str>) -> bool {
    if pattern == "*" {
        return true;
    }
    let Some(ver) = actual else {
        return false;
    };
    if let Some(prefix) = pattern.strip_suffix('*') {
        ver.starts_with(prefix)
    } else {
        ver == pattern
    }
}

/// JSON-serializable user allowlist configuration stored at `%APPDATA%\antigravity-computer-use\allowlist.json`
/// (or `${COMPUTER_USE_DATA_DIR}\allowlist.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserAllowlistFile {
    #[serde(default)]
    pub allow: Vec<CapabilityKey>,
    #[serde(default)]
    pub deny: Vec<CapabilityKey>,
}

/// Allowlist of `(app, version, control_role, pattern)` verified as non-focus-stealing in Independent Mode.
/// Any combo that violates `IsolationSnapshot` at runtime can be tainted via `taint(...)` and permanently
/// blocked for the remainder of the server lifetime.
#[derive(Debug, Clone, Default)]
pub struct CapabilityAllowlist {
    allowed: Vec<CapabilityKey>,
    denied: Vec<CapabilityKey>,
    tainted: HashSet<(String, UiRole, UiPattern)>,
}

impl CapabilityAllowlist {
    /// Default empirically verified allowlist of non-focus-stealing native Win32/UIA controls.
    /// Unverified third-party/system apps are intentionally omitted so they cleanly route through
    /// user `allowlist.json` or the Safe Auto-Probe workflow. Every execution is still protected
    /// at runtime by pre/post `IsolationSnapshot` verification and automatic capability tainting.
    pub fn default_verified() -> Self {
        let mut list = Self::default();
        // acu-test-app.exe: all empirically verified standard native Win32 UIA controls
        // (excludes Custom pure-canvas panel!)
        for (role, pattern) in [
            (UiRole::Edit, UiPattern::Value),
            (UiRole::Button, UiPattern::Invoke),
            (UiRole::CheckBox, UiPattern::Toggle),
            (UiRole::ComboBox, UiPattern::ExpandCollapse),
            (UiRole::ComboBox, UiPattern::SelectionItem),
            (UiRole::List, UiPattern::Scroll),
            (UiRole::ListItem, UiPattern::SelectionItem),
            (UiRole::ListItem, UiPattern::Scroll),
        ] {
            list.allow(CapabilityKey::new("acu-test-app.exe", "*", role, pattern));
        }

        // notepad.exe: empirically verified non-focus-stealing editor text ValuePattern controls
        for (role, pattern) in [
            (UiRole::Edit, UiPattern::Value),
            (UiRole::Document, UiPattern::Value),
        ] {
            list.allow(CapabilityKey::new("notepad.exe", "*", role, pattern));
        }

        list
    }

    pub fn allow(&mut self, key: CapabilityKey) {
        self.allowed.push(key);
    }

    pub fn deny(&mut self, key: CapabilityKey) {
        self.denied.push(key);
    }

    /// Merge a user-supplied `allowlist.json` configuration (`deny` takes precedence over `allow`).
    pub fn merge_user_config(&mut self, cfg: UserAllowlistFile) {
        for key in cfg.allow {
            self.allow(key);
        }
        for key in cfg.deny {
            self.deny(key);
        }
    }

    /// Parse and merge a JSON string matching `UserAllowlistFile`.
    pub fn load_from_json_str(&mut self, raw: &str) -> Result<usize, String> {
        let cfg: UserAllowlistFile =
            serde_json::from_str(raw).map_err(|e| format!("Invalid allowlist.json: {e}"))?;
        let count = cfg.allow.len() + cfg.deny.len();
        self.merge_user_config(cfg);
        Ok(count)
    }

    /// Starter template written to `%APPDATA%\antigravity-computer-use\allowlist.json` when absent.
    pub fn default_template_json() -> &'static str {
        r#"{
  "allow": [
    {
      "process_name": "example-win32-app.exe",
      "version_pattern": "*",
      "control_role": "button",
      "pattern": "invoke"
    }
  ],
  "deny": []
}
"#
    }

    /// Append a newly probed & user-approved `CapabilityKey` into an `allowlist.json` string,
    /// deduplicating against existing `allow` entries and preserving existing `deny` entries.
    pub fn append_allowed_key_to_json(
        existing_json: &str,
        key: CapabilityKey,
    ) -> Result<String, String> {
        let mut cfg: UserAllowlistFile = if existing_json.trim().is_empty() {
            UserAllowlistFile::default()
        } else {
            serde_json::from_str(existing_json)
                .map_err(|e| format!("Invalid allowlist.json: {e}"))?
        };
        let normalized = CapabilityKey::new(
            key.process_name,
            key.version_pattern,
            key.control_role,
            key.pattern,
        );
        let already_present = cfg.allow.iter().any(|existing| {
            existing
                .process_name
                .eq_ignore_ascii_case(&normalized.process_name)
                && existing.version_pattern == normalized.version_pattern
                && existing.control_role == normalized.control_role
                && existing.pattern == normalized.pattern
        });
        if !already_present {
            cfg.allow.push(normalized);
        }
        let mut serialized = serde_json::to_string_pretty(&cfg)
            .map_err(|e| format!("Failed to serialize allowlist.json: {e}"))?;
        serialized.push('\n');
        Ok(serialized)
    }

    /// Runtime safeguard: if a combo unexpectedly steals foreground/focus/cursor/clipboard,
    /// immediately taint it so subsequent Independent Mode calls block it.
    pub fn taint(&mut self, process_name: &str, role: UiRole, pattern: UiPattern) {
        self.tainted
            .insert((process_name.to_ascii_lowercase(), role, pattern));
    }

    /// Returns `true` if the capability is explicitly denied or has been tainted at runtime.
    pub fn is_denied_or_tainted(
        &self,
        process_name: &str,
        app_version: Option<&str>,
        role: UiRole,
        pattern: UiPattern,
    ) -> bool {
        let proc_lc = process_name.to_ascii_lowercase();
        if self.tainted.contains(&(proc_lc.clone(), role, pattern)) {
            return true;
        }
        self.denied
            .iter()
            .any(|k| k.matches(&proc_lc, app_version, role, pattern))
    }

    /// Returns `true` when the capability is eligible for Safe Auto-Probe
    /// (neither already allowed, nor denied, nor tainted).
    pub fn can_auto_probe(
        &self,
        process_name: &str,
        app_version: Option<&str>,
        role: UiRole,
        pattern: UiPattern,
    ) -> bool {
        if self.is_denied_or_tainted(process_name, app_version, role, pattern) {
            return false;
        }
        let proc_lc = process_name.to_ascii_lowercase();
        !self
            .allowed
            .iter()
            .any(|k| k.matches(&proc_lc, app_version, role, pattern))
    }

    pub fn is_allowed(
        &self,
        process_name: &str,
        app_version: Option<&str>,
        role: UiRole,
        pattern: UiPattern,
    ) -> bool {
        if self.is_denied_or_tainted(process_name, app_version, role, pattern) {
            return false;
        }
        let proc_lc = process_name.to_ascii_lowercase();
        self.allowed
            .iter()
            .any(|k| k.matches(&proc_lc, app_version, role, pattern))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Proceed {
        tier: ActionTier,
        high_impact: HighImpactKind,
    },
    RequiresForeground {
        reason: String,
    },
    RequiresUserConfirmation {
        tier: ActionTier,
        high_impact: HighImpactKind,
        summary: String,
    },
    Unsupported {
        code: ErrorCode,
        reason: String,
    },
}

/// Pre/post OS state snapshot used to mathematically verify Independent Mode isolation invariants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolationSnapshot {
    pub foreground_hwnd: u64,
    pub foreground_focus_hwnd: u64,
    pub real_cursor_pos: PhysicalPoint,
    pub clipboard_sequence_number: u32,
    pub target_identity: WindowIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolationViolation {
    pub reasons: Vec<String>,
}

impl IsolationSnapshot {
    /// Verify that foreground window, keyboard focus, real mouse position, clipboard sequence,
    /// and target window identity were NOT disturbed.
    pub fn verify_preserved(&self, after: &IsolationSnapshot) -> Result<(), IsolationViolation> {
        let mut reasons = Vec::new();
        if self.foreground_hwnd != after.foreground_hwnd {
            reasons.push(format!(
                "foreground HWND changed: 0x{:X} -> 0x{:X}",
                self.foreground_hwnd, after.foreground_hwnd
            ));
        }
        if self.foreground_focus_hwnd != after.foreground_focus_hwnd {
            reasons.push(format!(
                "keyboard focus HWND changed: 0x{:X} -> 0x{:X}",
                self.foreground_focus_hwnd, after.foreground_focus_hwnd
            ));
        }
        if self.real_cursor_pos != after.real_cursor_pos {
            reasons.push(format!(
                "real mouse cursor moved: ({},{}) -> ({},{})",
                self.real_cursor_pos.x,
                self.real_cursor_pos.y,
                after.real_cursor_pos.x,
                after.real_cursor_pos.y
            ));
        }
        if self.clipboard_sequence_number != after.clipboard_sequence_number {
            reasons.push(format!(
                "clipboard sequence mutated: {} -> {}",
                self.clipboard_sequence_number, after.clipboard_sequence_number
            ));
        }
        if self.target_identity != after.target_identity {
            reasons.push("target window identity changed mid-action".to_string());
        }
        if reasons.is_empty() {
            Ok(())
        } else {
            Err(IsolationViolation { reasons })
        }
    }

    /// Live Independent-Mode verifier: permits the USER to move their own real mouse or switch
    /// between their own apps freely while AI operates a background target, while STRICTLY
    /// catching any focus/foreground hijack by the target window, clipboard mutation, or identity drift.
    pub fn verify_no_target_hijack(
        &self,
        after: &IsolationSnapshot,
    ) -> Result<(), IsolationViolation> {
        let mut reasons = Vec::new();
        let target_hwnd = after.target_identity.hwnd;
        if self.foreground_hwnd != target_hwnd && after.foreground_hwnd == target_hwnd {
            reasons.push(format!(
                "target window 0x{:X} stole foreground from 0x{:X}",
                target_hwnd, self.foreground_hwnd
            ));
        }
        if self.foreground_focus_hwnd != target_hwnd && after.foreground_focus_hwnd == target_hwnd {
            reasons.push(format!(
                "target window 0x{:X} stole keyboard focus from 0x{:X}",
                target_hwnd, self.foreground_focus_hwnd
            ));
        }
        if self.clipboard_sequence_number != after.clipboard_sequence_number {
            reasons.push(format!(
                "clipboard sequence mutated: {} -> {}",
                self.clipboard_sequence_number, after.clipboard_sequence_number
            ));
        }
        if self.target_identity != after.target_identity {
            reasons.push("target window identity changed mid-action".to_string());
        }
        if reasons.is_empty() {
            Ok(())
        } else {
            Err(IsolationViolation { reasons })
        }
    }
}

/// Evaluates Step 3 (Decide) of the 7-step execution pipeline.
/// Strictly enforces server-side `ControlMode`, `CapabilityAllowlist`, password guards,
/// and high-impact confirmation requirements.
#[derive(Debug, Clone)]
pub struct PolicyEngine {
    pub allowlist: CapabilityAllowlist,
}

impl Default for PolicyEngine {
    fn default() -> Self {
        Self {
            allowlist: CapabilityAllowlist::default_verified(),
        }
    }
}

impl PolicyEngine {
    pub fn new(allowlist: CapabilityAllowlist) -> Self {
        Self { allowlist }
    }

    /// Decide the routing tier or refusal reason for a located element + action under `mode`.
    pub fn decide(
        &self,
        mode: ControlMode,
        window: &WindowInfo,
        element: Option<&UiElement>,
        action: &ActionKind,
        has_authorized_cdp: bool,
    ) -> PolicyDecision {
        if !mode.is_supported_v1() {
            return PolicyDecision::Unsupported {
                code: ErrorCode::UnsupportedInV1,
                reason: "ControlMode::Isolation is a documented v2 boundary and not enabled in v1."
                    .into(),
            };
        }

        if window.is_elevated {
            return PolicyDecision::Unsupported {
                code: ErrorCode::ElevationMismatch,
                reason: format!(
                    "Target window '{}' (PID {}) is elevated (UIPI blocked).",
                    window.process_name, window.identity.pid
                ),
            };
        }

        if let Some(el) = element {
            if el.is_password {
                return PolicyDecision::Unsupported {
                    code: ErrorCode::PasswordFieldBlocked,
                    reason: "Password fields cannot be inspected or automated.".into(),
                };
            }
        }

        let high_impact = classify_high_impact(element, action);

        // Tier selection following strict 4-tier hybrid priority:
        // (1) App API / Authorized CDP DOM -> (2) Verified UIA Pattern -> (3) App Command -> (4) Foreground Coords
        let selected_tier = self.select_tier(mode, window, element, action, has_authorized_cdp);

        match selected_tier {
            Ok(tier) => {
                if high_impact.is_high_impact() {
                    let target_desc = element
                        .map(|e| format!("{:?} '{}'", e.role, e.name))
                        .unwrap_or_else(|| "coordinates".into());
                    PolicyDecision::RequiresUserConfirmation {
                        tier,
                        high_impact,
                        summary: format!(
                            "High-impact action ({:?}): {} on {} in {}",
                            high_impact,
                            action.short_label(),
                            target_desc,
                            window.process_name
                        ),
                    }
                } else {
                    PolicyDecision::Proceed { tier, high_impact }
                }
            }
            Err(decision) => decision,
        }
    }

    fn select_tier(
        &self,
        mode: ControlMode,
        window: &WindowInfo,
        element: Option<&UiElement>,
        action: &ActionKind,
        has_authorized_cdp: bool,
    ) -> Result<ActionTier, PolicyDecision> {
        // Explicit coordinate / drag / hotkey actions ALWAYS require ForegroundCollaboration
        if action.intrinsically_requires_foreground() {
            return if mode.allows_foreground_input() {
                Ok(ActionTier::ForegroundCoords)
            } else {
                Err(PolicyDecision::RequiresForeground {
                    reason: format!(
                        "Action '{}' requires real foreground input and is blocked in Independent Mode. Click '切前台' on the floating control bar or '授权前台协作模式' in the system tray to authorize Foreground Collaboration Mode locally.",
                        action.short_label()
                    ),
                })
            };
        }

        // Tier 1: Authorized Browser CDP DOM
        if has_authorized_cdp {
            if let Some(el) = element {
                if el.source == ElementSource::CdpDom
                    && el.supported_patterns.contains(&UiPattern::CdpDom)
                {
                    return Ok(ActionTier::AppApiOrCdp);
                }
            }
        }

        // Tier 2: Verified non-focus-stealing UIA patterns
        if let (Some(el), Some(req_pattern)) = (element, action.required_uia_pattern()) {
            let pattern_supported = el.supported_patterns.contains(&req_pattern)
                || (matches!(action, ActionKind::Select { .. })
                    && el.supported_patterns.contains(&UiPattern::ExpandCollapse));

            if pattern_supported {
                if mode == ControlMode::Independent {
                    let effective_pattern = if el.supported_patterns.contains(&req_pattern) {
                        req_pattern
                    } else {
                        UiPattern::ExpandCollapse
                    };
                    if self.allowlist.is_allowed(
                        &window.process_name,
                        window.app_version.as_deref(),
                        el.role,
                        effective_pattern,
                    ) {
                        return Ok(ActionTier::UiaPattern);
                    } else {
                        return Err(PolicyDecision::Unsupported {
                            code: ErrorCode::UnverifiedControlCapability,
                            reason: format!(
                                "Control ({}, {:?}, {:?}) is not in the verified non-focus-stealing Independent Mode allowlist. Click '切前台' on the floating bar / tray to authorize Foreground Collaboration Mode, or add it to allowlist.json.",
                                window.process_name, el.role, effective_pattern
                            ),
                        });
                    }
                } else {
                    // ForegroundCollaboration may use UIA patterns even if unverified for non-focus-stealing
                    return Ok(ActionTier::UiaPattern);
                }
            }

            // Custom-painted / pure-canvas / pattern-less controls:
            // In Independent Mode -> strictly BLOCK with RequiresForeground (NEVER auto-fallback!).
            if !mode.allows_foreground_input() {
                return Err(PolicyDecision::RequiresForeground {
                    reason: format!(
                        "Element '{}' ({:?}) does not expose required UIA pattern {:?} (e.g. custom-painted canvas). Blocked in Independent Mode; never auto-falling back to Foreground Mode.",
                        el.name, el.role, req_pattern
                    ),
                });
            }
            return Ok(ActionTier::ForegroundCoords);
        }

        // No UIA/CDP element (e.g. OCR/coordinate-only locator)
        if mode.allows_foreground_input() {
            Ok(ActionTier::ForegroundCoords)
        } else {
            Err(PolicyDecision::RequiresForeground {
                reason: "Target has no background API/CDP/UIA control; requires Foreground Collaboration Mode.".into(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::PhysicalRect;
    use crate::window::WindowOcclusion;

    fn test_window(proc_name: &str) -> WindowInfo {
        WindowInfo {
            identity: WindowIdentity::new(0x1234, 4242, 133_000_000),
            title: "Antigravity Computer-Use Test App".into(),
            class_name: "AcuTestApp".into(),
            process_name: proc_name.into(),
            app_version: Some("0.1.0".into()),
            bounds: PhysicalRect::new(100, 100, 900, 700),
            client_bounds: PhysicalRect::new(108, 132, 892, 692),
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

    fn element(role: UiRole, name: &str, patterns: Vec<UiPattern>, is_password: bool) -> UiElement {
        UiElement {
            element_id: "uia_1".into(),
            som_id: Some(1),
            source: ElementSource::Uia,
            role,
            name: name.into(),
            automation_id: None,
            class_name: None,
            uia_runtime_id: None,
            cdp_backend_node_id: None,
            bounds: PhysicalRect::new(150, 150, 300, 180),
            enabled: true,
            offscreen: false,
            is_password,
            value_preview: None,
            state_flags: vec![],
            supported_patterns: patterns,
        }
    }

    #[test]
    fn independent_mode_allows_verified_uia_and_blocks_canvas_and_coords() {
        let engine = PolicyEngine::default();
        let win = test_window("acu-test-app.exe");

        // Verified Edit ValuePattern -> Proceed Tier 2
        let edit = element(
            UiRole::Edit,
            "Test Input Box",
            vec![UiPattern::Value],
            false,
        );
        assert_eq!(
            engine.decide(
                ControlMode::Independent,
                &win,
                Some(&edit),
                &ActionKind::SetValue {
                    text: "hello".into()
                },
                false
            ),
            PolicyDecision::Proceed {
                tier: ActionTier::UiaPattern,
                high_impact: HighImpactKind::None
            }
        );

        // Custom-painted pure canvas (no UIA patterns) -> RequiresForeground in Independent
        let canvas = element(UiRole::Custom, "Canvas Action", vec![], false);
        assert!(matches!(
            engine.decide(
                ControlMode::Independent,
                &win,
                Some(&canvas),
                &ActionKind::Invoke,
                false
            ),
            PolicyDecision::RequiresForeground { .. }
        ));

        // Same canvas in ForegroundCollaboration -> Proceed Tier 4
        assert_eq!(
            engine.decide(
                ControlMode::ForegroundCollaboration,
                &win,
                Some(&canvas),
                &ActionKind::Invoke,
                false
            ),
            PolicyDecision::Proceed {
                tier: ActionTier::ForegroundCoords,
                high_impact: HighImpactKind::None
            }
        );

        // Unverified third-party app -> UnverifiedControlCapability
        let unknown_win = test_window("mystery-app.exe");
        let btn = element(UiRole::Button, "OK", vec![UiPattern::Invoke], false);
        assert!(matches!(
            engine.decide(
                ControlMode::Independent,
                &unknown_win,
                Some(&btn),
                &ActionKind::Invoke,
                false
            ),
            PolicyDecision::Unsupported {
                code: ErrorCode::UnverifiedControlCapability,
                ..
            }
        ));

        // Password field -> PasswordFieldBlocked even in Foreground mode
        let pwd = element(UiRole::Edit, "Secret Field", vec![UiPattern::Value], true);
        assert!(matches!(
            engine.decide(
                ControlMode::ForegroundCollaboration,
                &win,
                Some(&pwd),
                &ActionKind::SetValue { text: "x".into() },
                false
            ),
            PolicyDecision::Unsupported {
                code: ErrorCode::PasswordFieldBlocked,
                ..
            }
        ));
    }

    #[test]
    fn runtime_taint_blocks_previously_allowed_control() {
        let mut engine = PolicyEngine::default();
        let win = test_window("acu-test-app.exe");
        let btn = element(UiRole::Button, "Apply", vec![UiPattern::Invoke], false);
        assert!(matches!(
            engine.decide(
                ControlMode::Independent,
                &win,
                Some(&btn),
                &ActionKind::Invoke,
                false
            ),
            PolicyDecision::Proceed { .. }
        ));
        engine
            .allowlist
            .taint("acu-test-app.exe", UiRole::Button, UiPattern::Invoke);
        assert!(matches!(
            engine.decide(
                ControlMode::Independent,
                &win,
                Some(&btn),
                &ActionKind::Invoke,
                false
            ),
            PolicyDecision::Unsupported {
                code: ErrorCode::UnverifiedControlCapability,
                ..
            }
        ));
    }

    #[test]
    fn isolation_snapshot_detects_any_focus_pointer_or_clipboard_leak() {
        let id = WindowIdentity::new(0x200, 99, 555);
        let base = IsolationSnapshot {
            foreground_hwnd: 0x100,
            foreground_focus_hwnd: 0x101,
            real_cursor_pos: PhysicalPoint::new(500, 400),
            clipboard_sequence_number: 7,
            target_identity: id.clone(),
        };
        assert!(base.verify_preserved(&base).is_ok());

        let mut moved = base.clone();
        moved.real_cursor_pos.x += 1;
        moved.foreground_hwnd = 0x200;
        let err = base.verify_preserved(&moved).unwrap_err();
        assert_eq!(err.reasons.len(), 2);
    }

    #[test]
    fn default_verified_restricts_to_empirically_verified_apps_only() {
        let list = CapabilityAllowlist::default_verified();

        // Empirically verified: acu-test-app.exe standard controls & notepad.exe Edit/Document Value
        assert!(list.is_allowed("acu-test-app.exe", None, UiRole::Edit, UiPattern::Value));
        assert!(list.is_allowed("acu-test-app.exe", None, UiRole::Button, UiPattern::Invoke));
        assert!(list.is_allowed("notepad.exe", None, UiRole::Edit, UiPattern::Value));
        assert!(list.is_allowed("notepad.exe", None, UiRole::Document, UiPattern::Value));

        // Unverified apps must NOT be in default_verified() so they go through allowlist.json or Safe Auto-Probe
        for proc_name in [
            "mspaint.exe",
            "taskmgr.exe",
            "wordpad.exe",
            "calc.exe",
            "calculatorapp.exe",
            "explorer.exe",
        ] {
            assert!(
                !list.is_allowed(proc_name, None, UiRole::Button, UiPattern::Invoke),
                "{proc_name} Button/Invoke should not be in default_verified()"
            );
            assert!(
                list.can_auto_probe(proc_name, None, UiRole::Button, UiPattern::Invoke),
                "{proc_name} Button/Invoke should be eligible for Safe Auto-Probe"
            );
        }
        assert!(!list.is_allowed("notepad.exe", None, UiRole::Button, UiPattern::Invoke));
    }

    #[test]
    fn auto_probe_and_denied_or_tainted_helpers_cover_all_states() {
        let mut list = CapabilityAllowlist::default_verified();

        // Already allowed -> not denied/tainted, cannot auto-probe
        assert!(!list.is_denied_or_tainted(
            "acu-test-app.exe",
            None,
            UiRole::Button,
            UiPattern::Invoke
        ));
        assert!(!list.can_auto_probe("acu-test-app.exe", None, UiRole::Button, UiPattern::Invoke));

        // Unknown -> not denied/tainted, can auto-probe
        assert!(!list.is_denied_or_tainted(
            "calc.exe",
            Some("11.2401"),
            UiRole::Button,
            UiPattern::Invoke
        ));
        assert!(list.can_auto_probe(
            "calc.exe",
            Some("11.2401"),
            UiRole::Button,
            UiPattern::Invoke
        ));

        // Explicitly denied -> denied_or_tainted = true, can_auto_probe = false
        list.deny(CapabilityKey::new(
            "calc.exe",
            "11.*",
            UiRole::Button,
            UiPattern::Invoke,
        ));
        assert!(list.is_denied_or_tainted(
            "calc.exe",
            Some("11.2401"),
            UiRole::Button,
            UiPattern::Invoke
        ));
        assert!(!list.can_auto_probe(
            "calc.exe",
            Some("11.2401"),
            UiRole::Button,
            UiPattern::Invoke
        ));

        // Tainted -> denied_or_tainted = true, can_auto_probe = false, is_allowed = false
        list.taint("notepad.exe", UiRole::Edit, UiPattern::Value);
        assert!(list.is_denied_or_tainted("notepad.exe", None, UiRole::Edit, UiPattern::Value));
        assert!(!list.can_auto_probe("notepad.exe", None, UiRole::Edit, UiPattern::Value));
        assert!(!list.is_allowed("notepad.exe", None, UiRole::Edit, UiPattern::Value));
    }

    #[test]
    fn append_allowed_key_to_json_persists_deduplicates_and_preserves_deny() {
        let key1 = CapabilityKey::new("Calc.EXE", "*", UiRole::Button, UiPattern::Invoke);
        let from_empty = CapabilityAllowlist::append_allowed_key_to_json("", key1.clone())
            .expect("empty json should initialize cleanly");
        let parsed: UserAllowlistFile = serde_json::from_str(&from_empty).unwrap();
        assert_eq!(parsed.allow.len(), 1);
        assert_eq!(parsed.allow[0].process_name, "calc.exe");
        assert!(parsed.deny.is_empty());

        // Deduplicates duplicate entry regardless of case
        let deduped = CapabilityAllowlist::append_allowed_key_to_json(&from_empty, key1)
            .expect("dedup should succeed");
        let parsed_dedup: UserAllowlistFile = serde_json::from_str(&deduped).unwrap();
        assert_eq!(parsed_dedup.allow.len(), 1);

        // Preserves existing deny entries while appending a new allow key
        let with_deny = r#"{
  "allow": [],
  "deny": [
    {
      "process_name": "danger.exe",
      "version_pattern": "*",
      "control_role": "button",
      "pattern": "invoke"
    }
  ]
}"#;
        let updated = CapabilityAllowlist::append_allowed_key_to_json(
            with_deny,
            CapabilityKey::new("explorer.exe", "*", UiRole::List, UiPattern::Scroll),
        )
        .expect("append with deny should succeed");

        let mut list = CapabilityAllowlist::default();
        let loaded = list.load_from_json_str(&updated).unwrap();
        assert_eq!(loaded, 2);
        assert!(list.is_allowed("explorer.exe", None, UiRole::List, UiPattern::Scroll));
        assert!(list.is_denied_or_tainted("danger.exe", None, UiRole::Button, UiPattern::Invoke));

        // Invalid JSON returns Err
        assert!(CapabilityAllowlist::append_allowed_key_to_json(
            "{not valid json",
            CapabilityKey::new("a.exe", "*", UiRole::Button, UiPattern::Invoke),
        )
        .is_err());
    }
}
