//! The management MCP server (legacy `open-sse/mcp-server/httpTransport.ts`
//! with the MCP SDK's `WebStandardStreamableHTTPServerTransport` and
//! `McpServer`, the `/api/mcp/stream` and `/api/mcp/sse` routes and the
//! compression tools of `tools/compressionTools.ts`).
//!
//! Both routes take management credentials (the instance admin, or a client
//! key with the `manage`, `admin` or the narrow `mcp:connect` scope, which
//! opens only these routes), then need `mcp_enabled`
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
//! their features are ported.
//!
//! Per-tool scopes (legacy `mcpScopes.ts` and the inline tool scopes) are
//! enforced only when `mcp_enforce_scopes` is on (legacy opt-in feature flag
//! `OMNIROUTE_MCP_ENFORCE_SCOPES`, whose environment variable still applies
//! while the setting is unset). The caller's scopes come, as in the legacy
//! `resolveCallerScopeContext`, from its client key, else the call's
//! `_meta` scopes, else `OMNIROUTE_MCP_SCOPES`. Every tool call is audited
//! in `redrouter_mcp_tool_audit` (legacy `mcp_tool_audit`: a SHA-256 of the
//! input, a 200-character output summary, never the content), listed by
//! `/api/mcp/audit` and summarized by `/api/mcp/audit/stats` and
//! `/api/mcp/status`.
//!
//! The stdio transport is the `red-routerd mcp-stdio` bridge (`mcp_stdio`),
//! which relays its standard input to `POST /api/mcp/stdio` while
//! `mcp_transport` is `stdio`; its heartbeat is the stdio liveness
//! `/api/mcp/status` reports.
//!
//! Deliberate differences: no prompts or resources, argument validation
//! answers one generic message instead of the zod issue list, result JSON
//! and the hashed audit input have sorted keys, and the stdio transport
//! answers only while `mcp_enabled` is on (the legacy stdio process ignores
//! the switch) and reports its liveness in memory instead of
//! `mcp-heartbeat.json`.

use super::*;
use axum::body::{Body, Bytes};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::watch;

/// Legacy `MCP_SCOPE_LIST`: the per-tool scopes a client key can hold.
pub(crate) const MCP_SCOPES: [&str; 17] = [
    "read:health",
    "read:combos",
    "write:combos",
    "read:quota",
    "read:usage",
    "read:models",
    "read:radar",
    "execute:completions",
    "execute:search",
    "write:budget",
    "write:resilience",
    "pricing:write",
    "read:cache",
    "write:cache",
    "read:compression",
    "write:compression",
    "read:proxies",
];
/// Legacy `MCP_CONNECT_SCOPE`: opens the MCP routes, and no other
/// management route, to a client key.
pub(crate) const MCP_CONNECT_SCOPE: &str = "mcp:connect";
/// Whether a client key may hold this scope: the MCP connect and tool scopes.
pub(crate) fn is_key_scope(scope: &str) -> bool {
    scope == MCP_CONNECT_SCOPE || MCP_SCOPES.contains(&scope)
}

/// The tool audit trail (legacy migration `002`, `mcp_tool_audit`).
pub(crate) const CREATE_AUDIT: &str = "CREATE TABLE IF NOT EXISTS redrouter_mcp_tool_audit (id INTEGER PRIMARY KEY AUTOINCREMENT, tool_name TEXT NOT NULL, input_hash TEXT, output_summary TEXT, duration_ms INTEGER, api_key_id TEXT, success INTEGER DEFAULT 1, error_code TEXT, created_at TEXT DEFAULT (datetime('now')))";
pub(crate) const CREATE_AUDIT_TOOL_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_mcp_tool_audit_tool ON redrouter_mcp_tool_audit (tool_name)";
pub(crate) const CREATE_AUDIT_CREATED_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_mcp_tool_audit_created ON redrouter_mcp_tool_audit (created_at)";
pub(crate) const CREATE_AUDIT_KEY_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_mcp_tool_audit_key ON redrouter_mcp_tool_audit (api_key_id)";
/// Legacy `MCP_ALLOWED_SCOPES` environment fallback.
const SCOPES_ENV: &str = "OMNIROUTE_MCP_SCOPES";
/// The legacy feature flag behind `mcp_enforce_scopes`.
pub(crate) const ENFORCE_SCOPES_FLAG: &str = "OMNIROUTE_MCP_ENFORCE_SCOPES";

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
/// The stdio bridge's process session and id.
pub(crate) const STDIO_SESSION_HEADER: &str = "x-mcp-stdio-session";
pub(crate) const STDIO_PID_HEADER: &str = "x-mcp-stdio-pid";
/// The bridge's heartbeat interval (legacy `DEFAULT_INTERVAL_MS`).
pub(crate) const STDIO_HEARTBEAT_MS: i64 = 5_000;
const STDIO_STALE_MS: i64 = 3 * STDIO_HEARTBEAT_MS;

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
    started_at: i64,
    last_activity: i64,
    stream_open: Arc<AtomicBool>,
    closed: watch::Sender<bool>,
}

impl Session {
    fn new(now: i64) -> Option<Self> {
        Some(Self {
            id: random_uuid_v4().ok()?,
            initialized: false,
            started_at: now,
            last_activity: now,
            stream_open: Arc::new(AtomicBool::new(false)),
            closed: watch::channel(false).0,
        })
    }

    fn close(&self) {
        self.closed.send_replace(true);
    }
}

