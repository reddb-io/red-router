//! The GitLab Duo accounts (legacy `GitlabExecutor` in
//! `open-sse/executors/gitlab.ts`, its answer builders in
//! `open-sse/executors/gitlabResponses.ts`, the instance endpoints of
//! `src/lib/oauth/gitlab.ts` and `refreshGitLabDuoToken` in
//! `open-sse/services/tokenRefresh/providers/gitlabDuo.ts`).
//!
//! Both legacy providers run on one executor: `gitlab-duo` is an OAuth session
//! (PKCE login, refresh at the instance's `/oauth/token` with the client id)
//! and `gitlab` a personal access token. GitLab Code Suggestions is a
//! single-prompt completion API: the OpenAI messages are flattened into one
//! prompt (`buildPrompt`), sent as a `small_file` generation request to the
//! instance's public `/api/v4/code_suggestions/completions` endpoint, and the
//! completion text is answered as one OpenAI `chat.completion` or as chunks.
//!
//! The instance base URL is operator data (self-managed GitLab), validated at
//! adoption; every request and refresh call resolves and checks its host like
//! any other configured upstream.

use serde::Serialize;
use serde_json::Value;

/// Legacy `GITLAB_DUO_DEFAULT_BASE_URL` without its environment override.
const DEFAULT_BASE_URL: &str = "https://gitlab.com";
/// Legacy registry `baseUrl` (gitlab.com's public completions endpoint).
pub(crate) const GITLAB_COM_COMPLETIONS_URL: &str =
    "https://gitlab.com/api/v4/code_suggestions/completions";
pub(crate) const COMPLETIONS_PATH: &str = "/api/v4/code_suggestions/completions";
const TOKEN_PATH: &str = "/oauth/token";
/// Legacy `small_file` prompt bounds (#6220).
const MAX_TOOL_EXCHANGE_CHARS: usize = 24_000;
const MAX_TOOL_RESULT_CHARS: usize = 8_000;
const MAX_USER_INSTRUCTION_CHARS: usize = 4_000;
const DEFAULT_FILE_NAME: &str = "snippet.txt";
const MAX_BASE_URL_BYTES: usize = 2_048;
/// The largest completion answer read back from GitLab.
const MAX_ANSWER_BYTES: usize = 2 * 1024 * 1024;

/// JavaScript `String.prototype.trim` whitespace (WhiteSpace and
/// LineTerminator), which differs from Rust's (`U+FEFF` yes, `U+0085` no).
fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(js_whitespace)
}

/// JavaScript `String.length` (UTF-16 code units).
fn js_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Number(value)) => value.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// JavaScript `String(value)` for a template literal.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// Legacy `capText`: the first `max` UTF-16 units and a truncation note.
fn cap_text(text: &str, max: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max {
        return text.to_owned();
    }
    format!(
        "{}\n…[truncated {} chars]",
        String::from_utf16_lossy(&units[..max]),
        units.len() - max
    )
}

/// Legacy `String(message?.role || "user").toLowerCase()`.
fn role(message: &Value) -> String {
    let role = message.get("role");
    if !truthy(role) {
        return "user".to_owned();
    }
    role.map(js_string).unwrap_or_default().to_lowercase()
}

/// Legacy `extractTextContent`: a trimmed string, or the text parts joined.
fn text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => js_trim(text).to_owned(),
        Some(Value::Array(parts)) => {
            let texts: Vec<&str> = parts
                .iter()
                .filter_map(|part| {
                    let kind = part.get("type").and_then(Value::as_str)?;
                    if !matches!(kind, "text" | "input_text") {
                        return None;
                    }
                    part.get("text").and_then(Value::as_str)
                })
                .filter(|text| !js_trim(text).is_empty())
                .collect();
            js_trim(&texts.join("\n")).to_owned()
        }
        _ => String::new(),
    }
}

