//! UIA control-type mapping, password guard, RuntimeId extraction, and verified
//! non-focus-stealing UIA pattern execution (`Invoke`, `Value`, `Toggle`,
//! `SelectionItem`, `ExpandCollapse`, `Scroll`).
//!
//! Runs EXCLUSIVELY on the dedicated COM MTA UIA worker thread (`uia_worker.rs`).

use crate::window_enum::get_window_class_name;
use acu_core::{
    enforce_password_redaction, sanitize_untrusted_text, ActionKind, AcuError, ElementSource,
    ErrorCode, PhysicalRect, UiElement, UiPattern, UiRole,
};
use std::ffi::c_void;
use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{
    SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
};
use windows::Win32::UI::Accessibility::{
    ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
    ExpandCollapseState_PartiallyExpanded, IUIAutomation, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationScrollPattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
    ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, ToggleState_Indeterminate,
    ToggleState_Off, ToggleState_On, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId, UIA_CustomControlTypeId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_ExpandCollapsePatternId, UIA_HyperlinkControlTypeId,
    UIA_InvokePatternId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
    UIA_MenuItemControlTypeId, UIA_PaneControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_ScrollBarControlTypeId, UIA_ScrollPatternId, UIA_SelectionItemPatternId,
    UIA_TabItemControlTypeId, UIA_TextControlTypeId, UIA_TogglePatternId, UIA_ValuePatternId,
    UIA_WindowControlTypeId, UIA_CONTROLTYPE_ID,
};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    GetDlgCtrlID, GetParent, GetWindowLongW, SendMessageTimeoutW, GWL_STYLE, SMTO_ABORTIFHUNG,
    SMTO_NORMAL, WM_COMMAND, WM_GETTEXT, WM_GETTEXTLENGTH, WM_SETTEXT,
};

/// Win32 `ES_PASSWORD` edit style bit (`0x0020`).
const ES_PASSWORD_STYLE: u32 = 0x0020;
/// Win32 `ES_READONLY` edit style bit (`0x0800`).
const ES_READONLY_STYLE: u32 = 0x0800;

// Standard Win32 control message & notification constants (strictly non-activating).
const EN_CHANGE_CODE: u16 = 0x0300;
const BN_CLICKED_CODE: u16 = 0;
const CBN_SELCHANGE_CODE: u16 = 1;
const LBN_SELCHANGE_CODE: u16 = 1;

const BS_TYPEMASK_BITS: u32 = 0x000F;
const BS_CHECKBOX_STYLE: u32 = 0x0002;
const BS_AUTOCHECKBOX_STYLE: u32 = 0x0003;
const BS_3STATE_STYLE: u32 = 0x0005;
const BS_AUTO3STATE_STYLE: u32 = 0x0006;

const BM_GETCHECK_MSG: u32 = 0x00F0;
const BM_SETCHECK_MSG: u32 = 0x00F1;
const BST_UNCHECKED_VAL: usize = 0;
const BST_CHECKED_VAL: usize = 1;

const CB_GETCOUNT_MSG: u32 = 0x0146;
const CB_GETCURSEL_MSG: u32 = 0x0147;
const CB_GETLBTEXT_MSG: u32 = 0x0148;
const CB_GETLBTEXTLEN_MSG: u32 = 0x0149;
const CB_SETCURSEL_MSG: u32 = 0x014E;

const LB_SETCURSEL_MSG: u32 = 0x0186;
const LB_GETCURSEL_MSG: u32 = 0x0188;
const LB_GETTEXT_MSG: u32 = 0x0189;
const LB_GETTEXTLEN_MSG: u32 = 0x018A;
const LB_GETCOUNT_MSG: u32 = 0x018B;
const LB_GETTOPINDEX_MSG: u32 = 0x018E;
const LB_SETTOPINDEX_MSG: u32 = 0x0197;

const WIN32_MSG_TIMEOUT_MS: u32 = 500;

#[inline]
pub(crate) fn bstr_to_string(b: &BSTR) -> String {
    String::from_utf16_lossy(b)
}

/// Map UIA `CONTROLTYPE_ID` to `acu_core::UiRole`.
#[allow(non_upper_case_globals)]
pub(crate) fn map_control_type(ct: UIA_CONTROLTYPE_ID) -> UiRole {
    match ct {
        UIA_WindowControlTypeId => UiRole::Window,
        UIA_ButtonControlTypeId => UiRole::Button,
        UIA_EditControlTypeId => UiRole::Edit,
        UIA_TextControlTypeId => UiRole::Text,
        UIA_CheckBoxControlTypeId => UiRole::CheckBox,
        UIA_RadioButtonControlTypeId => UiRole::RadioButton,
        UIA_ComboBoxControlTypeId => UiRole::ComboBox,
        UIA_ListControlTypeId => UiRole::List,
        UIA_ListItemControlTypeId => UiRole::ListItem,
        UIA_MenuItemControlTypeId => UiRole::MenuItem,
        UIA_TabItemControlTypeId => UiRole::TabItem,
        UIA_HyperlinkControlTypeId => UiRole::Hyperlink,
        UIA_DocumentControlTypeId => UiRole::Document,
        UIA_ScrollBarControlTypeId => UiRole::ScrollBar,
        UIA_PaneControlTypeId => UiRole::Pane,
        UIA_CustomControlTypeId => UiRole::Custom,
        _ => UiRole::Unknown,
    }
}