/// The `red-routerd mcp-stdio` bridge last heard from (the legacy stdio
/// process heartbeat, `mcp-heartbeat.json`).
struct StdioPeer {
    session: String,
    pid: Option<u32>,
    started_at: i64,
    last_seen: i64,
}

impl StdioPeer {
    /// Legacy `isMcpHeartbeatOnline`: heard from within three intervals.
    fn fresh(&self, now: i64) -> bool {
        now - self.last_seen <= STDIO_STALE_MS
    }
}

#[derive(Default)]
struct Sessions {
    streamable: HashMap<String, Session>,
    sse: Option<Session>,
    stdio: Option<StdioPeer>,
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

    /// Legacy `getMcpHttpStatus`.
    fn status(&self, now: i64) -> Value {
        let streamable_started = self
            .streamable
            .values()
            .map(|session| session.started_at)
            .min();
        let started_at =
            streamable_started.or_else(|| self.sse.as_ref().map(|session| session.started_at));
        let transport = if !self.streamable.is_empty() {
            Some("streamable-http")
        } else if self.sse.is_some() {
            Some("sse")
        } else {
            None
        };
        json!({
            "online": transport.is_some(),
            "transport": transport,
            "startedAt": started_at,
            "uptime": started_at.map(|started| format!("{}s", (now - started).max(0) / 1000)),
        })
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

/// The management caller: the client key id and scopes when a key
/// authenticated (legacy `resolveMcpCallerAuthInfo`), none for the admin.
#[derive(Clone, Default)]
pub(crate) struct Caller {
    pub(crate) key_id: Option<String>,
    pub(crate) scopes: Vec<String>,
}

fn auth_error(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        Json(json!({"error": {"message": message, "type": "invalid_request"}})),
    )
        .into_response()
}

/// Legacy `requireManagementAuth` with `acceptMcpConnectScope`: a client key
/// whose scopes include `manage`, `admin` or `mcp:connect` (as itself, so
/// its tool scopes and CCR blocks are its own), else the instance admin.
#[allow(clippy::result_large_err)]
async fn authenticate(
    state: &ProxyState,
    control: &ControlPlane,
    headers: &HeaderMap,
) -> Result<Caller, Response> {
    let has_key = headers.contains_key(header::AUTHORIZATION) || headers.contains_key("x-api-key");
    let mut key_lacks_scope = false;
    if has_key && !state.product_client_keys {
        let policies = match control.client_policies().await {
            Ok(policies) => policies,
            Err(_) => {
                return Err(auth_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Service temporarily unavailable",
                ))
            }
        };
        let key = policies.as_ref().and_then(|policies| {
            let policy = policies.authenticate(headers, crate::ProviderProtocol::OpenAi)?;
            let identity = policy.identity()?;
            let admitted = [
                crate::self_service::MANAGE_SCOPE,
                crate::self_service::ADMIN_SCOPE,
                MCP_CONNECT_SCOPE,
            ]
            .iter()
            .any(|scope| policy.has_scope(scope));
            Some(admitted.then(|| Caller {
                key_id: Some(identity.id.to_string()),
                scopes: policy.scopes().to_vec(),
            }))
        });
        match key {
            Some(Some(caller)) => return Ok(caller),
            Some(None) => key_lacks_scope = true,
            None => {}
        }
    }
    if !key_lacks_scope && control.authorized_admin_actor(headers).await.is_some() {
        return Ok(Caller::default());
    }
    if key_lacks_scope {
        return Err(auth_error(
            StatusCode::FORBIDDEN,
            "API key lacks 'mcp:connect' (or 'manage') scope. Enable it in the API Keys dashboard.",
        ));
    }
    if !has_key {
        return Err(auth_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required",
        ));
    }
    Err(auth_error(
        StatusCode::FORBIDDEN,
        "Invalid management token",
    ))
}