fn tool_calls(message: &Value) -> &[Value] {
    message
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Legacy `hasToolExchange`: a `tool` message or an assistant tool call.
fn has_tool_exchange(messages: &[Value]) -> bool {
    messages.iter().any(|message| {
        let role = role(message);
        role == "tool" || (role == "assistant" && !tool_calls(message).is_empty())
    })
}

/// Legacy `buildSimplePrompt`: the system instructions and the latest user
/// message.
fn simple_prompt(messages: &[Value]) -> String {
    let mut system = Vec::new();
    let mut user = Vec::new();
    for message in messages {
        let role = role(message);
        let text = text_content(message.get("content"));
        if text.is_empty() {
            continue;
        }
        if role == "system" || role == "developer" {
            system.push(text);
        } else if role == "user" {
            user.push(text);
        }
    }
    let latest = user.pop().unwrap_or_default();
    if system.is_empty() {
        return latest;
    }
    js_trim(&format!(
        "System instructions:\n{}\n\n{latest}",
        system.join("\n\n")
    ))
    .to_owned()
}

/// Legacy `renderAssistantTurn`.
fn assistant_turn(message: &Value, text: &str) -> Option<String> {
    let mut lines = Vec::new();
    if !text.is_empty() {
        lines.push(text.to_owned());
    }
    for call in tool_calls(message) {
        let id = if truthy(call.get("id")) {
            format!(" [{}]", call.get("id").map(js_string).unwrap_or_default())
        } else {
            String::new()
        };
        let function = call.get("function");
        let name = function.and_then(|function| function.get("name"));
        let name = if truthy(name) {
            name.map(js_string).unwrap_or_default()
        } else {
            "tool".to_owned()
        };
        let arguments = match function.and_then(|function| function.get("arguments")) {
            None | Some(Value::Null) => String::new(),
            Some(value) => js_string(value),
        };
        lines.push(format!(
            "Called tool {name}{id} with arguments: {arguments}"
        ));
    }
    (!lines.is_empty()).then(|| format!("Assistant: {}", lines.join("\n")))
}

/// Legacy `renderConversationTurn`.
fn conversation_turn(message: &Value, role: &str, text: &str) -> Option<String> {
    match role {
        "user" => (!text.is_empty()).then(|| format!("User: {text}")),
        "assistant" => assistant_turn(message, text),
        "tool" => {
            let id = if truthy(message.get("tool_call_id")) {
                format!(
                    " for {}",
                    message
                        .get("tool_call_id")
                        .map(js_string)
                        .unwrap_or_default()
                )
            } else {
                String::new()
            };
            let name = if truthy(message.get("name")) {
                format!(
                    " ({})",
                    message.get("name").map(js_string).unwrap_or_default()
                )
            } else {
                String::new()
            };
            Some(format!("Tool result{name}{id}: {text}"))
        }
        _ => None,
    }
}

/// Legacy `selectBoundedMessages`: every system message, the latest user
/// message and the most recent tool round.
fn bounded_messages(messages: &[Value]) -> Vec<&Value> {
    let mut last_user: Option<usize> = None;
    let mut last_tool_round: Option<usize> = None;
    for (index, message) in messages.iter().enumerate() {
        let role = role(message);
        if role == "user" {
            last_user = Some(index);
        }
        if role == "assistant" && !tool_calls(message).is_empty() {
            last_tool_round = Some(index);
        }
    }
    let tail_start = last_tool_round.or(last_user);
    messages
        .iter()
        .enumerate()
        .filter(|(index, message)| {
            let role = role(message);
            role == "system"
                || role == "developer"
                || Some(*index) == last_user
                || tail_start.is_none_or(|start| *index >= start)
        })
        .map(|(_, message)| message)
        .collect()
}

/// Legacy `buildToolExchangePrompt`: the bounded conversation with the tool
/// results folded back.
fn tool_exchange_prompt(messages: &[Value]) -> String {
    let mut system = Vec::new();
    let mut conversation = Vec::new();
    for message in bounded_messages(messages) {
        let role = role(message);
        let mut text = text_content(message.get("content"));
        if role == "system" || role == "developer" {
            if !text.is_empty() {
                system.push(text);
            }
            continue;
        }
        if role == "tool" {
            text = cap_text(&text, MAX_TOOL_RESULT_CHARS);
        }
        if let Some(line) = conversation_turn(message, &role, &text) {
            conversation.push(line);
        }
    }
    let header = if system.is_empty() {
        String::new()
    } else {
        format!("System instructions:\n{}\n\n", system.join("\n\n"))
    };
    let body = format!(
        "{header}{}\n\nContinue the response using the tool result above; do not repeat the tool call.",
        conversation.join("\n\n")
    );
    cap_text(js_trim(&body), MAX_TOOL_EXCHANGE_CHARS)
}

/// Legacy `buildLatestUserInstruction`.
fn latest_user_instruction(messages: &[Value]) -> String {
    for message in messages.iter().rev() {
        if role(message) == "user" {
            let text = text_content(message.get("content"));
            if !text.is_empty() {
                return cap_text(&text, MAX_USER_INSTRUCTION_CHARS);
            }
        }
    }
    String::new()
}

/// Legacy `buildPrompt`.
pub(crate) fn build_prompt(messages: Option<&Value>) -> String {
    let Some(messages) = messages.and_then(Value::as_array) else {
        return String::new();
    };
    if has_tool_exchange(messages) {
        tool_exchange_prompt(messages)
    } else {
        simple_prompt(messages)
    }
}

fn non_empty_trimmed(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Legacy `GitlabExecutor.transformRequest`: the Code Suggestions generation
/// request for an OpenAI chat body and the account's file context.
pub(crate) fn request_body(body: &Value, provider_data: &Value) -> Value {
    let messages = body.get("messages");
    let prompt = build_prompt(messages);
    let user_instruction = match messages.and_then(Value::as_array) {
        Some(messages) if has_tool_exchange(messages) => latest_user_instruction(messages),
        _ => prompt.clone(),
    };
    let file_name = non_empty_trimmed(provider_data.get("fileName"))
        .unwrap_or_else(|| DEFAULT_FILE_NAME.to_owned());
    let mut request = serde_json::json!({
        "current_file": {
            "file_name": file_name,
            "content_above_cursor": prompt,
            "content_below_cursor": "",
        },
        "intent": "generation",
        "generation_type": "small_file",
        "stream": false,
    });
    if let Some(project) = non_empty_trimmed(provider_data.get("projectPath")) {
        request["project_path"] = Value::String(project);
    }
    if !user_instruction.is_empty() {
        request["user_instruction"] = Value::String(user_instruction);
    }
    request
}

/// Legacy `resolveResponseModel`: the model GitLab names, else the routed one.
pub(crate) fn response_model(payload: &Value, fallback: &str) -> String {
    if let Some(model) = non_empty_trimmed(payload.get("model")) {
        return model;
    }
    let record = payload.get("model").filter(|value| value.is_object());
    if let Some(name) = record.and_then(|record| {
        non_empty_trimmed(record.get("name")).or_else(|| non_empty_trimmed(record.get("id")))
    }) {
        return name;
    }
    let nested = [
        payload
            .get("metadata")
            .filter(|value| value.is_object())
            .and_then(|metadata| metadata.get("model_details")),
        payload.get("model_details"),
    ];
    for candidate in nested
        .into_iter()
        .flatten()
        .filter(|value| value.is_object())
    {
        if let Some(name) = non_empty_trimmed(candidate.get("model_name"))
            .or_else(|| non_empty_trimmed(candidate.get("name")))
        {
            return name;
        }
    }
    fallback.to_owned()
}

/// The legacy executor's completion text: the first choice's `text`, else a
/// top-level `content`.
pub(crate) fn completion_text(payload: &Value) -> String {
    let first = payload
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first());
    first
        .and_then(|choice| choice.get("text"))
        .and_then(Value::as_str)
        .or_else(|| payload.get("content").and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned()
}

#[derive(Serialize)]
struct Chunk<'a> {
    id: &'a str,
    object: &'static str,
    created: i64,
    model: &'a str,
    choices: [ChunkChoice<'a>; 1],
}

#[derive(Serialize)]
struct ChunkChoice<'a> {
    index: u32,
    delta: Delta<'a>,
    finish_reason: Option<&'static str>,
}

#[derive(Serialize)]
struct Delta<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<&'a str>,
}

