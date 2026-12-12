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
//! back to the session); the proxied tools (`omniroute_route_request`,
//! `_web_search`, `_x_search`, `_web_fetch`, `_sync_pricing`, `_cache_stats`, `_cache_flush`)
//! call the router's own routes in process as the caller (its credentials,
//! else `OMNIROUTE_API_KEY`, as the legacy `omniRouteFetch`) and shape the
//! answer like the legacy handlers; the memory tools (`omniroute_memory_*`)
//! read and write the caller key's memories (an admin names the owner with
//! `apiKeyId`, else `mcp`). The catalog tools (`mcp_catalog`: health, combos,
//! quota, cost and session reports, route simulation and explanation, the
//! budget guard, routing strategy, combo tests, provider metrics, the
//! compression settings and statistics, combo metrics and creation, the
//! models catalog, resilience profiles, the database check, the fastest
//! model ranking, the 1proxy tools and the tool search) read and write native state with
//! the legacy result shapes. The other legacy tools (`UNPORTED_TOOLS`) are
//! refused by name.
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
//! which relays its standard input to `POST /api/mcp/stdio` whatever
//! `mcp_enabled` and `mcp_transport` say, as the legacy stdio process
//! ignores both; its heartbeat is the stdio liveness `/api/mcp/status`
//! reports.
//!
//! Deliberate differences: no prompts or resources, argument validation
//! answers one generic message instead of the zod issue list, result JSON
//! and the hashed audit input have sorted keys, and the stdio transport
//! reports its liveness in memory instead of `mcp-heartbeat.json`.

use super::*;
use crate::usage_store::{Dialect, Query as AuditSql, Session as AuditSession};
use axum::body::{Body, Bytes};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::watch;

#[path = "mcp_catalog.rs"]
mod catalog;
#[path = "mcp_local_corpus.rs"]
mod corpus;
pub use catalog::{agent_skill, agent_skill_raw, agent_skills, agent_skills_coverage};
#[path = "mcp_radar.rs"]
mod radar;
pub(crate) use radar::local::imported_row as imported_radar_row;
pub use radar::local::{
    delete_radar_local_state, radar_local_state, radar_status, update_radar_local_state,
};
pub(crate) use radar::CREATE_RADAR;
pub(crate) use radar::{encrypt_radar_supporter_key, valid_radar_supporter_key};
pub use radar::{
    radar_catalog, radar_intel, radar_offers, radar_referrals, radar_settings, sync_radar,
    sync_radar_all, sync_radar_intel, sync_radar_offers, update_radar_settings,
};

/// Start the clock the health tool's `uptime` reads (legacy
/// `process.uptime()`); the daemon calls it once at startup.
pub fn mark_process_start() {
    LazyLock::force(&catalog::PROCESS_STARTED);
}

/// Every served tool: the proxied, CCR and memory tools, then the catalog.
fn served_tools() -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().chain(catalog::tools())
}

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
/// The wildcard tool scopes legacy keys hold (`*` grants every tool
/// scope, `read:*` every read scope; neither grants management access).
pub(crate) const MCP_WILDCARD_SCOPES: [&str; 2] = ["*", "read:*"];
/// Whether a client key may hold this scope: the MCP connect scope, the
/// legacy tool scopes and their wildcards, and the inline scopes of the
/// served tools (`read:memory`, `write:memory`).
pub(crate) fn is_key_scope(scope: &str) -> bool {
    scope == MCP_CONNECT_SCOPE
        || MCP_SCOPES.contains(&scope)
        || MCP_WILDCARD_SCOPES.contains(&scope)
        || served_tools().any(|tool| tool.scopes.contains(&scope))
}

/// The tool audit trail (legacy migration `002`, `mcp_tool_audit`).
pub(crate) const CREATE_AUDIT: &str = "CREATE TABLE IF NOT EXISTS redrouter_mcp_tool_audit (id INTEGER PRIMARY KEY AUTOINCREMENT, tool_name TEXT NOT NULL, input_hash TEXT, output_summary TEXT, duration_ms INTEGER, api_key_id TEXT, success INTEGER DEFAULT 1, error_code TEXT, created_at TEXT DEFAULT (datetime('now')))";
pub(crate) const CREATE_AUDIT_POSTGRES: &str = "CREATE TABLE IF NOT EXISTS redrouter_mcp_tool_audit (id BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, tool_name TEXT NOT NULL, input_hash TEXT, output_summary TEXT, duration_ms BIGINT, api_key_id TEXT, success BIGINT DEFAULT 1, error_code TEXT, created_at TEXT)";
pub(crate) const CREATE_AUDIT_REDDB: &str = "CREATE TABLE IF NOT EXISTS redrouter_mcp_tool_audit (id BIGINT PRIMARY KEY, tool_name TEXT NOT NULL, input_hash TEXT, output_summary TEXT, duration_ms BIGINT, api_key_id TEXT, success BIGINT, error_code TEXT, occurred_at_ms TIMESTAMP_MS)";
pub(crate) const CREATE_AUDIT_REDDB_TIME_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_mcp_tool_audit_time ON redrouter_mcp_tool_audit (occurred_at_ms, id)";
pub(crate) const CREATE_AUDIT_TOOL_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_mcp_tool_audit_tool ON redrouter_mcp_tool_audit (tool_name)";
pub(crate) const CREATE_AUDIT_CREATED_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_mcp_tool_audit_created ON redrouter_mcp_tool_audit (created_at)";
pub(crate) const CREATE_AUDIT_KEY_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_mcp_tool_audit_key ON redrouter_mcp_tool_audit (api_key_id)";
pub(crate) const AUDIT_INDEXES: [&str; 3] = [
    CREATE_AUDIT_TOOL_INDEX,
    CREATE_AUDIT_CREATED_INDEX,
    CREATE_AUDIT_KEY_INDEX,
];
/// The served tools the legacy never audits (its grouped memory tools).
const UNAUDITED_TOOLS: [&str; 3] = [
    "omniroute_memory_search",
    "omniroute_memory_add",
    "omniroute_memory_clear",
];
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

const RTK: &str = "RTK raw-output retention is not ported, so there are no samples to mine";
const NOTION: &str = "the Notion integration is not ported (no native Notion credentials)";
const OBSIDIAN: &str =
    "the Obsidian integration is not ported (no native Obsidian vault or sync settings)";
