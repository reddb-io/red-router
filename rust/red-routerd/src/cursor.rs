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
//! Narrower than the legacy: client tools (MCP tool declarations, built-in
//! tool bridging and held execs), image input, the Composer inline tool-call
//! parser, the history-dialect narration scrubber, the live model catalog and
//! the tool-result session resume are not ported; a request declaring tools or
//! carrying images is refused, and built-in tools are always rejected as the
//! legacy does when no client tool can take them.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::cursor_proto::{self as proto, Delta, KvEvent, TurnUsage};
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
fn content_text(content: Option<&JsJson>) -> String {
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

/// Legacy `flattenMessages` (assistant history is not narration-scrubbed).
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
            let mut lines: Vec<String> = (!text.is_empty())
                .then(|| format!("Assistant: {text}"))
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

/// The user text the legacy `assembleTextAndTools` builds for a turn without
/// tools.
fn user_text(body: &JsJson) -> String {
    flatten_messages(body.get("messages")) + &output_constraints(body)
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
}

/// Builds the run request of a chat request (legacy `buildRequest` without
/// images, tools or the live catalog). Tools and images are refused.
pub(crate) fn prepare(payload: &[u8], model: &str) -> Result<Turn, &'static str> {
    let body: JsJson = serde_json::from_slice(payload).map_err(|_| "Invalid request body")?;
    let tool_choice_none = body.get("tool_choice").and_then(JsJson::as_str) == Some("none");
    if matches!(body.get("tools"), Some(JsJson::Array(tools)) if !tools.is_empty())
        && !tool_choice_none
    {
        return Err("Cursor tool calling is not supported by the native Cursor account yet");
    }
    if let Some(JsJson::Array(messages)) = body.get("messages") {
        let image = messages.iter().any(|message| {
            role(message) == Some("user")
                && matches!(message.get("content"), Some(JsJson::Array(parts)) if parts.iter().any(|part| {
                    part.get("image_url").is_some()
                        || part.get("type").and_then(JsJson::as_str).is_some_and(|kind| kind.contains("image"))
                }))
        });
        if image {
            return Err("Cursor image input is not supported by the native Cursor account yet");
        }
    }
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
    let conversation = match body.get("conversation_id").and_then(JsJson::as_str) {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => uuid_v4().ok_or("Cursor request identity unavailable")?,
    };
    let message_id = uuid_v4().ok_or("Cursor request identity unavailable")?;
    Ok(Turn {
        frame: proto::run_request(
            model,
            effort.as_deref(),
            &user_text(&body),
            &conversation,
            &message_id,
        ),
        model: model.to_owned(),
        stream: body.get("stream") == Some(&JsJson::Bool(true)),
        prompt_estimate: estimate_input_tokens(&body),
    })
}

