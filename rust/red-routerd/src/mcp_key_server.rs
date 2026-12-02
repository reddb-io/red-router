//! The key-scoped MCP server at `/v1/mcp` (legacy `src/app/api/v1/mcp/route.ts`
//! and `src/lib/mcp/legacy*.ts`, contract version 4).
//!
//! It is stateless JSON-RPC 2.0 over Streamable HTTP for one persisted client
//! key: a loopback peer only (the legacy LOCAL_ONLY tier), a bearer key on every
//! request even when `/v1` is open, a refused cross-origin browser, a 1 MiB
//! body, single or batched messages, and notifications answered with 202. Ten
//! tools describe what the key can use: `list_models`, `get_model`,
//! `list_combos`, `recommend_models`, `list_providers`, `get_quotas`,
//! `get_usage`, `get_api_key`, and, for a management key, `list_api_keys` and
//! `create_api_key`. Every tool reads native state scoped to the key's tenant;
//! no bearer secret other than a newly created key ever leaves this module.

use super::{ClientKeyIssueInput, ClientKeyView, ControlPlane};
use crate::{ProviderProtocol, ProxyState};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Legacy `LEGACY_MCP_SCHEMA_VERSION`.
pub(crate) const SCHEMA_VERSION: u32 = 4;
/// Legacy `LEGACY_MCP_PROTOCOL_VERSIONS`, preferred first.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// Legacy `MAX_LEGACY_MCP_BODY_BYTES`.
const MAX_BODY_BYTES: usize = 1024 * 1024;
const VERSION_HEADER: &str = "x-redrouter-mcp-version";
const INSTRUCTIONS: &str = "These tools describe models visible to this API key. Confirm with the user before changing a key or routing choice.";
const WWW_AUTHENTICATE: &str = "Bearer realm=\"red-router\", error=\"invalid_token\"";

/// Legacy quota refresh bounds (`legacyQuotaTool.ts`).
const REFRESH_TIMEOUT_MS: u64 = 20_000;
const REFRESH_BUDGET_MS: u64 = 30_000;
const REFRESH_CONCURRENCY: usize = 4;
const MAX_QUOTA_ACCOUNTS: usize = 500;

const CAPABILITY_NAMES: [&str; 9] = [
    "vision",
    "tools",
    "reasoning",
    "pdf",
    "search",
    "imageOutput",
    "audioInput",
    "audioOutput",
    "videoInput",
];
/// The old tools described chat LLMs, not typed decisions, web or media.
const EXCLUDED_TYPES: [&str; 10] = [
    "embedding",
    "image",
    "rerank",
    "systemone",
    "audio",
    "moderation",
    "video",
    "music",
    "webSearch",
    "webFetch",
];
/// The order a group of unusable states reports (legacy `priority`).
const UNUSABLE_PRIORITY: [&str; 4] = ["quota_exhausted", "rate_limited", "unavailable", "disabled"];
/// The OpenRouter models of the shipped free catalog (legacy
/// `freeModelCatalog.data.ts` entries that grant free access).
const OPENROUTER_FREE_MODELS: [&str; 3] = ["auto", "stealth/ox-alpha", "liquid/lfm-2.5-2.6b:free"];

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

fn with_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(VERSION_HEADER, HeaderValue::from(SCHEMA_VERSION));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn rpc_error(status: StatusCode, code: i64, message: &str, challenge: bool) -> Response {
    let mut response = with_headers(
        (
            status,
            Json(json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": code, "message": crate::error_sanitization::sanitize_error_message(message)}
            })),
        )
            .into_response(),
    );
    if challenge {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(WWW_AUTHENTICATE),
        );
    }
    response
}

/// The legacy LOCAL_ONLY tier (`LOCAL_ONLY_API_PATTERNS` and the client API
/// policy's `isLoopbackRequest`): only a loopback socket peer reaches the
/// route, and not through a reverse proxy, whose forwarding headers
/// (`x-forwarded-for`, `x-real-ip`) make the socket peer the proxy hop. A
/// request without a socket peer is refused (fail closed).
fn loopback_peer(request: &Request) -> bool {
    let headers = request.headers();
    if headers.contains_key("x-forwarded-for") || headers.contains_key("x-real-ip") {
        return false;
    }
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|info| info.0.ip().to_canonical().is_loopback())
}

/// Legacy `originAllowed`: a browser origin must itself be loopback, since the
/// Host is caller-controlled in a DNS-rebinding request.
fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    match url::Url::parse(origin) {
        Ok(url) => matches!(
            url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
        ),
        Err(_) => false,
    }
}

/// Legacy `bearerToken`: `Bearer <token>` with one run of whitespace.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, rest) = value.split_at_checked(6)?;
    if !scheme.eq_ignore_ascii_case("bearer") || !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let token = rest.trim_start();
    (!token.is_empty() && !token.contains(char::is_whitespace)).then(|| token.to_owned())
}

/// `405` for `GET` and `DELETE`: the legacy transport has no SSE stream or session.
pub async fn method_not_allowed() -> Response {
    let mut response = with_headers(StatusCode::METHOD_NOT_ALLOWED.into_response());
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST"));
    response
}

/// `POST /v1/mcp` (also `/api/v1/mcp`).
pub async fn handle(State(state): State<ProxyState>, request: Request) -> Response {
    if !loopback_peer(&request) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": {
                "code": "LOCAL_ONLY",
                "message": "This endpoint is only available from loopback"
            }})),
        )
            .into_response();
    }
    let (parts, body) = request.into_parts();
    if !origin_allowed(&parts.headers) {
        return rpc_error(StatusCode::FORBIDDEN, -32600, "Origin not allowed", false);
    }
    let Some(token) = bearer_token(&parts.headers) else {
        return rpc_error(
            StatusCode::UNAUTHORIZED,
            -32001,
            "Missing API key: send Authorization: Bearer <API key>",
            true,
        );
    };
    let caller = match authenticate(&state, &token).await {
        Ok(Some(caller)) => caller,
        Ok(None) => return rpc_error(StatusCode::UNAUTHORIZED, -32001, "Invalid API key", true),
        Err(()) => {
            return rpc_error(
                StatusCode::SERVICE_UNAVAILABLE,
                -32000,
                "Authentication temporarily unavailable",
                false,
            )
        }
    };
    let mut stream = body.into_data_stream();
    let mut raw = Vec::new();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return rpc_error(StatusCode::BAD_REQUEST, -32600, "Invalid Request", false);
        };
        if raw.len() + chunk.len() > MAX_BODY_BYTES {
            return rpc_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                -32600,
                "Request body too large",
                false,
            );
        }
        raw.extend_from_slice(&chunk);
    }
    let server = Server {
        state: &state,
        caller: &caller,
        version: env!("CARGO_PKG_VERSION"),
    };
    match handle_body(&raw, &server).await {
        None => with_headers(StatusCode::ACCEPTED.into_response()),
        Some(reply) => with_headers(Json(reply).into_response()),
    }
}

/// The authenticated key (legacy `LegacyMcpContext`). The bearer secret stays
/// server-side: it only re-reads the key's own `/v1/models` listing.
struct Caller {
    token: String,
    key_id: String,
    tenant_id: String,
    is_admin: bool,
}

/// Only a persisted client key is a caller; the configured environment key and
/// the product mode have no per-key record.
async fn authenticate(state: &ProxyState, token: &str) -> Result<Option<Caller>, ()> {
    if state.product_client_keys {
        return Ok(None);
    }
    let Some(control) = &state.control_plane else {
        return Ok(None);
    };
    let Some(policies) = control.client_policies().await.map_err(|_| ())? else {
        return Ok(None);
    };
    let headers = bearer_headers(token);
    let Some(identity) = policies
        .authenticate(&headers, ProviderProtocol::OpenAi)
        .and_then(|policy| policy.identity())
    else {
        return Ok(None);
    };
    Ok(Some(Caller {
        token: token.to_owned(),
        key_id: identity.id.to_string(),
        tenant_id: identity.tenant_id.to_string(),
        is_admin: identity.role == "admin",
    }))
}

fn bearer_headers(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
        headers.insert(header::AUTHORIZATION, value);
    }
    headers
}

// ---------------------------------------------------------------------------
// JSON-RPC (legacy `legacyProtocol.ts`)
// ---------------------------------------------------------------------------

struct Server<'a> {
    state: &'a ProxyState,
    caller: &'a Caller,
    version: &'static str,
}

/// A tool failure the caller sees as `isError` (legacy `LegacyMcpToolError`).
#[derive(Debug, PartialEq)]
struct ToolError {
    code: &'static str,
    message: &'static str,
}

const fn tool_error(code: &'static str, message: &'static str) -> ToolError {
    ToolError { code, message }
}

/// Any other failure: the legacy generic `internal` answer.
const INTERNAL: ToolError = tool_error("internal", "Legacy MCP tool failed");