/// RTK sample mining plus the Notion and Obsidian integrations require
/// settings or retained data that the cutover explicitly refuses.
const UNPORTED_TOOLS: [(&str, &str); 30] = [
    ("omniroute_rtk_discover", RTK),
    ("omniroute_rtk_learn", RTK),
    ("notion_append_blocks", NOTION),
    ("notion_get_database", NOTION),
    ("notion_get_page", NOTION),
    ("notion_list_block_children", NOTION),
    ("notion_query_database", NOTION),
    ("notion_search", NOTION),
    ("obsidian_append_note", OBSIDIAN),
    ("obsidian_check_status", OBSIDIAN),
    ("obsidian_delete_note", OBSIDIAN),
    ("obsidian_execute_command", OBSIDIAN),
    ("obsidian_get_active_file", OBSIDIAN),
    ("obsidian_get_document_map", OBSIDIAN),
    ("obsidian_get_note_metadata", OBSIDIAN),
    ("obsidian_get_periodic_note", OBSIDIAN),
    ("obsidian_get_tags", OBSIDIAN),
    ("obsidian_list_commands", OBSIDIAN),
    ("obsidian_list_vault", OBSIDIAN),
    ("obsidian_move_note", OBSIDIAN),
    ("obsidian_open_file", OBSIDIAN),
    ("obsidian_patch_note", OBSIDIAN),
    ("obsidian_read_note", OBSIDIAN),
    ("obsidian_search_simple", OBSIDIAN),
    ("obsidian_search_structured", OBSIDIAN),
    ("obsidian_sync_conflicts", OBSIDIAN),
    ("obsidian_sync_resolve_conflict", OBSIDIAN),
    ("obsidian_sync_status", OBSIDIAN),
    ("obsidian_sync_trigger", OBSIDIAN),
    ("obsidian_write_note", OBSIDIAN),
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
    // The legacy stdio process serves whatever the HTTP transport switches say.
    if route_transport == "stdio" {
        return Ok(caller);
    }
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
        forwarded: forwarded_headers(&parts.headers),
        connect_info: parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .copied(),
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
    /// The caller's credentials for in-process API calls.
    pub(crate) forwarded: HeaderMap,
    pub(crate) connect_info: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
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
            json!({"tools": served_tools().map(Tool::listing).collect::<Vec<_>>()}),
        ),
        "tools/call" => {
            let name = params
                .and_then(|params| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(tool) = served_tools().find(|tool| tool.name == name) else {
                let message = match UNPORTED_TOOLS.iter().find(|(tool, _)| *tool == name) {
                    Some((_, reason)) => format!(
                        "MCP error -32602: Tool {name} is not available in this router: {reason}"
                    ),
                    None => format!("MCP error -32602: Tool {name} not found"),
                };
                return Some(fail(id, -32602, &message));
            };
            let empty = Map::new();
            let supplied = params.and_then(|params| params.get("arguments"));
            let arguments = supplied.and_then(Value::as_object).unwrap_or(&empty);
            // A malformed argument list must not run a mutating tool with
            // defaults. The MCP SDK accepts an absent object, not an array.
            if supplied.is_some_and(|value| !value.is_object()) || !(tool.validate)(arguments) {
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
            if outcome.audited && !UNAUDITED_TOOLS.contains(&tool.name) {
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
            }
            reply(
                id,
                match outcome.result {
                    Ok(result) => json!({"content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&result).unwrap_or_default()
                    }]}),
                    Err(message) if outcome.plain => error_content(&message),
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

async fn audit_session(state: &ProxyState) -> Result<Option<AuditSession>, &'static str> {
    let Some(control) = state.control_plane.as_ref() else {
        return Ok(None);
    };
    if control.0.native_usage.read().await.is_none()
        || !matches!(
            control.0.database.as_ref(),
            crate::storage::Database::Sql(_) | crate::storage::Database::Remote(_)
        )
    {
        return Ok(None);
    }
    AuditSession::read(&control.0.database).await.map(Some)
}

fn audit_timestamp(timestamp_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(timestamp_ms)
        .unwrap_or_default()
        .format("%F %T%.3f")
        .to_string()
}

/// An audit failure never changes the outcome of a tool call.
async fn record_call(state: &ProxyState, record: AuditRecord<'_>) {
    let result = async {
        let Some(mut db) = audit_session(state).await? else {
            return Ok(());
        };
        let red = db.dialect() == Dialect::Red;
        let sql = if red {
            "INSERT INTO redrouter_mcp_tool_audit (tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code, occurred_at_ms, id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (id) DO NOTHING"
        } else {
            "INSERT INTO redrouter_mcp_tool_audit (tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)"
        };
        let input = hash_input(record.input);
        let summary = summarize_output(record.output);
        let timestamp = now_ms();
        let created = audit_timestamp(timestamp);
        for _ in 0..4 {
            let query = AuditSql::new(sql)
                .bind(record.tool)
                .bind(&input)
                .bind(&summary)
                .bind(record.duration_ms)
                .bind(record.api_key_id)
                .bind(i64::from(record.success))
                .bind(record.error_code.filter(|code| !code.is_empty()));
            let query = if red {
                // Keep the numeric ID exact for JavaScript clients. A duplicate
                // explicitly acknowledges zero rows and can safely be retried.
                let mut entropy = [0_u8; 8];
                getrandom::fill(&mut entropy).map_err(|_| "cannot allocate MCP audit ID")?;
                query.bind(timestamp).bind((i64::from_le_bytes(entropy) & ((1_i64 << 52) - 1)) + 1)
            } else {
                query.bind(&created)
            };
            if query.execute(&mut db).await? == 1 {
                return Ok(());
            }
        }
        Err("cannot allocate MCP audit ID")
    }.await;
    if result.is_err() {
        eprintln!("Rust MCP audit write failed");
    }
}

#[derive(Default)]
struct AuditFilter {
    tool: Option<String>,
    success: Option<bool>,
    api_key_id: Option<String>,
}

impl AuditFilter {
    fn apply(&self, query: &mut AuditSql) {
        let mut conjunction = " WHERE ";
        if let Some(tool) = &self.tool {
            query.push(conjunction).push("tool_name = ").push_bind(tool);
            conjunction = " AND ";
        }
        if let Some(success) = self.success {
            query
                .push(conjunction)
                .push("success = ")
                .push_bind(i64::from(success));
            conjunction = " AND ";
        }
        if let Some(id) = &self.api_key_id {
            query.push(conjunction).push("api_key_id = ").push_bind(id);
        }
    }
}

async fn query_audit(
    state: &ProxyState,
    filter: &AuditFilter,
    limit: i64,
    offset: i64,
) -> Result<Value, &'static str> {
    let Some(mut db) = audit_session(state).await? else {
        return Ok(json!({"entries": [], "total": 0, "limit": limit, "offset": offset}));
    };
    let mut count = AuditSql::new("SELECT COUNT(*) AS total FROM redrouter_mcp_tool_audit");
    filter.apply(&mut count);
    let total: i64 = count.fetch_one(&mut db).await?.get("total")?;
    let time = audit_time_column(db.dialect());
    let mut query = AuditSql::new(format!("SELECT id, tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code, {time} FROM redrouter_mcp_tool_audit"));
    filter.apply(&mut query);
    query
        .push(&format!(" ORDER BY {time} DESC, id DESC LIMIT "))
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);
    let rows = query.fetch_all(&mut db).await?;
    let entries = rows
        .iter()
        .map(|row| {
            let created = if db.dialect() == Dialect::Red {
                row.get::<Option<i64>>(time)?.map(audit_timestamp)
            } else {
                row.get::<Option<String>>(time)?
            };
            Ok(json!({
                "id": row.get::<i64>("id")?,
                "toolName": row.get::<String>("tool_name")?,
                "inputHash": row.get::<Option<String>>("input_hash")?.unwrap_or_default(),
                "outputSummary": row.get::<Option<String>>("output_summary")?.unwrap_or_default(),
                "durationMs": row.get::<Option<i64>>("duration_ms")?.unwrap_or(0),
                "apiKeyId": row.get::<Option<String>>("api_key_id")?,
                "success": row.get::<Option<i64>>("success")? == Some(1),
                "errorCode": row.get::<Option<String>>("error_code")?,
                "createdAt": created.unwrap_or_default(),
            }))
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    Ok(json!({"entries": entries, "total": total, "limit": limit, "offset": offset}))
}

fn audit_time_column(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Red {
        "occurred_at_ms"
    } else {
        "created_at"
    }
}

/// Audit totals and tool frequencies over the last 24 hours.
async fn audit_stats(state: &ProxyState) -> Result<Value, &'static str> {
    let Some(mut db) = audit_session(state).await? else {
        return Ok(json!({"totalCalls": 0, "successRate": 0, "avgDurationMs": 0, "topTools": []}));
    };
    let since = now_ms().saturating_sub(86_400_000);
    let dialect = db.dialect();
    let time = audit_time_column(dialect);
    let filter = |sql| {
        if dialect == Dialect::Red {
            AuditSql::new(sql).bind(since)
        } else {
            AuditSql::new(sql).bind(audit_timestamp(since))
        }
    };
    let success = db.dialect().sum("CASE WHEN success = 1 THEN 1 ELSE 0 END");
    let duration = db.dialect().sum("duration_ms");
    let row = filter(format!("SELECT COUNT(*) AS total, {success} AS successes, COUNT(duration_ms) AS timed, {duration} AS duration FROM redrouter_mcp_tool_audit WHERE {time} > $1"))
        .fetch_one(&mut db).await?;
    let top = filter(format!("SELECT tool_name, COUNT(*) AS total FROM redrouter_mcp_tool_audit WHERE {time} > $1 GROUP BY tool_name ORDER BY total DESC, tool_name ASC LIMIT 10"))
        .fetch_all(&mut db).await?;
    let top_tools = top
        .iter()
        .map(|row| {
            Ok(json!({"tool": row.get::<String>("tool_name")?, "count": row.get::<i64>("total")?}))
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    let total: i64 = row.get("total")?;
    let timed: i64 = row.get("timed")?;
    Ok(json!({
        "totalCalls": total,
        "successRate": row.sum("successes")? as f64 / total.max(1) as f64,
        "avgDurationMs": row.sum("duration")? as f64 / timed.max(1) as f64,
        "topTools": top_tools,
    }))
}

fn audit_response(result: Result<Value, &'static str>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(_) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "MCP audit storage unavailable",
        ),
    }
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
    /// The error is the whole text (no `Error: ` prefix).
    plain: bool,
    /// Whether the call is audited (the legacy skips some early answers).
    audited: bool,
}

impl Outcome {
    fn ok(value: Value) -> Self {
        Self {
            audit_output: Some(value.clone()),
            result: Ok(value),
            audit_input: None,
            success: true,
            error_code: None,
            plain: false,
            audited: true,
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
        "omniroute_ccr_stats" => ccr_stats(principal),
        "omniroute_route_request" => route_request(context, args).await,
        "omniroute_web_search" => web_search(context, args).await,
        "omniroute_x_search" => x_search(context, args).await,
        "omniroute_web_fetch" => web_fetch(context, args).await,
        "omniroute_sync_pricing" => sync_pricing(context, args).await,
        radar::NAME => radar::get_mcp_radar_catalog(context, args).await,
        "local_corpus_status" | "local_corpus_search" | "local_corpus_read" => {
            corpus::execute(name, context, args).await
        }
        "omniroute_cache_stats" => cache_stats(context).await,
        "omniroute_cache_flush" => cache_flush(context, args).await,
        "omniroute_memory_search" => memory_search(context, args).await,
        "omniroute_memory_add" => memory_add(context, args).await,
        "omniroute_memory_clear" => memory_clear(context, args).await,
        _ => catalog::execute(name, context, args).await,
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

// ---------------------------------------------------------------------------
// In-process API calls (legacy `omniRouteFetch`)
// ---------------------------------------------------------------------------

/// Legacy `MCP_FETCH_TIMEOUT_MS` and `MCP_UPSTREAM_FETCH_TIMEOUT_MS`.
const MANAGEMENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const UPSTREAM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// Legacy `handleXSearch` timeout.
const X_SEARCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const MAX_API_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// The credentials an in-process API call presents (legacy
/// `getMcpHttpAuthHeadersForInternalFetch` over the `OMNIROUTE_API_KEY`
/// fallback): the caller's own `Authorization`, cookie and `x-api-key` (with
/// `anthropic-version`) win over the environment key.
fn forwarded_headers(headers: &HeaderMap) -> HeaderMap {
    let mut forwarded = HeaderMap::new();
    if let Some(value) = std::env::var("OMNIROUTE_API_KEY")
        .ok()
        .filter(|key| !key.is_empty())
        .and_then(|key| HeaderValue::from_str(&format!("Bearer {key}")).ok())
    {
        forwarded.insert(header::AUTHORIZATION, value);
    }
    let present = |name: &str| {
        headers
            .get(name)
            .filter(|value| !value.as_bytes().trim_ascii().is_empty())
            .cloned()
    };
    if let Some(value) = present("authorization") {
        forwarded.insert(header::AUTHORIZATION, value);
    }
    if let Some(value) = present("cookie") {
        forwarded.insert(header::COOKIE, value);
    }
    if let (Some(key), Some(version)) = (present("x-api-key"), present("anthropic-version")) {
        forwarded.insert(header::HeaderName::from_static("x-api-key"), key);
        forwarded.insert(
            header::HeaderName::from_static("anthropic-version"),
            version,
        );
    }
    forwarded
}

/// Call one of the router's own routes as the caller and read its JSON;
/// a non-2xx answer is the legacy `RedRouter API error [status]: body`.
async fn api(
    context: &ToolContext,
    method: axum::http::Method,
    path: &str,
    body: Option<&Value>,
    timeout: std::time::Duration,
) -> Result<Value, String> {
    use tower::ServiceExt;
    let mut request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .body(Body::from(body.map(Value::to_string).unwrap_or_default()))
        .map_err(|error| error.to_string())?;
    *request.headers_mut() = context.forwarded.clone();
    if body.is_some() {
        request.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
    }
    if let Some(connect_info) = context.connect_info {
        request.extensions_mut().insert(connect_info);
    }
    let response = match tokio::time::timeout(
        timeout,
        crate::router(context.state.clone()).oneshot(request),
    )
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(never)) => match never {},
        Err(_) => return Err("The operation was aborted due to timeout".to_owned()),
    };
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_API_RESPONSE_BYTES)
        .await
        .map_err(|error| error.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "RedRouter API error [{}]: {}",
            status.as_u16(),
            String::from_utf8_lossy(&bytes)
        ));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| "RedRouter API answered with invalid JSON".to_owned())
}

