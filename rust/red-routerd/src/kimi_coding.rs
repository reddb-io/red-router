//! The Kimi Coding account (legacy registry `kimi-coding` and its API key
//! variant `kimi-coding-apikey`, `open-sse/executors/kimi.ts`,
//! `kimiToolNames.ts`, `config/providers/registry/kimi/coding/runtime.ts` and
//! `services/tokenRefresh/providers/kimiCoding.ts`).
//!
//! Kimi Code serves the Anthropic Messages format at `/coding/v1/messages`
//! (the registry format, with `?beta=true` and an `x-api-key`) and OpenAI
//! chat completions at `/coding/v1/chat/completions` (with a bearer). An OAuth
//! session names the Kimi Code CLI device (`X-Msh-*`, the CLI user agent) on
//! every request and on the refresh, a form grant at `auth.kimi.com`. The
//! request is shaped by the executor's thinking policy (the static model
//! policy of `getKimiCodeStaticThinkingPolicy`), the context-management beta
//! that keeps thinking, and the tool message name backfill.

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// The legacy OAuth provider id; the API key variant has its own id.
pub(crate) const PROVIDER: &str = "kimi-coding";
/// The legacy `kimi-coding-apikey` provider (registry `authType: "apikey"`).
pub(crate) const API_KEY_PROVIDER: &str = "kimi-coding-apikey";
/// Legacy `KIMI_CODING_ANTHROPIC_URL` without its `?beta=true` query, which
/// the request adds ([`transport`]); stored provider URLs carry no query.
pub(crate) const MESSAGES_URL: &str = "https://api.kimi.com/coding/v1/messages";
/// Legacy registry `oauth.refreshUrl`.
pub(crate) const REFRESH_URL: &str = "https://auth.kimi.com/api/oauth/token";
/// Legacy `resolvePublicCred("kimi_id")`, overridable like the legacy
/// `KIMI_CODING_OAUTH_CLIENT_ID`.
const CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
const CLI_PLATFORM: &str = "kimi_code_cli";
const CLI_VERSION: &str = "2.1.1";
const CONTEXT_MANAGEMENT_BETA: &str = "context-management-2025-06-27";
const CLEAR_THINKING: &str = "clear_thinking_20251015";

/// Both legacy provider ids run the Kimi executor.
pub(crate) fn is_kimi_coding(provider: Option<&str>) -> bool {
    matches!(provider, Some(PROVIDER | API_KEY_PROVIDER))
}

/// The refresh grant's client id.
pub(crate) fn client_id() -> String {
    std::env::var("KIMI_CODING_OAUTH_CLIENT_ID")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| CLIENT_ID.to_owned())
}

/// Legacy `sanitizeKimiHeaderValue`: printable ASCII, trimmed, else the
/// fallback.
pub(crate) fn sanitize_header_value(value: Option<&str>, fallback: &str) -> String {
    let text = value.unwrap_or_default().trim();
    if text.is_empty() {
        return fallback.to_owned();
    }
    let kept: String = text.chars().filter(|c| (' '..='~').contains(c)).collect();
    let kept = kept.trim();
    if kept.is_empty() {
        fallback.to_owned()
    } else {
        kept.to_owned()
    }
}

/// Legacy `normalizeKimiDeviceId`: 32 hexadecimal digits are written as a
/// dashed UUID; an empty value stays empty.
pub(crate) fn normalize_device_id(value: Option<&str>) -> String {
    let raw = value.unwrap_or_default().trim();
    if raw.is_empty() {
        return String::new();
    }
    let id = sanitize_header_value(Some(raw), "unknown");
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return id;
    }
    format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    )
}

/// Legacy `getKimiCodeCliVersion` (`KIMI_CLI_VERSION`, else the packaged CLI).
fn cli_version() -> String {
    sanitize_header_value(
        std::env::var("KIMI_CLI_VERSION").ok().as_deref(),
        CLI_VERSION,
    )
}

/// Legacy `getKimiCodeCliUserAgent`.
pub(crate) fn user_agent() -> String {
    format!("kimi-code-cli/{}", cli_version())
}

fn text<'a>(identity: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    identity.get(key).and_then(Value::as_str)
}

