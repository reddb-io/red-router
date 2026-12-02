//! The management MCP server (legacy `open-sse/mcp-server/httpTransport.ts`
//! with the MCP SDK's `WebStandardStreamableHTTPServerTransport` and
//! `McpServer`, the `/api/mcp/stream` and `/api/mcp/sse` routes and the
//! compression tools of `tools/compressionTools.ts`).
//!
//! Both routes take management credentials (the instance admin, or a client
//! key with the `manage` or `admin` scope), then need `mcp_enabled`
//! (503 otherwise) and the matching `mcp_transport` (400 otherwise).
//! `/api/mcp/stream` keeps a session per `initialize` (`mcp-session-id`,
//! closed after five idle minutes or by `DELETE`); `/api/mcp/sse` keeps one
//! session that each `initialize` replaces. Opening either mode closes the
//! other's sessions, as the legacy transport does. A `POST` answers its
//! requests as `text/event-stream` messages (`no-transform`), notifications
//! alone with 202; a `GET` holds the session's one server stream open.
//!
//! The served tools are the CCR store tools (`omniroute_ccr_*`) over the
//! compression engine's store, scoped to the calling client key (or, for
//! the instance admin, to the MCP session, as the legacy caller id falls
//! back to the session). The other legacy tools are refused by name until
//! their features are ported. Deliberate differences: no prompts or
//! resources, argument validation answers one generic message instead of
//! the zod issue list, result JSON has sorted keys, scopes are not enforced
//! per tool (the legacy enforcement is opt-in), tool calls are not audited
//! yet, and the stdio transport is not served.

use super::*;
use axum::body::{Body, Bytes};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::watch;

/// The MCP SDK's supported protocol versions, latest first.
const PROTOCOL_VERSIONS: [&str; 5] = [
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];
const SESSION_IDLE_MS: i64 = 5 * 60 * 1000;
/// The legacy request body ceiling (`maxBodySizeMb`, 10 MB by default).
const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;
const SESSION_HEADER: &str = "mcp-session-id";

/// The legacy tools not served yet, refused by name.
const UNPORTED_TOOLS: [&str; 33] = [
    "omniroute_get_health",
    "omniroute_list_combos",
    "omniroute_get_combo_metrics",
    "omniroute_switch_combo",
    "omniroute_check_quota",
    "omniroute_route_request",
    "omniroute_cost_report",
    "omniroute_list_models_catalog",
    "omniroute_simulate_route",
    "omniroute_set_budget_guard",
    "omniroute_set_routing_strategy",
    "omniroute_set_resilience_profile",
    "omniroute_test_combo",
    "omniroute_get_provider_metrics",
    "omniroute_best_combo_for_task",
    "omniroute_explain_route",
    "omniroute_get_session_snapshot",
    "omniroute_db_health_check",
    "omniroute_sync_pricing",
    "omniroute_cache_stats",
    "omniroute_cache_flush",
    "omniroute_web_search",
    "omniroute_web_fetch",
    "omniroute_compression_status",
    "omniroute_compression_configure",
    "omniroute_set_compression_engine",
    "omniroute_list_compression_combos",
    "omniroute_compression_combo_stats",
    "omniroute_rtk_discover",
    "omniroute_rtk_learn",
    "omniroute_memory_search",
    "omniroute_memory_add",
    "omniroute_memory_clear",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Stream,
    Sse,
}

impl Mode {
    fn transport(self) -> &'static str {
        match self {
            Self::Stream => "streamable-http",
            Self::Sse => "sse",
        }
    }
}

struct Session {
    id: String,
    initialized: bool,
    last_activity: i64,
    stream_open: Arc<AtomicBool>,
    closed: watch::Sender<bool>,
}

impl Session {
    fn new(now: i64) -> Option<Self> {
        Some(Self {
            id: random_uuid_v4().ok()?,
            initialized: false,
            last_activity: now,
            stream_open: Arc::new(AtomicBool::new(false)),
            closed: watch::channel(false).0,
        })
    }

    fn close(&self) {
        self.closed.send_replace(true);
    }
}

#[derive(Default)]
struct Sessions {
    streamable: HashMap<String, Session>,
    sse: Option<Session>,
}

impl Sessions {
    fn sweep(&mut self, now: i64) {
        self.streamable.retain(|_, session| {
            let keep = now - session.last_activity <= SESSION_IDLE_MS;
            if !keep {
                session.close();
            }
            keep
        });
    }

    fn close_sse(&mut self) {
        if let Some(session) = self.sse.take() {
            session.close();
        }
    }

    fn close_streamable(&mut self) {
        for (_, session) in self.streamable.drain() {
            session.close();
        }
    }
}

