//! The Cursor account, ported from the legacy `CursorExecutor`
//! (`open-sse/executors/cursor.ts` and `executors/cursor/*`), its refresh
//! (`services/tokenRefresh/providers/cursor.ts`) and API key exchange
//! (`services/cursorApiKeyAuth.ts`).
//!
//! Cursor serves every model through `agent.v1.AgentService/Run`, a
//! bidirectional Connect RPC over HTTP/2: the request is one protobuf frame,
//! and while the answer streams the server asks for the request context, the
//! MCP state and KV blobs, and offers built-in tools, each of which must be
//! answered on the same stream. The agent host is assigned per account by
//! `GetServerConfig`. This module opens that stream itself (the `h2` crate,
//! TLS with ALPN `h2`), answers the server like the legacy executor and
//! translates the interaction updates into OpenAI chat chunks, or one
//! `chat.completion` for a client that did not ask for a stream.
//!
//! Client tools are declared to Cursor as one MCP server (`cursor_tools`):
//! an MCP call, or a built-in request a declared tool can carry, becomes an
//! OpenAI tool call, and the turn's stream stays open in an in-process session
//! so the client's `role: "tool"` follow-up is answered on it (legacy
//! `cursorSessionManager`); without a live session the follow-up resumes cold
//! with the flattened history.
//!
//! Streamed text passes the history-dialect narration scrubber and Composer
//! answers the inline tool-call parser (`cursor_text`); prior assistant turns
//! are scrubbed when the history is flattened.
//!
//! Images ride in the run request (`cursor_images`), Cursor's git diff and
//! native TodoWrite requests become calls of a compatible declared shell or
//! TodoWrite tool, the provider's custom headers reach the HTTP/2 request,
//! and an account whose proxy is an HTTP or HTTPS registry entry opens the
//! stream through a CONNECT tunnel (legacy `h2ProxyConnect`).
//!
//! Narrower than the legacy: the live model catalog is not ported, a SOCKS
//! proxy is refused for the HTTP/2 stream (the legacy tunnels it), and the
//! unbridged built-in requests are rejected as the legacy does when no client
//! tool can take them.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::control_plane::proxy_registry::ProxyEndpoint;
use crate::cursor_images::Image;
use crate::cursor_proto::{self as proto, Delta, KvEvent, TurnUsage};
use crate::cursor_text::{self as text, ComposerStream, Scrubber};
use crate::cursor_tools::{self as tools, Held, Platform, Tool};
use crate::kiro_eventstream::{json_string, JsJson};

/// The Cursor API host (`GetServerConfig`, token exchange).
pub(crate) const API_URL: &str = "https://api2.cursor.sh";
/// Legacy `CURSOR_REFRESH_URL` / `CURSOR_API_KEY_EXCHANGE_URL`.
pub(crate) const REFRESH_URL: &str = "https://api2.cursor.sh/auth/exchange_user_api_key";
/// Legacy `CURSOR_AGENT_CLI_VERSION`, sent as `cli-<id>` (headless pin).
const CLIENT_VERSION: &str = "cli-2026.07.08-0c04a8a";
const SERVER_CONFIG_PATH: &str = "/aiserver.v1.ServerConfigService/GetServerConfig";
const AGENT_PATH: &str = "/agent.v1.AgentService/Run";
const SERVER_CONFIG_TIMEOUT: Duration = Duration::from_secs(10);
const AGENT_URL_TTL: Duration = Duration::from_secs(60 * 60);
const AGENT_URL_CACHE_LIMIT: usize = 1_000;
const STREAM_TIMEOUT: Duration = Duration::from_secs(300);
const UNKNOWN_EXEC_IDLE: Duration = Duration::from_secs(15);
const KV_GRACE: Duration = Duration::from_secs(2);
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 1024 * 1024;
/// Legacy `CURSOR_SESSION_IDLE_TTL_MS` default.
const SESSION_IDLE: Duration = Duration::from_secs(5 * 60);
/// Legacy `CursorSessionManager` `maxSessions`.
const SESSION_LIMIT: usize = 100;
/// Legacy `DEFAULT_BUFFER_TOKENS` of `addBufferToUsage`.
const USAGE_BUFFER_TOKENS: u64 = 2_000;
const EMPTY_TURN_MESSAGE: &str = "Cursor returned an empty turn (often usage/quota exhausted). Try model \"auto\", or check Usage \u{2192} Provider Limits / raise Cursor limits.";

// ─── Account ────────────────────────────────────────────────────────────────

/// A Cursor user API key (`crsr_…`), exchanged for a session token.
pub(crate) fn is_api_key(token: &str) -> bool {
    token.starts_with("crsr_")
}

/// Legacy `stripCursorOAuthTokenPrefix`: IDE tokens may carry `<user>::<jwt>`.
pub(crate) fn strip_token_prefix(token: &str) -> &str {
    if token.contains("::") {
        token.split("::").nth(1).unwrap_or_default()
    } else {
        token
    }
}

/// The `exp` claim (seconds) of a JWT, unverified.
fn jwt_expiry(token: &str) -> Option<f64> {
    use base64::Engine;
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(parts[1].trim_end_matches('='))
        .ok()?;
    let payload: serde_json::Value = serde_json::from_slice(&payload).ok()?;
    payload.get("exp")?.as_f64().filter(|exp| exp.is_finite())
}

/// The unverified `exp` of a session token (an imported IDE session without a
/// stored expiry).
pub(crate) fn access_token_expiry(token: &str) -> Option<u64> {
    jwt_expiry(token)
        .map(f64::floor)
        .filter(|exp| *exp >= 1.0 && *exp < 1e15)
        .map(|exp| exp as u64)
}

/// A refreshed Cursor session.
#[derive(Debug, PartialEq)]
pub(crate) struct Refreshed {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) expires_at_unix: i64,
}

/// Legacy `refreshCursorToken` (an OAuth session: the rotated refresh token
/// when given, the access token's `exp` less five minutes, else an hour) and
/// `exchangeCursorApiKey` (an API key is its own refresh credential: the
/// session token's `exp`, else 55 minutes).
pub(crate) fn parse_refresh(
    body: &serde_json::Value,
    refresh: &str,
    now: i64,
) -> Option<Refreshed> {
    let access = body
        .get("accessToken")
        .and_then(serde_json::Value::as_str)
        .filter(|token| !token.is_empty())?;
    let api_key = is_api_key(refresh);
    let refresh_token = if api_key {
        refresh
    } else {
        body.get("refreshToken")
            .and_then(serde_json::Value::as_str)
            .filter(|token| !token.is_empty())
            .unwrap_or(refresh)
    };
    let expires = match jwt_expiry(access) {
        Some(exp) if api_key => exp.floor() as i64,
        Some(exp) => exp.floor() as i64 - 300,
        None if api_key => now + 55 * 60,
        None => now + 60 * 60,
    };
    Some(Refreshed {
        access_token: access.to_owned(),
        refresh_token: refresh_token.to_owned(),
        expires_at_unix: Some(expires).filter(|value| *value > 0)?,
    })
}

/// Legacy refresh outcomes: 401 and 403 need re-authentication.
pub(crate) fn terminal_refresh_status(status: u16) -> bool {
    matches!(status, 401 | 403)
}

/// Legacy `isRetryableRefreshStatus`.
pub(crate) fn retryable_refresh_status(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504)
}

// ─── JavaScript value helpers ───────────────────────────────────────────────

/// `String(value)` / a template literal of a JSON value.
fn js_string(value: &JsJson) -> String {
    match value {
        JsJson::Null => "null".to_owned(),
        JsJson::Bool(flag) => flag.to_string(),
        JsJson::Number(number) => crate::response_cache::js_number(*number),
        JsJson::String(text) => text.clone(),
        JsJson::Array(items) => items
            .iter()
            .map(|item| match item {
                JsJson::Null => String::new(),
                item => js_string(item),
            })
            .collect::<Vec<_>>()
            .join(","),
        JsJson::Object(_) => "[object Object]".to_owned(),
    }
}

