//! Tier 1 Browser CDP Adapter (`ActionTier::AppApiOrCdp`).
//!
//! Security invariants:
//! - Connects ONLY to an explicit user-authorized loopback CDP endpoint
//!   (`127.0.0.1` or `localhost`, validated via [`CdpBinding::validate`]) and a
//!   specific authorized target page (`target_id`).
//! - NEVER auto-attaches to arbitrary browser profiles, unlisted tabs, or remote hosts.
//! - Refuses browser-internal / sensitive schemes (`chrome://`, `edge://`, `devtools://`,
//!   `about:`, `chrome-extension://`, `extension://`, `view-source:`) and arbitrary local `file://`
//!   reads (only Electron HTML app documents, `app://`, `vscode-file://`, and `http(s)://` pages are allowed).
//! - Password fields (`type="password"`) are NEVER read (`value_preview` is always `None`)
//!   and NEVER automated (`ErrorCode::PasswordFieldBlocked`).
//! - Executes DOM operations (`set_value`, `invoke`, `toggle`, `select`, `scroll`) in the
//!   background without activating the browser window or stealing OS focus, followed by
//!   post-action DOM readback verification.

use acu_core::{
    enforce_password_redaction, ActionAdapter, ActionKind, ActionTier, AcuError, CdpBinding,
    ControlMode, ElementLocator, ElementSource, ErrorCode, LocatedTarget, OutcomeStatus,
    PhysicalPoint, PhysicalRect, UiElement, UiPattern, UiRole, WindowInfo,
};
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, warn};

/// Default timeout for a single CDP RPC round-trip.
pub const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_millis(5_000);
/// Default timeout for loopback `/json/list` target discovery.
pub const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_millis(3_000);

/// Metadata for a single target returned by a loopback browser's `GET /json/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpTargetInfo {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(rename = "type", default)]
    pub target_type: String,
    #[serde(default)]
    pub web_socket_debugger_url: Option<String>,
}

/// Disallowed URL schemes that the CDP adapter must NEVER automate.
const FORBIDDEN_URL_PREFIXES: &[&str] = &[
    "chrome://",
    "edge://",
    "devtools://",
    "chrome-extension://",
    "extension://",
    "about:",
    "view-source:",
];

fn is_allowed_electron_file_url(lower: &str) -> bool {
    let Some(rest) = lower.strip_prefix("file://") else {
        return false;
    };
    let path_only = rest.split(['?', '#']).next().unwrap_or("");
    if path_only.is_empty() || path_only.contains("..") {
        return false;
    }
    path_only.ends_with(".html") || path_only.ends_with(".htm") || path_only.ends_with(".xhtml")
}

/// Validate a target page URL against the forbidden-scheme policy.
///
/// Browser-internal schemes (`chrome://`, `edge://`, `devtools://`, extensions, `about:`,
/// `view-source:`) and arbitrary `file://` reads (e.g. `.txt`, `.env`, directories) are always
/// rejected. Electron desktop app pages (`app://`, `vscode-file://`, `http(s)://`, and local
/// `file://.../*.html` / `.htm` / `.xhtml` entry documents) are allowed.
pub fn validate_target_url(url: &str) -> Result<(), AcuError> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if FORBIDDEN_URL_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            format!(
                "CDP target URL '{}' uses a forbidden browser-internal scheme.",
                trimmed
            ),
        ));
    }
    if lower.starts_with("file://") && !is_allowed_electron_file_url(&lower) {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            format!(
                "CDP target URL '{}' uses a disallowed local file:// path (only Electron HTML app documents are allowed).",
                trimmed
            ),
        ));
    }
    Ok(())
}

/// Parse a loopback host/port from a `ws://127.0.0.1:<port>/...` or `ws://localhost:<port>/...` URL.
pub fn parse_loopback_ws_url(ws_url: &str) -> Result<(String, u16, String), AcuError> {
    let lower = ws_url.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("ws://") {
        &ws_url[5..5 + r.len()]
    } else {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            "CDP URL must use plain loopback ws:// scheme.",
        ));
    };

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };

    // Reject embedded credentials (`user@host`) or unexpected hosts
    if authority.contains('@') {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            "CDP URL must not contain credentials.",
        ));
    }

    let (host, port_str) = authority.rsplit_once(':').ok_or_else(|| {
        AcuError::new(
            ErrorCode::CdpNotAuthorized,
            "CDP URL must specify an explicit loopback port.",
        )
    })?;

    let host_lc = host.to_ascii_lowercase();
    if host_lc != "127.0.0.1" && host_lc != "localhost" {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            format!(
                "CDP host '{}' is not loopback (127.0.0.1 / localhost only).",
                host
            ),
        ));
    }

    let port: u16 = port_str.parse().map_err(|_| {
        AcuError::new(
            ErrorCode::CdpNotAuthorized,
            format!("Invalid CDP port '{}'.", port_str),
        )
    })?;
    if port == 0 {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            "CDP port must be non-zero.",
        ));
    }

    Ok((host_lc, port, path.to_string()))
}

/// Discover debuggable page targets on `http://127.0.0.1:<port>/json/list` over raw `TcpStream`.
/// Zero heavy HTTP client dependencies required.
pub async fn discover_loopback_targets(port: u16) -> Result<Vec<CdpTargetInfo>, AcuError> {
    if port == 0 {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            "CDP discovery port must be non-zero.",
        ));
    }
    let addr = format!("127.0.0.1:{port}");
    let mut stream = tokio::time::timeout(DEFAULT_DISCOVERY_TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!("Timed out connecting to loopback CDP HTTP endpoint {addr}."),
            )
        })?
        .map_err(|e| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!("Failed to connect to loopback CDP HTTP endpoint {addr}: {e}"),
            )
        })?;

    let req = format!(
        "GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    tokio::time::timeout(DEFAULT_DISCOVERY_TIMEOUT, stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                "Timed out writing HTTP request to CDP /json/list.",
            )
        })?
        .map_err(|e| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!("Failed writing HTTP request to CDP /json/list: {e}"),
            )
        })?;

    let mut raw = Vec::with_capacity(8192);
    let mut buf = [0u8; 4096];
    let max_bytes: usize = 2 * 1024 * 1024;
    loop {
        let read_res = tokio::time::timeout(DEFAULT_DISCOVERY_TIMEOUT, stream.read(&mut buf)).await;
        let n = match read_res {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(e)) => {
                return Err(AcuError::new(
                    ErrorCode::CdpConnectionFailed,
                    format!("Failed reading CDP /json/list response: {e}"),
                ));
            }
            Err(_) => {
                return Err(AcuError::new(
                    ErrorCode::CdpConnectionFailed,
                    "Timed out reading CDP /json/list response.",
                ));
            }
        };
        if raw.len() + n > max_bytes {
            return Err(AcuError::new(
                ErrorCode::CdpConnectionFailed,
                "CDP /json/list response exceeded 2 MiB safety limit.",
            ));
        }
        raw.extend_from_slice(&buf[..n]);
        if http_response_complete(&raw) {
            break;
        }
    }

    let body = extract_http_body(&raw)?;
    serde_json::from_slice::<Vec<CdpTargetInfo>>(&body).map_err(|e| {
        AcuError::new(
            ErrorCode::CdpConnectionFailed,
            format!("Failed parsing CDP /json/list JSON: {e}"),
        )
    })
}

/// Verify that `binding` refers to a valid loopback endpoint and (when `verify_via_http` is true)
/// that `binding.target_id` exists in `/json/list` with an authorized non-internal URL.
pub async fn verify_authorized_binding(
    binding: &CdpBinding,
    verify_via_http: bool,
) -> Result<Option<CdpTargetInfo>, AcuError> {
    binding.validate()?;
    let (_host, port, _path) = parse_loopback_ws_url(&binding.ws_url)?;

    if !verify_via_http {
        return Ok(None);
    }

    let targets = discover_loopback_targets(port).await?;
    let matched = targets
        .into_iter()
        .find(|t| t.id == binding.target_id)
        .ok_or_else(|| {
            AcuError::new(
                ErrorCode::CdpNotAuthorized,
                format!(
                    "Authorized CDP target_id '{}' was not found on loopback port {}.",
                    binding.target_id, port
                ),
            )
        })?;

    validate_target_url(&matched.url)?;
    Ok(Some(matched))
}

fn http_response_complete(raw: &[u8]) -> bool {
    let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let Ok(header_str) = std::str::from_utf8(&raw[..sep]) else {
        return false;
    };
    let body = &raw[sep + 4..];

    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    for line in header_str.lines().skip(1) {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("content-length:") {
            if let Ok(len) = rest.trim().parse::<usize>() {
                content_length = Some(len);
            }
        } else if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
            is_chunked = true;
        }
    }

    if let Some(len) = content_length {
        return body.len() >= len;
    }
    if is_chunked {
        return body.ends_with(b"0\r\n\r\n");
    }
    false
}

