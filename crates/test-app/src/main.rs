//! `acu-test-app`: Native Rust Win32 GUI acceptance harness with Per-Monitor DPI Awareness V2.
//!
//! Exposes genuine standard Win32 controls (automatically providing native UIA Value, Invoke,
//! Toggle, SelectionItem, ExpandCollapse, and Scroll patterns without stealing OS focus) PLUS
//! an `ES_PASSWORD` edit box and a custom-painted pure-canvas panel (`AcuPureCanvas`, no UIA
//! patterns) for Independent-mode isolation and blocking tests.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    FrameRect, GetStockObject, InvalidateRect, SelectObject, SetBkMode, SetTextColor,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_NORMAL, HBRUSH, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::BST_CHECKED;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetDlgItem, GetMessageW,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MoveWindow,
    PostQuitMessage, RegisterClassW, SendMessageW, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TranslateMessage, BM_GETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_PUSHBUTTON,
    CBN_SELCHANGE, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_GETLBTEXT, CB_SETCURSEL,
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, ES_AUTOHSCROLL, ES_PASSWORD, GWLP_USERDATA, HMENU,
    IDC_ARROW, LBN_SELCHANGE, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY, LB_ADDSTRING, LB_GETCURSEL,
    LB_GETTEXT, MSG, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, WA_INACTIVE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_COMMAND, WM_CREATE, WM_DESTROY,
    WM_DPICHANGED, WM_LBUTTONDOWN, WM_PAINT, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CHILD,
    WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const SS_LEFT_STYLE: u32 = 0x0000_0000;
const SS_CENTERIMAGE_STYLE: u32 = 0x0000_0200;

// Standard control IDs (shared contract with `acu_adapters::win32_native::test_app_ids`)
const ID_INPUT_EDIT: i32 = 101;
const ID_APPLY_BUTTON: i32 = 102;
const ID_RESULT_LABEL: i32 = 103;
const ID_ENABLE_CHECKBOX: i32 = 104;
const ID_CHOICE_COMBOBOX: i32 = 105;
const ID_SCROLL_LISTBOX: i32 = 106;
const ID_PASSWORD_EDIT: i32 = 107;
const ID_PURE_CANVAS: i32 = 108;
const ID_STATUS_LOG: i32 = 109;

// Static label IDs (preceding Edit/Combo/List/Password controls for Win32 UIA Name association)
const ID_LBL_INPUT: i32 = 201;
const ID_LBL_CHOICE: i32 = 205;
const ID_LBL_LIST: i32 = 206;
const ID_LBL_PASSWORD: i32 = 207;

// Custom notification sent by AcuPureCanvas child to parent on WM_LBUTTONDOWN
const WM_APP_CANVAS_CLICKED: u32 = WM_APP + 1;

static CANVAS_CLICKS: AtomicU32 = AtomicU32::new(0);

struct CliOptions {
    title: String,
    x: Option<i32>,
    y: Option<i32>,
    no_activate: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            title: "Antigravity Computer-Use Test App".to_string(),
            x: None,
            y: None,
            no_activate: false,
        }
    }
}

fn parse_cli() -> CliOptions {
    let mut opts = CliOptions::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--title" => {
                if let Some(t) = args.next() {
                    opts.title = t;
                }
            }
            "--x" => {
                if let Some(v) = args.next() {
                    opts.x = v.parse::<i32>().ok();
                }
            }
            "--y" => {
                if let Some(v) = args.next() {
                    opts.y = v.parse::<i32>().ok();
                }
            }
            "--no-activate" => {
                opts.no_activate = true;
            }
            "--help" | "-h" => {
                eprintln!(
                    "Usage: acu-test-app [--title <TITLE>] [--x <PX>] [--y <PX>] [--no-activate]"
                );
                std::process::exit(0);
            }
            _ => {}
        }
    }
    opts
}

struct AppState {
    submit_count: u32,
    activate_count: u32,
    canvas_clicks: u32,
    last_action: String,
    font: HFONT,
    dpi: u32,
}