static SESSIONS: LazyLock<Mutex<Sessions>> = LazyLock::new(|| Mutex::new(Sessions::default()));

fn sessions() -> std::sync::MutexGuard<'static, Sessions> {
    SESSIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn now_ms() -> i64 {
    crate::compression_ccr::now_ms()
}

/// The management caller: the client key id when a key authenticated.
struct Caller {
    key_id: Option<String>,
}

fn auth_error(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        Json(json!({"error": {"message": message, "type": "invalid_request"}})),
    )
        .into_response()
}

/// Legacy `requireManagementAuth` with `acceptMcpConnectScope`: the instance
/// admin, or a client key whose scopes include `manage` (or `admin`).
#[allow(clippy::result_large_err)]
async fn authenticate(
    state: &ProxyState,
    control: &ControlPlane,
    headers: &HeaderMap,
) -> Result<Caller, Response> {
    if control.authorized_admin_actor(headers).await.is_some() {
        return Ok(Caller { key_id: None });
    }
    let has_key = headers.contains_key(header::AUTHORIZATION) || headers.contains_key("x-api-key");
    if !has_key {
        return Err(auth_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required",
        ));
    }
    let policies = match control.client_policies().await {
        Ok(policies) => policies,
        Err(_) => {
            return Err(auth_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Service temporarily unavailable",
            ))
        }
    };
    let identity = (!state.product_client_keys)
        .then_some(policies)
        .flatten()
        .and_then(|policies| {
            policies
                .authenticate(headers, crate::ProviderProtocol::OpenAi)
                .and_then(|policy| policy.identity())
                .map(|identity| (identity.id.to_string(), identity.role == "admin"))
        });
    match identity {
        None => Err(auth_error(
            StatusCode::FORBIDDEN,
            "Invalid management token",
        )),
        Some((_, false)) => Err(auth_error(
            StatusCode::FORBIDDEN,
            "API key lacks 'mcp:connect' (or 'manage') scope. Enable it in the API Keys dashboard.",
        )),
        Some((id, true)) => Ok(Caller { key_id: Some(id) }),
    }
}

/// Auth, then the `mcp_enabled` and `mcp_transport` gates.
#[allow(clippy::result_large_err)]
async fn admit(state: &ProxyState, headers: &HeaderMap, mode: Mode) -> Result<Caller, Response> {
    let Some(control) = state.control_plane.clone() else {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "Management API is disabled",
        ));
    };
    let caller = authenticate(state, &control, headers).await?;
    let (enabled, transport) = {
        let settings = control.0.global_settings.read().await;
        (settings.mcp_enabled(), settings.mcp_transport().to_owned())
    };
    if !enabled {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "MCP server is disabled. Enable it from the Endpoints page."})),
        )
            .into_response());
    }
    if transport != mode.transport() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!(
                "MCP transport is set to \"{transport}\", not \"{}\". Change it from Settings.",
                mode.transport()
            )})),
        )
            .into_response());
    }
    Ok(caller)
}

fn rpc_error(status: StatusCode, code: i64, message: &str, session: Option<&str>) -> Response {
    let mut response = (
        status,
        Json(json!({"jsonrpc": "2.0", "error": {"code": code, "message": message}, "id": null})),
    )
        .into_response();
    if let Some(value) = session.and_then(|id| HeaderValue::from_str(id).ok()) {
        response.headers_mut().insert(SESSION_HEADER, value);
    }
    response
}

fn header_has(headers: &HeaderMap, name: header::HeaderName, needle: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.to_ascii_lowercase().contains(needle))
}

/// The SDK's JSON-RPC message schema: a request, notification or response.
fn valid_message(message: &Value) -> bool {
    let Some(object) = message.as_object() else {
        return false;
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return false;
    }
    let id_ok = |id: &Value| id.is_string() || id.is_i64() || id.is_u64() || id.is_f64();
    match object.get("method") {
        Some(Value::String(_)) => {
            object.get("id").is_none_or(id_ok) && object.get("params").is_none_or(Value::is_object)
        }
        Some(_) => false,
        None => {
            object.get("id").is_some_and(id_ok)
                && (object.contains_key("result") || object.contains_key("error"))
        }
    }
}

fn is_initialize(message: &Value) -> bool {
    message.get("method").and_then(Value::as_str) == Some("initialize")
}

async fn read_body(body: Body) -> Option<Vec<u8>> {
    let mut stream = body.into_data_stream();
    let mut raw = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.ok()?;
        if raw.len() + chunk.len() > MAX_BODY_BYTES {
            return None;
        }
        raw.extend_from_slice(&chunk);
    }
    Some(raw)
}

/// What the transport needs to know about the session a request reaches.
struct Target {
    id: String,
    initialized: bool,
}

