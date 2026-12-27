# Antigravity Windows Computer-Use — Application Compatibility Matrix

**Verified Platform:** Windows 11 (`10.0.26300`, Build `26300`), Per-Monitor DPI Awareness V2, Medium Integrity  
**Server Version:** `antigravity-computer-use` **`v0.5.0-preview`** (`computer-use.exe`, 10 MCP tools)

---

## v0.5 Empirical Verification Policy

Starting in **v0.5 Preview**, `CapabilityAllowlist::default_verified()` contains **only** applications and control patterns empirically verified not to steal focus, foreground activation, mouse position, or clipboard state on Windows 11. Unverified desktop applications are no longer pre-allowlisted by guesswork — instead, they fail closed (`unverified_control_capability`) unless the user explicitly enables **Safe Auto-Probe** in the System Tray or adds them to `%APPDATA%\antigravity-computer-use\allowlist.json`.

---

## 1. Empirically Verified Applications (Independent Mode Ready)

| Application / Window Class | Verification Status | Primary Tier | Verified Independent-Mode Actions (Zero Focus/Cursor Steal) | Foreground-Only Actions (Requires Local Consent) | Known Limitations & Safety Boundaries |
|---|---|---|---|---|---|
| **`acu-test-app.exe`** (`AcuTestAppMain`, 8 standard Win32 controls + `AcuPureCanvas`) | **Empirically Verified** (`default_verified()`, Live-Tested 20/20 + CI `--self-test-desktop`) | Tier 2 (`uia_pattern` + non-activating Win32 control dispatch) | `observe` (UIA + SoM + OCR + password black-box redaction), `point_at` (including occluded `"后台 / Background"` preview), `set_value` (Edit), `invoke` (Button), `toggle` (CheckBox), `select` (ComboBox / ListBox / RadioButton / TabItem), `scroll` (ListBox / ScrollBar), `wait_for`. **Verified 20/20 runs with `Activations: 0`, `fgChanges: 0`, `cursorInterference: 0`.** | Clicking/dragging inside `AcuPureCanvas` (`"Pure Canvas (No UIA)"`) — explicitly blocked in Independent Mode with `requires_foreground`. | Password box (`ES_PASSWORD`) is permanently blocked from readback and automation (`password_field_blocked`) and solid-black masked in screenshots. |
| **Windows 11 Notepad** (`notepad.exe` / `Microsoft.WindowsNotepad`) | **Empirically Verified** (`default_verified()`: `Edit`/`Document` + `Value`; Live-Tested as uninterrupted Foreground App A) | Tier 2 (`uia_pattern`) | Verified `Edit` / `Document` `Value` (`set_value`), plus read-only `list_windows`, `observe`, `point_at`, and `wait_for`. Live-verified as Foreground App A during concurrent automation of App B and Edge CDP (`65/65` streamed chars intact, `0` focus losses). | Rich-text canvas selections, OS menu shortcuts (`Ctrl+S`, `Alt+F4`), coordinate clicks inside `RichEditD2DPT`, or unverified toolbar/menu buttons (unless probed via Safe Auto-Probe). | Modern WinUI 3 `RichEditD2DPT` exposes `TextPattern` on some surfaces rather than writable `ValuePattern`; unverified controls fail closed with `unverified_control_capability` / `requires_foreground` or taint immediately on any focus leak (`isolation_violated`). |
| **Microsoft Edge / Google Chrome** (`msedge.exe` / `chrome.exe`) via **User-Authorized Loopback CDP** (`launch_browser`) | **Empirically Verified** (Edge `159.0.4402.78` Live-Tested; Chrome same Chromium CDP protocol) | Tier 1 (`app_api_or_cdp`) | `observe` (DOM controls + exact `Chrome_RenderWidgetHostHWND` `viewport_bounds`), `point_at`, `set_value` (`<input>`, `<textarea>`), `invoke` (`<button>`, links), `toggle` (checkbox), `select` (`<select>`), `scroll`, `wait_for`. **v0.5** maps coordinates accurately across **Edge Sidebar, docked DevTools, and browser zoom (e.g., 80% / 125%)**. | Raw canvas/WebGL coordinate clicks (`click_coords`), drag-and-drop (`drag_coords`), browser chrome/OS-level hotkeys (`send_hotkey`). | Requires isolated temporary profile (`launch_browser` or explicit user-launched `--remote-debugging-port` on `127.0.0.1` + `cdp_target_id`). Never auto-attaches to personal profiles. Blocks `chrome://`, `edge://`, `devtools://`, `file://`, `about:`, and `<input type="password">` (`password_field_blocked` / `cdp_not_authorized`). |
| **Authorized Electron Desktop Apps** (e.g., VS Code & other Electron `.exe` apps) via **`launch_electron_app` Loopback CDP** | **Empirically Verified Protocol** (Tier 1 Loopback CDP launcher + unit/schema verified; live target depends on installed `.exe`) | Tier 1 (`app_api_or_cdp`) | `observe` (DOM controls + `viewport_bounds`), `point_at`, `set_value`, `invoke`, `toggle`, `select`, `scroll`, `wait_for` in Independent Mode without stealing foreground focus or real cursor. | Native OS menus, raw canvas coordinate clicks (`click_coords`), drag-and-drop (`drag_coords`), OS-level shortcuts (`send_hotkey`). | `launch_electron_app` strictly requires an existing local `.exe`, launches with an isolated temp `--user-data-dir` and loopback-only `127.0.0.1` port, rejects non-loopback `--remote-debugging-address`, allows `file://` / `app://` / local `http(s)://` pages, and blocks `chrome://` / `edge://` / `devtools://` and password inputs. |

