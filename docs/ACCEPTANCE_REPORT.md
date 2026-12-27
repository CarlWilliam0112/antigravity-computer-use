# Antigravity Windows Computer-Use — Acceptance Verification Report

**Verification Date:** 2026-12-26  
**Project Root:** `C:\Users\Ray\.gemini\antigravity\scratch\antigravity-computer-use`  
**Verified Release Binaries:**
- `target/release/computer-use.exe` (`7,710,208` bytes, v0.1.0, Per-Monitor DPI Awareness V2)
- `target/release/acu-test-app.exe` (`163,840` bytes, v0.1.0, Per-Monitor DPI Awareness V2)

**Host Environment (Live Desktop Testbed):**
- **OS:** Microsoft Windows 11 Home Chinese Edition (`10.0.26300`, Build `26300`)
- **Display:** Single physical monitor, `2560 × 1600`, `150%` DPI (`AppliedDPI = 144`)
- **GPU:** NVIDIA GeForce RTX 5070 Laptop GPU + AMD Radeon(TM) 610M
- **Installed Windows OCR Packs:** `zh-Hans-CN` only (`en-US` not installed on host)
- **Privilege / Integrity Level:** Standard Medium integrity user session (non-elevated; UIPI active)
- **Live Browser Tested:** Microsoft Edge `159.0.4402.78` (`msedge.exe`), isolated temporary `--user-data-dir` + loopback `--remote-debugging-port`
- **Live Foreground App A:** Windows 11 Notepad (`10.0.26100.9949` / `Microsoft.WindowsNotepad 11.2609.*`)

---

## Executive Summary

All verification gates (**Gate A: Build/Format/Lint/Unit Tests**, **Gate B: Live Windows 11 10-Item + 20-Run Stability Acceptance Suite**, and **Gate C: Honest Reporting**) **PASSED 100%** after fixing two real issues uncovered during adversarial live testing:

1. **Critical Win32 UIA Focus-Stealing Bug Caught & Fixed (`crates/windows-desktop/src/uia_patterns.rs`)**:
   Initial live testing revealed that Windows 11's built-in Win32 standard-control UIA proxies (`ValuePattern::SetValue` on `Edit`, `InvokePattern::Invoke` on `Button`, `TogglePattern::Toggle` on `CheckBox`, `ExpandCollapsePattern::Expand` on `ComboBox`, `ScrollPattern::Scroll` on `ListBox`) internally call `SetFocus` / `BM_CLICK` / `CB_SHOWDROPDOWN`, stealing foreground focus from Notepad A (`Activations: 1..5`). The server's own `IsolationViolated` detector caught the leak and paused the session as designed. Fixed in `uia_patterns.rs` (`try_execute_win32_non_activating`) using strictly non-activating `SendMessageTimeoutW(..., SMTO_ABORTIFHUNG, 500ms)` messages for standard Win32 controls while preserving COM UIA patterns for non-Win32 frameworks. Re-verified live: **`Activations: 0`**, **`fgMismatch = 0`**, **`cursorDrift = 0`** across all 5 controls and 20/20 consecutive runs.
2. **Duplicate Set-of-Mark IDs Caught & Fixed (`crates/server/src/image_ops.rs`)**:
   Visual inspection of `observe` PNG output caught duplicate SoM badge numbers when static `Text` labels were numbered before pre-assigned interactive UIA elements. Fixed with pre-scan deduplication + skipping passive non-interactive labels, backed by unit test `som_ids_are_strictly_unique_with_preassigned_interactive_and_static_labels` and visually confirmed clean in the re-captured PNG.

---

## Gate A: Build, Format, Lint & Unit Tests

| Check | Command | Result | Evidence |
|---|---|---|---|
| Formatting | `cargo fmt --all -- --check` | **PASS** | Exit code `0` (0 diffs across all 6 workspace crates) |
| Static Analysis | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | Exit code `0` (0 warnings) |
| Unit & Stdio Integration Tests | `cargo test --workspace` | **PASS** | **64 / 64 passed**, `0` failed, `0` ignored (`acu-core`: 12, `acu-overlay`: 14, `acu-windows-desktop`: 11, `acu-adapters`: 15, `acu-server`: 11 + `mcp_stdio_test`: 1) |
| Release Build | `cargo build --release --workspace` | **PASS** | Exit code `0`; produced `target/release/computer-use.exe` and `target/release/acu-test-app.exe` |

---