impl AppState {
    fn new(dpi: u32) -> Self {
        Self {
            submit_count: 0,
            activate_count: 0,
            canvas_clicks: 0,
            last_action: "ready".to_string(),
            font: HFONT::default(),
            dpi: dpi.max(96),
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn scale_px(px_96: i32, dpi: u32) -> i32 {
    let num = (px_96 as i64) * (dpi.max(96) as i64);
    let rounded = if num >= 0 {
        (num + 48) / 96
    } else {
        (num - 48) / 96
    };
    rounded as i32
}

unsafe fn create_ui_font(dpi: u32) -> HFONT {
    let height = -scale_px(15, dpi);
    CreateFontW(
        height,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
        w!("Segoe UI"),
    )
}

unsafe fn get_window_text_string(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = GetWindowTextW(hwnd, &mut buf);
    String::from_utf16_lossy(&buf[..copied.max(0) as usize])
}

unsafe fn set_window_text_str(hwnd: HWND, text: &str) {
    let wide = to_wide(text);
    let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
}

unsafe fn get_app_state<'a>(hwnd: HWND) -> Option<&'a mut AppState> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
    if ptr.is_null() {
        None
    } else {
        Some(&mut *ptr)
    }
}

unsafe fn refresh_status_line(hwnd: HWND, state: &AppState) {
    if let Ok(lbl) = GetDlgItem(Some(hwnd), ID_STATUS_LOG) {
        let text = format!(
            "Last: {} | Activations: {} | CanvasClicks: {}",
            state.last_action, state.activate_count, state.canvas_clicks
        );
        set_window_text_str(lbl, &text);
    }
}

unsafe fn apply_font_to_children(hwnd: HWND, font: HFONT) {
    let ids = [
        ID_LBL_INPUT,
        ID_INPUT_EDIT,
        ID_APPLY_BUTTON,
        ID_RESULT_LABEL,
        ID_ENABLE_CHECKBOX,
        ID_LBL_CHOICE,
        ID_CHOICE_COMBOBOX,
        ID_LBL_LIST,
        ID_SCROLL_LISTBOX,
        ID_LBL_PASSWORD,
        ID_PASSWORD_EDIT,
        ID_STATUS_LOG,
    ];
    for id in ids {
        if let Ok(child) = GetDlgItem(Some(hwnd), id) {
            SendMessageW(
                child,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
    }
}

unsafe fn layout_children(hwnd: HWND, dpi: u32) {
    let s = |v: i32| scale_px(v, dpi);
    let move_id = |id: i32, x: i32, y: i32, w: i32, h: i32| {
        if let Ok(child) = GetDlgItem(Some(hwnd), id) {
            let _ = MoveWindow(child, s(x), s(y), s(w), s(h), true);
        }
    };

    // Row 1: Input Box label + Edit (101) + Apply Button (102)
    move_id(ID_LBL_INPUT, 16, 16, 86, 28);
    move_id(ID_INPUT_EDIT, 108, 16, 390, 28);
    move_id(ID_APPLY_BUTTON, 510, 16, 110, 28);

    // Row 2: Result Label (103)
    move_id(ID_RESULT_LABEL, 16, 56, 604, 30);

    // Row 3: CheckBox (104) + Choice label + ComboBox (105)
    move_id(ID_ENABLE_CHECKBOX, 16, 98, 180, 28);
    move_id(ID_LBL_CHOICE, 220, 98, 70, 28);
    move_id(ID_CHOICE_COMBOBOX, 296, 98, 324, 180);

    // Row 4 Left: Scrollable List label + ListBox (106)
    move_id(ID_LBL_LIST, 16, 140, 280, 24);
    move_id(ID_SCROLL_LISTBOX, 16, 168, 284, 340);

    // Row 4 Right: Password label + Password Edit (107) + Pure Canvas Panel (108)
    move_id(ID_LBL_PASSWORD, 320, 140, 100, 24);
    move_id(ID_PASSWORD_EDIT, 320, 168, 300, 28);
    move_id(ID_PURE_CANVAS, 320, 212, 300, 296);

    // Row 5: Status Log (109)
    move_id(ID_STATUS_LOG, 16, 522, 604, 30);
}

unsafe fn create_controls(hwnd: HWND, hinstance: HINSTANCE, dpi: u32) {
    let create_child = |class: PCWSTR,
                        text: PCWSTR,
                        style: WINDOW_STYLE,
                        ex_style: WINDOW_EX_STYLE,
                        id: i32|
     -> HWND {
        CreateWindowExW(
            ex_style,
            class,
            text,
            style,
            0,
            0,
            10,
            10,
            Some(hwnd),
            Some(HMENU(id as isize as *mut c_void)),
            Some(hinstance),
            None,
        )
        .expect("Failed creating Win32 child control")
    };

    // Preceding static label supplies Win32 UIA Name = "Input Box" for Edit 101
    create_child(
        w!("STATIC"),
        w!("Input Box"),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_LEFT_STYLE | SS_CENTERIMAGE_STYLE),
        WINDOW_EX_STYLE(0),
        ID_LBL_INPUT,
    );

    // 1. Edit Box (ID 101) — ValuePattern
    create_child(
        w!("EDIT"),
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        WINDOW_EX_STYLE(0),
        ID_INPUT_EDIT,
    );

    // 2. Apply Button (ID 102) — InvokePattern
    create_child(
        w!("BUTTON"),
        w!("Apply"),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
        WINDOW_EX_STYLE(0),
        ID_APPLY_BUTTON,
    );

    // 3. Result Static Label (ID 103)
    create_child(
        w!("STATIC"),
        w!("Result: (ready)"),
        WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(SS_LEFT_STYLE | SS_CENTERIMAGE_STYLE),
        WINDOW_EX_STYLE(0),
        ID_RESULT_LABEL,
    );

    // 4. CheckBox (ID 104) — TogglePattern
    create_child(
        w!("BUTTON"),
        w!("Enable Option"),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        WINDOW_EX_STYLE(0),
        ID_ENABLE_CHECKBOX,
    );

    // 5. ComboBox (ID 105) — ExpandCollapsePattern / SelectionItemPattern
    create_child(
        w!("STATIC"),
        w!("Choice:"),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_LEFT_STYLE | SS_CENTERIMAGE_STYLE),
        WINDOW_EX_STYLE(0),
        ID_LBL_CHOICE,
    );
    let combo = create_child(
        w!("COMBOBOX"),
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        WINDOW_EX_STYLE(0),
        ID_CHOICE_COMBOBOX,
    );
    for item in ["Alpha", "Beta", "Gamma"] {
        let wide = to_wide(item);
        SendMessageW(
            combo,
            CB_ADDSTRING,
            Some(WPARAM(0)),
            Some(LPARAM(wide.as_ptr() as isize)),
        );
    }
    SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0)));

    // 6. Scrollable ListBox (ID 106) — ScrollPattern + SelectionItemPattern (40 items)
    create_child(
        w!("STATIC"),
        w!("Scrollable List:"),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_LEFT_STYLE | SS_CENTERIMAGE_STYLE),
        WINDOW_EX_STYLE(0),
        ID_LBL_LIST,
    );
    let list = create_child(
        w!("LISTBOX"),
        w!(""),
        WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | WS_BORDER
            | WS_VSCROLL
            | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32),
        WINDOW_EX_STYLE(0),
        ID_SCROLL_LISTBOX,
    );
    for i in 1..=40 {
        let wide = to_wide(&format!("Item {:02}", i));
        SendMessageW(
            list,
            LB_ADDSTRING,
            Some(WPARAM(0)),
            Some(LPARAM(wide.as_ptr() as isize)),
        );
    }

    // 7. Password Edit Box (ID 107) — ES_PASSWORD pre-filled with "TopSecret123!"
    create_child(
        w!("STATIC"),
        w!("Password:"),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_LEFT_STYLE | SS_CENTERIMAGE_STYLE),
        WINDOW_EX_STYLE(0),
        ID_LBL_PASSWORD,
    );
    create_child(
        w!("EDIT"),
        w!("TopSecret123!"),
        WS_CHILD
            | WS_VISIBLE
            | WS_BORDER
            | WS_TABSTOP
            | WINDOW_STYLE((ES_PASSWORD | ES_AUTOHSCROLL) as u32),
        WINDOW_EX_STYLE(0),
        ID_PASSWORD_EDIT,
    );

    // 8. Custom-Painted Pure Canvas Panel (ID 108) — NO UIA interactive patterns!
    create_child(
        w!("AcuPureCanvas"),
        w!("Pure Canvas (No UIA)"),
        WS_CHILD | WS_VISIBLE | WS_BORDER,
        WINDOW_EX_STYLE(0),
        ID_PURE_CANVAS,
    );

    // 9. Status Log Line (ID 109)
    create_child(
        w!("STATIC"),
        w!("Last: ready | Activations: 0 | CanvasClicks: 0"),
        WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(SS_LEFT_STYLE | SS_CENTERIMAGE_STYLE),
        WINDOW_EX_STYLE(0),
        ID_STATUS_LOG,
    );

    layout_children(hwnd, dpi);
}

