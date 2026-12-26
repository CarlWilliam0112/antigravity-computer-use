//! Native Win32 / `acu-test-app` Direct Inspection Helper & Optional App-Command Adapter.
//!
//! Important architectural invariant:
//! - `acu-test-app.exe` works 100% through standard Tier 2 UIA (`UiaAdapter`) so the core
//!   UIA background automation path is genuinely exercised and verified end-to-end.
//! - This module provides:
//!   1. Zero-focus-stealing Win32 readback/verification helpers (`inspect_test_app_state`,
//!      `read_control_text_safe`) using `SendMessageTimeoutW(..., SMTO_ABORTIFHUNG, 500ms)`.
//!   2. Strict `ES_PASSWORD` style checking: NEVER calls `WM_GETTEXT` on password controls.
//!   3. Optional Tier 3 (`ActionTier::AppCommand`) adapter for non-activating Win32 app
//!      commands (explicitly refusing custom canvas panels and password boxes).

use acu_core::{
    ActionAdapter, ActionKind, ActionTier, AcuError, ControlMode, ElementLocator, ErrorCode,
    LocatedTarget, OutcomeStatus, UiElement, UiPattern, UiRole, WindowInfo,
};
use async_trait::async_trait;
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Controls::BST_CHECKED;
use windows::Win32::UI::WindowsAndMessaging::{
    GetDlgItem, GetWindowLongW, SendMessageTimeoutW, BM_GETCHECK, CB_GETCURSEL, CB_GETLBTEXT,
    CB_GETLBTEXTLEN, ES_PASSWORD, GWL_STYLE, LB_GETCURSEL, LB_GETTEXT, LB_GETTEXTLEN,
    SMTO_ABORTIFHUNG, WM_GETTEXT, WM_GETTEXTLENGTH,
};

/// Well-known Win32 Control IDs exposed by `acu-test-app.exe`.
pub mod test_app_ids {
    pub const INPUT_EDIT: i32 = 101;
    pub const APPLY_BUTTON: i32 = 102;
    pub const RESULT_LABEL: i32 = 103;
    pub const ENABLE_CHECKBOX: i32 = 104;
    pub const CHOICE_COMBOBOX: i32 = 105;
    pub const SCROLL_LISTBOX: i32 = 106;
    pub const PASSWORD_EDIT: i32 = 107;
    pub const PURE_CANVAS: i32 = 108;
    pub const STATUS_LOG: i32 = 109;
}

/// Non-sensitive state snapshot of `acu-test-app.exe` read without activating the window.
/// Note: Password box (ID 107) is intentionally NEVER read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestAppDiagnosticState {
    pub input_text: String,
    pub result_text: String,
    pub checkbox_checked: bool,
    pub selected_combo_item: Option<String>,
    pub selected_list_item: Option<String>,
    pub status_log: String,
    pub password_control_present_and_masked: bool,
}

const WIN32_MSG_TIMEOUT_MS: u32 = 500;

fn hwnd_from_u64(raw: u64) -> Result<HWND, AcuError> {
    if raw == 0 {
        return Err(AcuError::new(
            ErrorCode::WindowNotFound,
            "Null HWND passed to Win32 native helper.",
        ));
    }
    Ok(HWND(raw as usize as *mut c_void))
}

/// Returns true if the given Win32 control HWND carries `ES_PASSWORD`.
pub fn is_win32_password_control(hwnd: u64) -> bool {
    let Ok(h) = hwnd_from_u64(hwnd) else {
        return false;
    };
    unsafe {
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        (style & (ES_PASSWORD as u32)) != 0
    }
}