/// Legacy `buildKimiCodeIdentityHeaders` for one device identity.
fn identity_headers(
    device_id: Option<&str>,
    device_name: Option<&str>,
    device_model: Option<&str>,
    os_version: Option<&str>,
) -> Vec<(&'static str, String)> {
    vec![
        ("x-msh-platform", CLI_PLATFORM.to_owned()),
        (
            "x-msh-version",
            sanitize_header_value(Some(cli_version().as_str()), CLI_VERSION),
        ),
        (
            "x-msh-device-name",
            sanitize_header_value(device_name, "unknown"),
        ),
        (
            "x-msh-device-model",
            sanitize_header_value(device_model, "unknown"),
        ),
        (
            "x-msh-os-version",
            sanitize_header_value(os_version, "unknown"),
        ),
        (
            "x-msh-device-id",
            sanitize_header_value(Some(normalize_device_id(device_id).as_str()), "unknown"),
        ),
    ]
}

fn header_map(pairs: Vec<(&'static str, String)>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    headers
}

/// Legacy `KimiExecutor.buildHeaders` for an OAuth session: the stored
/// device identity (`X-Msh-*`) and the Kimi Code CLI user agent.
pub(crate) fn request_headers(identity: &Map<String, Value>) -> HeaderMap {
    let mut pairs = identity_headers(
        text(identity, "deviceId"),
        text(identity, "deviceName"),
        text(identity, "deviceModel"),
        text(identity, "osVersion"),
    );
    pairs.push(("user-agent", user_agent()));
    header_map(pairs)
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0_u8; 64];
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

/// Legacy `pbkdf2Sync(refreshToken, "kimi-device-id", 1000, 16, "sha256")` in
/// hexadecimal: the device id a session without a stored one refreshes with.
fn derived_device_id(refresh_token: &str) -> String {
    let key = refresh_token.as_bytes();
    let mut salt = b"kimi-device-id".to_vec();
    salt.extend_from_slice(&1_u32.to_be_bytes());
    let mut block = hmac_sha256(key, &salt);
    let mut derived = block;
    for _ in 1..1000 {
        block = hmac_sha256(key, &block);
        for (out, byte) in derived.iter_mut().zip(block) {
            *out ^= byte;
        }
    }
    hex::encode(&derived[..16])
}

/// Legacy `refreshKimiCodingToken` device id: the stored one, else one
/// derived from the refresh token.
pub(crate) fn refresh_device_id(identity: &Map<String, Value>, refresh_token: &str) -> String {
    let stored = normalize_device_id(text(identity, "deviceId"));
    if stored.is_empty() {
        normalize_device_id(Some(derived_device_id(refresh_token).as_str()))
    } else {
        stored
    }
}

/// Legacy `refreshKimiCodingToken` headers: the form content type, JSON
/// answers and the device identity. The legacy falls back to the host's name,
/// model and release for a session that stored none; the daemon does not
/// read them, so those fall back to `unknown` (the request headers' value).
pub(crate) fn refresh_headers(identity: &Map<String, Value>, refresh_token: &str) -> HeaderMap {
    let device_id = refresh_device_id(identity, refresh_token);
    let present = |key: &str| text(identity, key).filter(|value| !value.is_empty());
    let mut pairs = vec![
        (
            "content-type",
            "application/x-www-form-urlencoded".to_owned(),
        ),
        ("accept", "application/json".to_owned()),
    ];
    pairs.extend(identity_headers(
        Some(device_id.as_str()),
        present("deviceName"),
        text(identity, "deviceModel")
            .map(str::trim)
            .filter(|value| !value.is_empty()),
        present("osVersion"),
    ));
    header_map(pairs)
}

/// Legacy `refreshKimiCodingToken` form body.
pub(crate) fn refresh_form(refresh_token: &str, client_id: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", refresh_token)
        .append_pair("client_id", client_id)
        .finish()
}

/// Legacy unrecoverable Kimi refresh codes (any status).
pub(crate) fn terminal_refresh_error(code: &str) -> bool {
    matches!(code, "invalid_grant" | "invalid_request")
}

/// Legacy `KimiExecutor.buildUrl` / `buildHeaders`: the Claude format posts
/// to `/messages?beta=true` with the token in `x-api-key`, the OpenAI format
/// to chat completions with a bearer. The stored credential may carry the
/// bearer prefix of the OAuth scheme.
pub(crate) fn transport(
    upstream: &mut reqwest::Url,
    anthropic: bool,
    auth_scheme: &mut crate::ProviderAuthScheme,
    provider_key: &mut HeaderValue,
) {
    let raw = provider_key
        .as_bytes()
        .strip_prefix(b"Bearer ")
        .unwrap_or(provider_key.as_bytes())
        .to_vec();
    let value = if anthropic {
        upstream.set_query(Some("beta=true"));
        *auth_scheme = crate::ProviderAuthScheme::XApiKey;
        HeaderValue::from_bytes(&raw)
    } else {
        *auth_scheme = crate::ProviderAuthScheme::Bearer;
        HeaderValue::from_bytes(&[b"Bearer ".as_slice(), raw.as_slice()].concat())
    };
    if let Ok(mut value) = value {
        value.set_sensitive(true);
        *provider_key = value;
    }
}

/// The executor's thinking policy (legacy `_omnirouteKimiThinking`): the
/// static model policy, as `buildKimiThinkingMetadata` builds it without live
/// `/models` metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThinkingPolicy {
    supports_thinking: Option<bool>,
    always_thinking: bool,
    supported_efforts: Option<Vec<String>>,
    default_effort: Option<String>,
}