---

## 2. Unverified / Opt-in Safe Auto-Probe Applications

These applications are **not** included in v0.5's `default_verified()` allowlist. Read-only inspection (`list_windows`, `observe`, `point_at`, `wait_for`) always works non-intrusively; mutating Independent-mode UIA actions return `unverified_control_capability` unless the user opts in via **Safe Auto-Probe** or adds specific `(process_name, role, pattern)` entries to `%APPDATA%\antigravity-computer-use\allowlist.json`.

| Application / Framework | v0.5 Status | Recommended Path | Notes & Safety Boundaries |
|---|---|---|---|
| **Windows Built-in Apps (`explorer.exe`, `calc.exe` / `calculatorapp.exe`, `mspaint.exe`, `wordpad.exe`, `taskmgr.exe`)** | **Unverified / Opt-in Auto-Probe** (Removed from v0.5 `default_verified()`) | Enable Tray **Safe Auto-Probe** for UIA controls, or use explicit Foreground Collaboration mode for canvas/drawing surfaces (`mspaint.exe`). | Standard Win32 controls are intercepted via non-activating `SendMessageTimeoutW`, while modern WinUI/XAML surfaces (Win11 Explorer, Calculator, Task Manager) vary by build. Safe Auto-Probe verifies zero focus steal live on your machine before offering to save to `allowlist.json`. |
| **Third-Party Chat & Desktop Clients (WeChat / QQ / WPF / WinUI 3 / Qt / Electron without CDP)** | **Unverified / Opt-in Auto-Probe** | Prefer `launch_electron_app` if the app is Electron-based and CDP-launchable; otherwise use opt-in **Safe Auto-Probe** for UIA controls or explicit Foreground Collaboration mode. | Third-party UIA providers frequently call `SetFocus` internally or render custom canvases (e.g. WeChat/QQ custom widgets). Any focus/cursor/clipboard drift during Auto-Probe immediately taints `(process_name, role, pattern)` permanently and pauses with `isolation_violated`. |

---

## 3. Blocked / Foreground-Only Surfaces