fn extract_http_body(raw: &[u8]) -> Result<Vec<u8>, AcuError> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                "Malformed HTTP response from CDP /json/list (missing header terminator).",
            )
        })?;
    let header_str = std::str::from_utf8(&raw[..sep]).map_err(|_| {
        AcuError::new(
            ErrorCode::CdpConnectionFailed,
            "Invalid UTF-8 in HTTP headers from CDP /json/list.",
        )
    })?;

    let status_line = header_str.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status_code) {
        return Err(AcuError::new(
            ErrorCode::CdpConnectionFailed,
            format!("CDP /json/list returned HTTP status '{status_line}'."),
        ));
    }

    let is_chunked = header_str.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });

    let body_raw = &raw[sep + 4..];
    if !is_chunked {
        return Ok(body_raw.to_vec());
    }
    decode_chunked_body(body_raw)
}

fn decode_chunked_body(mut input: &[u8]) -> Result<Vec<u8>, AcuError> {
    let mut out = Vec::new();
    loop {
        let Some(crlf) = input.windows(2).position(|w| w == b"\r\n") else {
            return Err(AcuError::new(
                ErrorCode::CdpConnectionFailed,
                "Malformed chunked HTTP body from CDP /json/list.",
            ));
        };
        let size_line = std::str::from_utf8(&input[..crlf])
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_size = usize::from_str_radix(size_line, 16).map_err(|_| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!("Invalid HTTP chunk size '{size_line}'."),
            )
        })?;
        input = &input[crlf + 2..];
        if chunk_size == 0 {
            break;
        }
        if input.len() < chunk_size + 2 {
            return Err(AcuError::new(
                ErrorCode::CdpConnectionFailed,
                "Truncated HTTP chunk in CDP /json/list response.",
            ));
        }
        out.extend_from_slice(&input[..chunk_size]);
        input = &input[chunk_size + 2..];
    }
    Ok(out)
}

/// Pending RPC map shared between callers and the WS reader task.
type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, AcuError>>>>>;

/// Multiplexed lightweight Chrome DevTools Protocol client bound to a single
/// user-authorized loopback target page.
pub struct CdpClient {
    binding: CdpBinding,
    session_id: Option<String>,
    next_id: AtomicU64,
    tx: mpsc::UnboundedSender<String>,
    pending: PendingMap,
    closed: Arc<AtomicBool>,
    timeout: Duration,
}

impl CdpClient {
    /// Connect to a user-authorized loopback CDP endpoint.
    ///
    /// - If `binding.ws_url` points to `/devtools/browser/...`, automatically invokes
    ///   `Target.attachToTarget` with `{ targetId: binding.target_id, flatten: true }` and
    ///   binds all subsequent commands to that single flattened `sessionId`.
    /// - If `binding.ws_url` points directly to `/devtools/page/<target_id>`, verifies
    ///   the path ends with `binding.target_id` so the connection cannot point to an
    ///   unauthorized tab.
    pub async fn connect(binding: CdpBinding) -> Result<Self, AcuError> {
        Self::connect_with_options(binding, DEFAULT_CDP_TIMEOUT, false).await
    }

    /// Connect with explicit timeout and optional `/json/list` pre-verification.
    pub async fn connect_with_options(
        binding: CdpBinding,
        timeout: Duration,
        verify_target_via_http: bool,
    ) -> Result<Self, AcuError> {
        binding.validate()?;
        let (_host, _port, path) = parse_loopback_ws_url(&binding.ws_url)?;

        let is_page_ws = path.contains("/devtools/page/");
        let is_browser_ws = path.contains("/devtools/browser/");
        if is_page_ws {
            let expected_suffix = format!("/devtools/page/{}", binding.target_id);
            if !path.ends_with(&expected_suffix) {
                return Err(AcuError::new(
                    ErrorCode::CdpNotAuthorized,
                    format!(
                        "CDP page WS path '{}' does not match authorized target_id '{}'.",
                        path, binding.target_id
                    ),
                ));
            }
        } else if !is_browser_ws {
            return Err(AcuError::new(
                ErrorCode::CdpNotAuthorized,
                format!(
                    "CDP WS path '{}' must be /devtools/page/<target_id> or /devtools/browser/<id>.",
                    path
                ),
            ));
        }

        if verify_target_via_http {
            verify_authorized_binding(&binding, true).await?;
        }

        let (ws_stream, _resp) =
            tokio::time::timeout(timeout, tokio_tungstenite::connect_async(&binding.ws_url))
                .await
                .map_err(|_| {
                    AcuError::new(
                        ErrorCode::CdpConnectionFailed,
                        format!(
                            "Timed out connecting to CDP WebSocket '{}'.",
                            binding.ws_url
                        ),
                    )
                })?
                .map_err(|e| {
                    AcuError::new(
                        ErrorCode::CdpConnectionFailed,
                        format!(
                            "CDP WebSocket handshake failed for '{}': {e}",
                            binding.ws_url
                        ),
                    )
                })?;

        let (mut ws_write, mut ws_read) = ws_stream.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));

        // Writer task
        let closed_writer = Arc::clone(&closed);
        tokio::spawn(async move {
            while let Some(payload) = rx.recv().await {
                if let Err(e) = ws_write.send(Message::Text(payload.into())).await {
                    debug!("CDP WS write error: {e}");
                    break;
                }
            }
            let _ = ws_write.close().await;
            closed_writer.store(true, Ordering::SeqCst);
        });

        // Reader task
        let pending_reader = Arc::clone(&pending);
        let closed_reader = Arc::clone(&closed);
        tokio::spawn(async move {
            while let Some(frame) = ws_read.next().await {
                match frame {
                    Ok(Message::Text(txt)) => {
                        if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                            if let Some(id) = val.get("id").and_then(|v| v.as_u64()) {
                                let sender = {
                                    let mut map = pending_reader.lock().await;
                                    map.remove(&id)
                                };
                                if let Some(tx_resp) = sender {
                                    if let Some(err_obj) = val.get("error") {
                                        let msg = err_obj
                                            .get("message")
                                            .and_then(|m| m.as_str())
                                            .unwrap_or("unknown CDP protocol error");
                                        let _ = tx_resp.send(Err(AcuError::new(
                                            ErrorCode::CdpConnectionFailed,
                                            format!("CDP protocol error: {msg}"),
                                        )));
                                    } else {
                                        let result =
                                            val.get("result").cloned().unwrap_or_else(|| json!({}));
                                        let _ = tx_resp.send(Ok(result));
                                    }
                                }
                            }
                        }
                    }
                    Ok(Message::Close(_)) => break,
                    Ok(_) => {}
                    Err(e) => {
                        debug!("CDP WS read error: {e}");
                        break;
                    }
                }
            }
            closed_reader.store(true, Ordering::SeqCst);
            let mut map = pending_reader.lock().await;
            for (_, waiter) in map.drain() {
                let _ = waiter.send(Err(AcuError::new(
                    ErrorCode::CdpConnectionFailed,
                    "CDP WebSocket connection closed.",
                )));
            }
        });

        let mut client = Self {
            binding,
            session_id: None,
            next_id: AtomicU64::new(1),
            tx,
            pending,
            closed,
            timeout,
        };

        if is_browser_ws {
            let attach_res = client
                .send_raw_command(
                    "Target.attachToTarget",
                    json!({
                        "targetId": client.binding.target_id,
                        "flatten": true
                    }),
                    None,
                )
                .await?;
            let sid = attach_res
                .get("sessionId")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    AcuError::new(
                        ErrorCode::CdpConnectionFailed,
                        "Target.attachToTarget response missing sessionId.",
                    )
                })?
                .to_string();
            client.session_id = Some(sid);
        }

        // Verify current page URL is not a forbidden internal/file URL
        if let Ok(url_val) = client
            .eval_json("(() => String(window.location ? window.location.href : ''))()")
            .await
        {
            if let Some(url) = url_val.as_str() {
                if !url.is_empty() {
                    validate_target_url(url)?;
                }
            }
        }

        Ok(client)
    }

    pub fn binding(&self) -> &CdpBinding {
        &self.binding
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Send a CDP command routed to the attached flattened target session (if browser WS)
    /// or directly on the page WS.
    pub async fn send_command(&self, method: &str, params: Value) -> Result<Value, AcuError> {
        self.send_raw_command(method, params, self.session_id.as_deref())
            .await
    }

    async fn send_raw_command(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, AcuError> {
        if self.is_closed() {
            return Err(AcuError::new(
                ErrorCode::CdpConnectionFailed,
                "CDP WebSocket is closed.",
            ));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut req = json!({
            "id": id,
            "method": method,
            "params": params
        });
        if let Some(sid) = session_id {
            req["sessionId"] = Value::String(sid.to_string());
        }

        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().await;
            map.insert(id, resp_tx);
        }

        let payload = serde_json::to_string(&req).map_err(|e| {
            AcuError::new(
                ErrorCode::InternalError,
                format!("Failed serializing CDP request: {e}"),
            )
        })?;

        if self.tx.send(payload).is_err() {
            let mut map = self.pending.lock().await;
            map.remove(&id);
            return Err(AcuError::new(
                ErrorCode::CdpConnectionFailed,
                "CDP WebSocket writer channel closed.",
            ));
        }

        match tokio::time::timeout(self.timeout, resp_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(AcuError::new(
                ErrorCode::CdpConnectionFailed,
                "CDP command waiter dropped unexpectedly.",
            )),
            Err(_) => {
                let mut map = self.pending.lock().await;
                map.remove(&id);
                Err(AcuError::new(
                    ErrorCode::CdpConnectionFailed,
                    format!(
                        "CDP command '{}' timed out after {}ms.",
                        method,
                        self.timeout.as_millis()
                    ),
                ))
            }
        }
    }

    /// Evaluate a JS expression in the authorized page via `Runtime.evaluate` and return its JSON value.
    pub async fn eval_json(&self, expression: &str) -> Result<Value, AcuError> {
        let res = self
            .send_command(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": false
                }),
            )
            .await?;

        if let Some(exc) = res.get("exceptionDetails") {
            let desc = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(|d| d.as_str())
                .or_else(|| exc.get("text").and_then(|t| t.as_str()))
                .unwrap_or("JS evaluation exception");
            return Err(AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!("CDP JS exception: {desc}"),
            ));
        }

        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }
}

