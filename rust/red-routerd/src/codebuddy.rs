//! The CodeBuddy OAuth accounts: Tencent CodeBuddy CN (legacy registry
//! `codebuddy-cn`, alias `cbcn`, `open-sse/executors/codebuddy-cn.ts`) and
//! CodeBuddy international (`codebuddy-intl`, alias `cbai`,
//! `open-sse/executors/codebuddy-intl.ts`), with their refreshes
//! (`open-sse/services/tokenRefresh/providers/codebuddyCn.ts` and
//! `codebuddyIntl.ts`).
//!
//! Both gateways serve OpenAI chat completions but reject a non-streaming
//! request (code 11101): the request is sent streaming and a client that asked
//! for one object gets the stream folded back (the Cline forceStream fold).
//! Reasoning is opt-in (`reasoning_summary: "auto"` mirrors an explicit
//! `reasoning_effort`, and `none`/`off` drop the field). CN replaces CLI agent
//! system prompts Tencent's content filter rejects with a neutral one and drops
//! tool descriptions from an oversized tool list; international always leads
//! with its own system prompt and sends user text as typed blocks. The refresh
//! posts `{}` with the refresh token in `X-Refresh-Token` and reads
//! `{code: 0, data: {accessToken, refreshToken?, expiresIn?}}`.
//!
//! Pinned to `codebuddy_oracle.json`, generated from the legacy executors.

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};
use std::sync::LazyLock;

/// The lifetime of a refreshed session that names no expiry.
const DEFAULT_LIFETIME_SECONDS: i64 = 3_600;
/// Legacy `LARGE_TOOL_METADATA_BYTES`.
const LARGE_TOOL_METADATA_BYTES: usize = 64 * 1024;
const NEUTRAL_PROMPT: &str =
    "You are a helpful AI assistant that helps with software engineering tasks.";
const INTL_SYSTEM_PROMPT: &str = "You are CodeBuddy Code.";
/// The legacy `AGENT_PATTERN` (an ECMAScript pattern with the `i` flag).
const AGENT_PATTERN: &str = r"you are claude code|claude.?code.+official.+cli|anthropic.+official.+cli|anxthxropic.+official.+cli|you are (?:cursor|windsurf|cline|aider|continue|copilot|cody)|you are an? (?:ai )?(?:coding |code )?agent|cc_entrypoint\s*=\s*(?:cli|vscode|jetbrains|gui)|claude.?code.+issues|give feedback.+claude.?code|you are .{0,30}(?:powerful )?ai agent|orchestration capabilities|OhMyOpenCode|<agent-identity>|<Role>|<Behavior_Instructions>";

static AGENT_REGEX: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::with_flags(AGENT_PATTERN, "i").expect("legacy CodeBuddy agent pattern")
});

/// Which CodeBuddy gateway an account belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edition {
    Cn,
    Intl,
}

impl Edition {
    /// The edition of a native provider type.
    pub(crate) fn of(provider: Option<&str>) -> Option<Self> {
        match provider? {
            "codebuddy-cn" => Some(Self::Cn),
            "codebuddy-intl" => Some(Self::Intl),
            _ => None,
        }
    }