/// Legacy `getKimiCodeStaticThinkingPolicy`: K3 (and its `k3-…` variants)
/// thinks with the low, high and max efforts, max by default.
pub(crate) fn static_policy(model: &str) -> ThinkingPolicy {
    let lower = model.trim().to_lowercase();
    let normalized = lower.rsplit('/').next().unwrap_or_default();
    if normalized == "k3" || normalized.starts_with("k3-") {
        ThinkingPolicy {
            supports_thinking: Some(true),
            always_thinking: false,
            supported_efforts: Some(vec!["low".into(), "high".into(), "max".into()]),
            default_effort: Some("max".into()),
        }
    } else {
        ThinkingPolicy::default()
    }
}

/// JavaScript `String(value)` for the scalar values the legacy coerces.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => "null".to_owned(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e21 => {
                format!("{float:.0}")
            }
            _ => number.to_string(),
        },
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Legacy `ensureToolMessageNames`: a tool message without a `name` takes the
/// function name of the assistant tool call it answers.
pub(crate) fn ensure_tool_message_names(body: &mut Map<String, Value>) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let mut names = std::collections::HashMap::new();
    for message in messages.iter() {
        let Some(message) = message.as_object() else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(calls) = message.get("tool_calls").and_then(Value::as_array) else {
            continue;
        };
        for call in calls {
            let Some(id) = call.get("id").filter(|id| truthy(id)) else {
                continue;
            };
            if let Some(name) = call
                .get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
            {
                names.insert(js_string(id), name.to_owned());
            }
        }
    }
    if names.is_empty() {
        return;
    }
    for message in messages.iter_mut() {
        let Some(message) = message.as_object_mut() else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("tool")
            || message.get("name").is_some_and(Value::is_string)
        {
            continue;
        }
        let call = match message.get("tool_call_id") {
            None | Some(Value::Null) => String::new(),
            Some(id) => js_string(id),
        };
        if let Some(name) = names.get(&call) {
            message.insert("name".to_owned(), Value::String(name.clone()));
        }
    }
}

/// Legacy `normalizeEffort`.
fn normalize_effort(value: Option<&Value>) -> Option<String> {
    let effort = value?.as_str()?.trim().to_lowercase();
    match effort.as_str() {
        "" => None,
        "none" => Some("off".to_owned()),
        "auto" => Some("on".to_owned()),
        _ => Some(effort),
    }
}

fn record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// Legacy `constrainEffort`.
fn constrain_effort(effort: &str, policy: &ThinkingPolicy) -> String {
    if matches!(effort, "off" | "on") {
        return effort.to_owned();
    }
    let Some(supported) = policy.supported_efforts.as_ref() else {
        return effort.to_owned();
    };
    if supported.iter().any(|value| value == effort) {
        return effort.to_owned();
    }
    match policy
        .default_effort
        .as_ref()
        .filter(|value| !value.is_empty())
    {
        Some(default) if supported.contains(default) => default.clone(),
        _ => "on".to_owned(),
    }
}