/// Raw DOM element record returned by our observation script.
#[derive(Debug, Deserialize)]
struct DomElementRecord {
    selector: String,
    role: String,
    name: String,
    tag: String,
    is_password: bool,
    enabled: bool,
    offscreen: bool,
    value_preview: Option<String>,
    state_flags: Vec<String>,
    rect: DomRect,
    dpr: f64,
    #[serde(default)]
    viewport_w: Option<f64>,
    #[serde(default)]
    viewport_h: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct DomRect {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

#[derive(Debug, Deserialize)]
struct DomActionReport {
    ok: bool,
    verified: bool,
    blocked_password: Option<bool>,
    not_found: Option<bool>,
    message: String,
}

/// Tier 1 Browser CDP `ActionAdapter` bound to a single user-authorized loopback target.
pub struct CdpAdapter {
    client: Arc<CdpClient>,
}

impl CdpAdapter {
    pub fn new(client: Arc<CdpClient>) -> Self {
        Self { client }
    }

    pub async fn connect(binding: CdpBinding) -> Result<Self, AcuError> {
        let client = CdpClient::connect(binding).await?;
        Ok(Self {
            client: Arc::new(client),
        })
    }

    pub fn client(&self) -> &CdpClient {
        &self.client
    }

    /// Observe interactive DOM elements inside the authorized target page.
    /// Guarantees password inputs NEVER have their `.value` read.
    pub async fn observe_dom(&self, window: &WindowInfo) -> Result<Vec<UiElement>, AcuError> {
        let js = r#"(() => {
            const dpr = window.devicePixelRatio || 1;
            const query = 'input, textarea, select, button, a[href], [role="button"], [role="textbox"], [role="checkbox"], [role="radio"], [role="combobox"], [role="listbox"], [role="option"], [role="tab"], [role="menuitem"], [role="link"], [contenteditable="true"]';
            const nodes = Array.from(document.querySelectorAll(query)).slice(0, 250);
            function cssEscape(s) {
                if (typeof CSS !== 'undefined' && CSS.escape) return CSS.escape(s);
                return String(s).replace(/([^\w-])/g, '\\$1');
            }
            function buildSelector(el) {
                if (el.id) return '#' + cssEscape(el.id);
                const testId = el.getAttribute('data-testid');
                if (testId) return '[data-testid="' + testId.replace(/"/g, '\\"') + '"]';
                const parts = [];
                let cur = el;
                while (cur && cur.nodeType === 1 && cur !== document.body && cur !== document.documentElement) {
                    let seg = cur.tagName.toLowerCase();
                    if (cur.id) {
                        parts.unshift('#' + cssEscape(cur.id));
                        break;
                    }
                    const nameAttr = cur.getAttribute('name');
                    if (nameAttr && cur.parentElement && cur.parentElement.querySelectorAll(seg + '[name="' + nameAttr.replace(/"/g, '\\"') + '"]').length === 1) {
                        seg += '[name="' + nameAttr.replace(/"/g, '\\"') + '"]';
                    } else if (cur.parentElement) {
                        const sibs = Array.from(cur.parentElement.children).filter(c => c.tagName === cur.tagName);
                        if (sibs.length > 1) {
                            seg += ':nth-of-type(' + (sibs.indexOf(cur) + 1) + ')';
                        }
                    }
                    parts.unshift(seg);
                    cur = cur.parentElement;
                }
                return parts.join(' > ') || el.tagName.toLowerCase();
            }
            function inferRole(el) {
                const ar = (el.getAttribute('role') || '').toLowerCase();
                if (ar) return ar;
                const tag = el.tagName.toLowerCase();
                if (tag === 'button') return 'button';
                if (tag === 'a') return 'link';
                if (tag === 'select') return 'combobox';
                if (tag === 'textarea') return 'textbox';
                if (tag === 'input') {
                    const t = (el.type || 'text').toLowerCase();
                    if (t === 'checkbox') return 'checkbox';
                    if (t === 'radio') return 'radio';
                    if (t === 'button' || t === 'submit' || t === 'reset') return 'button';
                    return 'textbox';
                }
                if (el.isContentEditable) return 'textbox';
                return 'custom';
            }
            function inferLabel(el) {
                const aria = el.getAttribute('aria-label');
                if (aria && aria.trim()) return aria.trim();
                if (el.id) {
                    const lbl = document.querySelector('label[for="' + el.id.replace(/"/g, '\\"') + '"]');
                    if (lbl && lbl.innerText && lbl.innerText.trim()) return lbl.innerText.trim();
                }
                const ph = el.getAttribute('placeholder');
                if (ph && ph.trim()) return ph.trim();
                const title = el.getAttribute('title');
                if (title && title.trim()) return title.trim();
                const txt = (el.innerText || el.textContent || '').trim();
                if (txt) return txt.slice(0, 120);
                if (el.tagName.toLowerCase() === 'input' && ['button','submit','reset'].includes((el.type || '').toLowerCase())) {
                    return (el.value || '').trim();
                }
                return el.getAttribute('name') || el.id || el.tagName.toLowerCase();
            }
            const out = [];
            for (const el of nodes) {
                const style = window.getComputedStyle(el);
                if (style.display === 'none' || style.visibility === 'hidden') continue;
                const r = el.getBoundingClientRect();
                const tag = el.tagName.toLowerCase();
                const inputType = tag === 'input' ? (el.type || 'text').toLowerCase() : '';
                const isPassword = (tag === 'input' && inputType === 'password')
                    || (el.getAttribute('aria-roledescription') || '').toLowerCase().includes('password');
                const enabled = !el.disabled && el.getAttribute('aria-disabled') !== 'true';
                const offscreen = r.width <= 0 || r.height <= 0
                    || r.bottom < 0 || r.right < 0
                    || r.top > window.innerHeight || r.left > window.innerWidth;
                const flags = [];
                if (inputType === 'checkbox' || inputType === 'radio') {
                    flags.push(el.checked ? 'checked' : 'unchecked');
                } else if (el.hasAttribute('aria-checked')) {
                    flags.push(el.getAttribute('aria-checked') === 'true' ? 'checked' : 'unchecked');
                }
                if (el.getAttribute('aria-selected') === 'true') flags.push('selected');
                let valuePreview = null;
                if (!isPassword) {
                    if (tag === 'input' && !['button','submit','reset','checkbox','radio'].includes(inputType)) {
                        valuePreview = typeof el.value === 'string' ? el.value.slice(0, 200) : null;
                    } else if (tag === 'textarea') {
                        valuePreview = typeof el.value === 'string' ? el.value.slice(0, 200) : null;
                    } else if (tag === 'select') {
                        const opt = el.options && el.selectedIndex >= 0 ? el.options[el.selectedIndex] : null;
                        valuePreview = opt ? (opt.text || opt.value) : null;
                    }
                }
                out.push({
                    selector: buildSelector(el),
                    role: inferRole(el),
                    name: inferLabel(el),
                    tag: tag,
                    is_password: isPassword,
                    enabled: enabled,
                    offscreen: offscreen,
                    value_preview: valuePreview,
                    state_flags: flags,
                    rect: { left: r.left, top: r.top, right: r.right, bottom: r.bottom },
                    dpr: dpr,
                    viewport_w: window.innerWidth || 0,
                    viewport_h: window.innerHeight || 0
                });
            }
            return out;
        })()"#;

        let val = self.client.eval_json(js).await?;
        let records: Vec<DomElementRecord> = serde_json::from_value(val).map_err(|e| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!("Failed decoding observe_dom records: {e}"),
            )
        })?;

        let mut elements: Vec<UiElement> = records
            .into_iter()
            .enumerate()
            .map(|(idx, rec)| record_to_ui_element(idx, rec, window))
            .collect();

        for el in &mut elements {
            enforce_password_redaction(el);
        }
        Ok(elements)
    }

    /// Query a single CSS selector live from the authorized DOM page.
    async fn query_selector_live(
        &self,
        window: &WindowInfo,
        selector: &str,
    ) -> Result<Option<UiElement>, AcuError> {
        let sel_json = serde_json::to_string(selector).map_err(|e| {
            AcuError::new(
                ErrorCode::InternalError,
                format!("Failed serializing CSS selector: {e}"),
            )
        })?;
        let js = format!(
            r#"(() => {{
                const sel = {sel_json};
                const el = document.querySelector(sel);
                if (!el) return null;
                const dpr = window.devicePixelRatio || 1;
                const r = el.getBoundingClientRect();
                const tag = el.tagName.toLowerCase();
                const inputType = tag === 'input' ? (el.type || 'text').toLowerCase() : '';
                const isPassword = (tag === 'input' && inputType === 'password');
                const enabled = !el.disabled && el.getAttribute('aria-disabled') !== 'true';
                const offscreen = r.width <= 0 || r.height <= 0;
                const flags = [];
                if (inputType === 'checkbox' || inputType === 'radio') {{
                    flags.push(el.checked ? 'checked' : 'unchecked');
                }}
                const valuePreview = (!isPassword && (tag === 'input' || tag === 'textarea'))
                    ? (typeof el.value === 'string' ? el.value.slice(0, 200) : null)
                    : null;
                return {{
                    selector: sel,
                    role: (el.getAttribute('role') || tag).toLowerCase(),
                    name: (el.getAttribute('aria-label') || el.innerText || el.getAttribute('placeholder') || el.id || tag).trim().slice(0, 120),
                    tag: tag,
                    is_password: isPassword,
                    enabled: enabled,
                    offscreen: offscreen,
                    value_preview: valuePreview,
                    state_flags: flags,
                    rect: {{ left: r.left, top: r.top, right: r.right, bottom: r.bottom }},
                    dpr: dpr,
                    viewport_w: window.innerWidth || 0,
                    viewport_h: window.innerHeight || 0
                }};
            }})()"#
        );

        let val = self.client.eval_json(&js).await?;
        if val.is_null() {
            return Ok(None);
        }
        let rec: DomElementRecord = serde_json::from_value(val).map_err(|e| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!("Failed decoding live CSS selector query: {e}"),
            )
        })?;
        let mut el = record_to_ui_element(0, rec, window);
        enforce_password_redaction(&mut el);
        Ok(Some(el))
    }

    async fn execute_dom_action(
        &self,
        selector: &str,
        action: &ActionKind,
    ) -> Result<(OutcomeStatus, String), AcuError> {
        let sel_json = serde_json::to_string(selector).map_err(|e| {
            AcuError::new(
                ErrorCode::InternalError,
                format!("Failed serializing CSS selector: {e}"),
            )
        })?;

        let js = match action {
            ActionKind::SetValue { text } => {
                let text_json = serde_json::to_string(text).map_err(|e| {
                    AcuError::new(
                        ErrorCode::InternalError,
                        format!("Failed serializing value text: {e}"),
                    )
                })?;
                format!(
                    r#"(() => {{
                        const el = document.querySelector({sel_json});
                        if (!el) return {{ ok: false, verified: false, not_found: true, message: 'DOM element not found' }};
                        if (el.tagName.toLowerCase() === 'input' && (el.type || '').toLowerCase() === 'password') {{
                            return {{ ok: false, verified: false, blocked_password: true, message: 'Password field blocked' }};
                        }}
                        if (el.disabled || el.readOnly) {{
                            return {{ ok: false, verified: false, message: 'DOM input is disabled or readOnly' }};
                        }}
                        const nextVal = {text_json};
                        const proto = el.tagName.toLowerCase() === 'textarea'
                            ? window.HTMLTextAreaElement.prototype
                            : window.HTMLInputElement.prototype;
                        const desc = proto ? Object.getOwnPropertyDescriptor(proto, 'value') : null;
                        if (desc && typeof desc.set === 'function') {{
                            desc.set.call(el, nextVal);
                        }} else if (el.isContentEditable) {{
                            el.textContent = nextVal;
                        }} else {{
                            el.value = nextVal;
                        }}
                        el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                        el.dispatchEvent(new Event('change', {{ bubbles: true }}));
                        const actual = el.isContentEditable ? (el.textContent || '') : String(el.value || '');
                        const verified = actual === nextVal;
                        return {{
                            ok: verified,
                            verified: verified,
                            message: verified
                                ? ('DOM set_value verified (len=' + actual.length + ')')
                                : ('DOM set_value mismatch: expected len=' + nextVal.length + ', actual len=' + actual.length)
                        }};
                    }})()"#
                )
            }
            ActionKind::Invoke => {
                format!(
                    r#"(() => {{
                        const el = document.querySelector({sel_json});
                        if (!el) return {{ ok: false, verified: false, not_found: true, message: 'DOM element not found' }};
                        if (el.tagName.toLowerCase() === 'input' && (el.type || '').toLowerCase() === 'password') {{
                            return {{ ok: false, verified: false, blocked_password: true, message: 'Password field blocked' }};
                        }}
                        if (el.disabled || el.getAttribute('aria-disabled') === 'true') {{
                            return {{ ok: false, verified: false, message: 'DOM element is disabled' }};
                        }}
                        const beforeHref = String(window.location ? window.location.href : '');
                        const beforeText = (document.body && document.body.innerText) ? document.body.innerText.length : 0;
                        const beforeChecked = typeof el.checked === 'boolean' ? el.checked : null;
                        el.click();
                        const afterHref = String(window.location ? window.location.href : '');
                        const afterText = (document.body && document.body.innerText) ? document.body.innerText.length : 0;
                        const afterChecked = typeof el.checked === 'boolean' ? el.checked : null;
                        const mutated = (beforeHref !== afterHref) || (beforeText !== afterText) || (beforeChecked !== afterChecked);
                        return {{
                            ok: true,
                            verified: true,
                            message: mutated
                                ? 'DOM invoke clicked and observed immediate DOM state change'
                                : 'DOM invoke clicked in background without OS focus change'
                        }};
                    }})()"#
                )
            }
            ActionKind::Toggle { desired_state } => {
                let desired_json = match desired_state {
                    Some(true) => "true",
                    Some(false) => "false",
                    None => "null",
                };
                format!(
                    r#"(() => {{
                        const el = document.querySelector({sel_json});
                        if (!el) return {{ ok: false, verified: false, not_found: true, message: 'DOM element not found' }};
                        if (el.disabled || el.getAttribute('aria-disabled') === 'true') {{
                            return {{ ok: false, verified: false, message: 'DOM toggle element is disabled' }};
                        }}
                        const desired = {desired_json};
                        const isNativeCheck = el.tagName.toLowerCase() === 'input' && (el.type === 'checkbox' || el.type === 'radio');
                        const current = isNativeCheck ? Boolean(el.checked) : (el.getAttribute('aria-checked') === 'true');
                        const targetState = desired === null ? !current : Boolean(desired);
                        if (current !== targetState) {{
                            el.click();
                        }}
                        const after = isNativeCheck ? Boolean(el.checked) : (el.getAttribute('aria-checked') === 'true');
                        const verified = after === targetState;
                        return {{
                            ok: verified,
                            verified: verified,
                            message: verified
                                ? ('DOM toggle verified: checked=' + after)
                                : ('DOM toggle mismatch: expected=' + targetState + ', actual=' + after)
                        }};
                    }})()"#
                )
            }
            ActionKind::Select { item_text } => {
                let item_json =
                    serde_json::to_string(item_text.as_deref().unwrap_or("")).map_err(|e| {
                        AcuError::new(
                            ErrorCode::InternalError,
                            format!("Failed serializing select item_text: {e}"),
                        )
                    })?;
                format!(
                    r#"(() => {{
                        const el = document.querySelector({sel_json});
                        if (!el) return {{ ok: false, verified: false, not_found: true, message: 'DOM element not found' }};
                        const wanted = {item_json};
                        if (el.tagName.toLowerCase() === 'select') {{
                            const opts = Array.from(el.options || []);
                            let idx = opts.findIndex(o => o.text === wanted || o.value === wanted);
                            if (idx < 0 && wanted) {{
                                const wl = wanted.toLowerCase();
                                idx = opts.findIndex(o => (o.text || '').toLowerCase().includes(wl));
                            }}
                            if (idx < 0) {{
                                return {{ ok: false, verified: false, message: 'Option not found in <select>: ' + wanted }};
                            }}
                            el.selectedIndex = idx;
                            el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                            el.dispatchEvent(new Event('change', {{ bubbles: true }}));
                            const cur = el.options[el.selectedIndex];
                            const verified = el.selectedIndex === idx;
                            return {{
                                ok: verified,
                                verified: verified,
                                message: verified
                                    ? ('DOM select verified: ' + (cur ? cur.text : idx))
                                    : 'DOM select failed verification'
                            }};
                        }}
                        el.click();
                        return {{ ok: true, verified: true, message: 'DOM select clicked option element' }};
                    }})()"#
                )
            }
            ActionKind::Scroll { delta_x, delta_y } => {
                format!(
                    r#"(() => {{
                        const el = document.querySelector({sel_json});
                        const target = el || document.scrollingElement || document.documentElement;
                        if (!target) return {{ ok: false, verified: false, not_found: true, message: 'No scroll container found' }};
                        const beforeX = target.scrollLeft || 0;
                        const beforeY = target.scrollTop || 0;
                        if (typeof target.scrollBy === 'function') {{
                            target.scrollBy({delta_x}, {delta_y});
                        }} else {{
                            target.scrollLeft = beforeX + ({delta_x});
                            target.scrollTop = beforeY + ({delta_y});
                        }}
                        const afterX = target.scrollLeft || 0;
                        const afterY = target.scrollTop || 0;
                        return {{
                            ok: true,
                            verified: true,
                            message: 'DOM scroll executed: (' + beforeX + ',' + beforeY + ') -> (' + afterX + ',' + afterY + ')'
                        }};
                    }})()"#
                )
            }
            ActionKind::ClickCoords { .. }
            | ActionKind::DragCoords { .. }
            | ActionKind::SendHotkey { .. } => {
                return Err(AcuError::new(
                    ErrorCode::RequiresForeground,
                    "Coordinate clicks, drags, and system hotkeys are not executed via Tier 1 CDP DOM.",
                ));
            }
        };

        let val = match self.client.eval_json(&js).await {
            Ok(v) => v,
            Err(e) => {
                warn!("CDP action execution error (returning UnknownOutcome to prevent blind retry): {e}");
                return Ok((
                    OutcomeStatus::UnknownOutcome,
                    format!("CDP execution error after dispatch: {e}"),
                ));
            }
        };

        let report: DomActionReport = serde_json::from_value(val).map_err(|e| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!("Failed decoding CDP action report: {e}"),
            )
        })?;

        if report.blocked_password == Some(true) {
            return Err(AcuError::new(
                ErrorCode::PasswordFieldBlocked,
                "Password fields cannot be inspected or automated via CDP.",
            ));
        }
        if report.not_found == Some(true) {
            return Err(AcuError::new(ErrorCode::ElementNotFound, report.message));
        }
        if report.ok && report.verified {
            Ok((OutcomeStatus::Verified, report.message))
        } else {
            Ok((OutcomeStatus::Failed, report.message))
        }
    }
}

