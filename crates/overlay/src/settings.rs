//! Persistent local user settings for cursor theme, cursor size, custom emergency-stop
//! hotkey preset, floating mini control bar visibility, and user allowlist path.
//!
//! Stored under `${COMPUTER_USE_DATA_DIR}` (when set and expanded) or
//! `%APPDATA%\antigravity-computer-use\settings.json`.

use crate::i18n::UiLocale;
use crate::renderer::{palette, Rgba};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Customizable AI cursor aura & accent theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorTheme {
    #[default]
    Cyan,
    Emerald,
    Violet,
    Amber,
}

impl CursorTheme {
    pub fn accent_color(self) -> Rgba {
        match self {
            Self::Cyan => palette::CYAN_BRIGHT,
            Self::Emerald => Rgba::new(0x10, 0xB9, 0x81, 0xFF), // #10B981
            Self::Violet => Rgba::new(0xA8, 0x55, 0xF7, 0xFF),  // #A855F7
            Self::Amber => Rgba::new(0xF5, 0x9E, 0x0B, 0xFF),   // #F59E0B
        }
    }

    pub fn display_name(self, locale: UiLocale) -> &'static str {
        match (locale, self) {
            (UiLocale::ZhHans, Self::Cyan) => "经典青蓝（默认）",
            (UiLocale::ZhHans, Self::Emerald) => "翡翠绿",
            (UiLocale::ZhHans, Self::Violet) => "星云紫",
            (UiLocale::ZhHans, Self::Amber) => "琥珀金",
            (UiLocale::ZhHant, Self::Cyan) => "經典青藍（預設）",
            (UiLocale::ZhHant, Self::Emerald) => "翡翠綠",
            (UiLocale::ZhHant, Self::Violet) => "星雲紫",
            (UiLocale::ZhHant, Self::Amber) => "琥珀金",
            (_, Self::Cyan) => "Cyan (Default)",
            (_, Self::Emerald) => "Emerald",
            (_, Self::Violet) => "Violet",
            (_, Self::Amber) => "Amber Gold",
        }
    }
}

/// Customizable AI cursor scale multiplier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorSizePreset {
    Small,
    #[default]
    Standard,
    Large,
}

impl CursorSizePreset {
    pub fn multiplier(self) -> f32 {
        match self {
            Self::Small => 0.85,
            Self::Standard => 1.0,
            Self::Large => 1.3,
        }
    }

    pub fn display_name(self, locale: UiLocale) -> &'static str {
        match (locale, self) {
            (UiLocale::ZhHans, Self::Small) => "小 (0.85x)",
            (UiLocale::ZhHans, Self::Standard) => "标准 (1.0x)",
            (UiLocale::ZhHans, Self::Large) => "大 (1.3x)",
            (UiLocale::ZhHant, Self::Small) => "小 (0.85x)",
            (UiLocale::ZhHant, Self::Standard) => "標準 (1.0x)",
            (UiLocale::ZhHant, Self::Large) => "大 (1.3x)",
            (_, Self::Small) => "Small (0.85x)",
            (_, Self::Standard) => "Standard (1.0x)",
            (_, Self::Large) => "Large (1.3x)",
        }
    }
}

/// Customizable AI cursor motion & micro-animation speed preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationSpeedPreset {
    #[default]
    Normal,
    Demo,
}

impl AnimationSpeedPreset {
    pub fn animate_ms(&self) -> u32 {
        match self {
            Self::Normal => 260,
            Self::Demo => 750,
        }
    }

    pub fn ripple_scale(&self) -> f64 {
        match self {
            Self::Normal => 1.0,
            Self::Demo => 1.8,
        }
    }

    pub fn display_name(self, locale: UiLocale) -> &'static str {
        match (locale, self) {
            (UiLocale::ZhHans, Self::Normal) => "正常 (260ms)",
            (UiLocale::ZhHans, Self::Demo) => "演示慢速 (750ms)",
            (UiLocale::ZhHant, Self::Normal) => "正常 (260ms)",
            (UiLocale::ZhHant, Self::Demo) => "簡報慢速 (750ms)",
            (_, Self::Normal) => "Normal (260ms)",
            (_, Self::Demo) => "Demo Slow (750ms)",
        }
    }
}

/// Customizable Emergency Stop global hotkey presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyPreset {
    #[default]
    CtrlAltShiftEsc,
    CtrlAltPause,
    CtrlShiftF12,
    AltShiftEsc,
}

impl HotkeyPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::CtrlAltShiftEsc => "Ctrl+Alt+Shift+Esc",
            Self::CtrlAltPause => "Ctrl+Alt+Pause",
            Self::CtrlShiftF12 => "Ctrl+Shift+F12",
            Self::AltShiftEsc => "Alt+Shift+Esc",
        }
    }

    pub const ALL: [Self; 4] = [
        Self::CtrlAltShiftEsc,
        Self::CtrlAltPause,
        Self::CtrlShiftF12,
        Self::AltShiftEsc,
    ];
}