/// `POST /api/mcp/stream`.
pub async fn post_stream(State(state): State<ProxyState>, request: Request) -> Response {
    post(state, request, Mode::Stream).await
}

/// `POST /api/mcp/sse`.
pub async fn post_sse(State(state): State<ProxyState>, request: Request) -> Response {
    post(state, request, Mode::Sse).await
}

async fn post(state: ProxyState, request: Request, mode: Mode) -> Response {
    let (parts, body) = request.into_parts();
    let caller = match admit(&state, &parts.headers, mode).await {
        Ok(caller) => caller,
        Err(response) => return response,
    };
    let Some(raw) = read_body(body).await else {
        return rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            -32000,
            "Request body too large",
            None,
        );
    };
    let parsed = serde_json::from_slice::<Value>(&raw).ok();
    let requested = parts
        .headers
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let now = now_ms();
    // Pick (or open) the session as the legacy transport layer does.
    let target = {
        let mut sessions = sessions();
        sessions.sweep(now);
        match mode {
            Mode::Stream => {
                let single_initialize = parsed.as_ref().is_some_and(is_initialize);
                let existing = requested
                    .as_deref()
                    .and_then(|id| sessions.streamable.get_mut(id));
                match existing {
                    Some(session) => {
                        session.last_activity = now;
                        Target {
                            id: session.id.clone(),
                            initialized: session.initialized,
                        }
                    }
                    None if !single_initialize => {
                        let (status, message) = if requested.is_some() {
                            (
                                StatusCode::NOT_FOUND,
                                "Not Found: Unknown Mcp-Session-Id header",
                            )
                        } else {
                            (
                                StatusCode::BAD_REQUEST,
                                "Bad Request: Mcp-Session-Id header is required",
                            )
                        };
                        return rpc_error(status, -32000, message, None);
                    }
                    None => {
                        sessions.close_sse();
                        let Some(session) = Session::new(now) else {
                            return rpc_error(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                -32603,
                                "MCP transport error",
                                None,
                            );
                        };
                        let target = Target {
                            id: session.id.clone(),
                            initialized: false,
                        };
                        sessions.streamable.insert(session.id.clone(), session);
                        target
                    }
                }
            }
            Mode::Sse => {
                let initialize = match &parsed {
                    Some(Value::Array(messages)) => messages.iter().any(is_initialize),
                    Some(message) => is_initialize(message),
                    None => false,
                };
                if initialize {
                    sessions.close_sse();
                }
                if sessions.sse.is_none() {
                    sessions.close_streamable();
                    sessions.sse = Session::new(now);
                }
                match &sessions.sse {
                    Some(session) => Target {
                        id: session.id.clone(),
                        initialized: session.initialized,
                    },
                    None => {
                        return rpc_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            -32603,
                            "MCP transport error",
                            None,
                        )
                    }
                }
            }
        }
    };
    let session_header = (mode == Mode::Stream).then_some(target.id.as_str());
    // The SDK transport's checks.
    if !header_has(&parts.headers, header::ACCEPT, "application/json")
        || !header_has(&parts.headers, header::ACCEPT, "text/event-stream")
    {
        return rpc_error(
            StatusCode::NOT_ACCEPTABLE,
            -32000,
            "Not Acceptable: Client must accept both application/json and text/event-stream",
            session_header,
        );
    }
    if !header_has(&parts.headers, header::CONTENT_TYPE, "application/json") {
        return rpc_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            -32000,
            "Unsupported Media Type: Content-Type must be application/json",
            session_header,
        );
    }
    let Some(parsed) = parsed else {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            -32700,
            "Parse error: Invalid JSON",
            session_header,
        );
    };
    let messages = match parsed {
        Value::Array(messages) => messages,
        message => vec![message],
    };
    if messages.is_empty() || !messages.iter().all(valid_message) {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            -32700,
            "Parse error: Invalid JSON-RPC message",
            session_header,
        );
    }
    if messages.iter().any(is_initialize) {
        if target.initialized {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                -32600,
                "Invalid Request: Server already initialized",
                session_header,
            );
        }
        if messages.len() > 1 {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                -32600,
                "Invalid Request: Only one initialization request is allowed",
                session_header,
            );
        }
        mark_initialized(mode, &target.id);
    } else if let Err(response) = validate_session(&parts.headers, &target, session_header) {
        return response;
    }
    let principal = caller.key_id.clone().unwrap_or_else(|| target.id.clone());
    let mut events = String::new();
    for message in &messages {
        if let Some(reply) = handle_message(message, &principal).await {
            events.push_str("event: message\ndata: ");
            events.push_str(&reply.to_string());
            events.push_str("\n\n");
        }
    }
    let mut response = if events.is_empty() {
        StatusCode::ACCEPTED.into_response()
    } else {
        let mut response = Response::new(Body::from(events));
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-transform"),
        );
        headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
        response
    };
    if let Ok(value) = HeaderValue::from_str(&target.id) {
        response.headers_mut().insert(SESSION_HEADER, value);
    }
    response
}