#[derive(Serialize)]
struct Completion<'a> {
    id: &'a str,
    object: &'static str,
    created: i64,
    model: &'a str,
    choices: [CompletionChoice<'a>; 1],
    usage: Usage,
}

#[derive(Serialize)]
struct CompletionChoice<'a> {
    index: u32,
    message: Message<'a>,
    finish_reason: &'static str,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Serialize)]
struct Usage {
    prompt_tokens: usize,
    completion_tokens: usize,
    total_tokens: usize,
}

/// One `data:` event of a chunk carrying `delta`.
fn sse_chunk(
    id: &str,
    model: &str,
    created: i64,
    delta: Delta<'_>,
    finish_reason: Option<&'static str>,
) -> String {
    let chunk = Chunk {
        id,
        object: "chat.completion.chunk",
        created,
        model,
        choices: [ChunkChoice {
            index: 0,
            delta,
            finish_reason,
        }],
    };
    format!(
        "data: {}\n\n",
        serde_json::to_string(&chunk).unwrap_or_default()
    )
}

/// Legacy `buildStreamingResponse` body: the role chunk, the content chunk
/// (when there is text), the stop chunk and `[DONE]`.
pub(crate) fn streaming_body(content: &str, model: &str, id: &str, created: i64) -> String {
    let mut body = sse_chunk(
        id,
        model,
        created,
        Delta {
            role: Some("assistant"),
            content: None,
        },
        None,
    );
    if !content.is_empty() {
        body.push_str(&sse_chunk(
            id,
            model,
            created,
            Delta {
                role: None,
                content: Some(content),
            },
            None,
        ));
    }
    body.push_str(&sse_chunk(
        id,
        model,
        created,
        Delta {
            role: None,
            content: None,
        },
        Some("stop"),
    ));
    body.push_str("data: [DONE]\n\n");
    body
}