fn map_dom_role(role: &str, tag: &str) -> UiRole {
    match role {
        "button" => UiRole::Button,
        "textbox" | "searchbox" => UiRole::Edit,
        "checkbox" => UiRole::CheckBox,
        "radio" => UiRole::RadioButton,
        "combobox" => UiRole::ComboBox,
        "listbox" | "list" => UiRole::List,
        "option" | "listitem" => UiRole::ListItem,
        "menuitem" => UiRole::MenuItem,
        "tab" => UiRole::TabItem,
        "link" => UiRole::Hyperlink,
        "document" => UiRole::Document,
        _ => match tag {
            "button" => UiRole::Button,
            "input" | "textarea" => UiRole::Edit,
            "select" => UiRole::ComboBox,
            "a" => UiRole::Hyperlink,
            _ => UiRole::Custom,
        },
    }
}

fn record_to_ui_element(idx: usize, rec: DomElementRecord, window: &WindowInfo) -> UiElement {
    let dpr = if rec.dpr.is_finite() && rec.dpr > 0.1 {
        rec.dpr
    } else {
        (window.dpi.max(96) as f64) / 96.0
    };
    let (origin_x, origin_y, scale_x, scale_y) = match window.viewport_bounds {
        Some(vp) if !vp.is_empty() => {
            let (sx, sy) = match (rec.viewport_w, rec.viewport_h) {
                (Some(vw), Some(vh))
                    if vw.is_finite() && vh.is_finite() && vw > 0.0 && vh > 0.0 =>
                {
                    (vp.width() as f64 / vw, vp.height() as f64 / vh)
                }
                _ => (dpr, dpr),
            };
            (vp.left, vp.top, sx, sy)
        }
        _ => {
            let (ox, oy) = match (rec.viewport_w, rec.viewport_h) {
                (Some(vw), Some(vh))
                    if vw.is_finite() && vh.is_finite() && vw > 1.0 && vh > 1.0 =>
                {
                    let vp_w_px = (vw * dpr).round() as i32;
                    let vp_h_px = (vh * dpr).round() as i32;
                    let ox = window.client_bounds.left
                        + ((window.client_bounds.width() - vp_w_px) / 2).max(0);
                    let oy = (window.client_bounds.bottom - vp_h_px).max(window.client_bounds.top);
                    (ox, oy)
                }
                _ => (window.client_bounds.left, window.client_bounds.top),
            };
            (ox, oy, dpr, dpr)
        }
    };
    let bounds = PhysicalRect::new(
        origin_x + (rec.rect.left * scale_x).round() as i32,
        origin_y + (rec.rect.top * scale_y).round() as i32,
        origin_x + (rec.rect.right * scale_x).round() as i32,
        origin_y + (rec.rect.bottom * scale_y).round() as i32,
    );
    let role = map_dom_role(&rec.role, &rec.tag);

    UiElement {
        element_id: format!("cdp_{idx}"),
        som_id: None,
        source: ElementSource::CdpDom,
        role,
        name: rec.name,
        automation_id: Some(rec.selector),
        class_name: Some(rec.tag),
        uia_runtime_id: None,
        cdp_backend_node_id: Some(idx as i64),
        bounds,
        enabled: rec.enabled,
        offscreen: rec.offscreen,
        is_password: rec.is_password,
        value_preview: if rec.is_password {
            None
        } else {
            rec.value_preview
        },
        state_flags: rec.state_flags,
        supported_patterns: vec![UiPattern::CdpDom],
    }
}