fn mark_initialized(mode: Mode, id: &str) {
    let mut sessions = sessions();
    let session = match mode {
        Mode::Stream => sessions.streamable.get_mut(id),
        Mode::Sse => sessions.sse.as_mut().filter(|session| session.id == id),
    };
    if let Some(session) = session {
        session.initialized = true;
    }
}

/// The SDK's `validateSession` and `validateProtocolVersion`.
#[allow(clippy::result_large_err)]
fn validate_session(
    headers: &HeaderMap,
    target: &Target,
    session_header: Option<&str>,
) -> Result<(), Response> {
    if !target.initialized {
        return Err(rpc_error(
            StatusCode::BAD_REQUEST,
            -32000,
            "Bad Request: Server not initialized",
            session_header,
        ));
    }
    match headers
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
    {
        None => {
            return Err(rpc_error(
                StatusCode::BAD_REQUEST,
                -32000,
                "Bad Request: Mcp-Session-Id header is required",
                session_header,
            ))
        }
        Some(id) if id != target.id => {
            return Err(rpc_error(
                StatusCode::NOT_FOUND,
                -32001,
                "Session not found",
                session_header,
            ))
        }
        Some(_) => {}
    }
    if let Some(version) = headers
        .get("mcp-protocol-version")
        .and_then(|value| value.to_str().ok())
    {
        if !PROTOCOL_VERSIONS.contains(&version) {
            return Err(rpc_error(
                StatusCode::BAD_REQUEST,
                -32000,
                &format!(
                    "Bad Request: Unsupported protocol version (supported versions: {})",
                    PROTOCOL_VERSIONS.join(", ")
                ),
                session_header,
            ));
        }
    }
    Ok(())
}

/// `GET /api/mcp/stream`.
pub async fn get_stream(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    get(state, headers, Mode::Stream).await
}

/// `GET /api/mcp/sse`.
pub async fn get_sse(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    get(state, headers, Mode::Sse).await
}

/// Clears the session's open-stream flag when its stream ends.
struct StreamGuard(Arc<AtomicBool>);

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

async fn get(state: ProxyState, headers: HeaderMap, mode: Mode) -> Response {
    if let Err(response) = admit(&state, &headers, mode).await {
        return response;
    }
    let requested = headers
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok());
    let now = now_ms();
    let opened = {
        let mut sessions = sessions();
        sessions.sweep(now);
        let session = match mode {
            Mode::Stream => match requested.and_then(|id| sessions.streamable.get_mut(id)) {
                Some(session) => session,
                None => {
                    let (status, message) = if requested.is_some() {
                        (
                            StatusCode::NOT_FOUND,
                            "Not Found: Unknown Mcp-Session-Id header",
                        )
                    } else {
                        (
                            StatusCode::BAD_REQUEST,
                            "Bad Request: Mcp-Session-Id header is required",
                        )
                    };
                    return rpc_error(status, -32000, message, None);
                }
            },
            Mode::Sse => {
                if sessions.sse.is_none() {
                    sessions.close_streamable();
                    sessions.sse = Session::new(now);
                }
                match sessions.sse.as_mut() {
                    Some(session) => session,
                    None => {
                        return rpc_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            -32603,
                            "MCP transport error",
                            None,
                        )
                    }
                }
            }
        };
        session.last_activity = now;
        let target = Target {
            id: session.id.clone(),
            initialized: session.initialized,
        };
        (
            target,
            session.stream_open.clone(),
            session.closed.subscribe(),
        )
    };
    let (target, open, closed) = opened;
    let session_header = (mode == Mode::Stream).then_some(target.id.as_str());
    if !header_has(&headers, header::ACCEPT, "text/event-stream") {
        return rpc_error(
            StatusCode::NOT_ACCEPTABLE,
            -32000,
            "Not Acceptable: Client must accept text/event-stream",
            session_header,
        );
    }
    if let Err(response) = validate_session(&headers, &target, session_header) {
        return response;
    }
    if open.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return rpc_error(
            StatusCode::CONFLICT,
            -32000,
            "Conflict: Only one SSE stream is allowed per session",
            session_header,
        );
    }
    let guard = StreamGuard(open);
    // Nothing is pushed on the server stream; it stays open until the
    // session closes.
    let stream = futures_util::stream::unfold((closed, guard), |(mut closed, guard)| async move {
        let _ = closed.wait_for(|closed| *closed).await;
        drop(guard);
        None::<(Result<Bytes, std::convert::Infallible>, _)>
    });
    let mut response = Response::new(Body::from_stream(stream));
    let response_headers = response.headers_mut();
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response_headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    if let Ok(value) = HeaderValue::from_str(&target.id) {
        response_headers.insert(SESSION_HEADER, value);
    }
    response
}