/// Legacy `buildJsonCompletion`, with its four-characters-a-token estimate.
pub(crate) fn json_completion(content: &str, model: &str, id: &str, created: i64) -> String {
    let estimated = js_len(content).div_ceil(4).max(1);
    let completion = Completion {
        id,
        object: "chat.completion",
        created,
        model,
        choices: [CompletionChoice {
            index: 0,
            message: Message {
                role: "assistant",
                content,
            },
            finish_reason: "stop",
        }],
        usage: Usage {
            prompt_tokens: estimated,
            completion_tokens: estimated,
            total_tokens: estimated * 2,
        },
    };
    serde_json::to_string(&completion).unwrap_or_default()
}

/// Legacy `GITLAB_DUO_DEFAULT_BASE_URL`: the operator's instance override or
/// gitlab.com.
pub(crate) fn default_base_url() -> String {
    ["GITLAB_DUO_BASE_URL", "GITLAB_BASE_URL"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned())
}

/// Legacy `normalizeGitLabBaseUrl`: the trimmed URL (else the default)
/// without one trailing slash.
pub(crate) fn normalize_base_url(raw: Option<&Value>, default: &str) -> String {
    let raw = raw.and_then(Value::as_str).map(js_trim).unwrap_or_default();
    let root = if raw.is_empty() { default } else { raw };
    root.strip_suffix('/').unwrap_or(root).to_owned()
}

/// Legacy `buildGitLabOAuthEndpoints(...).publicCompletionsUrl`.
pub(crate) fn completions_url(root: &str) -> String {
    format!("{root}{COMPLETIONS_PATH}")
}

/// Legacy `buildGitLabOAuthEndpoints(...).tokenUrl`.
pub(crate) fn token_url(root: &str) -> String {
    format!("{root}{TOKEN_PATH}")
}

/// Whether a URL names a literal loopback address.
pub(crate) fn literal_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