/// Auth, then the `mcp_enabled` and `mcp_transport` gates.
#[allow(clippy::result_large_err)]
async fn admit(
    state: &ProxyState,
    headers: &HeaderMap,
    route_transport: &'static str,
) -> Result<Caller, Response> {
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
    if transport != route_transport {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!(
                "MCP transport is set to \"{transport}\", not \"{route_transport}\". Change it from Settings."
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
    let caller = match admit(&state, &parts.headers, mode.transport()).await {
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
    let context = ToolContext {
        state: state.clone(),
        principal: caller.key_id.clone().unwrap_or_else(|| target.id.clone()),
        session_id: Some(target.id.clone()),
        caller,
    };
    let mut events = String::new();
    for message in &messages {
        if let Some(reply) = handle_message(message, &context).await {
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
    if let Err(response) = admit(&state, &headers, mode.transport()).await {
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
    if let Err(response) = admit(&state, &headers, Mode::Stream.transport()).await {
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

/// What a tool call runs as.
pub(crate) struct ToolContext {
    pub(crate) state: ProxyState,
    pub(crate) caller: Caller,
    /// The CCR owner: the key id, else the MCP session (legacy
    /// `resolveCcrPrincipal`).
    pub(crate) principal: String,
    pub(crate) session_id: Option<String>,
}

fn reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn fail(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn error_content(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

pub(crate) async fn handle_message(message: &Value, context: &ToolContext) -> Option<Value> {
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
            // The SDK validates the arguments before the handler runs.
            if !(tool.validate)(arguments) {
                return Some(reply(
                    id,
                    error_content(&format!(
                        "MCP error -32602: Input validation error: Invalid arguments for tool {name}"
                    )),
                ));
            }
            let meta = params.and_then(|params| params.get("_meta"));
            if let Some(denied) = check_scopes(tool, context, meta, arguments).await {
                return Some(reply(id, error_content(&denied)));
            }
            let started = std::time::Instant::now();
            let outcome = execute(tool.name, context, arguments).await;
            let duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
            let input = outcome
                .audit_input
                .clone()
                .unwrap_or_else(|| Value::Object(arguments.clone()));
            record_call(
                &context.state,
                AuditRecord {
                    tool: tool.name,
                    input: &input,
                    output: outcome.audit_output.as_ref(),
                    duration_ms,
                    api_key_id: context.caller.key_id.as_deref(),
                    success: outcome.success,
                    error_code: outcome.error_code.as_deref(),
                },
            )
            .await;
            reply(
                id,
                match outcome.result {
                    Ok(result) => json!({"content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&result).unwrap_or_default()
                    }]}),
                    Err(message) => error_content(&format!("Error: {message}")),
                },
            )
        }
        _ => fail(id, -32601, "Method not found"),
    })
}

// ---------------------------------------------------------------------------
// Per-tool scopes (legacy `scopeEnforcement.ts`)
// ---------------------------------------------------------------------------

/// Legacy `normalizeScopeList`: trimmed, non-empty, first occurrence kept.
fn normalize_scopes<'a>(raw: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut scopes: Vec<String> = Vec::new();
    for scope in raw.map(str::trim).filter(|scope| !scope.is_empty()) {
        if !scopes.iter().any(|held| held == scope) {
            scopes.push(scope.to_owned());
        }
    }
    scopes
}

fn value_scopes(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => normalize_scopes(items.iter().filter_map(Value::as_str)),
        _ => Vec::new(),
    }
}

/// Legacy `extractMetaScopeList`: `scopes`, else `auth.scopes`, else
/// `omniroute.scopes`.
fn meta_scopes(meta: Option<&Value>) -> Vec<String> {
    let Some(meta) = meta.filter(|meta| meta.is_object()) else {
        return Vec::new();
    };
    [
        meta.get("scopes"),
        meta.get("auth").and_then(|auth| auth.get("scopes")),
        meta.get("omniroute").and_then(|omni| omni.get("scopes")),
    ]
    .into_iter()
    .map(value_scopes)
    .find(|scopes| !scopes.is_empty())
    .unwrap_or_default()
}

pub(crate) struct ScopeContext {
    pub(crate) caller_id: String,
    pub(crate) scopes: Vec<String>,
    pub(crate) source: &'static str,
}

/// Legacy `resolveCallerScopeContext`.
pub(crate) fn scope_context(context: &ToolContext, meta: Option<&Value>) -> ScopeContext {
    let caller_id = [
        context.caller.key_id.as_deref(),
        context.session_id.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|id| !id.is_empty())
    .unwrap_or("anonymous")
    .to_owned();
    let key_scopes = normalize_scopes(context.caller.scopes.iter().map(String::as_str));
    if context.caller.key_id.is_some() && !key_scopes.is_empty() {
        return ScopeContext {
            caller_id,
            scopes: key_scopes,
            source: "authInfo",
        };
    }
    let scopes = meta_scopes(meta);
    if !scopes.is_empty() {
        return ScopeContext {
            caller_id,
            scopes,
            source: "meta",
        };
    }
    let fallback = std::env::var(SCOPES_ENV).unwrap_or_default();
    let scopes = normalize_scopes(fallback.split(','));
    let source = if scopes.is_empty() { "none" } else { "env" };
    ScopeContext {
        caller_id,
        scopes,
        source,
    }
}

/// Legacy `scopeMatches`: exact, `*`, or a `prefix*` wildcard.
fn scope_matches(granted: &str, required: &str) -> bool {
    granted == "*"
        || granted == required
        || granted
            .strip_suffix('*')
            .is_some_and(|prefix| required.starts_with(prefix))
}

/// Legacy `withScopeEnforcement`: the refusal text when enforcement is on
/// and the caller lacks one of the tool's scopes (the refusal is audited).
async fn check_scopes(
    tool: &Tool,
    context: &ToolContext,
    meta: Option<&Value>,
    arguments: &Args,
) -> Option<String> {
    if !scopes_enforced(&context.state).await {
        return None;
    }
    let scope = scope_context(context, meta);
    let missing: Vec<&str> = tool
        .scopes
        .iter()
        .copied()
        .filter(|required| {
            !scope
                .scopes
                .iter()
                .any(|granted| scope_matches(granted, required))
        })
        .collect();
    let reason = if tool.scopes.is_empty() {
        "tool_definition_missing"
    } else if missing.is_empty() {
        return None;
    } else {
        "missing_scopes"
    };
    let mut input = arguments.clone();
    input.insert(
        "_scopeCheck".to_owned(),
        json!({
            "callerId": scope.caller_id,
            "source": scope.source,
            "required": tool.scopes,
            "provided": scope.scopes,
            "missing": missing,
        }),
    );
    record_call(
        &context.state,
        AuditRecord {
            tool: tool.name,
            input: &Value::Object(input),
            output: None,
            duration_ms: 0,
            api_key_id: context.caller.key_id.as_deref(),
            success: false,
            error_code: Some(&format!("scope_denied:{reason}")),
        },
    )
    .await;
    let missing = if missing.is_empty() {
        "unavailable".to_owned()
    } else {
        missing.join(", ")
    };
    Some(format!(
        "Error: Insufficient MCP scopes for {}. Missing: {missing}. Caller={}, source={}.",
        tool.name, scope.caller_id, scope.source
    ))
}

/// Whether per-tool scopes are enforced (`mcp_enforce_scopes`, else the
/// legacy environment flag).
pub(crate) async fn scopes_enforced(state: &ProxyState) -> bool {
    let stored = match &state.control_plane {
        Some(control) => control.0.global_settings.read().await.mcp_enforce_scopes(),
        None => None,
    };
    stored.unwrap_or_else(|| {
        std::env::var(ENFORCE_SCOPES_FLAG)
            .is_ok_and(|value| matches!(value.as_str(), "true" | "1" | "yes"))
    })
}

// ---------------------------------------------------------------------------
// The tool audit trail (legacy `audit.ts`)
// ---------------------------------------------------------------------------

/// One audited call.
struct AuditRecord<'a> {
    tool: &'a str,
    input: &'a Value,
    output: Option<&'a Value>,
    duration_ms: i64,
    api_key_id: Option<&'a str>,
    success: bool,
    error_code: Option<&'a str>,
}

/// Legacy `hashInput`: SHA-256 of the input JSON.
fn hash_input(input: &Value) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(input.to_string().as_bytes()))
}