/// Extract UIA `RuntimeId` SAFEARRAY as a stable dot-separated string (e.g. `"42.198432.4.1"`).
pub(crate) unsafe fn read_runtime_id(el: &IUIAutomationElement) -> Option<String> {
    let psa: *mut SAFEARRAY = el.GetRuntimeId().ok()?;
    if psa.is_null() {
        return None;
    }

    let mut parts = Vec::new();
    if let (Ok(lb), Ok(ub)) = (SafeArrayGetLBound(psa, 1), SafeArrayGetUBound(psa, 1)) {
        for idx in lb..=ub {
            let mut val: i32 = 0;
            if SafeArrayGetElement(psa, &idx, &mut val as *mut i32 as *mut c_void).is_ok() {
                parts.push(val.to_string());
            }
        }
    }
    let _ = SafeArrayDestroy(psa);

    if parts.is_empty() {
        None
    } else {
        Some(parts.join("."))
    }
}

/// Check if a UIA element is a password field via BOTH `CurrentIsPassword` AND Win32 `ES_PASSWORD`.
pub(crate) unsafe fn is_element_password(el: &IUIAutomationElement) -> bool {
    if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
        return true;
    }
    if let Ok(native_hwnd) = el.CurrentNativeWindowHandle() {
        let hwnd = HWND(native_hwnd.0);
        if !hwnd.0.is_null() {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            if (style & ES_PASSWORD_STYLE) != 0 {
                return true;
            }
        }
    }
    false
}