/// An instance base URL the daemon may call: a credential-free HTTPS origin
/// (HTTP for a literal loopback address only) with an optional path, no
/// query or fragment, and no metadata or reserved literal address. The host
/// is resolved and checked again at every call.
pub(crate) fn validate_base_url(root: &str) -> Result<url::Url, &'static str> {
    if root.is_empty()
        || root.len() > MAX_BASE_URL_BYTES
        || root.contains(['?', '#'])
        || root.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid GitLab instance URL");
    }
    let url = url::Url::parse(root).map_err(|_| "invalid GitLab instance URL")?;
    let loopback = literal_loopback(&url);
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("GitLab instance URL must be a credential-free HTTPS origin");
    }
    let host = url.host_str().ok_or("invalid GitLab instance URL")?;
    if matches!(
        host.trim_matches(['[', ']'])
            .to_ascii_lowercase()
            .trim_end_matches('.'),
        "metadata.google.internal" | "metadata.goog"
    ) {
        return Err("metadata endpoints are not allowed");
    }
    let literal = match url.host() {
        Some(url::Host::Ipv4(ip)) => Some(std::net::IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(std::net::IpAddr::V6(ip)),
        _ => None,
    };
    if literal.is_some_and(|ip| !crate::allowed_address(ip, true)) {
        return Err("GitLab instance URL names a forbidden address");
    }
    url::Url::parse(&completions_url(root)).map_err(|_| "invalid GitLab instance URL")?;
    Ok(url)
}

/// Legacy `refreshGitLabDuoToken` client id: the one stored at login, else
/// the operator's GitLab OAuth application.
pub(crate) fn refresh_client_id(session: &Value) -> Option<String> {
    non_empty_trimmed(session.get("clientId")).or_else(|| {
        ["GITLAB_DUO_OAUTH_CLIENT_ID", "GITLAB_OAUTH_CLIENT_ID"]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
    })
}

/// Legacy `refreshGitLabDuoToken` form: `refresh_token` grant with the client
/// id (no PKCE verifier on refresh).
pub(crate) fn refresh_form(refresh_token: &str, client_id: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", refresh_token)
        .append_pair("client_id", client_id)
        .finish()
}

/// Legacy unrecoverable refresh codes (`invalid_grant`, `invalid_request`).
pub(crate) fn terminal_refresh_error(code: &str) -> bool {
    matches!(code, "invalid_grant" | "invalid_request")
}

/// Why a chat request cannot be served natively, before contacting GitLab.
pub(crate) fn refusal(body: &Value) -> Option<&'static str> {
    // Legacy prepareToolMessages emulates tools in the prompt and parses
    // `<tool>` blocks back out; that emulation is not ported.
    if body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty())
    {
        return Some("GitLab Duo tool calling emulation is not supported by the native daemon");
    }
    if build_prompt(body.get("messages")).is_empty() {
        return Some("GitLab Duo requires at least one user message");
    }
    None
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

