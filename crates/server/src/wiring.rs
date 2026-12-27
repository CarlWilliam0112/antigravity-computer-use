//! Process startup hygiene (Per-Monitor DPI Awareness V2, stderr-only tracing)
//! and production wiring of `acu-windows-desktop`, `acu-overlay`, and `acu-adapters`.

use crate::headless::{HeadlessDesktopBackend, HeadlessOverlayController};
use crate::pipeline::{CdpAdapterFactory, CdpSessionAdapter, ComputerUseEngine};
use acu_adapters::{CdpAdapter, UiaAdapter, VisualForegroundAdapter, Win32NativeAdapter};
use acu_core::{
    ActionAdapter, ActionKind, ActionTier, AcuError, CdpBinding, ControlMode, DesktopBackend,
    ElementLocator, LocalControlEvent, LocatedTarget, OutcomeStatus, OverlayController, UiElement,
    WindowInfo,
};
use acu_overlay::{OverlayConfig, OverlayManager};
use acu_windows_desktop::WindowsDesktopBackend;
use async_trait::async_trait;
use std::sync::Arc;
use tokio::sync::broadcast;
use tracing::{info, warn};

/// Initialize Per-Monitor DPI Awareness V2 as the very first call in `main()`
/// before any Win32 window, overlay, UIA, or capture initialization.
/// Safe and idempotent even when already set via embedded `app.manifest`.
pub fn init_per_monitor_dpi_v2() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, GetThreadDpiAwarenessContext,
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        // SAFETY: Standard Win32 process-level DPI initialization. If `app.manifest`
        // already enabled PerMonitorV2, `SetProcessDpiAwarenessContext` returns false
        // with ERROR_ACCESS_DENIED, so we verify the active context directly.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
            .as_bool()
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Configure `tracing_subscriber` to write ALL diagnostic logs strictly to `stderr`.
/// `stdout` is exclusively reserved for MCP JSON-RPC frames.
pub fn init_stderr_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(true)
        .try_init();
}

use tracing_subscriber::EnvFilter;

/// Wrapper adapting `acu_adapters::CdpAdapter` into `CdpSessionAdapter`.
struct LiveCdpSessionAdapter(CdpAdapter);

#[async_trait]
impl ActionAdapter for LiveCdpSessionAdapter {
    fn tier(&self) -> ActionTier {
        self.0.tier()
    }

    async fn locate(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
    ) -> Result<Option<LocatedTarget>, AcuError> {
        self.0.locate(window, elements, locator).await
    }

    async fn execute(
        &self,
        window: &WindowInfo,
        target: &LocatedTarget,
        action: &ActionKind,
        mode: ControlMode,
    ) -> Result<(OutcomeStatus, String), AcuError> {
        self.0.execute(window, target, action, mode).await
    }
}

#[async_trait]
impl CdpSessionAdapter for LiveCdpSessionAdapter {
    async fn observe_dom(&self, window: &WindowInfo) -> Result<Vec<UiElement>, AcuError> {
        self.0.observe_dom(window).await
    }
}

/// Production Tier 1 CDP adapter factory connecting strictly to loopback user-authorized targets.
pub struct ProductionCdpFactory;

#[async_trait]
impl CdpAdapterFactory for ProductionCdpFactory {
    async fn connect(&self, binding: &CdpBinding) -> Result<Arc<dyn CdpSessionAdapter>, AcuError> {
        let adapter = CdpAdapter::connect(binding.clone()).await?;
        Ok(Arc::new(LiveCdpSessionAdapter(adapter)))
    }
}

/// Build an in-memory headless engine (zero real desktop interaction, zero disk writes).
/// Used by `--self-test-headless` and automated MCP stdio protocol tests.
pub fn build_headless_engine(animate_ms: u32) -> Arc<ComputerUseEngine> {
    let backend: Arc<dyn DesktopBackend> = Arc::new(HeadlessDesktopBackend::new());
    let overlay: Arc<dyn OverlayController> = Arc::new(HeadlessOverlayController::new());
    let engine =
        ComputerUseEngine::new(backend, overlay, Vec::new(), None).with_animate_ms(animate_ms);
    engine.spawn_local_control_listener();
    engine
}

/// Build the live Windows 11 desktop engine wiring `acu-windows-desktop`, `acu-overlay`,
/// and `acu-adapters` (Tier 1 CDP factory, Tier 2 UIA, Tier 3 Win32 native, Tier 4 Visual/Foreground).
pub fn build_production_engine() -> anyhow::Result<Arc<ComputerUseEngine>> {
    build_production_engine_with_overlay_config(OverlayConfig::default())
}