/// Extract a full `UiElement` snapshot from a live `IUIAutomationElement`.
///
/// PASSWORD INVARIANT: When `is_password == true`, `IUIAutomationValuePattern::CurrentValue`
/// is NEVER called, and `value_preview` is guaranteed `None`.
pub(crate) unsafe fn extract_ui_element(
    el: &IUIAutomationElement,
    element_index: usize,
    next_som_id: &mut u32,
) -> UiElement {
    let role = el
        .CurrentControlType()
        .map(map_control_type)
        .unwrap_or(UiRole::Unknown);
    let name = el
        .CurrentName()
        .map(|b| bstr_to_string(&b))
        .unwrap_or_default();
    let automation_id = el
        .CurrentAutomationId()
        .ok()
        .map(|b| bstr_to_string(&b))
        .filter(|s| !s.is_empty());
    let class_name = el
        .CurrentClassName()
        .ok()
        .map(|b| bstr_to_string(&b))
        .filter(|s| !s.is_empty());
    let bounds = el
        .CurrentBoundingRectangle()
        .map(|r| PhysicalRect::new(r.left, r.top, r.right, r.bottom))
        .unwrap_or_default();
    let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
    let offscreen = el
        .CurrentIsOffscreen()
        .map(|b| b.as_bool())
        .unwrap_or(false);
    let is_password = is_element_password(el);
    let uia_runtime_id = read_runtime_id(el);

    let mut supported_patterns = Vec::new();
    let mut state_flags = Vec::new();
    let mut value_preview: Option<String> = None;

    if el.GetCurrentPattern(UIA_InvokePatternId).is_ok() {
        supported_patterns.push(UiPattern::Invoke);
    }

    if let Ok(unk) = el.GetCurrentPattern(UIA_ValuePatternId) {
        supported_patterns.push(UiPattern::Value);
        // STRICT PASSWORD SAFETY: Never read CurrentValue on password fields!
        if !is_password {
            if let Ok(val_pat) = unk.cast::<IUIAutomationValuePattern>() {
                if let Ok(v) = val_pat.CurrentValue() {
                    value_preview = Some(sanitize_untrusted_text(&bstr_to_string(&v), 256));
                }
            }
        }
    }

    if let Ok(unk) = el.GetCurrentPattern(UIA_TogglePatternId) {
        supported_patterns.push(UiPattern::Toggle);
        if let Ok(tog) = unk.cast::<IUIAutomationTogglePattern>() {
            if let Ok(st) = tog.CurrentToggleState() {
                if st == ToggleState_On {
                    state_flags.push("checked".into());
                } else if st == ToggleState_Off {
                    state_flags.push("unchecked".into());
                } else if st == ToggleState_Indeterminate {
                    state_flags.push("indeterminate".into());
                }
            }
        }
    }

    if let Ok(unk) = el.GetCurrentPattern(UIA_SelectionItemPatternId) {
        supported_patterns.push(UiPattern::SelectionItem);
        if let Ok(sel) = unk.cast::<IUIAutomationSelectionItemPattern>() {
            if sel
                .CurrentIsSelected()
                .map(|b| b.as_bool())
                .unwrap_or(false)
            {
                state_flags.push("selected".into());
            }
        }
    }

    if let Ok(unk) = el.GetCurrentPattern(UIA_ExpandCollapsePatternId) {
        supported_patterns.push(UiPattern::ExpandCollapse);
        if let Ok(ec) = unk.cast::<IUIAutomationExpandCollapsePattern>() {
            if let Ok(st) = ec.CurrentExpandCollapseState() {
                if st == ExpandCollapseState_Expanded {
                    state_flags.push("expanded".into());
                } else if st == ExpandCollapseState_Collapsed {
                    state_flags.push("collapsed".into());
                } else if st == ExpandCollapseState_PartiallyExpanded {
                    state_flags.push("partially_expanded".into());
                }
            }
        }
    }

    if el.GetCurrentPattern(UIA_ScrollPatternId).is_ok() {
        supported_patterns.push(UiPattern::Scroll);
    }

    // Assign Set-of-Mark ID to visible non-password interactive or labeled child controls.
    let assign_som = !is_password
        && !offscreen
        && !bounds.is_empty()
        && role != UiRole::Window
        && (!supported_patterns.is_empty()
            || matches!(
                role,
                UiRole::Button
                    | UiRole::Edit
                    | UiRole::CheckBox
                    | UiRole::RadioButton
                    | UiRole::ComboBox
                    | UiRole::List
                    | UiRole::ListItem
                    | UiRole::Custom
                    | UiRole::Hyperlink
                    | UiRole::TabItem
                    | UiRole::MenuItem
            ));

    let som_id = if assign_som {
        let id = *next_som_id;
        *next_som_id += 1;
        Some(id)
    } else {
        None
    };

    let mut ui_el = UiElement {
        element_id: format!("uia_{element_index}"),
        som_id,
        source: ElementSource::Uia,
        role,
        name,
        automation_id,
        class_name,
        uia_runtime_id,
        cdp_backend_node_id: None,
        bounds,
        enabled,
        offscreen,
        is_password,
        value_preview,
        state_flags,
        supported_patterns,
    };
    enforce_password_redaction(&mut ui_el);
    ui_el
}