/// A member that is neither missing nor `null` (`??`).
fn present<'a>(value: &'a JsJson, key: &str) -> Option<&'a JsJson> {
    value
        .get(key)
        .filter(|value| !matches!(value, JsJson::Null))
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, units)` on UTF-16 code units (a split pair is dropped).
fn utf16_prefix(text: &str, units: usize) -> String {
    let mut count = 0;
    let mut out = String::new();
    for ch in text.chars() {
        count += ch.len_utf16();
        if count > units {
            break;
        }
        out.push(ch);
    }
    out
}

// ─── Request ────────────────────────────────────────────────────────────────

/// Legacy `messageContentToText`.
pub(crate) fn content_text(content: Option<&JsJson>) -> String {
    match content {
        Some(JsJson::String(text)) => text.clone(),
        Some(JsJson::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(JsJson::as_str))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn role(message: &JsJson) -> Option<&str> {
    message.get("role").and_then(JsJson::as_str)
}

/// Legacy `flattenMessages`.
fn flatten_messages(messages: Option<&JsJson>) -> String {
    let Some(JsJson::Array(messages)) = messages else {
        return String::new();
    };
    if messages.is_empty() {
        return String::new();
    }
    let system: Vec<String> = messages
        .iter()
        .filter(|message| role(message) == Some("system"))
        .map(|message| content_text(message.get("content")))
        .filter(|text| !text.is_empty())
        .collect();
    let turn: Vec<&JsJson> = messages
        .iter()
        .filter(|message| role(message) != Some("system"))
        .collect();
    let body = if turn.len() == 1
        && role(turn[0]) == Some("user")
        && !turn[0].get("tool_calls").is_some_and(JsJson::truthy)
    {
        content_text(turn[0].get("content"))
    } else {
        turn.iter()
            .flat_map(|message| message_lines(message))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    if system.is_empty() {
        body
    } else {
        format!("{}\n\n{body}", system.join("\n\n"))
    }
}

fn message_lines(message: &JsJson) -> Vec<String> {
    let text = content_text(message.get("content"));
    match role(message) {
        Some("user") => (!text.is_empty())
            .then(|| format!("User: {text}"))
            .into_iter()
            .collect(),
        Some("assistant") => {
            // Prior assistant text is scrubbed of the history dialect so a
            // leaked construct does not re-anchor the model's mimicry.
            let mut lines: Vec<String> = (!text.is_empty())
                .then(|| {
                    let scrubbed = text::scrub(&text);
                    format!(
                        "Assistant: {}",
                        if scrubbed.is_empty() {
                            &text
                        } else {
                            &scrubbed
                        }
                    )
                })
                .into_iter()
                .collect();
            if let Some(JsJson::Array(calls)) = message.get("tool_calls") {
                for call in calls {
                    let function = present(call, "function");
                    let name = function
                        .and_then(|function| present(function, "name"))
                        .map_or_else(|| "(unknown)".to_owned(), js_string);
                    let arguments = function
                        .and_then(|function| present(function, "arguments"))
                        .map_or_else(String::new, js_string);
                    let id = call
                        .get("id")
                        .map_or_else(|| "undefined".to_owned(), js_string);
                    lines.push(format!(
                        "Assistant called tool {name} ({id}) with arguments: {arguments}"
                    ));
                }
            }
            lines
        }
        Some("tool") => {
            let id =
                present(message, "tool_call_id").map_or_else(|| "(unknown)".to_owned(), js_string);
            vec![format!("Tool result ({id}): {text}")]
        }
        other => (!text.is_empty())
            .then(|| format!("{}: {text}", other.unwrap_or("undefined")))
            .into_iter()
            .collect(),
    }
}

/// Legacy `buildCursorOutputConstraints`.
fn output_constraints(body: &JsJson) -> String {
    let mut constraints = Vec::new();
    let max = present(body, "max_completion_tokens").or_else(|| present(body, "max_tokens"));
    if let Some(max) = max
        .and_then(JsJson::as_f64)
        .filter(|max| max.is_finite())
        .map(f64::floor)
        .filter(|max| *max > 0.0)
    {
        constraints.push(format!(
            "Keep the answer within about {} output tokens.",
            crate::response_cache::js_number(max)
        ));
    }
    match body.get("stop") {
        Some(JsJson::String(stop)) if !stop.is_empty() => constraints.push(format!(
            "Do not include any text at or after this stop sequence: {stop}"
        )),
        Some(JsJson::Array(stops)) if !stops.is_empty() => constraints.push(format!(
            "Stop before any of these sequences: {}",
            stops
                .iter()
                .filter(|stop| stop.truthy())
                .map(js_string)
                .collect::<Vec<_>>()
                .join(", ")
        )),
        _ => {}
    }
    if let Some(format) = body
        .get("response_format")
        .filter(|value| value.is_object_like())
    {
        match format.get("type").and_then(JsJson::as_str) {
            Some("json_object") => constraints.push(
                "Return a single valid JSON object and no surrounding prose or code fences."
                    .to_owned(),
            ),
            Some("json_schema") => {
                let schema = match format.get("json_schema") {
                    Some(nested) if nested.is_object_like() => present(nested, "schema"),
                    _ => present(format, "schema"),
                };
                constraints.push(format!(
                    "Return only valid JSON (no prose or code fences) matching this schema: {}",
                    schema.unwrap_or(format).stringify()
                ));
            }
            _ => {}
        }
    }
    if constraints.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nOUTPUT CONSTRAINTS:\n{}",
            constraints
                .iter()
                .map(|constraint| format!("- {constraint}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
}

/// The user text of legacy `assembleTextAndTools`: the flattened messages,
/// behind the tool-commit directive when the turn declares tools, and the
/// output constraints.
fn user_text(body: &JsJson) -> String {
    let choice = body.get("tool_choice");
    let declares_tools = choice.and_then(JsJson::as_str) != Some("none")
        && matches!(body.get("tools"), Some(JsJson::Array(tools)) if !tools.is_empty());
    let mut text = flatten_messages(body.get("messages"));
    if declares_tools {
        text = format!(
            "{}{}\n\n{text}",
            tools::TOOL_DIRECTIVE,
            tools::choice_directive(choice)
        );
    }
    text + &output_constraints(body)
}

/// Legacy `estimateTokenCount`.
fn estimate_token_count(text: &str) -> u64 {
    let cjk = |ch: char| matches!(ch, '\u{3000}'..='\u{9fff}' | '\u{f900}'..='\u{faff}');
    let astral_cjk = |ch: char| matches!(ch, '\u{20000}'..='\u{2fa1f}');
    let cjk_count = text
        .chars()
        .filter(|ch| cjk(*ch) || astral_cjk(*ch))
        .count() as u64;
    let mut tokens = 0_u64;
    let mut word = false;
    let mut previous_lower = false;
    for unit in text.encode_utf16() {
        let ch = char::from_u32(u32::from(unit));
        let ch = ch.map(|ch| if cjk(ch) { ' ' } else { ch });
        match ch {
            Some(ch) if (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}' => {
                word = false;
                previous_lower = false;
            }
            Some(ch) if ch.is_ascii_alphanumeric() || ch == '_' => {
                if !word || (previous_lower && ch.is_ascii_uppercase()) {
                    tokens += 1;
                }
                word = true;
                previous_lower = ch.is_ascii_lowercase();
            }
            _ => {
                tokens += 1;
                word = false;
                previous_lower = false;
            }
        }
    }
    cjk_count + (tokens as f64 * 1.3).ceil() as u64
}

/// Legacy `estimateInputTokens` of the request body.
fn estimate_input_tokens(body: &JsJson) -> u64 {
    match body {
        JsJson::Object(members) if matches!(body.get("tools"), Some(JsJson::Array(_))) => {
            let tools = body.get("tools").map(JsJson::stringify).unwrap_or_default();
            let rest = JsJson::Object(
                members
                    .iter()
                    .filter(|(name, _)| name != "tools")
                    .cloned()
                    .collect(),
            );
            estimate_token_count(&rest.stringify()) + utf16_len(&tools).div_ceil(6) as u64
        }
        body => estimate_token_count(&body.stringify()),
    }
}

/// Legacy `estimateOutputTokens`.
fn estimate_output_tokens(length: usize) -> u64 {
    if length == 0 {
        0
    } else {
        ((length as f64 / 3.5).ceil() as u64).max(1)
    }
}

/// One Cursor turn, ready to send.
pub(crate) struct Turn {
    frame: Vec<u8>,
    model: String,
    stream: bool,
    prompt_estimate: u64,
    /// The client tools Cursor may use (legacy `selectCursorBridgeTools`).
    tools: Vec<Tool>,
    platform: Option<Platform>,
    /// The client's `conversation_id`, if it sent one.
    conversation: Option<String>,
    /// The conversation the run request names (the client's, or a new one).
    key: String,
    /// The request carries tool results Cursor may still be waiting for.
    follow_up: bool,
    /// Each `role: "tool"` message: its tool call id and text.
    results: Vec<(String, String)>,
    /// The images' KV blobs (id, bytes), answered on the stream.
    blobs: Vec<(Vec<u8>, Vec<u8>)>,
    /// The latest structured TodoWrite list of the history.
    todo_history: Option<tools::TodoHistory>,
}

/// Builds the run request of a chat request (legacy `buildRequest` without
/// the live catalog) with the images `cursor_images::resolve` prepared.
pub(crate) fn prepare(payload: &[u8], model: &str, images: &[Image]) -> Result<Turn, &'static str> {
    let body: JsJson = serde_json::from_slice(payload).map_err(|_| "Invalid request body")?;
    let choice = body.get("tool_choice");
    let declared = tools::definitions(body.get("tools"));
    let run_tools = if choice.and_then(JsJson::as_str) == Some("none") {
        Vec::new()
    } else {
        tools::defs(&declared)
    };
    let effort = ["reasoning_effort", "reasoning", "output_config"]
        .iter()
        .enumerate()
        .find_map(|(index, key)| {
            let value = if index == 0 {
                present(&body, key)
            } else {
                present(&body, key).and_then(|nested| present(nested, "effort"))
            };
            value.map(|value| value.as_str().map(str::to_owned))
        })
        .flatten();
    let conversation = body
        .get("conversation_id")
        .and_then(JsJson::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let key = match &conversation {
        Some(id) => id.clone(),
        None => uuid_v4().ok_or("Cursor request identity unavailable")?,
    };
    let message_id = uuid_v4().ok_or("Cursor request identity unavailable")?;
    let messages = match body.get("messages") {
        Some(JsJson::Array(messages)) => messages.as_slice(),
        _ => &[],
    };
    let tool_id = |message: &JsJson| {
        message
            .get("tool_call_id")
            .and_then(JsJson::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let results: Vec<(String, String)> = messages
        .iter()
        .filter(|message| role(message) == Some("tool"))
        .map(|message| (tool_id(message), content_text(message.get("content"))))
        .collect();
    let follow_up = messages.last().and_then(role) == Some("tool")
        || results.iter().any(|(id, _)| !id.is_empty());
    let (selected, blobs): (Vec<Vec<u8>>, Vec<(Vec<u8>, Vec<u8>)>) = images
        .iter()
        .map(|image| {
            let (body, blob) = image.selected();
            (body, (blob, image.data.clone()))
        })
        .unzip();
    Ok(Turn {
        frame: proto::run_request(
            model,
            effort.as_deref(),
            &user_text(&body),
            &key,
            &message_id,
            &run_tools,
            &selected,
        ),
        model: model.to_owned(),
        stream: body.get("stream") == Some(&JsJson::Bool(true)),
        prompt_estimate: estimate_input_tokens(&body),
        tools: tools::select(&declared, choice).unwrap_or_default(),
        platform: tools::platform(body.get("messages")),
        conversation,
        key,
        follow_up,
        results,
        blobs,
        todo_history: tools::todo_history(body.get("messages")),
    })
}

pub(crate) fn uuid_v4() -> Option<String> {
    let mut value = [0_u8; 16];
    getrandom::fill(&mut value).ok()?;
    value[6] = (value[6] & 0x0f) | 0x40;
    value[8] = (value[8] & 0x3f) | 0x80;
    let value = hex::encode(value);
    Some(format!(
        "{}-{}-{}-{}-{}",
        &value[0..8],
        &value[8..12],
        &value[12..16],
        &value[16..20],
        &value[20..32]
    ))
}

// ─── Errors ─────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Classified {
    pub(crate) status: u16,
    pub(crate) kind: &'static str,
    pub(crate) message: String,
}

fn sanitize(value: &str) -> String {
    static PATTERNS: OnceLock<[regex::Regex; 3]> = OnceLock::new();
    let [credential, path, jwt] = PATTERNS.get_or_init(|| {
        [
            regex::Regex::new(
                r#"(?i)(?-u:\b)(authorization|auth[_-]?token|cursor[_-]?token|bearer)=([^&\s"',;]+)"#,
            )
            .expect("credential pattern"),
            regex::Regex::new(
                r#"(?:/Users/[^ "';,]+|/home/[^ "';,]+|[A-Za-z]:\\Users\\[^ "';,]+)"#,
            )
            .expect("path pattern"),
            regex::Regex::new(r"eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+")
                .expect("jwt pattern"),
        ]
    });
    let value = credential.replace_all(value, "$1=[REDACTED]");
    let value = path.replace_all(&value, "[REDACTED_PATH]");
    jwt.replace_all(&value, "[REDACTED_JWT]").into_owned()
}

const QUOTA_CUES: [&str; 8] = [
    "too many requests",
    "quota",
    "rate limit",
    "rate-limit",
    "throttl",
    "out of usage",
    "increase limits",
    "actionrequired",
];

fn request_too_large(lower: &str) -> bool {
    static PATTERNS: OnceLock<[regex::Regex; 2]> = OnceLock::new();
    if QUOTA_CUES.iter().any(|cue| lower.contains(cue)) {
        return false;
    }
    let patterns = PATTERNS.get_or_init(|| {
        [
            regex::Regex::new(r"request exceeds .*size").expect("size pattern"),
            regex::Regex::new(r"request (?:body|size) exceeds .*(?:size|limit)")
                .expect("limit pattern"),
        ]
    });
    [
        "tool catalog too large",
        "tool registration too large",
        "too many tools",
        "message too large",
        "payload too large",
        "request too large",
        "maximum allowed size",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
        || patterns.iter().any(|pattern| pattern.is_match(lower))
}

/// Legacy `classifyCursorErrorKind`.
fn error_kind(raw: &str) -> &'static str {
    let lower = raw.to_lowercase();
    let any = |cues: &[&str]| cues.iter().any(|cue| lower.contains(cue));
    if any(&["resource_exhausted", "resource exhausted"]) {
        return if request_too_large(&lower) {
            "invalid"
        } else {
            "rate_limit"
        };
    }
    if any(&QUOTA_CUES) {
        return "rate_limit";
    }
    if lower.contains("ai model not found")
        || (lower.contains("reset after") && lower.contains("model not found"))
    {
        return "rate_limit";
    }
    if any(&[
        "unauthenticated",
        "unauthorized",
        "permission_denied",
        "permission denied",
        "forbidden",
        "invalid token",
        "expired token",
        "authentication",
        "access denied",
    ]) {
        return "auth";
    }
    if any(&["unavailable", "overloaded", "temporarily", "server is busy"]) {
        return "overload";
    }
    if any(&[
        "invalid",
        "not found",
        "unsupported",
        "malformed",
        "unimplemented",
    ]) {
        return "invalid";
    }
    if any(&["timed out", "timeout", "etimedout", "deadline"]) {
        return "timeout";
    }
    if any(&[
        "econnreset",
        "econnrefused",
        "goaway",
        "nghttp2",
        "socket hang up",
        "connection reset",
    ]) {
        return "connection";
    }
    "upstream"
}

/// Legacy `classifyCursorError`: a secret-safe message, status and type.
pub(crate) fn classify(raw: &str) -> Classified {
    static EXHAUSTED: OnceLock<regex::Regex> = OnceLock::new();
    let kind = error_kind(raw);
    let exhausted =
        EXHAUSTED.get_or_init(|| regex::Regex::new(r"(?i)resource[_ ]exhausted").expect("pattern"));
    let detail = utf16_prefix(
        &exhausted.replace_all(&sanitize(raw), "resource limit exceeded"),
        500,
    );
    let (status, error_type, prefix) = match kind {
        "rate_limit" => (
            429,
            "rate_limit_error",
            "Cursor rate limit / usage exceeded",
        ),
        "auth" => (401, "authentication_error", "Cursor authentication failed"),
        "invalid" => (400, "invalid_request_error", "Cursor invalid request"),
        "overload" => (502, "api_error", "Cursor server overloaded"),
        "timeout" => (502, "api_error", "Cursor request timed out"),
        "connection" => (502, "api_error", "Cursor connection failed"),
        _ => (502, "api_error", "Cursor upstream error"),
    };
    let message = if detail.starts_with(prefix) {
        detail
    } else if detail.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}: {detail}")
    };
    Classified {
        status,
        kind: error_type,
        message,
    }
}

/// Legacy `resolveCursorEmptyTurnError` (no Provider Limits hint).
fn empty_turn_error(upstream: Option<&str>) -> Classified {
    match upstream.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => classify(text),
        None => Classified {
            status: 502,
            kind: "api_error",
            message: EMPTY_TURN_MESSAGE.to_owned(),
        },
    }
}

/// Legacy `tryParseJsonError`: a JSON error envelope in a data frame.
fn json_frame_error(payload: &[u8]) -> Option<(String, u16)> {
    if payload.len() < 2 || payload[0] != b'{' {
        return None;
    }
    let text = String::from_utf8_lossy(payload);
    if !text.contains("\"error\"") {
        return None;
    }
    let parsed: JsJson = serde_json::from_str(&text).ok()?;
    let error = parsed.get("error").filter(|error| error.truthy());
    let field = |path: &[&str]| error_member(error, path);
    let code = field(&["code"]).and_then(JsJson::as_str).map(str::to_owned);
    let raw = field(&["details", "0", "debug", "details", "title"])
        .or_else(|| field(&["details", "0", "debug", "details", "detail"]))
        .or_else(|| field(&["message"]))
        .map(js_string)
        .unwrap_or_else(|| match error.and_then(|error| error.get("code")) {
            Some(JsJson::String(code)) => format!("{code}: {text}"),
            _ => text.to_string(),
        });
    let hint = match code {
        Some(code) if !raw.to_lowercase().contains(&code.to_lowercase()) => {
            format!("{code}: {raw}")
        }
        _ => raw,
    };
    let classified = classify(&hint);
    Some((classified.message, classified.status))
}

/// `error?.a?.b…`: a truthy member of the error envelope (`"0"` indexes an array).
fn error_member<'a>(error: Option<&'a JsJson>, path: &[&str]) -> Option<&'a JsJson> {
    let mut value = error?;
    for key in path {
        value = match (*key, value) {
            ("0", JsJson::Array(items)) => items.first()?,
            (_, JsJson::Array(_)) => return None,
            (key, value) => value.get(key)?,
        };
    }
    Some(value).filter(|value| value.truthy())
}

/// Legacy `connectEndStreamError`: an error in the Connect end-of-stream frame.
fn end_stream_error(payload: &[u8]) -> Option<String> {
    let parsed: JsJson = serde_json::from_slice(payload).ok()?;
    let error = parsed
        .get("error")
        .filter(|error| error.truthy() && error.is_object_like())?;
    let code = error
        .get("code")
        .and_then(JsJson::as_str)
        .unwrap_or("unknown");
    let message = error
        .get("message")
        .and_then(JsJson::as_str)
        .map(|message| format!(": {}", utf16_prefix(message, 200)))
        .unwrap_or_default();
    Some(format!(
        "cursor-agent stream ended with error {code}{message}"
    ))
}

// ─── Composer ───────────────────────────────────────────────────────────────

/// Legacy `isComposerModel`.
fn is_composer(model: &str) -> bool {
    let id = model.rsplit('/').next().unwrap_or_default().to_lowercase();
    id == "composer" || id.starts_with("composer-")
}

/// Legacy `visibleComposerContentFromThinking`: the reply after the last
/// `</think>`, without its `<|final|>` markers.
fn composer_visible(thinking: &str) -> String {
    static MARKERS: OnceLock<[regex::Regex; 2]> = OnceLock::new();
    let [open, close] = MARKERS.get_or_init(|| {
        [
            regex::Regex::new(r"(?i)^\s*<[｜|]\s*final\s*[｜|]>\s*").expect("open marker"),
            regex::Regex::new(r"(?i)\s*<[｜|]\s*/\s*final\s*[｜|]>\s*$").expect("close marker"),
        ]
    });
    let Some(end) = thinking.rfind("</think>") else {
        return String::new();
    };
    let mut visible = thinking[end + "</think>".len()..].trim_start().to_owned();
    if open.is_match(&visible) {
        visible = open.replace(&visible, "").into_owned();
    } else {
        let rest = visible.trim_start();
        if let Some(after) = rest.strip_prefix('<') {
            let next = after.chars().next();
            let partial_open = !matches!(next, Some('｜' | '|' | '/'));
            let partial_pipe = matches!(next, Some('｜' | '|')) && !after.contains('>');
            if partial_open || partial_pipe {
                return String::new();
            }
        }
    }
    close.replace(&visible, "").trim().to_owned()
}

/// Legacy `composerReasoningRemainder`.
fn composer_remainder(thinking: &str) -> &str {
    thinking
        .rfind("</think>")
        .map_or(thinking, |end| &thinking[..end])
}

// ─── The turn ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    TurnEnded,
    KvAfterText,
    ToolCalls,
    ServerClosed,
}

/// Legacy `StreamCtx`.
struct Ctx {
    id: String,
    created: u64,
    model: String,
    out: String,
    emitted_role: bool,
    total_text: String,
    thinking_text: String,
    token_delta: u64,
    usage: Option<TurnUsage>,
    received_text: bool,
    end: Option<End>,
    mid_stream_error: Option<(String, u16)>,
    tool_index: u64,
    tool_calls: Vec<(String, String, String)>,
    unknown_exec_field: Option<u64>,
    last_unknown_update: Option<u64>,
    /// The Composer inline tool-call parser (Composer models only).
    composer: Option<ComposerStream>,
    /// The Composer inline calls were emitted.
    composer_inline: bool,
    scrubber: Scrubber,
    acked: Vec<String>,
    blobs: HashMap<Vec<u8>, Vec<u8>>,
    replies: Vec<Vec<u8>>,
    tools: Vec<Tool>,
    platform: Option<Platform>,
    todo_history: Option<tools::TodoHistory>,
    /// MCP calls awaiting the client's result: tool call id, exec message id
    /// and exec id (legacy `pendingToolCalls`).
    pending_mcp: Vec<(String, u64, String)>,
    /// Bridged built-in execs awaiting the client's result (legacy
    /// `pendingBuiltinExecs`).
    held: Vec<(String, Held)>,
    /// A bridged exec was rejected: its result can only resume cold.
    cold_resume: bool,
    /// Bytes read past the frame that settled the turn.
    leftover: Vec<u8>,
}

impl Ctx {
    fn new(model: &str) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            id: format!("chatcmpl-cursor-{}", now.as_millis()),
            created: now.as_secs(),
            model: model.to_owned(),
            out: String::new(),
            emitted_role: false,
            total_text: String::new(),
            thinking_text: String::new(),
            token_delta: 0,
            usage: None,
            received_text: false,
            end: None,
            mid_stream_error: None,
            tool_index: 0,
            tool_calls: Vec::new(),
            unknown_exec_field: None,
            last_unknown_update: None,
            composer: is_composer(model).then(ComposerStream::default),
            composer_inline: false,
            scrubber: Scrubber::default(),
            acked: Vec::new(),
            blobs: HashMap::new(),
            replies: Vec::new(),
            tools: Vec::new(),
            platform: None,
            todo_history: None,
            pending_mcp: Vec::new(),
            held: Vec::new(),
            cold_resume: false,
            leftover: Vec::new(),
        }
    }

    fn envelope(&self, choices: &str, tail: &str) -> String {
        format!(
            "data: {{\"id\":{},\"object\":\"chat.completion.chunk\",\"created\":{},\"model\":{},\"choices\":{choices}{tail}}}\n\n",
            json_string(&self.id),
            self.created,
            json_string(&self.model)
        )
    }

    /// Legacy `emitChunk`.
    fn chunk(&mut self, delta: &str, finish: Option<&str>) {
        let finish = finish.map_or_else(|| "null".to_owned(), json_string);
        let line = self.envelope(
            &format!("[{{\"index\":0,\"delta\":{delta},\"finish_reason\":{finish}}}]"),
            "",
        );
        self.out.push_str(&line);
    }

    fn role_chunk(&mut self) {
        if !self.emitted_role {
            self.chunk("{\"role\":\"assistant\",\"content\":\"\"}", None);
            self.emitted_role = true;
        }
    }

    fn content(&mut self, text: &str) {
        self.total_text.push_str(text);
        self.chunk(&format!("{{\"content\":{}}}", json_string(text)), None);
    }

    /// Legacy `emitStructuredToolCall`: returns the call id.
    fn tool_call(&mut self, name: &str, arguments: &str) -> String {
        self.role_chunk();
        let index = self.tool_index;
        self.tool_index += 1;
        let id = tool_call_id();
        self.chunk(
            &format!(
                "{{\"tool_calls\":[{{\"index\":{index},\"id\":{},\"type\":\"function\",\"function\":{{\"name\":{},\"arguments\":\"\"}}}}]}}",
                json_string(&id),
                json_string(name)
            ),
            None,
        );
        self.chunk(
            &format!(
                "{{\"tool_calls\":[{{\"index\":{index},\"function\":{{\"arguments\":{}}}}}]}}",
                json_string(arguments)
            ),
            None,
        );
        self.tool_calls
            .push((id.clone(), name.to_owned(), arguments.to_owned()));
        id
    }

    /// Legacy `processFrame`: answers the server's requests and emits the
    /// interaction updates.
    fn frame(&mut self, payload: &[u8]) -> Result<(), ()> {
        if let Some(error) = json_frame_error(payload) {
            if self.total_text.is_empty() {
                self.mid_stream_error = Some(error);
            }
            self.end = Some(End::ServerClosed);
            return Ok(());
        }
        if let Some(event) = proto::decode_kv(payload)? {
            let answer = match &event {
                KvEvent::GetBlob { blob, .. } => {
                    proto::kv_answer(&event, self.blobs.get(blob).map(Vec::as_slice))
                }
                KvEvent::SetBlob { blob, data, .. } => {
                    self.blobs.insert(blob.clone(), data.clone());
                    proto::kv_answer(&event, None)
                }
            };
            self.replies.push(answer);
        }
        if let Some(event) = proto::decode_exec(payload)? {
            let key = format!("{}:{}:{}", event.kind, event.exec_id, event.id);
            if !self.acked.contains(&key) {
                self.acked.push(key);
                self.exec(&event)?;
            }
        }
        for delta in proto::decode_updates(payload)? {
            self.update(delta);
        }
        Ok(())
    }

    fn exec(&mut self, event: &proto::ExecEvent) -> Result<(), ()> {
        match event.kind {
            "exec_request_context" => self
                .replies
                .push(event.request_context_answer(&tools::defs(&self.tools))),
            "exec_unknown" => self.unknown_exec_field = Some(event.variant),
            "exec_list_mcp_resources" => self.replies.push(event.list_mcp_resources_answer()),
            "exec_mcp_state" => {
                let identifiers = event.server_identifiers()?;
                let server = identifiers
                    .iter()
                    .find(|id| !id.trim().is_empty())
                    .map_or(proto::MCP_SERVER_IDENTIFIER, String::as_str);
                self.replies
                    .push(event.mcp_state_answer(server, &tools::defs(&self.tools)));
            }
            "exec_mcp" => {
                // Cursor pauses for the client's result: the turn ends with
                // the call (also when a KV checkpoint had already ended it).
                let (name, arguments) = event.mcp_call()?;
                let id = self.tool_call(&name, &arguments.stringify());
                self.pending_mcp.push((id, event.id, event.exec_id.clone()));
                self.end = Some(End::ToolCalls);
            }
            _ => {
                let bridge = tools::bridge(event, &self.tools, self.platform);
                let held = if bridge.is_some() {
                    Held::of(event)
                } else {
                    None
                };
                if (event.kind == "exec_git_diff" && bridge.is_none())
                    || (event.kind == "exec_execute_hook" && event.hook_field()? == 0)
                {
                    self.unknown_exec_field = Some(if event.kind == "exec_git_diff" {
                        44
                    } else {
                        27
                    });
                }
                if held.is_none() {
                    if let Some(rejection) = event.rejection() {
                        self.replies.push(rejection);
                    }
                }
                if let Some(bridge) = bridge {
                    let id = self.tool_call(&bridge.name, &bridge.arguments.stringify());
                    match held {
                        // Held open: the client's output answers the exec as
                        // a success on this stream.
                        Some(held) => self.held.push((id, held)),
                        None => self.cold_resume = true,
                    }
                    self.end = Some(End::ToolCalls);
                }
            }
        }
        Ok(())
    }

    fn update(&mut self, delta: Delta) {
        match delta {
            Delta::Text(text) if !text.is_empty() => {
                self.role_chunk();
                // Only what the scrubber clears streams (and counts).
                let safe = self.scrubber.feed(&text);
                for call in std::mem::take(&mut self.scrubber.calls) {
                    self.structured_call(call);
                }
                self.received_text = true;
                if !safe.is_empty() {
                    self.content(&safe);
                }
            }
            Delta::Thinking(text) if !text.is_empty() => {
                self.role_chunk();
                self.thinking_text.push_str(&text);
                self.received_text = true;
                if is_composer(&self.model) {
                    let visible = composer_visible(&self.thinking_text);
                    let fed = self
                        .composer
                        .as_mut()
                        .filter(|stream| utf16_len(&visible) > stream.emitted)
                        .map(|stream| stream.feed(&visible));
                    if let Some(fed) = fed {
                        if !fed.safe_delta.is_empty() {
                            self.content(&fed.safe_delta);
                        }
                        if fed.ready && !fed.calls.is_empty() && !self.composer_inline {
                            self.composer_inline = true;
                            for call in fed.calls {
                                self.structured_call(call);
                            }
                        }
                    }
                } else {
                    self.chunk(
                        &format!("{{\"reasoning_content\":{}}}", json_string(&text)),
                        None,
                    );
                }
            }
            Delta::Tokens(tokens) => self.token_delta += tokens,
            Delta::TurnEnded(usage) => {
                if usage.is_some() {
                    self.usage = usage;
                }
                if self.end != Some(End::ToolCalls) {
                    self.end = Some(End::TurnEnded);
                }
            }
            Delta::Unknown(field) => self.last_unknown_update = Some(field),
            // Legacy native todo-write bridge: a declared TodoWrite call the
            // client answers with a cold resume.
            Delta::TodoWrite(todo) => {
                let key = format!("native_todo_write:{}", todo.id);
                if !self.acked.contains(&key) {
                    self.acked.push(key);
                    if let Some(bridge) =
                        tools::todo_write(&todo, &self.tools, self.todo_history.as_ref())
                    {
                        self.tool_call(&bridge.name, &bridge.arguments.stringify());
                        self.cold_resume = true;
                        self.end = Some(End::ToolCalls);
                    }
                }
            }
            Delta::ToolCallCompleted if !self.tool_calls.is_empty() => {
                self.end = Some(End::ToolCalls);
            }
            Delta::KvServerMessage
                if self.received_text
                    && self.end != Some(End::ToolCalls)
                    && is_composer(&self.model) =>
            {
                self.end = Some(End::KvAfterText);
            }
            _ => {}
        }
    }

    fn empty_turn(&self) -> bool {
        self.total_text.is_empty()
            && self.thinking_text.is_empty()
            && self.tool_calls.is_empty()
            && !self.composer_inline
    }

    /// One complete tool call chunk (the Composer parser's and the
    /// scrubber's calls).
    fn structured_call(&mut self, (id, name, arguments): text::Call) {
        let index = self.tool_index;
        self.tool_index += 1;
        self.chunk(
            &format!(
                "{{\"tool_calls\":[{{\"index\":{index},\"id\":{},\"type\":\"function\",\"function\":{{\"name\":{},\"arguments\":{}}}}}]}}",
                json_string(&id),
                json_string(&name),
                json_string(&arguments)
            ),
            None,
        );
        self.tool_calls.push((id, name, arguments));
    }

    /// The legacy end-of-turn text passes: the Composer inline calls of an
    /// answer that arrived whole, the scrubber's held text
    /// (`finalizeKimiTurn`) and a narrated call recovered from the answer
    /// (`applyKimiToolCallRecovery`).
    fn finalize_text(&mut self) {
        if is_composer(&self.model) && !self.composer_inline && !self.total_text.is_empty() {
            let (content, calls) = text::parse_composer(&self.total_text);
            if !calls.is_empty() {
                self.composer_inline = true;
                self.total_text = content;
                for call in calls {
                    self.structured_call(call);
                }
            }
        }
        let held = self.scrubber.finish();
        if !held.is_empty() {
            self.content(&held);
        }
        if self.total_text.is_empty() {
            return;
        }
        if self.tool_calls.is_empty() {
            if let Some((content, calls)) = text::recover(&self.total_text) {
                self.total_text = content;
                for call in calls {
                    self.structured_call(call);
                }
            }
        }
        self.total_text = text::scrub(&self.total_text);
    }

    /// Legacy `buildCursorUsage`, as JSON.
    fn usage_json(&self, prompt_estimate: u64) -> String {
        let reported = self.usage.clone().unwrap_or_default();
        let prompt = reported.input.map_or(prompt_estimate, |input| {
            input + reported.cache_read.unwrap_or(0) + reported.cache_write.unwrap_or(0)
        });
        let completion = reported.output.unwrap_or(if self.token_delta > 0 {
            self.token_delta
        } else {
            estimate_output_tokens(utf16_len(&self.total_text) + utf16_len(&self.thinking_text))
        });
        let total = prompt + completion;
        let estimated = reported.input.is_none() || reported.output.is_none();
        let mut usage = format!(
            "{{\"prompt_tokens\":{prompt},\"completion_tokens\":{completion},\"total_tokens\":{total}"
        );
        if estimated {
            usage.push_str(",\"estimated\":true");
        }
        if reported.cache_read.is_some() || reported.cache_write.is_some() {
            let mut details = Vec::new();
            if let Some(read) = reported.cache_read {
                details.push(format!("\"cached_tokens\":{read}"));
            }
            if let Some(write) = reported.cache_write {
                details.push(format!("\"cache_creation_tokens\":{write}"));
            }
            usage.push_str(&format!(
                ",\"prompt_tokens_details\":{{{}}}",
                details.join(",")
            ));
        }
        if reported.reasoning.is_some() || !self.thinking_text.is_empty() {
            let reasoning = reported
                .reasoning
                .unwrap_or_else(|| estimate_output_tokens(utf16_len(&self.thinking_text)));
            usage.push_str(&format!(
                ",\"completion_tokens_details\":{{\"reasoning_tokens\":{reasoning}}}"
            ));
        }
        if !estimated {
            usage.push_str(&format!(
                ",\"context_budget_prompt_tokens\":{},\"context_budget_total_tokens\":{}",
                prompt + USAGE_BUFFER_TOKENS,
                total + USAGE_BUFFER_TOKENS
            ));
        }
        usage.push('}');
        usage
    }

    fn error_chunk(&mut self, error: &Classified) {
        let line = self.envelope(
            "[{\"index\":0,\"delta\":{},\"finish_reason\":\"error\"}]",
            &format!(
                ",\"error\":{{\"message\":{},\"type\":{}}}",
                json_string(&error.message),
                json_string(error.kind)
            ),
        );
        self.out.push_str(&line);
        self.out.push_str("data: [DONE]\n\n");
    }

    /// The terminal error of a settled turn, if any (legacy mid-stream JSON
    /// error and empty turn).
    fn terminal_error(&self) -> Option<Classified> {
        if let Some((message, _)) = &self.mid_stream_error {
            if self.total_text.is_empty() {
                return Some(classify(message));
            }
        }
        (self.empty_turn() && self.end.is_some_and(|end| end != End::ToolCalls)).then(|| {
            empty_turn_error(
                self.mid_stream_error
                    .as_ref()
                    .map(|(message, _)| message.as_str()),
            )
        })
    }

    /// Legacy `finalizeSseStream`.
    fn finish_stream(&mut self, prompt_estimate: u64) {
        if let Some(error) = self.terminal_error() {
            self.error_chunk(&error);
            return;
        }
        if !self.emitted_role {
            self.chunk("{\"role\":\"assistant\",\"content\":\"\"}", None);
        }
        self.finalize_text();
        let finish = if self.tool_calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        };
        self.chunk("{}", Some(finish));
        let usage = self.envelope(
            "[]",
            &format!(",\"usage\":{}", self.usage_json(prompt_estimate)),
        );
        self.out.push_str(&usage);
        self.out.push_str("data: [DONE]\n\n");
    }

    /// Legacy `buildResponseFromCtx`.
    fn completion(&mut self, prompt_estimate: u64) -> (u16, String) {
        if let Some(error) = self.terminal_error() {
            return (error.status, error_body(&error.message, error.kind, false));
        }
        self.finalize_text();
        let mut message = format!(
            "{{\"role\":\"assistant\",\"content\":{}",
            if self.total_text.is_empty() {
                "null".to_owned()
            } else {
                json_string(&self.total_text)
            }
        );
        if !self.thinking_text.is_empty() {
            let reasoning = if is_composer(&self.model) {
                composer_remainder(&self.thinking_text)
            } else {
                &self.thinking_text
            };
            if !reasoning.is_empty() {
                message.push_str(&format!(
                    ",\"reasoning_content\":{}",
                    json_string(reasoning)
                ));
            }
        }
        if !self.tool_calls.is_empty() {
            let calls: Vec<String> = self
                .tool_calls
                .iter()
                .map(|(id, name, arguments)| {
                    format!(
                        "{{\"id\":{},\"type\":\"function\",\"function\":{{\"name\":{},\"arguments\":{}}}}}",
                        json_string(id),
                        json_string(name),
                        json_string(arguments)
                    )
                })
                .collect();
            message.push_str(&format!(",\"tool_calls\":[{}]", calls.join(",")));
        }
        message.push('}');
        let finish = if self.tool_calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        };
        (
            200,
            format!(
                "{{\"id\":{},\"object\":\"chat.completion\",\"created\":{},\"model\":{},\"choices\":[{{\"index\":0,\"message\":{message},\"finish_reason\":\"{finish}\"}}],\"usage\":{}}}",
                json_string(&self.id),
                self.created,
                json_string(&self.model),
                self.usage_json(prompt_estimate)
            ),
        )
    }
}

/// Legacy `generateToolCallId`.
fn tool_call_id() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let mut random = [0_u8; 7];
    let _ = getrandom::fill(&mut random);
    let suffix: String = random
        .iter()
        .map(|byte| char::from_digit(u32::from(*byte) % 36, 36).unwrap_or('0'))
        .collect();
    format!("call_{}_{suffix}", radix36(millis))
}

fn radix36(mut value: u128) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit((value % 36) as u32, 36).unwrap_or('0'));
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// The legacy executor's JSON error body (`buildErrorResponse` includes an
/// empty `code`; the classified turn errors do not).
fn error_body(message: &str, kind: &str, with_code: bool) -> String {
    format!(
        "{{\"error\":{{\"message\":{},\"type\":{}{}}}}}",
        json_string(message),
        json_string(kind),
        if with_code { ",\"code\":\"\"" } else { "" }
    )
}

// ─── Transport ──────────────────────────────────────────────────────────────

/// The h2 stream of one turn.
struct Stream {
    send: h2::SendStream<bytes::Bytes>,
    recv: h2::RecvStream,
    connection: tokio::task::JoinHandle<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.send.send_reset(h2::Reason::NO_ERROR);
        self.connection.abort();
    }
}

fn tls_config() -> Option<Arc<rustls::ClientConfig>> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .ok()?
            .with_root_certificates(roots)
            .with_no_client_auth();
            config.alpn_protocols = vec![b"h2".to_vec()];
            Some(Arc::new(config))
        })
        .clone()
}

/// TLS to an HTTPS proxy (no ALPN: the proxy speaks HTTP/1.1 CONNECT).
fn proxy_tls_config() -> Option<Arc<rustls::ClientConfig>> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .ok()?
            .with_root_certificates(roots)
            .with_no_client_auth();
            Some(Arc::new(config))
        })
        .clone()
}

/// A byte stream the HTTP/2 connection runs over (TCP, a tunnel, TLS).
trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}

impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Io for T {}

/// Legacy `DEFAULT_TUNNEL_TIMEOUT_MS`.
const TUNNEL_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONNECT_RESPONSE: usize = 16 * 1024;

fn server_name(host: &str) -> Result<rustls::pki_types::ServerName<'static>, String> {
    rustls::pki_types::ServerName::try_from(host.trim_matches(['[', ']']).to_owned())
        .map_err(|error| error.to_string())
}

/// Connects to the proxy host, keeping the entry's address family.
async fn proxy_tcp(proxy: &ProxyEndpoint) -> Result<tokio::net::TcpStream, String> {
    let host = proxy.host.trim_matches(['[', ']']);
    let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, proxy.port))
        .await
        .map_err(|error| format!("Proxy host could not be resolved: {error}"))?
        .filter(|address| match proxy.family.as_str() {
            "ipv4" => address.is_ipv4(),
            "ipv6" => address.is_ipv6(),
            _ => true,
        })
        .collect();
    let mut last = "Proxy host has no usable address".to_owned();
    for address in addresses {
        match tokio::net::TcpStream::connect(address).await {
            Ok(tcp) => {
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
            Err(error) => last = error.to_string(),
        }
    }
    Err(last)
}

/// Legacy `buildConnectRequest`: CONNECT with Basic proxy authorization when
/// the entry has credentials.
fn connect_request(authority: &str, proxy: &ProxyEndpoint) -> Vec<u8> {
    use base64::Engine;
    let mut lines = vec![
        format!("CONNECT {authority} HTTP/1.1"),
        format!("Host: {authority}"),
    ];
    if !proxy.username.is_empty() || !proxy.password.is_empty() {
        let token = base64::engine::general_purpose::STANDARD.encode(format!(
            "{}:{}",
            proxy.username.as_str(),
            proxy.password.as_str()
        ));
        lines.push(format!("Proxy-Authorization: Basic {token}"));
    }
    lines.push("Proxy-Connection: keep-alive".to_owned());
    format!("{}\r\n\r\n", lines.join("\r\n")).into_bytes()
}

/// Legacy `parseConnectResponse`: the status of a complete header block.
fn connect_status(head: &[u8]) -> u16 {
    let text = String::from_utf8_lossy(head);
    let line = text.split("\r\n").next().unwrap_or_default();
    let mut words = line.split_whitespace();
    match (words.next(), words.next()) {
        (Some(version), Some(status)) if version.starts_with("HTTP/") && status.len() == 3 => {
            status.parse().unwrap_or(0)
        }
        _ => 0,
    }
}

/// Legacy `createProxyTunnelSocket` for an HTTP or HTTPS proxy: CONNECT to
/// the agent host, a 200 required. The header block is read byte by byte so
/// no tunneled byte is consumed.
async fn tunnel(proxy: &ProxyEndpoint, authority: &str) -> Result<Box<dyn Io>, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let tcp = proxy_tcp(proxy).await?;
    let mut io: Box<dyn Io> = if proxy.kind == "https" {
        // An HTTPS proxy speaks TLS before CONNECT.
        let tls = tokio_rustls::TlsConnector::from(proxy_tls_config().ok_or("TLS is unavailable")?)
            .connect(server_name(&proxy.host)?, tcp)
            .await
            .map_err(|error| error.to_string())?;
        Box::new(tls)
    } else {
        Box::new(tcp)
    };
    io.write_all(&connect_request(authority, proxy))
        .await
        .map_err(|error| error.to_string())?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_CONNECT_RESPONSE {
            return Err("Proxy CONNECT response header is too large".to_owned());
        }
        let mut byte = [0_u8; 1];
        match io.read(&mut byte).await {
            Ok(0) => {
                return Err(
                    "Proxy closed the connection before the CONNECT tunnel was established"
                        .to_owned(),
                )
            }
            Ok(_) => head.push(byte[0]),
            Err(error) => return Err(error.to_string()),
        }
    }
    let status = connect_status(&head);
    if status != 200 {
        return Err(format!("Proxy refused CONNECT with HTTP {status}"));
    }
    Ok(io)
}

/// The byte stream to the agent host: direct, or through the account's proxy.
async fn dial(host: &str, port: u16, proxy: Option<&ProxyEndpoint>) -> Result<Box<dyn Io>, String> {
    match proxy {
        None => {
            let tcp = tokio::net::TcpStream::connect((host, port))
                .await
                .map_err(|error| error.to_string())?;
            let _ = tcp.set_nodelay(true);
            let io: Box<dyn Io> = Box::new(tcp);
            Ok(io)
        }
        Some(proxy) if matches!(proxy.kind.as_str(), "http" | "https") => {
            let authority = format!("{host}:{port}");
            tokio::time::timeout(TUNNEL_TIMEOUT, tunnel(proxy, &authority))
                .await
                .map_err(|_| {
                    format!(
                        "Proxy CONNECT to {host} timed out after {}ms",
                        TUNNEL_TIMEOUT.as_millis()
                    )
                })?
        }
        Some(proxy) => Err(format!(
            "The Cursor HTTP/2 stream supports HTTP and HTTPS proxies only; the account's {} proxy is refused",
            proxy.kind
        )),
    }
}

type Opened = (
    u16,
    h2::RecvStream,
    h2::SendStream<bytes::Bytes>,
    tokio::task::JoinHandle<()>,
);

/// Legacy `openCursorH2`: connects (directly or through the account's proxy
/// tunnel; TLS with ALPN h2, or cleartext h2 for a local `http` agent),
/// sends the run request and waits for the headers.
async fn open(
    url: &url::Url,
    headers: http::HeaderMap,
    body: Vec<u8>,
    proxy: Option<&ProxyEndpoint>,
) -> Result<Opened, String> {
    let host = url
        .host_str()
        .ok_or("Cursor agent URL has no host")?
        .to_owned();
    let port = url
        .port_or_known_default()
        .ok_or("Cursor agent URL has no port")?;
    let mut io = dial(&host, port, proxy).await?;
    if url.scheme() == "https" {
        let tls = tokio_rustls::TlsConnector::from(tls_config().ok_or("TLS is unavailable")?)
            .connect(server_name(&host)?, io)
            .await
            .map_err(|error| error.to_string())?;
        if tls.get_ref().1.alpn_protocol() != Some(&b"h2"[..]) {
            return Err("Cursor agent did not negotiate HTTP/2".to_owned());
        }
        io = Box::new(tls);
    }
    let (sender, connection) = h2::client::handshake(io)
        .await
        .map_err(|error| error.to_string())?;
    let connection = tokio::spawn(async move {
        let _ = connection.await;
    });
    let result = async {
        let mut sender = sender.ready().await.map_err(|error| error.to_string())?;
        let mut request = http::Request::builder()
            .method(http::Method::POST)
            .uri(url.as_str())
            .body(())
            .map_err(|error| error.to_string())?;
        *request.headers_mut() = headers;
        let (response, mut send) = sender
            .send_request(request, false)
            .map_err(|error| error.to_string())?;
        send.send_data(bytes::Bytes::from(body), false)
            .map_err(|error| error.to_string())?;
        let response = response.await.map_err(h2_message)?;
        let status = response.status().as_u16();
        Ok::<_, String>((status, response.into_body(), send))
    }
    .await;
    match result {
        Ok((status, recv, send)) => Ok((status, recv, send, connection)),
        Err(error) => {
            connection.abort();
            Err(error)
        }
    }
}

fn h2_message(error: h2::Error) -> String {
    if error.reason() == Some(h2::Reason::CANCEL) {
        format!("NGHTTP2_CANCEL: {error}")
    } else {
        error.to_string()
    }
}

/// Legacy `isCursorBenignCancelError`.
fn benign_cancel(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("nghttp2_cancel") || lower.contains("cursor stream suspended")
}

async fn read_all(recv: &mut h2::RecvStream, limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(Ok(chunk)) = recv.data().await {
        let _ = recv.flow_control().release_capacity(chunk.len());
        out.extend_from_slice(&chunk);
        if out.len() >= limit {
            out.truncate(limit);
            break;
        }
    }
    out
}

fn gunzip(raw: &[u8]) -> Result<Vec<u8>, ()> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(raw)
        .take(MAX_FRAME_BYTES as u64 * 4)
        .read_to_end(&mut out)
        .map_err(|_| ())?;
    Ok(out)
}

/// The client SSE of a streaming turn.
type Chunks = tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>;

/// Legacy `driveCursorH2`: reads Connect frames (after `initial`, the bytes a
/// previous turn left unread), answers the server on the same stream and
/// settles on the first end signal (a Composer KV checkpoint waits two
/// seconds for a frame already started), keeping the unread bytes in
/// `ctx.leftover`. `chunks` receives the client SSE as it is produced.
async fn drive(
    stream: &mut Stream,
    ctx: &mut Ctx,
    initial: Vec<u8>,
    chunks: Option<&Chunks>,
) -> Result<(), String> {
    let started = Instant::now();
    let mut buffer: Vec<u8> = initial;
    let mut unknown_deadline: Option<Instant> = None;
    let mut kv_deadline: Option<Instant> = None;
    loop {
        let mut pos = 0;
        while pos + 5 <= buffer.len() {
            let length = u32::from_be_bytes([
                buffer[pos + 1],
                buffer[pos + 2],
                buffer[pos + 3],
                buffer[pos + 4],
            ]) as usize;
            if length > MAX_FRAME_BYTES {
                return Err(format!("cursor-agent frame too large ({length} bytes)"));
            }
            if pos + 5 + length > buffer.len() {
                break;
            }
            let flag = buffer[pos];
            let raw = &buffer[pos + 5..pos + 5 + length];
            if flag & 0x02 != 0 {
                let payload = if flag & 0x01 != 0 {
                    gunzip(raw).ok()
                } else {
                    Some(raw.to_vec())
                };
                if let Some(error) = payload.as_deref().and_then(end_stream_error) {
                    return Err(error);
                }
                pos += 5 + length;
                continue;
            }
            let decoded = if flag & 0x01 != 0 {
                gunzip(raw)
            } else {
                Ok(raw.to_vec())
            };
            if decoded.and_then(|payload| ctx.frame(&payload)).is_err() {
                return Err(format!(
                    "cursor-agent frame decode failed (flag={flag}, size={length})"
                ));
            }
            for reply in std::mem::take(&mut ctx.replies) {
                let _ = stream.send.send_data(bytes::Bytes::from(reply), false);
            }
            if !ctx.out.is_empty() {
                let text = std::mem::take(&mut ctx.out);
                if let Some(chunks) = chunks {
                    if chunks.send(Ok(bytes::Bytes::from(text))).await.is_err() {
                        return Err("aborted".to_owned());
                    }
                }
            }
            if unknown_deadline.is_none() && ctx.unknown_exec_field.is_some() {
                unknown_deadline = Some(Instant::now() + UNKNOWN_EXEC_IDLE);
            }
            pos += 5 + length;
            if ctx.end.is_some() {
                let next_complete = pos + 5 <= buffer.len() && {
                    let next = u32::from_be_bytes([
                        buffer[pos + 1],
                        buffer[pos + 2],
                        buffer[pos + 3],
                        buffer[pos + 4],
                    ]) as usize;
                    pos + 5 + next <= buffer.len()
                };
                if next_complete {
                    continue;
                }
                if ctx.end == Some(End::KvAfterText) && pos < buffer.len() {
                    kv_deadline.get_or_insert_with(|| Instant::now() + KV_GRACE);
                    break;
                }
                ctx.leftover = buffer.split_off(pos);
                return Ok(());
            }
        }
        buffer.drain(..pos);
        let safety = tokio::time::sleep_until((started + STREAM_TIMEOUT).into());
        let unknown = async move {
            match unknown_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                None => std::future::pending().await,
            }
        };
        let grace = async move {
            match kv_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            data = stream.recv.data() => match data {
                Some(Ok(chunk)) => {
                    let _ = stream.recv.flow_control().release_capacity(chunk.len());
                    buffer.extend_from_slice(&chunk);
                }
                Some(Err(error)) => return Err(h2_message(error)),
                None => {
                    if ctx.end.is_none() {
                        ctx.end = Some(End::ServerClosed);
                    }
                    return Ok(());
                }
            },
            () = safety, if ctx.end.is_none() => {
                return Err(match ctx.last_unknown_update {
                    Some(field) => format!("cursor-agent stream timed out (last unhandled interaction update field {field})"),
                    None => "cursor-agent stream timed out".to_owned(),
                });
            }
            () = unknown, if ctx.end.is_none() => {
                return Err(format!(
                    "cursor-agent sent an exec variant this build cannot answer (field {}); the turn stalled waiting for a reply",
                    ctx.unknown_exec_field.unwrap_or_default()
                ));
            }
            () = grace, if ctx.end.is_some() => {
                ctx.leftover = buffer;
                return Ok(());
            }
        }
    }
}

// ─── Agent URL ──────────────────────────────────────────────────────────────

type AgentUrls = (String, String, Instant);
type AgentUrlCache = Mutex<(HashMap<String, AgentUrls>, VecDeque<String>)>;

fn agent_url_cache() -> &'static AgentUrlCache {
    static CACHE: OnceLock<AgentUrlCache> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// Legacy `validateCursorAgentUrl`: an https `*.api5.cursor.sh` origin. A
/// configured non-Cursor API host (a local test double) may name agents on
/// its own host.
fn agent_origin(value: &str, base: &url::Url) -> Result<String, String> {
    let url = url::Url::parse(value)
        .map_err(|_| "Cursor server config included an invalid Agent URL".to_owned())?;
    let host = url.host_str().unwrap_or_default();
    let cursor_host =
        url.scheme() == "https" && (host == "api5.cursor.sh" || host.ends_with(".api5.cursor.sh"));
    let local_double = base.host_str() != Some("api2.cursor.sh")
        && base.host_str() == Some(host)
        && matches!(url.scheme(), "http" | "https");
    if !(cursor_host || local_double)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some_and(|query| !query.is_empty())
        || url.fragment().is_some_and(|fragment| !fragment.is_empty())
    {
        return Err("Cursor server config included an invalid Agent URL".to_owned());
    }
    Ok(url.origin().ascii_serialization())
}

/// Legacy `parseCursorAgentUrls` (GetServerConfig field 27).
fn parse_agent_urls(payload: &[u8], base: &url::Url) -> Result<(String, String), String> {
    let fields =
        proto::fields(payload).map_err(|_| "Cursor server config is malformed".to_owned())?;
    let config = fields
        .iter()
        .find_map(|field| match field {
            proto::Field::Len(27, bytes) => Some(*bytes),
            _ => None,
        })
        .ok_or("Cursor server config did not include Agent URLs")?;
    let urls = proto::fields(config).map_err(|_| "Cursor server config is malformed".to_owned())?;
    let url = |number| {
        urls.iter().find_map(|field| match field {
            proto::Field::Len(n, bytes) if *n == number => {
                Some(String::from_utf8_lossy(bytes).into_owned())
            }
            _ => None,
        })
    };
    match (url(1), url(2)) {
        (Some(agent), Some(agentn)) => {
            Ok((agent_origin(&agent, base)?, agent_origin(&agentn, base)?))
        }
        _ => Err("Cursor server config included incomplete Agent URLs".to_owned()),
    }
}

/// Legacy `resolveCursorAgentUrl`: the account's agent host (an hour's cache).
async fn agent_url(
    client: &reqwest::Client,
    base: &url::Url,
    cache_key: &str,
    token: &str,
    ghost: bool,
) -> Result<String, (u16, String)> {
    let cached = agent_url_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.0.get(cache_key).cloned())
        .filter(|(_, _, expires)| *expires > Instant::now());
    let (agent, agentn) = match cached {
        Some((agent, agentn, _)) => (agent, agentn),
        None => {
            let mut endpoint = base.clone();
            endpoint.set_path(SERVER_CONFIG_PATH);
            endpoint.set_query(None);
            let response = client
                .post(endpoint)
                .header("authorization", format!("Bearer {token}"))
                .header("connect-protocol-version", "1")
                .header("content-type", "application/proto")
                .header("user-agent", "connect-es/1.6.1")
                .header("x-cursor-client-type", "cli")
                .header("x-cursor-client-version", CLIENT_VERSION)
                .body(Vec::new())
                .timeout(SERVER_CONFIG_TIMEOUT)
                .send()
                .await
                .map_err(|error| (500, error.to_string()))?;
            let status = response.status().as_u16();
            if !response.status().is_success() {
                return Err((
                    status,
                    format!("Cursor server config request failed with status {status}"),
                ));
            }
            let body = response
                .bytes()
                .await
                .map_err(|error| (500, error.to_string()))?;
            let (agent, agentn) = parse_agent_urls(&body, base).map_err(|error| (500, error))?;
            if let Ok(mut cache) = agent_url_cache().lock() {
                let (entries, order) = &mut *cache;
                if !entries.contains_key(cache_key) && entries.len() >= AGENT_URL_CACHE_LIMIT {
                    if let Some(oldest) = order.pop_front() {
                        entries.remove(&oldest);
                    }
                }
                if !entries.contains_key(cache_key) {
                    order.push_back(cache_key.to_owned());
                }
                entries.insert(
                    cache_key.to_owned(),
                    (
                        agent.clone(),
                        agentn.clone(),
                        Instant::now() + AGENT_URL_TTL,
                    ),
                );
            }
            (agent, agentn)
        }
    };
    Ok(format!(
        "{}{AGENT_PATH}",
        if ghost { agent } else { agentn }
    ))
}

fn json_response(status: u16, body: String) -> reqwest::Response {
    let mut response = axum::http::Response::new(reqwest::Body::from(body));
    *response.status_mut() =
        axum::http::StatusCode::from_u16(status).unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    reqwest::Response::from(response)
}

// ─── Sessions ───────────────────────────────────────────────────────────────

/// An open turn stream kept for the client's tool results (legacy
/// `CursorSession`).
struct Session {
    stream: Stream,
    blobs: HashMap<Vec<u8>, Vec<u8>>,
    pending_mcp: Vec<(String, u64, String)>,
    held: Vec<(String, Held)>,
    leftover: Vec<u8>,
    idle_since: Instant,
    generation: u64,
}

impl Session {
    fn new(stream: Stream) -> Self {
        Session {
            stream,
            blobs: HashMap::new(),
            pending_mcp: Vec::new(),
            held: Vec::new(),
            leftover: Vec::new(),
            idle_since: Instant::now(),
            generation: 0,
        }
    }

    fn pending(&self, id: &str) -> bool {
        self.held.iter().any(|(call, _)| call == id)
            || self.pending_mcp.iter().any(|(call, _, _)| call == id)
    }

    /// Legacy `sendToolResult`: answers the exec behind `id` with the client's
    /// output. `None` when nothing waits for `id`, `Some(false)` when the
    /// stream refused the answer.
    fn answer(&mut self, id: &str, output: &str) -> Option<bool> {
        let frame = if let Some(index) = self.held.iter().position(|(call, _)| call == id) {
            self.held.remove(index).1.answer(output)
        } else {
            let index = self
                .pending_mcp
                .iter()
                .position(|(call, _, _)| call == id)?;
            let (_, message, exec) = self.pending_mcp.remove(index);
            proto::mcp_result(message, &exec, output, false)
        };
        Some(
            self.stream
                .send
                .send_data(bytes::Bytes::from(frame), false)
                .is_ok(),
        )
    }

    fn alive(&self) -> bool {
        !self.stream.connection.is_finished() && self.idle_since.elapsed() < SESSION_IDLE
    }
}

/// Sessions awaiting tool results, keyed by account and conversation.
type Sessions = Mutex<(HashMap<String, Session>, u64)>;

fn sessions() -> &'static Sessions {
    static SESSIONS: OnceLock<Sessions> = OnceLock::new();
    SESSIONS.get_or_init(Mutex::default)
}

fn session_key(provider_id: &str, conversation: &str) -> String {
    format!("{provider_id}\n{conversation}")
}

/// Legacy `acquire`, then `findByToolCallIds` for a client without a
/// conversation id: the session waiting for one of the request's tool
/// results, taken out of the table while the turn runs.
fn acquire(provider_id: &str, turn: &Turn) -> Option<(String, Session)> {
    let mut table = sessions().lock().ok()?;
    let (entries, _) = &mut *table;
    entries.retain(|_, session| session.alive());
    let key = session_key(provider_id, &turn.key);
    if let Some(session) = entries.remove(&key) {
        return Some((key, session));
    }
    if turn.conversation.is_some() {
        return None;
    }
    let prefix = session_key(provider_id, "");
    let key = turn.results.iter().find_map(|(id, _)| {
        entries
            .iter()
            .find(|(key, session)| key.starts_with(&prefix) && session.pending(id))
            .map(|(key, _)| key.clone())
    })?;
    entries.remove_entry(&key)
}

/// Drops the session of a conversation a new stream replaces (legacy `open`).
fn forget(key: &str) {
    if let Ok(mut table) = sessions().lock() {
        table.0.remove(key);
    }
}

/// Legacy `finishLifecycle`: a turn that ended on held tool calls keeps its
/// stream for the follow-up (idle for at most five minutes); any other turn
/// closes it.
fn settle(key: String, mut session: Session, ctx: &mut Ctx, errored: bool) {
    session.pending_mcp.append(&mut ctx.pending_mcp);
    session.held.append(&mut ctx.held);
    session.blobs = std::mem::take(&mut ctx.blobs);
    session.leftover = std::mem::take(&mut ctx.leftover);
    if errored || ctx.end != Some(End::ToolCalls) || ctx.cold_resume {
        return;
    }
    let Ok(mut table) = sessions().lock() else {
        return;
    };
    let (entries, generation) = &mut *table;
    entries.retain(|_, session| session.alive());
    *generation += 1;
    session.generation = *generation;
    session.idle_since = Instant::now();
    let armed = (key.clone(), session.generation);
    entries.insert(key, session);
    if entries.len() > SESSION_LIMIT {
        let oldest = entries
            .iter()
            .min_by_key(|(_, session)| session.idle_since)
            .map(|(key, _)| key.clone());
        if let Some(oldest) = oldest {
            entries.remove(&oldest);
        }
    }
    drop(table);
    // The idle timer: the stream closes when no follow-up claims it.
    tokio::spawn(async move {
        tokio::time::sleep(SESSION_IDLE).await;
        if let Ok(mut table) = sessions().lock() {
            if table
                .0
                .get(&armed.0)
                .is_some_and(|session| session.generation == armed.1)
            {
                table.0.remove(&armed.0);
            }
        }
    });
}

fn random_hex(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    let _ = getrandom::fill(&mut value);
    hex::encode(value)
}

/// How a turn reaches the agent host: the account's privacy mode, the
/// provider's custom headers and the account's resolved proxy.
pub(crate) struct Transport {
    pub(crate) ghost: bool,
    pub(crate) headers: http::HeaderMap,
    pub(crate) proxy: Option<Arc<ProxyEndpoint>>,
}

/// Legacy `CursorExecutor.execute`: resolves the agent host (the privacy-mode
/// host unless the account turned ghost mode off), answers held tool calls on
/// their live stream or opens a new one, runs the turn and answers with
/// OpenAI chunks (or one completion). `Err(true)` is a header timeout; every
/// other failure is an answer, as the legacy executor answers it.
pub(crate) async fn execute(
    client: &reqwest::Client,
    base: &url::Url,
    provider_id: &str,
    authorization: &str,
    turn: Turn,
    header_timeout: Duration,
    transport: Transport,
) -> Result<reqwest::Response, bool> {
    let Transport {
        ghost,
        headers: custom_headers,
        proxy,
    } = transport;
    use sha2::Digest;
    let token = strip_token_prefix(
        authorization
            .strip_prefix("Bearer ")
            .unwrap_or(authorization),
    )
    .to_owned();
    // A Cursor API key is no bearer: the refresh exchanges it for a session.
    if is_api_key(&token) {
        return Ok(json_response(
            401,
            error_body(
                "Cursor API key has not been exchanged for a session token yet",
                "authentication_error",
                true,
            ),
        ));
    }
    let cache_key = format!(
        "{provider_id}:{}",
        hex::encode(sha2::Sha256::digest(token.as_bytes()))
    );
    let url = match tokio::time::timeout(
        header_timeout,
        agent_url(client, base, &cache_key, &token, ghost),
    )
    .await
    {
        Err(_) => return Err(true),
        Ok(Err((status, message))) => {
            return Ok(json_response(
                status,
                error_body(&sanitize(&message), "connection_error", true),
            ))
        }
        Ok(Ok(url)) => url,
    };
    let Ok(url) = url::Url::parse(&url) else {
        return Ok(json_response(
            500,
            error_body("Cursor agent URL is invalid", "connection_error", true),
        ));
    };
    let trace = format!("00-{}-{}-01", random_hex(16), random_hex(8));
    let request_id = uuid_v4().unwrap_or_default();
    let base_headers = vec![
        ("authorization", format!("Bearer {token}")),
        ("backend-traceparent", trace.clone()),
        ("connect-accept-encoding", "gzip".to_owned()),
        ("connect-protocol-version", "1".to_owned()),
        ("content-type", "application/connect+proto".to_owned()),
        ("traceparent", trace),
        ("user-agent", "connect-es/1.6.1".to_owned()),
        ("x-cursor-client-type", "cli".to_owned()),
        ("x-cursor-client-version", CLIENT_VERSION.to_owned()),
        ("x-ghost-mode", ghost.to_string()),
        ("x-original-request-id", request_id.clone()),
        ("x-request-id", request_id),
    ];
    let mut headers = http::HeaderMap::new();
    for (name, value) in base_headers {
        if let Ok(value) = http::HeaderValue::from_str(&value) {
            headers.insert(name, value);
        }
    }
    // Legacy mergeUpstreamExtraHeaders: the provider's custom headers replace
    // the executor's (the stored set never carries authentication, framing
    // or forwarding headers).
    for (name, value) in &custom_headers {
        headers.insert(name.clone(), value.clone());
    }
    let mut resumed = None;
    if turn.follow_up {
        if let Some((key, mut session)) = acquire(provider_id, &turn) {
            // Only the results Cursor still waits for are sent; at least one
            // must match, and a refused write closes the session.
            let mut matched = 0;
            let mut failed = false;
            for (id, output) in &turn.results {
                match session.answer(id, output) {
                    None => {}
                    Some(true) => matched += 1,
                    Some(false) => {
                        failed = true;
                        break;
                    }
                }
            }
            if matched > 0 && !failed {
                resumed = Some((key, session));
            }
        }
    }
    let Turn {
        frame,
        model,
        stream: wants_stream,
        prompt_estimate,
        tools,
        platform,
        key,
        blobs,
        todo_history,
        ..
    } = turn;
    let (key, mut session) = match resumed {
        Some(resumed) => resumed,
        None => {
            let (status, recv, send, connection) = match tokio::time::timeout(
                header_timeout,
                open(&url, headers, frame, proxy.as_deref()),
            )
            .await
            {
                Err(_) => return Err(true),
                Ok(Err(message)) => {
                    return Ok(json_response(
                        500,
                        error_body(&sanitize(&message), "connection_error", true),
                    ))
                }
                Ok(Ok(opened)) => opened,
            };
            let mut stream = Stream {
                send,
                recv,
                connection,
            };
            if status != 200 {
                return Ok(open_failure(status, &mut stream).await);
            }
            let key = session_key(provider_id, &key);
            forget(&key);
            let mut session = Session::new(stream);
            session.blobs.extend(blobs);
            (key, session)
        }
    };
    let mut ctx = Ctx::new(&model);
    ctx.tools = tools;
    ctx.platform = platform;
    ctx.todo_history = todo_history;
    ctx.blobs = std::mem::take(&mut session.blobs);
    let initial = std::mem::take(&mut session.leftover);
    if !wants_stream {
        let outcome = drive(&mut session.stream, &mut ctx, initial, None).await;
        let (status, body) = match outcome {
            Err(message)
                if !(benign_cancel(&message)
                    && (!ctx.total_text.is_empty() || !ctx.pending_mcp.is_empty())) =>
            {
                settle(key, session, &mut ctx, true);
                let classified = classify(&message);
                (
                    classified.status,
                    error_body(&classified.message, classified.kind, true),
                )
            }
            _ => {
                settle(key, session, &mut ctx, false);
                ctx.completion(prompt_estimate)
            }
        };
        return Ok(json_response(status, body));
    }
    let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
    tokio::spawn(async move {
        let outcome = drive(&mut session.stream, &mut ctx, initial, Some(&sender)).await;
        match outcome {
            Err(message)
                if !(benign_cancel(&message)
                    && (!ctx.total_text.is_empty() || !ctx.pending_mcp.is_empty())) =>
            {
                settle(key, session, &mut ctx, true);
                let _ = sender.send(Err(std::io::Error::other(message))).await;
            }
            _ => {
                settle(key, session, &mut ctx, false);
                ctx.finish_stream(prompt_estimate);
                let text = std::mem::take(&mut ctx.out);
                let _ = sender.send(Ok(bytes::Bytes::from(text))).await;
            }
        }
    });
    let body = futures_util::stream::poll_fn(move |cx| receiver.poll_recv(cx));
    let mut response = axum::http::Response::new(reqwest::Body::wrap_stream(body));
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    Ok(reqwest::Response::from(response))
}

/// The answer to a run request the agent host refused.
async fn open_failure(status: u16, stream: &mut Stream) -> reqwest::Response {
    let body = read_all(&mut stream.recv, MAX_ERROR_BODY_BYTES).await;
    let text = String::from_utf8_lossy(&body);
    let text = if text.is_empty() {
        "Unknown error".into()
    } else {
        text
    };
    json_response(
        status,
        error_body(
            &sanitize(&format!("[{status}]: {text}")),
            "invalid_request_error",
            true,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> serde_json::Value {
        serde_json::from_str(include_str!("cursor_oracle.json")).unwrap()
    }

    #[test]
    fn user_text_matches_the_legacy_flattening_and_constraints() {
        // Read in source order: the schema constraint stringifies the
        // client's members as they came.
        let oracle: JsJson = serde_json::from_str(include_str!("cursor_oracle.json")).unwrap();
        let Some(JsJson::Array(cases)) = oracle.get("userText") else {
            panic!("userText cases");
        };
        for case in cases {
            let body = case.get("body").unwrap();
            let text = case.get("text").and_then(JsJson::as_str).unwrap();
            assert_eq!(user_text(body), text, "{}", body.stringify());
        }
    }

    #[test]
    fn errors_are_classified_as_the_legacy() {
        let oracle = oracle();
        for case in oracle["errors"].as_array().unwrap() {
            let classified = classify(case["text"].as_str().unwrap());
            let expected = &case["classified"];
            assert_eq!(
                classified.status,
                expected["status"].as_u64().unwrap() as u16,
                "{case}"
            );
            assert_eq!(
                classified.kind,
                expected["type"].as_str().unwrap(),
                "{case}"
            );
            assert_eq!(
                classified.message,
                expected["message"].as_str().unwrap(),
                "{case}"
            );
        }
        for case in oracle["emptyTurn"].as_array().unwrap() {
            let classified = empty_turn_error(case["options"]["upstreamMessage"].as_str());
            assert_eq!(
                classified.message,
                case["classified"]["message"].as_str().unwrap()
            );
            assert_eq!(
                u64::from(classified.status),
                case["classified"]["status"].as_u64().unwrap()
            );
        }
        for case in oracle["jsonErrors"].as_array().unwrap() {
            let parsed = json_frame_error(case["text"].as_str().unwrap().as_bytes());
            let expected = case["parsed"].as_object().map(|parsed| {
                (
                    parsed["message"].as_str().unwrap().to_owned(),
                    parsed["status"].as_u64().unwrap() as u16,
                )
            });
            assert_eq!(parsed, expected, "{case}");
        }
        for case in oracle["endStream"].as_array().unwrap() {
            assert_eq!(
                end_stream_error(case["text"].as_str().unwrap().as_bytes()).as_deref(),
                case["error"].as_str(),
                "{case}"
            );
        }
    }

    #[test]
    fn composer_thinking_and_token_estimates_match_the_legacy() {
        let oracle = oracle();
        for case in oracle["composer"].as_array().unwrap() {
            let thinking = case["thinking"].as_str().unwrap();
            assert_eq!(
                composer_visible(thinking),
                case["visible"].as_str().unwrap(),
                "{case}"
            );
            assert_eq!(
                composer_remainder(thinking),
                case["remainder"].as_str().unwrap(),
                "{case}"
            );
        }
        for case in oracle["estimates"].as_array().unwrap() {
            assert_eq!(
                estimate_token_count(case["text"].as_str().unwrap()),
                case["tokens"].as_u64().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn refresh_answers_follow_the_legacy_expiry_rules() {
        use base64::Engine;
        let jwt = |exp: u64| {
            let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(format!("{{\"exp\":{exp}}}"));
            format!("eyJhbGciOiJIUzI1NiJ9.{payload}.sig")
        };
        let oauth = parse_refresh(
            &serde_json::json!({"accessToken": jwt(2_000_000_000), "refreshToken": "next"}),
            "old",
            1_000,
        )
        .unwrap();
        assert_eq!(
            (oauth.refresh_token.as_str(), oauth.expires_at_unix),
            ("next", 1_999_999_700)
        );
        let opaque =
            parse_refresh(&serde_json::json!({"accessToken": "opaque"}), "old", 1_000).unwrap();
        assert_eq!(
            (opaque.refresh_token.as_str(), opaque.expires_at_unix),
            ("old", 4_600)
        );
        let key = parse_refresh(
            &serde_json::json!({"accessToken": jwt(2_000_000_000), "refreshToken": "other"}),
            "crsr_key",
            1_000,
        )
        .unwrap();
        assert_eq!(
            (key.refresh_token.as_str(), key.expires_at_unix),
            ("crsr_key", 2_000_000_000)
        );
        let key = parse_refresh(
            &serde_json::json!({"accessToken": "opaque"}),
            "crsr_key",
            1_000,
        )
        .unwrap();
        assert_eq!(key.expires_at_unix, 4_300);
        assert!(parse_refresh(&serde_json::json!({"accessToken": ""}), "old", 1_000).is_none());
        assert_eq!(strip_token_prefix("user::jwt::x"), "jwt");
        assert_eq!(strip_token_prefix("jwt"), "jwt");
    }

    #[test]
    fn a_turn_streams_text_thinking_and_usage_like_the_legacy() {
        let mut ctx = Ctx::new("claude-sonnet-4-5");
        let update = |parts: &[Vec<u8>]| proto::message(1, parts);
        ctx.frame(&update(&[proto::message(
            4,
            &[proto::string_field(1, "plan")],
        )]))
        .unwrap();
        ctx.frame(&update(&[proto::message(
            1,
            &[proto::string_field(1, "Hi")],
        )]))
        .unwrap();
        ctx.frame(&update(&[proto::message(
            14,
            &[
                proto::uint_field(1, 10),
                proto::uint_field(2, 3),
                proto::uint_field(3, 4),
            ],
        )]))
        .unwrap();
        assert_eq!(ctx.end, Some(End::TurnEnded));
        ctx.finish_stream(99);
        let events: Vec<serde_json::Value> = ctx
            .out
            .split("\n\n")
            .filter_map(|line| line.strip_prefix("data: "))
            .filter(|data| *data != "[DONE]")
            .map(|data| serde_json::from_str(data).unwrap())
            .collect();
        assert_eq!(
            events[0]["choices"][0]["delta"],
            serde_json::json!({"role":"assistant","content":""})
        );
        assert_eq!(
            events[1]["choices"][0]["delta"]["reasoning_content"],
            "plan"
        );
        assert_eq!(events[2]["choices"][0]["delta"]["content"], "Hi");
        assert_eq!(events[3]["choices"][0]["finish_reason"], "stop");
        assert_eq!(
            events[4]["usage"],
            serde_json::json!({"prompt_tokens":14,"completion_tokens":3,"total_tokens":17,"prompt_tokens_details":{"cached_tokens":4},"completion_tokens_details":{"reasoning_tokens":2},"context_budget_prompt_tokens":2014,"context_budget_total_tokens":2017})
        );
        assert!(ctx.out.ends_with("data: [DONE]\n\n"));
        let (status, body) = ctx.completion(99);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            body["choices"][0]["message"],
            serde_json::json!({"role":"assistant","content":"Hi","reasoning_content":"plan"})
        );

        let mut empty = Ctx::new("auto");
        empty.frame(&update(&[proto::message(14, &[])])).unwrap();
        let (status, body) = empty.completion(5);
        assert_eq!(status, 502);
        assert!(body.contains("empty turn"), "{body}");

        let mut composer = Ctx::new("composer-2.5");
        composer
            .frame(&update(&[proto::message(
                4,
                &[proto::string_field(1, "think</think> Answer")],
            )]))
            .unwrap();
        composer
            .frame(&proto::message(4, &[proto::uint_field(1, 1)]))
            .unwrap();
        assert_eq!(composer.end, Some(End::KvAfterText));
        assert_eq!(composer.total_text, "Answer");
    }

    #[test]
    fn client_tools_are_declared_called_and_held_like_the_legacy() {
        let body = r#"{"messages":[{"role":"system","content":"platform: linux"},{"role":"user","content":"go"}],"tool_choice":"required","tools":[{"type":"function","function":{"name":"get_weather","parameters":{"type":"object","properties":{"city":{"type":"string"}}}}},{"type":"function","function":{"name":"bash","parameters":{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}}},{"type":"function","function":{"name":"pty_spawn","parameters":{"type":"object","properties":{"command":{"type":"string"},"args":{"type":"array","items":{"type":"string"}},"description":{"type":"string"}}}}}]}"#;
        let turn = prepare(body.as_bytes(), "composer-2.5", &[]).unwrap();
        assert_eq!(turn.platform, Some(Platform::Posix));
        assert_eq!(turn.tools.len(), 3);
        assert!(!turn.follow_up);
        let parsed: JsJson = serde_json::from_str(body).unwrap();
        let text = user_text(&parsed);
        assert!(text.starts_with(tools::TOOL_DIRECTIVE), "{text}");
        assert!(text.contains("\nYou MUST call at least one of the available tools now; do not answer without calling a tool.\n\nplatform: linux\n\ngo"));
        assert!(cursor_contains(&turn.frame, b"get_weather"));

        let mut ctx = Ctx::new("composer-2.5");
        ctx.tools = turn.tools.clone();
        ctx.platform = turn.platform;
        let exec = |id: u64, exec_id: &str, field: u64, args: Vec<u8>| {
            proto::message(
                2,
                &[
                    proto::uint_field(1, id),
                    proto::string_field(15, exec_id),
                    proto::message(field, &[args]),
                ],
            )
        };
        // The request context declares the client tools.
        ctx.frame(&exec(1, "", 10, Vec::new())).unwrap();
        let answer = ctx.replies.pop().unwrap();
        assert!(cursor_contains(&answer, b"get_weather"));
        assert!(cursor_contains(&answer, b"omniroute"));
        // An MCP call becomes a tool call awaiting the client's result.
        let city = proto::encode_value(&JsJson::String("Paris".to_owned()));
        let args = [
            proto::string_field(1, "get_weather"),
            proto::message(
                2,
                &[proto::string_field(1, "city"), proto::bytes_field(2, &city)],
            ),
        ]
        .concat();
        ctx.frame(&exec(2, "x", 11, args)).unwrap();
        assert_eq!(ctx.end, Some(End::ToolCalls));
        assert_eq!(ctx.tool_calls[0].1, "get_weather");
        assert_eq!(ctx.tool_calls[0].2, r#"{"city":"Paris"}"#);
        assert_eq!(
            ctx.pending_mcp,
            vec![(ctx.tool_calls[0].0.clone(), 2, "x".to_owned())]
        );
        // A built-in shell is bridged to `bash` and held open (no rejection).
        ctx.frame(&exec(3, "y", 2, proto::string_field(1, "ls")))
            .unwrap();
        assert!(ctx.replies.is_empty());
        assert_eq!(ctx.held.len(), 1);
        assert_eq!(ctx.tool_calls[1].1, "bash");
        assert_eq!(ctx.tool_calls[1].2, r#"{"command":"ls"}"#);
        assert_eq!(
            ctx.held[0].1.answer("out"),
            proto::shell_success(3, "y", "ls", "", "out", 2)
        );
        // A background shell goes to `pty_spawn`, is rejected and resumes cold.
        ctx.frame(&exec(4, "z", 16, proto::string_field(1, "serve")))
            .unwrap();
        assert!(ctx.cold_resume);
        assert_eq!(ctx.replies.len(), 1);
        assert_eq!(ctx.tool_calls[2].1, "pty_spawn");
        assert_eq!(
            ctx.tool_calls[2].2,
            r#"{"command":"/bin/sh","args":["-lc","serve"],"description":"Run Cursor-requested shell command"}"#
        );
        ctx.finish_stream(0);
        assert!(ctx.out.contains("\"finish_reason\":\"tool_calls\""));

        // A tool result follow-up names the results Cursor may wait for.
        let follow = r#"{"messages":[{"role":"user","content":"go"},{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"get_weather","arguments":"{}"}}]},{"role":"tool","tool_call_id":"call_1","content":[{"type":"text","text":"sunny"}]},{"role":"user","content":"and?"}]}"#;
        let turn = prepare(follow.as_bytes(), "auto", &[]).unwrap();
        assert!(turn.follow_up);
        assert_eq!(
            turn.results,
            vec![("call_1".to_owned(), "sunny".to_owned())]
        );
        assert!(turn.conversation.is_none());
    }

    fn cursor_contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn narrated_and_inline_tool_calls_become_structured_calls() {
        let text =
            |value: &str| proto::message(1, &[proto::message(1, &[proto::string_field(1, value)])]);
        // The scrubber holds back the history dialect and surfaces the
        // narrated call before the text it released.
        let mut ctx = Ctx::new("auto");
        ctx.frame(&text(
            "Checking.\nAssistant called tool get_weather (call_7) with arguments: {\"city\":",
        ))
        .unwrap();
        assert_eq!(ctx.total_text, "Checking.\n");
        ctx.frame(&text("\"Paris\"}<|close|> Done")).unwrap();
        assert_eq!(
            ctx.tool_calls,
            vec![(
                "call_7".to_owned(),
                "get_weather".to_owned(),
                "{\"city\":\"Paris\"}".to_owned()
            )]
        );
        ctx.frame(&text(" Tool result (call_7): x\nUser:")).unwrap();
        ctx.finish_stream(0);
        assert_eq!(ctx.total_text, "Checking.\nDone User:");
        let content: String = ctx
            .out
            .split("\n\n")
            .filter_map(|event| event.strip_prefix("data: "))
            .filter(|data| *data != "[DONE]")
            .filter_map(|data| {
                serde_json::from_str::<serde_json::Value>(data).unwrap()["choices"][0]["delta"]
                    ["content"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(content, "Checking.\nDone User:");
        assert!(ctx.out.contains("\"finish_reason\":\"tool_calls\""));

        // A narrated call that was never streamed is recovered at the end.
        let mut ctx = Ctx::new("auto");
        ctx.scrubber = Scrubber::default();
        ctx.total_text =
            "Sure Assistant called tool f (x1) with arguments: {\"a\":1} then".to_owned();
        let (status, body) = ctx.completion(0);
        assert_eq!(status, 200);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["choices"][0]["message"]["content"], "Sure\nthen");
        assert_eq!(
            body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "f"
        );

        // Composer writes its calls inline in the visible thinking text.
        let mut composer = Ctx::new("composer-2.5");
        let thinking =
            |value: &str| proto::message(1, &[proto::message(4, &[proto::string_field(1, value)])]);
        composer
            .frame(&thinking("plan</think>Let me look. <\u{ff5c}tool\u{2581}calls\u{2581}begin\u{ff5c}><\u{ff5c}tool\u{2581}call\u{2581}begin\u{ff5c}>read<\u{ff5c}tool\u{2581}sep\u{ff5c}>path a.ts"))
            .unwrap();
        assert_eq!(composer.total_text, "Let me look. ");
        composer
            .frame(&thinking("<\u{ff5c}tool\u{2581}call\u{2581}end\u{ff5c}><\u{ff5c}tool\u{2581}calls\u{2581}end\u{ff5c}>"))
            .unwrap();
        assert!(composer.composer_inline);
        assert_eq!(composer.tool_calls[0].1, "read");
        assert_eq!(composer.tool_calls[0].2, "{\"path\":\"a.ts\"}");

        // Prior assistant turns are scrubbed when the history is flattened.
        let history: JsJson = serde_json::from_str(
            r#"[{"role":"user","content":"q"},{"role":"assistant","content":"Ok.\nAssistant called tool f (c) with arguments: {}\nDone"},{"role":"user","content":"next"}]"#,
        )
        .unwrap();
        assert_eq!(
            flatten_messages(Some(&history)),
            "User: q\n\nAssistant: Ok.\nDone\n\nUser: next"
        );
    }

    #[test]
    fn images_ride_in_the_run_request_and_are_answered_on_the_kv_channel() {
        let image = Image {
            data: b"jpeg-bytes".to_vec(),
            mime: "image/jpeg".to_owned(),
            dims: Some((3, 2)),
            uuid: "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".to_owned(),
        };
        let body = r#"{"messages":[{"role":"user","content":"look"}]}"#;
        let turn = prepare(body.as_bytes(), "auto", std::slice::from_ref(&image)).unwrap();
        assert!(cursor_contains(&turn.frame, &image.selected().0));
        assert_eq!(turn.blobs, vec![(image.selected().1, image.data.clone())]);
        let mut ctx = Ctx::new("auto");
        ctx.blobs.extend(turn.blobs);
        let get_blob = proto::message(
            4,
            &[
                proto::uint_field(1, 7),
                proto::message(2, &[proto::bytes_field(1, &image.selected().1)]),
            ],
        );
        ctx.frame(&get_blob).unwrap();
        let answer = ctx.replies.pop().unwrap();
        assert!(cursor_contains(&answer, b"jpeg-bytes"));
    }

    #[test]
    fn git_diff_and_native_todo_writes_bridge_to_client_tools() {
        let body = r#"{"messages":[{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"todowrite","arguments":"{\"todos\":[{\"content\":\"Ship\",\"priority\":\"high\"}]}"}}]},{"role":"user","content":"go"}],"tools":[{"type":"function","function":{"name":"bash","parameters":{"type":"object","properties":{"command":{"type":"string"},"workdir":{"type":"string"}},"required":["command"]}}},{"type":"function","function":{"name":"todowrite","parameters":{"type":"object","properties":{"todos":{"type":"array","items":{"type":"object","properties":{"content":{"type":"string"},"status":{"type":"string"},"priority":{"type":"string"}},"required":["content","status"]}}},"required":["todos"]}}}]}"#;
        let turn = prepare(body.as_bytes(), "auto", &[]).unwrap();
        assert_eq!(
            turn.todo_history,
            Some(vec![("Ship".to_owned(), Some("high".to_owned()))])
        );
        let mut ctx = Ctx::new("auto");
        ctx.tools = turn.tools.clone();
        ctx.todo_history = turn.todo_history.clone();
        // A plain working-tree git diff is held for the client's `git diff`.
        let diff = proto::message(
            2,
            &[
                proto::uint_field(1, 5),
                proto::string_field(15, "d1"),
                proto::message(
                    44,
                    &[proto::string_field(1, "/repo"), proto::uint_field(8, 3)],
                ),
            ],
        );
        ctx.frame(&diff).unwrap();
        assert!(ctx.replies.is_empty());
        assert_eq!(ctx.unknown_exec_field, None);
        assert_eq!(ctx.tool_calls[0].1, "bash");
        assert_eq!(
            ctx.tool_calls[0].2,
            r#"{"command":"git diff HEAD --","workdir":"/repo"}"#
        );
        let output = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n";
        assert_eq!(
            ctx.held[0].1.answer(output),
            proto::git_diff_result(5, "d1", output)
        );
        // Cursor's native TodoWrite becomes a `todowrite` call with the
        // history's priority; its result resumes cold.
        let todo = proto::message(
            1,
            &[proto::message(
                3,
                &[
                    proto::string_field(1, "t1"),
                    proto::message(
                        2,
                        &[proto::message(
                            9,
                            &[proto::message(
                                1,
                                &[proto::message(
                                    1,
                                    &[proto::string_field(2, "Ship"), proto::uint_field(3, 2)],
                                )],
                            )],
                        )],
                    ),
                ],
            )],
        );
        ctx.frame(&todo).unwrap();
        ctx.frame(&todo).unwrap();
        assert_eq!(ctx.tool_calls.len(), 2);
        assert_eq!(ctx.tool_calls[1].1, "todowrite");
        assert_eq!(
            ctx.tool_calls[1].2,
            r#"{"todos":[{"content":"Ship","status":"in_progress","priority":"high"}]}"#
        );
        assert!(ctx.cold_resume);
        // Without a compatible shell tool the git diff is rejected and
        // watched as an exec this client cannot answer.
        let mut bare = Ctx::new("auto");
        bare.frame(&diff).unwrap();
        assert_eq!(bare.unknown_exec_field, Some(44));
        assert_eq!(
            bare.replies,
            vec![proto::exec_throw(
                5,
                "This Cursor operation is unavailable in this client"
            )]
        );
    }

    #[tokio::test]
    async fn the_proxy_tunnel_speaks_connect_and_refuses_socks() {
        let proxy = |kind: &str, username: &str| ProxyEndpoint {
            kind: kind.to_owned(),
            host: "127.0.0.1".to_owned(),
            port: 9,
            username: zeroize::Zeroizing::new(username.to_owned()),
            password: zeroize::Zeroizing::new("secret".to_owned()),
            family: "auto".to_owned(),
        };
        assert_eq!(
            String::from_utf8(connect_request("agent.example:443", &proxy("http", "user"))).unwrap(),
            "CONNECT agent.example:443 HTTP/1.1\r\nHost: agent.example:443\r\nProxy-Authorization: Basic dXNlcjpzZWNyZXQ=\r\nProxy-Connection: keep-alive\r\n\r\n"
        );
        assert_eq!(
            connect_status(b"HTTP/1.1 200 Connection established\r\n\r\n"),
            200
        );
        assert_eq!(
            connect_status(b"HTTP/1.0 407 Proxy Authentication Required\r\n\r\n"),
            407
        );
        assert_eq!(connect_status(b"garbage\r\n\r\n"), 0);
        let refused = dial("agent.example", 443, Some(&proxy("socks5", "")))
            .await
            .err()
            .unwrap();
        assert!(refused.contains("HTTP and HTTPS proxies only"), "{refused}");
    }

    #[test]
    fn flattened_history_scrubs_assistant_text_like_the_legacy() {
        let oracle: JsJson = serde_json::from_str(include_str!("cursor_text_oracle.json")).unwrap();
        let Some(JsJson::Array(cases)) = oracle.get("histories") else {
            panic!("histories missing");
        };
        for case in cases {
            assert_eq!(
                flatten_messages(case.get("messages")),
                case.get("text").and_then(JsJson::as_str).unwrap(),
                "{}",
                case.stringify()
            );
        }
    }
}