/// A proxied tool's outcome: the result, or the error the legacy audits
/// with its message as the error code.
fn proxied(result: Result<Value, String>) -> Outcome {
    match result {
        Ok(value) => Outcome::ok(value),
        Err(message) => Outcome {
            result: Err(message.clone()),
            audit_input: None,
            audit_output: None,
            success: false,
            error_code: Some(message),
            plain: false,
            audited: true,
        },
    }
}

fn number_or(value: &Value, fallback: f64) -> Value {
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .map_or_else(|| json!(fallback), |_| value.clone())
}

fn string_or(value: &Value, fallback: &str) -> Value {
    match value {
        Value::String(_) => value.clone(),
        _ => json!(fallback),
    }
}

fn record(value: &Value) -> &Value {
    static EMPTY: LazyLock<Value> = LazyLock::new(|| json!({}));
    if value.is_object() {
        value
    } else {
        LazyLock::force(&EMPTY)
    }
}

/// Legacy `handleRouteRequest`: one non-streaming chat completion.
async fn route_request(context: &ToolContext, args: &Args) -> Outcome {
    let started = std::time::Instant::now();
    let model = args
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let messages = args.get("messages").cloned().unwrap_or_else(|| json!([]));
    let message_count = messages.as_array().map_or(0, Vec::len);
    let mut body = json!({"model": model, "messages": messages, "stream": false});
    if let Some(combo) = args
        .get("combo")
        .and_then(Value::as_str)
        .filter(|combo| !combo.is_empty())
    {
        body["x-combo"] = json!(combo);
    }
    let audit_input = json!({"model": model, "messageCount": message_count});
    let raw = match api(
        context,
        axum::http::Method::POST,
        "/v1/chat/completions",
        Some(&body),
        UPSTREAM_TIMEOUT,
    )
    .await
    {
        Ok(raw) => raw,
        Err(message) => return proxied(Err(message)).audit_input(json!({"model": model})),
    };
    let raw = record(&raw);
    let message = record(&raw["choices"][0]["message"]);
    let usage = record(&raw["usage"]);
    let latency = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    let routing = json!({
        "provider": string_or(&raw["provider"], "unknown"),
        "combo": raw.get("combo").cloned().unwrap_or(Value::Null),
        "fallbacksTriggered": number_or(&raw["fallbacksTriggered"], 0.0),
        "cost": number_or(&raw["cost"], 0.0),
        "latencyMs": latency,
        "routingExplanation": string_or(&raw["routingExplanation"], "Request routed through primary provider"),
    });
    Outcome::ok(json!({
        "response": {
            "content": string_or(&message["content"], ""),
            "model": string_or(&raw["model"], model),
            "tokens": {
                "prompt": number_or(&usage["prompt_tokens"], 0.0),
                "completion": number_or(&usage["completion_tokens"], 0.0),
            },
        },
        "routing": routing.clone(),
    }))
    .audit_input(audit_input)
    .audit_output(routing)
}

