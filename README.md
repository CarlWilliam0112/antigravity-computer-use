# Antigravity Computer Use（Windows / Rust）

**[简体中文](#简体中文说明) | [English](#english-documentation)**

> 面向 **Google Antigravity** 的安全、可观测 Windows 11 桌面与浏览器操控 MCP 插件（Rust 原生实现）。提供**独立可见的青蓝色 AI 光标**、严格输入隔离、混合式路由（CDP / UIA / 前台协作）与闭环验证能力。
>
> 当前版本：**`v0.5.0-preview`（v0.5 Preview）** · [更新日志 / Changelog](CHANGELOG.md)

---

## 简体中文说明

### 核心特性

- **独立可见的 macOS 风格 AI 虚拟光标、悬浮控制条、演示慢速与高清系统字体（`acu-overlay`）**
  - 独立 Win32 GUI 线程绘制 **类 macOS 风格 AI 指针**（深曜石色箭身 + 柔和投影 + 纯白描边 + 动态光晕），支持在托盘菜单自由切换 **4 种配色主题（青蓝 / 翡翠绿 / 星云紫 / 琥珀金）**、**3 档光标大小（小 / 标准 / 大）**、**2 档光标演示速度（正常 `260ms` / 演示慢速 `750ms`）** 与 **4 组自定义全局急停热键**。
  - 会话运行时在屏幕顶部居中自动弹出**半透明悬浮迷你控制条**（不抢焦点、截屏自动排除），支持直接点按切换独立/前台模式、暂停/恢复与一键急停。
  - 文字全部采用 **Windows 原生系统 UI 字体**（微软雅黑 UI / Segoe UI，高清抗锯齿），托盘控制面板、本地授权弹窗、状态横幅与后台预览标题**自动跟随 Windows 系统显示语言**（简体中文 / 繁體中文 / 日本語 / 한국어 / English）。
  - **300ms 防抖窗口缩放自动刷新 + 实时移动追踪**：拖拽调整目标窗口大小、移动、最大化/还原时，屏幕青色识别框逐帧实时跟随，缩放停止后经过 `300ms` 防抖自动刷新观测与控件坐标（`TargetWindowResized`），无需手动重新 `observe`，避免因调整窗口尺寸触发误报 `stale_state`。
  - **基于 Win32 原理的窗口遮挡判定**：通过 `GetLayeredWindowAttributes` 透明度检测（`alpha < 16`）、`WS_EX_TRANSPARENT`、`GW_OWNER` 从属浮窗识别与 `WM_NCHITTEST == HTTRANSPARENT` 探针精准区分真实遮挡与透明浮层；目标窗口被真实遮挡时，在不抢焦点的 `"后台 / Background"` 缩略图预览窗中展示目标画面与 AI 光标，绝不在遮挡窗口上绘制误导性点击。
  - 每台显示器创建透明、无边框、置顶、不抢焦点的点击穿透覆盖层（`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`），通过 `WDA_EXCLUDEFROMCAPTURE`（含隐藏 + `DwmFlush` 回退）保证模型截图不包含 AI 光标。
  - 提供系统托盘本地控制菜单、全局紧急停止热键（`Ctrl+Alt+Shift+Esc`），以及前台协作模式下的**屏幕左上角强制急停保护**（避免轻碰鼠标误触暂停）。

- **精准 Chromium 渲染视口映射、Electron 回环 CDP 与安全自动探测（Safe Auto-Probe）**
  - **真实 Chromium 渲染视口映射（`Chrome_RenderWidgetHostHWND` / `viewport_bounds`）**：通过子窗口枚举精确定位浏览器真实网页渲染区物理矩形，结合页面视口尺寸动态计算缩放比例，在开启 **Edge 侧边栏**、**停靠 DevTools** 或任意 **网页缩放（如 80% / 125%）** 时仍能精准点击与框选。
  - **Electron 桌面应用本机回环 CDP（`launch_electron_app`）**：一键以临时隔离 Profile 与仅限本机 `127.0.0.1` 调试端口拉起授权的 VS Code / Electron 应用，在独立模式下实现零抢焦点后台 DOM 操控。
  - **实证默认白名单 + 可选安全自动探测（Safe Auto-Probe）**：v0.5 将独立模式默认内置白名单严格收敛至经真机实测验证不抢焦点的应用（`acu-test-app.exe` 与经验证的 `notepad.exe` 控件）；用户可在系统托盘按需开启**「独立模式自动试探安全控件」**，对未验证控件进行单次严格零劫持验证——若验证零焦点漂移，将通过本地弹窗询问是否永久写入 `%APPDATA%\antigravity-computer-use\allowlist.json`；若发生任何焦点/鼠标/剪贴板泄漏，立即永久标记污染并熔断暂停。

- **服务端强制执行的三种操控模式**
  | 模式 | 执行路径 | 安全保障 |
  |---|---|---|
  | **独立模式（默认）** | 授权的本机 loopback 浏览器/Electron CDP（Tier 1，`launch_browser` / `launch_electron_app` 一键拉起隔离实例）+ 经实证验证不抢焦点的 UIA / Win32 后台控件通道（Tier 2，可选托盘 Safe Auto-Probe） | 完整保留用户的真实鼠标自由移动、前台窗口、键盘焦点与剪贴板；支持托盘/悬浮条随时一键「切独立」，运行时检测到焦点劫持立即自动熔断并拦截，**绝不自动降级到前台**。 |
  | **前台协作模式（可选）** | 经用户本地显式授权的 `SendInput` 真实坐标点击、Unicode 中文/英文输入、滚动、拖拽与组合快捷键 | 支持通过**顶部悬浮条「切前台」**、**系统托盘「授权前台协作模式」**（支持会话前预授权与会话中热切换）或本地 Windows 弹窗确认启用；执行前台输入前自动将授权窗口前置，将真实鼠标甩到**屏幕左上角**、点击悬浮条**「急停」**或按全局急停热键（默认 `Ctrl+Alt+Shift+Esc`）立即暂停/停止，并可在托盘点击**「解除急停并恢复 AI」**。 |
  | **隔离模式（后续扩展边界）** | 已预留 `IsolationBackend` Trait 接口边界，供未来虚拟机/沙箱桌面扩展 | 当前 Preview 运行时明确返回 `unsupported_in_v1`。 |

#### 操控模式详细说明：独立模式 vs 前台协作模式

1. **独立模式（Independent Mode — 默认首选）**
   - **工作原理**：优先走本机隔离浏览器 / Electron 应用 loopback CDP（调用 `launch_browser` 一键拉起临时 Profile 的 Edge / Chrome，或调用 `launch_electron_app` 拉起隔离的 VS Code / Electron 应用，绝不触碰日常数据），桌面应用则走经实证验证不抢焦点的 UIA / Win32 后台控件通道。
   - **体验特点**：你可以继续自由移动真实鼠标、在 Antigravity 或其他软件中打字与复制粘贴，AI 操控**完全不抢前台焦点**；当目标窗口被遮挡时，自动在屏幕右下角弹出不抢焦点的「后台预览窗」呈现实时进度。
   - **适用范围**：网页与 Electron DOM 浏览/填表/点击、实证默认白名单（`acu-test-app.exe` 与经验证的 `notepad.exe` 控件），以及通过系统托盘 **Safe Auto-Probe** 零劫持验证或手动添加到 `%APPDATA%\antigravity-computer-use\allowlist.json` 的受信任应用控件。
   - **安全与拦截**：密码框严禁读取并自动纯黑遮罩；遇到无 UIA 的纯自绘画布、未验证控件（且未启用 Safe Auto-Probe）或需要真实坐标/快捷键的操作时，服务端会明确返回 `requires_foreground` / `unverified_control_capability` 拦截并提示，**绝不静默降级到前台**；若运行时检测到任何意外抢焦点行为，自动熔断并暂停。

2. **前台协作模式（Foreground Collaboration Mode — 本地显式授权）**
   - **工作原理**：经你本地显式授权后，启用原生 `SendInput` 驱动真实坐标点击（左/右/中键与双击）、拖拽、滚轮、组合快捷键与 Unicode 中英文输入，突破后台通道限制，可操作任意可见桌面界面（纯自绘画布、设计软件、复杂第三方客户端等）。
   - **3 种启用与热切换方式**：
     1. **顶部悬浮控制条一键切换**：会话进行中直接点击屏幕顶部悬浮条的 **`切前台` / `切独立`**，零延迟实时切换（边框颜色同步在青蓝/主题色与橙色之间切换）；
     2. **系统托盘预授权 / 切换**：右键任务栏右下角 `Antigravity AI` 图标，选择 **`授权前台协作模式`** 或 **`授权独立模式`**（支持在发起任务前预先授权，后续会话自动生效）；
     3. **本地 Windows 弹窗确认**：未预授权时若任务请求前台模式，将弹出独立的本地 Windows 确认框，由你亲自点选确认（模型参数永远无法自行提权）。
   - **安全护栏与急停恢复**：每次前台真实输入前自动确保已授权目标窗口位于前台，防止误点错窗；普通轻碰鼠标不会误触暂停，将鼠标甩到**屏幕左上角**、点击悬浮条 **`急停`** 或按下全局急停热键（默认 `Ctrl+Alt+Shift+Esc`，可在托盘切换 4 组热键）即可瞬间中止并自动重置回独立模式；急停后在托盘右键点击 **「解除急停并恢复 AI」** 即可重新恢复使用。

- **多模态视觉、OCR 与隐私保护（`acu-windows-desktop`）**
  - 启动即启用 Per-Monitor DPI Awareness V2，内部统一虚拟桌面物理像素（支持 100%–200% 混合缩放与负坐标副屏）。
  - 使用 `PrintWindow(PW_RENDERFULLCONTENT)` 捕获目标窗口（窗口完全被遮挡时仍可清晰截屏），支持 Set-of-Mark（`SoM`）编号标注与动态 Windows OCR（`Windows.Media.Ocr`）语言包发现。
  - 密码框（`is_password` / `ES_PASSWORD`）**绝不读取文本值**，且在发送给模型前自动用纯黑矩形遮罩；截图与输入内容默认仅存内存、不落盘。
  - 所有观测数据均使用 `UntrustedObservationEnvelope`（`untrusted_screen_data: true`）包装，防御页面或文档内的提示词注入。

- **10 个标准 MCP 工具（`rmcp` stdio）**
  - `list_windows` · `launch_browser` · `launch_electron_app` · `start_session` · `observe`（支持 OCR 自动编 SoM 号与 `crop_rect` 局部高清放大）· `point_at` · `act` · `wait_for` · `stop_session` · `verify_image_pipeline`

- **平滑升级与 CI/CD 工程保障**
  - **版本隔离二进制安装（`bin/v<version>/`）+ 平滑退出事件（`Local\AcuGracefulShutdown`）**：升级时先通知旧版进程干净退出并移除托盘图标，同时安装至独立版本目录 `bin\v0.5.0-preview\computer-use.exe`，避免因旧 MCP 管道占用导致安装失败。
  - **单一 CI 草稿发布流程 + 真机 Windows 桌面 E2E**：`.github/workflows/release.yml` 自动完成构建、无头自检、打包与 `SHA256SUMS.txt` 生成并创建 **Draft Release** 供人工复核；`.github/workflows/ci.yml` 在 `windows-latest` 上运行真实桌面端到端自检（`--self-test-desktop`）。

---

### 快速安装与使用（Windows 11 x64）

#### 方式一：直接下载预编译 Release 一键配置（推荐）
1. 前往本仓库的 **[Releases](https://github.com/CarlWilliam0112/antigravity-computer-use/releases)** 页面下载最新的 `antigravity-computer-use-v0.5.0-preview-windows-x64.zip`。
2. 解压后，直接**双击运行 `一键配置.bat`**（或在终端运行 `powershell -ExecutionPolicy Bypass -File .\setup.ps1`）：
   - 优先通过 `Local\AcuGracefulShutdown` 平滑退出旧版进程，将可执行文件安装至 `%USERPROFILE%\.gemini\config\plugins\antigravity-computer-use\bin\v0.5.0-preview\`（**绝不修改 `config.json` 或任何 Antigravity 本体文件**）；
   - 自动解析绝对路径并执行 10 个 MCP 工具 + DPI V2 + OCR 语言包自检；
   - 如需卸载，双击同目录 **`一键卸载.bat`** 即可。
3. 在 Antigravity 的 **插件 / Customizations** 中确认 **Computer Use (Windows)** 与 MCP 服务 `acu`（10 个工具）处于启用状态即可开始使用。

#### 方式二：从源码编译安装
前置要求：Windows 11 x64、Rust 稳定版（`x86_64-pc-windows-msvc`）、Visual Studio Build Tools（Windows 10/11 SDK）。

```powershell
# 1. 格式检查、Clippy 与全工作区自动化测试
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 2. 编译 Release、打包并安装到 Antigravity 插件目录
powershell -ExecutionPolicy Bypass -File .\scripts\install-plugin.ps1 -Build -Force
```

#### 卸载插件
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-plugin.ps1 -StopRunningServer
```

#### 可选：开启独立调试端口体验“后台无焦点浏览器操控”
```powershell
& "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" `
  --remote-debugging-port=9222 `
  --user-data-dir="$env:TEMP\edge-acu-profile"
```

---

### 工程结构（6-Crate Cargo Workspace）

```text
antigravity-computer-use/
├── crates/
│   ├── core/              # 纯 Rust 契约、多屏/DPI 坐标映射、权限策略与白名单、会话与幂等账本
│   ├── overlay/           # Win32 分层 AI 光标、演示慢速、遮挡“后台”预览窗、系统托盘与全局急停热键
│   ├── windows-desktop/   # DPI V2、真实视口枚举、Win32 遮挡探测、UIA 工作线程、PrintWindow 截屏、OCR、SoM、SendInput
│   ├── adapters/          # 4 级混合路由器（HybridRouter）与本机授权浏览器 / Electron CDP 适配器
│   ├── server/            # rmcp stdio MCP 服务（computer-use.exe）、模块化 pipeline/ 与 --self-test-desktop
│   └── test-app/          # 原生 Win32 Per-Monitor V2 测试应用（acu-test-app.exe，含无 UIA 纯画布）
├── plugin/                # Antigravity 插件清单、mcp_config.json、SKILL.md、AGENTS.md、SVG 图标
├── scripts/               # PowerShell 5.1 版本隔离安装/平滑升级/卸载脚本与真实桌面验收脚本
└── docs/                  # 详细架构实施计划、真实桌面验收报告与兼容性矩阵
```

### 验收文档、更新日志与隐私说明

- [更新日志（Changelog）](CHANGELOG.md) — 完整记录 v0.2 Preview 至 **v0.5 Preview** 的全部演进
- [详细实施计划与架构设计](docs/IMPLEMENTATION_PLAN.md)
- [Windows 11 实测验收报告](docs/ACCEPTANCE_REPORT.md) — 包含 v0.1–v0.2 **11/11 项真实交互桌面验收 + 20/20 稳定性基线** 与 v0.4.x–v0.5 Preview 架构升级验收记录
- [应用兼容性矩阵](docs/COMPATIBILITY_MATRIX.md) — 明确区分**实证已验证**与**未验证 / 可选 Safe Auto-Probe** 应用
- **隐私提示**：`observe` 返回的窗口截图与界面控件摘要会进入当前 Antigravity 对话模型上下文（并可能根据你所选的模型服务离开本机）；请仅对已授权的目标窗口开启会话，密码框会自动屏蔽并做黑框遮罩。

### 意见反馈与联系作者

在使用过程中如有任何建议、意见或问题反馈，欢迎通过邮箱 **[yar3176697354@gmail.com](mailto:yar3176697354@gmail.com)** 与我联系，或在 GitHub Issues 中提交反馈！此项目感谢Gemini大力支持！同时感谢ChatGPT的修补与优化！

---

## English Documentation

> Current version: **`v0.5.0-preview` (v0.5 Preview)** · [Changelog](CHANGELOG.md)

### Key Features

- **Independent Visible AI Cursor, Floating Control Bar & Demo Speed (`acu-overlay`)**
  - Dedicated Win32 GUI thread rendering a macOS-style AI pointer with 4 color themes, 3 cursor sizes, **Normal (`260ms`) / Demo Slow (`750ms`) cursor speed presets** in the System Tray, customizable global Emergency Stop hotkeys (`Ctrl+Alt+Shift+Esc` default), and crisp native Windows UI fonts auto-localized to your OS display language.
  - **300ms debounced resize auto-refresh (`TargetWindowResized`)**: tracks moving/resizing windows frame-by-frame and automatically refreshes element bounds 300ms after resizing settles, avoiding spurious `stale_state` errors.
  - **Principled Win32 occlusion detection**: uses `GetLayeredWindowAttributes` opacity (`alpha < 16`), `WS_EX_TRANSPARENT`, `GW_OWNER` owned-popup detection, and `WM_NCHITTEST == HTTRANSPARENT` click-through probing; renders occluded targets in a non-activating `"后台 / Background"` thumbnail preview card rather than drawing misleading clicks over occluding windows.
  - Per-monitor click-through non-activating topmost overlays (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`) excluded from captures via `WDA_EXCLUDEFROMCAPTURE` (with hide + `DwmFlush` fallback).

- **Exact Chromium Viewport Mapping, Electron Loopback CDP & Safe Auto-Probe**
  - **Exact Chromium render viewport mapping (`Chrome_RenderWidgetHostHWND` / `viewport_bounds`)**: locates the true web content render viewport so **Edge Sidebar**, **docked DevTools**, and **browser zoom (e.g., 80% / 125%)** map with sub-pixel accuracy.
  - **`launch_electron_app` (10th MCP tool)**: launches authorized VS Code / Electron `.exe` apps with an isolated temporary `--user-data-dir` and loopback-only `127.0.0.1` CDP port for zero-focus-steal DOM automation in Independent Mode.
  - **Empirical default allowlist + opt-in Safe Auto-Probe**: `CapabilityAllowlist::default_verified()` is strictly limited to empirically verified apps (`acu-test-app.exe` and verified `notepad.exe` controls). Users can optionally enable **Auto-Probe Safe Controls (Independent)** in the System Tray: unverified non-password/non-high-impact controls undergo a single guarded trial, prompt locally to persist to `%APPDATA%\antigravity-computer-use\allowlist.json` only if zero-hijack verification passes, and permanently taint + pause on any focus/cursor/clipboard leak.

- **Strict Control Modes (Server-Enforced)**
  - **Independent (Default)**: Authorized loopback Browser/Electron CDP (Tier 1, one-click isolated Edge/Chrome via `launch_browser` or VS Code/Electron via `launch_electron_app`) & empirically verified non-focus-stealing UIA / Win32 control channels (Tier 2, extensible via opt-in Safe Auto-Probe or `%APPDATA%\antigravity-computer-use\allowlist.json`). Preserves user mouse freedom, foreground window, keyboard focus, and clipboard; never auto-falls back to Foreground mode.
  - **Foreground Collaboration (Optional)**: Real `SendInput` click, Unicode typing, scroll, drag, and hotkeys. Can be enabled via the top Floating Control Bar (`Fg`/`Indep`), System Tray pre-authorization/live switch, or local Windows confirmation dialog; auto-brings the approved window to front before input, and halts immediately via top-left screen-corner failsafe, floating `Stop`, or customizable global hotkey (`Ctrl+Alt+Shift+Esc`), with one-click tray recovery (`Clear Emergency Stop & Resume AI`).
  - **Isolation (v2 Boundary)**: Documented trait boundary (`IsolationBackend`) for future VM / sandboxed desktop execution (`unsupported_in_v1` at runtime).

#### Detailed Control Mode Guide: Independent vs Foreground Collaboration

- **Independent Mode (Default, Non-Intrusive)**:
  - Uses Tier 1 isolated loopback Browser/Electron CDP (`launch_browser` for Edge/Chrome, `launch_electron_app` for VS Code/Electron — always using isolated temp profiles) and Tier 2 empirically verified non-focus-stealing UIA/Win32 channels (`acu-test-app.exe`, verified `notepad.exe` controls, plus controls approved via opt-in Tray **Safe Auto-Probe** or added to `%APPDATA%\antigravity-computer-use\allowlist.json`).
  - You keep full control of your real mouse, active window, keyboard focus, and clipboard; occluded targets render in a non-activating bottom-right Background Preview card. Any unsupported control or pure canvas is blocked cleanly (`requires_foreground` / `unverified_control_capability`) and **never** silently falls back to Foreground mode.
- **Foreground Collaboration Mode (Explicit Local Consent)**:
  - Uses native `SendInput` for real coordinate clicks, drags, scrolls, hotkeys, and Unicode text entry across any visible desktop surface (custom canvases, creative suites, legacy apps).
  - Switch or authorize locally via **(1)** the top Floating Control Bar (`Fg` / `Indep`), **(2)** System Tray (`Authorize Foreground Mode` / `Authorize Independent Mode`, including pre-authorization before a session starts), or **(3)** the out-of-band native Windows confirmation dialog.
  - Auto-foregrounds the approved target before real input; accidental mouse nudges will not pause the session — move your mouse firmly to the **top-left screen corner**, click floating **`Stop`**, or press the global Emergency Stop hotkey (`Ctrl+Alt+Shift+Esc` by default) to halt immediately and revert to Independent mode, then click **Clear Emergency Stop & Resume AI** in the tray whenever ready.

- **10 Standard MCP Tools (`rmcp` stdio)**
  - `list_windows` · `launch_browser` · `launch_electron_app` · `start_session` · `observe` (with OCR auto-SoM & `crop_rect` high-res zoom) · `point_at` · `act` · `wait_for` · `stop_session` · `verify_image_pipeline`

- **Multimodal Vision, OCR & Privacy (`acu-windows-desktop`)**
  - Per-Monitor DPI Awareness V2 with virtual-desktop physical pixels (100%–200% mixed DPI & negative secondary monitor coordinates).
  - `PrintWindow(PW_RENDERFULLCONTENT)` capture (works even on occluded windows), Set-of-Mark (`SoM`) badges, dynamic `Windows.Media.Ocr` language discovery, mandatory password non-read & solid-black masking, RAM-only captures by default, and `UntrustedObservationEnvelope` prompt-injection defense.

- **Graceful Upgrades & CI Verification**
  - **Versioned binary upgrades (`bin/v<version>/`) + graceful shutdown event (`Local\AcuGracefulShutdown`)**: `setup.ps1` cleanly signals running `computer-use.exe` instances to exit and installs into version-scoped `bin\v0.5.0-preview\` so active MCP pipes never block upgrades.
  - **Single-source CI Draft Release + Real Windows Desktop E2E**: `.github/workflows/release.yml` builds, self-tests, packages `ZIP` + `SHA256SUMS.txt`, and creates a GitHub **Draft Release** (`draft: true`) for human review; `.github/workflows/ci.yml` executes live Windows desktop E2E (`--self-test-desktop`) on `windows-latest`.

### Quick Start (Windows 11 x64)

Download `antigravity-computer-use-v0.5.0-preview-windows-x64.zip` from **[Releases](https://github.com/CarlWilliam0112/antigravity-computer-use/releases)** and double-click **`一键配置.bat`** (or run `powershell -ExecutionPolicy Bypass -File .\setup.ps1`) to install and verify all 10 MCP tools, or build from source:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
powershell -ExecutionPolicy Bypass -File .\scripts\install-plugin.ps1 -Build -Force
```

See [CHANGELOG.md](CHANGELOG.md), [docs/COMPATIBILITY_MATRIX.md](docs/COMPATIBILITY_MATRIX.md), and [docs/ACCEPTANCE_REPORT.md](docs/ACCEPTANCE_REPORT.md) for full release notes, empirical compatibility tiers, and verification reports.

### Feedback & Contact

If you have any suggestions, feedback, or issues while using this plugin, please contact me at **[yar3176697354@gmail.com](mailto:yar3176697354@gmail.com)** or open a GitHub Issue.Using Gemini to code,and GPT to fix.

## License

Licensed under the [MIT License](LICENSE).