/// Build the live Windows 11 desktop engine with custom `OverlayConfig` (e.g. disabling system
/// tray / global hotkey registration during `--self-test-desktop` so self-tests never conflict
/// with an already-running MCP server).
pub fn build_production_engine_with_overlay_config(
    overlay_config: OverlayConfig,
) -> anyhow::Result<Arc<ComputerUseEngine>> {
    if std::env::var("ACU_HEADLESS").as_deref() == Ok("1") {
        info!("ACU_HEADLESS=1 detected; starting in-memory headless engine");
        return Ok(build_headless_engine(0));
    }

    let desktop = Arc::new(WindowsDesktopBackend::new());
    let overlay =
        Arc::new(OverlayManager::with_config(overlay_config).map_err(|e| anyhow::anyhow!("{e}"))?);

    // Exclude all overlay & preview HWNDs from `list_windows`, occlusion math, and capture.
    let overlay_for_hwnds = Arc::clone(&overlay);
    desktop.set_overlay_hwnd_provider(Arc::new(move || overlay_for_hwnds.overlay_hwnds()));

    // Wire Foreground-mode low-level user-intervention hook events directly into the engine.
    let (intervention_tx, mut intervention_rx) = broadcast::channel::<LocalControlEvent>(32);
    desktop.set_intervention_notifier(Some(intervention_tx));

    let backend_trait: Arc<dyn DesktopBackend> = Arc::clone(&desktop) as Arc<dyn DesktopBackend>;
    let overlay_trait: Arc<dyn OverlayController> =
        Arc::clone(&overlay) as Arc<dyn OverlayController>;

    let adapters: Vec<Arc<dyn ActionAdapter>> = vec![
        Arc::new(UiaAdapter::new(Arc::clone(&backend_trait))),
        Arc::new(Win32NativeAdapter::new()),
        Arc::new(VisualForegroundAdapter::new(Arc::clone(&backend_trait))),
    ];

    let overlay_for_wda = Arc::clone(&overlay);
    let capture_exclusion_query =
        Some(
            Arc::new(move || overlay_for_wda.is_capture_exclusion_active())
                as Arc<dyn Fn() -> bool + Send + Sync>,
        );

    let desktop_for_cleanup = Arc::clone(&desktop);
    let overlay_for_cleanup = Arc::clone(&overlay);
    let stop_cleanup_hook = Some(Arc::new(move || {
        desktop_for_cleanup.clear_ephemeral_state();
        if let Err(err) = overlay_for_cleanup.clear_session() {
            warn!(
                ?err,
                "OverlayManager::clear_session returned error during cleanup"
            );
        }
    }) as Arc<dyn Fn() + Send + Sync>);

    let overlay_for_shutdown = Arc::clone(&overlay);
    let shutdown_hook = Some(Arc::new(move || {
        overlay_for_shutdown.shutdown();
    }) as Arc<dyn Fn() + Send + Sync>);

    let initial_animate_ms = overlay.animation_duration_ms().max(1);

    // Load optional user-configured Independent-mode allowlist from `%APPDATA%\antigravity-computer-use\allowlist.json`
    let _ = acu_overlay::ensure_config_files_exist();
    let allowlist_path = acu_overlay::allowlist_file_path();

    let engine = ComputerUseEngine::new(
        backend_trait,
        overlay_trait,
        adapters,
        Some(Arc::new(ProductionCdpFactory)),
    )
    .with_hooks(capture_exclusion_query, stop_cleanup_hook)
    .with_shutdown_hook(shutdown_hook)
    .with_allowlist_path(allowlist_path.clone())
    .with_animate_ms(initial_animate_ms);

    if let Ok(raw) = std::fs::read_to_string(&allowlist_path) {
        if let Ok(mut policy) = engine.policy_engine().write() {
            match policy.allowlist.load_from_json_str(&raw) {
                Ok(n) => {
                    info!(path = %allowlist_path.display(), entries = n, "Loaded user allowlist.json")
                }
                Err(err) => {
                    warn!(path = %allowlist_path.display(), %err, "Failed parsing user allowlist.json; using defaults")
                }
            }
        }
    }

    // Subscribe to overlay tray / global emergency-stop hotkey events.
    engine.spawn_local_control_listener();

    // Forward Foreground-mode user-intervention hook events into the engine as well.
    let engine_for_hook = Arc::clone(&engine);
    tokio::spawn(async move {
        loop {
            match intervention_rx.recv().await {
                Ok(ev) => engine_for_hook.handle_local_control_event(ev),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    info!(
        wda_capture_exclusion = overlay.is_capture_exclusion_active(),
        ocr_languages = ?desktop.list_ocr_languages(),
        "Live Windows 11 desktop engine initialized"
    );

    Ok(engine)
}