fn reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn fail(id: &Value, code: i64, message: &str, data: Option<&str>) -> Value {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = Value::String(crate::error_sanitization::sanitize_error_message(data));
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

/// Legacy `handleLegacyMcpBody`: one message or a non-empty batch; `None` when
/// nothing needs an answer.
async fn handle_body(raw: &[u8], server: &Server<'_>) -> Option<Value> {
    if raw.len() > MAX_BODY_BYTES {
        return Some(fail(
            &Value::Null,
            -32600,
            "Invalid Request",
            Some("Request body too large"),
        ));
    }
    let Ok(body) = serde_json::from_slice::<Value>(raw) else {
        return Some(fail(&Value::Null, -32700, "Parse error", None));
    };
    match body {
        Value::Array(messages) => {
            if messages.is_empty() {
                return Some(fail(&Value::Null, -32600, "Invalid Request", None));
            }
            let mut answered = Vec::new();
            for message in &messages {
                if let Some(response) = handle_message(message, server).await {
                    answered.push(response);
                }
            }
            (!answered.is_empty()).then_some(Value::Array(answered))
        }
        message => handle_message(&message, server).await,
    }
}

/// Legacy `rpcMessageSchema`: `jsonrpc: "2.0"`, an optional string, number or
/// null id, a non-empty method; other members pass through.
fn parse_message(message: &Value) -> Option<(Option<&Value>, &str, Option<&Value>)> {
    let object = message.as_object()?;
    if object.get("jsonrpc")?.as_str()? != "2.0" {
        return None;
    }
    let id = object.get("id");
    if id.is_some_and(|id| !(id.is_string() || id.is_number() || id.is_null())) {
        return None;
    }
    let method = object.get("method")?.as_str()?;
    if method.is_empty() {
        return None;
    }
    Some((id, method, object.get("params")))
}

async fn handle_message(message: &Value, server: &Server<'_>) -> Option<Value> {
    let Some((id, method, params)) = parse_message(message) else {
        return Some(fail(&Value::Null, -32600, "Invalid Request", None));
    };
    let id = id?;
    let admin = server.caller.is_admin;
    let tools = TOOLS
        .iter()
        .filter(|tool| !tool.admin || admin)
        .collect::<Vec<_>>();
    Some(match method {
        "initialize" => {
            let requested = params
                .and_then(Value::as_object)
                .and_then(|params| params.get("protocolVersion"))
                .and_then(Value::as_str);
            let protocol_version = PROTOCOL_VERSIONS
                .iter()
                .find(|version| Some(**version) == requested)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            reply(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "red-router", "title": "RedRouter", "version": server.version},
                    "instructions": INSTRUCTIONS,
                    "_meta": {"io.reddb/red-router-mcp-version": SCHEMA_VERSION}
                }),
            )
        }
        "ping" => reply(id, json!({})),
        "tools/list" => reply(
            id,
            json!({"tools": tools.iter().map(|tool| tool.listing()).collect::<Vec<_>>()}),
        ),
        "tools/call" => {
            let Some((name, arguments)) = parse_tool_call(params) else {
                return Some(fail(id, -32602, "Invalid params", None));
            };
            let Some(tool) = tools.iter().find(|tool| tool.name == name) else {
                return Some(fail(id, -32602, "Invalid params", Some("Unknown tool")));
            };
            let empty = Map::new();
            let Some(args) = (tool.parse)(arguments.unwrap_or(&empty)) else {
                return Some(fail(id, -32602, "Invalid params", None));
            };
            match run_tool(tool.name, args, server).await {
                Ok(result) => reply(
                    id,
                    json!({
                        "content": [{"type": "text", "text": pretty(&result)}],
                        "structuredContent": result
                    }),
                ),
                Err(error) => {
                    let code = if valid_error_code(error.code) {
                        error.code
                    } else {
                        "internal"
                    };
                    let message = crate::error_sanitization::sanitize_error_message(error.message);
                    reply(
                        id,
                        json!({
                            "content": [{"type": "text", "text": message}],
                            "structuredContent": {"error": {"code": code, "message": message}},
                            "isError": true
                        }),
                    )
                }
            }
        }
        _ => fail(id, -32601, "Method not found", None),
    })
}

/// Legacy `toolCallSchema` (strict): a non-empty `name` and an optional
/// `arguments` object.
fn parse_tool_call(params: Option<&Value>) -> Option<(&str, Option<&Map<String, Value>>)> {
    let params = params?.as_object()?;
    if params.keys().any(|key| key != "name" && key != "arguments") {
        return None;
    }
    let name = params.get("name")?.as_str()?;
    if name.is_empty() {
        return None;
    }
    let arguments = match params.get("arguments") {
        None => None,
        Some(value) => Some(value.as_object()?),
    };
    Some((name, arguments))
}

/// Legacy `/^[a-z][a-z0-9_]{0,63}$/`.
fn valid_error_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

/// `JSON.stringify(result, null, 2)`.
fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Tool catalog and strict argument schemas
// ---------------------------------------------------------------------------

type Args = Map<String, Value>;

struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    admin: bool,
    read_only: bool,
    idempotent: bool,
    open_world: bool,
    input_schema: fn() -> Value,
    /// The zod schema: `None` is `Invalid params`.
    parse: fn(&Args) -> Option<Args>,
}

impl Tool {
    fn listing(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": (self.input_schema)(),
            "annotations": {
                "readOnlyHint": self.read_only,
                "destructiveHint": false,
                "idempotentHint": self.idempotent,
                "openWorldHint": self.open_world
            }
        })
    }
}

static TOOLS: [Tool; 10] = [
    Tool {
        name: "list_models",
        title: "List models",
        description: "Models and combos visible to the calling key; runtime account status is unknown.",
        admin: false,
        read_only: true,
        idempotent: true,
        open_world: false,
        input_schema: || {
            json!({
                "type": "object",
                "properties": {
                    "search": {"type": "string"},
                    "capability": {"type": "string", "enum": CAPABILITY_NAMES},
                    "min_context": {"type": "integer", "minimum": 1},
                    "include_combos": {"type": "boolean"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500}
                },
                "additionalProperties": false
            })
        },
        parse: |args| {
            strict(args, &["search", "capability", "min_context", "include_combos", "limit"])?;
            opt_str(args, "search")?;
            opt_capability(args, "capability")?;
            opt_int(args, "min_context", 1, None)?;
            opt_bool(args, "include_combos")?;
            opt_int(args, "limit", 1, Some(500))?;
            Some(args.clone())
        },
    },
    Tool {
        name: "get_model",
        title: "Get model",
        description: "One model or combo visible to the calling key.",
        admin: false,
        read_only: true,
        idempotent: true,
        open_world: false,
        input_schema: || {
            json!({
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"],
                "additionalProperties": false
            })
        },
        parse: |args| {
            strict(args, &["id"])?;
            opt_str(args, "id")?.filter(|id| !id.is_empty())?;
            Some(args.clone())
        },
    },
    Tool {
        name: "list_combos",
        title: "List combos",
        description: "Routing combos visible to the calling key.",
        admin: false,
        read_only: true,
        idempotent: true,
        open_world: false,
        input_schema: || {
            json!({
                "type": "object",
                "properties": {"include_flat": {"type": "boolean"}},
                "additionalProperties": false
            })
        },
        parse: |args| {
            strict(args, &["include_flat"])?;
            opt_bool(args, "include_flat")?;
            Some(args.clone())
        },
    },
    Tool {
        name: "recommend_models",
        title: "Recommend models",
        description: "Rank key-visible, currently usable models by capabilities, context and price. Suggestions only; ask the user before switching.",
        admin: false,
        read_only: true,
        idempotent: true,
        open_world: false,
        input_schema: || {
            json!({
                "type": "object",
                "properties": {
                    "needs": {"type": "array", "items": {"type": "string", "enum": CAPABILITY_NAMES}},
                    "current": {"type": "string"},
                    "equivalent_to": {"type": "string"},
                    "min_context": {"type": "integer", "minimum": 1},
                    "needs_input_tokens": {"type": "integer", "minimum": 1},
                    "max_price_per_million": {"type": "number", "minimum": 0},
                    "free_only": {"type": "boolean"},
                    "prefer": {"type": "string", "enum": ["cheapest", "largest_context"]},
                    "include_combos": {"type": "boolean"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                },
                "additionalProperties": false
            })
        },
        parse: |args| {
            strict(
                args,
                &[
                    "needs",
                    "current",
                    "equivalent_to",
                    "min_context",
                    "needs_input_tokens",
                    "max_price_per_million",
                    "free_only",
                    "prefer",
                    "include_combos",
                    "limit",
                ],
            )?;
            if let Some(needs) = args.get("needs") {
                for need in needs.as_array()? {
                    CAPABILITY_NAMES.contains(&need.as_str()?).then_some(())?;
                }
            }
            for key in ["current", "equivalent_to"] {
                if let Some(value) = opt_str(args, key)? {
                    (!value.is_empty()).then_some(())?;
                }
            }
            opt_int(args, "min_context", 1, None)?;
            opt_int(args, "needs_input_tokens", 1, None)?;
            if let Some(price) = opt_num(args, "max_price_per_million")? {
                (price >= 0.0).then_some(())?;
            }
            opt_bool(args, "free_only")?;
            if let Some(prefer) = opt_str(args, "prefer")? {
                matches!(prefer, "cheapest" | "largest_context").then_some(())?;
            }
            opt_bool(args, "include_combos")?;
            opt_int(args, "limit", 1, Some(50))?;
            Some(args.clone())
        },
    },
    Tool {
        name: "list_providers",
        title: "List providers",
        description: "Connected providers visible to the calling key, with account status and model counts; no account identity or credentials.",
        admin: false,
        read_only: true,
        idempotent: true,
        open_world: false,
        input_schema: empty_schema,
        parse: |args| {
            strict(args, &[])?;
            Some(args.clone())
        },
    },
    Tool {
        name: "get_quotas",
        title: "Get quotas",
        description: "Quota windows for connections the calling API key may use. Refresh reads the provider now.",
        admin: false,
        read_only: true,
        idempotent: true,
        open_world: true,
        input_schema: || {
            json!({
                "type": "object",
                "properties": {"provider": {"type": "string"}, "refresh": {"type": "boolean"}},
                "additionalProperties": false
            })
        },
        parse: |args| {
            strict(args, &["provider", "refresh"])?;
            if let Some(provider) = opt_str(args, "provider")? {
                (!provider.is_empty()).then_some(())?;
            }
            opt_bool(args, "refresh")?;
            Some(args.clone())
        },
    },
    Tool {
        name: "get_usage",
        title: "Get usage",
        description: "Request and cost usage from the per-key ledger. Another key requires management access.",
        admin: false,
        read_only: true,
        idempotent: true,
        open_world: false,
        input_schema: || {
            json!({
                "type": "object",
                "properties": {
                    "hours": {"type": "integer", "minimum": 1, "maximum": 720},
                    "api_key_id": {"type": "string"}
                },
                "additionalProperties": false
            })
        },
        parse: |args| {
            strict(args, &["hours", "api_key_id"])?;
            opt_int(args, "hours", 1, Some(720))?;
            if let Some(id) = opt_str(args, "api_key_id")? {
                (!id.is_empty()).then_some(())?;
            }
            Some(args.clone())
        },
    },
    Tool {
        name: "get_api_key",
        title: "Get this API key",
        description: "Metadata and access policy for the calling API key. Never returns its secret.",
        admin: false,
        read_only: true,
        idempotent: true,
        open_world: false,
        input_schema: empty_schema,
        parse: |args| {
            strict(args, &[])?;
            Some(args.clone())
        },
    },
    Tool {
        name: "list_api_keys",
        title: "List API keys",
        description: "Metadata for API keys. Requires a management-scoped API key; never returns secrets.",
        admin: true,
        read_only: true,
        idempotent: true,
        open_world: false,
        input_schema: empty_schema,
        parse: |args| {
            strict(args, &[])?;
            Some(args.clone())
        },
    },
    Tool {
        name: "create_api_key",
        title: "Create API key",
        description: "Create a standard key and return its bearer secret once. Requires management access. Confirm with the user before calling.",
        admin: true,
        read_only: false,
        idempotent: false,
        open_world: false,
        input_schema: || {
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "maxLength": 100},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "limits": {
                        "type": "object",
                        "properties": {
                            "rpm": {"type": "integer", "minimum": 1},
                            "tokensPerDay": {"type": "integer", "minimum": 1},
                            "usdPerMonth": {"type": "number", "minimum": 0.01}
                        },
                        "additionalProperties": false
                    },
                    "id_format": {"type": "string", "enum": ["prefixed", "flat"]}
                },
                "required": ["name"],
                "additionalProperties": false
            })
        },
        parse: parse_create_args,
    },
];