/// `DELETE /api/mcp/stream`: closes the session.
pub async fn delete_stream(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    if let Err(response) = admit(&state, &headers, Mode::Stream).await {
        return response;
    }
    let requested = headers
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok());
    let mut sessions = sessions();
    sessions.sweep(now_ms());
    let Some(session) = requested.and_then(|id| sessions.streamable.get(id)) else {
        let (status, message) = if requested.is_some() {
            (
                StatusCode::NOT_FOUND,
                "Not Found: Unknown Mcp-Session-Id header",
            )
        } else {
            (
                StatusCode::BAD_REQUEST,
                "Bad Request: Mcp-Session-Id header is required",
            )
        };
        return rpc_error(status, -32000, message, None);
    };
    let target = Target {
        id: session.id.clone(),
        initialized: session.initialized,
    };
    if let Err(response) = validate_session(&headers, &target, Some(&target.id)) {
        return response;
    }
    if let Some(session) = sessions.streamable.remove(&target.id) {
        session.close();
    }
    let mut response = StatusCode::OK.into_response();
    if let Ok(value) = HeaderValue::from_str(&target.id) {
        response.headers_mut().insert(SESSION_HEADER, value);
    }
    response
}

// ---------------------------------------------------------------------------
// The server (the SDK `McpServer` over the registered tools)
// ---------------------------------------------------------------------------

fn reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn fail(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

async fn handle_message(message: &Value, principal: &str) -> Option<Value> {
    let id = message.get("id")?;
    let method = message.get("method").and_then(Value::as_str)?;
    let params = message.get("params");
    Some(match method {
        "initialize" => {
            let requested = params
                .and_then(|params| params.get("protocolVersion"))
                .and_then(Value::as_str);
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|version| Some(**version) == requested)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            reply(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": true}},
                    "serverInfo": {"name": "omniroute", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
        }
        "ping" => reply(id, json!({})),
        "tools/list" => reply(
            id,
            json!({"tools": TOOLS.iter().map(Tool::listing).collect::<Vec<_>>()}),
        ),
        "tools/call" => {
            let name = params
                .and_then(|params| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(tool) = TOOLS.iter().find(|tool| tool.name == name) else {
                let message = if UNPORTED_TOOLS.contains(&name) {
                    format!("MCP error -32602: Tool {name} is not available in this router yet")
                } else {
                    format!("MCP error -32602: Tool {name} not found")
                };
                return Some(fail(id, -32602, &message));
            };
            let empty = Map::new();
            let arguments = params
                .and_then(|params| params.get("arguments"))
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            let result = if (tool.validate)(arguments) {
                Ok((tool.run)(arguments, principal))
            } else {
                Err(format!(
                    "MCP error -32602: Input validation error: Invalid arguments for tool {name}"
                ))
            };
            reply(
                id,
                match result {
                    Ok(result) => json!({"content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&result).unwrap_or_default()
                    }]}),
                    Err(message) => json!({
                        "content": [{"type": "text", "text": message}],
                        "isError": true
                    }),
                },
            )
        }
        _ => fail(id, -32601, "Method not found"),
    })
}

type Args = Map<String, Value>;

struct Tool {
    name: &'static str,
    description: &'static str,
    scopes: &'static [&'static str],
    source_endpoints: &'static [&'static str],
    schema: fn() -> Value,
    validate: fn(&Args) -> bool,
    run: fn(&Args, &str) -> Value,
}

impl Tool {
    fn listing(&self) -> Value {
        json!({"name": self.name, "description": self.description, "inputSchema": (self.schema)()})
    }
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
        "$schema": "http://json-schema.org/draft-07/schema#"
    })
}

fn hash_schema() -> Value {
    json!({
        "type": "string",
        "pattern": "^[a-f0-9]{24}$",
        "description": "24-hex content hash from a CCR marker or ccr:// URI"
    })
}

