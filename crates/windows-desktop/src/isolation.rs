//! Independent Mode input-isolation snapshot & invariant verifier, plus
//! native out-of-band local high-impact confirmation dialog.
//!
//! Strictly read-only OS queries in `snapshot_isolation`: NEVER calls `SetCursorPos`,
//! `SendInput`, `SetForegroundWindow`, `SetFocus`, or clipboard writes.

use crate::window_enum::{extract_window_identity, hwnd_to_u64, u64_to_hwnd};
use acu_core::{AcuError, ErrorCode, IsolationSnapshot, PhysicalPoint, WindowIdentity};
use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Win32::Foundation::POINT;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, MessageBoxW,
    GUITHREADINFO, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
};

/// Capture a strictly non-mutating snapshot of the user's current OS input state:
/// - foreground HWND (`GetForegroundWindow`)
/// - foreground GUI thread focused HWND (`GetGUIThreadInfo`)
/// - real mouse cursor position (`GetCursorPos`)
/// - clipboard sequence number (`GetClipboardSequenceNumber`)
/// - live target `WindowIdentity`
pub fn snapshot_isolation(target: &WindowIdentity) -> Result<IsolationSnapshot, AcuError> {
    let target_identity = extract_window_identity(u64_to_hwnd(target.hwnd))?;

    let fg_hwnd = unsafe { GetForegroundWindow() };
    let foreground_hwnd = hwnd_to_u64(fg_hwnd);

    let foreground_focus_hwnd = if !fg_hwnd.0.is_null() {
        let fg_tid = unsafe { GetWindowThreadProcessId(fg_hwnd, None) };
        let mut gui_info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if fg_tid != 0 && unsafe { GetGUIThreadInfo(fg_tid, &mut gui_info).is_ok() } {
            let focus = hwnd_to_u64(gui_info.hwndFocus);
            if focus != 0 {
                focus
            } else {
                foreground_hwnd
            }
        } else {
            foreground_hwnd
        }
    } else {
        0
    };

    let mut pt = POINT::default();
    let real_cursor_pos = if unsafe { GetCursorPos(&mut pt).is_ok() } {
        PhysicalPoint::new(pt.x, pt.y)
    } else {
        PhysicalPoint::default()
    };

    let clipboard_sequence_number = unsafe { GetClipboardSequenceNumber() };

    Ok(IsolationSnapshot {
        foreground_hwnd,
        foreground_focus_hwnd,
        real_cursor_pos,
        clipboard_sequence_number,
        target_identity,
    })
}

/// Verify that foreground HWND, keyboard focus HWND, real cursor position,
/// clipboard sequence number, and target window identity were all preserved.
pub fn verify_isolation_preserved(
    before: &IsolationSnapshot,
    after: &IsolationSnapshot,
) -> Result<(), AcuError> {
    before.verify_preserved(after).map_err(|violation| {
        AcuError::new(
            ErrorCode::IsolationViolated,
            format!(
                "Independent Mode isolation violated: {}",
                violation.reasons.join("; ")
            ),
        )
    })
}

/// Present a native local Win32 confirmation dialog (`MessageBoxW`) out-of-band from MCP
/// for High-Impact actions (send/submit/pay/delete/close).
///
/// Defaults to `No` (`MB_DEFBUTTON2`). Never trust an MCP parameter for confirmation.
pub async fn request_local_high_impact_confirmation(summary: &str) -> Result<bool, AcuError> {
    // Allow explicit local process environment override ONLY for automated local test harnesses
    // (never exposed via MCP parameters).
    if let Ok(test_decision) = std::env::var("ACU_LOCAL_TEST_HIGH_IMPACT") {
        match test_decision.trim().to_ascii_lowercase().as_str() {
            "approve" => return Ok(true),
            "deny" => return Ok(false),
            _ => {}
        }
    }

    let body = format!(
        "Antigravity Computer-Use requests confirmation for a high-impact action:\n\n{}\n\nAllow this action?",
        summary
    );
    let title = "Antigravity Computer-Use — Confirm High-Impact Action";

    tokio::task::spawn_blocking(move || {
        let mut body_w: Vec<u16> = body.encode_utf16().collect();
        body_w.push(0);
        let mut title_w: Vec<u16> = title.encode_utf16().collect();
        title_w.push(0);

        let res = unsafe {
            MessageBoxW(
                None,
                PCWSTR(body_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                MB_YESNO | MB_ICONWARNING | MB_TOPMOST | MB_DEFBUTTON2 | MB_SETFOREGROUND,
            )
        };
        Ok(res == IDYES)
    })
    .await
    .map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("Confirmation dialog task failed: {e}"),
        )
    })?
}