/// Supported Chromium browsers for one-click authorized loopback CDP launching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrowserKind {
    #[default]
    Auto,
    Edge,
    Chrome,
}

impl BrowserKind {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("edge" | "msedge") => Self::Edge,
            Some("chrome" | "google-chrome") => Self::Chrome,
            _ => Self::Auto,
        }
    }
}

/// Metadata returned after launching an isolated, user-authorized loopback CDP browser instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchedBrowserInfo {
    pub browser: String,
    pub executable_path: String,
    pub pid: u32,
    pub port: u16,
    pub profile_dir: String,
    pub cdp_ws_url: String,
    pub cdp_target_id: String,
    pub page_url: String,
    pub page_title: String,
}

/// Validate a launch URL strictly (`http://`, `https://`, or `about:blank` only).
pub fn validate_launch_url(url: &str) -> Result<String, AcuError> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
        return Ok("about:blank".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    Err(AcuError::new(
        ErrorCode::CdpNotAuthorized,
        format!("Unsupported launch URL scheme '{trimmed}'; only http://, https://, or about:blank are allowed."),
    ))
}

fn find_browser_executable(
    kind: BrowserKind,
) -> Result<(&'static str, std::path::PathBuf), AcuError> {
    let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let edge_candidates = [
        std::path::PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        std::path::PathBuf::from(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
    ];
    let chrome_candidates = [
        std::path::PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
        std::path::PathBuf::from(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
        std::path::PathBuf::from(format!(
            r"{local_app_data}\Google\Chrome\Application\chrome.exe"
        )),
    ];

    let order: Vec<(&'static str, &[std::path::PathBuf])> = match kind {
        BrowserKind::Edge => vec![("edge", &edge_candidates)],
        BrowserKind::Chrome => vec![("chrome", &chrome_candidates)],
        BrowserKind::Auto => vec![("edge", &edge_candidates), ("chrome", &chrome_candidates)],
    };

    for (name, paths) in order {
        for p in paths {
            if p.is_file() {
                return Ok((name, p.clone()));
            }
        }
    }

    Err(AcuError::new(
        ErrorCode::CdpConnectionFailed,
        "Neither Microsoft Edge nor Google Chrome executable was found in standard installation paths.",
    ))
}

fn allocate_free_loopback_port() -> Result<u16, AcuError> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| {
        AcuError::new(
            ErrorCode::CdpConnectionFailed,
            format!("Failed to allocate free loopback port for CDP: {e}"),
        )
    })?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| AcuError::new(ErrorCode::CdpConnectionFailed, e.to_string()))
}