fn uuid_v4() -> Option<String> {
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

/// Legacy `StreamCtx` for a turn without client tools.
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
    composer_emitted: usize,
    acked: Vec<String>,
    blobs: HashMap<Vec<u8>, Vec<u8>>,
    replies: Vec<Vec<u8>>,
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
            composer_emitted: 0,
            acked: Vec::new(),
            blobs: HashMap::new(),
            replies: Vec::new(),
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

    /// Legacy `emitStructuredToolCall`.
    fn tool_call(&mut self, name: &str, arguments: &str) {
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
            .push((id, name.to_owned(), arguments.to_owned()));
    }

    /// Legacy `processFrame` without client tools: answers the server's
    /// requests and emits the interaction updates.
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
            "exec_request_context" => self.replies.push(event.request_context_answer()),
            "exec_unknown" => self.unknown_exec_field = Some(event.variant),
            "exec_list_mcp_resources" => self.replies.push(event.list_mcp_resources_answer()),
            "exec_mcp_state" => {
                let identifiers = event.server_identifiers()?;
                let server = identifiers
                    .iter()
                    .find(|id| !id.trim().is_empty())
                    .map_or("omniroute", String::as_str);
                self.replies.push(event.mcp_state_answer(server));
            }
            "exec_mcp" => {
                let (name, arguments) = event.mcp_call()?;
                self.tool_call(&name, &arguments.stringify());
                self.end = Some(End::ToolCalls);
            }
            _ => {
                if event.kind == "exec_git_diff"
                    || (event.kind == "exec_execute_hook" && event.hook_field()? == 0)
                {
                    self.unknown_exec_field = Some(if event.kind == "exec_git_diff" {
                        44
                    } else {
                        27
                    });
                }
                if let Some(rejection) = event.rejection() {
                    self.replies.push(rejection);
                }
            }
        }
        Ok(())
    }

    fn update(&mut self, delta: Delta) {
        match delta {
            Delta::Text(text) if !text.is_empty() => {
                self.role_chunk();
                self.received_text = true;
                self.content(&text);
            }
            Delta::Thinking(text) if !text.is_empty() => {
                self.role_chunk();
                self.thinking_text.push_str(&text);
                self.received_text = true;
                if is_composer(&self.model) {
                    let visible = composer_visible(&self.thinking_text);
                    if visible.len() > self.composer_emitted {
                        let tail = visible
                            .get(self.composer_emitted..)
                            .unwrap_or_default()
                            .to_owned();
                        self.composer_emitted = visible.len();
                        self.content(&tail);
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
        self.total_text.is_empty() && self.thinking_text.is_empty() && self.tool_calls.is_empty()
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
    fn completion(&self, prompt_estimate: u64) -> (u16, String) {
        if let Some(error) = self.terminal_error() {
            return (error.status, error_body(&error.message, error.kind, false));
        }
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

type Opened = (
    u16,
    h2::RecvStream,
    h2::SendStream<bytes::Bytes>,
    tokio::task::JoinHandle<()>,
);

/// Legacy `openCursorH2`: connects (TLS with ALPN h2, or cleartext h2 for a
/// local `http` agent), sends the run request and waits for the headers.
async fn open(
    url: &url::Url,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
) -> Result<Opened, String> {
    let host = url
        .host_str()
        .ok_or("Cursor agent URL has no host")?
        .to_owned();
    let port = url
        .port_or_known_default()
        .ok_or("Cursor agent URL has no port")?;
    let tcp = tokio::net::TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|error| error.to_string())?;
    let _ = tcp.set_nodelay(true);
    let (sender, connection) = if url.scheme() == "https" {
        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|error| error.to_string())?;
        let tls = tokio_rustls::TlsConnector::from(tls_config().ok_or("TLS is unavailable")?)
            .connect(name, tcp)
            .await
            .map_err(|error| error.to_string())?;
        if tls.get_ref().1.alpn_protocol() != Some(&b"h2"[..]) {
            return Err("Cursor agent did not negotiate HTTP/2".to_owned());
        }
        let (sender, connection) = h2::client::handshake(tls)
            .await
            .map_err(|error| error.to_string())?;
        (
            sender,
            tokio::spawn(async move {
                let _ = connection.await;
            }),
        )
    } else {
        let (sender, connection) = h2::client::handshake(tcp)
            .await
            .map_err(|error| error.to_string())?;
        (
            sender,
            tokio::spawn(async move {
                let _ = connection.await;
            }),
        )
    };
    let result = async {
        let mut sender = sender.ready().await.map_err(|error| error.to_string())?;
        let mut request = http::Request::builder()
            .method(http::Method::POST)
            .uri(url.as_str());
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let request = request.body(()).map_err(|error| error.to_string())?;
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

/// Legacy `driveCursorH2`: reads Connect frames, answers the server on the
/// same stream and settles on the first end signal (a Composer KV checkpoint
/// waits two seconds for a frame already started). `chunks` receives the
/// client SSE as it is produced.
async fn drive(stream: &mut Stream, ctx: &mut Ctx, chunks: Option<&Chunks>) -> Result<(), String> {
    let started = Instant::now();
    let mut buffer: Vec<u8> = Vec::new();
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
            () = grace, if ctx.end.is_some() => return Ok(()),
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

fn random_hex(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    let _ = getrandom::fill(&mut value);
    hex::encode(value)
}

/// Legacy `CursorExecutor.execute` for a turn without client tools: resolves
/// the agent host, runs the turn and answers with OpenAI chunks (or one
/// completion). `Err(true)` is a header timeout; every other failure is an
/// answer, as the legacy executor answers it.
pub(crate) async fn execute(
    client: &reqwest::Client,
    base: &url::Url,
    provider_id: &str,
    authorization: &str,
    turn: Turn,
    header_timeout: Duration,
) -> Result<reqwest::Response, bool> {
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
        agent_url(client, base, &cache_key, &token, true),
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
    let headers = vec![
        ("authorization", format!("Bearer {token}")),
        ("backend-traceparent", trace.clone()),
        ("connect-accept-encoding", "gzip".to_owned()),
        ("connect-protocol-version", "1".to_owned()),
        ("content-type", "application/connect+proto".to_owned()),
        ("traceparent", trace),
        ("user-agent", "connect-es/1.6.1".to_owned()),
        ("x-cursor-client-type", "cli".to_owned()),
        ("x-cursor-client-version", CLIENT_VERSION.to_owned()),
        ("x-ghost-mode", "true".to_owned()),
        ("x-original-request-id", request_id.clone()),
        ("x-request-id", request_id),
    ];
    let Turn {
        frame,
        model,
        stream: wants_stream,
        prompt_estimate,
    } = turn;
    let (status, recv, send, connection) =
        match tokio::time::timeout(header_timeout, open(&url, headers, frame)).await {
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
        let body = read_all(&mut stream.recv, MAX_ERROR_BODY_BYTES).await;
        let text = String::from_utf8_lossy(&body);
        let text = if text.is_empty() {
            "Unknown error".into()
        } else {
            text
        };
        return Ok(json_response(
            status,
            error_body(
                &sanitize(&format!("[{status}]: {text}")),
                "invalid_request_error",
                true,
            ),
        ));
    }
    let mut ctx = Ctx::new(&model);
    if !wants_stream {
        let outcome = drive(&mut stream, &mut ctx, None).await;
        drop(stream);
        let (status, body) = match outcome {
            Err(message)
                if !(benign_cancel(&message)
                    && (!ctx.total_text.is_empty() || !ctx.tool_calls.is_empty())) =>
            {
                let classified = classify(&message);
                (
                    classified.status,
                    error_body(&classified.message, classified.kind, true),
                )
            }
            _ => ctx.completion(prompt_estimate),
        };
        return Ok(json_response(status, body));
    }
    let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
    tokio::spawn(async move {
        let outcome = drive(&mut stream, &mut ctx, Some(&sender)).await;
        drop(stream);
        match outcome {
            Err(message)
                if !(benign_cancel(&message)
                    && (!ctx.total_text.is_empty() || !ctx.tool_calls.is_empty())) =>
            {
                let _ = sender.send(Err(std::io::Error::other(message))).await;
            }
            _ => {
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
}