/// Execute a verified non-focus-stealing UIA pattern on `el` and read back post-action state.
///
/// For standard Win32 controls (`Edit`, `Button`, `ComboBox`, `ListBox`), Windows 11's built-in
/// UIA proxies internally call `SetFocus`/`BM_CLICK`/`CB_SHOWDROPDOWN`, which activates the target
/// window and steals foreground focus. We therefore detect standard Win32 control HWNDs first and
/// dispatch strictly non-activating `SendMessageTimeoutW(..., SMTO_ABORTIFHUNG, 500ms)` messages.
/// Non-standard controls (WPF/WinUI/Electron/Chromium/custom UIA providers) use COM UIA patterns.
///
/// NEVER calls `SetFocus`, `SetForegroundWindow`, `BM_CLICK`, `CB_SHOWDROPDOWN`, `SetCursorPos`, or `SendInput`.
pub(crate) unsafe fn execute_pattern_on_element(
    automation: &IUIAutomation,
    el: &IUIAutomationElement,
    action: &ActionKind,
) -> Result<String, AcuError> {
    if is_element_password(el) {
        return Err(AcuError::new(
            ErrorCode::PasswordFieldBlocked,
            "Refused to execute UIA action on a password field",
        ));
    }

    // Fast-path: strictly non-activating Win32 control messages for standard Win32 controls.
    if let Some(res) = try_execute_win32_non_activating(automation, el, action) {
        return res;
    }

    match action {
        ActionKind::Invoke => {
            let unk = el.GetCurrentPattern(UIA_InvokePatternId).map_err(|_| {
                AcuError::new(
                    ErrorCode::RequiresForeground,
                    "Element does not support UIA InvokePattern",
                )
            })?;
            let pat: IUIAutomationInvokePattern = unk.cast().map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("Cast InvokePattern failed: {e}"),
                )
            })?;
            pat.Invoke().map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("InvokePattern::Invoke failed: {e}"),
                )
            })?;
            let name = el
                .CurrentName()
                .map(|b| bstr_to_string(&b))
                .unwrap_or_default();
            Ok(format!("invoked '{}'", sanitize_untrusted_text(&name, 80)))
        }
        ActionKind::SetValue { text } => {
            let unk = el.GetCurrentPattern(UIA_ValuePatternId).map_err(|_| {
                AcuError::new(
                    ErrorCode::RequiresForeground,
                    "Element does not support UIA ValuePattern",
                )
            })?;
            let pat: IUIAutomationValuePattern = unk.cast().map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("Cast ValuePattern failed: {e}"),
                )
            })?;
            if pat
                .CurrentIsReadOnly()
                .map(|b| b.as_bool())
                .unwrap_or(false)
            {
                return Err(AcuError::new(
                    ErrorCode::UnverifiedControlCapability,
                    "Target ValuePattern control is read-only",
                ));
            }
            let bstr = BSTR::from(text.as_str());
            pat.SetValue(&bstr).map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("ValuePattern::SetValue failed: {e}"),
                )
            })?;
            // Read back value for deterministic post-action verification.
            let readback = pat
                .CurrentValue()
                .map(|v| sanitize_untrusted_text(&bstr_to_string(&v), 256))
                .unwrap_or_default();
            Ok(format!("value='{readback}'"))
        }
        ActionKind::Toggle { desired_state } => {
            let unk = el.GetCurrentPattern(UIA_TogglePatternId).map_err(|_| {
                AcuError::new(
                    ErrorCode::RequiresForeground,
                    "Element does not support UIA TogglePattern",
                )
            })?;
            let pat: IUIAutomationTogglePattern = unk.cast().map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("Cast TogglePattern failed: {e}"),
                )
            })?;
            let before = pat.CurrentToggleState().unwrap_or(ToggleState_Off);
            let should_toggle = match desired_state {
                Some(true) => before != ToggleState_On,
                Some(false) => before != ToggleState_Off,
                None => true,
            };
            if should_toggle {
                pat.Toggle().map_err(|e| {
                    AcuError::new(
                        ErrorCode::InternalError,
                        format!("TogglePattern::Toggle failed: {e}"),
                    )
                })?;
            }
            let after = pat.CurrentToggleState().unwrap_or(ToggleState_Off);
            let label = if after == ToggleState_On {
                "checked"
            } else if after == ToggleState_Off {
                "unchecked"
            } else {
                "indeterminate"
            };
            Ok(format!("toggle_state={label}"))
        }
        ActionKind::Select { item_text } => {
            if let Some(want_text) = item_text {
                if let Some(child) = find_selectable_child(automation, el, want_text) {
                    return select_element_item(&child);
                }
                // Try expanding a collapsed ComboBox without focusing, then searching again, then collapsing.
                if let Ok(unk) = el.GetCurrentPattern(UIA_ExpandCollapsePatternId) {
                    if let Ok(ec) = unk.cast::<IUIAutomationExpandCollapsePattern>() {
                        let _ = ec.Expand();
                        let found = find_selectable_child(automation, el, want_text);
                        let res = if let Some(child) = found {
                            select_element_item(&child)
                        } else {
                            Err(AcuError::new(
                                ErrorCode::ElementNotFound,
                                format!("Could not find selectable item matching '{want_text}'"),
                            ))
                        };
                        let _ = ec.Collapse();
                        return res;
                    }
                }
                return Err(AcuError::new(
                    ErrorCode::ElementNotFound,
                    format!("Could not find selectable item matching '{want_text}'"),
                ));
            }
            select_element_item(el)
        }
        ActionKind::Scroll { delta_x, delta_y } => {
            let unk = el.GetCurrentPattern(UIA_ScrollPatternId).map_err(|_| {
                AcuError::new(
                    ErrorCode::RequiresForeground,
                    "Element does not support UIA ScrollPattern",
                )
            })?;
            let pat: IUIAutomationScrollPattern = unk.cast().map_err(|e| {
                AcuError::new(
                    ErrorCode::InternalError,
                    format!("Cast ScrollPattern failed: {e}"),
                )
            })?;

            let h_amount = if *delta_x < -2 {
                ScrollAmount_LargeDecrement
            } else if *delta_x < 0 {
                ScrollAmount_SmallDecrement
            } else if *delta_x > 2 {
                ScrollAmount_LargeIncrement
            } else if *delta_x > 0 {
                ScrollAmount_SmallIncrement
            } else {
                ScrollAmount_NoAmount
            };

            // Positive delta_y scrolls down (increment), negative scrolls up (decrement).
            let v_amount = if *delta_y < -2 {
                ScrollAmount_LargeDecrement
            } else if *delta_y < 0 {
                ScrollAmount_SmallDecrement
            } else if *delta_y > 2 {
                ScrollAmount_LargeIncrement
            } else if *delta_y > 0 {
                ScrollAmount_SmallIncrement
            } else {
                ScrollAmount_NoAmount
            };

            let steps = delta_y.abs().max(delta_x.abs()).clamp(1, 5);
            for _ in 0..steps {
                pat.Scroll(h_amount, v_amount).map_err(|e| {
                    AcuError::new(
                        ErrorCode::InternalError,
                        format!("ScrollPattern::Scroll failed: {e}"),
                    )
                })?;
            }
            let hp = pat.CurrentHorizontalScrollPercent().unwrap_or(-1.0);
            let vp = pat.CurrentVerticalScrollPercent().unwrap_or(-1.0);
            Ok(format!("scroll_percent=({hp:.1}%,{vp:.1}%)"))
        }
        other => Err(AcuError::new(
            ErrorCode::RequiresForeground,
            format!(
                "Action '{}' cannot be executed via UIA patterns",
                other.short_label()
            ),
        )),
    }
}

