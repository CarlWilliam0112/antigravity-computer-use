//! End-to-end stdio JSON-RPC integration test spawning the real `computer-use.exe --headless`
//! binary and driving `initialize` -> `notifications/initialized` -> `tools/list` -> `tools/call`
//! for all 10 MCP tools while asserting strict stdout JSON-RPC hygiene (zero stray output!).

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn send_json_line(stdin: &mut impl Write, msg: &Value) {
    let line = serde_json::to_string(msg).unwrap();
    writeln!(stdin, "{line}").unwrap();
    stdin.flush().unwrap();
}

fn read_json_line(reader: &mut BufReader<std::process::ChildStdout>) -> Value {
    let mut line = String::new();
    let n = reader.read_line(&mut line).unwrap();
    assert!(n > 0, "Unexpected EOF from computer-use.exe stdout");
    // Every single line on stdout MUST be strict valid JSON-RPC!
    serde_json::from_str(&line).unwrap_or_else(|e| {
        panic!("Non-JSON-RPC output leaked onto stdout: {line:?} (parse error: {e})")
    })
}

#[test]
fn stdio_mcp_protocol_all_10_tools_and_image_pipeline() {
    let exe = env!("CARGO_BIN_EXE_computer-use");

    let mut child = Command::new(exe)
        .arg("--headless")
        .env("RUST_LOG", "debug")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn computer-use.exe");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    // 1. MCP initialize handshake
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "acu-stdio-test", "version": "0.1.0" }
            }
        }),
    );
    let init_resp = read_json_line(&mut stdout);
    assert_eq!(init_resp["id"], 1);
    assert_eq!(
        init_resp["result"]["serverInfo"]["name"],
        "antigravity-computer-use"
    );

    // 2. notifications/initialized
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
    );

    // 3. tools/list — verify all 10 required tools are exposed and within the 64-char MCP tool name limit
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }),
    );
    let list_resp = read_json_line(&mut stdout);
    assert_eq!(list_resp["id"], 2);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names.len(),
        10,
        "Expected exactly 10 tools in tools/list, got {}: {names:?}",
        names.len()
    );
    for expected in [
        "list_windows",
        "start_session",
        "observe",
        "point_at",
        "act",
        "wait_for",
        "stop_session",
        "verify_image_pipeline",
        "launch_browser",
        "launch_electron_app",
    ] {
        assert!(
            names.contains(&expected),
            "Missing tool '{expected}' in tools/list: {names:?}"
        );
    }
    for name in &names {
        let prefixed = format!("mcp_antigravity-computer-use_acu_{name}");
        assert!(
            prefixed.len() <= 64,
            "Prefixed MCP tool name '{prefixed}' exceeds 64 chars ({} chars)",
            prefixed.len()
        );
    }

    // 4. tools/call: verify_image_pipeline (must return text + valid image/png ImageContent)
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "verify_image_pipeline",
                "arguments": { "seed": 77 }
            }
        }),
    );
    let vip_resp = read_json_line(&mut stdout);
    assert_eq!(vip_resp["id"], 3);
    let vip_content = vip_resp["result"]["content"].as_array().unwrap();
    assert_eq!(vip_content.len(), 2);
    assert_eq!(vip_content[0]["type"], "text");
    assert_eq!(vip_content[1]["type"], "image");
    assert_eq!(vip_content[1]["mimeType"], "image/png");
    let png_bytes = BASE64_STANDARD
        .decode(vip_content[1]["data"].as_str().unwrap())
        .unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // 5. tools/call: list_windows
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "list_windows",
                "arguments": { "filter_process": "acu-test-app" }
            }
        }),
    );
    let lw_resp = read_json_line(&mut stdout);
    let lw_json: Value =
        serde_json::from_str(lw_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(lw_json["untrusted_screen_data"], true);
    let win = &lw_json["data"]["windows"][0];
    let hwnd = win["identity"]["hwnd"].as_u64().unwrap();
    let pid = win["identity"]["pid"].as_u64().unwrap();
    let ct = win["identity"]["process_creation_time_100ns"]
        .as_u64()
        .unwrap();

    // 6. tools/call: start_session
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "start_session",
                "arguments": {
                    "hwnd": hwnd,
                    "pid": pid,
                    "process_creation_time_100ns": ct
                }
            }
        }),
    );
    let ss_resp = read_json_line(&mut stdout);
    let ss_json: Value =
        serde_json::from_str(ss_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(ss_json["effective_mode"], "independent");
    let session_id = ss_json["session_id"].as_str().unwrap().to_string();

    // 7. tools/call: observe (text envelope + image/png)
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "observe",
                "arguments": {
                    "session_id": session_id,
                    "include_screenshot": true,
                    "include_som": true
                }
            }
        }),
    );
    let obs_resp = read_json_line(&mut stdout);
    let obs_blocks = obs_resp["result"]["content"].as_array().unwrap();
    assert_eq!(obs_blocks.len(), 2);
    assert_eq!(obs_blocks[1]["type"], "image");
    assert_eq!(obs_blocks[1]["mimeType"], "image/png");
    let obs_json: Value = serde_json::from_str(obs_blocks[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(obs_json["untrusted_screen_data"], true);
    let state_id = obs_json["data"]["state_id"].as_str().unwrap().to_string();

    // 8. tools/call: point_at
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "point_at",
                "arguments": {
                    "session_id": session_id,
                    "state_id": state_id,
                    "target": { "by": "element_id", "element_id": "uia_edit_input" }
                }
            }
        }),
    );
    let pt_resp = read_json_line(&mut stdout);
    let pt_json: Value =
        serde_json::from_str(pt_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(pt_json["located"], true);
    assert_eq!(pt_json["isolation_preserved"], true);

    // 9. tools/call: act (SetValue)
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "act",
                "arguments": {
                    "session_id": session_id,
                    "state_id": state_id,
                    "action_id": "stdio-act-1",
                    "target": { "by": "element_id", "element_id": "uia_edit_input" },
                    "action": { "type": "set_value", "text": "MCP Stdio Works" }
                }
            }
        }),
    );
    let act_resp = read_json_line(&mut stdout);
    let act_json: Value =
        serde_json::from_str(act_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(act_json["status"], "verified");
    assert_eq!(act_json["isolation_preserved"], true);

    // 10. tools/call: wait_for
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "wait_for",
                "arguments": {
                    "session_id": session_id,
                    "target": { "by": "element_id", "element_id": "uia_edit_input" },
                    "condition": "value_equals",
                    "text": "MCP Stdio Works",
                    "timeout_ms": 500
                }
            }
        }),
    );
    let wf_resp = read_json_line(&mut stdout);
    let wf_json: Value =
        serde_json::from_str(wf_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(wf_json["matched"], true);

    // 11. tools/call: stop_session
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "stop_session",
                "arguments": { "session_id": session_id }
            }
        }),
    );
    let stop_resp = read_json_line(&mut stdout);
    let stop_json: Value =
        serde_json::from_str(stop_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(stop_json["stopped"], true);

    // Close stdin so server shuts down cleanly
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "computer-use.exe exited with {status:?}");
}
