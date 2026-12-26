# Antigravity Computer Use (Windows / Rust)

> A safe, observable Windows 11 desktop & browser automation MCP plugin for **Google Antigravity**, built in Rust with an **independent visible AI cursor**, strict input isolation, hybrid routing (CDP / UIA / Foreground Collaboration), and closed-loop verification.

---

## Key Features

- **Independent Visible AI Cursor (`acu-overlay`)**
  - Dedicated Win32 GUI thread rendering a premultiplied-alpha cyan-blue AI pointer with dark stroke, `"AI"` badge, smooth cubic ease-out motion, target bounding-box glow, click ripple, and status feedback (`Verified`, `Failed`, `Paused`, `ApiDocked`, `EmergencyStopped`).
  - Per-monitor click-through non-activating topmost overlays (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`) excluded from captures via `WDA_EXCLUDEFROMCAPTURE` (with hide + `DwmFlush` fallback).
  - Non-activating `"后台 / Background"` thumbnail preview window when the target app is occluded — never draws misleading clicks on top of occluding windows.
  - Local system tray menu + global Emergency Stop hotkey (`Ctrl+Alt+Shift+Esc`) and top-left screen-corner failsafe in Foreground mode.

- **Strict Control Modes (Server-Enforced)**
  | Mode | Execution Path | Guarantees |
  |---|---|---|
  | **Independent (Default)** | Authorized loopback Browser CDP (Tier 1) & verified non-focus-stealing UIA / Win32 control channels (Tier 2) | Preserves user mouse cursor, foreground window, keyboard focus, and clipboard. Never auto-falls back to Foreground mode. |
  | **Foreground Collaboration (Optional)** | Real `SendInput` click, Unicode typing, scroll, drag, and hotkeys | Requires explicit local Windows authorization dialog; auto-brings approved window to front; stops immediately on top-left corner failsafe or `Ctrl+Alt+Shift+Esc`. |
  | **Isolation (v2 Boundary)** | Documented trait boundary (`IsolationBackend`) for future VM / sandboxed desktop execution | Returns `unsupported_in_v1` cleanly at runtime. |

- **Multimodal Vision, OCR & Privacy (`acu-windows-desktop`)**
  - Per-Monitor DPI Awareness V2 with virtual-desktop physical pixels (supports mixed DPI 100%–200% and negative secondary monitor coordinates).
  - `PrintWindow(PW_RENDERFULLCONTENT)` window capture (works even when target window is occluded), Set-of-Mark (`SoM`) numeric badges, and dynamic `Windows.Media.Ocr` language discovery.
  - Password fields (`is_password` / `ES_PASSWORD`) are never read and are masked with solid black boxes before screenshots enter model context. Zero disk persistence of screenshots or inputs by default.
  - All observations are wrapped in `UntrustedObservationEnvelope` (`untrusted_screen_data: true`) for prompt-injection defense.

- **8 MCP Tools (`rmcp` stdio)**
  - `list_windows` · `start_session` · `observe` · `point_at` · `act` · `wait_for` · `stop_session` · `verify_image_pipeline`

---

## Architecture (6-Crate Cargo Workspace)

```text
antigravity-computer-use/
├── crates/
│   ├── core/              # Pure Rust contracts, geometry/DPI math, policy & allowlist, session & idempotency
│   ├── overlay/           # Win32 layered AI cursor, occlusion preview, system tray, emergency-stop hotkey
│   ├── windows-desktop/   # DPI V2, UIA COM MTA worker, PrintWindow capture, Windows OCR, SoM, Foreground SendInput
│   ├── adapters/          # 4-tier HybridRouter & authorized loopback CDP browser adapter
│   ├── server/            # rmcp stdio MCP server (computer-use.exe) & 7-step closed-loop pipeline
│   └── test-app/          # Native Win32 Per-Monitor V2 test harness (acu-test-app.exe) with pure-canvas panel
├── plugin/                # Antigravity plugin manifest, mcp_config.json, SKILL.md, AGENTS.md, SVG logo
├── scripts/               # PowerShell 5.1 package/install/uninstall & live acceptance test scripts
└── docs/                  # Implementation plan, live acceptance report & compatibility matrix
```

---

## Quick Start (Windows 11 x64)

### Prerequisites
- Windows 11 x64
- Rust stable (`x86_64-pc-windows-msvc`) + Visual Studio Build Tools (Windows 10/11 SDK)

### Build, Test & Install into Antigravity

```powershell
# 1. Run format check, clippy, and workspace unit/integration tests
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 2. Build release binaries, package dist/, and install to ~/.gemini/config/plugins/antigravity-computer-use
powershell -ExecutionPolicy Bypass -File .\scripts\install-plugin.ps1 -Build -Force
```

> **Note:** Installing uses Antigravity's official local plugin discovery directory (`%USERPROFILE%\.gemini\config\plugins\antigravity-computer-use\`) without modifying `config.json` or any Antigravity binaries. To uninstall at any time:
>
> ```powershell
> powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-plugin.ps1 -StopRunningServer
> ```

### Optional: Background Browser Control via Authorized CDP

To operate Microsoft Edge or Chrome in **Independent Mode** (background DOM automation without stealing focus or mouse):

```powershell
& "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" `
  --remote-debugging-port=9222 `
  --user-data-dir="$env:TEMP\edge-acu-profile"
```

---

## Verification & Documentation

- [Implementation Plan & Architecture](docs/IMPLEMENTATION_PLAN.md)
- [Live Windows 11 Acceptance Report](docs/ACCEPTANCE_REPORT.md) — **11/11 live acceptance checks** & **20/20 consecutive dual-app isolation runs** (`0` focus leaks, `0` activations, `0` cursor interference)
- [Application Compatibility Matrix](docs/COMPATIBILITY_MATRIX.md)

## Privacy Notice

Screenshots and UI element observations returned by `observe` enter the active Antigravity model context and may leave your local machine depending on your configured model provider. Keep sessions scoped to authorized target windows, and note that password fields are automatically blocked and redacted.

## License

Licensed under the [MIT License](LICENSE).