/// Legacy `summarizeOutput`: at most 200 UTF-16 units, then an ellipsis.
fn summarize_output(output: Option<&Value>) -> String {
    let text = match output {
        None | Some(Value::Null) => return "(null)".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
    };
    let mut units = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > 200 {
            return format!("{}…", &text[..index]);
        }
    }
    text
}

async fn audit_pool(state: &ProxyState) -> Option<sqlx::AnyPool> {
    let control = state.control_plane.as_ref()?;
    if control.0.native_usage.read().await.is_none() {
        return None;
    }
    control.0.database.sql_pool().cloned()
}

/// Legacy `logToolCall`: an audit failure never reaches the tool call.
async fn record_call(state: &ProxyState, record: AuditRecord<'_>) {
    let Some(pool) = audit_pool(state).await else {
        return;
    };
    let written = sqlx::query("INSERT INTO redrouter_mcp_tool_audit (tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(record.tool)
        .bind(hash_input(record.input))
        .bind(summarize_output(record.output))
        .bind(record.duration_ms)
        .bind(record.api_key_id)
        .bind(i64::from(record.success))
        .bind(record.error_code.filter(|code| !code.is_empty()))
        .execute(&pool)
        .await;
    if written.is_err() {
        eprintln!("Rust MCP audit write failed");
    }
}

/// Legacy `McpAuditQuery`.
#[derive(Default)]
struct AuditFilter {
    tool: Option<String>,
    success: Option<bool>,
    api_key_id: Option<String>,
}

fn audit_where(filter: &AuditFilter) -> String {
    let mut clauses = Vec::new();
    if filter.tool.is_some() {
        clauses.push(format!("tool_name = ${}", clauses.len() + 1));
    }
    if filter.success.is_some() {
        clauses.push(format!("success = ${}", clauses.len() + 1));
    }
    if filter.api_key_id.is_some() {
        clauses.push(format!("api_key_id = ${}", clauses.len() + 1));
    }
    if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    }
}

type AnyQuery<'q> = sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments<'q>>;

fn bind_filter<'q>(mut query: AnyQuery<'q>, filter: &'q AuditFilter) -> AnyQuery<'q> {
    if let Some(tool) = &filter.tool {
        query = query.bind(tool.as_str());
    }
    if let Some(success) = filter.success {
        query = query.bind(i64::from(success));
    }
    if let Some(id) = &filter.api_key_id {
        query = query.bind(id.as_str());
    }
    query
}

/// Legacy `queryAuditEntries`: newest first.
async fn query_audit(state: &ProxyState, filter: &AuditFilter, limit: i64, offset: i64) -> Value {
    let empty = json!({"entries": [], "total": 0, "limit": limit, "offset": offset});
    let Some(pool) = audit_pool(state).await else {
        return empty;
    };
    let where_sql = audit_where(filter);
    let count_sql = format!("SELECT COUNT(*) AS total FROM redrouter_mcp_tool_audit{where_sql}");
    let Ok(total) = bind_filter(sqlx::query(&count_sql), filter)
        .fetch_one(&pool)
        .await
        .and_then(|row| row.try_get::<i64, _>("total"))
    else {
        return json!({"entries": [], "total": 0, "limit": 50, "offset": 0});
    };
    let parameters = [
        filter.tool.is_some(),
        filter.success.is_some(),
        filter.api_key_id.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    let rows_sql = format!(
        "SELECT id, tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code, created_at FROM redrouter_mcp_tool_audit{where_sql} ORDER BY created_at DESC LIMIT ${} OFFSET ${}",
        parameters + 1,
        parameters + 2
    );
    let Ok(rows) = bind_filter(sqlx::query(&rows_sql), filter)
        .bind(limit)
        .bind(offset)
        .fetch_all(&pool)
        .await
    else {
        return json!({"entries": [], "total": 0, "limit": 50, "offset": 0});
    };
    let text = |row: &sqlx::any::AnyRow, column: &str| -> Option<String> {
        row.try_get::<Option<String>, _>(column).ok().flatten()
    };
    let entries: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<i64, _>("id").unwrap_or(0).max(0),
                "toolName": text(row, "tool_name").unwrap_or_default(),
                "inputHash": text(row, "input_hash").unwrap_or_default(),
                "outputSummary": text(row, "output_summary").unwrap_or_default(),
                "durationMs": row.try_get::<Option<i64>, _>("duration_ms").ok().flatten().unwrap_or(0),
                "apiKeyId": text(row, "api_key_id"),
                "success": row.try_get::<Option<i64>, _>("success").ok().flatten() == Some(1),
                "errorCode": text(row, "error_code"),
                "createdAt": text(row, "created_at").unwrap_or_default(),
            })
        })
        .collect();
    json!({"entries": entries, "total": total.max(0), "limit": limit, "offset": offset})
}