/// Legacy `applyThinkingPolicyDefaults`.
fn apply_policy_defaults(requested: Option<String>, policy: &ThinkingPolicy) -> Option<String> {
    let default = policy
        .default_effort
        .clone()
        .filter(|value| !value.is_empty());
    let mut effort = requested;
    if effort.is_none() {
        effort.clone_from(&default);
    }
    if policy.always_thinking && (effort.is_none() || effort.as_deref() == Some("off")) {
        effort = Some(default.unwrap_or_else(|| "on".to_owned()));
    }
    effort
}

/// Legacy `resolveRequestedEffort`.
fn requested_effort(body: &Map<String, Value>) -> Option<String> {
    if let Some(effort) = normalize_effort(body.get("reasoning_effort")) {
        return Some(effort);
    }
    if let Some(effort) =
        normalize_effort(record(body.get("reasoning")).and_then(|r| r.get("effort")))
    {
        return Some(effort);
    }
    let thinking = record(body.get("thinking"))?;
    match thinking.get("type").and_then(Value::as_str) {
        Some("disabled") => Some("off".to_owned()),
        Some("enabled" | "adaptive") => {
            Some(normalize_effort(thinking.get("effort")).unwrap_or_else(|| "on".to_owned()))
        }
        _ => None,
    }
}

/// Legacy `buildOpenAIThinking`.
fn openai_thinking(effort: &str, current: Option<&Value>, policy: &ThinkingPolicy) -> Value {
    let constrained = constrain_effort(effort, policy);
    let previous_keep = record(current).and_then(|thinking| thinking.get("keep"));
    let mut thinking = Map::new();
    if constrained == "off" {
        thinking.insert("type".to_owned(), json!("disabled"));
        if let Some(keep) = previous_keep {
            thinking.insert("keep".to_owned(), keep.clone());
        }
    } else {
        thinking.insert("type".to_owned(), json!("enabled"));
        if constrained != "on" {
            thinking.insert("effort".to_owned(), json!(constrained));
        }
        let keep = previous_keep
            .filter(|keep| !keep.is_null())
            .cloned()
            .unwrap_or_else(|| json!("all"));
        thinking.insert("keep".to_owned(), keep);
    }
    Value::Object(thinking)
}

/// Legacy `normalizeExistingOpenAIThinking`.
fn existing_openai_thinking(value: Option<&Value>) -> Option<Value> {
    let mut thinking = record(value)?.clone();
    let kind = match thinking.get("type") {
        Some(Value::String(kind)) if kind == "adaptive" => Some(json!("enabled")),
        Some(kind) => Some(kind.clone()),
        None => None,
    };
    if let Some(kind) = kind.filter(truthy) {
        let disabled = kind.as_str() == Some("disabled");
        thinking.insert("type".to_owned(), kind);
        if !disabled && !thinking.contains_key("keep") {
            thinking.insert("keep".to_owned(), json!("all"));
        }
    }
    Some(Value::Object(thinking))
}

/// Legacy `applyOpenAIThinking`.
fn apply_openai_thinking(body: &mut Map<String, Value>, policy: &ThinkingPolicy) {
    let requested = requested_effort(body);
    body.remove("reasoning_effort");
    body.remove("reasoning");
    if policy.supports_thinking == Some(false) {
        body.remove("thinking");
        return;
    }
    if let Some(effort) = apply_policy_defaults(requested, policy) {
        let thinking = openai_thinking(&effort, body.get("thinking"), policy);
        body.insert("thinking".to_owned(), thinking);
        return;
    }
    if let Some(thinking) = existing_openai_thinking(body.get("thinking")) {
        body.insert("thinking".to_owned(), thinking);
    }
}

/// Legacy `backfillKimiReasoningContent`: with thinking kept, an assistant
/// tool call message carries a (possibly empty) `reasoning_content`.
fn backfill_reasoning_content(body: &mut Map<String, Value>) {
    let Some(thinking) = record(body.get("thinking")) else {
        return;
    };
    if thinking.get("keep").and_then(Value::as_str) != Some("all")
        || thinking.get("type").and_then(Value::as_str) == Some("disabled")
    {
        return;
    }
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for message in messages {
        let Some(message) = message.as_object_mut() else {
            continue;
        };
        let calls = message
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty());
        if message.get("role").and_then(Value::as_str) == Some("assistant")
            && calls
            && !message.contains_key("reasoning_content")
        {
            message.insert("reasoning_content".to_owned(), json!(""));
        }
    }
}

