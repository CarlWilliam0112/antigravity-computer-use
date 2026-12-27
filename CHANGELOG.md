# Changelog / 更新日志

**[简体中文](#简体中文更新日志) | [English](#english-changelog)**

> Antigravity Computer Use (Windows 11 x64 / Rust) 版本变更记录。
>
> 意见反馈与联系作者 / Feedback & Contact: **[yar3176697354@gmail.com](mailto:yar3176697354@gmail.com)**

---

## 简体中文更新日志

### `v0.5.0-preview` (v0.5 Preview) — 精准视口、Auto-Probe、Electron CDP 与 CI 桌面端到端验收

本次版本包含 **12 项核心架构与工程升级**，进一步提升浏览器/桌面操控精度、安全性与零停机升级体验：

1. **真实 Chromium/Edge 渲染视口边界 (`WindowInfo.viewport_bounds`)**：通过 `EnumChildWindows` 定位真实 `Chrome_RenderWidgetHostHWND` / `Intermediate D3D Window` 物理屏幕矩形，彻底消除标签栏、地址栏、侧边栏或停靠 DevTools 导致的偏移误差。
2. **缩放页面与侧边栏精准 CDP 坐标映射**：结合 `viewport_bounds` 与页面 `window.innerWidth` / `innerHeight` 动态计算真实 `scale_x` / `scale_y`，在 125% / 80% 网页缩放、Edge 侧边栏与停靠 DevTools 场景下仍实现亚像素级精准点击与框选。
3. **基于 Win32 原理的窗口遮挡判定**：移除硬编码的 `CEF-OSC-WIDGET` 黑名单与 `< 8%` 前台面积启发式特判，改用 `WS_EX_LAYERED` 低透明度检测（`alpha < 16`）、`WS_EX_TRANSPARENT` 点击穿透、`GW_OWNER` 从属浮窗识别及 `WM_NCHITTEST`（`HTTRANSPARENT`）点击穿透探针。
4. **窗口实时缩放/移动事件同步 (`TargetWindowResized`)**：在 `LocalControlEventKind` 与 `OverlayController` 中接入窗口位置/尺寸变化事件，确保目标窗口拖拽、缩放或最大化时覆盖层与坐标映射实时对齐。
5. **独立模式默认白名单实证收敛**：将 `CapabilityAllowlist::default_verified()` 严格收敛至经过真机实测验证不抢焦点的应用与控件（`acu-test-app.exe` 及经实测验证的 `notepad.exe` 控件），移除未经实测的猜测项。
6. **安全自动探测工作流（Safe Auto-Probe）与 `allowlist.json` 持久化**：新增 `is_denied_or_tainted`、`can_auto_probe` 与 `append_allowed_key_to_json`，支持在用户本地开关与确认后安全探测未验证控件的焦点隔离能力并持久化写入用户白名单。
7. **Electron 桌面应用本机回环 CDP 启动器（第 10 个 MCP 工具 `launch_electron_app`）**：支持以临时隔离 `--user-data-dir` 与仅限本机 `127.0.0.1` 的 `--remote-debugging-port` 安全拉起授权的 Electron `.exe` 应用，严格校验可执行路径并拒绝任何非回环 `--remote-debugging-address` 参数，支持 `file://`、`app://` 与本机 `http(s)://` 目标页面同时拦截内部调试页。
8. **可自定义光标动画速度与本地控制扩展**：通过 `AnimationSpeedChanged` / `animation_duration_ms` 与 `AutoProbeSettingChanged` / `auto_probe_enabled` 在覆盖层与托盘中提供动画速度调节与 Auto-Probe 本地控制开关。
9. **Win32 命名事件平滑退出信号 (`Local\AcuGracefulShutdown`)**：`setup.ps1` 升级前优先向运行中的 `computer-use.exe` 发送 `Local\AcuGracefulShutdown` 信号并等待最多 2500ms 让其以退出码 `0` 安全退出，仅在旧版进程超时未退出时才回退至强制结束。
10. **版本隔离二进制安装 (`bin\v<version>\computer-use.exe`)**：`install-plugin.ps1` 按 `plugin.json` 版本号将可执行文件安装到独立版本目录并把 `mcp_config.json` 的 `command` 直接指向该 UTF-8 绝对路径，同时尽力清理旧版 `bin\v*` 目录（自动跳过被占用文件），实现不中断现有 MCP 管道的无锁平滑升级。
11. **单一来源 CI 草稿发布流程 (`.github/workflows/release.yml`)**：推送 `v*` 标签时自动完成格式/Lint/测试、Release 编译、`--self-test-headless` 自检、ZIP 与 `SHA256SUMS.txt` 打包，并以 `draft: true` 创建 GitHub **Draft Release** 等待人工复核后手动发布。
12. **CI 真机 Windows 桌面端到端自检 (`--self-test-desktop`)**：在 `.github/workflows/ci.yml` 中新增 `windows-latest` 真实桌面 E2E 步骤（`ACU_LOCAL_TEST_AUTO_APPROVE=1` + `acu-test-app.exe`），自动化验证真实 Win32 UIA、`PrintWindow` 截屏、遮挡处理与独立模式焦点隔离。

---

### `v0.4.1-preview` (v0.4.1 Preview) — 独立/前台协作双模式完善与实时跟踪

- 完善独立模式（Independent）与前台协作模式（Foreground Collaboration）热切换，支持托盘预授权、悬浮控制条一键切换及前台输入前自动前置目标窗口。
- 新增 `SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE)` 实时窗口缩放/移动追踪与动态 CDP 视口换算。
- 修复 HTTP/1.1 Keep-Alive `/json/list` 解析并过滤内部 `edge://` 目标页面。
- 支持通过托盘菜单一键「解除急停并恢复 AI」，修复悬浮控制条 `WM_SETCURSOR` 指针样式与独立模式下用户真实鼠标自由移动。
- 优化遮挡检测逻辑并修复 `release.yml` 在 Windows PowerShell 5.1 下的编码与通配符 `.bat` 复制问题。

---

### `v0.4.0-preview` (v0.4 Preview) — 一键受控浏览器、OCR 自动 SoM 与局部放大

- 新增第 9 个 MCP 工具 `launch_browser`：一键拉起临时隔离 Profile 的本机 loopback CDP Edge/Chrome，不触碰日常浏览器数据。
- `observe` 新增 OCR 自动编 Set-of-Mark (`SoM`) 号与 `crop_rect` 局部高清放大，并提供 `en-US` OCR 语言包检测与安装指引。
- 新增顶部半透明悬浮迷你控制条、4 种光标配色主题、3 档光标大小、4 组自定义全局急停热键、用户自定义 `%APPDATA%\antigravity-computer-use\allowlist.json` 与 GitHub Actions CI/CD。

---

### `v0.3.0-preview` (v0.3 Preview) — macOS 风格光标、多语言本地化与一键配置

- 全新 macOS 风格 AI 指针渲染与 Windows 原生高清抗锯齿系统字体（微软雅黑 UI / Segoe UI）。
- 托盘控制菜单、本地授权弹窗、状态横幅与后台预览标题自动跟随 Windows 系统显示语言（简体中文 / 繁體中文 / 日本語 / 한국어 / English）。
- 新增双语一键配置脚本（`setup.ps1` / `一键配置.bat` / `一键卸载.bat`）与安装后 `--self-test-headless` 自动自检。

---

### `v0.2.0-preview` (v0.2 Preview) — 首个公开预览版

- 6-Crate Rust 工作区（`acu-core`、`acu-overlay`、`acu-windows-desktop`、`acu-adapters`、`acu-server`、`acu-test-app`），内置 8 个标准 `rmcp` stdio MCP 工具（服务键 `acu`）。
- Per-Monitor DPI Awareness V2、不抢焦点的 Win32/UIA 后台控件通道、本机授权 CDP、密码框零读取纯黑遮罩、`WDA_EXCLUDEFROMCAPTURE` 点击穿透覆盖层与遮挡「后台预览窗」。
- 前台协作模式屏幕左上角强制急停保护、绝对路径 `mcp_config.json` 解析、11/11 项 Windows 11 真机交互验收与 20/20 稳定性测试。

---

## English Changelog

### `v0.5.0-preview` (v0.5 Preview) — Exact Viewports, Safe Auto-Probe, Electron CDP & Desktop CI E2E

This preview delivers **12 major architecture, accuracy, safety, and release-engineering improvements**:

1. **True Chromium/Edge Render Viewport Bounds (`WindowInfo.viewport_bounds`)**: Uses `EnumChildWindows` to locate the real `Chrome_RenderWidgetHostHWND` / `Intermediate D3D Window` physical screen rect, eliminating offset drift from browser chrome, sidebars, and docked DevTools.
2. **Zoom- & Sidebar-Accurate CDP Coordinate Mapping**: Computes exact effective `scale_x` / `scale_y` from `viewport_bounds` and `window.innerWidth` / `innerHeight` so zoomed pages (e.g., 125% / 80%), Edge Sidebar, and docked DevTools map with sub-pixel accuracy.
3. **Principled Win32 Occlusion Detection**: Removes the hardcoded `CEF-OSC-WIDGET` blacklist and `< 8%` foreground heuristic in favor of `WS_EX_LAYERED` alpha (`< 16`), `WS_EX_TRANSPARENT`, `GW_OWNER` owned popups, and `WM_NCHITTEST` (`HTTRANSPARENT`) click-through probing.
4. **Real-Time Target Window Resize Synchronization (`TargetWindowResized`)**: Propagates live window resize/move events through `LocalControlEventKind` and `OverlayController` so overlays and hit-testing stay locked to moving or resizing targets.
5. **Empirically Verified Independent-Mode Allowlist**: Restricts `CapabilityAllowlist::default_verified()` strictly to empirically verified non-focus-stealing apps (`acu-test-app.exe` and verified `notepad.exe` controls), removing unverified guesses.
6. **Safe Auto-Probe Workflow & Persistent `allowlist.json`**: Adds `is_denied_or_tainted`, `can_auto_probe`, and `append_allowed_key_to_json` so unverified controls can be safely probed with explicit local consent and persisted into the user allowlist.
7. **Electron Loopback CDP Launcher (10th MCP Tool: `launch_electron_app`)**: Launches authorized Electron `.exe` apps with an isolated temporary `--user-data-dir` and loopback-only `--remote-debugging-port` (strictly validating `.exe` paths and rejecting non-loopback `--remote-debugging-address`), supporting `file://`, `app://`, and local `http(s)://` pages while blocking internal `chrome://` / `edge://` / `devtools://` targets.
8. **Customizable Cursor Animation Speed & Auto-Probe Local Controls**: Adds `AnimationSpeedChanged` (`animation_duration_ms`) and `AutoProbeSettingChanged` (`auto_probe_enabled`) hooks to `OverlayController` and local tray/overlay controls.
9. **Win32 Named Graceful Shutdown Event (`Local\AcuGracefulShutdown`)**: `setup.ps1` signals `Local\AcuGracefulShutdown` and waits up to 2500ms for `computer-use.exe` to exit cleanly with code `0`, falling back to `Stop-Process -Force` only for older pre-v0.5 binaries.
10. **Versioned Binary Installation (`bin\v<version>\computer-use.exe`)**: `install-plugin.ps1` installs into a version-scoped directory read from `plugin.json`, points `mcp_config.json`'s `command` directly to that exact UTF-8 absolute path, and prunes older `bin\v*` directories best-effort so upgrades never fail on locked active MCP pipes.
11. **Single-Source CI Draft Release Pipeline (`.github/workflows/release.yml`)**: Tag pushes run format/clippy/tests, release build, `--self-test-headless`, ZIP + `SHA256SUMS.txt` packaging, and create a **Draft** GitHub Release (`draft: true`) for human review and manual publishing.
12. **Real Windows Desktop E2E CI Self-Test (`--self-test-desktop`)**: Adds an automated desktop E2E step in `.github/workflows/ci.yml` (`ACU_LOCAL_TEST_AUTO_APPROVE=1` + `acu-test-app.exe`) exercising real Win32 UIA, `PrintWindow` capture, occlusion, and Independent-mode isolation on `windows-latest`.

---

### `v0.4.1-preview` (v0.4.1 Preview) — Complete Mode Switching & Real-Time Resize Tracking

- Completed live Independent / Foreground Collaboration switching via Floating Control Bar and System Tray (including pre-authorization and auto-foreground before `SendInput`).
- Added real-time window resize/move tracking (`SetWinEventHook`) and dynamic CDP viewport mapping.
- Fixed HTTP/1.1 Keep-Alive `/json/list` handling, filtered internal `edge://` targets, added tray Emergency Stop recovery, fixed floating bar `WM_SETCURSOR`, and allowed free user mouse movement in Independent mode.
- Fixed `release.yml` PowerShell encoding and wildcard `*.bat` packaging on Windows runners.

---

### `v0.4.0-preview` (v0.4 Preview) — One-Click `launch_browser`, OCR Auto-SoM & `crop_rect` Zoom

- Added 9th MCP tool `launch_browser` to launch an isolated temp-profile Edge/Chrome loopback CDP session without touching daily browser data.
- Added OCR automatic Set-of-Mark (`SoM`) badges, `observe` `crop_rect` high-res zoom, and `en-US` OCR pack guidance.
- Added top Floating Control Bar, 4 cursor themes, 3 cursor sizes, 4 customizable global emergency-stop hotkeys, user `allowlist.json`, and GitHub Actions CI/CD.

---

### `v0.3.0-preview` (v0.3 Preview) — macOS-Style Cursor, OS Localization & One-Click Setup

- Introduced macOS-style AI cursor rendering and crisp native Windows UI fonts (Microsoft YaHei UI / Segoe UI).
- Auto-localized tray menu, local consent dialogs, status banners, and background preview headers (Simplified/Traditional Chinese, Japanese, Korean, English).
- Added bilingual one-click setup & uninstall scripts (`setup.ps1`, `.bat` launchers) with post-install `--self-test-headless` verification.

---

### `v0.2.0-preview` (v0.2 Preview) — Initial Public Preview

- Initial 6-crate Rust workspace (`acu-core`, `acu-overlay`, `acu-windows-desktop`, `acu-adapters`, `acu-server`, `acu-test-app`) exposing 8 `rmcp` stdio MCP tools under server key `acu`.
- Per-Monitor DPI Awareness V2, non-focus-stealing Win32/UIA background channel, loopback CDP adapter, mandatory password non-read & solid-black masking, `WDA_EXCLUDEFROMCAPTURE` click-through overlays, and occluded Background Preview card.
- Top-left screen-corner failsafe for Foreground Collaboration mode, resolved absolute `mcp_config.json` paths, 11/11 live Windows 11 acceptance tests, and 20/20 stability verification.