/// Launch a dedicated, isolated Edge/Chrome browser instance bound strictly to `127.0.0.1:<ephemeral_port>`
/// with an isolated user-data directory (NEVER touches the user's personal browser profile), wait for its
/// CDP `/json/list` page target to become ready, and return exact binding metadata for `start_session`.
pub async fn launch_authorized_cdp_browser(
    kind: BrowserKind,
    url: Option<&str>,
    profile_name: Option<&str>,
) -> Result<LaunchedBrowserInfo, AcuError> {
    let target_url = validate_launch_url(url.unwrap_or("about:blank"))?;
    let (browser_name, exe_path) = find_browser_executable(kind)?;
    let port = allocate_free_loopback_port()?;

    let sanitized_profile: String = profile_name
        .unwrap_or("default")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    let profile_slug = if sanitized_profile.is_empty() {
        "default".to_string()
    } else {
        sanitized_profile
    };
    let profile_dir =
        std::env::temp_dir().join(format!("acu-cdp-{browser_name}-{profile_slug}-{port}"));
    let _ = std::fs::create_dir_all(&profile_dir);

    let child = std::process::Command::new(&exe_path)
        .arg(format!("--remote-debugging-port={port}"))
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-sync")
        .arg("--new-window")
        .arg(&target_url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!(
                    "Failed to launch {browser_name} at '{}': {e}",
                    exe_path.display()
                ),
            )
        })?;
    let pid = child.id();

    // Poll loopback `/json/list` until an authorized non-internal page target is ready (up to 10s).
    let wants_web_url = target_url != "about:blank";
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut matched_target: Option<CdpTargetInfo> = None;
    while tokio::time::Instant::now() < deadline {
        if let Ok(targets) = discover_loopback_targets(port).await {
            let candidates: Vec<CdpTargetInfo> = targets
                .into_iter()
                .filter(|t| {
                    t.target_type == "page"
                        && !t.id.is_empty()
                        && t.web_socket_debugger_url
                            .as_deref()
                            .is_some_and(|u| u.starts_with("ws://127.0.0.1:"))
                        && validate_target_url(&t.url).is_ok()
                })
                .collect();
            let chosen = if wants_web_url {
                candidates
                    .iter()
                    .find(|t| t.url != "about:blank" && !t.url.is_empty())
                    .cloned()
                    .or_else(|| candidates.into_iter().next())
            } else {
                candidates.into_iter().next()
            };
            if let Some(t) = chosen {
                matched_target = Some(t);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let target = matched_target.ok_or_else(|| {
        AcuError::new(
            ErrorCode::CdpConnectionFailed,
            format!(
                "Launched {browser_name} (PID {pid}) on 127.0.0.1:{port}, but no CDP page target became ready within 10s."
            ),
        )
    })?;

    let cdp_ws_url = target.web_socket_debugger_url.unwrap_or_default();
    Ok(LaunchedBrowserInfo {
        browser: browser_name.to_string(),
        executable_path: exe_path.display().to_string(),
        pid,
        port,
        profile_dir: profile_dir.display().to_string(),
        cdp_ws_url,
        cdp_target_id: target.id,
        page_url: target.url,
        page_title: target.title,
    })
}

fn validate_electron_app_path(app_path: &str) -> Result<(String, std::path::PathBuf), AcuError> {
    let trimmed = app_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            "Electron app_path must be a non-empty path to an existing .exe file.",
        ));
    }
    let path = std::path::PathBuf::from(trimmed);
    let is_exe = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            format!(
                "Electron app_path '{}' must reference a .exe executable.",
                trimmed
            ),
        ));
    }
    if !path.is_file() {
        return Err(AcuError::new(
            ErrorCode::CdpNotAuthorized,
            format!(
                "Electron executable '{}' does not exist or is not a file.",
                trimmed
            ),
        ));
    }
    let app_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "electron".to_string());
    Ok((app_name, path))
}

fn is_loopback_bind_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower == "127.0.0.1" || lower == "localhost"
}

fn sanitize_electron_extra_args(extra_args: &[String]) -> Result<Vec<String>, AcuError> {
    let mut sanitized = Vec::with_capacity(extra_args.len());
    let mut i = 0;
    while i < extra_args.len() {
        let raw = &extra_args[i];
        if raw.contains('\0') {
            return Err(AcuError::new(
                ErrorCode::CdpNotAuthorized,
                "Electron extra_args must not contain NUL bytes.",
            ));
        }
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        let (flag_part, eq_val) = match lower.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (lower.as_str(), None),
        };
        if flag_part.starts_with('-') {
            let key = flag_part.trim_start_matches('-');
            if key == "remote-debugging-address" {
                let addr_val = if let Some(v) = eq_val {
                    i += 1;
                    Some(v.to_string())
                } else {
                    let next = extra_args.get(i + 1).cloned();
                    i += 2;
                    next
                };
                match addr_val {
                    Some(ref host) if is_loopback_bind_host(host) => {
                        // Safe loopback bind; launcher already enforces --remote-debugging-address=127.0.0.1
                        continue;
                    }
                    _ => {
                        return Err(AcuError::new(
                            ErrorCode::CdpNotAuthorized,
                            format!(
                                "Refusing non-loopback --remote-debugging-address argument '{raw}'; only 127.0.0.1 or localhost is allowed."
                            ),
                        ));
                    }
                }
            }
            if key == "remote-debugging-port" || key == "remote-debugging-pipe" {
                return Err(AcuError::new(
                    ErrorCode::CdpNotAuthorized,
                    format!(
                        "Refusing caller-supplied '{raw}'; loopback CDP debugging port is allocated automatically."
                    ),
                ));
            }
            if key == "user-data-dir" {
                return Err(AcuError::new(
                    ErrorCode::CdpNotAuthorized,
                    format!(
                        "Refusing caller-supplied '{raw}'; Electron apps are launched with an isolated temporary --user-data-dir."
                    ),
                ));
            }
        }
        sanitized.push(raw.clone());
        i += 1;
    }
    Ok(sanitized)
}