/// zod `z.string().regex(/^[a-f0-9]{24}$/i)`.
fn valid_hash(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|hash| hash.len() == 24 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// zod `z.number().int()` within bounds, optional.
fn optional_int(args: &Args, key: &str, min: f64, max: f64) -> bool {
    match args.get(key) {
        None => true,
        Some(value) => value
            .as_f64()
            .is_some_and(|number| number.fract() == 0.0 && (min..=max).contains(&number)),
    }
}

fn reference(hash: &str, chars: &Value) -> Value {
    let chars = chars.as_u64().unwrap_or(0) as usize;
    json!({
        "hash": hash,
        "uri": format!("ccr://{hash}"),
        "marker": crate::compression_ccr::marker(hash, chars)
    })
}

fn principal_of(principal: &str) -> Option<&str> {
    Some(principal)
}

static TOOLS: [Tool; 6] = [
    Tool {
        name: "omniroute_ccr_store",
        description: "Store verbatim content in the caller-isolated in-memory CCR store and return a ccr:// reference plus the compatible CCR marker. Entries expire automatically and are not persisted across restarts.",
        scopes: &["write:compression"],
        source_endpoints: &[],
        schema: || {
            object_schema(
                json!({
                    "content": {"type": "string", "minLength": 1, "description": "Verbatim content to keep in the in-memory CCR store (maximum 2 MiB UTF-8)"},
                    "contentType": {"type": "string", "minLength": 1, "maxLength": 128},
                    "ttlSeconds": {"type": "integer", "minimum": 60, "maximum": 604800}
                }),
                &["content"],
            )
        },
        validate: |args| {
            args.get("content").and_then(Value::as_str).is_some_and(|content| {
                !content.is_empty() && content.len() <= crate::compression_ccr::MAX_BLOCK_BYTES
            }) && args.get("contentType").is_none_or(|value| {
                value.as_str().is_some_and(|text| {
                    let trimmed = crate::cursor_proto::js_trim(text);
                    (1..=128).contains(&trimmed.encode_utf16().count())
                })
            }) && optional_int(args, "ttlSeconds", 60.0, 604_800.0)
        },
        run: |args, principal| {
            let content = args.get("content").and_then(Value::as_str).unwrap_or_default();
            let content_type = args
                .get("contentType")
                .and_then(Value::as_str)
                .map(crate::cursor_proto::js_trim);
            let stored = crate::compression_ccr::with_store(|store| {
                store.try_store(
                    content,
                    principal_of(principal),
                    crate::compression_ccr::StoreOptions {
                        content_type,
                        source: Some("mcp"),
                        ttl_seconds: args.get("ttlSeconds").and_then(Value::as_f64),
                    },
                    now_ms(),
                )
            });
            match stored {
                crate::compression_ccr::Stored::Stored { hash, metadata } => json!({
                    "stored": true,
                    "reference": reference(&hash, &metadata["chars"]),
                    "metadata": metadata
                }),
                crate::compression_ccr::Stored::Rejected { reason, .. } => {
                    json!({"stored": false, "reason": reason})
                }
            }
        },
    },
    Tool {
        name: "omniroute_ccr_retrieve",
        description: "Retrieve the verbatim content block stored by the CCR compression engine. When a large block is compressed, a marker `[CCR retrieve hash=<24hex> chars=N]` is inserted. Pass the hash from the marker to this tool to get the original text back. Optional `mode` (head/tail/lines/grep/stats) retrieves a slice or summary instead of the whole block; omit for the full block. Scope: read:compression. Always available (sticky-on).",
        scopes: &["read:compression"],
        source_endpoints: &["/api/compression/retrieve"],
        schema: || {
            object_schema(
                json!({
                    "hash": hash_schema(),
                    "mode": {"type": "string", "enum": ["full", "head", "tail", "lines", "grep", "stats"]},
                    "n": {"type": "integer", "exclusiveMinimum": 0, "maximum": 10000},
                    "start": {"type": "integer", "exclusiveMinimum": 0},
                    "end": {"type": "integer", "exclusiveMinimum": 0},
                    "pattern": {"type": "string", "maxLength": 512},
                    "unique": {"type": "boolean"}
                }),
                &["hash"],
            )
        },
        validate: |args| {
            valid_hash(args.get("hash"))
                && args.get("mode").is_none_or(|mode| {
                    mode.as_str().is_some_and(|mode| {
                        ["full", "head", "tail", "lines", "grep", "stats"].contains(&mode)
                    })
                })
                && optional_int(args, "n", 1.0, 10_000.0)
                && optional_int(args, "start", 1.0, f64::MAX)
                && optional_int(args, "end", 1.0, f64::MAX)
                && args.get("pattern").is_none_or(|pattern| {
                    pattern
                        .as_str()
                        .is_some_and(|pattern| pattern.encode_utf16().count() <= 512)
                })
                && args.get("unique").is_none_or(Value::is_boolean)
        },
        run: |args, principal| {
            let hash = args.get("hash").and_then(Value::as_str).unwrap_or_default();
            let principal = principal_of(principal);
            let now = now_ms();
            crate::compression_ccr::with_store(|store| {
                let Some(metadata) = store.inspect(hash, principal, now) else {
                    return json!({"found": false, "error": "CCR block not found or expired"});
                };
                let full = matches!(
                    args.get("mode").and_then(Value::as_str),
                    None | Some("full")
                );
                if full
                    && metadata["bytes"].as_u64().unwrap_or(0)
                        > crate::compression_ccr::MAX_MCP_FULL_BYTES as u64
                {
                    return json!({
                        "found": true,
                        "tooLargeForFull": true,
                        "metadata": metadata,
                        "suggestedModes": ["head", "tail", "lines", "grep", "stats"]
                    });
                }
                let queried = store.handle_retrieve(&Value::Object(args.clone()), principal, now);
                let metadata = store.inspect(hash, principal, now).unwrap_or(metadata);
                match queried {
                    Ok(content) => json!({"found": true, "metadata": metadata, "content": content}),
                    Err(error) => json!({"found": true, "metadata": metadata, "error": error}),
                }
            })
        },
    },
    Tool {
        name: "omniroute_ccr_inspect",
        description: "Inspect metadata for a caller-owned CCR block without returning its content.",
        scopes: &["read:compression"],
        source_endpoints: &[],
        schema: || object_schema(json!({"hash": hash_schema()}), &["hash"]),
        validate: |args| valid_hash(args.get("hash")),
        run: |args, principal| {
            let hash = args.get("hash").and_then(Value::as_str).unwrap_or_default();
            let metadata = crate::compression_ccr::with_store(|store| {
                store.inspect(hash, principal_of(principal), now_ms())
            });
            match metadata {
                Some(metadata) => json!({
                    "found": true,
                    "reference": reference(hash, &metadata["chars"]),
                    "metadata": metadata
                }),
                None => json!({"found": false}),
            }
        },
    },
    Tool {
        name: "omniroute_ccr_list",
        description: "List paginated metadata for CCR blocks owned by the current caller.",
        scopes: &["read:compression"],
        source_endpoints: &[],
        schema: || {
            object_schema(
                json!({
                    "offset": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_int(args, "offset", 0.0, f64::MAX) && optional_int(args, "limit", 1.0, 100.0)
        },
        run: |args, principal| {
            let mut listed = crate::compression_ccr::with_store(|store| {
                store.list(
                    principal_of(principal),
                    args.get("offset").and_then(Value::as_f64),
                    args.get("limit").and_then(Value::as_f64),
                    now_ms(),
                )
            });
            if let Some(entries) = listed.get_mut("entries").and_then(Value::as_array_mut) {
                for entry in entries.iter_mut() {
                    let metadata = entry.take();
                    let hash = metadata["hash"].as_str().unwrap_or_default().to_owned();
                    *entry = json!({
                        "reference": reference(&hash, &metadata["chars"]),
                        "metadata": metadata
                    });
                }
            }
            listed
        },
    },
    Tool {
        name: "omniroute_ccr_delete",
        description: "Delete a caller-owned block from the in-memory CCR store.",
        scopes: &["write:compression"],
        source_endpoints: &[],
        schema: || object_schema(json!({"hash": hash_schema()}), &["hash"]),
        validate: |args| valid_hash(args.get("hash")),
        run: |args, principal| {
            let hash = args.get("hash").and_then(Value::as_str).unwrap_or_default();
            json!({"deleted": crate::compression_ccr::with_store(|store| {
                store.delete(hash, principal_of(principal))
            })})
        },
    },
    Tool {
        name: "omniroute_ccr_stats",
        description: "Return caller-scoped CCR entry and byte usage, lifecycle counters, and in-memory store limits.",
        scopes: &["read:compression"],
        source_endpoints: &[],
        schema: || object_schema(json!({}), &[]),
        validate: |_| true,
        run: |_, principal| {
            crate::compression_ccr::with_store(|store| store.stats(principal_of(principal), now_ms()))
        },
    },
];

/// `GET /api/mcp/tools`: the served tools (legacy `MCP_TOOLS` listing).
pub async fn tools(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = state.control_plane.clone() else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if let Err(response) = authenticate(&state, &control, &headers).await {
        return response;
    }
    let listed: Vec<Value> = TOOLS
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "scopes": tool.scopes,
                "phase": 2,
                "auditLevel": "basic",
                "sourceEndpoints": tool.source_endpoints,
            })
        })
        .collect();
    Json(json!({"total": listed.len(), "mappedTotal": listed.len(), "tools": listed}))
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    enabled: Option<bool>,
    transport: Option<String>,
}