/// Legacy `handleWebSearch`.
async fn web_search(context: &ToolContext, args: &Args) -> Outcome {
    let mut body = json!({
        "query": args.get("query"),
        "max_results": args.get("max_results").cloned().unwrap_or(json!(5)),
        "search_type": args.get("search_type").cloned().unwrap_or(json!("web")),
    });
    if let Some(provider) = args
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.is_empty())
    {
        body["provider"] = json!(provider);
    }
    proxied(
        api(
            context,
            axum::http::Method::POST,
            "/v1/search",
            Some(&body),
            UPSTREAM_TIMEOUT,
        )
        .await,
    )
}

/// Legacy `handleXSearch`.
async fn x_search(context: &ToolContext, args: &Args) -> Outcome {
    let body = json!({
        "query": args.get("query"),
        "max_results": args.get("max_results").cloned().unwrap_or(json!(5)),
        "search_type": "x",
        "provider": args.get("provider").cloned().unwrap_or(json!("x-search")),
    });
    proxied(
        api(
            context,
            axum::http::Method::POST,
            "/v1/search",
            Some(&body),
            X_SEARCH_TIMEOUT,
        )
        .await,
    )
}

/// Legacy `handleWebFetch`.
async fn web_fetch(context: &ToolContext, args: &Args) -> Outcome {
    let mut body = json!({
        "url": args.get("url"),
        "format": args.get("format").cloned().unwrap_or(json!("markdown")),
        "include_metadata": args.get("include_metadata").cloned().unwrap_or(json!(false)),
    });
    if let Some(provider) = args.get("provider") {
        body["provider"] = provider.clone();
    }
    if let Some(depth) = args.get("depth") {
        body["depth"] = depth.clone();
    }
    if let Some(selector) = args
        .get("wait_for_selector")
        .and_then(Value::as_str)
        .filter(|selector| !selector.is_empty())
    {
        body["wait_for_selector"] = json!(selector);
    }
    proxied(
        api(
            context,
            axum::http::Method::POST,
            "/v1/web/fetch",
            Some(&body),
            UPSTREAM_TIMEOUT,
        )
        .await,
    )
}