fn canvas_target_rect(client: &RECT) -> RECT {
    let w = (client.right - client.left).max(1);
    let h = (client.bottom - client.top).max(1);
    let box_w = (w / 2).max(80).min(w - 20);
    let box_h = (h / 3).max(60).min(h - 60);
    let left = (w - box_w) / 2;
    let top = (h - box_h) / 2;
    RECT {
        left,
        top,
        right: left + box_w,
        bottom: top + box_h,
    }
}

unsafe extern "system" fn pure_canvas_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);

            // Soft slate canvas background
            let bg_brush = CreateSolidBrush(COLORREF(0x00F4EFEA));
            FillRect(hdc, &rc, bg_brush);
            let _ = DeleteObject(HGDIOBJ(bg_brush.0));

            let dpi = GetDpiForWindow(hwnd).max(96);
            let font = create_ui_font(dpi);
            let old_font = SelectObject(hdc, HGDIOBJ(font.0));
            SetBkMode(hdc, TRANSPARENT);

            // Header label
            let mut header_rc = RECT {
                left: rc.left + 8,
                top: rc.top + 8,
                right: rc.right - 8,
                bottom: rc.top + scale_px(36, dpi),
            };
            SetTextColor(hdc, COLORREF(0x00332211));
            let mut header: Vec<u16> = "Pure Canvas (No UIA)".encode_utf16().collect();
            DrawTextW(
                hdc,
                &mut header,
                &mut header_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            // Painted red target square (responds ONLY to real WM_LBUTTONDOWN coordinates)
            let mut target_rc = canvas_target_rect(&rc);
            let red_brush = CreateSolidBrush(COLORREF(0x003030DC)); // RGB(220, 48, 48) in BGR
            FillRect(hdc, &target_rc, red_brush);
            let _ = DeleteObject(HGDIOBJ(red_brush.0));

            let border_brush = CreateSolidBrush(COLORREF(0x0015157A));
            FrameRect(hdc, &target_rc, border_brush);
            let _ = DeleteObject(HGDIOBJ(border_brush.0));

            SetTextColor(hdc, COLORREF(0x00FFFFFF));
            let mut target_lbl: Vec<u16> = "Canvas Target".encode_utf16().collect();
            DrawTextW(
                hdc,
                &mut target_lbl,
                &mut target_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            // Footer counter
            let clicks = CANVAS_CLICKS.load(Ordering::Relaxed);
            let mut footer_rc = RECT {
                left: rc.left + 8,
                top: rc.bottom - scale_px(36, dpi),
                right: rc.right - 8,
                bottom: rc.bottom - 6,
            };
            SetTextColor(hdc, COLORREF(0x00444444));
            let mut footer: Vec<u16> = format!("Canvas clicks: {clicks}").encode_utf16().collect();
            DrawTextW(
                hdc,
                &mut footer,
                &mut footer_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            SelectObject(hdc, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let target = canvas_target_rect(&rc);
            let hit_target =
                x >= target.left && x < target.right && y >= target.top && y < target.bottom;
            let count = CANVAS_CLICKS.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = InvalidateRect(Some(hwnd), None, true);

            // Notify parent window (without calling SetFocus or SetForegroundWindow)
            if let Ok(parent) = windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) {
                let packed_coords = ((y as u16 as usize) << 16) | (x as u16 as usize);
                let packed_meta = ((hit_target as usize) << 31) | (count as usize & 0x7FFF_FFFF);
                SendMessageW(
                    parent,
                    WM_APP_CANVAS_CLICKED,
                    Some(WPARAM(packed_meta)),
                    Some(LPARAM(packed_coords as isize)),
                );
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let dpi = GetDpiForWindow(hwnd).max(96);
            let mut state = Box::new(AppState::new(dpi));
            let hinst = HINSTANCE(GetModuleHandleW(None).unwrap().0);
            create_controls(hwnd, hinst, dpi);
            state.font = create_ui_font(dpi);
            apply_font_to_children(hwnd, state.font);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let activation = (wparam.0 & 0xFFFF) as u32;
            if activation != WA_INACTIVE {
                if let Some(state) = get_app_state(hwnd) {
                    state.activate_count = state.activate_count.saturating_add(1);
                    refresh_status_line(hwnd, state);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            let ctrl_id = (wparam.0 & 0xFFFF) as i32;
            let notify_code = ((wparam.0 >> 16) & 0xFFFF) as u32;

            // Critically: NEVER call SetForegroundWindow or SetFocus in any WM_COMMAND handler!
            match (ctrl_id, notify_code) {
                (ID_APPLY_BUTTON, code) if code == BN_CLICKED => {
                    let input_text = GetDlgItem(Some(hwnd), ID_INPUT_EDIT)
                        .map(|h| get_window_text_string(h))
                        .unwrap_or_default();
                    if let Some(state) = get_app_state(hwnd) {
                        state.submit_count = state.submit_count.saturating_add(1);
                        let result = format!("Applied #{}: {}", state.submit_count, input_text);
                        if let Ok(lbl) = GetDlgItem(Some(hwnd), ID_RESULT_LABEL) {
                            set_window_text_str(lbl, &result);
                        }
                        state.last_action = format!("Apply #{}", state.submit_count);
                        refresh_status_line(hwnd, state);
                    }
                    return LRESULT(0);
                }
                (ID_ENABLE_CHECKBOX, code) if code == BN_CLICKED => {
                    let checked = GetDlgItem(Some(hwnd), ID_ENABLE_CHECKBOX)
                        .map(|h| {
                            SendMessageW(h, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0
                                == BST_CHECKED.0 as isize
                        })
                        .unwrap_or(false);
                    if let Some(state) = get_app_state(hwnd) {
                        state.last_action =
                            format!("CheckBox={}", if checked { "checked" } else { "unchecked" });
                        refresh_status_line(hwnd, state);
                    }
                    return LRESULT(0);
                }
                (ID_CHOICE_COMBOBOX, code) if code == CBN_SELCHANGE => {
                    let selected = GetDlgItem(Some(hwnd), ID_CHOICE_COMBOBOX)
                        .ok()
                        .and_then(|h| {
                            let idx =
                                SendMessageW(h, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0;
                            if idx < 0 {
                                return None;
                            }
                            let mut buf = [0u16; 128];
                            let n = SendMessageW(
                                h,
                                CB_GETLBTEXT,
                                Some(WPARAM(idx as usize)),
                                Some(LPARAM(buf.as_mut_ptr() as isize)),
                            )
                            .0;
                            if n < 0 {
                                None
                            } else {
                                Some(String::from_utf16_lossy(&buf[..n as usize]))
                            }
                        })
                        .unwrap_or_else(|| "(none)".to_string());
                    if let Some(state) = get_app_state(hwnd) {
                        state.last_action = format!("ComboBox={selected}");
                        refresh_status_line(hwnd, state);
                    }
                    return LRESULT(0);
                }
                (ID_SCROLL_LISTBOX, code) if code == LBN_SELCHANGE => {
                    let selected = GetDlgItem(Some(hwnd), ID_SCROLL_LISTBOX)
                        .ok()
                        .and_then(|h| {
                            let idx =
                                SendMessageW(h, LB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0;
                            if idx < 0 {
                                return None;
                            }
                            let mut buf = [0u16; 128];
                            let n = SendMessageW(
                                h,
                                LB_GETTEXT,
                                Some(WPARAM(idx as usize)),
                                Some(LPARAM(buf.as_mut_ptr() as isize)),
                            )
                            .0;
                            if n < 0 {
                                None
                            } else {
                                Some(String::from_utf16_lossy(&buf[..n as usize]))
                            }
                        })
                        .unwrap_or_else(|| "(none)".to_string());
                    if let Some(state) = get_app_state(hwnd) {
                        state.last_action = format!("ListBox={selected}");
                        refresh_status_line(hwnd, state);
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_CANVAS_CLICKED => {
            let hit_target = (wparam.0 >> 31) != 0;
            let count = (wparam.0 & 0x7FFF_FFFF) as u32;
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Some(state) = get_app_state(hwnd) {
                state.canvas_clicks = count;
                state.last_action = format!(
                    "Canvas({x},{y},hit={})",
                    if hit_target { "yes" } else { "no" }
                );
                refresh_status_line(hwnd, state);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let r = *suggested;
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            if let Some(state) = get_app_state(hwnd) {
                state.dpi = new_dpi.max(96);
                let new_font = create_ui_font(state.dpi);
                apply_font_to_children(hwnd, new_font);
                if !state.font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(state.font.0));
                }
                state.font = new_font;
                layout_children(hwnd, state.dpi);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut AppState;
            if !ptr.is_null() {
                let state = Box::from_raw(ptr);
                if !state.font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(state.font.0));
                }
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    let opts = parse_cli();

    unsafe {
        // Enable Per-Monitor DPI Awareness V2 BEFORE creating any window
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let hinstance = HINSTANCE(GetModuleHandleW(None).expect("GetModuleHandleW").0);
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();

        // Register custom pure-canvas child class ("AcuPureCanvas")
        let canvas_class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(pure_canvas_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: HBRUSH(GetStockObject(windows::Win32::Graphics::Gdi::WHITE_BRUSH).0),
            lpszClassName: w!("AcuPureCanvas"),
            ..Default::default()
        };
        let _ = RegisterClassW(&canvas_class);

        // Register main window class ("AcuTestAppMain")
        let main_class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut c_void),
            lpszClassName: w!("AcuTestAppMain"),
            ..Default::default()
        };
        let atom = RegisterClassW(&main_class);
        assert!(atom != 0, "RegisterClassW(AcuTestAppMain) failed");

        let title_wide = to_wide(&opts.title);
        let x = opts.x.unwrap_or(CW_USEDEFAULT);
        let y = opts.y.unwrap_or(CW_USEDEFAULT);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("AcuTestAppMain"),
            PCWSTR(title_wide.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            660,
            620,
            None,
            None,
            Some(hinstance),
            None,
        )
        .expect("CreateWindowExW(AcuTestAppMain) failed");

        // Scale initial window size to monitor DPI cleanly
        let dpi = GetDpiForWindow(hwnd).max(96);
        let scaled_w = scale_px(660, dpi);
        let scaled_h = scale_px(620, dpi);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            scaled_w,
            scaled_h,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        layout_children(hwnd, dpi);

        let show_cmd = if opts.no_activate {
            SW_SHOWNOACTIVATE
        } else {
            SW_SHOWNORMAL
        };
        let _ = ShowWindow(hwnd, show_cmd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