/// User-customizable overlay & local control settings persisted on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlaySettings {
    #[serde(default)]
    pub cursor_theme: CursorTheme,
    #[serde(default)]
    pub cursor_size: CursorSizePreset,
    #[serde(default)]
    pub animation_speed: AnimationSpeedPreset,
    #[serde(default)]
    pub emergency_hotkey: HotkeyPreset,
    #[serde(default = "default_true")]
    pub show_floating_bar: bool,
    #[serde(default)]
    pub auto_probe_controls: bool,
}

fn default_true() -> bool {
    true
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            cursor_theme: CursorTheme::Cyan,
            cursor_size: CursorSizePreset::Standard,
            animation_speed: AnimationSpeedPreset::Normal,
            emergency_hotkey: HotkeyPreset::CtrlAltShiftEsc,
            show_floating_bar: true,
            auto_probe_controls: false,
        }
    }
}

/// Resolve the local per-user config directory (`%APPDATA%\antigravity-computer-use`
/// or `COMPUTER_USE_DATA_DIR` if explicitly configured to an expanded path).
pub fn user_config_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("COMPUTER_USE_DATA_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() && !trimmed.contains("${") {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("antigravity-computer-use");
        }
    }
    std::env::temp_dir().join("antigravity-computer-use")
}

/// Path to `settings.json`.
pub fn settings_file_path() -> PathBuf {
    user_config_dir().join("settings.json")
}

/// Path to user-editable `allowlist.json`.
pub fn allowlist_file_path() -> PathBuf {
    user_config_dir().join("allowlist.json")
}

/// Ensure the config directory and starter `allowlist.json` exist so users can customize easily.
pub fn ensure_config_files_exist() -> PathBuf {
    let dir = user_config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let allow_path = dir.join("allowlist.json");
    if !allow_path.exists() {
        let _ = std::fs::write(
            &allow_path,
            acu_core::CapabilityAllowlist::default_template_json(),
        );
    }
    dir
}

impl OverlaySettings {
    /// Load settings from disk, falling back cleanly to defaults on first run or parse error.
    pub fn load_or_default() -> Self {
        let path = settings_file_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Save settings cleanly to disk.
    pub fn save(&self) {
        let dir = ensure_config_files_exist();
        let path = dir.join("settings.json");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, format!("{json}\n"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_json() {
        let s = OverlaySettings {
            cursor_theme: CursorTheme::Violet,
            cursor_size: CursorSizePreset::Large,
            animation_speed: AnimationSpeedPreset::Demo,
            emergency_hotkey: HotkeyPreset::AltShiftEsc,
            show_floating_bar: false,
            auto_probe_controls: true,
        };
        let raw = serde_json::to_string(&s).unwrap();
        let parsed: OverlaySettings = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, s);
        assert_eq!(parsed.cursor_size.multiplier(), 1.3);
        assert_eq!(parsed.animation_speed.animate_ms(), 750);
        assert!((parsed.animation_speed.ripple_scale() - 1.8).abs() < f64::EPSILON);
        assert!(parsed.auto_probe_controls);
        assert_eq!(parsed.emergency_hotkey.label(), "Alt+Shift+Esc");
    }

    #[test]
    fn animation_speed_preset_defaults_and_localization() {
        let normal = AnimationSpeedPreset::default();
        assert_eq!(normal, AnimationSpeedPreset::Normal);
        assert_eq!(normal.animate_ms(), 260);
        assert!((normal.ripple_scale() - 1.0).abs() < f64::EPSILON);
        assert_eq!(normal.display_name(UiLocale::ZhHans), "正常 (260ms)");
        assert_eq!(normal.display_name(UiLocale::ZhHant), "正常 (260ms)");
        assert_eq!(normal.display_name(UiLocale::En), "Normal (260ms)");

        let demo = AnimationSpeedPreset::Demo;
        assert_eq!(demo.animate_ms(), 750);
        assert!((demo.ripple_scale() - 1.8).abs() < f64::EPSILON);
        assert_eq!(demo.display_name(UiLocale::ZhHans), "演示慢速 (750ms)");
        assert_eq!(demo.display_name(UiLocale::ZhHant), "簡報慢速 (750ms)");
        assert_eq!(demo.display_name(UiLocale::En), "Demo Slow (750ms)");
    }

    #[test]
    fn legacy_settings_json_defaults_new_fields() {
        let legacy = r#"{"cursor_theme":"emerald","cursor_size":"small","emergency_hotkey":"ctrl_shift_f12","show_floating_bar":true}"#;
        let parsed: OverlaySettings = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.cursor_theme, CursorTheme::Emerald);
        assert_eq!(parsed.cursor_size, CursorSizePreset::Small);
        assert_eq!(parsed.animation_speed, AnimationSpeedPreset::Normal);
        assert!(!parsed.auto_probe_controls);
    }
}
