//! System tray icon (`Shell_NotifyIconW`) and local-only control context menu.
//!
//! Allows the local desktop user to:
//! - Authorize Independent Mode
//! - Authorize Foreground Collaboration Mode
//! - Pause AI
//! - Resume AI
//! - Trigger Emergency Stop
//!
//! Runs strictly on the dedicated Win32 GUI message-loop thread.

use crate::i18n::UiLocale;
use crate::renderer::{palette, Surface};
use crate::settings::{
    AnimationSpeedPreset, CursorSizePreset, CursorTheme, HotkeyPreset, OverlaySettings,
};
use acu_core::{ControlMode, CursorPhase, LocalControlEvent, LocalControlEventKind};
use std::ffi::c_void;
use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    PostMessageW, SetForegroundWindow, TrackPopupMenuEx, HICON, ICONINFO, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP,
    WM_NULL,
};

/// Custom window message sent by Windows Explorer when the user interacts with the tray icon.
pub const WM_APP_TRAY: u32 = WM_APP + 0x11;

const TRAY_UID: u32 = 0xAC10;

// Popup menu command IDs
const CMD_MODE_INDEPENDENT: u32 = 1001;
const CMD_MODE_FOREGROUND: u32 = 1002;
const CMD_PAUSE: u32 = 1003;
const CMD_RESUME: u32 = 1004;
const CMD_EMERGENCY_STOP: u32 = 1005;
const CMD_TOGGLE_FLOATING_BAR: u32 = 1010;
const CMD_TOGGLE_AUTO_PROBE: u32 = 1015;
const CMD_THEME_CYAN: u32 = 1020;
const CMD_THEME_EMERALD: u32 = 1021;
const CMD_THEME_VIOLET: u32 = 1022;
const CMD_THEME_AMBER: u32 = 1023;
const CMD_SIZE_SMALL: u32 = 1030;
const CMD_SIZE_STANDARD: u32 = 1031;
const CMD_SIZE_LARGE: u32 = 1032;
const CMD_SPEED_NORMAL: u32 = 1035;
const CMD_SPEED_DEMO: u32 = 1036;
const CMD_HK_CTRL_ALT_SHIFT_ESC: u32 = 1040;
const CMD_HK_CTRL_ALT_PAUSE: u32 = 1041;
const CMD_HK_CTRL_SHIFT_F12: u32 = 1042;
const CMD_HK_ALT_SHIFT_ESC: u32 = 1043;
const CMD_OPEN_CONFIG_DIR: u32 = 1050;

/// Result of a user clicking an item in the localized System Tray menu.
#[derive(Debug, Clone)]
pub enum TrayAction {
    Control(LocalControlEvent),
    ToggleFloatingBar,
    ToggleAutoProbe,
    SetTheme(CursorTheme),
    SetCursorSize(CursorSizePreset),
    SetAnimationSpeed(AnimationSpeedPreset),
    SetHotkey(HotkeyPreset),
    OpenConfigFolder,
}

/// Owns the Win32 system tray icon and handles its local context menu.
pub struct TrayController {
    hwnd: HWND,
    hicon: HICON,
    installed: bool,
}

impl TrayController {
    /// Install the system tray icon attached to the overlay host window.
    pub fn install(hwnd: HWND, tooltip: &str) -> Self {
        let hicon = create_ai_tray_icon();
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE
                | NIF_TIP
                | if !hicon.is_invalid() {
                    NIF_ICON
                } else {
                    Default::default()
                },
            uCallbackMessage: WM_APP_TRAY,
            hIcon: hicon,
            ..Default::default()
        };
        write_wide_buf(&mut nid.szTip, tooltip);