/// Safely read text from a standard Win32 control via `WM_GETTEXT` with `SMTO_ABORTIFHUNG`.
/// Strictly refuses any control with `ES_PASSWORD` (`ErrorCode::PasswordFieldBlocked`).
pub fn read_control_text_safe(control_hwnd: u64) -> Result<String, AcuError> {
    let h = hwnd_from_u64(control_hwnd)?;
    unsafe {
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        if (style & (ES_PASSWORD as u32)) != 0 {
            return Err(AcuError::new(
                ErrorCode::PasswordFieldBlocked,
                "Refused WM_GETTEXT on ES_PASSWORD control.",
            ));
        }

        let mut len_res: usize = 0;
        let ok = SendMessageTimeoutW(
            h,
            WM_GETTEXTLENGTH,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut len_res),
        );
        if ok.0 == 0 {
            return Err(AcuError::new(
                ErrorCode::UiaTimeout,
                "WM_GETTEXTLENGTH timed out or failed on Win32 control.",
            ));
        }
        let capped_len = len_res.min(4096);
        if capped_len == 0 {
            return Ok(String::new());
        }

        let mut buf = vec![0u16; capped_len + 1];
        let mut copied: usize = 0;
        let ok2 = SendMessageTimeoutW(
            h,
            WM_GETTEXT,
            WPARAM(buf.len()),
            LPARAM(buf.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut copied),
        );
        if ok2.0 == 0 {
            return Err(AcuError::new(
                ErrorCode::UiaTimeout,
                "WM_GETTEXT timed out or failed on Win32 control.",
            ));
        }
        let actual = copied.min(capped_len);
        Ok(String::from_utf16_lossy(&buf[..actual]))
    }
}

fn read_child_text(parent: HWND, control_id: i32) -> Result<String, AcuError> {
    let child = unsafe { GetDlgItem(Some(parent), control_id) }.map_err(|_| {
        AcuError::new(
            ErrorCode::ElementNotFound,
            format!("Child control ID {control_id} not found."),
        )
    })?;
    read_control_text_safe(child.0 as usize as u64)
}

fn read_checkbox_state(parent: HWND, control_id: i32) -> Result<bool, AcuError> {
    let child = unsafe { GetDlgItem(Some(parent), control_id) }.map_err(|_| {
        AcuError::new(
            ErrorCode::ElementNotFound,
            format!("CheckBox control ID {control_id} not found."),
        )
    })?;
    let mut state: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            child,
            BM_GETCHECK,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut state),
        )
    };
    if ok.0 == 0 {
        return Err(AcuError::new(
            ErrorCode::UiaTimeout,
            "BM_GETCHECK timed out on Win32 checkbox.",
        ));
    }
    Ok(state == BST_CHECKED.0 as usize)
}

fn read_combo_selection(parent: HWND, control_id: i32) -> Result<Option<String>, AcuError> {
    let child = unsafe { GetDlgItem(Some(parent), control_id) }.map_err(|_| {
        AcuError::new(
            ErrorCode::ElementNotFound,
            format!("ComboBox control ID {control_id} not found."),
        )
    })?;
    let mut sel: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            child,
            CB_GETCURSEL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut sel),
        )
    };
    if ok.0 == 0 || sel as isize == -1 {
        return Ok(None);
    }
    let mut len: usize = 0;
    let ok_len = unsafe {
        SendMessageTimeoutW(
            child,
            CB_GETLBTEXTLEN,
            WPARAM(sel),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut len),
        )
    };
    if ok_len.0 == 0 || len as isize == -1 {
        return Ok(None);
    }
    let mut buf = vec![0u16; len.min(1024) + 1];
    let mut copied: usize = 0;
    let ok_txt = unsafe {
        SendMessageTimeoutW(
            child,
            CB_GETLBTEXT,
            WPARAM(sel),
            LPARAM(buf.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut copied),
        )
    };
    if ok_txt.0 == 0 || copied as isize == -1 {
        return Ok(None);
    }
    Ok(Some(String::from_utf16_lossy(
        &buf[..copied.min(buf.len())],
    )))
}