fn empty_schema() -> Value {
    json!({"type": "object", "properties": {}, "additionalProperties": false})
}

fn strict(args: &Args, allowed: &[&str]) -> Option<()> {
    args.keys()
        .all(|key| allowed.contains(&key.as_str()))
        .then_some(())
}

/// A present member must have the type; `null` is not "absent" for zod.
fn opt_str<'a>(args: &'a Args, key: &str) -> Option<Option<&'a str>> {
    match args.get(key) {
        None => Some(None),
        Some(value) => Some(Some(value.as_str()?)),
    }
}

fn opt_bool(args: &Args, key: &str) -> Option<Option<bool>> {
    match args.get(key) {
        None => Some(None),
        Some(value) => Some(Some(value.as_bool()?)),
    }
}

fn opt_num(args: &Args, key: &str) -> Option<Option<f64>> {
    match args.get(key) {
        None => Some(None),
        Some(value) => Some(Some(value.as_f64().filter(|value| value.is_finite())?)),
    }
}

/// zod 4 `z.number().int()`: a safe integer.
fn opt_int(args: &Args, key: &str, min: i64, max: Option<i64>) -> Option<Option<i64>> {
    let Some(value) = opt_num(args, key)? else {
        return Some(None);
    };
    if value.fract() != 0.0 || value.abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    let value = value as i64;
    (value >= min && max.is_none_or(|max| value <= max)).then_some(Some(value))
}

fn opt_capability(args: &Args, key: &str) -> Option<Option<&'static str>> {
    match opt_str(args, key)? {
        None => Some(None),
        Some(value) => Some(Some(
            CAPABILITY_NAMES
                .iter()
                .copied()
                .find(|name| *name == value)?,
        )),
    }
}

/// JavaScript `String.prototype.trim` (white space, line terminators, BOM).
fn js_trim(value: &str) -> &str {
    value.trim_matches(|character: char| character.is_whitespace() || character == '\u{feff}')
}

/// `value.slice(0, units)` over UTF-16 code units, never splitting a pair.
fn utf16_prefix(value: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, character) in value.char_indices() {
        used += character.len_utf16();
        if used > units {
            return &value[..index];
        }
    }
    value
}

/// The create schema: `name` is trimmed and cut to 100 units, then non-empty.
fn parse_create_args(args: &Args) -> Option<Args> {
    strict(args, &["name", "tags", "limits", "id_format"])?;
    let name = utf16_prefix(js_trim(args.get("name")?.as_str()?), 100);
    if name.is_empty() {
        return None;
    }
    if let Some(tags) = args.get("tags") {
        tags.as_array()?
            .iter()
            .all(Value::is_string)
            .then_some(())?;
    }
    if let Some(limits) = args.get("limits") {
        let limits = limits.as_object()?;
        strict(limits, &["rpm", "tokensPerDay", "usdPerMonth"])?;
        opt_int(limits, "rpm", 1, None)?;
        opt_int(limits, "tokensPerDay", 1, None)?;
        if let Some(usd) = opt_num(limits, "usdPerMonth")? {
            (usd >= 0.01).then_some(())?;
        }
    }
    if let Some(format) = opt_str(args, "id_format")? {
        matches!(format, "prefixed" | "flat").then_some(())?;
    }
    let mut parsed = args.clone();
    parsed.insert("name".into(), Value::String(name.to_owned()));
    Some(parsed)
}

// ---------------------------------------------------------------------------
// Tool execution
// ---------------------------------------------------------------------------

async fn run_tool(name: &str, args: Args, server: &Server<'_>) -> Result<Value, ToolError> {
    let control = server.state.control_plane.as_ref().ok_or(INTERNAL)?;
    let caller = server.caller;
    match name {
        "list_models" | "get_model" | "list_combos" | "recommend_models" => {
            let models = load_catalog(server.state, caller).await?;
            match name {
                "list_models" => {
                    let health = catalog_health(control, caller, &models).await?;
                    list_models(&args, &models, &health)
                }
                "get_model" => {
                    let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
                    let entry = models
                        .iter()
                        .find(|model| str_field(model, "id") == Some(id))
                        .ok_or(tool_error("unknown_model", "Model not found for this key"))?;
                    let health = catalog_health(control, caller, &models).await?;
                    Ok(json!({"id_format": "catalog", "model": with_health(entry, &health, true)}))
                }
                "list_combos" => {
                    let health = catalog_health(control, caller, &models).await?;
                    let combos = models
                        .iter()
                        .filter(|model| str_field(model, "owned_by") == Some("combo"))
                        .map(|model| with_health(model, &health, false))
                        .collect::<Vec<_>>();
                    Ok(json!({"total": combos.len(), "combos": combos}))
                }
                _ => {
                    // Unknown ids fail before any health is read, as in the legacy.
                    recommend_lookup(&args, &models)?;
                    let health = catalog_health(control, caller, &models).await?;
                    recommend_models(&args, &models, &health)
                }
            }
        }
        "list_providers" => {
            let models = load_catalog(server.state, caller).await?;
            list_providers(control, caller, &models).await
        }
        "get_quotas" => get_quotas(control, caller, &args).await,
        "get_usage" => get_usage(control, caller, &args).await,
        "get_api_key" => {
            let key = key_view(control, caller, &caller.key_id)
                .await?
                .ok_or(tool_error("unknown_key", "API key not found"))?;
            Ok(json!({"api_key": public_key(&key)}))
        }
        "list_api_keys" => {
            if !caller.is_admin {
                return Err(tool_error("forbidden", "Management access required"));
            }
            let keys = control
                .client_views(Some(caller.tenant_id.as_str()))
                .await
                .map_err(|_| INTERNAL)?;
            Ok(json!({
                "total": keys.len(),
                "api_keys": keys.iter().map(public_key).collect::<Vec<_>>()
            }))
        }
        "create_api_key" => create_api_key(control, caller, &args).await,
        _ => Err(INTERNAL),
    }
}

fn str_field<'a>(model: &'a Value, key: &str) -> Option<&'a str> {
    model.get(key).and_then(Value::as_str)
}

fn unix_ms() -> Result<i64, ToolError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .ok_or(INTERNAL)
}

/// `Date#toISOString`.
fn iso(unix_ms: i64) -> String {
    super::proxy_registry::iso(unix_ms)
}