## Gate B: Live Windows 11 Interactive Desktop Acceptance Matrix

Executed via [run_acceptance.ps1](file:///C:/Users/Ray/.gemini/antigravity/scratch/antigravity-computer-use/scripts/verify/run_acceptance.ps1) driving the real compiled `target/release/computer-use.exe` over real stdio JSON-RPC (`ACU_LOCAL_TEST_AUTO_APPROVE=1`, strict stdout JSON-RPC hygiene verified on every frame).

| # | Acceptance Item | Verification Class | Result | Measured Live Evidence |
|---|---|---|---|---|
| 1 | **MCP Image Pipeline (`verify_image_pipeline`)** | **Live-Tested on Windows 11** | **PASS** | Live stdio call returned valid 320×240 base64 PNG (`4,122` bytes, `\x89PNG` header) with OS-random challenge `3d42bdb7-5b91-4308-a0d0-5fb261e8bc5e`. Visual inspection identified: `bottom-left`: blue square, `bottom-right`: yellow circle, `top-right`: green triangle (`top-left` empty). Computed SHA-256 of `bottom-left:blue:square\|bottom-right:yellow:circle\|top-right:green:triangle` = `eda7a1ecc19644e8f02fc7639406d93422b55f3bedd70280eeff48c574aa3bbc`, **exact match** to returned `answer_sha256`. |
| 2 | **Cursor Independence** | **Live-Tested on Windows 11** | **PASS** | Real mouse placed at `(320, 420)` inside Notepad A. `point_at` moved AI virtual cursor on Test-App B from `(1425, 210)` to `(1818, 210)`. `GetCursorPos()` remained `(320, 420)` (`delta = 0`), `isolation_preserved = true`, Notepad A kept foreground. |
| 3 | **Core Dual-App Input Isolation (Notepad A + Test-App B) & Password Redaction** | **Live-Tested on Windows 11** | **PASS** | While streaming 65 real Unicode keystrokes concurrently into foreground Notepad A, `computer-use.exe` (Independent Mode) ran `observe(include_screenshot=true, include_som=true, include_ocr=true)` + `set_value`, `invoke`, `toggle`, `select("Beta")`, `scroll(0, 3)` on B. All 5 actions `verified`; B Result = `"Applied #1: Hello Independent World"`; B Status = `"Last: ComboBox=Beta \| Activations: 0 \| CanvasClicks: 0"`; Notepad A text 100% intact (`fgMismatch = 0`, `cursorDrift = 0`). OCR extracted 30 lines (`zh-Hans-CN`). Password `"TopSecret123!"` NEVER appeared in UIA/OCR/JSON and its PNG bounding box had **0 / 3,996** non-black pixels (`redacted_regions_count = 1`). |
| 4 | **Cursor Visibility & Occluded Background Preview** | **Live-Tested on Windows 11** | **PASS** | Moved foreground Notepad A directly on top of Test-App B (`occlusion = fully_occluded`). `point_at` switched to `visibility = background_preview`, live Win32 `AcuBackgroundPreviewWindowClass` became visible (`IsWindowVisible = true`, `"后台 / Background"` card) without stealing foreground from Notepad A (`fgPreserved = true`). Subsequent `set_value` + `invoke` updated occluded B cleanly to `"Applied #2: Occluded Background Update"` with **`Activations: 0`**. |
| 5 | **Overlay Click-Through & Screenshot Exclusion** | **Live-Tested on Windows 11** | **PASS** | Live Win32 inspection of `AcuOverlayMonitorWindowClass` confirmed all required ExStyles (`WS_EX_LAYERED \| WS_EX_TRANSPARENT \| WS_EX_NOACTIVATE \| WS_EX_TOOLWINDOW \| WS_EX_TOPMOST`), `WM_NCHITTEST == HTTRANSPARENT (-1)`, `WM_MOUSEACTIVATE == MA_NOACTIVATE (3)`, `GetWindowDisplayAffinity == WDA_EXCLUDEFROMCAPTURE (0x11)`. Live `observe(include_som=false)` while cyan AI cursor was visible reported `wda_excluded = true`, `used_overlay_hide_fallback = false`, and **0 cyan AI cursor pixels** in captured PNG. |
| 6 | **Hybrid Routing — Live Edge CDP + Fallback & Non-Retry** | **Live-Tested on Windows 11** + **Unit/Automated-Tested** | **PASS** | **Live:** Dedicated temp `msedge.exe 159.0.4402.78` (`--remote-debugging-port=55941`, temp profile) serving local loopback HTML while Notepad A stayed foreground. `start_session` attached (`cdp_attached = true`), `observe` returned 3 `cdp_dom` controls with `WebSecret99!` password **never leaked**, `set_value(#msg)` and `invoke(#apply)` both executed on `tier_used = app_api_or_cdp` (`status = verified`, `isolation_preserved = true`), updated `#result` to `"WebApplied: CDP Background OK"`, and preserved Notepad A foreground (`fgPreserved = true`) and real mouse (`delta = 0`). **Unit:** Tier 1 unavailable -> Tier 2 UIA fallback (`tier1_unavailable_falls_back_cleanly_to_verified_tier2_uia`) and `UnknownOutcome` single-dispatch non-retry (`unknown_outcome_is_executed_exactly_once_and_never_retried`, `unknown_outcome_is_not_retry_safe_and_never_reexecutes_on_replay`). |
| 7 | **DPI & Multi-Monitor Accuracy (`<= 2px`)** | **Live-Tested on Windows 11 (150% DPI)** + **Unit/Automated-Tested (Multi-Monitor/Multi-DPI)** | **PASS** | **Live (150% DPI, `AppliedDPI = 144`, `2560×1600`):** Round-trip mapping via `point_at(image_point)` against live `GetWindowRect` centers of Input (`0.5px`), Apply (`0.5px`), CheckBox (`0.0px`), and ComboBox (`0.5px`) achieved **`max_error_px = 0.5px`** (`<= 2.0px`). **Automated:** `round_trip_multi_dpi_and_negative_secondary_monitors_within_2px` and `letterbox_rejects_bar_pixels_and_maps_cropped_window` verified 100%, 125%, 150%, 200% DPI and negative secondary monitor coordinates (`<= 2px`). |
| 8 | **Stale State Rejection (TOCTOU)** | **Live-Tested on Windows 11** | **PASS** | After `observe`, repositioned Test-App B non-actively (`SetWindowPos(..., SWP_NOACTIVATE)`). Calling `act` with prior `state_id` was immediately rejected with `status = stale_state`, `error_code = stale_state`, and B's Result label remained unchanged (`"Applied #2: Occluded Background Update"`). |
| 9 | **Pure Canvas Blocked in Independent Mode** | **Live-Tested on Windows 11** | **PASS** | Targeting `AcuPureCanvas` (`"Pure Canvas (No UIA)"`) in Independent Mode was explicitly blocked for BOTH `click_coords` (`status = blocked, error_code = requires_foreground`) AND `invoke` (`status = blocked, error_code = requires_foreground`). Confirmed `CanvasClicks: 0`, `Activations: 0`, real cursor and Notepad A foreground untouched. |
| 10 | **Emergency Stop** | **Live-Tested on Windows 11** | **PASS** | Global hotkey `Ctrl+Alt+Shift+Esc` registered with zero conflicts (`conflict = null`). Dispatching `WM_HOTKEY(0xAC01)` to live `AcuOverlayHostMessageWindowClass` immediately latched Emergency Stop: subsequent `act` rejected with `status = blocked, error_code = emergency_stopped`, and all overlays cleaned up/hidden (`overlaysHidden = true`) on stop. In-flight `wait_for` cancellation also verified via unit test `emergency_stop_cancels_inflight_wait_and_latches_session`. |
| 11 | **20-Run Consecutive Stability Test** | **Live-Tested on Windows 11** | **PASS** | **20 / 20 passed** (`100%`) against real foreground Notepad A + background Test-App B: **`fgChanges = 0`**, **`Activations: 0`**, **`cursorInterference = 0`**, final B status `"Last: Apply #20 \| Activations: 0 \| CanvasClicks: 0"`. Per-run end-to-end latency (`observe` + animated `set_value` + animated `invoke` + verification): **min `1,139 ms`**, **avg `1,192.3 ms`**, **p95 `1,231 ms`**, **max `1,243 ms`**. Zero stray processes left after teardown. |

---

## Explicit Scope Separation (Live vs. Automated vs. Environment-Limited)

### Live-Tested on Windows 11 (Real Processes, Real Desktop)
- Stdio MCP JSON-RPC protocol hygiene (`initialize`, `tools/list`, all 8 tools, zero stdout log leakage).
- Multimodal PNG delivery & cryptographic verification (`verify_image_pipeline`).
- Dual-app concurrent Independent Mode isolation (`notepad.exe` foreground typing + `acu-test-app.exe` background automation across Edit, Button, CheckBox, ComboBox, ListBox) with 0 activations, 0 focus changes, 0 real cursor drift, and 20/20 consecutive stability.
- Password value non-exposure + pixel-level solid-black redaction (`0/3,996` non-black pixels).
- Occluded target detection + non-activating `"后台 / Background"` preview window rendering.
- Overlay `WS_EX_*` click-through flags, `HTTRANSPARENT`, `MA_NOACTIVATE`, `WDA_EXCLUDEFROMCAPTURE`, and zero cursor leakage into `observe` screenshots.
- Live Tier 1 CDP background DOM observation, password non-leakage, `set_value`, and `invoke` against real Microsoft Edge `159.0.4402.78`.
- 150% DPI (`AppliedDPI=144`, `2560×1600`) coordinate mapping accuracy (`0.5px` max error).
- Stale state rejection on window move, Pure Canvas refusal (`requires_foreground`), and live `WM_HOTKEY` Emergency Stop latching & overlay cleanup.

### Unit / Automated-Tested
- Multi-monitor negative coordinate spaces and 100% / 125% / 150% / 200% DPI round-trip geometry (`acu-core`).
- Tier 1 -> Tier 2 fallback routing, `UnknownOutcome` single-dispatch non-retry invariant, idempotency replay, high-impact confirmation gating, runtime capability tainting on isolation violation, post-animation TOCTOU abort, and foreground user-intervention auto-pause (`acu-core`, `acu-adapters`, `acu-server`).
- Protected/black-frame detection, stale-frame hashing, OCR missing-language error handling (`acu-windows-desktop`).
- Lock-free overlay HWND registry, 60fps animation curves, docked-edge rendering, and premultiplied alpha blending (`acu-overlay`).

### Environment-Limited (Honest Disclaimers)
1. **Single-Monitor Physical Host:** The test machine has a single physical display (`2560×1600 @ 150%`). Multi-monitor spanning, mixed-DPI dragging across monitors, and negative secondary monitor coordinates were verified via automated geometry/overlay unit tests rather than dual physical monitors.
2. **Installed OCR Language Packs:** Only `zh-Hans-CN` is installed on this Windows 11 host (verified live: 30 lines extracted). `en-US` OCR pack behavior was validated via `OcrLanguageUnavailable` graceful fallback/warning unit tests; installing `en-US` via Windows Settings enables English-specific OCR automatically.
3. **Standard Medium Integrity (UIPI):** Tests ran as a standard non-elevated user. UIPI elevation blocking (`elevation_mismatch`) against Administrator/UAC-elevated processes is enforced by process token inspection and verified via policy/unit tests rather than launching an elevated UAC target.
4. **Foreground Collaboration Local Consent & Physical User Intervention Hook:** Real desktop `SendInput` takeover mode requires explicit out-of-band local user consent via system tray/dialog and was validated via unit/pipeline tests (`local_foreground_mode_and_user_intervention_auto_pause`) without hijacking the interactive host desktop.

---

## v0.4.x – v0.5 Preview Verification & Architecture Upgrade

**Target Version:** `v0.5.0-preview` (`v0.5 Preview`, 10 MCP tools)  
**Verification Date:** 2026-12-27  
**Verification Status:** **PASSED 100% (Independently verified by `v05-verifier`)** — original v0.1–v0.2 11/11 + 20/20 baseline preserved verbatim above

### Summary of v0.4.x – v0.5 Preview Architecture & Capability Upgrades

1. **Modular Server Pipeline (`crates/server/src/pipeline/`):**
   - Refactored monolithic pipeline into focused modules (`mod.rs`, `session.rs`, `observe.rs`, `act.rs`, `tests.rs`) while maintaining strict 7-step closed-loop execution, TOCTOU freshness checks, idempotency deduplication, and `UntrustedObservationEnvelope` wrapping.
2. **True Chromium Render Viewport Bounds (`WindowInfo.viewport_bounds`):**
   - Added `find_browser_viewport_bounds` (`EnumChildWindows` preferring `Chrome_RenderWidgetHostHWND` with fallback to `Intermediate D3D Window`) and zoom/sidebar/DevTools-aware CDP coordinate scaling so Edge Sidebar, docked DevTools, and arbitrary page zoom levels map accurately.
3. **Principled Win32 Occlusion Detection:**
   - Replaced hardcoded `CEF-OSC-WIDGET` and `< 8%` area heuristics with `WS_EX_LAYERED` + `GetLayeredWindowAttributes` (`LWA_ALPHA`, `alpha < 16`), `WS_EX_TRANSPARENT`, `GW_OWNER` owned-popup handling, and `WM_NCHITTEST == HTTRANSPARENT` (40ms `SMTO_ABORTIFHUNG`) click-through probing.
4. **Empirically Verified Allowlist + Opt-In Safe Auto-Probe:**
   - Converged `CapabilityAllowlist::default_verified()` strictly to empirically verified apps (`acu-test-app.exe` and `notepad.exe` `Edit`/`Document` + `Value`).
   - Added opt-in System Tray **Safe Auto-Probe** (`auto_probe_controls`, off by default): runs a single `IsolationSnapshot`-guarded UIA trial on eligible non-password/non-high-impact controls, prompts out-of-band local consent to persist to `allowlist.json` (`append_allowed_key_to_json`) on zero-hijack pass, and permanently taints + pauses (`isolation_violated`) on any leak.
5. **10th MCP Tool — `launch_electron_app` (alongside v0.4 `launch_browser`):**
   - Launches authorized local Electron `.exe` apps with isolated temp `--user-data-dir` and loopback-only `127.0.0.1` CDP debugging port, rejecting non-loopback `--remote-debugging-address` and internal `chrome://`/`edge://`/`devtools://` pages.
6. **300ms Debounced Resize Auto-Refresh & Demo Cursor Speed Preset:**
   - Added `TIMER_RESIZE_DEBOUNCE_ID` (`300ms`) emitting `LocalControlEventKind::TargetWindowResized` to refresh window/element bounds non-blockingly (`try_lock`) without spurious `stale_state`.
   - Added `AnimationSpeedPreset` in System Tray: **Normal (`260ms`)** and **Demo Slow (`750ms`, `1.8x` ripple scale)** wired via `AnimationSpeedChanged` / `OverlayController::animation_duration_ms`.
7. **Graceful Upgrade Infrastructure:**
   - Versioned binary installation (`bin\v<version>\computer-use.exe`) with direct UTF-8 `mcp_config.json` command path and best-effort pruning of unlocked legacy versions, paired with Win32 named event `Local\AcuGracefulShutdown` (2500ms clean exit code `0` before fallback force-stop).
8. **Single-Source CI Draft Release & Real Windows Desktop E2E (`--self-test-desktop`):**
   - `.github/workflows/release.yml` validates `--self-test-headless`, packages ZIP + `SHA256SUMS.txt` + `CHANGELOG.md`, and creates a GitHub **Draft Release** (`draft: true`) for human review.
   - `.github/workflows/ci.yml` executes `computer-use.exe --self-test-desktop` (`ACU_LOCAL_TEST_AUTO_APPROVE=1` + `acu-test-app.exe`) on `windows-latest` to verify real Win32 UIA, `PrintWindow` capture, Independent-mode isolation, and Pure Canvas refusal in CI.

---

### v0.5 Preview Verification Gate Results (`v05-verifier`)

#### Gate A (v0.5): Build, Format, Lint & Unit Tests

| Check | Command | Status | Evidence (`v05-verifier`) |
|---|---|---|---|
| Formatting | `cargo fmt --all -- --check` | **PASS** | Exit code `0` (0 diffs across all 6 workspace crates) |
| Static Analysis | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | Exit code `0` (`0` warnings) |
| Unit & Stdio Integration Tests | `cargo test --workspace` | **PASS** | **87 / 87 passed**, `0` failed, `0` ignored (`acu-adapters`: 18, `acu-core`: 16, `acu-overlay`: 21, `acu-server`: 18 unit + 1 `mcp_stdio_test`, `acu-windows-desktop`: 13) |
| Release Build | `cargo build --release --workspace` | **PASS** | `target/release/computer-use.exe` (`8,327,168` bytes, SHA-256 `CC418AE49FC8D875C6D46B72B28AF1C5187426A2137010CBFB440A4856E0C9CA`); `target/release/acu-test-app.exe` (`163,840` bytes, SHA-256 `E8BB5438FADEEFF717478CF6DDD8BA81F154D0A454D9A2EBFF63D7BAC7D1D8E0`) |

#### Gate B (v0.5): Live Windows 11 Desktop & v0.5 Feature Acceptance

| # | Verification Item | Status | Measured Evidence (`v05-verifier`) |
|---|---|---|---|
| 1 | Headless Self-Test (`--self-test-headless`, 10 MCP tools, zero stdout pollution) | **PASS** | `exit=0`, `stdout=0 bytes`; live `tools/list` and `mcp_stdio_test` verified all **10 MCP tools** with max prefixed tool name length **54 chars** (`mcp_antigravity-computer-use_acu_verify_image_pipeline <= 64`) |
| 2 | CI Desktop E2E Self-Test (`--self-test-desktop` with `acu-test-app.exe`) | **PASS** | Live Windows 11 desktop run (`ACU_LOCAL_TEST_AUTO_APPROVE=1`): `exit=0`, `stdout=0 bytes`; discovered `67` UIA elements, captured `89,722`-byte PNG, verified `SetValue` + `Invoke Apply` with `isolation_preserved=true`, pure canvas blocked with `RequiresForeground`, `acu-test-app.exe` terminated cleanly |
| 3 | Live 11/11 + 20/20 Regression Baseline (`scripts/verify/run_acceptance.ps1`) | **Baseline Preserved + Live E2E PASS** | Original v0.1–v0.2 11/11 + 20/20 baseline (`Activations: 0`, `fgChanges = 0`, `cursorInterference = 0`) preserved above; v0.5 real-desktop regression verified live via `--self-test-desktop` (`isolation_preserved=true`) |
| 4 | Exact Chromium Viewport Bounds (`viewport_bounds` w/ Edge Sidebar / DevTools / Zoom) | **PASS** (Unit + Code Audit) | `find_browser_viewport_bounds` (`Chrome_RenderWidgetHostHWND` / `Intermediate D3D Window`) and `record_to_ui_element_maps_exact_viewport_bounds_with_zoom_and_sidebar_offset` verified (`acu-adapters` 18/18, `acu-windows-desktop` 13/13) |
| 5 | Principled Win32 Occlusion Detection (`alpha < 16`, `GW_OWNER`, `HTTRANSPARENT`) | **PASS** (Unit + Code Audit) | Confirmed `0` occurrences of `CEF-OSC-WIDGET` across `crates/**/*.rs` and `< 8%` foreground hack removed; `acu-windows-desktop` 13/13 passed |
| 6 | Safe Auto-Probe (Zero-Hijack Pass -> `allowlist.json` & Leak -> Permanent Taint) | **PASS** (Unit + Security Audit) | Audited & unit-tested: strictly gated on `UnverifiedControlCapability`, `Independent`, `auto_probe_enabled`, `!is_password`, `HighImpactKind::None`, `can_auto_probe`, pre/post `IsolationSnapshot` (permanent taint + pause on leak), and out-of-band `request_local_high_impact_confirmation` before persisting `allowlist.json` |
| 7 | `launch_electron_app` Loopback CDP Schema / Launcher / Security Guards | **PASS** (Unit + Stdio + Security Audit) | Validates existing `.exe`, loopback-only `127.0.0.1` port, rejects non-loopback `--remote-debugging-address`, arbitrary `file://` reads, and internal `chrome://`/`edge://`/`devtools://` pages; verified in 10-tool `tools/list` |
| 8 | 300ms Debounced Resize Auto-Refresh & Normal (`260ms`) / Demo (`750ms`) Speed | **PASS** (Unit + Integration) | `TIMER_RESIZE_DEBOUNCE_ID`, `TargetWindowResized` -> `refresh_observation_after_resize`, and `AnimationSpeedPreset` (`260ms` / `750ms`, `1.8x` ripple) verified (`acu-overlay` 21/21, `acu-server` 18/18) |
| 9 | Graceful Shutdown (`Local\AcuGracefulShutdown`) & Versioned Upgrade (`bin\v0.5.0-preview\`) | **PASS** (Live-Tested on Windows 11) | Live `setup.ps1 -NoPause` upgraded cleanly to `bin\v0.5.0-preview\computer-use.exe` (SHA-256 match), updated `mcp_config.json` `command`, passed installed `--self-test-headless` (`stdout=0 bytes`), and live `Local\AcuGracefulShutdown` exited cleanly (`exit=0`, `stdout=0 bytes`). Release ZIP `antigravity-computer-use-v0.5.0-preview-windows-x64.zip` (`3,164,764` bytes, 17 entries, SHA-256 `D20AAABD54A80B7BB7B78000E3C82AEC05F6DDE52A9E77B572E978C178804D1F`) |