/// Legacy `advancedTools.ts::handleSyncPricing`. Keep the instance-admin
/// check on the underlying route: pricing publication affects every tenant.
/// Only the daemon chooses the LiteLLM URL and publishes a new generation.
async fn sync_pricing(context: &ToolContext, args: &Args) -> Outcome {
    let mut body =
        json!({ "dryRun": args.get("dryRun").and_then(Value::as_bool).unwrap_or(false) });
    if let Some(sources) = args.get("sources") {
        body["sources"] = sources.clone();
    }
    proxied(
        api(
            context,
            axum::http::Method::POST,
            "/api/pricing/sync",
            Some(&body),
            UPSTREAM_TIMEOUT,
        )
        .await,
    )
}

/// Legacy `handleCacheStats` over `GET /api/cache`.
async fn cache_stats(context: &ToolContext) -> Outcome {
    let raw = match api(
        context,
        axum::http::Method::GET,
        "/api/cache",
        None,
        MANAGEMENT_TIMEOUT,
    )
    .await
    {
        Ok(raw) => raw,
        Err(message) => return proxied(Err(message)).audit_input(json!({})),
    };
    let raw = record(&raw);
    let semantic = record(&raw["semanticCache"]);
    let idempotency = record(&raw["idempotency"]);
    let prompt = raw.get("promptCache").filter(|value| value.is_object());
    let mut result = json!({
        "semanticCache": {
            "memoryEntries": number_or(&semantic["memoryEntries"], 0.0),
            "dbEntries": number_or(&semantic["dbEntries"], 0.0),
            "hits": number_or(&semantic["hits"], 0.0),
            "misses": number_or(&semantic["misses"], 0.0),
            "hitRate": string_or(&semantic["hitRate"], "0%"),
            "tokensSaved": number_or(&semantic["tokensSaved"], 0.0),
        },
        "promptCache": prompt.map(|prompt| json!({
            "totalRequests": number_or(&prompt["totalRequests"], 0.0),
            "requestsWithCacheControl": number_or(&prompt["requestsWithCacheControl"], 0.0),
            "totalInputTokens": number_or(&prompt["totalInputTokens"], 0.0),
            "totalCachedTokens": number_or(&prompt["totalCachedTokens"], 0.0),
            "totalCacheCreationTokens": number_or(&prompt["totalCacheCreationTokens"], 0.0),
            "tokensSaved": number_or(&prompt["tokensSaved"], 0.0),
            "estimatedCostSaved": number_or(&prompt["estimatedCostSaved"], 0.0),
        })),
        "idempotency": {
            "activeKeys": number_or(&idempotency["activeKeys"], 0.0),
            "windowMs": number_or(&idempotency["windowMs"], 0.0),
        },
    });
    if let Some(config) = raw.get("config").filter(|value| value.is_object()) {
        result["config"] = json!({
            "semanticCacheEnabled": config["semanticCacheEnabled"].as_bool().unwrap_or(true),
        });
    }
    Outcome::ok(result).audit_input(json!({}))
}

/// Legacy `handleCacheFlush` over `DELETE /api/cache`.
async fn cache_flush(context: &ToolContext, args: &Args) -> Outcome {
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let encode = |value: &str| {
        percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
    };
    let (path, scope) = match (text("signature"), text("model")) {
        (Some(signature), _) => (
            format!("/api/cache?signature={}", encode(signature)),
            "signature",
        ),
        (None, Some(model)) => (format!("/api/cache?model={}", encode(model)), "model"),
        (None, None) => ("/api/cache".to_owned(), "all"),
    };
    let raw = match api(
        context,
        axum::http::Method::DELETE,
        &path,
        None,
        MANAGEMENT_TIMEOUT,
    )
    .await
    {
        Ok(raw) => raw,
        Err(message) => return proxied(Err(message)),
    };
    let raw = record(&raw);
    let invalidated = match raw.get("invalidated") {
        Some(value) if !value.is_null() => value,
        _ => &raw["cleared"],
    };
    Outcome::ok(json!({
        "ok": raw["ok"].as_bool().unwrap_or(true),
        "invalidated": number_or(invalidated, 0.0),
        "scope": scope,
    }))
}

