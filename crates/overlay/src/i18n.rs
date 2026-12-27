//! Automatic Windows display-language localization for the tray control panel,
//! overlay HUD labels, background preview card, and local authorization dialogs.
//!
//! Queries `GetUserDefaultUILanguage()` so every UI string automatically matches
//! whatever display language Windows is configured to use.

use acu_core::{ControlMode, CursorPhase};
use windows::Win32::Globalization::GetUserDefaultUILanguage;

/// Detected Windows display UI language bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiLocale {
    ZhHans,
    ZhHant,
    Ja,
    Ko,
    En,
}

impl UiLocale {
    /// Detect the current user's Windows UI display language.
    pub fn system() -> Self {
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        Self::from_lang_id(lang_id)
    }

    /// Map a Win32 `LANGID` (`PRIMARYLANGID` + `SUBLANGID`) to `UiLocale`.
    pub fn from_lang_id(lang_id: u16) -> Self {
        let primary = lang_id & 0x03FF;
        let sub = (lang_id >> 10) & 0x003F;
        match primary {
            // LANG_CHINESE (0x04)
            0x04 => match sub {
                // SUBLANG_CHINESE_TRADITIONAL (0x01), HONGKONG (0x03), MACAU (0x05)
                0x01 | 0x03 | 0x05 => Self::ZhHant,
                // SUBLANG_CHINESE_SIMPLIFIED (0x02), SINGAPORE (0x04), etc.
                _ => Self::ZhHans,
            },
            // LANG_JAPANESE (0x11)
            0x11 => Self::Ja,
            // LANG_KOREAN (0x12)
            0x12 => Self::Ko,
            _ => Self::En,
        }
    }