macro_rules! mcp_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = $state.control_plane.clone() else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        let Some(actor) = control.authorized_admin_actor(&$headers).await else {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        };
        (control, actor)
    }};
}

async fn settings_view(control: &ControlPlane) -> Value {
    let settings = control.0.global_settings.read().await;
    json!({"enabled": settings.mcp_enabled(), "transport": settings.mcp_transport()})
}

/// `GET /api/settings/mcp`.
pub async fn get_settings(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = mcp_admin!(state, headers);
    Json(settings_view(&control).await).into_response()
}

/// `PUT /api/settings/mcp`: the switch and the transport.
pub async fn put_settings(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = mcp_admin!(state, headers);
    let Ok(patch) = serde_json::from_slice::<SettingsPatch>(&body) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Expected {\"enabled\": boolean, \"transport\": \"stdio\" | \"sse\" | \"streamable-http\"}",
        );
    };
    if patch
        .transport
        .as_deref()
        .is_some_and(|transport| !crate::global_settings::MCP_TRANSPORTS.contains(&transport))
    {
        return api_error(StatusCode::BAD_REQUEST, "Unknown MCP transport");
    }
    let mut updates = Vec::new();
    if let Some(enabled) = patch.enabled {
        updates.push((crate::global_settings::MCP_ENABLED, Value::Bool(enabled)));
    }
    if let Some(transport) = patch.transport {
        updates.push((
            crate::global_settings::MCP_TRANSPORT,
            Value::String(transport),
        ));
    }
    for (key, value) in updates {
        if control
            .configure_global_setting_as(key, value, &actor)
            .await
            .is_err()
        {
            return api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Settings storage unavailable",
            );
        }
    }
    Json(settings_view(&control).await).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_rpc_messages_follow_the_sdk_schema() {
        assert!(valid_message(
            &json!({"jsonrpc":"2.0","id":1,"method":"ping"})
        ));
        assert!(valid_message(
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        ));
        assert!(valid_message(
            &json!({"jsonrpc":"2.0","id":"a","result":{}})
        ));
        assert!(!valid_message(
            &json!({"jsonrpc":"1.0","id":1,"method":"ping"})
        ));
        assert!(!valid_message(
            &json!({"jsonrpc":"2.0","id":null,"method":"ping"})
        ));
        assert!(!valid_message(
            &json!({"jsonrpc":"2.0","id":1,"method":"x","params":[]})
        ));
        assert!(!valid_message(&json!({"jsonrpc":"2.0","id":1})));
    }

    #[test]
    fn idle_streamable_sessions_close_after_five_minutes() {
        let mut sessions = Sessions::default();
        let old = Session::new(0).unwrap();
        let fresh = Session::new(SESSION_IDLE_MS).unwrap();
        let mut closed = old.closed.subscribe();
        sessions.streamable.insert(old.id.clone(), old);
        sessions.streamable.insert(fresh.id.clone(), fresh);
        sessions.sweep(SESSION_IDLE_MS + 1);
        assert_eq!(sessions.streamable.len(), 1);
        assert!(*closed.borrow_and_update());
    }

    #[tokio::test]
    async fn ccr_tools_store_and_retrieve_for_their_principal() {
        let call = |name: &str, arguments: Value, principal: &'static str| {
            let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
            async move { handle_message(&message, principal).await.unwrap() }
        };
        let text = "mcp server tool test block\n".repeat(10);
        let stored = call(
            "omniroute_ccr_store",
            json!({"content": text, "contentType": " text/x "}),
            "mcp-test-key",
        )
        .await;
        let stored: Value =
            serde_json::from_str(stored["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(stored["stored"], true);
        assert_eq!(stored["metadata"]["contentType"], "text/x");
        let hash = stored["reference"]["hash"].as_str().unwrap().to_owned();
        assert_eq!(stored["reference"]["uri"], format!("ccr://{hash}"));
        let retrieved = call(
            "omniroute_ccr_retrieve",
            json!({"hash": hash, "mode": "head", "n": 1}),
            "mcp-test-key",
        )
        .await;
        let retrieved: Value =
            serde_json::from_str(retrieved["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(retrieved["content"], "mcp server tool test block");
        assert_eq!(retrieved["metadata"]["retrievalCount"], 1);
        let other = call(
            "omniroute_ccr_retrieve",
            json!({"hash": hash}),
            "mcp-other-key",
        )
        .await;
        assert!(other["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"found\": false"));
        let invalid = call(
            "omniroute_ccr_inspect",
            json!({"hash": "xyz"}),
            "mcp-test-key",
        )
        .await;
        assert_eq!(invalid["result"]["isError"], true);
        let unported = call("omniroute_get_health", json!({}), "mcp-test-key").await;
        assert_eq!(unported["error"]["code"], -32602);
        let listed = handle_message(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}), "k")
            .await
            .unwrap();
        assert_eq!(
            listed["result"]["tools"].as_array().unwrap().len(),
            TOOLS.len()
        );
    }
}