/// Legacy `GitlabExecutor.execute` after a successful completion: the
/// completion text answered as OpenAI chunks or one `chat.completion`.
/// An unreadable answer is a 502.
pub(crate) async fn translate_response(
    response: reqwest::Response,
    fallback_model: &str,
    stream: bool,
    timeout: std::time::Duration,
) -> reqwest::Response {
    use futures_util::StreamExt;
    let read = async {
        let mut bytes = Vec::new();
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|_| ())?;
            if bytes.len().saturating_add(chunk.len()) > MAX_ANSWER_BYTES {
                return Err(());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    };
    let payload = match tokio::time::timeout(timeout, read).await {
        Ok(Ok(bytes)) => serde_json::from_slice::<Value>(&bytes).ok(),
        _ => None,
    };
    let Some(payload) = payload.filter(|payload| !payload.is_null()) else {
        return json_response(
            502,
            serde_json::json!({"error":{"message":"GitLab Duo answered an unreadable completion","type":"api_error"}})
                .to_string(),
        );
    };
    let content = completion_text(&payload);
    let model = response_model(&payload, fallback_model);
    let id = format!(
        "chatcmpl-gitlab-{}",
        crate::request_uuid_v4().unwrap_or_default()
    );
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or_default()
        });
    if !stream {
        return json_response(200, json_completion(&content, &model, &id, created));
    }
    let mut answer = axum::http::Response::new(reqwest::Body::from(streaming_body(
        &content, &model, &id, created,
    )));
    let headers = answer.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    reqwest::Response::from(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("gitlab_duo_oracle.json")).unwrap()
    }

    #[test]
    fn prompts_match_the_legacy_flattening() {
        let oracle = oracle();
        for case in oracle["prompts"].as_array().unwrap() {
            assert_eq!(
                build_prompt(Some(&case["messages"])),
                case["prompt"].as_str().unwrap(),
                "{}",
                case["messages"]
            );
        }
    }

    #[test]
    fn request_bodies_match_the_legacy_transform() {
        let oracle = oracle();
        for case in oracle["requests"].as_array().unwrap() {
            let body = serde_json::json!({"messages": case["messages"]});
            assert_eq!(
                request_body(&body, &case["providerSpecificData"]),
                case["body"],
                "{}",
                case["providerSpecificData"]
            );
        }
    }

    #[test]
    fn answer_models_match_the_legacy_resolution() {
        let oracle = oracle();
        for case in oracle["models"].as_array().unwrap() {
            assert_eq!(
                response_model(&case["payload"], case["fallback"].as_str().unwrap()),
                case["model"].as_str().unwrap(),
                "{}",
                case["payload"]
            );
        }
    }

    #[test]
    fn instance_endpoints_match_the_legacy_normalization() {
        let oracle = oracle();
        for case in oracle["endpoints"].as_array().unwrap() {
            let root = normalize_base_url(Some(&case["baseUrl"]), DEFAULT_BASE_URL);
            assert_eq!(root, case["root"].as_str().unwrap(), "{}", case["baseUrl"]);
            assert_eq!(
                completions_url(&root),
                case["endpoints"]["publicCompletionsUrl"].as_str().unwrap()
            );
            assert_eq!(
                token_url(&root),
                case["endpoints"]["tokenUrl"].as_str().unwrap()
            );
        }
    }

    #[test]
    fn answers_match_the_legacy_builders_byte_for_byte() {
        let oracle = oracle();
        for case in oracle["answers"].as_array().unwrap() {
            let content = case["content"].as_str().unwrap();
            assert_eq!(
                streaming_body(
                    content,
                    "served-model",
                    "chatcmpl-gitlab-fixed",
                    1_767_225_600
                ),
                case["stream"].as_str().unwrap()
            );
            assert_eq!(
                json_completion(
                    content,
                    "served-model",
                    "chatcmpl-gitlab-fixed",
                    1_767_225_600
                ),
                case["json"].as_str().unwrap()
            );
        }
    }

    #[test]
    fn completion_text_prefers_the_first_choice() {
        assert_eq!(
            completion_text(&serde_json::json!({"choices":[{"text":"a"}],"content":"b"})),
            "a"
        );
        assert_eq!(
            completion_text(&serde_json::json!({"choices":[{}],"content":"b"})),
            "b"
        );
        assert_eq!(completion_text(&serde_json::json!({"choices":"x"})), "");
    }

    #[test]
    fn instance_urls_are_credential_free_https_origins() {
        for valid in [
            "https://gitlab.com",
            "https://gitlab.example.com/gitlab/",
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
            "https://10.0.0.5",
        ] {
            assert!(validate_base_url(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "",
            "gitlab.com",
            "http://gitlab.example.com",
            "https://user:pass@gitlab.example.com",
            "https://gitlab.example.com?x=1",
            "https://gitlab.example.com#x",
            "https://metadata.google.internal",
            "https://169.254.169.254",
            "http://10.0.0.5",
            "ftp://gitlab.example.com",
            "https://gitlab.example.com/a b",
        ] {
            assert!(validate_base_url(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn refresh_form_and_terminal_codes_follow_the_legacy_grant() {
        assert_eq!(
            refresh_form("r&t", "client"),
            "grant_type=refresh_token&refresh_token=r%26t&client_id=client"
        );
        assert!(terminal_refresh_error("invalid_grant"));
        assert!(terminal_refresh_error("invalid_request"));
        assert!(!terminal_refresh_error("invalid_client"));
        assert_eq!(
            refresh_client_id(&serde_json::json!({"clientId":" stored "})).as_deref(),
            Some("stored")
        );
    }

    #[test]
    fn tools_and_empty_prompts_are_refused() {
        assert!(refusal(&serde_json::json!({"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function"}]})).is_some());
        assert!(
            refusal(&serde_json::json!({"messages":[{"role":"assistant","content":"only"}]}))
                .is_some()
        );
        assert!(refusal(
            &serde_json::json!({"messages":[{"role":"user","content":"hi"}],"tools":[]})
        )
        .is_none());
    }
}