/// Legacy `getAuditStats`: the last 24 hours.
async fn audit_stats(state: &ProxyState) -> Value {
    let empty = json!({"totalCalls": 0, "successRate": 0, "avgDurationMs": 0, "topTools": []});
    let Some(pool) = audit_pool(state).await else {
        return empty;
    };
    let Ok(row) = sqlx::query("SELECT COUNT(*) AS total, AVG(CASE WHEN success = 1 THEN 1.0 ELSE 0.0 END) AS success_rate, AVG(duration_ms) AS avg_duration FROM redrouter_mcp_tool_audit WHERE created_at > datetime('now', '-24 hours')")
        .fetch_one(&pool)
        .await
    else {
        return empty;
    };
    let Ok(top) = sqlx::query("SELECT tool_name AS tool, COUNT(*) AS count FROM redrouter_mcp_tool_audit WHERE created_at > datetime('now', '-24 hours') GROUP BY tool_name ORDER BY count DESC LIMIT 10")
        .fetch_all(&pool)
        .await
    else {
        return empty;
    };
    let number = |column: &str| -> Value {
        row.try_get::<Option<f64>, _>(column)
            .ok()
            .flatten()
            .and_then(serde_json::Number::from_f64)
            .map_or(json!(0), Value::Number)
    };
    let top_tools: Vec<Value> = top
        .iter()
        .map(|row| {
            json!({
                "tool": row.try_get::<Option<String>, _>("tool").ok().flatten().unwrap_or_default(),
                "count": row.try_get::<i64, _>("count").unwrap_or(0),
            })
        })
        .collect();
    json!({
        "totalCalls": row.try_get::<i64, _>("total").unwrap_or(0),
        "successRate": number("success_rate"),
        "avgDurationMs": number("avg_duration"),
        "topTools": top_tools,
    })
}

// ---------------------------------------------------------------------------
// The tools
// ---------------------------------------------------------------------------

type Args = Map<String, Value>;

struct Tool {
    name: &'static str,
    description: &'static str,
    scopes: &'static [&'static str],
    source_endpoints: &'static [&'static str],
    schema: fn() -> Value,
    validate: fn(&Args) -> bool,
}

impl Tool {
    fn listing(&self) -> Value {
        json!({"name": self.name, "description": self.description, "inputSchema": (self.schema)()})
    }
}

/// What a tool returns, and how its call is audited.
struct Outcome {
    /// The result JSON, or the error message (`Error: ...`).
    result: Result<Value, String>,
    /// The audited input; the arguments when none.
    audit_input: Option<Value>,
    audit_output: Option<Value>,
    success: bool,
    error_code: Option<String>,
}

impl Outcome {
    fn ok(value: Value) -> Self {
        Self {
            audit_output: Some(value.clone()),
            result: Ok(value),
            audit_input: None,
            success: true,
            error_code: None,
        }
    }

    /// A result the legacy audits as unsuccessful.
    fn unsuccessful(self, code: Option<&str>) -> Self {
        Self {
            success: false,
            error_code: code.map(str::to_owned),
            ..self
        }
    }

    fn audit_input(self, input: Value) -> Self {
        Self {
            audit_input: Some(input),
            ..self
        }
    }

    fn audit_output(self, output: Value) -> Self {
        Self {
            audit_output: Some(output),
            ..self
        }
    }
}