    /// Legacy registry `baseUrl`.
    pub(crate) fn provider_url(self) -> &'static str {
        match self {
            Self::Cn => "https://copilot.tencent.com/v2/chat/completions",
            Self::Intl => "https://www.codebuddy.ai/v2/chat/completions",
        }
    }

    /// Legacy `CODEBUDDY_*_CONFIG.refreshUrl`.
    pub(crate) fn refresh_url(self) -> &'static str {
        match self {
            Self::Cn => "https://copilot.tencent.com/v2/plugin/auth/token/refresh",
            Self::Intl => "https://www.codebuddy.ai/v2/plugin/auth/token/refresh",
        }
    }

    /// Legacy registry headers: the CodeBuddy CLI (CN) or IDE (international)
    /// identity. The CN Accept follows the client's stream flag (the registry
    /// has no forceStream); the international registry forces upstream
    /// streaming, so it always accepts an event stream.
    pub(crate) fn headers(self, client_streams: bool) -> HeaderMap {
        let (agent, ide) = match self {
            // Legacy CODEBUDDY_CN_USER_AGENT.
            Self::Cn => ("CLI/2.108.1 CodeBuddy/2.108.1", "CLI"),
            Self::Intl => ("IDE/2.108.1 CodeBuddy/2.108.1", "IDE"),
        };
        let accept = if client_streams || self == Self::Intl {
            "text/event-stream"
        } else {
            "application/json"
        };
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("user-agent", agent),
            ("x-product", "SaaS"),
            ("x-ide-type", ide),
            ("x-ide-name", ide),
            ("x-requested-with", "XMLHttpRequest"),
            ("x-codebuddy-request", "1"),
            ("accept", accept),
        ] {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
        headers
    }

    /// Legacy `refreshCodebuddy*Token` request headers (the body is `{}`);
    /// `None` for a refresh token no header can carry.
    pub(crate) fn refresh_headers(self, refresh_token: &str) -> Option<HeaderMap> {
        let (agent, domain) = match self {
            Self::Cn => ("CLI/2.108.1 CodeBuddy/2.108.1", "copilot.tencent.com"),
            // Legacy CODEBUDDY_INTL_CONFIG.userAgent (older than the chat one).
            Self::Intl => ("IDE/2.63.2 CodeBuddy/2.63.2", "www.codebuddy.ai"),
        };
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("accept", "application/json"),
            ("user-agent", agent),
            ("x-requested-with", "XMLHttpRequest"),
            ("x-domain", domain),
            ("x-auth-refresh-source", "plugin"),
            ("x-product", "SaaS"),
        ] {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
        let mut token = HeaderValue::from_str(refresh_token).ok()?;
        token.set_sensitive(true);
        headers.insert(HeaderName::from_static("x-refresh-token"), token);
        Some(headers)
    }

    /// Legacy `transformRequest` of the edition's executor; true when the
    /// client asked for one object and the forced stream is folded back. A
    /// body that is not an object is left as it is.
    pub(crate) fn shape(self, body: &mut Value) -> bool {
        let folded = crate::cline::force_stream(body);
        let Some(out) = body.as_object_mut() else {
            return false;
        };
        match out.get("reasoning_effort") {
            Some(Value::String(effort)) if effort == "none" || effort == "off" => {
                out.remove("reasoning_effort");
            }
            Some(effort) if truthy(effort) => {
                out.insert("reasoning_summary".to_owned(), json!("auto"));
            }
            _ => {}
        }
        match self {
            Self::Cn => {
                if out.get("system").is_some_and(truthy) {
                    let text = flatten(&out["system"]);
                    if agent_prompt(&text) {
                        out.insert("system".to_owned(), json!(NEUTRAL_PROMPT));
                    }
                }
                if let Some(Value::Array(messages)) = out.get_mut("messages") {
                    for message in messages.iter_mut() {
                        neutralize_system_message(message);
                    }
                }
                compact_tool_descriptions(out);
            }
            Self::Intl => {
                let mut messages = vec![json!({"role": "system", "content": INTL_SYSTEM_PROMPT})];
                if let Some(Value::Array(source)) = out.get("messages") {
                    for message in source {
                        let Value::Object(fields) = message else {
                            continue;
                        };
                        let role = fields.get("role").and_then(Value::as_str);
                        if matches!(role, Some("system" | "developer")) {
                            continue;
                        }
                        let mut copy = fields.clone();
                        if role == Some("user") {
                            if let Some(Value::String(text)) = fields.get("content") {
                                copy.insert(
                                    "content".to_owned(),
                                    json!([{"type": "text", "text": text}]),
                                );
                            }
                        }
                        messages.push(Value::Object(copy));
                    }
                }
                out.insert("messages".to_owned(), Value::Array(messages));
            }
        }
        folded
    }

    /// The native (and legacy) provider type.
    pub(crate) fn provider(self) -> &'static str {
        match self {
            Self::Cn => "codebuddy-cn",
            Self::Intl => "codebuddy-intl",
        }
    }
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Legacy `flatten`: a string, or the `text` of typed blocks joined by lines.
fn flatten(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| block.get("text").and_then(Value::as_str).unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A CLI agent system prompt: longer than 2000 UTF-16 units, or one naming an
/// agent identity.
fn agent_prompt(text: &str) -> bool {
    !text.is_empty() && (text.encode_utf16().count() > 2000 || AGENT_REGEX.find(text).is_some())
}

fn neutralize_system_message(message: &mut Value) {
    let Value::Object(fields) = message else {
        return;
    };
    if fields.get("role").and_then(Value::as_str) != Some("system") {
        return;
    }
    let content = fields.get("content").unwrap_or(&Value::Null);
    if !agent_prompt(&flatten(content)) {
        return;
    }
    let neutral = if content.is_string() {
        json!(NEUTRAL_PROMPT)
    } else {
        json!([{"type": "text", "text": NEUTRAL_PROMPT}])
    };
    fields.insert("content".to_owned(), neutral);
}

/// Legacy oversized tool list handling: a tool list of 64 KiB or more is sent
/// without its function descriptions.
fn compact_tool_descriptions(out: &mut serde_json::Map<String, Value>) {
    let Some(Value::Array(tools)) = out.get_mut("tools") else {
        return;
    };
    if tools.is_empty() {
        return;
    }
    let size = serde_json::to_vec(tools).map_or(0, |bytes| bytes.len());
    if size < LARGE_TOOL_METADATA_BYTES {
        return;
    }
    for tool in tools.iter_mut() {
        let Value::Object(declaration) = tool else {
            continue;
        };
        if declaration.get("type").and_then(Value::as_str) != Some("function") {
            continue;
        }
        if let Some(Value::Object(function)) = declaration.get_mut("function") {
            function.remove("description");
        }
    }
}

/// A refreshed CodeBuddy session: the access token, the rotated (else the
/// current) refresh token and the expiry.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refreshed {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) expires_at_unix: i64,
}