| Surface / Window Class | Status | Primary Tier | Permitted in Independent Mode | Known Limitations & Safety Boundaries |
|---|---|---|---|---|
| **Pure Canvas / DirectX / OpenGL / Game / Remote-Desktop Windows** (`AcuPureCanvas`, etc.) | **Live-Tested Blocked in Independent Mode** | Tier 4 (`foreground_coords`, **blocked by default**) | **Read-only visual observation (`observe` + `point_at`) ONLY.** Zero mutating actions permitted in Independent Mode. | All mutating actions fail closed with `requires_foreground` (requires explicit local consent to enter `foreground_collaboration`). Anti-cheat or fullscreen exclusive DirectX surfaces may also block capture (`capture_protected_or_black`). |
| **UAC-Elevated (Administrator) Windows** | **Policy/Unit-Verified Blocked (UIPI)** | Blocked (UIPI) | `list_windows` metadata discovery only (flagged `is_elevated: true`, `warnings: ["elevated_uipi"]`). | Windows UIPI blocks cross-integrity UIA/message/input delivery from a Medium-integrity server. Proactively returns `elevation_mismatch`; never auto-elevates. |
| **DRM / Protected Video & Secure Desktop Windows** (`WDA_MONITOR` / `WDA_EXCLUDEFROMCAPTURE` / Protected Media Path) | **Detector Unit-Verified Blocked** | Blocked for Visual Capture | Window enumeration metadata only (`list_windows`). | Capture detector identifies all-black/protected frames and fails closed with `capture_protected_or_black` instead of returning bogus screenshots to the model. |

---

## 4. How Safe Auto-Probe & `allowlist.json` Work (v0.5)

1. **Opt-In Local Toggle (Off by Default):**
   - Persisted in `%APPDATA%\antigravity-computer-use\settings.json` as `"auto_probe_controls": false`.
   - Toggle locally via System Tray -> **Auto-Probe Safe Controls (Independent)** / **独立模式自动试探安全控件** (never toggleable by the model).
2. **Strict Pre-Probe Eligibility (`CapabilityAllowlist::can_auto_probe`):**
   - Only eligible when in `Independent` mode, the control was blocked solely for `unverified_control_capability`, and the control is **not** a password field, **not** a high-impact action, **not** explicitly denied, and **not** previously tainted.
3. **Single Guarded Trial & Zero-Hijack Verification:**
   - Executes a single UIA-pattern trial wrapped in pre/post `IsolationSnapshot` verification (foreground HWND, keyboard focus HWND, real mouse cursor `(x, y)`, clipboard sequence number, and target window activation check).
4. **Outcome & Persistence:**
   - **Zero Hijack Verified (Pass):** Displays an out-of-band local Windows confirmation dialog asking whether to permanently save `(process_name, role, pattern)` into `%APPDATA%\antigravity-computer-use\allowlist.json` (via `CapabilityAllowlist::append_allowed_key_to_json`, deduplicated automatically).
   - **Focus/Input Leak Detected (Fail):** Immediately adds `(process_name, role, pattern)` to the permanent runtime taint set and pauses/blocks with `isolation_violated` so it will never be auto-probed again.

---

## Mode & Safety Invariants Summary

- **Default Mode:** Every session starts in **`independent`** mode. Model parameters (`requested_mode`) can NEVER silently escalate to `foreground_collaboration`.
- **Zero-Interference Guard:** Every Independent-mode `act` verifies pre/post `IsolationSnapshot`. Any drift triggers immediate capability taint + session pause (`isolation_violated`).
- **Principled Occlusion Detection:** Uses `GetLayeredWindowAttributes` (`alpha < 16`), `WS_EX_TRANSPARENT`, `GW_OWNER`, and `WM_NCHITTEST == HTTRANSPARENT` to distinguish real occluders from transparent/owned helper overlays.
- **Password & Secret Hygiene:** `ES_PASSWORD`, UIA `IsPassword`, and HTML `<input type="password">` are NEVER read, NEVER automated (`password_field_blocked`), NEVER auto-probed, NEVER assigned SoM IDs, and ALWAYS masked with opaque black rectangles in screenshots and background preview thumbnails.
- **High-Impact & Non-Retry Safety:** Destructive/send/payment/close actions always require independent out-of-band local confirmation (ignoring model-supplied flags). Any `unknown_outcome` sets `retry_safe: false` and is cached in the session idempotency store so it is never auto-retried.
- **Emergency Stop:** Global Win32 hotkey (`Ctrl+Alt+Shift+Esc`, customizable in System Tray) + Floating Control Bar `Stop` + top-left screen-corner failsafe (Foreground mode) immediately cancel waits, halt actions (`emergency_stopped`), and clean up overlays.