unsafe fn select_element_item(el: &IUIAutomationElement) -> Result<String, AcuError> {
    let unk = el
        .GetCurrentPattern(UIA_SelectionItemPatternId)
        .map_err(|_| {
            AcuError::new(
                ErrorCode::RequiresForeground,
                "Element does not support UIA SelectionItemPattern",
            )
        })?;
    let pat: IUIAutomationSelectionItemPattern = unk.cast().map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("Cast SelectionItemPattern failed: {e}"),
        )
    })?;
    pat.Select().map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("SelectionItemPattern::Select failed: {e}"),
        )
    })?;
    let is_sel = pat
        .CurrentIsSelected()
        .map(|b| b.as_bool())
        .unwrap_or(false);
    let name = el
        .CurrentName()
        .map(|b| bstr_to_string(&b))
        .unwrap_or_default();
    Ok(format!(
        "selected='{}' is_selected={}",
        sanitize_untrusted_text(&name, 80),
        is_sel
    ))
}

unsafe fn find_selectable_child(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
    want_text: &str,
) -> Option<IUIAutomationElement> {
    let walker = automation.ControlViewWalker().ok()?;
    let want_lc = want_text.trim().to_lowercase();
    let mut stack: Vec<(IUIAutomationElement, usize)> = vec![(root.clone(), 0)];
    let mut visited = 0usize;
    let mut partial_match: Option<IUIAutomationElement> = None;

    while let Some((cur, depth)) = stack.pop() {
        if visited > 250 || depth > 4 {
            continue;
        }
        visited += 1;

        if depth > 0 {
            if let Ok(name_bstr) = cur.CurrentName() {
                let name = bstr_to_string(&name_bstr);
                let name_lc = name.trim().to_lowercase();
                if cur.GetCurrentPattern(UIA_SelectionItemPatternId).is_ok() {
                    if name_lc == want_lc {
                        return Some(cur);
                    }
                    if partial_match.is_none() && name_lc.contains(&want_lc) {
                        partial_match = Some(cur.clone());
                    }
                }
            }
        }

        if depth < 4 {
            if let Ok(mut child) = walker.GetFirstChildElement(&cur) {
                loop {
                    stack.push((child.clone(), depth + 1));
                    match walker.GetNextSiblingElement(&child) {
                        Ok(next) => child = next,
                        Err(_) => break,
                    }
                }
            }
        }
    }

    partial_match
}

#[inline]
fn make_command_wparam(ctrl_id: i32, notif_code: u16) -> WPARAM {
    WPARAM(((notif_code as usize) << 16) | ((ctrl_id as u16) as usize))
}