    pub fn mode_name(self, mode: ControlMode) -> &'static str {
        match (self, mode) {
            (Self::ZhHans, ControlMode::Independent) => "独立模式",
            (Self::ZhHans, ControlMode::ForegroundCollaboration) => "前台协作",
            (Self::ZhHans, ControlMode::Isolation) => "隔离模式",

            (Self::ZhHant, ControlMode::Independent) => "獨立模式",
            (Self::ZhHant, ControlMode::ForegroundCollaboration) => "前景協作",
            (Self::ZhHant, ControlMode::Isolation) => "隔離模式",

            (Self::Ja, ControlMode::Independent) => "独立モード",
            (Self::Ja, ControlMode::ForegroundCollaboration) => "フォアグラウンド協調",
            (Self::Ja, ControlMode::Isolation) => "隔離モード",

            (Self::Ko, ControlMode::Independent) => "독립 모드",
            (Self::Ko, ControlMode::ForegroundCollaboration) => "포그라운드 협업",
            (Self::Ko, ControlMode::Isolation) => "격리 모드",

            (Self::En, ControlMode::Independent) => "Independent",
            (Self::En, ControlMode::ForegroundCollaboration) => "Foreground",
            (Self::En, ControlMode::Isolation) => "Isolation",
        }
    }

    pub fn phase_name(self, phase: CursorPhase) -> &'static str {
        match (self, phase) {
            (Self::ZhHans, CursorPhase::Idle) => "空闲",
            (Self::ZhHans, CursorPhase::Moving) => "移动中",
            (Self::ZhHans, CursorPhase::Highlighting) => "定位中",
            (Self::ZhHans, CursorPhase::Clicking) => "点击中",
            (Self::ZhHans, CursorPhase::Typing) => "输入中",
            (Self::ZhHans, CursorPhase::ApiOperating) => "接口操作",
            (Self::ZhHans, CursorPhase::Verified) => "已完成",
            (Self::ZhHans, CursorPhase::Failed) => "失败",
            (Self::ZhHans, CursorPhase::Paused) => "已暂停",
            (Self::ZhHans, CursorPhase::EmergencyStopped) => "已急停",

            (Self::ZhHant, CursorPhase::Idle) => "閒置",
            (Self::ZhHant, CursorPhase::Moving) => "移動中",
            (Self::ZhHant, CursorPhase::Highlighting) => "定位中",
            (Self::ZhHant, CursorPhase::Clicking) => "點擊中",
            (Self::ZhHant, CursorPhase::Typing) => "輸入中",
            (Self::ZhHant, CursorPhase::ApiOperating) => "介面操作",
            (Self::ZhHant, CursorPhase::Verified) => "已完成",
            (Self::ZhHant, CursorPhase::Failed) => "失敗",
            (Self::ZhHant, CursorPhase::Paused) => "已暫停",
            (Self::ZhHant, CursorPhase::EmergencyStopped) => "已急停",

            (Self::Ja, CursorPhase::Idle) => "待機中",
            (Self::Ja, CursorPhase::Moving) => "移動中",
            (Self::Ja, CursorPhase::Highlighting) => "強調中",
            (Self::Ja, CursorPhase::Clicking) => "クリック中",
            (Self::Ja, CursorPhase::Typing) => "入力中",
            (Self::Ja, CursorPhase::ApiOperating) => "API 操作",
            (Self::Ja, CursorPhase::Verified) => "完了",
            (Self::Ja, CursorPhase::Failed) => "失敗",
            (Self::Ja, CursorPhase::Paused) => "一時停止",
            (Self::Ja, CursorPhase::EmergencyStopped) => "緊急停止",

            (Self::Ko, CursorPhase::Idle) => "대기",
            (Self::Ko, CursorPhase::Moving) => "이동 중",
            (Self::Ko, CursorPhase::Highlighting) => "강조 중",
            (Self::Ko, CursorPhase::Clicking) => "클릭 중",
            (Self::Ko, CursorPhase::Typing) => "입력 중",
            (Self::Ko, CursorPhase::ApiOperating) => "API 작업",
            (Self::Ko, CursorPhase::Verified) => "완료",
            (Self::Ko, CursorPhase::Failed) => "실패",
            (Self::Ko, CursorPhase::Paused) => "일시 중지",
            (Self::Ko, CursorPhase::EmergencyStopped) => "긴급 중지",

            (Self::En, CursorPhase::Idle) => "Idle",
            (Self::En, CursorPhase::Moving) => "Moving",
            (Self::En, CursorPhase::Highlighting) => "Highlighting",
            (Self::En, CursorPhase::Clicking) => "Clicking",
            (Self::En, CursorPhase::Typing) => "Typing",
            (Self::En, CursorPhase::ApiOperating) => "API",
            (Self::En, CursorPhase::Verified) => "Verified",
            (Self::En, CursorPhase::Failed) => "Failed",
            (Self::En, CursorPhase::Paused) => "Paused",
            (Self::En, CursorPhase::EmergencyStopped) => "Stopped",
        }
    }

    pub fn tray_header(self, mode: ControlMode, phase: CursorPhase) -> String {
        format!(
            "Antigravity AI  [{} | {}]",
            self.mode_name(mode),
            self.phase_name(phase)
        )
    }

    pub fn tray_authorize_independent(self) -> &'static str {
        match self {
            Self::ZhHans => "授权独立模式（默认后台）",
            Self::ZhHant => "授權獨立模式（預設背景）",
            Self::Ja => "独立モードを許可（デフォルト）",
            Self::Ko => "독립 모드 허용 (기본)",
            Self::En => "Authorize Independent Mode",
        }
    }

    pub fn tray_authorize_foreground(self) -> &'static str {
        match self {
            Self::ZhHans => "授权前台协作模式",
            Self::ZhHant => "授權前景協作模式",
            Self::Ja => "フォアグラウンド協調モードを許可",
            Self::Ko => "포그라운드 협업 모드 허용",
            Self::En => "Authorize Foreground Mode",
        }
    }

    pub fn tray_pause(self) -> &'static str {
        match self {
            Self::ZhHans => "暂停 AI",
            Self::ZhHant => "暫停 AI",
            Self::Ja => "AI を一時停止",
            Self::Ko => "AI 일시 중지",
            Self::En => "Pause AI",
        }
    }

    pub fn tray_resume(self) -> &'static str {
        match self {
            Self::ZhHans => "恢复 AI",
            Self::ZhHant => "恢復 AI",
            Self::Ja => "AI を再開",
            Self::Ko => "AI 다시 시작",
            Self::En => "Resume AI",
        }
    }

    pub fn tray_clear_emergency_stop(self) -> &'static str {
        match self {
            Self::ZhHans => "解除急停并恢复 AI",
            Self::ZhHant => "解除急停並恢復 AI",
            Self::Ja => "緊急停止を解除して再開",
            Self::Ko => "긴급 중지 해제 및 AI 재개",
            Self::En => "Clear Emergency Stop & Resume AI",
        }
    }

    pub fn tray_emergency_stop(self, hotkey_label: &str) -> String {
        match self {
            Self::ZhHans => format!("紧急停止 ({hotkey_label})"),
            Self::ZhHant => format!("緊急停止 ({hotkey_label})"),
            Self::Ja => format!("緊急停止 ({hotkey_label})"),
            Self::Ko => format!("긴급 중지 ({hotkey_label})"),
            Self::En => format!("Emergency Stop ({hotkey_label})"),
        }
    }

    pub fn tray_animation_speed(self) -> &'static str {
        match self {
            Self::ZhHans => "光标演示速度",
            Self::ZhHant => "游標簡報速度",
            Self::Ja => "カーソルデモ速度",
            Self::Ko => "커서 데모 속도",
            Self::En => "Cursor Speed",
        }
    }

    pub fn tray_auto_probe_controls(self) -> &'static str {
        match self {
            Self::ZhHans => "独立模式自动试探安全控件",
            Self::ZhHant => "獨立模式自動試探安全控制項",
            Self::Ja => "独立モードで安全なコントロールを自動試行",
            Self::Ko => "독립 모드 안전 컨트롤 자동 탐색",
            Self::En => "Auto-Probe Safe Controls (Independent)",
        }
    }

    pub fn tray_pause_reason(self) -> &'static str {
        match self {
            Self::ZhHans => "通过系统托盘暂停",
            Self::ZhHant => "透過系統匣暫停",
            Self::Ja => "システムトレイから一時停止",
            Self::Ko => "시스템 트레이에서 일시 중지됨",
            Self::En => "Paused via System Tray",
        }
    }

    pub fn tray_tooltip(self, mode: ControlMode, phase: CursorPhase) -> String {
        match self {
            Self::ZhHans => format!(
                "Antigravity 电脑操控（{} | {}）",
                self.mode_name(mode),
                self.phase_name(phase)
            ),
            Self::ZhHant => format!(
                "Antigravity 電腦操控（{} | {}）",
                self.mode_name(mode),
                self.phase_name(phase)
            ),
            Self::Ja => format!(
                "Antigravity Computer-Use（{} | {}）",
                self.mode_name(mode),
                self.phase_name(phase)
            ),
            Self::Ko => format!(
                "Antigravity Computer-Use ({} | {})",
                self.mode_name(mode),
                self.phase_name(phase)
            ),
            Self::En => format!(
                "Antigravity Computer-Use ({} | {})",
                self.mode_name(mode),
                self.phase_name(phase)
            ),
        }
    }

    pub fn tray_initial_tooltip(self) -> &'static str {
        match self {
            Self::ZhHans => "Antigravity 电脑操控（右键打开控制菜单）",
            Self::ZhHant => "Antigravity 電腦操控（右鍵開啟控制選單）",
            Self::Ja => "Antigravity Computer-Use（右クリックでメニュー）",
            Self::Ko => "Antigravity Computer-Use (우클릭으로 메뉴 열기)",
            Self::En => "Antigravity Computer-Use (Right-click for controls)",
        }
    }

    pub fn badge_ai_prefix(self, docked: bool, foreground: bool) -> &'static str {
        if docked {
            return match self {
                Self::ZhHans => "AI 接口",
                Self::ZhHant => "AI 介面",
                _ => "AI API",
            };
        }
        if foreground {
            return match self {
                Self::ZhHans => "AI 协作中",
                Self::ZhHant => "AI 協作中",
                Self::Ja => "AI 操作中",
                Self::Ko => "AI 협업 중",
                Self::En => "AI Active",
            };
        }
        "AI"
    }

    pub fn badge_paused(self) -> &'static str {
        match self {
            Self::ZhHans => "已暂停",
            Self::ZhHant => "已暫停",
            Self::Ja => "一時停止",
            Self::Ko => "일시 중지",
            Self::En => "Paused",
        }
    }

    pub fn badge_stopped(self) -> &'static str {
        match self {
            Self::ZhHans => "AI · 已急停",
            Self::ZhHant => "AI · 已急停",
            Self::Ja => "AI · 緊急停止",
            Self::Ko => "AI · 긴급 중지",
            Self::En => "AI · Stopped",
        }
    }

    pub fn preview_header(self) -> &'static str {
        match self {
            Self::ZhHans => "后台预览",
            Self::ZhHant => "背景預覽",
            Self::Ja => "バックグラウンド",
            Self::Ko => "백그라운드",
            Self::En => "Background",
        }
    }

    pub fn banner_emergency_stopped(self, reason: Option<&str>) -> String {
        match self {
            Self::ZhHans => format!("AI 已紧急停止：{}", reason.unwrap_or("已由本地用户触发")),
            Self::ZhHant => format!("AI 已緊急停止：{}", reason.unwrap_or("已由本地使用者觸發")),
            Self::Ja => format!("AI 緊急停止：{}", reason.unwrap_or("ユーザーにより停止")),
            Self::Ko => format!("AI 긴급 중지: {}", reason.unwrap_or("사용자에 의해 중지됨")),
            Self::En => format!(
                "AI Emergency Stopped: {}",
                reason.unwrap_or("Stopped by local user")
            ),
        }
    }

    pub fn banner_paused(self, reason: Option<&str>) -> String {
        match self {
            Self::ZhHans => format!("AI 已暂停：{}", reason.unwrap_or("等待恢复")),
            Self::ZhHant => format!("AI 已暫停：{}", reason.unwrap_or("等待恢復")),
            Self::Ja => format!("AI 一時停止：{}", reason.unwrap_or("再開待ち")),
            Self::Ko => format!("AI 일시 중지: {}", reason.unwrap_or("재개 대기 중")),
            Self::En => format!("AI Paused: {}", reason.unwrap_or("Paused by user")),
        }
    }

    pub fn banner_foreground_active(self) -> &'static str {
        match self {
            Self::ZhHans => "AI 前台协作中 · 移至屏幕左上角或按 Ctrl+Alt+Shift+Esc 强制停止",
            Self::ZhHant => "AI 前景協作中 · 移至螢幕左上角或按 Ctrl+Alt+Shift+Esc 強制停止",
            Self::Ja => {
                "AI フォアグラウンド操作中 · 画面左上隅または Ctrl+Alt+Shift+Esc で緊急停止"
            }
            Self::Ko => "AI 포그라운드 협업 중 · 화면 좌상단 또는 Ctrl+Alt+Shift+Esc로 긴급 중지",
            Self::En => {
                "AI Foreground Mode · Move to top-left corner or press Ctrl+Alt+Shift+Esc to stop"
            }
        }
    }

    pub fn auth_dialog_title(self) -> &'static str {
        match self {
            Self::ZhHans => "Antigravity 电脑操控 — 本地授权确认",
            Self::ZhHant => "Antigravity 電腦操控 — 本地授權確認",
            Self::Ja => "Antigravity Computer-Use — ローカル許可確認",
            Self::Ko => "Antigravity Computer-Use — 로컬 권한 확인",
            Self::En => "Antigravity Computer-Use — Local Authorization",
        }
    }

    pub fn auth_dialog_body(self, mode: ControlMode, summary: &str) -> String {
        let mode_desc = match (self, mode) {
            (Self::ZhHans, ControlMode::Independent) => "独立模式（后台运行，不抢占键鼠与焦点）",
            (Self::ZhHans, ControlMode::ForegroundCollaboration) => {
                "前台协作模式（允许真实鼠标与键盘输入）"
            }
            (Self::ZhHans, ControlMode::Isolation) => "隔离模式",
            (Self::ZhHant, ControlMode::Independent) => "獨立模式（背景執行，不搶占鍵鼠與焦點）",
            (Self::ZhHant, ControlMode::ForegroundCollaboration) => {
                "前景協作模式（允許真實滑鼠與鍵盤輸入）"
            }
            (Self::ZhHant, ControlMode::Isolation) => "隔離模式",
            (_, ControlMode::Independent) => "Independent Mode (Background / Non-Focus-Stealing)",
            (_, ControlMode::ForegroundCollaboration) => {
                "Foreground Collaboration Mode (REAL Mouse/Keyboard Input)"
            }
            (_, ControlMode::Isolation) => "Isolation Mode",
        };
        match self {
            Self::ZhHans => format!(
                "是否授权 Antigravity AI 启动会话？\n\n模式：{mode_desc}\n详情：{summary}\n\n点击“是”授权，点击“否”拒绝。"
            ),
            Self::ZhHant => format!(
                "是否授權 Antigravity AI 啟動工作階段？\n\n模式：{mode_desc}\n詳情：{summary}\n\n點擊「是」授權，點擊「否」拒絕。"
            ),
            _ => format!(
                "Authorize Antigravity AI session?\n\nMode: {mode_desc}\nDetails: {summary}\n\nClick Yes to authorize, or No to deny."
            ),
        }
    }

    pub fn high_impact_dialog_title(self) -> &'static str {
        match self {
            Self::ZhHans => "Antigravity 电脑操控 — 高影响操作确认",
            Self::ZhHant => "Antigravity 電腦操控 — 高影響操作確認",
            Self::Ja => "Antigravity Computer-Use — 重要な操作の確認",
            Self::Ko => "Antigravity Computer-Use — 중요 작업 확인",
            Self::En => "Antigravity Computer-Use — High-Impact Action Confirmation",
        }
    }

    pub fn high_impact_dialog_body(self, summary: &str) -> String {
        match self {
            Self::ZhHans => format!(
                "AI 正在请求执行高影响操作：\n\n{summary}\n\n是否明确允许执行此操作？"
            ),
            Self::ZhHant => format!(
                "AI 正在請求執行高影響操作：\n\n{summary}\n\n是否明確允許執行此操作？"
            ),
            _ => format!(
                "The AI is requesting a high-impact action:\n\n{summary}\n\nDo you explicitly approve executing this action?"
            ),
        }
    }

    pub fn balloon_emergency_title(self) -> &'static str {
        match self {
            Self::ZhHans => "Antigravity AI 已紧急停止",
            Self::ZhHant => "Antigravity AI 已緊急停止",
            Self::Ja => "Antigravity AI 緊急停止",
            Self::Ko => "Antigravity AI 긴급 중지됨",
            Self::En => "Antigravity AI Emergency Stopped",
        }
    }

    pub fn balloon_hotkey_conflict_title(self) -> &'static str {
        match self {
            Self::ZhHans => "紧急停止热键冲突",
            Self::ZhHant => "緊急停止快速鍵衝突",
            Self::Ja => "緊急停止ホットキー競合",
            Self::Ko => "긴급 중지 단축키 충돌",
            Self::En => "Emergency Stop Hotkey Conflict",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_windows_lang_ids_accurately() {
        assert_eq!(UiLocale::from_lang_id(0x0804), UiLocale::ZhHans); // zh-CN
        assert_eq!(UiLocale::from_lang_id(0x1004), UiLocale::ZhHans); // zh-SG
        assert_eq!(UiLocale::from_lang_id(0x0404), UiLocale::ZhHant); // zh-TW
        assert_eq!(UiLocale::from_lang_id(0x0C04), UiLocale::ZhHant); // zh-HK
        assert_eq!(UiLocale::from_lang_id(0x0411), UiLocale::Ja); // ja-JP
        assert_eq!(UiLocale::from_lang_id(0x0412), UiLocale::Ko); // ko-KR
        assert_eq!(UiLocale::from_lang_id(0x0409), UiLocale::En); // en-US
    }

    #[test]
    fn zh_hans_tray_strings_are_localized() {
        let loc = UiLocale::ZhHans;
        assert!(loc
            .tray_header(ControlMode::Independent, CursorPhase::Idle)
            .contains("独立模式"));
        assert!(loc.tray_authorize_foreground().contains("前台协作"));
        assert!(loc.tray_pause().contains("暂停"));
        assert!(loc.tray_resume().contains("恢复"));
        assert!(loc
            .tray_emergency_stop("Ctrl+Alt+Shift+Esc")
            .contains("紧急停止"));
        assert_eq!(loc.tray_animation_speed(), "光标演示速度");
        assert_eq!(loc.tray_auto_probe_controls(), "独立模式自动试探安全控件");
        assert_eq!(UiLocale::En.tray_animation_speed(), "Cursor Speed");
        assert_eq!(
            UiLocale::En.tray_auto_probe_controls(),
            "Auto-Probe Safe Controls (Independent)"
        );
    }
}
