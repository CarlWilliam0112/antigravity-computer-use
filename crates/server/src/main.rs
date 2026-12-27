//! `computer-use.exe`: Antigravity Windows Computer-Use MCP stdio server entry point.
//!
//! Strict stdio hygiene invariants:
//! - Per-Monitor DPI Awareness V2 is initialized BEFORE any window/overlay/desktop init.
//! - `stdout` is EXCLUSIVELY reserved for MCP JSON-RPC frames (zero `println!` anywhere).
//! - ALL tracing/diagnostic output goes strictly to `stderr`.

use acu_server::mcp_server::ComputerUseMcpServer;
use acu_server::pipeline::ComputerUseEngine;
use acu_server::wiring::{
    build_headless_engine, build_production_engine, init_per_monitor_dpi_v2, init_stderr_tracing,
};
use acu_server::{run_desktop_self_test, run_headless_self_test};
use rmcp::ServiceExt;
use std::sync::Arc;
use tracing::{error, info, warn};

/// Spawn a lightweight background thread watching the per-PID named Win32 manual-reset event
/// `Local\AcuGracefulShutdown_<PID>`. When signaled by `setup.ps1` during upgrades (at any point,
/// whether waiting for MCP `initialize` or actively serving requests), it gracefully shuts down
/// the overlay/engine (removing tray icon & hotkey cleanly) and exits with code 0.
/// Per-PID naming eliminates any race where a freshly respawned server could inherit a stale
/// signaled event from the exiting older process.
fn spawn_graceful_shutdown_watcher(engine: Arc<ComputerUseEngine>) {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{
            CreateEventW, GetCurrentProcessId, WaitForSingleObject, INFINITE,
        };

        let pid = unsafe { GetCurrentProcessId() };
        let event_name = format!("Local\\AcuGracefulShutdown_{pid}");
        let wide_name: Vec<u16> = event_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: Create a per-PID session-local named manual-reset Win32 event.
        match unsafe { CreateEventW(None, true, false, PCWSTR(wide_name.as_ptr())) } {
            Ok(handle) if !handle.is_invalid() => {
                let raw_handle = handle.0 as usize;
                let event_label = event_name.clone();
                if let Err(err) = std::thread::Builder::new()
                    .name("acu-graceful-shutdown".to_string())
                    .spawn(move || {
                        let h = HANDLE(raw_handle as *mut std::ffi::c_void);
                        // SAFETY: Valid Win32 event handle owned by this watcher thread.
                        let wait_res = unsafe { WaitForSingleObject(h, INFINITE) };
                        unsafe {
                            let _ = CloseHandle(h);
                        }
                        if wait_res == WAIT_OBJECT_0 {
                            info!(
                                event = %event_label,
                                "Graceful shutdown event signaled; tearing down overlay & engine cleanly"
                            );
                            engine.shutdown();
                            info!("Graceful shutdown complete; exiting with code 0");
                            std::process::exit(0);
                        }
                    })
                {
                    warn!(?err, "Failed spawning graceful shutdown watcher thread");
                    unsafe {
                        let _ = CloseHandle(handle);
                    }
                }
            }
            Ok(_) => {
                warn!(event = %event_name, "CreateEventW returned invalid handle");
            }
            Err(err) => {
                warn!(
                    ?err,
                    event = %event_name,
                    "CreateEventW failed; graceful upgrade event disabled"
                );
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = engine;
    }
}

#[tokio::main]
async fn main() {
    // 1. Initialize Per-Monitor DPI Awareness V2 FIRST, before any Win32/GUI/UIA init.
    let dpi_ok = init_per_monitor_dpi_v2();

    // 2. Initialize tracing strictly to stderr so stdout stays pure for MCP JSON-RPC.
    init_stderr_tracing();

    info!(
        version = env!("CARGO_PKG_VERSION"),
        per_monitor_dpi_v2 = dpi_ok,
        "Starting antigravity-computer-use MCP server"
    );

    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--self-test-headless") {
        if let Err(err) = run_headless_self_test().await {
            error!(?err, "Headless self-test FAILED");
            std::process::exit(1);
        }
        return;
    }

    if args.iter().any(|a| a == "--self-test-desktop") {
        if let Err(err) = run_desktop_self_test().await {
            error!(?err, "Desktop E2E self-test FAILED");
            std::process::exit(1);
        }
        return;
    }

    let headless_stdio = args.iter().any(|a| a == "--headless");

    let engine = if headless_stdio {
        info!("Running MCP stdio server in --headless mode");
        build_headless_engine(0)
    } else {
        match build_production_engine() {
            Ok(e) => e,
            Err(err) => {
                error!(?err, "Failed to initialize desktop engine");
                std::process::exit(1);
            }
        }
    };

    let engine_for_shutdown = Arc::clone(&engine);
    spawn_graceful_shutdown_watcher(Arc::clone(&engine));

    let server = ComputerUseMcpServer::new(engine);
    let transport = rmcp::transport::stdio();

    match server.serve(transport).await {
        Ok(running) => {
            if let Err(err) = running.waiting().await {
                engine_for_shutdown.shutdown();
                error!(?err, "MCP stdio transport terminated with error");
                std::process::exit(1);
            }
            engine_for_shutdown.shutdown();
            info!("MCP stdio server shut down cleanly");
        }
        Err(err) => {
            engine_for_shutdown.shutdown();
            error!(?err, "Failed to start MCP stdio server");
            std::process::exit(1);
        }
    }
}
