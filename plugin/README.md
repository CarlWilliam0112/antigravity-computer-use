# Antigravity Computer Use Plugin (Windows 11 x64) / Windows 桌面操控插件 (`v0.3.0-preview`)

> **中文简介**：面向 **Google Antigravity** 的安全、可观测 Windows 11 桌面与浏览器操控插件（Rust 原生实现）。提供**类 macOS 风格独立可见 AI 光标**、原生 Windows 系统高清字体与全界面系统语言自适应、默认不抢焦点的独立模式、本地授权的前台协作模式（支持屏幕左上角急停与 `Ctrl+Alt+Shift+Esc` 全局急停）以及密码框自动遮罩与防提示词注入保护。
>
> **意见反馈 / Feedback**：在使用过程中如有任何建议或问题，欢迎通过邮箱 **[yar3176697354@gmail.com](mailto:yar3176697354@gmail.com)** 与我联系，或在 [GitHub Issues](https://github.com/CarlWilliam0112/antigravity-computer-use/issues) 反馈。

---

Safe, observable Windows desktop and browser automation for **Google Antigravity** powered by a native Rust MCP server (`computer-use.exe`).

Instead of hijacking your mouse and keyboard, `antigravity-computer-use` draws an **independent visible cyan-blue AI cursor** and defaults to **Independent mode** — preserving your real mouse pointer, foreground window, keyboard focus, and clipboard while the agent operates on a background target window.

---

## Key Features

- **Independent Visible AI Cursor:** Per-monitor transparent, non-activating click-through overlay (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`) with smooth easing, target highlight, click ripple, status indicators, and a non-activating background preview (`后台`) when the target window is occluded.
- **Server-Enforced Safety Modes:**
  - **Independent Mode (default):** App API, user-authorized browser CDP target page, and verified non-focus-stealing UIA patterns only. Never auto-falls back to Foreground mode.
  - **Foreground Collaboration Mode (opt-in):** Enabled only by explicit local user authorization for canvas-only apps, system hotkeys, Unicode typing, or coordinate clicks/drags; auto-brings the approved window to front and pauses immediately via the top-left screen-corner failsafe or global `Ctrl+Alt+Shift+Esc` emergency-stop hotkey.
- **Hybrid Routing & Closed-Loop Verification:** Separates Locate from Act, verifies post-conditions (`verified`, `blocked`, `stale_state`, `failed`, `unknown_outcome`), enforces idempotency (`action_id`), and never auto-retries `unknown_outcome` on side-effect actions.
- **Local Safety Controls:** System tray menu (**Authorize / Pause / Resume / Emergency Stop**) and an independent global emergency-stop hotkey (default `Ctrl+Alt+Shift+Escape`, with conflict detection).
- **Reuses Your Antigravity Model:** No separate LLM API key required; screenshots returned via MCP image content flow directly into Antigravity's multimodal model.

---

## Prerequisites

- **OS:** Windows 11 x64 (interactive desktop session)
- **Host:** Google Antigravity App / IDE
- **Building from source:** Rust stable toolchain (`x86_64-pc-windows-msvc`) + Visual Studio 2022 C++ Build Tools & Windows 11 SDK

---

## Build, Package & Install

All packaging and install scripts are compatible with **Windows PowerShell 5.1** and safely handle install paths containing spaces and Chinese/Unicode characters.

### 1. Build the Release Binary

From the repository root:

```powershell
cargo build --release --bin computer-use
```

### 2. Package the Plugin Bundle

Stages `plugin/*` together with `target\release\computer-use.exe` into `dist\antigravity-computer-use\`:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\package-plugin.ps1
```

Optional flags:
- `-Build` — runs `cargo build --release --bin computer-use` before staging
- `-Zip` — also writes `dist\antigravity-computer-use-<version>.zip`
- `-OutDir "<custom path>"` — stages into a custom output directory (supports spaces and Unicode/Chinese paths)

### 3. Install into Antigravity

Copies the packaged plugin bundle into `%USERPROFILE%\.gemini\config\plugins\antigravity-computer-use\`:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\install-plugin.ps1 -Force
```

Optional flags:
- `-Build` — builds the Rust binary and stages the bundle automatically before installing
- `-PluginsRoot "<custom plugins root>"` — installs into a custom plugins directory (e.g., workspace `.agents\plugins`)
- `-ResolveAbsoluteCommand` — rewrites `mcpServers.antigravity-computer-use.command` in the installed `mcp_config.json` to the exact resolved absolute binary path instead of `${PLUGIN_ROOT}/bin/computer-use.exe` (useful if testing on a host build that only expands `${PLUGIN_ROOT}` in `args`/`cwd`/`env`)

> **Important:** The installer never reads or edits `%USERPROFILE%\.gemini\config\config.json`. Antigravity automatically discovers plugin directories placed under `%USERPROFILE%\.gemini\config\plugins\`.

### 4. Verify in Antigravity

1. Open Antigravity and inspect **Additional Options (...) > MCP Servers** (or the **Customizations / Plugins** page) to confirm `antigravity-computer-use` is listed and connected.
   - If the desktop UI cache has not yet surfaced a newly created plugin directory, refresh the UI or restart the Antigravity desktop app.
2. Ask Antigravity in chat:
   > *"List open desktop windows and verify the Computer Use screenshot pipeline."*

---

## Uninstall

Remove the installed plugin directory cleanly (without touching `config.json`):

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-plugin.ps1
```

If `bin\computer-use.exe` is currently running under Antigravity, either disable the plugin in the Antigravity **Plugins** UI first or pass `-StopRunningServer` to stop only the matching installed `computer-use.exe` process before removing the folder:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-plugin.ps1 -StopRunningServer
```

You can also uninstall the plugin directly from its page in Antigravity's **Customizations / Plugins** UI.

---

## Privacy & Security Notice

> **Read before using on sensitive windows:**
>
> - **Screen Captures May Leave Your Machine:** When the agent calls `observe`, screenshots (excluding the AI cursor overlay) and structured UI/DOM/OCR observations are returned to the active Antigravity multimodal model and **may be transmitted to your configured cloud model provider**.
> - **Sensitive Field Protections:** Password fields are never read, sensitive regions are masked before returning captures, and screenshots, typed text, and control values are **not persisted to disk by default**.
> - **Prompt Injection Defense:** On-screen text, window titles, OCR text, and webpage DOM content are treated strictly as untrusted observation data.
> - **Stay in Control:** Use the system tray menu or global emergency-stop hotkey at any time to pause or halt automation immediately.

---

## Plugin Bundle Layout

```text
antigravity-computer-use/
├── plugin.json                    # Antigravity plugin manifest
├── mcp_config.json                # Local stdio MCP server registration (${PLUGIN_ROOT})
├── README.md                      # User documentation
├── assets/
│   └── logo.svg                   # Square high-contrast cyan-blue AI cursor icon
├── bin/
│   └── computer-use.exe           # Native Windows 11 x64 Rust MCP server (added during packaging)
├── rules/
│   └── AGENTS.md                  # Always-on routing & safety guardrails
└── skills/
    └── computer-use/
        └── SKILL.md               # Step-by-step Computer Use agent workflow
```

---

## Troubleshooting

### 1. MCP Server Fails to Start with `${PLUGIN_ROOT}` in `command`
If your Antigravity build expands `${PLUGIN_ROOT}` in `args`/`cwd`/`env` but not in `command`, reinstall with `-ResolveAbsoluteCommand`:
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\install-plugin.ps1 -Force -ResolveAbsoluteCommand
```
This writes the exact UTF-8 absolute path (supporting spaces and Chinese characters) directly into the installed `mcp_config.json`.

### 2. Upgrade Fails Because `computer-use.exe` Is Locked
Windows locks running `.exe` binaries. Either disable the plugin temporarily in Antigravity's Plugins UI, restart the MCP server after upgrading, or stop the old server first:
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-plugin.ps1 -StopRunningServer
powershell -ExecutionPolicy Bypass -File .\scripts\install-plugin.ps1 -Force
```

### 3. Missing Windows OCR Language Packs
Windows built-in OCR (`Windows.Media.Ocr`) can only recognize languages whose Windows OCR pack is installed. Check installed OCR languages in PowerShell:
```powershell
Add-Type -AssemblyName System.Runtime.WindowsRuntime
[Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]::AvailableRecognizerLanguages | Select-Object LanguageTag, DisplayName
```
To add English (`en-US`) or Chinese (`zh-Hans-CN`) OCR, install the language pack under **Windows Settings > Time & language > Language & region**, or in an elevated PowerShell prompt run:
```powershell
Add-WindowsCapability -Online -Name "Language.OCR~~~en-US~0.0.1.0"
```

### 4. Protected, Minimized, or Elevated (UAC Admin) Windows
- **Elevated windows (`elevation_mismatch`):** A non-elevated MCP server cannot drive an Administrator window due to Windows UIPI (User Interface Privilege Isolation). The server returns `blocked` (`elevation_mismatch`) rather than silently failing.
- **DRM / Protected / Minimized windows (`capture_protected_or_black`, `capture_stale_frame`, `window_minimized_or_cloaked`):** `observe` detects protected, black, minimized/cloaked, or stale frames and reports them explicitly. Restore a minimized window before automating it.

### 5. Connecting to a Dedicated Browser via CDP
In Independent mode, browser DOM automation only connects to a **user-authorized dedicated browser instance** started with a separate profile directory and local debugging port, for example:
```powershell
msedge.exe --remote-debugging-port=9222 --user-data-dir="$env:LOCALAPPDATA\antigravity-computer-use-edge"
```
Never attach to your everyday personal browser profile without explicit authorization.