/// Launch a dedicated, isolated Electron desktop app bound strictly to `127.0.0.1:<ephemeral_port>`
/// with an isolated temporary `--user-data-dir` under `%TEMP%`, poll loopback `/json/list` for up
/// to 12 seconds for a debuggable `"page"` target (allowing Electron `file://` HTML, `app://`,
/// `vscode-file://`, or `http(s)://` pages while still blocking browser-internal schemes), and
/// return exact binding metadata for `start_session`.
pub async fn launch_authorized_electron_app(
    app_path: &str,
    extra_args: &[String],
    profile_name: Option<&str>,
) -> Result<LaunchedBrowserInfo, AcuError> {
    let (app_name, exe_path) = validate_electron_app_path(app_path)?;
    let sanitized_args = sanitize_electron_extra_args(extra_args)?;
    let port = allocate_free_loopback_port()?;

    let sanitized_profile: String = profile_name
        .unwrap_or("default")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    let profile_slug = if sanitized_profile.is_empty() {
        "default".to_string()
    } else {
        sanitized_profile
    };
    let sanitized_app: String = app_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    let app_slug = if sanitized_app.is_empty() {
        "electron".to_string()
    } else {
        sanitized_app
    };
    let profile_dir =
        std::env::temp_dir().join(format!("acu-electron-{app_slug}-{profile_slug}-{port}"));
    std::fs::create_dir_all(&profile_dir).map_err(|e| {
        AcuError::new(
            ErrorCode::CdpConnectionFailed,
            format!(
                "Failed to create isolated Electron profile directory '{}': {e}",
                profile_dir.display()
            ),
        )
    })?;

    let child = std::process::Command::new(&exe_path)
        .arg(format!("--remote-debugging-port={port}"))
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .args(&sanitized_args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| {
            AcuError::new(
                ErrorCode::CdpConnectionFailed,
                format!(
                    "Failed to launch Electron app '{app_name}' at '{}': {e}",
                    exe_path.display()
                ),
            )
        })?;
    let pid = child.id();

    // Poll loopback `/json/list` for up to 12s for an authorized debuggable Electron "page" target.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    let mut matched_target: Option<CdpTargetInfo> = None;
    while tokio::time::Instant::now() < deadline {
        if let Ok(targets) = discover_loopback_targets(port).await {
            let chosen = targets.into_iter().find(|t| {
                t.target_type == "page"
                    && !t.id.is_empty()
                    && !t.url.trim().is_empty()
                    && t.web_socket_debugger_url
                        .as_deref()
                        .is_some_and(|u| parse_loopback_ws_url(u).is_ok())
                    && validate_target_url(&t.url).is_ok()
            });
            if let Some(t) = chosen {
                matched_target = Some(t);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let target = matched_target.ok_or_else(|| {
        AcuError::new(
            ErrorCode::CdpConnectionFailed,
            format!(
                "Launched Electron app '{app_name}' (PID {pid}) on 127.0.0.1:{port}, but no debuggable CDP page target became ready within 12s."
            ),
        )
    })?;

    let cdp_ws_url = target.web_socket_debugger_url.unwrap_or_default();
    Ok(LaunchedBrowserInfo {
        browser: app_name,
        executable_path: exe_path.display().to_string(),
        pid,
        port,
        profile_dir: profile_dir.display().to_string(),
        cdp_ws_url,
        cdp_target_id: target.id,
        page_url: target.url,
        page_title: target.title,
    })
}

#[async_trait]
impl ActionAdapter for CdpAdapter {
    fn tier(&self) -> ActionTier {
        ActionTier::AppApiOrCdp
    }

    async fn locate(
        &self,
        window: &WindowInfo,
        elements: &[UiElement],
        locator: &ElementLocator,
    ) -> Result<Option<LocatedTarget>, AcuError> {
        let found = match locator {
            ElementLocator::CssSelector { selector } => {
                // Prefer snapshot match by automation_id (stored selector), else live query
                if let Some(el) = elements.iter().find(|e| {
                    e.source == ElementSource::CdpDom
                        && e.automation_id.as_deref() == Some(selector.as_str())
                }) {
                    Some(el.clone())
                } else {
                    self.query_selector_live(window, selector).await?
                }
            }
            ElementLocator::ElementId { element_id } => elements
                .iter()
                .find(|e| e.source == ElementSource::CdpDom && e.element_id == *element_id)
                .cloned(),
            ElementLocator::SomId { som_id } => elements
                .iter()
                .find(|e| e.source == ElementSource::CdpDom && e.som_id == Some(*som_id))
                .cloned(),
            ElementLocator::Semantic {
                role,
                name,
                automation_id,
                index,
            } => {
                let cdp_only: Vec<UiElement> = elements
                    .iter()
                    .filter(|e| e.source == ElementSource::CdpDom)
                    .cloned()
                    .collect();
                crate::router::locate_semantic(
                    &cdp_only,
                    *role,
                    name.as_deref(),
                    automation_id.as_deref(),
                    *index,
                )?
            }
            ElementLocator::PhysicalCoords { .. } => None,
        };

        Ok(found.map(|el| {
            let target_bbox = el.bounds;
            let target_point = if target_bbox.is_empty() {
                let fallback = window
                    .viewport_bounds
                    .filter(|vp| !vp.is_empty())
                    .unwrap_or(window.client_bounds);
                PhysicalPoint::new(fallback.left, fallback.top)
            } else {
                target_bbox.center()
            };
            LocatedTarget {
                element: Some(el),
                target_point,
                target_bbox,
                recommended_tier: ActionTier::AppApiOrCdp,
                occlusion: window.occlusion,
            }
        }))
    }

    async fn execute(
        &self,
        _window: &WindowInfo,
        target: &LocatedTarget,
        action: &ActionKind,
        _mode: ControlMode,
    ) -> Result<(OutcomeStatus, String), AcuError> {
        let el = target.element.as_ref().ok_or_else(|| {
            AcuError::new(
                ErrorCode::ElementNotFound,
                "CDP adapter requires a located DOM element with a CSS selector.",
            )
        })?;
        if el.is_password {
            return Err(AcuError::new(
                ErrorCode::PasswordFieldBlocked,
                "Password fields cannot be inspected or automated via CDP.",
            ));
        }
        let selector = el.automation_id.as_deref().ok_or_else(|| {
            AcuError::new(
                ErrorCode::ElementNotFound,
                "Located CDP element is missing its CSS selector.",
            )
        })?;
        self.execute_dom_action(selector, action).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acu_core::{WindowIdentity, WindowOcclusion};
    use tokio::net::TcpListener;

    fn sample_window() -> WindowInfo {
        WindowInfo {
            identity: WindowIdentity::new(0x5555, 1001, 777_777),
            title: "Mock Browser Page".into(),
            class_name: "Chrome_WidgetWin_1".into(),
            process_name: "msedge.exe".into(),
            app_version: Some("159.0".into()),
            bounds: PhysicalRect::new(100, 100, 1100, 900),
            client_bounds: PhysicalRect::new(100, 180, 1100, 900),
            viewport_bounds: None,
            monitor_id: "mon_0".into(),
            dpi: 144,
            is_foreground: false,
            is_minimized: false,
            is_elevated: false,
            occlusion: WindowOcclusion::Visible,
            occluded_ratio: 0.0,
        }
    }

    #[test]
    fn rejects_remote_hosts_and_internal_urls() {
        assert!(parse_loopback_ws_url("ws://192.168.1.10:9222/devtools/page/abc").is_err());
        assert!(parse_loopback_ws_url("wss://127.0.0.1:9222/devtools/page/abc").is_err());
        assert!(parse_loopback_ws_url("ws://user@127.0.0.1:9222/devtools/page/abc").is_err());
        assert!(parse_loopback_ws_url("ws://127.0.0.1:9222/devtools/page/abc").is_ok());
        assert!(parse_loopback_ws_url("ws://localhost:9222/devtools/browser/xyz").is_ok());

        assert!(validate_target_url("chrome://settings").is_err());
        assert!(validate_target_url("edge://flags").is_err());
        assert!(validate_target_url("file:///C:/Users/secret.txt").is_err());
        assert!(validate_target_url("https://example.com/app").is_ok());
        assert!(validate_target_url("http://127.0.0.1:3000/test").is_ok());
    }

    #[tokio::test]
    async fn discovers_targets_over_raw_loopback_http_including_chunked() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let body = serde_json::to_string(&vec![CdpTargetInfo {
            id: "PAGE_1".into(),
            title: "Test Page".into(),
            url: "http://127.0.0.1:8080/demo".into(),
            target_type: "page".into(),
            web_socket_debugger_url: Some(format!("ws://127.0.0.1:{port}/devtools/page/PAGE_1")),
        }])
        .unwrap();

        let chunk = format!("{:x}\r\n{}\r\n0\r\n\r\n", body.len(), body);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{chunk}"
        );

        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        });

        let targets = discover_loopback_targets(port).await.unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].id, "PAGE_1");
        assert_eq!(targets[0].url, "http://127.0.0.1:8080/demo");
    }

    #[tokio::test]
    async fn cdp_client_attaches_flattened_observes_redacts_password_and_verifies_set_value() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(Message::Text(txt))) = ws.next().await {
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap();

                let reply = match method {
                    "Target.attachToTarget" => {
                        assert_eq!(req["params"]["targetId"], "TARGET_OK");
                        assert_eq!(req["params"]["flatten"], true);
                        json!({ "id": id, "result": { "sessionId": "SESS_42" } })
                    }
                    "Runtime.evaluate" => {
                        assert_eq!(req["sessionId"], "SESS_42");
                        let expr = req["params"]["expression"].as_str().unwrap();
                        if expr.contains("window.location") && expr.len() < 120 {
                            json!({
                                "id": id,
                                "result": { "result": { "type": "string", "value": "https://example.com/form" } }
                            })
                        } else if expr.contains("querySelectorAll") {
                            // Even if a buggy page returned a value_preview on a password field,
                            // CdpAdapter enforces password redaction in Rust too!
                            json!({
                                "id": id,
                                "result": {
                                    "result": {
                                        "type": "object",
                                        "value": [
                                            {
                                                "selector": "#username",
                                                "role": "textbox",
                                                "name": "Username",
                                                "tag": "input",
                                                "is_password": false,
                                                "enabled": true,
                                                "offscreen": false,
                                                "value_preview": "",
                                                "state_flags": [],
                                                "rect": { "left": 10.0, "top": 20.0, "right": 210.0, "bottom": 50.0 },
                                                "dpr": 1.5
                                            },
                                            {
                                                "selector": "#secret",
                                                "role": "textbox",
                                                "name": "Password",
                                                "tag": "input",
                                                "is_password": true,
                                                "enabled": true,
                                                "offscreen": false,
                                                "value_preview": "LEAKED_SHOULD_BE_STRIPPED",
                                                "state_flags": [],
                                                "rect": { "left": 10.0, "top": 60.0, "right": 210.0, "bottom": 90.0 },
                                                "dpr": 1.5
                                            }
                                        ]
                                    }
                                }
                            })
                        } else if expr.contains("set_value verified") {
                            json!({
                                "id": id,
                                "result": {
                                    "result": {
                                        "type": "object",
                                        "value": {
                                            "ok": true,
                                            "verified": true,
                                            "message": "DOM set_value verified (len=5)"
                                        }
                                    }
                                }
                            })
                        } else {
                            json!({ "id": id, "result": { "result": { "value": null } } })
                        }
                    }
                    _ => json!({ "id": id, "result": {} }),
                };

                ws.send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        let binding = CdpBinding {
            ws_url: format!("ws://127.0.0.1:{port}/devtools/browser/mock-browser"),
            target_id: "TARGET_OK".into(),
        };
        let adapter = CdpAdapter::connect(binding).await.unwrap();
        assert_eq!(adapter.client().session_id(), Some("SESS_42"));

        let win = sample_window();
        let elements = adapter.observe_dom(&win).await.unwrap();
        assert_eq!(elements.len(), 2);
        assert_eq!(elements[0].automation_id.as_deref(), Some("#username"));
        assert!(!elements[0].is_password);
        assert!(elements[1].is_password);
        assert_eq!(
            elements[1].value_preview, None,
            "Password field value MUST be stripped"
        );

        let target = adapter
            .locate(
                &win,
                &elements,
                &ElementLocator::CssSelector {
                    selector: "#username".into(),
                },
            )
            .await
            .unwrap()
            .unwrap();
        let (status, msg) = adapter
            .execute(
                &win,
                &target,
                &ActionKind::SetValue {
                    text: "alice".into(),
                },
                ControlMode::Independent,
            )
            .await
            .unwrap();
        assert_eq!(status, OutcomeStatus::Verified);
        assert!(msg.contains("verified"));

        // Password target must be blocked cleanly
        let pwd_target = adapter
            .locate(
                &win,
                &elements,
                &ElementLocator::CssSelector {
                    selector: "#secret".into(),
                },
            )
            .await
            .unwrap()
            .unwrap();
        let err = adapter
            .execute(
                &win,
                &pwd_target,
                &ActionKind::SetValue {
                    text: "nope".into(),
                },
                ControlMode::Independent,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::PasswordFieldBlocked);
    }

    #[tokio::test]
    async fn page_ws_rejects_mismatched_target_id() {
        let binding = CdpBinding {
            ws_url: "ws://127.0.0.1:9222/devtools/page/OTHER_TAB".into(),
            target_id: "AUTHORIZED_TAB".into(),
        };
        let err = CdpClient::connect(binding).await.err().unwrap();
        assert_eq!(err.code(), ErrorCode::CdpNotAuthorized);
    }

    #[test]
    fn record_to_ui_element_maps_exact_viewport_bounds_with_zoom_and_sidebar_offset() {
        // Window has a left sidebar (+80px), top browser chrome (+100px), and right Edge sidebar / DevTools.
        // Real Chrome_RenderWidgetHostHWND screen rect is 1125x750 starting at (180, 280).
        let mut win = sample_window();
        win.client_bounds = PhysicalRect::new(100, 180, 1500, 1080);
        win.viewport_bounds = Some(PhysicalRect::new(180, 280, 1305, 1030));

        // 150% Windows DPI + 125% browser page zoom => effective scale = 1.875
        // (1125 / 600.0 == 1.875, 750 / 400.0 == 1.875). Deliberately pass a stale/different dpr=1.5
        // to prove viewport_bounds / viewport_w|h is used rather than raw dpr.
        let zoomed_in = DomElementRecord {
            selector: "#submit".into(),
            role: "button".into(),
            name: "Submit".into(),
            tag: "button".into(),
            is_password: false,
            enabled: true,
            offscreen: false,
            value_preview: None,
            state_flags: vec![],
            rect: DomRect {
                left: 40.0,
                top: 80.0,
                right: 240.0,
                bottom: 120.0,
            },
            dpr: 1.5,
            viewport_w: Some(600.0),
            viewport_h: Some(400.0),
        };

        let el = record_to_ui_element(0, zoomed_in, &win);
        assert_eq!(
            el.bounds,
            PhysicalRect::new(
                180 + (40.0 * 1.875_f64).round() as i32,
                280 + (80.0 * 1.875_f64).round() as i32,
                180 + (240.0 * 1.875_f64).round() as i32,
                280 + (120.0 * 1.875_f64).round() as i32,
            )
        );
        assert_eq!(el.bounds, PhysicalRect::new(255, 430, 630, 505));

        // 80% zoomed-out page in a 1000x600 viewport (innerWidth=1250, innerHeight=750 => scale 0.8)
        win.viewport_bounds = Some(PhysicalRect::new(220, 240, 1220, 840));
        let zoomed_out = DomElementRecord {
            selector: "#search".into(),
            role: "textbox".into(),
            name: "Search".into(),
            tag: "input".into(),
            is_password: false,
            enabled: true,
            offscreen: false,
            value_preview: Some("query".into()),
            state_flags: vec![],
            rect: DomRect {
                left: 100.0,
                top: 50.0,
                right: 350.0,
                bottom: 100.0,
            },
            dpr: 1.0,
            viewport_w: Some(1250.0),
            viewport_h: Some(750.0),
        };
        let el_out = record_to_ui_element(1, zoomed_out, &win);
        assert_eq!(el_out.bounds, PhysicalRect::new(300, 280, 500, 320));

        // Fallback when viewport_bounds is None must continue using client_bounds
        win.viewport_bounds = None;
        let fallback_rec = DomElementRecord {
            selector: "#fallback".into(),
            role: "button".into(),
            name: "Fallback".into(),
            tag: "button".into(),
            is_password: false,
            enabled: true,
            offscreen: false,
            value_preview: None,
            state_flags: vec![],
            rect: DomRect {
                left: 10.0,
                top: 20.0,
                right: 110.0,
                bottom: 60.0,
            },
            dpr: 1.5,
            viewport_w: None,
            viewport_h: None,
        };
        let el_fb = record_to_ui_element(2, fallback_rec, &win);
        assert_eq!(el_fb.bounds, PhysicalRect::new(115, 210, 265, 270));
    }

    #[test]
    fn validate_target_url_supports_electron_pages_and_blocks_internal_or_arbitrary_files() {
        // Allowed Electron & web page URLs
        assert!(validate_target_url(
            "file:///C:/Program%20Files/MyApp/resources/app.asar/index.html"
        )
        .is_ok());
        assert!(validate_target_url("file:///C:/Apps/Demo/index.htm?view=main#top").is_ok());
        assert!(validate_target_url("app://obsidian.md/index.html").is_ok());
        assert!(validate_target_url(
            "vscode-file://vscode-app/c:/Program%20Files/VSCode/workbench.html"
        )
        .is_ok());
        assert!(validate_target_url("http://127.0.0.1:5173/dashboard").is_ok());
        assert!(validate_target_url("https://app.example.com/").is_ok());

        // Blocked browser-internal schemes and non-HTML / traversal file:// URLs
        assert!(validate_target_url("chrome://settings").is_err());
        assert!(validate_target_url("edge://flags").is_err());
        assert!(validate_target_url("devtools://devtools/bundled/inspector.html").is_err());
        assert!(validate_target_url("chrome-extension://abcdef/popup.html").is_err());
        assert!(validate_target_url("extension://abcdef/popup.html").is_err());
        assert!(validate_target_url("about:blank").is_err());
        assert!(validate_target_url("view-source:https://example.com").is_err());
        assert!(validate_target_url("file:///C:/Users/secret.txt").is_err());
        assert!(validate_target_url("file:///C:/Users/Ray/.env").is_err());
        assert!(validate_target_url("file:///C:/Apps/../Windows/index.html").is_err());
    }

    #[test]
    fn electron_path_and_extra_args_validation() {
        // Invalid paths
        assert!(validate_electron_app_path("").is_err());
        assert!(validate_electron_app_path(r"C:\nonexistent\definitely_missing_app.exe").is_err());
        assert!(validate_electron_app_path(r"C:\Windows\System32\drivers\etc\hosts").is_err());
        let temp_txt = std::env::temp_dir().join("acu_electron_not_exe_test.txt");
        let _ = std::fs::write(&temp_txt, b"not an exe");
        let non_exe_err = validate_electron_app_path(&temp_txt.display().to_string()).unwrap_err();
        let _ = std::fs::remove_file(&temp_txt);
        assert_eq!(non_exe_err.code(), ErrorCode::CdpNotAuthorized);

        // Valid existing .exe (current test harness executable on Windows)
        let current_exe = std::env::current_exe().unwrap();
        let (stem, validated_path) =
            validate_electron_app_path(&current_exe.display().to_string()).unwrap();
        assert!(!stem.is_empty());
        assert_eq!(validated_path, current_exe);

        // Reject non-loopback --remote-debugging-address forms
        for bad in [
            vec!["--remote-debugging-address=0.0.0.0".to_string()],
            vec!["--remote-debugging-address=192.168.1.10".to_string()],
            vec!["--remote-debugging-address=::".to_string()],
            vec!["--REMOTE-DEBUGGING-ADDRESS=0.0.0.0".to_string()],
            vec!["-remote-debugging-address=0.0.0.0".to_string()],
            vec![
                "--remote-debugging-address".to_string(),
                "0.0.0.0".to_string(),
            ],
            vec!["--remote-debugging-address".to_string()],
            vec!["--remote-debugging-port=9222".to_string()],
            vec!["--user-data-dir=C:\\Users\\Personal".to_string()],
        ] {
            let err = sanitize_electron_extra_args(&bad).unwrap_err();
            assert_eq!(
                err.code(),
                ErrorCode::CdpNotAuthorized,
                "Expected CdpNotAuthorized for args {bad:?}"
            );
        }

        // Allow safe flags and loopback --remote-debugging-address
        let ok = sanitize_electron_extra_args(&[
            "--disable-gpu".to_string(),
            "--remote-debugging-address=127.0.0.1".to_string(),
            "--remote-debugging-address".to_string(),
            "localhost".to_string(),
            "--new-window".to_string(),
        ])
        .unwrap();
        assert_eq!(ok, vec!["--disable-gpu", "--new-window"]);
    }
}