/// Legacy refresh answer: `code` 0 with `data.accessToken`. The international
/// refresh validates its schema (token sizes, a positive expiry of at most a
/// year); a session without an expiry is treated as valid for an hour.
pub(crate) fn parse_refresh(
    edition: Edition,
    payload: &Value,
    refresh_token: &str,
    now_unix: i64,
) -> Option<Refreshed> {
    if payload.get("code").and_then(Value::as_f64) != Some(0.0) {
        return None;
    }
    let data = payload.get("data").filter(|data| data.is_object())?;
    let access = data.get("accessToken").and_then(Value::as_str)?;
    let units = |text: &str| text.encode_utf16().count();
    if access.is_empty() || (edition == Edition::Intl && units(access) > 16 * 1024) {
        return None;
    }
    let rotated = match data.get("refreshToken") {
        None => None,
        Some(Value::String(value)) if edition == Edition::Cn || units(value) <= 16 * 1024 => {
            Some(value.as_str()).filter(|value| !value.is_empty())
        }
        Some(_) if edition == Edition::Cn => None,
        Some(_) => return None,
    };
    let lifetime = match (edition, data.get("expiresIn")) {
        (_, None) => None,
        (Edition::Cn, Some(value)) => value.as_f64().filter(|seconds| *seconds > 0.0),
        (Edition::Intl, Some(value)) => Some(
            value
                .as_f64()
                .filter(|seconds| *seconds > 0.0 && *seconds <= 365.0 * 24.0 * 60.0 * 60.0)?,
        ),
    };
    let expires_at_unix = match lifetime {
        // Legacy Date.now() + expiresIn * 1000, at second precision.
        Some(seconds) => now_unix.saturating_add(seconds.ceil().min(i64::MAX as f64) as i64),
        None => now_unix.saturating_add(DEFAULT_LIFETIME_SECONDS),
    };
    Some(Refreshed {
        access_token: access.to_owned(),
        refresh_token: rotated.unwrap_or(refresh_token).to_owned(),
        expires_at_unix,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("codebuddy_oracle.json")).unwrap()
    }

    #[test]
    fn request_shaping_matches_the_legacy_executors() {
        let oracle = oracle();
        for (number, case) in oracle["cases"].as_array().unwrap().iter().enumerate() {
            let edition = match case["edition"].as_str().unwrap() {
                "cn" => Edition::Cn,
                _ => Edition::Intl,
            };
            let mut body = case["body"].clone();
            let folded = edition.shape(&mut body);
            assert_eq!(body, case["out"], "case {number}: {}", case["name"]);
            let asked_stream = case["body"].get("stream") == Some(&Value::Bool(true));
            assert_eq!(
                folded,
                case["body"].is_object() && !asked_stream,
                "case {number}"
            );
        }
    }

    #[test]
    fn the_tool_threshold_is_64_kib_of_serialized_tools() {
        let tools = |size: usize| {
            // `[{"type":"function","function":{"description":"…"}}]` is 51
            // bytes around the description.
            let description = "x".repeat(size - 51);
            json!({"tools": [{"type": "function", "function": {"description": description}}]})
        };
        let mut under = tools(LARGE_TOOL_METADATA_BYTES - 1);
        assert_eq!(
            serde_json::to_vec(&under["tools"]).unwrap().len(),
            LARGE_TOOL_METADATA_BYTES - 1
        );
        Edition::Cn.shape(&mut under);
        assert!(under["tools"][0]["function"].get("description").is_some());
        let mut at = tools(LARGE_TOOL_METADATA_BYTES);
        Edition::Cn.shape(&mut at);
        assert_eq!(at["tools"][0]["function"], json!({}));
    }

    #[test]
    fn headers_name_each_gateway_client() {
        let cn = Edition::Cn.headers(false);
        assert_eq!(cn["user-agent"], "CLI/2.108.1 CodeBuddy/2.108.1");
        assert_eq!(cn["x-ide-type"], "CLI");
        assert_eq!(cn["accept"], "application/json");
        assert_eq!(Edition::Cn.headers(true)["accept"], "text/event-stream");
        let intl = Edition::Intl.headers(false);
        assert_eq!(intl["user-agent"], "IDE/2.108.1 CodeBuddy/2.108.1");
        assert_eq!(intl["x-ide-name"], "IDE");
        assert_eq!(intl["accept"], "text/event-stream");
        let refresh = Edition::Intl.refresh_headers("token").unwrap();
        assert_eq!(refresh["x-refresh-token"], "token");
        assert_eq!(refresh["x-domain"], "www.codebuddy.ai");
        assert_eq!(refresh["user-agent"], "IDE/2.63.2 CodeBuddy/2.63.2");
        assert_eq!(
            Edition::Cn.refresh_headers("token").unwrap()["x-domain"],
            "copilot.tencent.com"
        );
        assert!(Edition::Cn.refresh_headers("bad\ntoken").is_none());
        assert_eq!(Edition::of(Some("codebuddy-cn")), Some(Edition::Cn));
        assert_eq!(Edition::of(Some("cbcn")), None);
    }

    #[test]
    fn refresh_answers_are_read_like_the_legacy() {
        let now = 1_700_000_000;
        let answer = json!({"code": 0, "data": {"accessToken": "new", "refreshToken": "rotated", "expiresIn": 7200}});
        for edition in [Edition::Cn, Edition::Intl] {
            assert_eq!(
                parse_refresh(edition, &answer, "old", now),
                Some(Refreshed {
                    access_token: "new".to_owned(),
                    refresh_token: "rotated".to_owned(),
                    expires_at_unix: now + 7200,
                })
            );
            let bare = json!({"code": 0, "data": {"accessToken": "new", "refreshToken": ""}});
            let refreshed = parse_refresh(edition, &bare, "old", now).unwrap();
            assert_eq!(refreshed.refresh_token, "old");
            assert_eq!(refreshed.expires_at_unix, now + 3_600);
            assert_eq!(
                parse_refresh(
                    edition,
                    &json!({"code": 11, "data": {"accessToken": "x"}}),
                    "old",
                    now
                ),
                None
            );
            assert_eq!(
                parse_refresh(edition, &json!({"code": 0}), "old", now),
                None
            );
            assert_eq!(
                parse_refresh(
                    edition,
                    &json!({"code": 0, "data": {"accessToken": ""}}),
                    "old",
                    now
                ),
                None
            );
        }
        // The international schema rejects what the CN refresh tolerates.
        let odd =
            json!({"code": 0, "data": {"accessToken": "new", "expiresIn": -5, "refreshToken": 7}});
        assert_eq!(
            parse_refresh(Edition::Cn, &odd, "old", now)
                .map(|r| (r.refresh_token, r.expires_at_unix)),
            Some(("old".to_owned(), now + 3_600))
        );
        assert_eq!(parse_refresh(Edition::Intl, &odd, "old", now), None);
        let long = json!({"code": 0, "data": {"accessToken": "x".repeat(16 * 1024 + 1)}});
        assert!(parse_refresh(Edition::Cn, &long, "old", now).is_some());
        assert_eq!(parse_refresh(Edition::Intl, &long, "old", now), None);
        assert_eq!(
            Edition::of(Some(Edition::Intl.provider())),
            Some(Edition::Intl)
        );
    }
}