/// Run a served tool.
async fn execute(name: &str, context: &ToolContext, args: &Args) -> Outcome {
    let principal = Some(context.principal.as_str());
    match name {
        "omniroute_ccr_store" => ccr_store(args, principal),
        "omniroute_ccr_retrieve" => ccr_retrieve(args, principal),
        "omniroute_ccr_inspect" => ccr_inspect(args, principal),
        "omniroute_ccr_list" => ccr_list(args, principal),
        "omniroute_ccr_delete" => ccr_delete(args, principal),
        _ => ccr_stats(principal),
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

fn hash_arg(args: &Args) -> &str {
    args.get("hash").and_then(Value::as_str).unwrap_or_default()
}

fn ccr_store(args: &Args, principal: Option<&str>) -> Outcome {
    let content = args
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let content_type = args
        .get("contentType")
        .and_then(Value::as_str)
        .map(crate::cursor_proto::js_trim);
    let stored = crate::compression_ccr::with_store(|store| {
        store.try_store(
            content,
            principal,
            crate::compression_ccr::StoreOptions {
                content_type,
                source: Some("mcp"),
                ttl_seconds: args.get("ttlSeconds").and_then(Value::as_f64),
            },
            now_ms(),
        )
    });
    // Legacy `buildCcrStoreAuditInput`: never the content.
    let audit_input = json!({
        "bytes": content.len(),
        "contentType": content_type,
        "ttlSeconds": args.get("ttlSeconds"),
    });
    match stored {
        crate::compression_ccr::Stored::Stored { hash, metadata } => Outcome::ok(json!({
            "stored": true,
            "reference": reference(&hash, &metadata["chars"]),
            "metadata": metadata
        }))
        .audit_input(audit_input),
        crate::compression_ccr::Stored::Rejected { reason } => {
            Outcome::ok(json!({"stored": false, "reason": reason}))
                .audit_input(audit_input)
                .unsuccessful(Some(reason))
        }
    }
}

fn ccr_retrieve(args: &Args, principal: Option<&str>) -> Outcome {
    let hash = hash_arg(args);
    let now = now_ms();
    crate::compression_ccr::with_store(|store| {
        let Some(metadata) = store.inspect(hash, principal, now) else {
            return Outcome::ok(json!({"found": false, "error": "CCR block not found or expired"}))
                .unsuccessful(Some("NOT_FOUND"));
        };
        let full = matches!(
            args.get("mode").and_then(Value::as_str),
            None | Some("full")
        );
        if full
            && metadata["bytes"].as_u64().unwrap_or(0)
                > crate::compression_ccr::MAX_MCP_FULL_BYTES as u64
        {
            return Outcome::ok(json!({
                "found": true,
                "tooLargeForFull": true,
                "metadata": metadata,
                "suggestedModes": ["head", "tail", "lines", "grep", "stats"]
            }));
        }
        let queried = store.handle_retrieve(&Value::Object(args.clone()), principal, now);
        let metadata = store.inspect(hash, principal, now).unwrap_or(metadata);
        match queried {
            Ok(content) => {
                let audited = json!({
                    "found": true,
                    "metadata": metadata,
                    "content": format!("[{} bytes]", content.len())
                });
                Outcome::ok(json!({"found": true, "metadata": metadata, "content": content}))
                    .audit_output(audited)
            }
            Err(error) => Outcome::ok(json!({"found": true, "metadata": metadata, "error": error}))
                .unsuccessful(Some("INVALID_QUERY")),
        }
    })
}

fn ccr_inspect(args: &Args, principal: Option<&str>) -> Outcome {
    let hash = hash_arg(args);
    let metadata =
        crate::compression_ccr::with_store(|store| store.inspect(hash, principal, now_ms()));
    match metadata {
        Some(metadata) => Outcome::ok(json!({
            "found": true,
            "reference": reference(hash, &metadata["chars"]),
            "metadata": metadata
        })),
        None => Outcome::ok(json!({"found": false})).unsuccessful(None),
    }
}

fn ccr_list(args: &Args, principal: Option<&str>) -> Outcome {
    let mut listed = crate::compression_ccr::with_store(|store| {
        store.list(
            principal,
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
    Outcome::ok(listed)
}

fn ccr_delete(args: &Args, principal: Option<&str>) -> Outcome {
    let hash = hash_arg(args);
    Outcome::ok(
        json!({"deleted": crate::compression_ccr::with_store(|store| {
            store.delete(hash, principal)
        })}),
    )
}

fn ccr_stats(principal: Option<&str>) -> Outcome {
    Outcome::ok(crate::compression_ccr::with_store(|store| {
        store.stats(principal, now_ms())
    }))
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
    },
    Tool {
        name: "omniroute_ccr_inspect",
        description: "Inspect metadata for a caller-owned CCR block without returning its content.",
        scopes: &["read:compression"],
        source_endpoints: &[],
        schema: || object_schema(json!({"hash": hash_schema()}), &["hash"]),
        validate: |args| valid_hash(args.get("hash")),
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
    },
    Tool {
        name: "omniroute_ccr_delete",
        description: "Delete a caller-owned block from the in-memory CCR store.",
        scopes: &["write:compression"],
        source_endpoints: &[],
        schema: || object_schema(json!({"hash": hash_schema()}), &["hash"]),
        validate: |args| valid_hash(args.get("hash")),
    },
    Tool {
        name: "omniroute_ccr_stats",
        description: "Return caller-scoped CCR entry and byte usage, lifecycle counters, and in-memory store limits.",
        scopes: &["read:compression"],
        source_endpoints: &[],
        schema: || object_schema(json!({}), &[]),
        validate: |_| true,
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
    #[serde(rename = "enforceScopes")]
    enforce_scopes: Option<bool>,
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

async fn settings_view(state: &ProxyState, control: &ControlPlane) -> Value {
    let (enabled, transport) = {
        let settings = control.0.global_settings.read().await;
        (settings.mcp_enabled(), settings.mcp_transport().to_owned())
    };
    json!({
        "enabled": enabled,
        "transport": transport,
        "enforceScopes": scopes_enforced(state).await
    })
}

/// `GET /api/settings/mcp`.
pub async fn get_settings(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = mcp_admin!(state, headers);
    Json(settings_view(&state, &control).await).into_response()
}

/// `PUT /api/settings/mcp`: the switch, the transport and per-tool scope
/// enforcement.
pub async fn put_settings(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = mcp_admin!(state, headers);
    let Ok(patch) = serde_json::from_slice::<SettingsPatch>(&body) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Expected {\"enabled\": boolean, \"transport\": \"stdio\" | \"sse\" | \"streamable-http\", \"enforceScopes\": boolean}",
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
    if let Some(enforce) = patch.enforce_scopes {
        updates.push((
            crate::global_settings::MCP_ENFORCE_SCOPES,
            Value::Bool(enforce),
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
    Json(settings_view(&state, &control).await).into_response()
}

/// `GET /api/mcp/audit` query (legacy route parameters).
#[derive(Default, Deserialize)]
pub struct AuditQuery {
    limit: Option<String>,
    offset: Option<String>,
    tool: Option<String>,
    success: Option<String>,
    #[serde(rename = "apiKeyId")]
    api_key_id: Option<String>,
}

/// JavaScript `Number.parseInt(value, 10)`, the fallback when it is `NaN`.
fn parse_int(raw: Option<&str>, fallback: i64) -> i64 {
    let Some(raw) = raw else {
        return fallback;
    };
    let trimmed = crate::cursor_proto::js_trim_start(raw);
    let (negative, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return fallback;
    }
    let value = digits[..end].parse::<i64>().unwrap_or(i64::MAX);
    if negative {
        -value
    } else {
        value
    }
}

/// `GET /api/mcp/audit`: the tool audit trail, newest first (management
/// auth; the `mcp:connect` scope does not open it).
pub async fn audit(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<AuditQuery>,
) -> Response {
    let _ = mcp_admin!(state, headers);
    // Legacy `queryAuditEntries` bounds.
    let limit = parse_int(query.limit.as_deref(), 50).clamp(1, 500);
    let offset = parse_int(query.offset.as_deref(), 0).max(0);
    let filter = AuditFilter {
        tool: query
            .tool
            .as_deref()
            .map(crate::cursor_proto::js_trim)
            .filter(|tool| !tool.is_empty())
            .map(str::to_owned),
        success: match query.success.as_deref() {
            Some("true" | "1") => Some(true),
            Some("false" | "0") => Some(false),
            _ => None,
        },
        api_key_id: query
            .api_key_id
            .as_deref()
            .map(crate::cursor_proto::js_trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
    };
    Json(query_audit(&state, &filter, limit, offset).await).into_response()
}

/// `GET /api/mcp/audit/stats`: the last 24 hours of tool calls.
pub async fn audit_stats_route(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let _ = mcp_admin!(state, headers);
    Json(audit_stats(&state).await).into_response()
}

/// `GET /api/mcp/status`: the switch, the transport, the HTTP sessions and
/// the last 24 hours of tool calls (the `mcp:connect` scope opens it).
pub async fn status(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = state.control_plane.clone() else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if let Err(response) = authenticate(&state, &control, &headers).await {
        return response;
    }
    let (enabled, transport) = {
        let settings = control.0.global_settings.read().await;
        (settings.mcp_enabled(), settings.mcp_transport().to_owned())
    };
    let http_transport = {
        let mut sessions = sessions();
        let now = now_ms();
        sessions.sweep(now);
        sessions.status(now)
    };
    let now = now_ms();
    let (heartbeat, stdio_online) = {
        let sessions = sessions();
        match &sessions.stdio {
            Some(peer) => (
                json!({
                    "pid": peer.pid,
                    "startedAt": proxy_registry::iso(peer.started_at),
                    "lastHeartbeatAt": proxy_registry::iso(peer.last_seen),
                    "version": env!("CARGO_PKG_VERSION"),
                    "transport": "stdio",
                    "toolCount": TOOLS.len(),
                    "pidAlive": peer.fresh(now),
                    "heartbeatAgeMs": (now - peer.last_seen).max(0),
                    "uptimeMs": (now - peer.started_at).max(0),
                }),
                peer.fresh(now),
            ),
            None => (Value::Null, false),
        }
    };
    // The stdio bridge's heartbeat, else legacy `isMcpHttpTransportReady`.
    let online = enabled
        && match transport.as_str() {
            "stdio" => stdio_online,
            other => matches!(other, "sse" | "streamable-http"),
        };
    let stats = audit_stats(&state).await;
    let last = query_audit(&state, &AuditFilter::default(), 1, 0).await;
    let last_call = &last["entries"][0];
    Json(json!({
        "status": if online { "online" } else { "offline" },
        "online": online,
        "enabled": enabled,
        "transport": transport,
        "scopesEnforced": scopes_enforced(&state).await,
        "heartbeatPath": null,
        "heartbeat": heartbeat,
        "httpTransport": http_transport,
        "activity": {
            "totalCalls24h": stats["totalCalls"],
            "successRate": stats["successRate"],
            "avgDurationMs": stats["avgDurationMs"],
            "topTools": stats["topTools"],
            "lastCallAt": last_call.get("createdAt").filter(|at| at.as_str().is_some_and(|at| !at.is_empty())),
            "lastCallTool": last_call.get("toolName").filter(|tool| tool.as_str().is_some_and(|tool| !tool.is_empty())),
        },
    }))
    .into_response()
}

/// zod `z.number().int().positive()` (with an optional maximum), optional.
fn optional_positive(body: &Value, key: &str, max: f64) -> bool {
    body.get(key).is_none_or(|value| {
        value
            .as_f64()
            .is_some_and(|number| number.fract() == 0.0 && number > 0.0 && number <= max)
    })
}

/// Legacy `RetrieveRequestSchema`.
fn valid_retrieve_request(body: &Value) -> bool {
    body.is_object()
        && body
            .get("hash")
            .and_then(Value::as_str)
            .is_some_and(|hash| (6..=64).contains(&hash.encode_utf16().count()))
        && body.get("mode").is_none_or(|mode| {
            mode.as_str().is_some_and(|mode| {
                ["full", "head", "tail", "lines", "grep", "stats"].contains(&mode)
            })
        })
        && optional_positive(body, "n", 10_000.0)
        && optional_positive(body, "start", f64::MAX)
        && optional_positive(body, "end", f64::MAX)
        && body.get("pattern").is_none_or(|pattern| {
            pattern
                .as_str()
                .is_some_and(|pattern| pattern.encode_utf16().count() <= 512)
        })
        && body.get("unique").is_none_or(Value::is_boolean)
}

/// `POST /api/compression/retrieve` (legacy management route): an anonymous
/// CCR block, whole or queried, from the store or its durable tier. Blocks
/// stored for a client key or an MCP session are not visible here.
pub async fn compression_retrieve(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let _ = mcp_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid JSON body"})),
        )
            .into_response();
    };
    if !valid_retrieve_request(&body) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid request"})),
        )
            .into_response();
    }
    let hash = body["hash"].as_str().unwrap_or_default();
    let Some(block) = crate::compression_ccr::retrieve_durable(hash, None, now_ms()).await else {
        return Json(json!({"found": false})).into_response();
    };
    Json(match body.get("mode").and_then(Value::as_str) {
        None | Some("full") => json!({"found": true, "block": block}),
        Some(_) => match crate::compression_ccr::query_block(&block, &body) {
            Ok(content) => json!({"found": true, "block": content}),
            Err(error) => json!({"found": true, "error": error}),
        },
    })
    .into_response()
}

/// `POST /api/mcp/stdio`: the JSON-RPC messages a `red-routerd mcp-stdio`
/// bridge relays from its standard input (the legacy stdio transport). It
/// takes the MCP credentials and needs `mcp_enabled` with `mcp_transport`
/// set to `stdio`; each call refreshes the bridge's heartbeat, and the
/// replies come back as one JSON body (202 for notifications alone). The
/// admin's CCR blocks belong to the bridge process.
pub async fn post_stdio(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match admit(&state, &headers, "stdio").await {
        Ok(caller) => caller,
        Err(response) => return response,
    };
    let Some(session) = headers
        .get(STDIO_SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|session| !session.is_empty() && session.len() <= 128)
        .map(str::to_owned)
    else {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            -32000,
            "Bad Request: x-mcp-stdio-session header is required",
            None,
        );
    };
    if body.len() > MAX_BODY_BYTES {
        return rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            -32000,
            "Request body too large",
            None,
        );
    }
    let pid = headers
        .get(STDIO_PID_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u32>().ok());
    let now = now_ms();
    {
        let mut sessions = sessions();
        match sessions.stdio.as_mut() {
            Some(peer) if peer.session == session => {
                peer.last_seen = now;
                peer.pid = pid.or(peer.pid);
            }
            _ => {
                sessions.stdio = Some(StdioPeer {
                    session: session.clone(),
                    pid,
                    started_at: now,
                    last_seen: now,
                });
            }
        }
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            -32700,
            "Parse error: Invalid JSON",
            None,
        );
    };
    let (batch, messages) = match parsed {
        Value::Array(messages) => (true, messages),
        message => (false, vec![message]),
    };
    if messages.is_empty() || !messages.iter().all(valid_message) {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            -32700,
            "Parse error: Invalid JSON-RPC message",
            None,
        );
    }
    let context = ToolContext {
        state: state.clone(),
        principal: caller
            .key_id
            .clone()
            .unwrap_or_else(|| format!("stdio:{session}")),
        session_id: Some(session),
        caller,
    };
    let mut replies = Vec::new();
    for message in &messages {
        if let Some(reply) = handle_message(message, &context).await {
            replies.push(reply);
        }
    }
    match replies.len() {
        0 => StatusCode::ACCEPTED.into_response(),
        1 if !batch => Json(replies.remove(0)).into_response(),
        _ => Json(Value::Array(replies)).into_response(),
    }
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
        let state = crate::ProxyState::new(
            "http://127.0.0.1:1/v1/chat/completions",
            "mcp-unit-client-key-1234567890",
            "placeholder",
            true,
        )
        .await
        .unwrap();
        let context = |principal: &str| ToolContext {
            state: state.clone(),
            caller: Caller {
                key_id: Some(principal.to_owned()),
                scopes: Vec::new(),
            },
            principal: principal.to_owned(),
            session_id: None,
        };
        let call = |name: &str, arguments: Value, principal: &'static str| {
            let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
            let context = context(principal);
            async move { handle_message(&message, &context).await.unwrap() }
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
        let listed = handle_message(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            &context("k"),
        )
        .await
        .unwrap();
        assert_eq!(
            listed["result"]["tools"].as_array().unwrap().len(),
            TOOLS.len()
        );
    }

    #[test]
    fn scopes_match_exactly_or_by_wildcard() {
        assert!(scope_matches("read:health", "read:health"));
        assert!(scope_matches("*", "write:combos"));
        assert!(scope_matches("read:*", "read:compression"));
        assert!(!scope_matches("read:*", "write:compression"));
        assert!(!scope_matches("read:health", "read:combos"));
        assert_eq!(
            meta_scopes(Some(
                &json!({"auth": {"scopes": [" read:cache ", "", "read:cache", 4]}})
            )),
            ["read:cache"]
        );
        assert_eq!(
            meta_scopes(Some(&json!({"scopes": [], "omniroute": {"scopes": ["x"]}}))),
            ["x"]
        );
        assert!(is_key_scope("mcp:connect") && is_key_scope("pricing:write"));
        assert!(!is_key_scope("manage"));
    }

    #[test]
    fn audit_summaries_truncate_at_200_utf16_units() {
        assert_eq!(summarize_output(None), "(null)");
        assert_eq!(summarize_output(Some(&json!("short"))), "short");
        assert_eq!(summarize_output(Some(&json!({"a": 1}))), "{\"a\":1}");
        let long = "é".repeat(250);
        let summary = summarize_output(Some(&json!(long)));
        assert_eq!(summary.chars().count(), 201);
        assert!(summary.ends_with('…'));
        assert_eq!(hash_input(&json!({})).len(), 64);
        assert_eq!(parse_int(Some(" 12abc"), 50), 12);
        assert_eq!(parse_int(Some("-3"), 50), -3);
        assert_eq!(parse_int(Some(""), 50), 50);
        assert_eq!(parse_int(None, 7), 7);
    }
}
