//! Global Emergency Stop hotkey registration via Win32 `RegisterHotKey` with fallback
//! candidates and explicit conflict detection.
//!
//! Runs on the dedicated Win32 GUI message-loop thread, completely independent of MCP/tokio.

use crate::settings::HotkeyPreset;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, VK_ESCAPE, VK_F12, VK_PAUSE,
};

/// Hotkey ID registered with Win32 `RegisterHotKey` on the overlay host window.
pub const EMERGENCY_HOTKEY_ID: i32 = 0xAC01;

/// A candidate global hotkey combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyCandidate {
    pub label: &'static str,
    pub modifiers: HOT_KEY_MODIFIERS,
    pub vk: u32,
}

pub fn candidate_for_preset(preset: HotkeyPreset) -> HotkeyCandidate {
    match preset {
        HotkeyPreset::CtrlAltShiftEsc => HotkeyCandidate {
            label: "Ctrl+Alt+Shift+Esc",
            modifiers: MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            vk: VK_ESCAPE.0 as u32,
        },
        HotkeyPreset::CtrlAltPause => HotkeyCandidate {
            label: "Ctrl+Alt+Pause",
            modifiers: MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            vk: VK_PAUSE.0 as u32,
        },
        HotkeyPreset::CtrlShiftF12 => HotkeyCandidate {
            label: "Ctrl+Shift+F12",
            modifiers: MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            vk: VK_F12.0 as u32,
        },
        HotkeyPreset::AltShiftEsc => HotkeyCandidate {
            label: "Alt+Shift+Esc",
            modifiers: MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            vk: VK_ESCAPE.0 as u32,
        },
    }
}

/// Ordered candidate list for Emergency Stop hotkey registration.
pub fn default_hotkey_candidates() -> [HotkeyCandidate; 3] {
    [
        candidate_for_preset(HotkeyPreset::CtrlAltShiftEsc),
        candidate_for_preset(HotkeyPreset::CtrlAltPause),
        candidate_for_preset(HotkeyPreset::CtrlShiftF12),
    ]
}

/// Active global Emergency Stop hotkey registration owned by the GUI thread.
#[derive(Debug)]
pub struct EmergencyHotkey {
    hwnd: HWND,
    registered: bool,
    active_label: String,
    conflict_warning: Option<String>,
}

impl EmergencyHotkey {
    /// Attempt to register the primary Emergency Stop hotkey, falling back cleanly on conflict.
    pub fn register(hwnd: HWND) -> Self {
        Self::register_with_preferred(hwnd, HotkeyPreset::CtrlAltShiftEsc)
    }

    /// Attempt to register `preferred` first, falling back through default candidates on conflict.
    pub fn register_with_preferred(hwnd: HWND, preferred: HotkeyPreset) -> Self {
        let mut candidates = vec![candidate_for_preset(preferred)];
        for c in default_hotkey_candidates() {
            if c.label != candidates[0].label {
                candidates.push(c);
            }
        }
        let mut conflicts: Vec<String> = Vec::new();

        for candidate in candidates {
            let res = unsafe {
                RegisterHotKey(
                    Some(hwnd),
                    EMERGENCY_HOTKEY_ID,
                    candidate.modifiers,
                    candidate.vk,
                )
            };
            match res {
                Ok(()) => {
                    let conflict_warning = if conflicts.is_empty() {
                        None
                    } else {
                        let msg = format!(
                            "Primary emergency-stop hotkey conflict ({}); fell back to {}",
                            conflicts.join(", "),
                            candidate.label
                        );
                        tracing::warn!("{msg}");
                        Some(msg)
                    };
                    tracing::info!(
                        hotkey = candidate.label,
                        "Registered global Emergency Stop hotkey"
                    );
                    return Self {
                        hwnd,
                        registered: true,
                        active_label: candidate.label.to_string(),
                        conflict_warning,
                    };
                }
                Err(err) => {
                    tracing::warn!(
                        hotkey = candidate.label,
                        error = %err,
                        "Emergency Stop hotkey registration conflicted"
                    );
                    conflicts.push(format!("{}: {}", candidate.label, err.code()));
                }
            }
        }

        let warning = format!(
            "All Emergency Stop hotkey candidates conflicted ({}); use System Tray Emergency Stop",
            conflicts.join("; ")
        );
        tracing::error!("{warning}");
        Self {
            hwnd,
            registered: false,
            active_label: "Unavailable (use System Tray)".to_string(),
            conflict_warning: Some(warning),
        }
    }

    /// Create a disabled placeholder hotkey (for headless/isolated unit tests that opt out).
    pub fn disabled(hwnd: HWND) -> Self {
        Self {
            hwnd,
            registered: false,
            active_label: "Disabled (test mode)".to_string(),
            conflict_warning: None,
        }
    }

    /// Returns `(active_hotkey_label, optional_conflict_warning)`.
    pub fn status(&self) -> (String, Option<String>) {
        (self.active_label.clone(), self.conflict_warning.clone())
    }

    /// Whether a global Win32 hotkey is currently registered.
    pub fn is_registered(&self) -> bool {
        self.registered
    }

    /// Re-register the global Emergency Stop hotkey to a new user-selected preset.
    pub fn re_register(&mut self, preferred: HotkeyPreset) -> Result<String, String> {
        self.unregister();
        let candidate = candidate_for_preset(preferred);
        let res = unsafe {
            RegisterHotKey(
                Some(self.hwnd),
                EMERGENCY_HOTKEY_ID,
                candidate.modifiers,
                candidate.vk,
            )
        };
        match res {
            Ok(()) => {
                self.registered = true;
                self.active_label = candidate.label.to_string();
                self.conflict_warning = None;
                Ok(self.active_label.clone())
            }
            Err(err) => {
                // Fall back to default chain so the user never loses Emergency Stop!
                let fallback = Self::register(self.hwnd);
                self.registered = fallback.registered;
                self.active_label = fallback.active_label.clone();
                let msg = format!(
                    "Hotkey '{}' conflicted ({}); active: {}",
                    candidate.label,
                    err.code(),
                    self.active_label
                );
                self.conflict_warning = Some(msg.clone());
                std::mem::forget(fallback); // ownership transferred to self (prevent double UnregisterHotKey)
                Err(msg)
            }
        }
    }

    /// Explicitly unregister the hotkey (safe to call multiple times).
    pub fn unregister(&mut self) {
        if self.registered {
            let _ = unsafe { UnregisterHotKey(Some(self.hwnd), EMERGENCY_HOTKEY_ID) };
            self.registered = false;
        }
    }
}

impl Drop for EmergencyHotkey {
    fn drop(&mut self) {
        self.unregister();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_candidates_start_with_ctrl_alt_shift_esc() {
        let candidates = default_hotkey_candidates();
        assert_eq!(candidates[0].label, "Ctrl+Alt+Shift+Esc");
        assert_eq!(candidates[0].vk, VK_ESCAPE.0 as u32);
        assert!(candidates[0].modifiers.contains(MOD_CONTROL));
        assert!(candidates[0].modifiers.contains(MOD_ALT));
        assert!(candidates[0].modifiers.contains(MOD_SHIFT));
        assert!(candidates[0].modifiers.contains(MOD_NOREPEAT));
        assert_eq!(candidates.len(), 3);
    }
}