/// Legacy `resolveMemoryOwnerId`: the authenticated key always wins over a
/// caller-written `apiKeyId`, which stands only for the admin; else `mcp`.
fn memory_owner(context: &ToolContext, args: &Args) -> String {
    context
        .caller
        .key_id
        .clone()
        .or_else(|| {
            args.get("apiKeyId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "mcp".to_owned())
}

/// The configured memory store, or the tool error.
fn memory_database(context: &ToolContext) -> Result<&crate::storage::Database, String> {
    let control = context
        .state
        .control_plane
        .as_ref()
        .ok_or("Management API is disabled")?;
    control.memory_database().map_err(str::to_owned)
}

/// Legacy `omniroute_memory_search`: retrieval with the memory settings,
/// always on, within the token budget.
async fn memory_search(context: &ToolContext, args: &Args) -> Outcome {
    let owner = memory_owner(context, args);
    let pool = match memory_database(context) {
        Ok(pool) => pool,
        Err(message) => return proxied(Err(message)),
    };
    let settings = match &context.state.control_plane {
        Some(control) => control.memory_settings().await,
        None => crate::memory::MemorySettings::default(),
    };
    let max_tokens = args
        .get("maxTokens")
        .and_then(Value::as_u64)
        .map_or_else(
            || {
                if settings.enabled {
                    settings.max_tokens
                } else {
                    crate::memory::MemorySettings::default().max_tokens
                }
            },
            |tokens| u32::try_from(tokens).unwrap_or(u32::MAX),
        )
        .max(1);
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let forced = crate::memory::MemorySettings {
        enabled: true,
        max_tokens,
        ..settings
    };
    let Some(plan) = crate::memory::retrieval_plan(&forced, query) else {
        return proxied(Err("memory retrieval unavailable".to_owned()));
    };
    let memories = match crate::control_plane::memories::retrieve(pool, &owner, &plan).await {
        Ok(memories) => memories,
        Err(message) => return proxied(Err(message.to_owned())),
    };
    let kind = args.get("type").and_then(Value::as_str);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(usize::MAX, |limit| limit as usize);
    let selected: Vec<_> = memories
        .iter()
        .filter(|memory| kind.is_none_or(|kind| memory.memory_type == kind))
        .take(limit)
        .collect();
    let total_tokens: usize = selected
        .iter()
        .map(|memory| memory.content.encode_utf16().count().div_ceil(4))
        .sum();
    Outcome::ok(json!({
        "success": true,
        "data": {
            "memories": selected.iter().map(|memory| memory.view()).collect::<Vec<_>>(),
            "count": selected.len(),
            "totalTokens": total_tokens,
        }
    }))
}

/// Legacy `omniroute_memory_add`.
async fn memory_add(context: &ToolContext, args: &Args) -> Outcome {
    let owner = memory_owner(context, args);
    let pool = match memory_database(context) {
        Ok(pool) => pool,
        Err(message) => return proxied(Err(message)),
    };
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let input = crate::control_plane::memories::NewMemory {
        api_key_id: owner,
        session_id: text("sessionId"),
        memory_type: text("type"),
        key: text("key"),
        content: text("content"),
        metadata: args
            .get("metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        expires_at: None,
    };
    match crate::control_plane::memories::create(pool, input).await {
        Ok(memory) => Outcome::ok(json!({
            "success": true,
            "data": {"memory": memory.view(), "message": "Memory created successfully"}
        })),
        Err(message) => proxied(Err(message.to_owned())),
    }
}

/// Legacy `omniroute_memory_clear`: the owner's memories, optionally of one
/// type or created before `olderThan`.
async fn memory_clear(context: &ToolContext, args: &Args) -> Outcome {
    use crate::control_plane::memories;
    let owner = memory_owner(context, args);
    let pool = match memory_database(context) {
        Ok(pool) => pool,
        Err(message) => return proxied(Err(message)),
    };
    let filter = memories::ListFilter {
        api_key_id: Some(owner),
        memory_type: args.get("type").and_then(Value::as_str).map(str::to_owned),
        session_id: None,
        category: None,
        query: None,
    };
    let listing = match memories::list(pool, &filter, i64::MAX, 0).await {
        Ok(listing) => listing,
        Err(message) => return proxied(Err(message.to_owned())),
    };
    // `new Date(olderThan)`: an invalid date compares false, so nothing goes.
    let cutoff = args
        .get("olderThan")
        .and_then(Value::as_str)
        .map(memories::js_date_ms);
    let mut deleted = 0;
    for memory in &listing.data {
        let older = match cutoff {
            None => true,
            Some(None) => false,
            Some(Some(cutoff)) => {
                memories::js_date_ms(&memory.created_at).is_some_and(|created| created < cutoff)
            }
        };
        if !older {
            continue;
        }
        if let Err(message) = memories::delete(pool, &memory.id).await {
            return proxied(Err(message.to_owned()));
        }
        deleted += 1;
    }
    Outcome::ok(json!({
        "success": true,
        "data": {"deletedCount": deleted, "message": format!("Cleared {deleted} memories")}
    }))
}

fn memory_type_valid(value: Option<&Value>) -> bool {
    value.is_some_and(|kind| {
        kind.as_str()
            .is_some_and(|kind| crate::memory::TYPES.contains(&kind))
    })
}

fn optional_string(args: &Args, key: &str) -> bool {
    args.get(key).is_none_or(Value::is_string)
}

/// Legacy `MCP_TOOLS` web fetch providers.
const WEB_FETCH_PROVIDERS: [&str; 9] = [
    "firecrawl",
    "jina-reader",
    "tavily-search",
    "tinyfish",
    "context7",
    "nimble-search",
    "anysearch-search",
    "exa-search",
    "ollama-cloud",
];

/// A nested object schema (no `$schema`).
fn object_schema_inner(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

/// zod `z.string().min(1).max(500)` for `query`.
fn valid_query(args: &Args) -> bool {
    args.get("query")
        .and_then(Value::as_str)
        .is_some_and(|query| (1..=500).contains(&query.encode_utf16().count()))
}

static TOOLS: [Tool; 20] = [
    corpus::STATUS,
    corpus::SEARCH,
    corpus::READ,
    radar::RADAR_CATALOG_TOOL,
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
    Tool {
        name: "omniroute_route_request",
        description: "Sends a chat completion request through RedRouter's intelligent routing pipeline. Supports combo selection, budget limits, and task role hints for optimal provider matching.",
        scopes: &["execute:completions"],
        source_endpoints: &["/v1/chat/completions"],
        schema: || {
            object_schema(
                json!({
                    "model": {"type": "string", "description": "Model identifier (e.g., 'claude-sonnet-4', 'gpt-4o')"},
                    "messages": {
                        "type": "array",
                        "items": object_schema_inner(json!({"role": {"type": "string"}, "content": {"type": "string"}}), &["role", "content"]),
                        "description": "Chat messages in OpenAI format"
                    },
                    "combo": {"type": "string", "description": "Specific combo to route through"},
                    "budget": {"type": "number", "description": "Maximum cost in USD for this request"},
                    "role": {"type": "string", "enum": ["coding", "review", "planning", "analysis"], "description": "Task role hint for intelligent routing"},
                    "stream": {"type": "boolean", "default": false, "description": "Whether to stream the response"}
                }),
                &["model", "messages"],
            )
        },
        validate: |args| {
            args.get("model").is_some_and(Value::is_string)
                && args
                    .get("messages")
                    .and_then(Value::as_array)
                    .is_some_and(|messages| {
                        messages.iter().all(|message| {
                            message.get("role").is_some_and(Value::is_string)
                                && message.get("content").is_some_and(Value::is_string)
                        })
                    })
                && optional_string(args, "combo")
                && args.get("budget").is_none_or(Value::is_number)
                && args.get("role").is_none_or(|role| {
                    role.as_str().is_some_and(|role| {
                        ["coding", "review", "planning", "analysis"].contains(&role)
                    })
                })
                && args.get("stream").is_none_or(Value::is_boolean)
        },
    },
    Tool {
        name: "omniroute_web_search",
        description: "Performs a web search using RedRouter's search gateway. Supports multiple providers (Serper, Brave, Perplexity, Exa, Tavily, AnySearch, Google PSE, Linkup, SearchAPI, SearXNG) with automatic failover. Returns search results with titles, URLs, snippets, and position data. Not X/Twitter \u{2014} use omniroute_x_search for that.",
        scopes: &["execute:search"],
        source_endpoints: &["/v1/search"],
        schema: || {
            object_schema(
                json!({
                    "query": {"type": "string", "minLength": 1, "maxLength": 500, "description": "The search query string"},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 20, "default": 5, "description": "Maximum number of search results to return"},
                    "search_type": {"type": "string", "enum": ["web", "news"], "default": "web", "description": "Type of search to perform"},
                    "provider": {"type": "string", "description": "Specific search provider to use"}
                }),
                &["query"],
            )
        },
        validate: |args| {
            valid_query(args)
                && optional_int(args, "max_results", 1.0, 20.0)
                && args.get("search_type").is_none_or(|kind| {
                    kind.as_str()
                        .is_some_and(|kind| ["web", "news"].contains(&kind))
                })
                && optional_string(args, "provider")
        },
    },
    Tool {
        name: "omniroute_x_search",
        description: "Search X (Twitter) through RedRouter. Uses SuperGrok / xAI server-side x_search by default, or Xquik when provider is xquik-search. Requires credentials for the selected backend. This is not web search.",
        scopes: &["execute:search"],
        source_endpoints: &["/v1/search"],
        schema: || {
            object_schema(
                json!({
                    "query": {"type": "string", "minLength": 1, "maxLength": 500, "description": "X search query (keywords, topic, or @handle)"},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 100, "default": 5, "description": "Maximum X results: 20 for x-search, 100 for xquik-search"},
                    "provider": {"type": "string", "enum": ["x-search", "xquik-search"], "default": "x-search", "description": "X search backend: x-search uses xAI/SuperGrok; xquik-search uses Xquik"}
                }),
                &["query"],
            )
        },
        validate: |args| {
            let xquik = args.get("provider").and_then(Value::as_str) == Some("xquik-search");
            valid_query(args)
                && optional_int(args, "max_results", 1.0, if xquik { 100.0 } else { 20.0 })
                && args.get("provider").is_none_or(|provider| {
                    provider
                        .as_str()
                        .is_some_and(|provider| ["x-search", "xquik-search"].contains(&provider))
                })
        },
    },
    Tool {
        name: "omniroute_web_fetch",
        description: "Fetches and extracts content from a URL using RedRouter's web fetch gateway. Supports multiple providers (Firecrawl, Jina Reader, Tavily, TinyFish, Context7 library docs) with automatic failover. Returns the page content as markdown, HTML, links, or screenshot, along with metadata.",
        scopes: &["execute:search"],
        source_endpoints: &["/v1/web/fetch"],
        schema: || {
            object_schema(
                json!({
                    "url": {"type": "string", "minLength": 1, "description": "The URL to fetch content from"},
                    "provider": {"type": "string", "enum": WEB_FETCH_PROVIDERS, "description": "Specific fetch provider to use (default: first available). context7 expects a library reference URL (context7.com/<owner>/<repo>) and is explicit-only."},
                    "format": {"type": "string", "enum": ["markdown", "html", "links", "screenshot"], "default": "markdown", "description": "Output format for the fetched content"},
                    "include_metadata": {"type": "boolean", "default": false, "description": "Include page metadata (title, description) in the response"},
                    "depth": {"type": "integer", "minimum": 0, "maximum": 2, "description": "Crawl depth for Firecrawl (0 = single page, max 2)"},
                    "wait_for_selector": {"type": "string", "description": "CSS selector to wait for before extracting content (Firecrawl only)"}
                }),
                &["url"],
            )
        },
        validate: |args| {
            args.get("url")
                .and_then(Value::as_str)
                .is_some_and(|url| !url.is_empty())
                && args.get("provider").is_none_or(|provider| {
                    provider
                        .as_str()
                        .is_some_and(|provider| WEB_FETCH_PROVIDERS.contains(&provider))
                })
                && args.get("format").is_none_or(|format| {
                    format.as_str().is_some_and(|format| {
                        ["markdown", "html", "links", "screenshot"].contains(&format)
                    })
                })
                && args.get("include_metadata").is_none_or(Value::is_boolean)
                && optional_int(args, "depth", 0.0, 2.0)
                && optional_string(args, "wait_for_selector")
        },
    },
    Tool {
        name: "omniroute_sync_pricing",
        description: "Syncs pricing from the configured LiteLLM feed without overwriting operator prices. Requires instance management access. Use dryRun=true to preview without saving.",
        scopes: &["pricing:write"],
        source_endpoints: &["/api/pricing/sync"],
        schema: || {
            object_schema(
                json!({
                    "sources": {
                        "type": "array", "minItems": 1,
                        "items": {"type": "string", "enum": ["litellm"]},
                        "description": "External pricing sources to sync from (default: ['litellm'])"
                    },
                    "dryRun": {
                        "type": "boolean", "default": false,
                        "description": "Preview prices without saving to the database"
                    }
                }),
                &[],
            )
        },
        validate: |args| {
            args.keys().all(|key| matches!(key.as_str(), "sources" | "dryRun"))
                && args.get("dryRun").is_none_or(Value::is_boolean)
                && args.get("sources").is_none_or(|value| {
                    value.as_array().is_some_and(|sources| {
                        !sources.is_empty() && sources.iter().all(|source| source == "litellm")
                    })
                })
        },
    },
    Tool {
        name: "omniroute_cache_stats",
        description: "Returns cache statistics including semantic cache hit rate, prompt cache metrics by provider, and idempotency layer stats.",
        scopes: &["read:cache"],
        source_endpoints: &["/api/cache"],
        schema: || object_schema(json!({}), &[]),
        validate: |_| true,
    },
    Tool {
        name: "omniroute_cache_flush",
        description: "Flush cache entries. Provide signature to invalidate a single entry, model to invalidate all entries for a model, or omit both to clear all.",
        scopes: &["write:cache"],
        source_endpoints: &["/api/cache"],
        schema: || {
            object_schema(
                json!({
                    "signature": {"type": "string", "description": "Specific cache signature to invalidate"},
                    "model": {"type": "string", "description": "Invalidate all entries for a specific model"}
                }),
                &[],
            )
        },
        validate: |args| optional_string(args, "signature") && optional_string(args, "model"),
    },
    Tool {
        name: "omniroute_memory_search",
        description: "Search memories by query, type, or API key with token budget enforcement",
        scopes: &["read:memory"],
        source_endpoints: &[],
        schema: || {
            object_schema(
                json!({
                    "apiKeyId": {"type": "string"},
                    "query": {"type": "string"},
                    "type": {"type": "string", "enum": crate::memory::TYPES},
                    "maxTokens": {"type": "integer", "exclusiveMinimum": 0, "maximum": 8000},
                    "limit": {"type": "integer", "exclusiveMinimum": 0, "maximum": 100}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "apiKeyId")
                && optional_string(args, "query")
                && args
                    .get("type")
                    .is_none_or(|kind| memory_type_valid(Some(kind)))
                && optional_int(args, "maxTokens", 1.0, 8_000.0)
                && optional_int(args, "limit", 1.0, 100.0)
        },
    },
    Tool {
        name: "omniroute_memory_add",
        description: "Add a new memory entry",
        scopes: &["write:memory"],
        source_endpoints: &[],
        schema: || {
            object_schema(
                json!({
                    "apiKeyId": {"type": "string"},
                    "sessionId": {"type": "string"},
                    "type": {"type": "string", "enum": crate::memory::TYPES},
                    "key": {"type": "string", "minLength": 1},
                    "content": {"type": "string", "minLength": 1},
                    "metadata": {"type": "object", "additionalProperties": {}}
                }),
                &["type", "key", "content"],
            )
        },
        validate: |args| {
            let filled = |key: &str| {
                args.get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
            };
            optional_string(args, "apiKeyId")
                && optional_string(args, "sessionId")
                && memory_type_valid(args.get("type"))
                && filled("key")
                && filled("content")
                && args.get("metadata").is_none_or(Value::is_object)
        },
    },
    Tool {
        name: "omniroute_memory_clear",
        description: "Clear memories for an API key, optionally filtered by type or age",
        scopes: &["write:memory"],
        source_endpoints: &[],
        schema: || {
            object_schema(
                json!({
                    "apiKeyId": {"type": "string"},
                    "type": {"type": "string", "enum": crate::memory::TYPES},
                    "olderThan": {"type": "string"}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "apiKeyId")
                && args
                    .get("type")
                    .is_none_or(|kind| memory_type_valid(Some(kind)))
                && optional_string(args, "olderThan")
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
    let listed: Vec<Value> = served_tools()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "scopes": tool.scopes,
                "phase": if tool.name == radar::NAME { 1 } else { 2 },
                "auditLevel": match tool.name {
                    radar::NAME => "none",
                    "omniroute_sync_pricing" => "full",
                    _ => "basic",
                },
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
    audit_response(query_audit(&state, &filter, limit, offset).await)
}

/// `GET /api/mcp/audit/stats`: the last 24 hours of tool calls.
pub async fn audit_stats_route(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let _ = mcp_admin!(state, headers);
    audit_response(audit_stats(&state).await)
}

/// Reset this daemon's HTTP sessions without stopping the router or stdio.
pub async fn restart(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = state.control_plane.as_ref() else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if let Err(response) = authenticate(&state, control, &headers).await {
        return response;
    }
    let (enabled, transport) = {
        let settings = control.0.global_settings.read().await;
        (settings.mcp_enabled(), settings.mcp_transport().to_owned())
    };
    if !enabled {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error":"MCP is disabled; enable it first (`red-router mcp enable`)."})),
        )
            .into_response();
    }
    if transport == "stdio" {
        return (StatusCode::NOT_IMPLEMENTED, Json(json!({"error":"MCP restart is not supported for the stdio transport — stdio clients spawn their own subprocess with no in-process handle to restart. Switch to sse/streamable-http (`red-router mcp enable --transport sse`) or restart the client instead."}))).into_response();
    }
    let mut sessions = sessions();
    sessions.close_sse();
    sessions.close_streamable();
    Json(json!({"status":"restarted","enabled":true,"transport":transport,"httpTransport":sessions.status(now_ms())})).into_response()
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
                    "toolCount": served_tools().count(),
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
    let Ok(stats) = audit_stats(&state).await else {
        return audit_response(Err("cannot read MCP audit stats"));
    };
    let Ok(last) = query_audit(&state, &AuditFilter::default(), 1, 0).await else {
        return audit_response(Err("cannot read MCP audit history"));
    };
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
pub async fn post_stdio(State(state): State<ProxyState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let caller = match admit(&state, headers, "stdio").await {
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
    let Some(body) = read_body(body).await else {
        return rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            -32000,
            "Request body too large",
            None,
        );
    };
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
        forwarded: forwarded_headers(headers),
        connect_info: parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .copied(),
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
            forwarded: HeaderMap::new(),
            connect_info: None,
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
        let rtk = call("omniroute_rtk_discover", json!({}), "mcp-test-key").await;
        assert!(rtk["error"]["message"].as_str().unwrap().ends_with(RTK));
        let listed = handle_message(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            &context("k"),
        )
        .await
        .unwrap();
        assert_eq!(
            listed["result"]["tools"].as_array().unwrap().len(),
            TOOLS.len() + catalog::tools().count()
        );
    }

    #[test]
    fn mcp_sync_pricing_preserves_the_legacy_schema_and_fixed_source() {
        let tool = served_tools()
            .find(|tool| tool.name == "omniroute_sync_pricing")
            .unwrap();
        assert_eq!(tool.scopes, ["pricing:write"]);
        assert_eq!(tool.source_endpoints, ["/api/pricing/sync"]);
        let schema = tool.listing();
        assert_eq!(
            schema["inputSchema"]["properties"]["sources"]["items"]["enum"],
            json!(["litellm"])
        );
        assert_eq!(
            schema["inputSchema"]["properties"]["dryRun"]["default"],
            false
        );
        for args in [
            json!({}),
            json!({"dryRun":true}),
            json!({"sources":["litellm"]}),
            json!({"sources":["litellm"], "dryRun":false}),
        ] {
            assert!((tool.validate)(args.as_object().unwrap()), "{args}");
        }
        for args in [
            json!({"sources":"litellm"}),
            json!({"dryRun":"yes"}),
            json!({"dryRun":null}),
            json!({"sources":[]}),
            json!({"sources":[null]}),
            json!({"sources":["litellm","https://example.invalid"]}),
            json!({"url":"https://example.invalid"}),
            json!({"dry_run":true}),
        ] {
            assert!(!(tool.validate)(args.as_object().unwrap()), "{args}");
        }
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
        assert!(is_key_scope("*") && is_key_scope("read:*") && !is_key_scope("write:*"));
        assert!(is_key_scope("read:health") && is_key_scope("write:compression"));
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