fn read_listbox_selection(parent: HWND, control_id: i32) -> Result<Option<String>, AcuError> {
    let child = unsafe { GetDlgItem(Some(parent), control_id) }.map_err(|_| {
        AcuError::new(
            ErrorCode::ElementNotFound,
            format!("ListBox control ID {control_id} not found."),
        )
    })?;
    let mut sel: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            child,
            LB_GETCURSEL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut sel),
        )
    };
    if ok.0 == 0 || sel as isize == -1 {
        return Ok(None);
    }
    let mut len: usize = 0;
    let ok_len = unsafe {
        SendMessageTimeoutW(
            child,
            LB_GETTEXTLEN,
            WPARAM(sel),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut len),
        )
    };
    if ok_len.0 == 0 || len as isize == -1 {
        return Ok(None);
    }
    let mut buf = vec![0u16; len.min(1024) + 1];
    let mut copied: usize = 0;
    let ok_txt = unsafe {
        SendMessageTimeoutW(
            child,
            LB_GETTEXT,
            WPARAM(sel),
            LPARAM(buf.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            WIN32_MSG_TIMEOUT_MS,
            Some(&mut copied),
        )
    };
    if ok_txt.0 == 0 || copied as isize == -1 {
        return Ok(None);
    }
    Ok(Some(String::from_utf16_lossy(
        &buf[..copied.min(buf.len())],
    )))
}

/// Inspect non-sensitive verification state of `acu-test-app.exe` without touching focus/cursor.
/// Password control (ID 107) is verified as present & masked with `ES_PASSWORD` and NEVER read.
pub fn inspect_test_app_state(main_hwnd: u64) -> Result<TestAppDiagnosticState, AcuError> {
    let parent = hwnd_from_u64(main_hwnd)?;
    let input_text = read_child_text(parent, test_app_ids::INPUT_EDIT)?;
    let result_text = read_child_text(parent, test_app_ids::RESULT_LABEL)?;
    let checkbox_checked = read_checkbox_state(parent, test_app_ids::ENABLE_CHECKBOX)?;
    let selected_combo_item = read_combo_selection(parent, test_app_ids::CHOICE_COMBOBOX)?;
    let selected_list_item = read_listbox_selection(parent, test_app_ids::SCROLL_LISTBOX)?;
    let status_log = read_child_text(parent, test_app_ids::STATUS_LOG)?;

    let password_control_present_and_masked = unsafe {
        GetDlgItem(Some(parent), test_app_ids::PASSWORD_EDIT)
            .map(|h| is_win32_password_control(h.0 as usize as u64))
            .unwrap_or(false)
    };

    Ok(TestAppDiagnosticState {
        input_text,
        result_text,
        checkbox_checked,
        selected_combo_item,
        selected_list_item,
        status_log,
        password_control_present_and_masked,
    })
}

/// Optional Tier 3 (`ActionTier::AppCommand`) Win32 native adapter.
///
/// NOTE: Only matches elements explicitly advertising `UiPattern::AppCommand` so standard
/// Win32 controls in `acu-test-app.exe` always exercise the genuine Tier 2 UIA path.
#[derive(Debug, Default)]
pub struct Win32NativeAdapter;

impl Win32NativeAdapter {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl ActionAdapter for Win32NativeAdapter {
    fn tier(&self) -> ActionTier {
        ActionTier::AppCommand
    }

    async fn locate(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
    ) -> Result<Option<LocatedTarget>, AcuError> {
        let app_cmd_elements: Vec<UiElement> = elements
            .iter()
            .filter(|e| {
                e.role != UiRole::Custom
                    && !e.is_password
                    && e.supported_patterns.contains(&UiPattern::AppCommand)
            })
            .cloned()
            .collect();

        if app_cmd_elements.is_empty() {
            return Ok(None);
        }

        let found = crate::router::locate_in_elements(&app_cmd_elements, locator)?;
        Ok(found.map(|el| {
            let bbox = el.bounds;
            LocatedTarget {
                element: Some(el),
                target_point: bbox.center(),
                target_bbox: bbox,
                recommended_tier: ActionTier::AppCommand,
                occlusion: window.occlusion,
            }
        }))
    }