/// A JavaScript number: integral values serialize without a fraction.
fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// `String(number)` for the values this module prints.
fn js_number_text(value: f64) -> String {
    match js_number(value) {
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// `Math.round`.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

// --- catalog --------------------------------------------------------------

/// Legacy `loadLegacyKeyCatalog`: the key's own `/v1/models` listing, without
/// the typed decision, web and media rows.
async fn load_catalog(state: &ProxyState, caller: &Caller) -> Result<Vec<Value>, ToolError> {
    let models = crate::authorized_models(state, &bearer_headers(&caller.token))
        .await
        .map_err(|_| tool_error("catalog_unavailable", "Model catalog unavailable"))?;
    Ok(filter_catalog(crate::catalog_values(&models)))
}

fn filter_catalog(models: Vec<Value>) -> Vec<Value> {
    models
        .into_iter()
        .filter(|model| model.is_object() && str_field(model, "id").is_some())
        .filter(|model| !EXCLUDED_TYPES.contains(&str_field(model, "type").unwrap_or_default()))
        .collect()
}

fn modality(model: &Value, key: &str, value: &str) -> bool {
    model
        .get(key)
        .and_then(Value::as_array)
        .is_some_and(|values| values.iter().any(|item| item.as_str() == Some(value)))
}

fn capabilities_of(model: &Value) -> Vec<&'static str> {
    let flag = |name: &str| {
        model
            .get("capabilities")
            .and_then(|capabilities| capabilities.get(name))
            .and_then(Value::as_bool)
            == Some(true)
    };
    let supported = |name: &str| match name {
        "vision" => flag("vision") || modality(model, "input_modalities", "image"),
        "tools" => flag("tools") || flag("tool_calling"),
        "reasoning" => flag("reasoning") || flag("supportsThinking"),
        "pdf" => flag("pdf"),
        "search" => flag("search"),
        "imageOutput" => modality(model, "output_modalities", "image"),
        "audioInput" => modality(model, "input_modalities", "audio"),
        "audioOutput" => modality(model, "output_modalities", "audio"),
        "videoInput" => modality(model, "input_modalities", "video"),
        _ => false,
    };
    CAPABILITY_NAMES
        .iter()
        .copied()
        .filter(|name| supported(name))
        .collect()
}

fn price_per_million(model: &Value) -> Option<(Option<f64>, Option<f64>)> {
    let price = |name: &str| {
        model
            .get("pricing")
            .and_then(|pricing| pricing.get(name))
            .and_then(Value::as_f64)
    };
    let (input, output) = (price("input"), price("output"));
    (input.is_some() || output.is_some()).then_some((input, output))
}

fn context_length(model: &Value) -> f64 {
    model
        .get("context_length")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

/// Legacy `summary`: the descriptive part of a row; status stays unknown,
/// since `/v1/models` alone is no account probe.
fn summary(model: &Value, detail: bool) -> Map<String, Value> {
    let id = str_field(model, "id").unwrap_or_default();
    let owned_by = str_field(model, "owned_by").filter(|owner| !owner.is_empty());
    let combo = owned_by == Some("combo");
    let price = price_per_million(model);
    let mut summary = Map::new();
    summary.insert("id".into(), json!(id));
    summary.insert("name".into(), json!(str_field(model, "name").unwrap_or(id)));
    summary.insert("kind".into(), json!(if combo { "combo" } else { "model" }));
    summary.insert(
        "provider".into(),
        match owned_by {
            Some(owner) if !combo => json!({"id": owner, "name": owner}),
            _ => Value::Null,
        },
    );
    summary.insert(
        "context_length".into(),
        model.get("context_length").cloned().unwrap_or(Value::Null),
    );
    summary.insert(
        "max_output".into(),
        model
            .get("max_output_tokens")
            .cloned()
            .unwrap_or(Value::Null),
    );
    summary.insert("capabilities".into(), json!(capabilities_of(model)));
    let tiers = model
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("effort_tiers"))
        .and_then(Value::as_array)
        .map(|tiers| {
            tiers
                .iter()
                .filter(|tier| tier.is_string())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    summary.insert("thinking_levels".into(), Value::Array(tiers));
    if combo {
        summary.insert(
            "strategy".into(),
            json!(str_field(model, "strategy").unwrap_or("unknown")),
        );
        summary.insert(
            "members".into(),
            model.get("members").cloned().unwrap_or_else(|| json!([])),
        );
    }
    summary.insert("status".into(), json!({"state": "unknown"}));
    summary.insert("usable".into(), Value::Null);
    summary.insert(
        "price_per_million".into(),
        match price {
            Some((input, output)) => json!({
                "input": input.map(js_number),
                "output": output.map(js_number)
            }),
            None => Value::Null,
        },
    );
    summary.insert(
        "free".into(),
        if price == Some((Some(0.0), Some(0.0))) {
            Value::Bool(true)
        } else {
            Value::Null
        },
    );
    if detail {
        summary.insert(
            "parameters".into(),
            model.get("parameters").cloned().unwrap_or(Value::Null),
        );
    }
    summary
}

/// One row's live state (legacy `LegacyCatalogHealth`).
#[derive(Clone, Debug, PartialEq)]
struct Health {
    state: &'static str,
    until: Option<String>,
    usable: Option<bool>,
}

impl Health {
    const UNKNOWN: Self = Self {
        state: "unknown",
        until: None,
        usable: None,
    };

    fn unusable(state: &'static str, until: Option<String>) -> Self {
        Self {
            state,
            until,
            usable: Some(false),
        }
    }

    fn status(&self) -> Value {
        match &self.until {
            Some(until) => json!({"state": self.state, "until": until}),
            None => json!({"state": self.state}),
        }
    }
}

fn with_health(model: &Value, health: &HashMap<String, Health>, detail: bool) -> Value {
    let mut base = summary(model, detail);
    if let Some(live) = str_field(model, "id").and_then(|id| health.get(id)) {
        base.insert("status".into(), live.status());
        base.insert(
            "usable".into(),
            live.usable.map_or(Value::Null, Value::Bool),
        );
    }
    Value::Object(base)
}

fn list_models(
    args: &Args,
    models: &[Value],
    health: &HashMap<String, Health>,
) -> Result<Value, ToolError> {
    let search = args
        .get("search")
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    let min_context = args.get("min_context").and_then(Value::as_f64);
    let capability = args.get("capability").and_then(Value::as_str);
    let found = models
        .iter()
        .filter(|model| {
            if args.get("include_combos") == Some(&Value::Bool(false))
                && str_field(model, "owned_by") == Some("combo")
            {
                return false;
            }
            if min_context.is_some_and(|min| context_length(model) < min) {
                return false;
            }
            if capability.is_some_and(|capability| !capabilities_of(model).contains(&capability)) {
                return false;
            }
            if let Some(search) = &search {
                if !["id", "name", "owned_by"].iter().any(|key| {
                    str_field(model, key).is_some_and(|value| value.to_lowercase().contains(search))
                }) {
                    return false;
                }
            }
            true
        })
        .collect::<Vec<_>>();
    let limit = args.get("limit").and_then(Value::as_f64).unwrap_or(50.0) as usize;
    let mut result = json!({
        "id_format": "catalog",
        "total": found.len(),
        "models": found
            .iter()
            .take(limit)
            .map(|model| with_health(model, health, false))
            .collect::<Vec<_>>()
    });
    if found.len() > limit {
        result["truncated"] = Value::Bool(true);
    }
    Ok(result)
}

fn find_model<'a>(models: &'a [Value], id: Option<&str>) -> Result<Option<&'a Value>, ToolError> {
    let Some(id) = id else {
        return Ok(None);
    };
    models
        .iter()
        .find(|model| str_field(model, "id") == Some(id))
        .map(Some)
        .ok_or(tool_error("unknown_model", "Model not found for this key"))
}

fn recommend_lookup(args: &Args, models: &[Value]) -> Result<(), ToolError> {
    find_model(models, args.get("current").and_then(Value::as_str))?;
    find_model(models, args.get("equivalent_to").and_then(Value::as_str))?;
    Ok(())
}

fn summary_capabilities(summary: &Value) -> Vec<String> {
    summary
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn summary_price(summary: &Value) -> Option<f64> {
    let price = summary.get("price_per_million")?;
    Some(price.get("input")?.as_f64()? + price.get("output")?.as_f64()?)
}

fn summary_context(summary: &Value) -> f64 {
    summary
        .get("context_length")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

/// Legacy `recommendationDelta`.
fn recommendation_delta(base: &Value, candidate: &Value) -> Value {
    let base_price = summary_price(base);
    let candidate_price = summary_price(candidate);
    let base_capabilities = summary_capabilities(base);
    let candidate_capabilities = summary_capabilities(candidate);
    let price_delta_pct = match (base_price, candidate_price) {
        (Some(base), Some(candidate)) if base > 0.0 => {
            Some(js_round(((candidate - base) / base) * 1000.0) / 10.0)
        }
        _ => None,
    };
    json!({
        "price_delta_pct": price_delta_pct.map(js_number),
        "context_delta": js_number(summary_context(candidate) - summary_context(base)),
        "gained_capabilities": candidate_capabilities
            .iter()
            .filter(|name| !base_capabilities.contains(name))
            .collect::<Vec<_>>(),
        "lost_capabilities": base_capabilities
            .iter()
            .filter(|name| !candidate_capabilities.contains(name))
            .collect::<Vec<_>>()
    })
}

/// An approximation of `String#localeCompare` for model ids: case-folded
/// first, then by code point.
fn locale_compare(left: &str, right: &str) -> std::cmp::Ordering {
    left.to_lowercase()
        .cmp(&right.to_lowercase())
        .then_with(|| left.cmp(right))
}

fn recommend_models(
    args: &Args,
    models: &[Value],
    health: &HashMap<String, Health>,
) -> Result<Value, ToolError> {
    let current_model = find_model(models, args.get("current").and_then(Value::as_str))?;
    let reference_model = find_model(models, args.get("equivalent_to").and_then(Value::as_str))?;
    let current = current_model.map(|model| with_health(model, health, false));
    let reference = reference_model.map(|model| with_health(model, health, false));
    let mut needs: Vec<String> = Vec::new();
    let requested = args
        .get("needs")
        .and_then(Value::as_array)
        .map(|needs| {
            needs
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for need in requested.into_iter().chain(
        reference
            .as_ref()
            .map(summary_capabilities)
            .unwrap_or_default(),
    ) {
        if !needs.contains(&need) {
            needs.push(need);
        }
    }
    let arg_number = |key: &str| args.get(key).and_then(Value::as_f64);
    let min_context = arg_number("min_context")
        .unwrap_or(0.0)
        .max(arg_number("needs_input_tokens").unwrap_or(0.0))
        .max(reference.as_ref().map_or(0.0, summary_context));
    let id_of = |summary: &Option<Value>| {
        summary
            .as_ref()
            .and_then(|summary| summary.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let (current_id, reference_id) = (id_of(&current), id_of(&reference));
    let candidates = models
        .iter()
        .filter(|model| {
            let id = str_field(model, "id");
            if id.is_some() && (id == current_id.as_deref() || id == reference_id.as_deref()) {
                return false;
            }
            let owner = str_field(model, "owned_by");
            if owner == Some("alias") {
                return false;
            }
            if args.get("include_combos") == Some(&Value::Bool(false)) && owner == Some("combo") {
                return false;
            }
            let capabilities = capabilities_of(model);
            context_length(model) >= min_context
                && needs
                    .iter()
                    .all(|need| capabilities.contains(&need.as_str()))
        })
        .collect::<Vec<_>>();
    let prefer = args
        .get("prefer")
        .and_then(Value::as_str)
        .unwrap_or("cheapest");
    let max_price = arg_number("max_price_per_million");
    let free_only = args.get("free_only") == Some(&Value::Bool(true));
    let mut scored = candidates
        .iter()
        .map(|model| with_health(model, health, false))
        .filter(|candidate| {
            if candidate.get("usable") != Some(&Value::Bool(true)) {
                return false;
            }
            let price = summary_price(candidate);
            if let Some(max) = max_price {
                if price.is_none_or(|price| price > max) {
                    return false;
                }
            }
            if free_only && candidate.get("free") != Some(&Value::Bool(true)) {
                return false;
            }
            if let Some(reference) = &reference {
                if prefer != "largest_context" {
                    let reference_price = summary_price(reference);
                    let cheaper = matches!((reference_price, price), (Some(reference), Some(price)) if price < reference);
                    let healthier = reference.get("usable") == Some(&Value::Bool(false));
                    if !cheaper && !healthier {
                        return false;
                    }
                }
            }
            true
        })
        .collect::<Vec<_>>();
    scored.sort_by(|left, right| {
        let context = summary_context(right) - summary_context(left);
        let left_price = summary_price(left).unwrap_or(f64::INFINITY);
        let right_price = summary_price(right).unwrap_or(f64::INFINITY);
        let price = if left_price == right_price {
            0.0
        } else {
            left_price - right_price
        };
        let first = if prefer == "largest_context" {
            if context != 0.0 {
                context
            } else {
                price
            }
        } else if price != 0.0 {
            price
        } else {
            context
        };
        first
            .partial_cmp(&0.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                locale_compare(
                    str_field(left, "id").unwrap_or_default(),
                    str_field(right, "id").unwrap_or_default(),
                )
            })
    });
    let base = current.as_ref().or(reference.as_ref());
    let limit = args.get("limit").and_then(Value::as_f64).unwrap_or(5.0) as usize;
    let recommendations = scored
        .iter()
        .take(limit)
        .map(|candidate| {
            let delta = base.map(|base| recommendation_delta(base, candidate));
            let mut why = needs
                .iter()
                .map(|need| json!({"code": need, "detail": format!("supports {need}")}))
                .collect::<Vec<_>>();
            if candidate.get("free") == Some(&Value::Bool(true)) {
                why.push(json!({"code": "free", "detail": "no cost per token"}));
            }
            if let Some(delta) = &delta {
                if let Some(pct) = delta["price_delta_pct"].as_f64().filter(|pct| *pct < 0.0) {
                    why.push(json!({
                        "code": "cheaper",
                        "detail": format!("{}% cheaper", js_number_text(pct.abs()))
                    }));
                }
                if let Some(context) = delta["context_delta"].as_f64().filter(|delta| *delta > 0.0)
                {
                    why.push(json!({
                        "code": "larger_context",
                        "detail": format!("{} more context tokens", js_number_text(context))
                    }));
                }
            }
            let why_text = why
                .iter()
                .filter_map(|item| item["detail"].as_str())
                .collect::<Vec<_>>()
                .join("; ");
            let mut row = candidate.as_object().cloned().unwrap_or_default();
            if let Some(delta) = delta {
                row.insert("delta".into(), delta);
            }
            row.insert("why".into(), Value::Array(why));
            row.insert("why_text".into(), Value::String(why_text));
            Value::Object(row)
        })
        .collect::<Vec<_>>();
    let mut result = json!({
        "id_format": "catalog",
        "criteria": {
            "needs": needs,
            "min_context": if min_context > 0.0 { js_number(min_context) } else { Value::Null },
            "needs_input_tokens": args.get("needs_input_tokens").cloned().unwrap_or(Value::Null),
            "max_price_per_million": args.get("max_price_per_million").cloned().unwrap_or(Value::Null),
            "free_only": free_only,
            "prefer": prefer,
            "current": current_id,
            "equivalent_to": reference_id
        },
        "considered": candidates.len(),
        "recommendations": recommendations,
        "note": "Suggestions only: switch by sending this id as model, after the user agrees."
    });
    if let Some(current) = current {
        result["current"] = current;
    }
    Ok(result)
}

// --- account health -------------------------------------------------------

/// One provider record's runtime state, read from the native availability,
/// circuit-independent signals and quota snapshots.
struct AccountState {
    id: String,
    provider: String,
    enabled: bool,
    terminal: Option<crate::availability::TerminalStatus>,
    cooldown_until_unix_ms: i64,
    /// Each locked model with its expiry.
    lockouts: Vec<(String, i64)>,
}

/// Legacy `allowedIds`: a quota-exclusive key's pool accounts (within its
/// pinned accounts), else its pinned accounts, else every account.
async fn allowed_accounts(
    control: &ControlPlane,
    caller: &Caller,
) -> Result<Option<HashSet<String>>, ToolError> {
    let key = key_view(control, caller, &caller.key_id)
        .await?
        .ok_or(tool_error("forbidden", "API key not found"))?;
    let pinned = key.allowed_provider_ids;
    let quota = control
        .quota_key_listing(&caller.key_id)
        .await
        .map_err(|_| INTERNAL)?;
    Ok(match quota {
        Some(scope) => Some(
            scope
                .connection_ids
                .into_iter()
                .filter(|id| pinned.is_empty() || pinned.contains(id))
                .collect(),
        ),
        None if !pinned.is_empty() => Some(pinned.into_iter().collect()),
        None => None,
    })
}

/// The tenant's provider records the key may use, in account order.
async fn scoped_accounts(
    control: &ControlPlane,
    caller: &Caller,
) -> Result<Vec<crate::storage::StoredProvider>, ToolError> {
    let allowed = allowed_accounts(control, caller).await?;
    let mut accounts = control
        .0
        .database
        .providers()
        .await
        .map_err(|_| INTERNAL)?
        .into_iter()
        .filter(|provider| provider.tenant_id == caller.tenant_id)
        .filter(|provider| {
            allowed
                .as_ref()
                .is_none_or(|ids| ids.contains(&provider.id))
        })
        .collect::<Vec<_>>();
    accounts.sort_by(super::model_aliases::compare_accounts);
    Ok(accounts)
}

async fn account_states(
    control: &ControlPlane,
    accounts: &[crate::storage::StoredProvider],
) -> Result<Vec<AccountState>, ToolError> {
    let mut states = Vec::with_capacity(accounts.len());
    for account in accounts {
        let status = control
            .availability_for(&account.id)
            .await
            .status()
            .await
            .map_err(|_| INTERNAL)?;
        states.push(AccountState {
            id: account.id.clone(),
            provider: account.provider.clone(),
            enabled: account.enabled,
            terminal: status.terminal_status,
            cooldown_until_unix_ms: i64::try_from(status.connection_cooldown_until_unix_ms)
                .unwrap_or(i64::MAX),
            lockouts: status
                .model_lockouts
                .into_iter()
                .map(|lockout| {
                    (
                        lockout.model,
                        i64::try_from(lockout.until_unix_ms).unwrap_or(i64::MAX),
                    )
                })
                .collect(),
        });
    }
    Ok(states)
}

/// Whether a quota snapshot reports the account (or this model on it) spent
/// (legacy `isQuotaExhaustedForRequest`).
async fn quota_exhausted(control: &ControlPlane, account: &str, model: &str, now: i64) -> bool {
    let model_quota = control
        .0
        .model_quotas
        .read()
        .await
        .get(&(account.to_owned(), model.to_owned()))
        .and_then(|quota| quota.snapshot(now));
    let snapshot = match model_quota {
        Some(snapshot) => Some(snapshot),
        None => control
            .0
            .quotas
            .read()
            .await
            .get(account)
            .and_then(|quota| quota.snapshot(now)),
    };
    snapshot.is_some_and(|snapshot| snapshot.limit_reached)
}

fn openrouter_free(model: &str) -> bool {
    OPENROUTER_FREE_MODELS.contains(&model) || model.ends_with(":free")
}

/// Legacy `connectionHealth`. The native store keeps no `test_status`: an
/// account that nothing blocks is reported usable, as routing treats it.
fn connection_health(account: &AccountState, model: &str, quota_spent: bool, now: i64) -> Health {
    use crate::availability::TerminalStatus;
    if !account.enabled {
        return Health::unusable("disabled", None);
    }
    let exempt = account.terminal == Some(TerminalStatus::CreditsExhausted)
        && crate::canonical_provider(&account.provider) == "openrouter"
        && openrouter_free(model);
    match account.terminal {
        Some(TerminalStatus::CreditsExhausted) if !exempt => {
            return Health::unusable("quota_exhausted", None)
        }
        Some(TerminalStatus::Banned | TerminalStatus::Expired) => {
            return Health::unusable("unavailable", None)
        }
        _ => {}
    }
    if account.cooldown_until_unix_ms > now {
        return Health::unusable("rate_limited", Some(iso(account.cooldown_until_unix_ms)));
    }
    if let Some((_, until)) = account
        .lockouts
        .iter()
        .find(|(locked, until)| locked == model && *until > now)
    {
        return Health::unusable("unavailable", Some(iso(*until)));
    }
    if quota_spent {
        return Health::unusable("quota_exhausted", None);
    }
    if account.terminal.is_some() {
        // A credits-exhausted account serving a free OpenRouter model: the
        // legacy status is neither active nor a block.
        return Health::UNKNOWN;
    }
    Health {
        state: "ok",
        until: None,
        usable: Some(true),
    }
}

fn worst_of(states: &[&Health]) -> Health {
    UNUSABLE_PRIORITY
        .iter()
        .find_map(|name| states.iter().find(|state| state.state == *name))
        .map_or(Health::UNKNOWN, |state| (*state).clone())
}

/// Legacy `buildLegacyCatalogHealth`: scope first, then model-level health;
/// a combo is usable when any member is.
async fn catalog_health(
    control: &ControlPlane,
    caller: &Caller,
    models: &[Value],
) -> Result<HashMap<String, Health>, ToolError> {
    let accounts = scoped_accounts(control, caller).await?;
    let states = account_states(control, &accounts).await?;
    let now = unix_ms()?;
    let mut by_provider: HashMap<String, Vec<&AccountState>> = HashMap::new();
    for state in &states {
        by_provider
            .entry(crate::canonical_provider(&state.provider))
            .or_default()
            .push(state);
    }
    let mut result = HashMap::new();
    for entry in models {
        let id = str_field(entry, "id").unwrap_or_default();
        let owned_by = str_field(entry, "owned_by").unwrap_or_default();
        if owned_by.is_empty() || owned_by == "combo" || owned_by == "alias" {
            result.insert(id.to_owned(), Health::UNKNOWN);
            continue;
        }
        let model = id
            .strip_prefix(owned_by)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(id);
        let Some(accounts) = by_provider.get(&crate::canonical_provider(owned_by)) else {
            result.insert(id.to_owned(), Health::UNKNOWN);
            continue;
        };
        let mut healths = Vec::with_capacity(accounts.len());
        for account in accounts {
            let spent = quota_exhausted(control, &account.id, model, now).await;
            healths.push(connection_health(account, model, spent, now));
        }
        let health = if let Some(usable) = healths.iter().find(|health| health.usable == Some(true))
        {
            usable.clone()
        } else if healths.iter().any(|health| health.usable.is_none()) {
            Health::UNKNOWN
        } else {
            worst_of(&healths.iter().collect::<Vec<_>>())
        };
        result.insert(id.to_owned(), health);
    }
    combine_combos(models, &mut result);
    Ok(result)
}

fn combine_combos(models: &[Value], result: &mut HashMap<String, Health>) {
    for entry in models {
        if str_field(entry, "owned_by") != Some("combo") {
            continue;
        }
        let members = entry
            .get("members")
            .and_then(Value::as_array)
            .map(|members| members.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();
        if members.is_empty() {
            continue;
        }
        let states = members
            .iter()
            .map(|member| result.get(*member).cloned())
            .collect::<Vec<_>>();
        let health = if states.iter().any(|state| {
            state
                .as_ref()
                .is_some_and(|state| state.usable == Some(true))
        }) {
            Health {
                state: "ok",
                until: None,
                usable: Some(true),
            }
        } else if states
            .iter()
            .any(|state| state.as_ref().is_none_or(|state| state.usable.is_none()))
        {
            Health::UNKNOWN
        } else {
            worst_of(&states.iter().flatten().collect::<Vec<_>>())
        };
        if let Some(id) = str_field(entry, "id") {
            result.insert(id.to_owned(), health);
        }
    }
}

// --- providers ------------------------------------------------------------

/// Legacy `accountState` for the provider listing.
fn provider_account_state(account: &AccountState, now: i64) -> &'static str {
    use crate::availability::TerminalStatus;
    if !account.enabled {
        return "disabled";
    }
    match account.terminal {
        Some(TerminalStatus::CreditsExhausted) => return "quota_exhausted",
        Some(_) if account.cooldown_until_unix_ms <= now => return "error",
        _ => {}
    }
    if account.cooldown_until_unix_ms > now {
        return "rate_limited";
    }
    "ok"
}

async fn list_providers(
    control: &ControlPlane,
    caller: &Caller,
    models: &[Value],
) -> Result<Value, ToolError> {
    let mut model_ids: HashMap<String, HashSet<String>> = HashMap::new();
    for model in models {
        let owner = str_field(model, "owned_by").unwrap_or_default();
        if owner.is_empty() || owner == "combo" {
            continue;
        }
        model_ids
            .entry(owner.to_owned())
            .or_default()
            .insert(str_field(model, "id").unwrap_or_default().to_owned());
    }
    let accounts = scoped_accounts(control, caller)
        .await?
        .into_iter()
        .filter(|account| model_ids.contains_key(&account.provider))
        .collect::<Vec<_>>();
    let states = account_states(control, &accounts).await?;
    let now = unix_ms()?;
    Ok(provider_listing(&states, &model_ids, now))
}

fn provider_listing(
    states: &[AccountState],
    model_ids: &HashMap<String, HashSet<String>>,
    now: i64,
) -> Value {
    let mut providers: Vec<(String, Vec<&AccountState>)> = Vec::new();
    for state in states {
        match providers
            .iter_mut()
            .find(|(provider, _)| *provider == state.provider)
        {
            Some((_, accounts)) => accounts.push(state),
            None => providers.push((state.provider.clone(), vec![state])),
        }
    }
    providers.sort_by(|left, right| locale_compare(&left.0, &right.0));
    let rows = providers
        .iter()
        .map(|(id, accounts)| {
            let mut counts: [(&str, usize); 6] = [
                ("ok", 0),
                ("quota_exhausted", 0),
                ("rate_limited", 0),
                ("error", 0),
                ("disabled", 0),
                ("unknown", 0),
            ];
            let mut until: Option<i64> = None;
            for account in accounts {
                let state = provider_account_state(account, now);
                if let Some(count) = counts.iter_mut().find(|(name, _)| *name == state) {
                    count.1 += 1;
                }
                if state == "rate_limited" {
                    until = Some(until.map_or(account.cooldown_until_unix_ms, |until| {
                        until.min(account.cooldown_until_unix_ms)
                    }));
                }
            }
            let count = |name: &str| {
                counts
                    .iter()
                    .find(|(state, _)| *state == name)
                    .map_or(0, |(_, count)| *count)
            };
            let state = ["ok", "quota_exhausted", "rate_limited", "error", "unknown"]
                .into_iter()
                .find(|name| count(name) > 0)
                .unwrap_or("disabled");
            let mut status = json!({"state": state});
            if let (true, Some(until)) = (state == "rate_limited", until) {
                status["until"] = Value::String(iso(until));
            }
            json!({
                "id": id,
                "name": id,
                "accounts": {
                    "total": accounts.len(),
                    "ok": count("ok"),
                    "quota_exhausted": count("quota_exhausted"),
                    "rate_limited": count("rate_limited"),
                    "error": count("error"),
                    "disabled": count("disabled"),
                    "unknown": count("unknown")
                },
                "status": status,
                "usable": if count("ok") > 0 {
                    Value::Bool(true)
                } else if count("unknown") > 0 {
                    Value::Null
                } else {
                    Value::Bool(false)
                },
                "health": null,
                "models": model_ids.get(id).map_or(0, HashSet::len)
            })
        })
        .collect::<Vec<_>>();
    json!({"total": rows.len(), "providers": rows})
}

// --- quotas ---------------------------------------------------------------

/// One reported window (legacy `QuotaWindow`). The native store keeps the
/// session and weekly windows as a remaining percentage.
struct QuotaWindow {
    name: String,
    remaining_pct: f64,
    reset_at: Option<String>,
    observed_at: Option<String>,
}

fn quota_windows(view: &super::ProviderQuotaView) -> Vec<QuotaWindow> {
    let observed_at = (view.observed_at_unix_ms > 0)
        .then(|| iso(i64::try_from(view.observed_at_unix_ms).unwrap_or(i64::MAX)));
    let window = |name: String, window: &super::QuotaWindowView| QuotaWindow {
        name,
        remaining_pct: window.remaining_percent,
        reset_at: window
            .reset_at_unix_ms
            .map(|reset| iso(i64::try_from(reset).unwrap_or(i64::MAX))),
        observed_at: observed_at.clone(),
    };
    let mut windows = Vec::new();
    for (name, value) in [("session", &view.session), ("weekly", &view.weekly)] {
        if let Some(value) = value {
            windows.push(window(name.to_owned(), value));
        }
    }
    for model in &view.models {
        for (name, value) in [("session", &model.session), ("weekly", &model.weekly)] {
            if let Some(value) = value {
                windows.push(window(format!("{}:{name}", model.model_id), value));
            }
        }
    }
    windows
}

async fn quota_view_map(
    control: &ControlPlane,
    tenant: &str,
) -> Result<HashMap<String, super::ProviderQuotaView>, ToolError> {
    Ok(control
        .quota_views(Some(tenant))
        .await
        .map_err(|_| INTERNAL)?
        .into_iter()
        .map(|view| (view.provider_id.clone(), view))
        .collect())
}

async fn get_quotas(
    control: &ControlPlane,
    caller: &Caller,
    args: &Args,
) -> Result<Value, ToolError> {
    let provider = args.get("provider").and_then(Value::as_str);
    let connections = scoped_accounts(control, caller)
        .await?
        .into_iter()
        .filter(|account| account.enabled && provider.is_none_or(|name| account.provider == name))
        .collect::<Vec<_>>();
    if connections.len() > MAX_QUOTA_ACCOUNTS {
        return Err(tool_error(
            "too_many_accounts",
            "Too many matching accounts",
        ));
    }
    let refresh = args.get("refresh") == Some(&Value::Bool(true));
    let mut refreshed: HashMap<String, Option<&'static str>> = HashMap::new();
    if refresh {
        let actor = format!("mcp:{}", caller.key_id);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(REFRESH_BUDGET_MS);
        for batch in connections.chunks(REFRESH_CONCURRENCY) {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let timeout = remaining.min(Duration::from_millis(REFRESH_TIMEOUT_MS));
            let results = futures_util::future::join_all(batch.iter().map(|connection| {
                let actor = actor.as_str();
                async move {
                    let outcome = tokio::time::timeout(
                        timeout,
                        control.refresh_provider_quota_as(
                            &connection.id,
                            Some(actor),
                            Some(caller.tenant_id.as_str()),
                        ),
                    )
                    .await;
                    let error = match outcome {
                        Ok(Ok(_)) => None,
                        Ok(Err(_)) => Some("quota refresh failed"),
                        Err(_) => Some("quota refresh timed out"),
                    };
                    (connection.id.clone(), error)
                }
            }))
            .await;
            let timed_out = results
                .iter()
                .any(|(_, error)| *error == Some("quota refresh timed out"));
            refreshed.extend(results);
            if timed_out {
                break;
            }
        }
    }
    let views = quota_view_map(control, &caller.tenant_id).await?;
    let mut providers: Vec<(String, Vec<Value>)> = Vec::new();
    for connection in &connections {
        let windows = views
            .get(&connection.id)
            .map(quota_windows)
            .unwrap_or_default();
        let index = providers
            .iter()
            .position(|(name, _)| *name == connection.provider)
            .unwrap_or_else(|| {
                providers.push((connection.provider.clone(), Vec::new()));
                providers.len() - 1
            });
        let as_of = windows
            .iter()
            .filter_map(|window| window.observed_at.clone())
            .max();
        let mut account = json!({
            "connection_id": connection.id,
            "account": providers[index].1.len() + 1,
            "as_of": as_of,
            "quotas": windows.iter().map(|window| json!({
                "name": window.name,
                "used": null,
                "total": null,
                "remaining": null,
                "remaining_pct": js_number(window.remaining_pct),
                "unlimited": null,
                "reset_at": window.reset_at
            })).collect::<Vec<_>>()
        });
        let error = match refreshed.get(&connection.id) {
            Some(Some(error)) => Some(*error),
            Some(None) => None,
            None if refresh => Some("quota refresh budget exceeded"),
            None => None,
        }
        .or_else(|| windows.is_empty().then_some("no quota report yet"));
        if let Some(error) = error {
            account["error"] = Value::String(error.to_owned());
        }
        providers[index].1.push(account);
    }
    Ok(json!({
        "total_accounts": connections.len(),
        "providers": providers
            .into_iter()
            .map(|(provider, accounts)| json!({"provider": provider, "accounts": accounts}))
            .collect::<Vec<_>>()
    }))
}

// --- usage ----------------------------------------------------------------

fn microusd(value: i64) -> Value {
    js_number(value as f64 / 1_000_000.0)
}

fn utc_day_start(now: i64) -> i64 {
    now - now.rem_euclid(86_400_000)
}

fn utc_month_start(now: i64) -> i64 {
    chrono::DateTime::from_timestamp_millis(now)
        .and_then(|at| {
            use chrono::Datelike;
            chrono::NaiveDate::from_ymd_opt(at.year(), at.month(), 1)
        })
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map_or(utc_day_start(now), |start| {
            start.and_utc().timestamp_millis()
        })
}

async fn get_usage(
    control: &ControlPlane,
    caller: &Caller,
    args: &Args,
) -> Result<Value, ToolError> {
    let target = args
        .get("api_key_id")
        .and_then(Value::as_str)
        .unwrap_or(&caller.key_id)
        .to_owned();
    let key = key_view(control, caller, &target).await?;
    if target != caller.key_id {
        if !caller.is_admin {
            return Err(tool_error("forbidden", "Management access required"));
        }
        if key.is_none() {
            return Err(tool_error("unknown_key", "API key not found"));
        }
    }
    let hours = args
        .get("hours")
        .and_then(Value::as_f64)
        .map_or(24, |hours| hours as i64);
    let now = unix_ms()?;
    let until = now + 1;
    let since = now - hours * 3_600_000;
    let usage = control
        .0
        .native_usage
        .read()
        .await
        .clone()
        .ok_or(INTERNAL)?;
    let tenant = caller.tenant_id.as_str();
    let window = control
        .key_usage_totals(tenant, &target, since, until)
        .await
        .map_err(|_| INTERNAL)?;
    let today = control
        .key_usage_totals(tenant, &target, utc_day_start(now), until)
        .await
        .map_err(|_| INTERNAL)?;
    let month = control
        .key_usage_totals(tenant, &target, utc_month_start(now), until)
        .await
        .map_err(|_| INTERNAL)?;
    let by_model = usage
        .key_usage_by_model(tenant, &target, since, until)
        .await
        .map_err(|_| INTERNAL)?;
    let tokens_today = today.tokens_input + today.tokens_output;
    let limit = |value: Option<u64>| value.map_or(Value::Null, Value::from);
    let (rpm, tokens_per_day, usd_per_month, tpm) = match &key {
        Some(key) => (
            key.max_requests_per_minute,
            key.max_tokens_per_day,
            key.max_spend_per_month_usd,
            key.max_tokens_per_minute,
        ),
        None => (None, None, None, None),
    };
    let month_cost = month.amount_microusd;
    Ok(json!({
        "api_key_id": target,
        "currency": "USD",
        "hours": hours,
        "source": "request_cost_ledger",
        "totals": {
            "requests": window.request_count,
            "errors": null,
            "prompt_tokens": window.tokens_input,
            "completion_tokens": window.tokens_output,
            "cost": microusd(window.amount_microusd)
        },
        "by_model": by_model.iter().map(|row| json!({
            "model": row.model,
            "provider": row.provider,
            "requests": row.requests,
            "errors": null,
            "prompt_tokens": row.tokens_input,
            "completion_tokens": row.tokens_output,
            "cost": microusd(row.amount_microusd)
        })).collect::<Vec<_>>(),
        "limits": {
            "rpm": limit(rpm),
            "tokensPerDay": limit(tokens_per_day),
            "usdPerMonth": usd_per_month.map_or(Value::Null, js_number),
            "tpm": limit(tpm)
        },
        "this_month": {"cost": microusd(month_cost), "tokens_today": tokens_today},
        "remaining": {
            "usd_this_month": usd_per_month.map_or(Value::Null, |limit| {
                let limit_micro = js_round(limit * 1_000_000.0) as i64;
                microusd((limit_micro - month_cost).max(0))
            }),
            "tokens_today": tokens_per_day.map_or(Value::Null, |limit| {
                Value::from((i64::try_from(limit).unwrap_or(i64::MAX) - tokens_today).max(0))
            })
        }
    }))
}

// --- keys -----------------------------------------------------------------

async fn key_view(
    control: &ControlPlane,
    caller: &Caller,
    id: &str,
) -> Result<Option<ClientKeyView>, ToolError> {
    Ok(control
        .client_views(Some(caller.tenant_id.as_str()))
        .await
        .map_err(|_| INTERNAL)?
        .into_iter()
        .find(|key| key.id == id))
}

/// Legacy `publicLegacyKey`: never a spread of the record, which holds the
/// credential. The native store keeps no key tags or creation time.
fn public_key(key: &ClientKeyView) -> Value {
    json!({
        "id": key.id,
        "name": key.label,
        "role": if key.scopes.iter().any(|scope| scope == "manage") { "admin" } else { "standard" },
        "tags": [],
        "id_format": key.model_id_format,
        "is_active": key.enabled,
        "created_at": null,
        "limits": {
            "rpm": key.max_requests_per_minute,
            "tokensPerDay": key.max_tokens_per_day,
            "usdPerMonth": key.max_spend_per_month_usd.map(js_number),
            "tpm": key.max_tokens_per_minute
        },
        "model_access_mode": key.model_access_mode,
        "allowed_models": key.allowed_models,
        "blocked_models": key.blocked_models,
        "allowed_combos": key.allowed_combos,
        "bound_accounts": if key.allowed_provider_ids.is_empty() {
            Value::Null
        } else {
            Value::from(key.allowed_provider_ids.len())
        },
        "scopes": key.scopes,
        "catalog_scope": key.catalog_scope,
        "max_requests_per_day": key.max_requests_per_day,
        "max_requests_per_minute": key.max_requests_per_minute,
        "daily_usage_limit_usd": key.daily_spend_limit_usd.map(js_number),
        "weekly_usage_limit_usd": key.weekly_spend_limit_usd.map(js_number),
        "expires_at": key
            .expires_at_unix
            .and_then(|seconds| i64::try_from(seconds).ok())
            .and_then(|seconds| seconds.checked_mul(1_000))
            .map(iso)
    })
}

/// Legacy `snapshotApiKeyTags`: trimmed, 32 units, case-insensitively unique,
/// at most 20.
fn normalize_tags(tags: &[Value]) -> Vec<String> {
    let mut normalized: Vec<String> = Vec::new();
    for tag in tags.iter().filter_map(Value::as_str) {
        let tag = utf16_prefix(js_trim(tag), 32);
        if tag.is_empty()
            || normalized
                .iter()
                .any(|seen| seen.to_lowercase() == tag.to_lowercase())
        {
            continue;
        }
        normalized.push(tag.to_owned());
        if normalized.len() >= 20 {
            break;
        }
    }
    normalized
}

/// The native key a create call issues: a standard key with the requested
/// limits. A legacy limit is checked after the fact, so a token or spend cap
/// reserves the smallest unit per request instead of an estimate.
fn issue_input(args: &Args, tenant: &str) -> Result<ClientKeyIssueInput, ToolError> {
    let limits = args.get("limits").and_then(Value::as_object);
    let limit = |key: &str| limits.and_then(|limits| limits.get(key)).cloned();
    let whole = |key: &str| {
        limit(key)
            .and_then(|value| value.as_f64())
            .map(|value| json!(value as u64))
    };
    let mut input = json!({
        "label": args.get("name").and_then(Value::as_str).unwrap_or_default(),
        "tenant_id": tenant,
        "model_id_format": args.get("id_format").and_then(Value::as_str).unwrap_or("prefixed"),
    });
    if let Some(rpm) = whole("rpm") {
        input["max_requests_per_minute"] = rpm;
    }
    if let Some(tokens) = whole("tokensPerDay") {
        input["max_tokens_per_day"] = tokens;
        input["reservation_tokens"] = json!(1);
    }
    if let Some(usd) = limit("usdPerMonth") {
        input["max_spend_per_month_usd"] = usd;
        input["reservation_spend_usd"] = json!(0.000001);
        if input.get("reservation_tokens").is_none() {
            input["reservation_tokens"] = json!(1);
        }
    }
    serde_json::from_value(input).map_err(|_| INTERNAL)
}

async fn create_api_key(
    control: &ControlPlane,
    caller: &Caller,
    args: &Args,
) -> Result<Value, ToolError> {
    if !caller.is_admin {
        return Err(tool_error("forbidden", "Management access required"));
    }
    let tags = args
        .get("tags")
        .and_then(Value::as_array)
        .map(|tags| normalize_tags(tags))
        .unwrap_or_default();
    if !tags.is_empty() {
        return Err(tool_error(
            "unsupported_tags",
            "API key tags are not supported by this router",
        ));
    }
    let input = issue_input(args, &caller.tenant_id)?;
    let actor = format!("mcp:{}", caller.key_id);
    let (view, secret) = control
        .issue_client_key_as(input, &actor, Some(caller.tenant_id.as_str()))
        .await
        .map_err(|_| INTERNAL)?;
    let tail_start = secret
        .char_indices()
        .rev()
        .nth(3)
        .map_or(0, |(index, _)| index);
    let now = unix_ms()?;
    Ok(json!({
        "api_key": {
            "id": view.id,
            "name": view.label,
            "tags": tags,
            "is_active": true,
            "key_hint": format!("\u{2026}{}", &secret.as_str()[tail_start..]),
            "id_format": args.get("id_format").and_then(Value::as_str).unwrap_or("prefixed"),
            "limits": args.get("limits").cloned().unwrap_or(Value::Null),
            "model_access": null,
            "bound_accounts": null,
            "role": "standard",
            "created_at": iso(now)
        },
        "key": secret.as_str(),
        "note": "Give this key to the client that needs it. It is also shown in Endpoint & Keys."
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(value: Value) -> Args {
        value.as_object().cloned().unwrap()
    }

    fn tool(name: &str) -> &'static Tool {
        TOOLS.iter().find(|tool| tool.name == name).unwrap()
    }

    #[test]
    fn messages_follow_the_legacy_rpc_schema() {
        let message = json!({"jsonrpc":"2.0","id":7,"method":"ping","extra":1});
        let parsed = parse_message(&message);
        assert_eq!(
            parsed.map(|(id, method, _)| (id.cloned(), method)),
            Some((Some(json!(7)), "ping"))
        );
        assert!(parse_message(&json!({"jsonrpc":"2.0","method":"ping"}))
            .is_some_and(|(id, _, _)| id.is_none()));
        assert!(parse_message(&json!({"jsonrpc":"2.0","id":null,"method":"ping"})).is_some());
        for invalid in [
            json!({"jsonrpc":"1.0","id":1,"method":"ping"}),
            json!({"jsonrpc":"2.0","id":{"a":1},"method":"ping"}),
            json!({"jsonrpc":"2.0","id":1,"method":""}),
            json!({"jsonrpc":"2.0","id":1}),
            json!([1]),
            json!("ping"),
        ] {
            assert!(parse_message(&invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn tool_calls_are_strict() {
        assert!(parse_tool_call(Some(&json!({"name":"get_api_key"}))).is_some());
        assert!(parse_tool_call(Some(&json!({"name":"get_api_key","arguments":{}}))).is_some());
        for invalid in [
            json!({"name":""}),
            json!({"name":"x","arguments":null}),
            json!({"name":"x","arguments":[]}),
            json!({"name":"x","_meta":{}}),
            json!([]),
        ] {
            assert!(parse_tool_call(Some(&invalid)).is_none(), "{invalid}");
        }
        assert!(parse_tool_call(None).is_none());
        assert!(valid_error_code("unknown_model"));
        assert!(!valid_error_code("Unknown"));
        assert!(!valid_error_code(""));
        assert!(!valid_error_code(&"a".repeat(65)));
    }

    #[test]
    fn argument_schemas_match_zod() {
        let list = tool("list_models");
        assert!((list.parse)(&args(json!({"limit":500,"capability":"vision"}))).is_some());
        assert!((list.parse)(&args(json!({"limit":5.0}))).is_some());
        for invalid in [
            json!({"limit":501}),
            json!({"limit":1.5}),
            json!({"limit":null}),
            json!({"capability":"teleport"}),
            json!({"min_context":0}),
            json!({"other":true}),
        ] {
            assert!((list.parse)(&args(invalid.clone())).is_none(), "{invalid}");
        }
        assert!((tool("get_model").parse)(&args(json!({}))).is_none());
        assert!((tool("get_model").parse)(&args(json!({"id":""}))).is_none());
        let recommend = tool("recommend_models");
        assert!((recommend.parse)(&args(
            json!({"needs":["tools"],"prefer":"largest_context","max_price_per_million":0})
        ))
        .is_some());
        assert!((recommend.parse)(&args(json!({"needs":["fly"]}))).is_none());
        assert!((recommend.parse)(&args(json!({"limit":51}))).is_none());
        assert!((tool("get_usage").parse)(&args(json!({"hours":721}))).is_none());
        assert!((tool("get_quotas").parse)(&args(json!({"provider":""}))).is_none());
        let create =
            parse_create_args(&args(json!({"name":"  build bot  ","limits":{"rpm":5}}))).unwrap();
        assert_eq!(create["name"], "build bot");
        assert_eq!(
            parse_create_args(&args(json!({"name":"x".repeat(150)}))).unwrap()["name"]
                .as_str()
                .map(str::len),
            Some(100)
        );
        for invalid in [
            json!({"name":"   "}),
            json!({"name":"a","limits":{"usdPerMonth":0.001}}),
            json!({"name":"a","limits":{"rpm":0}}),
            json!({"name":"a","limits":{"burst":1}}),
            json!({"name":"a","id_format":"bare"}),
            json!({"name":"a","tags":[1]}),
        ] {
            assert!(
                parse_create_args(&args(invalid.clone())).is_none(),
                "{invalid}"
            );
        }
        assert_eq!(utf16_prefix("a\u{1F600}b", 2), "a");
        assert_eq!(js_trim("\u{feff} x \n"), "x");
    }

    #[test]
    fn transport_guards_follow_the_legacy_route() {
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://localhost:3000"),
        );
        assert!(origin_allowed(&headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://[::1]:3000"),
        );
        assert!(origin_allowed(&headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!origin_allowed(&headers));
        headers.insert(header::ORIGIN, HeaderValue::from_static("null"));
        assert!(!origin_allowed(&headers));
        let mut auth = HeaderMap::new();
        auth.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer   abc"),
        );
        assert_eq!(bearer_token(&auth).as_deref(), Some("abc"));
        auth.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer a b"),
        );
        assert_eq!(bearer_token(&auth), None);
        auth.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(bearer_token(&auth), None);
        let mut local = Request::new(axum::body::Body::empty());
        assert!(!loopback_peer(&local), "no socket peer fails closed");
        local
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        assert!(loopback_peer(&local));
        let mut proxied = Request::new(axum::body::Body::empty());
        proxied
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        proxied
            .headers_mut()
            .insert("x-forwarded-for", HeaderValue::from_static("203.0.113.9"));
        assert!(
            !loopback_peer(&proxied),
            "a proxied loopback peer is not local"
        );
        let mut mapped = Request::new(axum::body::Body::empty());
        mapped.extensions_mut().insert(ConnectInfo(
            "[::ffff:127.0.0.1]:9".parse::<SocketAddr>().unwrap(),
        ));
        assert!(loopback_peer(&mapped));
        let mut remote = Request::new(axum::body::Body::empty());
        remote
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 9))));
        assert!(!loopback_peer(&remote));
    }

    fn catalog() -> Vec<Value> {
        filter_catalog(vec![
            json!({"id":"openai/gpt-a","owned_by":"openai","type":"chat","context_length":128000,
                   "capabilities":{"tool_calling":true,"vision":true},"pricing":{"input":2,"output":8}}),
            json!({"id":"openai/gpt-b","owned_by":"openai","type":"chat","context_length":200000,
                   "capabilities":{"tool_calling":true},"pricing":{"input":1,"output":3}}),
            json!({"id":"anthropic/claude","owned_by":"anthropic","type":"chat","context_length":200000,
                   "capabilities":{"tool_calling":true,"reasoning":true}}),
            json!({"id":"openai/embed","owned_by":"openai","type":"embedding"}),
            json!({"id":"team","owned_by":"combo","type":"chat","strategy":"priority","members":["openai/gpt-a","anthropic/claude"]}),
        ])
    }

    #[test]
    fn summaries_follow_the_legacy_catalog_tools() {
        let models = catalog();
        assert_eq!(models.len(), 4, "typed media rows are dropped");
        let row = Value::Object(summary(&models[0], true));
        assert_eq!(row["kind"], "model");
        assert_eq!(row["provider"], json!({"id":"openai","name":"openai"}));
        assert_eq!(row["capabilities"], json!(["vision", "tools"]));
        assert_eq!(row["price_per_million"], json!({"input":2,"output":8}));
        assert_eq!(row["free"], Value::Null);
        assert_eq!(row["parameters"], Value::Null);
        assert_eq!(row["status"], json!({"state":"unknown"}));
        let combo = Value::Object(summary(&models[3], false));
        assert_eq!(combo["kind"], "combo");
        assert_eq!(combo["provider"], Value::Null);
        assert_eq!(combo["strategy"], "priority");
        assert!(combo.get("parameters").is_none());
        let listed = list_models(
            &args(json!({"capability":"tools","limit":1})),
            &models,
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(listed["total"], 3);
        assert_eq!(listed["truncated"], true);
        let searched = list_models(
            &args(json!({"search":"CLAUDE","include_combos":false})),
            &models,
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(searched["total"], 1);
    }

    fn account(id: &str, provider: &str) -> AccountState {
        AccountState {
            id: id.into(),
            provider: provider.into(),
            enabled: true,
            terminal: None,
            cooldown_until_unix_ms: 0,
            lockouts: Vec::new(),
        }
    }

    #[test]
    fn account_health_follows_the_legacy_connection_rules() {
        use crate::availability::TerminalStatus;
        let now = 1_000_000;
        assert_eq!(
            connection_health(&account("a", "openai"), "m", false, now).usable,
            Some(true)
        );
        let mut disabled = account("a", "openai");
        disabled.enabled = false;
        assert_eq!(
            connection_health(&disabled, "m", false, now).state,
            "disabled"
        );
        let mut spent = account("a", "openrouter");
        spent.terminal = Some(TerminalStatus::CreditsExhausted);
        assert_eq!(
            connection_health(&spent, "m", false, now).state,
            "quota_exhausted"
        );
        assert_eq!(
            connection_health(&spent, "x/y:free", false, now),
            Health::UNKNOWN
        );
        let mut banned = account("a", "openai");
        banned.terminal = Some(TerminalStatus::Banned);
        assert_eq!(
            connection_health(&banned, "m", false, now).state,
            "unavailable"
        );
        let mut cooling = account("a", "openai");
        cooling.cooldown_until_unix_ms = now + 5_000;
        let health = connection_health(&cooling, "m", false, now);
        assert_eq!(
            (health.state, health.until),
            ("rate_limited", Some(iso(now + 5_000)))
        );
        let mut locked = account("a", "openai");
        locked.lockouts.push(("m".into(), now + 1));
        assert_eq!(
            connection_health(&locked, "m", false, now).state,
            "unavailable"
        );
        assert_eq!(connection_health(&locked, "other", false, now).state, "ok");
        assert_eq!(
            connection_health(&account("a", "openai"), "m", true, now).state,
            "quota_exhausted"
        );
        let mut result = HashMap::from([
            (
                "openai/gpt-a".to_owned(),
                Health::unusable("rate_limited", None),
            ),
            (
                "anthropic/claude".to_owned(),
                Health::unusable("quota_exhausted", None),
            ),
        ]);
        combine_combos(&catalog(), &mut result);
        assert_eq!(result["team"].state, "quota_exhausted");
        result.insert(
            "anthropic/claude".into(),
            Health {
                state: "ok",
                until: None,
                usable: Some(true),
            },
        );
        combine_combos(&catalog(), &mut result);
        assert_eq!(result["team"].usable, Some(true));
    }

    #[test]
    fn recommendations_rank_usable_models_like_the_legacy_tool() {
        let models = catalog();
        let ok = Health {
            state: "ok",
            until: None,
            usable: Some(true),
        };
        let health = models
            .iter()
            .map(|model| (str_field(model, "id").unwrap().to_owned(), ok.clone()))
            .collect::<HashMap<_, _>>();
        let result = recommend_models(
            &args(json!({"needs":["tools"],"current":"openai/gpt-a"})),
            &models,
            &health,
        )
        .unwrap();
        let ids = result["recommendations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        // Priced first, cheapest first; unpriced rows follow; the combo
        // declares no tool capability.
        assert_eq!(ids, ["openai/gpt-b", "anthropic/claude"]);
        let first = &result["recommendations"][0];
        assert_eq!(first["delta"]["price_delta_pct"], json!(-60));
        assert_eq!(
            first["why_text"],
            "supports tools; 60% cheaper; 72000 more context tokens"
        );
        assert_eq!(result["criteria"]["min_context"], Value::Null);
        assert_eq!(result["current"]["id"], "openai/gpt-a");
        let equivalent = recommend_models(
            &args(json!({"equivalent_to":"openai/gpt-a"})),
            &models,
            &health,
        )
        .unwrap();
        assert_eq!(equivalent["criteria"]["needs"], json!(["vision", "tools"]));
        assert_eq!(equivalent["considered"], 0);
        assert_eq!(
            recommend_lookup(&args(json!({"current":"nope"})), &models),
            Err(tool_error("unknown_model", "Model not found for this key"))
        );
    }

    #[test]
    fn providers_group_accounts_like_the_legacy_listing() {
        let now = 10_000;
        let mut cooling = account("b", "openai");
        cooling.cooldown_until_unix_ms = now + 60_000;
        let mut off = account("c", "anthropic");
        off.enabled = false;
        let model_ids = HashMap::from([
            (
                "openai".to_owned(),
                HashSet::from(["openai/gpt-a".to_owned(), "openai/gpt-b".to_owned()]),
            ),
            (
                "anthropic".to_owned(),
                HashSet::from(["anthropic/claude".to_owned()]),
            ),
        ]);
        let listing = provider_listing(&[account("a", "openai"), cooling, off], &model_ids, now);
        assert_eq!(listing["total"], 2);
        assert_eq!(listing["providers"][0]["id"], "anthropic");
        assert_eq!(listing["providers"][0]["status"]["state"], "disabled");
        assert_eq!(listing["providers"][0]["usable"], false);
        assert_eq!(listing["providers"][1]["accounts"]["rate_limited"], 1);
        assert_eq!(listing["providers"][1]["status"]["state"], "ok");
        assert_eq!(listing["providers"][1]["models"], 2);
    }

    #[test]
    fn create_inputs_map_legacy_limits_and_tags() {
        assert_eq!(
            normalize_tags(&[json!(" a "), json!("A"), json!(""), json!("b")]),
            ["a", "b"]
        );
        let input = issue_input(
            &args(json!({"name":"bot","limits":{"rpm":5,"tokensPerDay":1000,"usdPerMonth":2.5},"id_format":"flat"})),
            "red",
        )
        .unwrap();
        assert_eq!(input.label, "bot");
        assert_eq!(input.model_id_format.as_deref(), Some("flat"));
        assert_eq!(input.max_requests_per_minute, Some(5));
        assert_eq!(input.max_tokens_per_day, Some(1000));
        assert_eq!(input.reservation_tokens, Some(1));
        assert_eq!(input.max_spend_per_month_usd, Some(2.5));
        assert_eq!(utc_month_start(1_767_323_045_678), 1_767_225_600_000);
        assert_eq!(utc_day_start(1_767_323_045_678), 1_767_312_000_000);
    }
}