/// Legacy `flattenOpenAIToolRootAnyOf`: a root `anyOf` in a tool's parameters
/// is dropped.
fn flatten_tool_root_any_of(tools: &mut [Value]) {
    for tool in tools {
        let Some(tool) = tool.as_object_mut() else {
            continue;
        };
        let function = if tool.get("function").is_some_and(Value::is_object) {
            tool.get_mut("function").and_then(Value::as_object_mut)
        } else {
            Some(tool)
        };
        if let Some(parameters) = function
            .and_then(|function| function.get_mut("parameters"))
            .and_then(Value::as_object_mut)
        {
            parameters.remove("anyOf");
        }
    }
}

/// Legacy `normalizeOpenAIRequest`.
fn normalize_openai(body: &mut Map<String, Value>, stream: bool, policy: &ThinkingPolicy) {
    if !body.contains_key("max_completion_tokens") {
        if let Some(max) = body.get("max_tokens").cloned() {
            body.insert("max_completion_tokens".to_owned(), max);
        }
    }
    body.remove("max_tokens");
    apply_openai_thinking(body, policy);
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        flatten_tool_root_any_of(tools);
    }
    if stream {
        let mut options = record(body.get("stream_options"))
            .cloned()
            .unwrap_or_default();
        options.insert("include_usage".to_owned(), json!(true));
        body.insert("stream_options".to_owned(), Value::Object(options));
    }
    backfill_reasoning_content(body);
}

/// Legacy `budgetToEffort`.
fn budget_effort(value: Option<&Value>) -> Option<String> {
    let budget = value?.as_f64()?;
    Some(
        if budget <= 1024.0 {
            "low"
        } else if budget <= 10240.0 {
            "medium"
        } else {
            "high"
        }
        .to_owned(),
    )
}

fn is_clear_thinking(edit: &Value) -> bool {
    edit.get("type").and_then(Value::as_str) == Some(CLEAR_THINKING)
}

/// Legacy `removeClearThinkingEdit`.
fn remove_clear_thinking(body: &mut Map<String, Value>) {
    let Some(management) = record(body.get("context_management")) else {
        return;
    };
    let Some(edits) = management.get("edits").and_then(Value::as_array) else {
        return;
    };
    let edits: Vec<Value> = edits
        .iter()
        .filter(|edit| !is_clear_thinking(edit))
        .cloned()
        .collect();
    if !edits.is_empty() {
        let mut management = management.clone();
        management.insert("edits".to_owned(), Value::Array(edits));
        body.insert("context_management".to_owned(), Value::Object(management));
        return;
    }
    body.remove("context_management");
    if let Some(betas) = body.get("betas").and_then(Value::as_array) {
        let betas: Vec<Value> = betas
            .iter()
            .filter(|beta| beta.as_str() != Some(CONTEXT_MANAGEMENT_BETA))
            .cloned()
            .collect();
        if betas.is_empty() {
            body.remove("betas");
        } else {
            body.insert("betas".to_owned(), Value::Array(betas));
        }
    }
}