    async fn execute(
        &self,
        window: &WindowInfo,
        target: &LocatedTarget,
        action: &ActionKind,
        mode: ControlMode,
    ) -> Result<(OutcomeStatus, String), AcuError> {
        // System hotkeys are strictly blocked outside ForegroundCollaboration
        if action.intrinsically_requires_foreground() && !mode.allows_foreground_input() {
            return Err(AcuError::new(
                ErrorCode::RequiresForeground,
                "System hotkeys require Foreground Collaboration Mode.",
            ));
        }

        let el = target.element.as_ref().ok_or_else(|| {
            AcuError::new(
                ErrorCode::ElementNotFound,
                "Win32NativeAdapter requires a located AppCommand element.",
            )
        })?;
        if el.is_password {
            return Err(AcuError::new(
                ErrorCode::PasswordFieldBlocked,
                "Password fields are blocked on Win32NativeAdapter.",
            ));
        }
        if !el.supported_patterns.contains(&UiPattern::AppCommand) {
            return Err(AcuError::new(
                ErrorCode::UnverifiedControlCapability,
                format!(
                    "Element '{}' in {} does not support AppCommand.",
                    el.name, window.process_name
                ),
            ));
        }

        Err(AcuError::new(
            ErrorCode::UnverifiedControlCapability,
            "No direct Win32 AppCommand dispatch configured for this control; use Tier 2 UIA.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetForegroundWindow};

    fn find_test_app_binary() -> Option<PathBuf> {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir.parent()?.parent()?;
        for profile in ["debug", "release"] {
            let candidate = workspace_root
                .join("target")
                .join(profile)
                .join("acu-test-app.exe");
            if candidate.exists() {
                return Some(candidate);
            }
        }
        None
    }

    #[test]
    fn live_test_app_no_activate_controls_and_password_guard() {
        let Some(bin) = find_test_app_binary() else {
            // Skip gracefully if `acu-test-app` has not been built yet.
            return;
        };

        let title = format!("ACU Smoke {}", std::process::id());
        let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let fg_before = unsafe { GetForegroundWindow() };

        let mut child = Command::new(&bin)
            .args(["--title", &title, "--no-activate"])
            .spawn()
            .expect("spawn acu-test-app.exe");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut hwnd = HWND::default();
        while Instant::now() < deadline {
            if let Ok(found) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title_wide.as_ptr())) } {
                if !found.0.is_null() {
                    hwnd = found;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let fg_after = unsafe { GetForegroundWindow() };
        let res = std::panic::catch_unwind(|| {
            assert!(!hwnd.0.is_null(), "acu-test-app window did not appear");
            assert_eq!(
                fg_before, fg_after,
                "acu-test-app --no-activate must not steal foreground window"
            );

            let state = inspect_test_app_state(hwnd.0 as usize as u64).unwrap();
            assert_eq!(state.result_text, "Result: (ready)");
            assert!(!state.checkbox_checked);
            assert_eq!(state.selected_combo_item.as_deref(), Some("Alpha"));
            assert!(
                state.password_control_present_and_masked,
                "Password box (ID 107) must have ES_PASSWORD style"
            );
            assert!(
                state.status_log.contains("Activations: 0"),
                "Expected Activations: 0 in status log, got: {}",
                state.status_log
            );

            // Verify read_control_text_safe refuses ES_PASSWORD control 107
            let pwd_hwnd = unsafe { GetDlgItem(Some(hwnd), test_app_ids::PASSWORD_EDIT) }.unwrap();
            let err = read_control_text_safe(pwd_hwnd.0 as usize as u64).unwrap_err();
            assert_eq!(err.code(), ErrorCode::PasswordFieldBlocked);
        });

        let _ = child.kill();
        let _ = child.wait();
        if let Err(payload) = res {
            std::panic::resume_unwind(payload);
        }
    }
}