unsafe fn send_msg_timeout(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Result<usize, AcuError> {
    let mut out: usize = 0;
    let res = SendMessageTimeoutW(
        hwnd,
        msg,
        wparam,
        lparam,
        SMTO_ABORTIFHUNG | SMTO_NORMAL,
        WIN32_MSG_TIMEOUT_MS,
        Some(&mut out),
    );
    if res.0 == 0 {
        return Err(AcuError::new(
            ErrorCode::UiaTimeout,
            format!(
                "SendMessageTimeoutW(0x{msg:X}) failed or timed out on HWND 0x{:X}",
                hwnd.0 as usize
            ),
        ));
    }
    Ok(out)
}

unsafe fn notify_parent_command(ctrl_hwnd: HWND, notif_code: u16) -> Result<(), AcuError> {
    let Ok(parent) = GetParent(ctrl_hwnd) else {
        return Ok(());
    };
    if parent.0.is_null() {
        return Ok(());
    }
    let ctrl_id = GetDlgCtrlID(ctrl_hwnd);
    let _ = send_msg_timeout(
        parent,
        WM_COMMAND,
        make_command_wparam(ctrl_id, notif_code),
        LPARAM(ctrl_hwnd.0 as isize),
    )?;
    Ok(())
}

unsafe fn read_win32_text(hwnd: HWND) -> Result<String, AcuError> {
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if (style & ES_PASSWORD_STYLE) != 0 {
        return Err(AcuError::new(
            ErrorCode::PasswordFieldBlocked,
            "Refused to read text from an ES_PASSWORD control",
        ));
    }
    let len = send_msg_timeout(hwnd, WM_GETTEXTLENGTH, WPARAM(0), LPARAM(0))?;
    if len == 0 {
        return Ok(String::new());
    }
    let cap = len.min(4096) + 1;
    let mut buf = vec![0u16; cap];
    let copied = send_msg_timeout(
        hwnd,
        WM_GETTEXT,
        WPARAM(cap),
        LPARAM(buf.as_mut_ptr() as isize),
    )?;
    let n = copied.min(buf.len().saturating_sub(1));
    Ok(sanitize_untrusted_text(
        &String::from_utf16_lossy(&buf[..n]),
        256,
    ))
}

unsafe fn try_execute_win32_non_activating(
    automation: &IUIAutomation,
    el: &IUIAutomationElement,
    action: &ActionKind,
) -> Option<Result<String, AcuError>> {
    let native_hwnd = el
        .CurrentNativeWindowHandle()
        .ok()
        .map(|h| HWND(h.0))
        .filter(|h| !h.0.is_null());

    // Handle a ListItem child inside a standard Win32 ListBox/ComboBox whose native HWND belongs to its parent.
    if native_hwnd.is_none() {
        if let ActionKind::Select { item_text } = action {
            let walker = automation.ControlViewWalker().ok()?;
            let parent_el = walker.GetParentElement(el).ok()?;
            let parent_hwnd = parent_el
                .CurrentNativeWindowHandle()
                .ok()
                .map(|h| HWND(h.0))
                .filter(|h| !h.0.is_null())?;
            let parent_cls = get_window_class_name(parent_hwnd).to_ascii_lowercase();
            let want = item_text
                .clone()
                .or_else(|| el.CurrentName().ok().map(|b| bstr_to_string(&b)))?;
            return match parent_cls.as_str() {
                "listbox" => Some(win32_listbox_select(parent_hwnd, &want)),
                "combobox" => Some(win32_combobox_select(parent_hwnd, &want)),
                _ => None,
            };
        }
        return None;
    }

    let hwnd = native_hwnd?;
    let cls = get_window_class_name(hwnd).to_ascii_lowercase();

    match cls.as_str() {
        "edit" => match action {
            ActionKind::SetValue { text } => Some(win32_edit_set_value(hwnd, text)),
            _ => None,
        },
        "button" => {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let bs_type = style & BS_TYPEMASK_BITS;
            let is_checkbox = matches!(
                bs_type,
                BS_CHECKBOX_STYLE | BS_AUTOCHECKBOX_STYLE | BS_3STATE_STYLE | BS_AUTO3STATE_STYLE
            );
            match action {
                ActionKind::Toggle { desired_state } if is_checkbox => {
                    Some(win32_checkbox_toggle(hwnd, *desired_state))
                }
                ActionKind::Invoke if !is_checkbox => Some(win32_button_invoke(hwnd)),
                _ => None,
            }
        }
        "combobox" => match action {
            ActionKind::Select { item_text } => {
                let want = item_text.as_deref().unwrap_or("");
                Some(win32_combobox_select(hwnd, want))
            }
            _ => None,
        },
        "listbox" => match action {
            ActionKind::Scroll { delta_y, .. } => Some(win32_listbox_scroll(hwnd, *delta_y)),
            ActionKind::Select { item_text } => {
                let want = item_text.as_deref().unwrap_or("");
                Some(win32_listbox_select(hwnd, want))
            }
            _ => None,
        },
        _ => None,
    }
}

unsafe fn win32_edit_set_value(hwnd: HWND, text: &str) -> Result<String, AcuError> {
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if (style & ES_PASSWORD_STYLE) != 0 {
        return Err(AcuError::new(
            ErrorCode::PasswordFieldBlocked,
            "Refused to automate an ES_PASSWORD Edit control",
        ));
    }
    if (style & ES_READONLY_STYLE) != 0 {
        return Err(AcuError::new(
            ErrorCode::UnverifiedControlCapability,
            "Target Win32 Edit control is read-only (ES_READONLY)",
        ));
    }
    if !IsWindowEnabled(hwnd).as_bool() {
        return Err(AcuError::new(
            ErrorCode::UnverifiedControlCapability,
            "Target Win32 Edit control is disabled",
        ));
    }

    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let _ = send_msg_timeout(hwnd, WM_SETTEXT, WPARAM(0), LPARAM(wide.as_ptr() as isize))?;
    notify_parent_command(hwnd, EN_CHANGE_CODE)?;

    let readback = read_win32_text(hwnd)?;
    Ok(format!("value='{readback}'"))
}

unsafe fn win32_button_invoke(hwnd: HWND) -> Result<String, AcuError> {
    if !IsWindowEnabled(hwnd).as_bool() {
        return Err(AcuError::new(
            ErrorCode::UnverifiedControlCapability,
            "Target Win32 Button control is disabled",
        ));
    }
    // Notify parent WM_COMMAND(BN_CLICKED) directly instead of BM_CLICK (which calls SetFocus).
    notify_parent_command(hwnd, BN_CLICKED_CODE)?;
    let name = read_win32_text(hwnd).unwrap_or_default();
    Ok(format!("invoked '{}'", sanitize_untrusted_text(&name, 80)))
}

unsafe fn win32_checkbox_toggle(
    hwnd: HWND,
    desired_state: Option<bool>,
) -> Result<String, AcuError> {
    if !IsWindowEnabled(hwnd).as_bool() {
        return Err(AcuError::new(
            ErrorCode::UnverifiedControlCapability,
            "Target Win32 CheckBox control is disabled",
        ));
    }
    let before = send_msg_timeout(hwnd, BM_GETCHECK_MSG, WPARAM(0), LPARAM(0))?;
    let next = match desired_state {
        Some(true) => BST_CHECKED_VAL,
        Some(false) => BST_UNCHECKED_VAL,
        None => {
            if before == BST_CHECKED_VAL {
                BST_UNCHECKED_VAL
            } else {
                BST_CHECKED_VAL
            }
        }
    };
    if next != before {
        let _ = send_msg_timeout(hwnd, BM_SETCHECK_MSG, WPARAM(next), LPARAM(0))?;
        notify_parent_command(hwnd, BN_CLICKED_CODE)?;
    }
    let after = send_msg_timeout(hwnd, BM_GETCHECK_MSG, WPARAM(0), LPARAM(0))?;
    let label = match after {
        BST_CHECKED_VAL => "checked",
        BST_UNCHECKED_VAL => "unchecked",
        _ => "indeterminate",
    };
    Ok(format!("toggle_state={label}"))
}

unsafe fn win32_combobox_select(hwnd: HWND, want_text: &str) -> Result<String, AcuError> {
    if !IsWindowEnabled(hwnd).as_bool() {
        return Err(AcuError::new(
            ErrorCode::UnverifiedControlCapability,
            "Target Win32 ComboBox control is disabled",
        ));
    }
    let raw_count = send_msg_timeout(hwnd, CB_GETCOUNT_MSG, WPARAM(0), LPARAM(0))?;
    if (raw_count as isize) <= 0 {
        return Err(AcuError::new(
            ErrorCode::ElementNotFound,
            "ComboBox contains no items",
        ));
    }
    let count = raw_count.min(4096);
    let want_lc = want_text.trim().to_lowercase();

    let mut exact_idx: Option<(usize, String)> = None;
    let mut partial_idx: Option<(usize, String)> = None;

    for idx in 0..count {
        let raw_len = send_msg_timeout(hwnd, CB_GETLBTEXTLEN_MSG, WPARAM(idx), LPARAM(0))?;
        if (raw_len as isize) < 0 {
            continue;
        }
        let mut buf = vec![0u16; raw_len.min(1024) + 1];
        let copied = send_msg_timeout(
            hwnd,
            CB_GETLBTEXT_MSG,
            WPARAM(idx),
            LPARAM(buf.as_mut_ptr() as isize),
        )?;
        if (copied as isize) < 0 {
            continue;
        }
        let text = String::from_utf16_lossy(&buf[..copied.min(buf.len().saturating_sub(1))]);
        let text_lc = text.trim().to_lowercase();
        if text_lc == want_lc {
            exact_idx = Some((idx, text));
            break;
        }
        if partial_idx.is_none() && !want_lc.is_empty() && text_lc.contains(&want_lc) {
            partial_idx = Some((idx, text));
        }
    }

    let Some((chosen_idx, chosen_text)) = exact_idx.or(partial_idx) else {
        return Err(AcuError::new(
            ErrorCode::ElementNotFound,
            format!("Could not find ComboBox item matching '{want_text}'"),
        ));
    };

    let set_res = send_msg_timeout(hwnd, CB_SETCURSEL_MSG, WPARAM(chosen_idx), LPARAM(0))?;
    if (set_res as isize) < 0 {
        return Err(AcuError::new(
            ErrorCode::InternalError,
            format!("CB_SETCURSEL({chosen_idx}) failed"),
        ));
    }
    notify_parent_command(hwnd, CBN_SELCHANGE_CODE)?;

    let cur_sel = send_msg_timeout(hwnd, CB_GETCURSEL_MSG, WPARAM(0), LPARAM(0))?;
    Ok(format!(
        "selected='{}' is_selected={}",
        sanitize_untrusted_text(&chosen_text, 80),
        cur_sel == chosen_idx
    ))
}

unsafe fn win32_listbox_select(hwnd: HWND, want_text: &str) -> Result<String, AcuError> {
    if !IsWindowEnabled(hwnd).as_bool() {
        return Err(AcuError::new(
            ErrorCode::UnverifiedControlCapability,
            "Target Win32 ListBox control is disabled",
        ));
    }
    let raw_count = send_msg_timeout(hwnd, LB_GETCOUNT_MSG, WPARAM(0), LPARAM(0))?;
    if (raw_count as isize) <= 0 {
        return Err(AcuError::new(
            ErrorCode::ElementNotFound,
            "ListBox contains no items",
        ));
    }
    let count = raw_count.min(4096);
    let want_lc = want_text.trim().to_lowercase();

    let mut exact_idx: Option<(usize, String)> = None;
    let mut partial_idx: Option<(usize, String)> = None;

    for idx in 0..count {
        let raw_len = send_msg_timeout(hwnd, LB_GETTEXTLEN_MSG, WPARAM(idx), LPARAM(0))?;
        if (raw_len as isize) < 0 {
            continue;
        }
        let mut buf = vec![0u16; raw_len.min(1024) + 1];
        let copied = send_msg_timeout(
            hwnd,
            LB_GETTEXT_MSG,
            WPARAM(idx),
            LPARAM(buf.as_mut_ptr() as isize),
        )?;
        if (copied as isize) < 0 {
            continue;
        }
        let text = String::from_utf16_lossy(&buf[..copied.min(buf.len().saturating_sub(1))]);
        let text_lc = text.trim().to_lowercase();
        if text_lc == want_lc {
            exact_idx = Some((idx, text));
            break;
        }
        if partial_idx.is_none() && !want_lc.is_empty() && text_lc.contains(&want_lc) {
            partial_idx = Some((idx, text));
        }
    }

    let Some((chosen_idx, chosen_text)) = exact_idx.or(partial_idx) else {
        return Err(AcuError::new(
            ErrorCode::ElementNotFound,
            format!("Could not find ListBox item matching '{want_text}'"),
        ));
    };

    let set_res = send_msg_timeout(hwnd, LB_SETCURSEL_MSG, WPARAM(chosen_idx), LPARAM(0))?;
    if (set_res as isize) < 0 {
        return Err(AcuError::new(
            ErrorCode::InternalError,
            format!("LB_SETCURSEL({chosen_idx}) failed"),
        ));
    }
    notify_parent_command(hwnd, LBN_SELCHANGE_CODE)?;

    let cur_sel = send_msg_timeout(hwnd, LB_GETCURSEL_MSG, WPARAM(0), LPARAM(0))?;
    Ok(format!(
        "selected='{}' is_selected={}",
        sanitize_untrusted_text(&chosen_text, 80),
        cur_sel == chosen_idx
    ))
}

unsafe fn win32_listbox_scroll(hwnd: HWND, delta_y: i32) -> Result<String, AcuError> {
    if !IsWindowEnabled(hwnd).as_bool() {
        return Err(AcuError::new(
            ErrorCode::UnverifiedControlCapability,
            "Target Win32 ListBox control is disabled",
        ));
    }
    let raw_count = send_msg_timeout(hwnd, LB_GETCOUNT_MSG, WPARAM(0), LPARAM(0))?;
    if (raw_count as isize) <= 0 {
        return Ok("scroll_top_index=0/0".into());
    }
    let count = raw_count as i32;
    let raw_top = send_msg_timeout(hwnd, LB_GETTOPINDEX_MSG, WPARAM(0), LPARAM(0))?;
    let cur_top = (raw_top as isize).max(0) as i32;

    let step = if delta_y > 0 {
        delta_y.clamp(1, 20)
    } else if delta_y < 0 {
        delta_y.clamp(-20, -1)
    } else {
        0
    };
    let target_top = (cur_top + step).clamp(0, count.saturating_sub(1));

    if target_top != cur_top {
        let _ = send_msg_timeout(
            hwnd,
            LB_SETTOPINDEX_MSG,
            WPARAM(target_top as usize),
            LPARAM(0),
        )?;
    }
    let actual_top = send_msg_timeout(hwnd, LB_GETTOPINDEX_MSG, WPARAM(0), LPARAM(0))?;
    Ok(format!("scroll_top_index={actual_top}/{count}"))
}