/// Legacy `addClearThinkingKeep`: the edit that keeps every thinking block
/// first, with its context-management beta last.
fn add_clear_thinking_keep(body: &mut Map<String, Value>) {
    let mut management = record(body.get("context_management"))
        .cloned()
        .unwrap_or_default();
    let mut edits = vec![json!({"type": CLEAR_THINKING, "keep": "all"})];
    if let Some(existing) = management.get("edits").and_then(Value::as_array) {
        edits.extend(
            existing
                .iter()
                .filter(|edit| !is_clear_thinking(edit))
                .cloned(),
        );
    }
    management.insert("edits".to_owned(), Value::Array(edits));
    body.insert("context_management".to_owned(), Value::Object(management));
    let mut betas: Vec<Value> = body
        .get("betas")
        .and_then(Value::as_array)
        .map(|betas| {
            betas
                .iter()
                .filter(|beta| beta.as_str() != Some(CONTEXT_MANAGEMENT_BETA))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    betas.push(json!(CONTEXT_MANAGEMENT_BETA));
    body.insert("betas".to_owned(), Value::Array(betas));
}

/// Legacy `backfillKimiAnthropicThinking`: an assistant turn with a tool use
/// and no thinking block starts with an empty one.
fn backfill_anthropic_thinking(body: &mut Map<String, Value>) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for message in messages {
        let Some(message) = message.as_object_mut() else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        let kind = |block: &Value| block.get("type").and_then(Value::as_str).map(str::to_owned);
        if !content
            .iter()
            .any(|block| kind(block).as_deref() == Some("tool_use"))
            || content.iter().any(|block| {
                matches!(
                    kind(block).as_deref(),
                    Some("thinking" | "redacted_thinking")
                )
            })
        {
            continue;
        }
        content.insert(0, json!({"type": "thinking", "thinking": ""}));
    }
}

/// Legacy `resolveAnthropicEffort`.
fn anthropic_effort(body: &Map<String, Value>, policy: &ThinkingPolicy) -> Option<String> {
    let existing = record(body.get("thinking"));
    let output = record(body.get("output_config"));
    let reasoning = record(body.get("reasoning"));
    let mut effort = [
        body.get("reasoning_effort"),
        reasoning.and_then(|value| value.get("effort")),
        output.and_then(|value| value.get("effort")),
        existing.and_then(|value| value.get("effort")),
    ]
    .into_iter()
    .find_map(normalize_effort);
    let kind = existing
        .and_then(|value| value.get("type"))
        .and_then(Value::as_str);
    if effort.is_none() && kind == Some("disabled") {
        effort = Some("off".to_owned());
    }
    if effort.is_none() {
        effort = budget_effort(existing.and_then(|value| value.get("budget_tokens")));
    }
    if effort.is_none() && matches!(kind, Some("enabled" | "adaptive")) {
        effort = Some("on".to_owned());
    }
    apply_policy_defaults(effort, policy)
}

/// Legacy `normalizeAnthropicRequest`.
fn normalize_anthropic(body: &mut Map<String, Value>, policy: &ThinkingPolicy) {
    let existing = record(body.get("thinking")).cloned();
    let output = record(body.get("output_config")).cloned();
    let effort = anthropic_effort(body, policy);
    body.remove("reasoning_effort");
    body.remove("reasoning");
    if policy.supports_thinking == Some(false) {
        body.remove("thinking");
        body.remove("output_config");
        remove_clear_thinking(body);
        return;
    }
    if let Some(effort) = effort {
        let constrained = constrain_effort(&effort, policy);
        if constrained == "off" {
            body.insert("thinking".to_owned(), json!({"type": "disabled"}));
            body.remove("output_config");
            remove_clear_thinking(body);
            return;
        }
        body.insert("thinking".to_owned(), json!({"type": "enabled"}));
        if constrained == "on" {
            body.remove("output_config");
        } else {
            let mut output = output.unwrap_or_default();
            output.insert("effort".to_owned(), json!(constrained));
            body.insert("output_config".to_owned(), Value::Object(output));
        }
        add_clear_thinking_keep(body);
        backfill_anthropic_thinking(body);
        return;
    }
    // Legacy `normalizeExistingAnthropicThinking`.
    let Some(existing) = existing else {
        return;
    };
    let kind = match existing.get("type") {
        Some(Value::String(kind)) if kind == "adaptive" => Some(json!("enabled")),
        other => other.cloned(),
    }
    .filter(truthy);
    let mut thinking = Map::new();
    if let Some(kind) = kind.clone() {
        thinking.insert("type".to_owned(), kind);
    }
    body.insert("thinking".to_owned(), Value::Object(thinking));
    match kind.as_ref().and_then(Value::as_str) {
        Some("disabled") => {
            body.remove("output_config");
            remove_clear_thinking(body);
        }
        Some("enabled") => {
            add_clear_thinking_keep(body);
            backfill_anthropic_thinking(body);
        }
        _ => {}
    }
}

/// Legacy `KimiExecutor.transformRequest` (after the default executor's
/// cleanup): tool message names, then the protocol's thinking normalization,
/// `stream: true` on a streaming request.
pub(crate) fn shape_body(body: &mut Map<String, Value>, openai: bool, model: &str) {
    let stream = body.get("stream").and_then(Value::as_bool) == Some(true);
    ensure_tool_message_names(body);
    let policy = static_policy(model);
    if openai {
        normalize_openai(body, stream, &policy);
    } else {
        normalize_anthropic(body, &policy);
    }
    if stream {
        body.insert("stream".to_owned(), Value::Bool(true));
    }
}

/// [`shape_body`] on an encoded request.
pub(crate) fn shape_payload(payload: &[u8], openai: bool, model: &str) -> Result<Vec<u8>, ()> {
    let mut value: Value = serde_json::from_slice(payload).map_err(|_| ())?;
    let body = value.as_object_mut().ok_or(())?;
    shape_body(body, openai, model);
    serde_json::to_vec(&value).map_err(|_| ())
}

/// The thinking fields of an OpenAI request translated for Kimi's Messages
/// endpoint (the translator refuses them, the legacy
/// `applyKimiCodingThinking` maps them).
#[derive(Debug, Default)]
pub(crate) struct TranslatedThinking {
    thinking: Option<Value>,
    reasoning_effort: Option<Value>,
}

/// Takes `thinking` and `reasoning_effort` off an OpenAI request bound for a
/// Kimi account's Messages endpoint.
pub(crate) fn take_translated_thinking(
    body: &mut Value,
    provider: Option<&str>,
) -> Option<TranslatedThinking> {
    if !is_kimi_coding(provider) {
        return None;
    }
    let body = body.as_object_mut()?;
    Some(TranslatedThinking {
        thinking: body.remove("thinking"),
        reasoning_effort: body.remove("reasoning_effort"),
    })
}

/// Legacy `applyKimiCodingThinking` on the translated Messages body.
pub(crate) fn apply_translated_thinking(result: &mut Value, input: Option<&TranslatedThinking>) {
    let Some(input) = input else {
        return;
    };
    let effort = input.reasoning_effort.as_ref();
    if !input.thinking.as_ref().is_some_and(truthy) && !effort.is_some_and(truthy) {
        return;
    }
    let Some(result) = result.as_object_mut() else {
        return;
    };
    let requested = effort
        .filter(|value| !value.is_null())
        .or_else(|| {
            input
                .thinking
                .as_ref()
                .and_then(|thinking| thinking.get("effort"))
                .filter(|value| !value.is_null())
        })
        .map_or_else(|| "on".to_owned(), js_string)
        .to_lowercase();
    let disabled = input
        .thinking
        .as_ref()
        .and_then(|thinking| thinking.get("type"))
        .and_then(Value::as_str)
        == Some("disabled")
        || matches!(requested.as_str(), "off" | "none");
    result.insert(
        "thinking".to_owned(),
        json!({"type": if disabled { "disabled" } else { "enabled" }}),
    );
    if !disabled && !matches!(requested.as_str(), "on" | "auto") {
        let mut output = record(result.get("output_config"))
            .cloned()
            .unwrap_or_default();
        output.insert("effort".to_owned(), Value::String(requested));
        result.insert("output_config".to_owned(), Value::Object(output));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("kimi_coding_oracle.json")).unwrap()
    }

    fn policy_from(value: &Value) -> ThinkingPolicy {
        ThinkingPolicy {
            supports_thinking: value.get("supportsThinking").and_then(Value::as_bool),
            always_thinking: value.get("alwaysThinking") == Some(&Value::Bool(true)),
            supported_efforts: value
                .get("supportedThinkingEfforts")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                }),
            default_effort: value
                .get("defaultThinkingEffort")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }

    #[test]
    fn requests_are_shaped_like_the_legacy_executor() {
        let oracle = oracle();
        let mut mismatches = Vec::new();
        for (index, case) in oracle["transforms"].as_array().unwrap().iter().enumerate() {
            let mut body = case["body"].as_object().unwrap().clone();
            let openai = case["protocol"] == "openai";
            let stream = case["stream"].as_bool().unwrap();
            let policy = policy_from(&case["policy"]);
            // `shape_body` with the oracle's policy and stream flag (the
            // legacy executor takes both beside the body).
            ensure_tool_message_names(&mut body);
            if openai {
                normalize_openai(&mut body, stream, &policy);
            } else {
                normalize_anthropic(&mut body, &policy);
            }
            if stream {
                body.insert("stream".to_owned(), Value::Bool(true));
            }
            let expected = &case["expected"];
            if &Value::Object(body.clone()) != expected {
                mismatches.push(format!("#{index}: {} != {expected}", Value::Object(body)));
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    #[test]
    fn translated_thinking_follows_apply_kimi_coding_thinking() {
        let oracle = oracle();
        for case in oracle["translatedThinking"].as_array().unwrap() {
            let mut input = case["body"].clone();
            let taken = take_translated_thinking(&mut input, Some(PROVIDER));
            let mut result = case["result"].clone();
            apply_translated_thinking(&mut result, taken.as_ref());
            assert_eq!(result, case["expected"], "{case}");
        }
        assert!(take_translated_thinking(&mut json!({"thinking": {}}), Some("claude")).is_none());
    }

    #[test]
    fn static_policies_match_the_legacy_metadata() {
        let oracle = oracle();
        for case in oracle["policies"].as_array().unwrap() {
            let model = case[0].as_str().unwrap();
            assert_eq!(static_policy(model), policy_from(&case[1]), "{model}");
        }
    }

    #[test]
    fn identity_headers_match_the_legacy() {
        let oracle = oracle();
        for case in oracle["identities"].as_array().unwrap() {
            let identity = case["identity"].as_object().unwrap();
            let headers = request_headers(identity);
            let expected = case["headers"].as_object().unwrap();
            for (name, value) in expected {
                assert_eq!(
                    headers[name.to_ascii_lowercase().as_str()],
                    value.as_str().unwrap(),
                    "{name} of {case}"
                );
            }
            assert_eq!(headers["user-agent"], case["userAgent"].as_str().unwrap());
        }
        for case in oracle["deviceIds"].as_array().unwrap() {
            let input = case[0].as_str();
            assert_eq!(
                normalize_device_id(input),
                case[1].as_str().unwrap(),
                "{case}"
            );
        }
        for case in oracle["sanitized"].as_array().unwrap() {
            assert_eq!(
                sanitize_header_value(case[0].as_str(), "unknown"),
                case[1].as_str().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn refresh_device_ids_and_forms_match_the_legacy() {
        let oracle = oracle();
        for case in oracle["refreshDeviceIds"].as_array().unwrap() {
            let identity = case["identity"].as_object().unwrap();
            let refresh = case["refreshToken"].as_str().unwrap();
            assert_eq!(
                refresh_device_id(identity, refresh),
                case["deviceId"].as_str().unwrap(),
                "{case}"
            );
            let headers = refresh_headers(identity, refresh);
            assert_eq!(
                headers["x-msh-device-id"],
                case["deviceId"].as_str().unwrap()
            );
            assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
            if let Some(model) = case["deviceModel"].as_str() {
                assert_eq!(headers["x-msh-device-model"], model);
            }
        }
        assert_eq!(
            refresh_form("r+1", "client"),
            oracle["refreshForm"].as_str().unwrap()
        );
        assert!(
            terminal_refresh_error("invalid_grant") && terminal_refresh_error("invalid_request")
        );
        assert!(!terminal_refresh_error("server_error"));
    }

    #[test]
    fn the_transport_follows_the_protocol() {
        let mut url = reqwest::Url::parse(MESSAGES_URL).unwrap();
        let mut scheme = crate::ProviderAuthScheme::Bearer;
        let mut key = HeaderValue::from_static("Bearer token-1");
        transport(&mut url, true, &mut scheme, &mut key);
        assert_eq!(
            url.as_str(),
            "https://api.kimi.com/coding/v1/messages?beta=true"
        );
        assert!(scheme == crate::ProviderAuthScheme::XApiKey);
        assert_eq!(key, "token-1");
        let mut url =
            reqwest::Url::parse("https://api.kimi.com/coding/v1/chat/completions").unwrap();
        transport(&mut url, false, &mut scheme, &mut key);
        assert_eq!(url.query(), None);
        assert!(scheme == crate::ProviderAuthScheme::Bearer);
        assert_eq!(key, "Bearer token-1");
        assert!(key.is_sensitive());
    }

    #[test]
    fn shaped_payloads_mark_streaming_requests() {
        let shaped = shape_payload(
            br#"{"model":"k3","stream":true,"max_tokens":5,"messages":[{"role":"user","content":"hi"}]}"#,
            true,
            "k3",
        )
        .unwrap();
        let shaped: Value = serde_json::from_slice(&shaped).unwrap();
        assert_eq!(shaped["stream"], true);
        assert_eq!(shaped["max_completion_tokens"], 5);
        assert_eq!(shaped["stream_options"], json!({"include_usage": true}));
        assert_eq!(
            shaped["thinking"],
            json!({"type": "enabled", "effort": "max", "keep": "all"})
        );
        assert!(shape_payload(b"[]", true, "k3").is_err());
        assert!(is_kimi_coding(Some(API_KEY_PROVIDER)) && !is_kimi_coding(Some("kimi")));
    }
}
