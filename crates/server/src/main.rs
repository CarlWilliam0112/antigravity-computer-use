//! `computer-use.exe`: Antigravity Windows Computer-Use MCP stdio server entry point.
//!
//! Strict stdio hygiene invariants:
//! - Per-Monitor DPI Awareness V2 is initialized BEFORE any window/overlay/desktop init.
//! - `stdout` is EXCLUSIVELY reserved for MCP JSON-RPC frames (zero `println!` anywhere).
//! - ALL tracing/diagnostic output goes strictly to `stderr`.

use acu_server::mcp_server::ComputerUseMcpServer;
use acu_server::run_headless_self_test;
use acu_server::wiring::{
    build_headless_engine, build_production_engine, init_per_monitor_dpi_v2, init_stderr_tracing,
};
use rmcp::ServiceExt;
use tracing::{error, info};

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

    let server = ComputerUseMcpServer::new(engine);
    let transport = rmcp::transport::stdio();

    match server.serve(transport).await {
        Ok(running) => {
            if let Err(err) = running.waiting().await {
                error!(?err, "MCP stdio transport terminated with error");
                std::process::exit(1);
            }
            info!("MCP stdio server shut down cleanly");
        }
        Err(err) => {
            error!(?err, "Failed to start MCP stdio server");
            std::process::exit(1);
        }
    }
}