        let installed = unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() };
        if !installed {
            tracing::warn!(
                "Shell_NotifyIconW(NIM_ADD) returned false (headless or Explorer absent)"
            );
        }

        Self {
            hwnd,
            hicon,
            installed,
        }
    }

    /// Create a no-op tray placeholder (for isolated tests opting out of tray registration).
    pub fn disabled(hwnd: HWND) -> Self {
        Self {
            hwnd,
            hicon: HICON::default(),
            installed: false,
        }
    }

    pub fn is_installed(&self) -> bool {
        self.installed
    }

    /// Update the tray icon hover tooltip.
    pub fn update_tooltip(&self, tooltip: &str) {
        if !self.installed {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        write_wide_buf(&mut nid.szTip, tooltip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Display a non-blocking Windows tray balloon notification (e.g. hotkey conflict or Emergency Stop).
    pub fn show_notification(&self, title: &str, body: &str, warning: bool) {
        if !self.installed {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: NIF_INFO,
            dwInfoFlags: if warning { NIIF_WARNING } else { NIIF_INFO },
            ..Default::default()
        };
        write_wide_buf(&mut nid.szInfoTitle, title);
        write_wide_buf(&mut nid.szInfo, body);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Display the local-control popup menu at the cursor position and return any chosen `TrayAction`.
    pub fn show_context_menu(
        &self,
        current_mode: ControlMode,
        current_phase: CursorPhase,
        emergency_latched: bool,
        hotkey_label: &str,
        settings: &OverlaySettings,
    ) -> Option<TrayAction> {
        unsafe {
            let Ok(hmenu) = CreatePopupMenu() else {
                return None;
            };
            let locale = UiLocale::system();

            let display_phase = if emergency_latched {
                CursorPhase::EmergencyStopped
            } else {
                current_phase
            };
            let header = locale.tray_header(current_mode, display_phase);
            append_menu_item(hmenu, MF_STRING | MF_GRAYED, 0, &header);
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

            let ind_flags = if current_mode == ControlMode::Independent {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let fg_flags = if current_mode == ControlMode::ForegroundCollaboration {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };

            append_menu_item(
                hmenu,
                ind_flags,
                CMD_MODE_INDEPENDENT as usize,
                locale.tray_authorize_independent(),
            );
            append_menu_item(
                hmenu,
                fg_flags,
                CMD_MODE_FOREGROUND as usize,
                locale.tray_authorize_foreground(),
            );
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

            let pause_flags = if current_phase == CursorPhase::Paused || emergency_latched {
                MF_STRING | MF_GRAYED
            } else {
                MF_STRING
            };
            let resume_flags = if current_phase == CursorPhase::Paused || emergency_latched {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            let resume_label = if emergency_latched {
                locale.tray_clear_emergency_stop()
            } else {
                locale.tray_resume()
            };

            append_menu_item(hmenu, pause_flags, CMD_PAUSE as usize, locale.tray_pause());
            append_menu_item(hmenu, resume_flags, CMD_RESUME as usize, resume_label);
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

            // Floating control bar toggle
            let (bar_lbl, theme_lbl, size_lbl, hk_lbl, cfg_lbl) = match locale {
                UiLocale::ZhHans => (
                    "显示顶部悬浮控制条",
                    "光标配色主题",
                    "光标大小",
                    "自定义急停热键",
                    "打开配置与白名单目录...",
                ),
                UiLocale::ZhHant => (
                    "顯示頂部懸浮控制列",
                    "游標配色主題",
                    "游標大小",
                    "自訂緊急停止快速鍵",
                    "開啟設定與白名單資料夾...",
                ),
                _ => (
                    "Show Floating Control Bar",
                    "Cursor Theme",
                    "Cursor Size",
                    "Emergency Stop Hotkey",
                    "Open Config & Allowlist Folder...",
                ),
            };
            let bar_flags = if settings.show_floating_bar {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            append_menu_item(hmenu, bar_flags, CMD_TOGGLE_FLOATING_BAR as usize, bar_lbl);

            let auto_probe_flags = if settings.auto_probe_controls {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            append_menu_item(
                hmenu,
                auto_probe_flags,
                CMD_TOGGLE_AUTO_PROBE as usize,
                locale.tray_auto_probe_controls(),
            );

            // Cursor Theme submenu
            if let Ok(theme_menu) = CreatePopupMenu() {
                for (theme, cmd) in [
                    (CursorTheme::Cyan, CMD_THEME_CYAN),
                    (CursorTheme::Emerald, CMD_THEME_EMERALD),
                    (CursorTheme::Violet, CMD_THEME_VIOLET),
                    (CursorTheme::Amber, CMD_THEME_AMBER),
                ] {
                    let flags = if settings.cursor_theme == theme {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    append_menu_item(theme_menu, flags, cmd as usize, theme.display_name(locale));
                }
                append_menu_item(hmenu, MF_POPUP, theme_menu.0 as usize, theme_lbl);
            }

            // Cursor Size submenu
            if let Ok(size_menu) = CreatePopupMenu() {
                for (sz, cmd) in [
                    (CursorSizePreset::Small, CMD_SIZE_SMALL),
                    (CursorSizePreset::Standard, CMD_SIZE_STANDARD),
                    (CursorSizePreset::Large, CMD_SIZE_LARGE),
                ] {
                    let flags = if settings.cursor_size == sz {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    append_menu_item(size_menu, flags, cmd as usize, sz.display_name(locale));
                }
                append_menu_item(hmenu, MF_POPUP, size_menu.0 as usize, size_lbl);
            }

            // Animation Speed submenu
            if let Ok(speed_menu) = CreatePopupMenu() {
                for (speed, cmd) in [
                    (AnimationSpeedPreset::Normal, CMD_SPEED_NORMAL),
                    (AnimationSpeedPreset::Demo, CMD_SPEED_DEMO),
                ] {
                    let flags = if settings.animation_speed == speed {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    append_menu_item(speed_menu, flags, cmd as usize, speed.display_name(locale));
                }
                append_menu_item(
                    hmenu,
                    MF_POPUP,
                    speed_menu.0 as usize,
                    locale.tray_animation_speed(),
                );
            }

            // Emergency Hotkey submenu
            if let Ok(hk_menu) = CreatePopupMenu() {
                for (preset, cmd) in [
                    (HotkeyPreset::CtrlAltShiftEsc, CMD_HK_CTRL_ALT_SHIFT_ESC),
                    (HotkeyPreset::CtrlAltPause, CMD_HK_CTRL_ALT_PAUSE),
                    (HotkeyPreset::CtrlShiftF12, CMD_HK_CTRL_SHIFT_F12),
                    (HotkeyPreset::AltShiftEsc, CMD_HK_ALT_SHIFT_ESC),
                ] {
                    let flags = if settings.emergency_hotkey == preset {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    };
                    append_menu_item(hk_menu, flags, cmd as usize, preset.label());
                }
                append_menu_item(hmenu, MF_POPUP, hk_menu.0 as usize, hk_lbl);
            }

            append_menu_item(hmenu, MF_STRING, CMD_OPEN_CONFIG_DIR as usize, cfg_lbl);
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

            let stop_label = locale.tray_emergency_stop(hotkey_label);
            append_menu_item(hmenu, MF_STRING, CMD_EMERGENCY_STOP as usize, &stop_label);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);

            // Standard Win32 tray menu idiom: set host foreground ONLY when the user explicitly clicked the tray icon.
            let _ = SetForegroundWindow(self.hwnd);
            let chosen = TrackPopupMenuEx(
                hmenu,
                (TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY).0,
                pt.x,
                pt.y,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(
                Some(self.hwnd),
                WM_NULL,
                Default::default(),
                Default::default(),
            );
            let _ = DestroyMenu(hmenu);

            let cmd = chosen.0 as u32;
            match cmd {
                CMD_MODE_INDEPENDENT => Some(TrayAction::Control(LocalControlEvent {
                    kind: LocalControlEventKind::ModeChangedLocally {
                        new_mode: ControlMode::Independent,
                    },
                })),
                CMD_MODE_FOREGROUND => Some(TrayAction::Control(LocalControlEvent {
                    kind: LocalControlEventKind::ModeChangedLocally {
                        new_mode: ControlMode::ForegroundCollaboration,
                    },
                })),
                CMD_PAUSE => Some(TrayAction::Control(LocalControlEvent {
                    kind: LocalControlEventKind::PauseRequested {
                        reason: locale.tray_pause_reason().to_string(),
                    },
                })),
                CMD_RESUME => Some(TrayAction::Control(LocalControlEvent {
                    kind: LocalControlEventKind::ResumeRequested,
                })),
                CMD_EMERGENCY_STOP => Some(TrayAction::Control(LocalControlEvent {
                    kind: LocalControlEventKind::EmergencyStopTriggered {
                        source: "system_tray".to_string(),
                    },
                })),
                CMD_TOGGLE_FLOATING_BAR => Some(TrayAction::ToggleFloatingBar),
                CMD_TOGGLE_AUTO_PROBE => Some(TrayAction::ToggleAutoProbe),
                CMD_THEME_CYAN => Some(TrayAction::SetTheme(CursorTheme::Cyan)),
                CMD_THEME_EMERALD => Some(TrayAction::SetTheme(CursorTheme::Emerald)),
                CMD_THEME_VIOLET => Some(TrayAction::SetTheme(CursorTheme::Violet)),
                CMD_THEME_AMBER => Some(TrayAction::SetTheme(CursorTheme::Amber)),
                CMD_SIZE_SMALL => Some(TrayAction::SetCursorSize(CursorSizePreset::Small)),
                CMD_SIZE_STANDARD => Some(TrayAction::SetCursorSize(CursorSizePreset::Standard)),
                CMD_SIZE_LARGE => Some(TrayAction::SetCursorSize(CursorSizePreset::Large)),
                CMD_SPEED_NORMAL => {
                    Some(TrayAction::SetAnimationSpeed(AnimationSpeedPreset::Normal))
                }
                CMD_SPEED_DEMO => Some(TrayAction::SetAnimationSpeed(AnimationSpeedPreset::Demo)),
                CMD_HK_CTRL_ALT_SHIFT_ESC => {
                    Some(TrayAction::SetHotkey(HotkeyPreset::CtrlAltShiftEsc))
                }
                CMD_HK_CTRL_ALT_PAUSE => Some(TrayAction::SetHotkey(HotkeyPreset::CtrlAltPause)),
                CMD_HK_CTRL_SHIFT_F12 => Some(TrayAction::SetHotkey(HotkeyPreset::CtrlShiftF12)),
                CMD_HK_ALT_SHIFT_ESC => Some(TrayAction::SetHotkey(HotkeyPreset::AltShiftEsc)),
                CMD_OPEN_CONFIG_DIR => Some(TrayAction::OpenConfigFolder),
                _ => None,
            }
        }
    }

    /// Remove the tray icon and release its HICON cleanly.
    pub fn remove(&mut self) {
        if self.installed {
            let nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.installed = false;
        }
        if !self.hicon.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.hicon);
            }
            self.hicon = HICON::default();
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.remove();
    }
}

fn append_menu_item(
    hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: usize,
    text: &str,
) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = AppendMenuW(hmenu, flags, id, PCWSTR(wide.as_ptr()));
    }
}

fn write_wide_buf(dst: &mut [u16], text: &str) {
    dst.fill(0);
    if dst.is_empty() {
        return;
    }
    let max_chars = dst.len() - 1;
    for (slot, unit) in dst.iter_mut().take(max_chars).zip(text.encode_utf16()) {
        *slot = unit;
    }
}

/// Programmatically synthesize a high-DPI 64x64 macOS-style AI pointer HICON (supersampled for razor-sharp taskbar clarity).
fn create_ai_tray_icon() -> HICON {
    const ICON_SIZE: i32 = 64;
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ICON_SIZE,
                biHeight: -ICON_SIZE, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(color_bmp) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return HICON::default();
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            return HICON::default();
        }

        let buf =
            std::slice::from_raw_parts_mut(bits as *mut u8, (ICON_SIZE * ICON_SIZE * 4) as usize);
        let mut surface = Surface::from_slice(ICON_SIZE, ICON_SIZE, buf);
        surface.clear_transparent();
        // Sleek dark-glass macOS rounded icon tile with luminous cyan AI rim + crisp macOS pointer
        surface.fill_rounded_rect(3.0, 3.0, 58.0, 58.0, 14.0, palette::MAC_ICON_BG);
        surface.stroke_rounded_rect(3.5, 3.5, 57.0, 57.0, 14.0, 3.0, palette::CYAN_BRIGHT, false);
        surface.draw_ai_arrow(19.0, 11.0, 1.75);
        surface.fill_circle(48.0, 48.0, 6.0, palette::CYAN_BRIGHT);

        let mask_bmp = CreateBitmap(ICON_SIZE, ICON_SIZE, 1, 1, None);
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&icon_info).unwrap_or_default();

        let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        if !mask_bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(mask_bmp.0));
        }
        hicon
    }
}
