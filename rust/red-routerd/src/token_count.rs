//! Token counting routes: legacy `/v1/messages/count_tokens` (a provider-side
//! count for an Anthropic Messages account, falling back to the local
//! estimate of `buildEstimatedCountResponse`) and `/v1/responses/input_tokens`
//! (the local Responses count, never sent upstream). The local counts use the
//! legacy `countTextTokens` encodings (`codex_tokens`).

use crate::codex_tokens::{self, Encoding};
use crate::{ProviderAuthScheme, ProviderProtocol, ProxyState};
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{Map, Value};
use std::time::Duration;

/// The provider count deadline.
const PROVIDER_COUNT_TIMEOUT: Duration = Duration::from_secs(60);
/// A provider count answer is a small JSON object.
const PROVIDER_COUNT_MAX_BYTES: usize = 64 * 1024;
/// Legacy `PER_ITEM_OVERHEAD_TOKENS`.
const PER_ITEM_OVERHEAD_TOKENS: i64 = 4;
/// Legacy `BASE_REQUEST_OVERHEAD_TOKENS`.
const BASE_REQUEST_OVERHEAD_TOKENS: i64 = 10;
/// Legacy `SAFETY_MARGIN`.
const SAFETY_MARGIN: f64 = 1.05;
/// Legacy `INPUT_USAGE_BYTE_MULTIPLIER` and `INPUT_USAGE_FIXED_ALLOWANCE`.
const INPUT_USAGE_BYTE_MULTIPLIER: f64 = 2.0;
const INPUT_USAGE_FIXED_ALLOWANCE: f64 = 8192.0;
/// Legacy `REMOTE_CONTEXT_REFERENCE_KEYS`.
const REMOTE_CONTEXT_REFERENCE_KEYS: [&str; 18] = [
    "previous_response_id",
    "previousResponseId",
    "conversation_id",
    "conversationId",
    "thread_id",
    "threadId",
    "parent_message_id",
    "parentMessageId",
    "cached_content",
    "cachedContent",
    "file_id",
    "fileId",
    "image_url",
    "imageUrl",
    "audio_url",
    "audioUrl",
    "video_url",
    "videoUrl",
];

/// The type name Zod reports as `received`.
fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn issue(field: &str, message: impl Into<String>) -> Value {
    serde_json::json!({"field": field, "message": message.into()})
}

/// One `countTokensMessageSchema` content: the trimmed string, or the block
/// array, or the Zod message of its failure.
fn count_tokens_content(content: Option<&Value>) -> Result<Value, &'static str> {
    match content {
        Some(Value::String(text)) => {
            let trimmed = crate::audio_speech::js_trim(text);
            if trimmed.is_empty() {
                Err("Field is required")
            } else {
                Ok(Value::String(trimmed.to_owned()))
            }
        }
        Some(Value::Array(blocks)) if blocks.is_empty() => {
            Err("messages[].content must contain at least one item")
        }
        Some(Value::Array(blocks)) => {
            let valid = blocks.iter().all(|block| {
                block.as_object().is_some_and(|block| {
                    block.get("type").is_none_or(Value::is_string)
                        && block.get("text").is_none_or(Value::is_string)
                })
            });
            if valid {
                Ok(Value::Array(blocks.clone()))
            } else {
                Err("Invalid input")
            }
        }
        _ => Err("Invalid input"),
    }
}

/// Legacy `validateBody(v1CountTokensSchema, body)`: the parsed body (message
/// string contents trimmed) or the `details` of the `Invalid request` error.
pub(crate) fn validate_count_tokens(body: &Value) -> Result<Value, Vec<Value>> {
    let Some(object) = body.as_object() else {
        return Err(vec![issue(
            "",
            format!(
                "Invalid input: expected object, received {}",
                received(Some(body))
            ),
        )]);
    };
    let messages = match object.get("messages") {
        Some(Value::Array(messages)) if messages.is_empty() => {
            return Err(vec![issue(
                "messages",
                "messages must contain at least one item",
            )])
        }
        Some(Value::Array(messages)) => messages,
        other => {
            return Err(vec![issue(
                "messages",
                format!(
                    "Invalid input: expected array, received {}",
                    received(other)
                ),
            )])
        }
    };
    let mut issues = Vec::new();
    let mut parsed = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        let Some(message) = message.as_object() else {
            issues.push(issue(
                &format!("messages.{index}"),
                format!(
                    "Invalid input: expected object, received {}",
                    received(Some(message))
                ),
            ));
            continue;
        };
        match count_tokens_content(message.get("content")) {
            Ok(content) => {
                let mut message = message.clone();
                message.insert("content".to_owned(), content);
                parsed.push(Value::Object(message));
            }
            Err(text) => issues.push(issue(&format!("messages.{index}.content"), text)),
        }
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    let mut data = object.clone();
    data.insert("messages".to_owned(), Value::Array(parsed));
    Ok(Value::Object(data))
}

/// Legacy `validateBody(v1ResponsesInputTokensSchema, body)` with
/// `formatValidationMessage`: the first failing field, in schema order.
pub(crate) fn validate_input_tokens(record: &Map<String, Value>) -> Result<(), String> {
    for key in ["model", "instructions"] {
        match record.get(key) {
            None | Some(Value::String(_)) => {}
            other => {
                return Err(format!(
                    "{key}: Invalid input: expected string, received {}",
                    received(other)
                ))
            }
        }
    }
    if !matches!(
        record.get("input"),
        None | Some(Value::String(_)) | Some(Value::Array(_))
    ) {
        return Err("input: Invalid input".to_owned());
    }
    match record.get("tools") {
        None | Some(Value::Array(_)) => Ok(()),
        other => Err(format!(
            "tools: Invalid input: expected array, received {}",
            received(other)
        )),
    }
}

/// Legacy `safeStringify` / `stringify`: a string as is, anything else as
/// `JSON.stringify`.
fn stringify(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => codex_tokens::js_stringify(other),
    }
}

/// Legacy `estimateContentBlockTokens`.
fn estimate_block(part: &Value, count: &dyn Fn(&str) -> i64) -> i64 {
    let Some(part) = part.as_object() else {
        return 0;
    };
    let text = |key: &str| part.get(key).and_then(Value::as_str).map_or(0, count);
    match part.get("type").and_then(Value::as_str) {
        Some("text") => text("text"),
        Some("tool_use") => {
            text("name")
                + part
                    .get("input")
                    .map_or(0, |input| count(&stringify(input)))
        }
        Some("tool_result") => match part.get("content") {
            Some(Value::String(content)) => count(content),
            Some(Value::Array(blocks)) => blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .map(count)
                .sum(),
            _ => 0,
        },
        Some("thinking") => text("thinking"),
        _ => 0,
    }
}

/// Legacy `buildEstimatedCountResponse` over the validated body.
pub(crate) fn estimate_messages(body: &Value, count: &dyn Fn(&str) -> i64) -> i64 {
    let mut tokens = 0;
    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match message.get("content") {
            Some(Value::String(content)) => tokens += count(content),
            Some(Value::Array(parts)) => {
                tokens += parts
                    .iter()
                    .map(|part| estimate_block(part, count))
                    .sum::<i64>()
            }
            _ => {}
        }
    }
    match body.get("system") {
        Some(Value::String(system)) => tokens += count(system),
        Some(Value::Array(blocks)) => {
            tokens += blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .map(count)
                .sum::<i64>()
        }
        _ => {}
    }
    tokens
}

/// Legacy `countContentPart`.
fn count_content_part(part: &Value, count: &dyn Fn(&str) -> i64) -> i64 {
    let record = match part {
        Value::String(text) => return count(text),
        Value::Object(record) => record,
        _ => return 0,
    };
    let field = |key: &str| record.get(key).map(stringify).unwrap_or_default();
    match record.get("type").and_then(Value::as_str).unwrap_or("") {
        "input_text" | "output_text" | "summary_text" | "text" => count(&field("text")),
        "refusal" => count(&field("refusal")),
        "input_image" | "input_file" | "computer_screenshot" => 0,
        _ => count(&stringify(part)),
    }
}

/// Legacy `countInputItem`.
fn count_input_item(item: &Value, count: &dyn Fn(&str) -> i64) -> i64 {
    let record = match item {
        Value::String(text) => return count(text),
        Value::Object(record) => record,
        _ => return 0,
    };
    let mut tokens = PER_ITEM_OVERHEAD_TOKENS;
    if let Some(role) = record.get("role").and_then(Value::as_str) {
        tokens += count(role);
    }
    match record.get("content") {
        Some(Value::String(content)) => tokens += count(content),
        Some(Value::Array(parts)) => {
            tokens += parts
                .iter()
                .map(|part| count_content_part(part, count))
                .sum::<i64>()
        }
        _ => {}
    }
    for key in ["name", "arguments", "output", "call_id", "text", "summary"] {
        if let Some(value) = record.get(key).filter(|value| !value.is_null()) {
            tokens += count(&stringify(value));
        }
    }
    tokens
}

/// The `/v1/responses/input_tokens` count of a validated body: the item,
/// tool and option tokens with the legacy envelope overhead or tool margin.
pub(crate) fn count_responses_input(
    record: &Map<String, Value>,
    count: &dyn Fn(&str) -> i64,
) -> i64 {
    let mut tokens = 0;
    if let Some(instructions) = record.get("instructions").and_then(Value::as_str) {
        tokens += count(instructions);
    }
    match record.get("input") {
        Some(Value::String(input)) => tokens += count(input),
        Some(Value::Array(items)) => {
            tokens += items
                .iter()
                .map(|item| count_input_item(item, count))
                .sum::<i64>()
        }
        _ => {}
    }
    let tools = record.get("tools").and_then(Value::as_array);
    let has_tools = tools.is_some_and(|tools| !tools.is_empty());
    tokens += tools
        .into_iter()
        .flatten()
        .map(|tool| PER_ITEM_OVERHEAD_TOKENS + count(&stringify(tool)))
        .sum::<i64>();
    if let Some(choice) = record
        .get("tool_choice")
        .filter(|choice| !choice.is_string())
    {
        tokens += count(&stringify(choice));
    }
    for key in ["text", "reasoning"] {
        if let Some(value) = record.get(key) {
            tokens += count(&stringify(value));
        }
    }
    if tokens == 0 {
        0
    } else if has_tools {
        (tokens as f64 * SAFETY_MARGIN).ceil() as i64
    } else {
        tokens + BASE_REQUEST_OVERHEAD_TOKENS
    }
}

/// Legacy `hasValue`.
fn has_value(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !crate::audio_speech::js_trim(text).is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(object) => !object.is_empty(),
        _ => true,
    }
}

/// Legacy `hasRemoteContextReference`.
fn has_remote_context_reference(value: &Value, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    match value {
        Value::Array(items) => items
            .iter()
            .any(|item| has_remote_context_reference(item, depth + 1)),
        Value::Object(object) => object.iter().any(|(key, nested)| {
            (REMOTE_CONTEXT_REFERENCE_KEYS.contains(&key.as_str()) && has_value(nested))
                || has_remote_context_reference(nested, depth + 1)
        }),
        _ => false,
    }
}

/// Legacy `isInputTokenCountPlausible`: a provider count no larger than twice
/// the request's JSON bytes plus a fixed allowance, unless the request refers
/// to remote context the bytes do not show.
pub(crate) fn plausible_input_tokens(tokens: f64, body: &Value) -> bool {
    if !tokens.is_finite() || tokens < 0.0 {
        return false;
    }
    if !(body.is_object() || body.is_array()) || has_remote_context_reference(body, 0) {
        return true;
    }
    let bytes = codex_tokens::js_stringify(body).len() as f64;
    tokens <= bytes * INPUT_USAGE_BYTE_MULTIPLIER + INPUT_USAGE_FIXED_ALLOWANCE
}

/// Legacy `countTextTokens` with the encoding of a tokenizer context.
fn counter(provider: Option<&str>, model: Option<&str>) -> impl Fn(&str) -> i64 {
    let mut context = Map::new();
    for (key, value) in [("provider", provider), ("model", model)] {
        if let Some(value) = value {
            context.insert(key.to_owned(), Value::String(value.to_owned()));
        }
    }
    let encoding = Encoding::for_context(codex_tokens::codex_context(&context));
    move |text: &str| codex_tokens::count_text_tokens_in(text, encoding)
}

/// The key the route runs as, after the legacy client API authentication
/// (`clientApiPolicy`): its policy snapshot, or none for a product key.
enum Caller {
    Key(std::sync::Arc<crate::policy::ClientPolicies>),
    Product,
}

async fn authenticate(state: &ProxyState, headers: &HeaderMap) -> Result<Caller, Box<Response>> {
    if state.product_client_keys {
        return crate::authenticate_product_request(state, headers, ProviderProtocol::Anthropic)
            .await
            .map(|_| Caller::Product);
    }
    let control_clients = match &state.control_plane {
        Some(control) => control.client_policies().await.map_err(|_| {
            Box::new(crate::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Client key policy unavailable",
            ))
        })?,
        None => None,
    };
    let clients = control_clients.unwrap_or_else(|| state.clients.clone());
    if clients
        .authenticate(headers, ProviderProtocol::Anthropic)
        .is_none()
    {
        return Err(Box::new(crate::error(
            StatusCode::UNAUTHORIZED,
            "Invalid API key",
        )));
    }
    Ok(Caller::Key(clients))
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

/// Legacy `POST /v1/messages/count_tokens`.
pub(crate) async fn messages_count_tokens(
    State(state): State<ProxyState>,
    request: Request,
) -> Response {
    let caller = match authenticate(&state, request.headers()).await {
        Ok(caller) => caller,
        Err(refusal) => return *refusal,
    };
    let Some((parts, bytes)) = crate::read_route_body(&state, request).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Ok(raw) = serde_json::from_slice::<Value>(&bytes) else {
        return json_response(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "Invalid JSON body"}),
        );
    };
    let body = match validate_count_tokens(&raw) {
        Ok(body) => body,
        Err(details) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                serde_json::json!({"error": {"message": "Invalid request", "details": details}}),
            )
        }
    };
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Caller::Key(clients) = &caller {
        if let Some(policy) = clients
            .authenticate(&parts.headers, ProviderProtocol::Anthropic)
            .filter(|_| !model.is_empty())
        {
            if let Some(counted) = provider_count(&state, policy, &body, &model).await {
                return Json(counted).into_response();
            }
        }
    }
    let count = counter(None, (!model.is_empty()).then_some(model.as_str()));
    Json(serde_json::json!({
        "input_tokens": estimate_messages(&body, &count),
        "source": "local",
    }))
    .into_response()
}

/// The legacy provider-side count (`BaseExecutor.countTokens`) for a model
/// the key may route: the first usable Anthropic Messages account of the
/// model's route (a combo, else the direct provider route) answers at its `/messages/count_tokens`, through the
/// registry proxy the account resolves to. Any failure, an implausible count
/// or a route without such an account yields none (the local estimate).
async fn provider_count(
    state: &ProxyState,
    policy: &crate::policy::ClientPolicy,
    body: &Value,
    model: &str,
) -> Option<Value> {
    if !policy.target_allowed(model) && !policy.combo_allowed(model) {
        return None;
    }
    let control_routes = match &state.control_plane {
        Some(control) => control.routes().await.ok()?,
        None => None,
    };
    let named = control_routes
        .as_ref()
        .and_then(|routes| routes.get(model).cloned())
        .or_else(|| state.routes.get(model).cloned())
        .filter(|route| policy.tenant_allowed(&route.tenant_id));
    // Legacy getModelInfo: a `provider/model` or bare model name no combo
    // claims resolves to its provider's accounts.
    let route = match (named, &state.control_plane) {
        (Some(route), _) => route,
        (None, Some(control)) => {
            let tenant = policy
                .identity()
                .map_or("red", |identity| identity.tenant_id.as_ref());
            control
                .direct_provider_route(tenant, model, ProviderProtocol::Anthropic, policy, false)
                .await
                .ok()??
        }
        (None, None) => return None,
    };
    let now = crate::unix_time_ms() / 1_000;
    let target = route.targets.iter().find(|target| {
        matches!(
            target.protocol,
            ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic
        ) && target.upstream.path().ends_with("/messages")
            && target.product_connection.is_none()
            && !matches!(target.auth_scheme, ProviderAuthScheme::Auto)
            && (target.credential_expires_at_unix <= 0 || now < target.credential_expires_at_unix)
            && policy.provider_allowed(target.provider_id.as_deref())
    })?;
    let client = match (&state.control_plane, target.provider_id.as_deref()) {
        (Some(control), Some(account)) => {
            match control
                .account_proxy(account, target.provider_name.as_deref())
                .await
            {
                crate::control_plane::proxy_registry::AccountProxy::Direct => target.client.clone(),
                crate::control_plane::proxy_registry::AccountProxy::Via(proxied, _) => {
                    proxied.client
                }
                // Legacy safeResolveProxy fails closed; the route falls back
                // to the estimate.
                crate::control_plane::proxy_registry::AccountProxy::Blocked => return None,
            }
        }
        _ => target.client.clone(),
    };
    let mut url = target.upstream.clone();
    let path = format!("{}/count_tokens", url.path());
    url.set_path(&path);
    let mut payload = body.as_object()?.clone();
    payload.insert("model".to_owned(), Value::String(target.model.clone()));
    let mut request = client
        .post(url)
        .timeout(PROVIDER_COUNT_TIMEOUT)
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(&payload).ok()?);
    request = match target.auth_scheme {
        ProviderAuthScheme::Bearer => {
            request.header(header::AUTHORIZATION, target.provider_key.clone())
        }
        ProviderAuthScheme::XApiKey => request.header("x-api-key", target.provider_key.clone()),
        ProviderAuthScheme::XGoogApiKey => {
            request.header("x-goog-api-key", target.provider_key.clone())
        }
        // Legacy Vertex Express: the key travels as the `key` query parameter.
        ProviderAuthScheme::QueryKey => {
            request.query(&[("key", target.provider_key.to_str().unwrap_or_default())])
        }
        ProviderAuthScheme::None | ProviderAuthScheme::Auto => request,
    };
    request = match &target.claude_identity {
        Some(identity) => request
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", crate::CLAUDE_OAUTH_BETA)
            .header("anthropic-dangerous-direct-browser-access", "true")
            .header("x-app", "cli")
            .header(header::USER_AGENT, crate::CLAUDE_CLI_USER_AGENT)
            .header("x-claude-code-session-id", identity.session_id.as_ref()),
        None => request.header("anthropic-version", "2023-06-01"),
    };
    let response = request
        .headers(target.custom_headers.clone())
        .send()
        .await
        .ok()?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|length| length > PROVIDER_COUNT_MAX_BYTES as u64)
    {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    if bytes.len() > PROVIDER_COUNT_MAX_BYTES {
        return None;
    }
    let parsed: Value = if bytes.is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_slice(&bytes).ok()?
    };
    // Legacy `Number(parsed.input_tokens)`.
    let tokens = match parsed.get("input_tokens")? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => crate::audio_speech::js_trim(text).parse::<f64>().ok()?,
        _ => return None,
    };
    if !plausible_input_tokens(tokens, body) {
        return None;
    }
    let input_tokens = if tokens.fract() == 0.0 && tokens <= i64::MAX as f64 {
        Value::from(tokens as i64)
    } else {
        Value::from(tokens)
    };
    Some(serde_json::json!({
        "input_tokens": input_tokens,
        "model": target.model,
        "provider": target.provider_name.as_deref().unwrap_or("anthropic"),
        "source": "provider",
    }))
}

fn invalid_request(message: &str) -> Response {
    json_response(
        StatusCode::BAD_REQUEST,
        serde_json::json!({"error": {"message": message, "type": "invalid_request_error"}}),
    )
}

/// Legacy `POST /v1/responses/input_tokens`: counted locally so the preflight
/// never reaches the upstream, behind the key's endpoint and model policy.
pub(crate) async fn responses_input_tokens(
    State(state): State<ProxyState>,
    request: Request,
) -> Response {
    let caller = match authenticate(&state, request.headers()).await {
        Ok(caller) => caller,
        Err(refusal) => return *refusal,
    };
    let Some((parts, bytes)) = crate::read_route_body(&state, request).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Ok(raw) = serde_json::from_slice::<Value>(&bytes) else {
        return invalid_request("Invalid JSON body");
    };
    let Some(record) = raw.as_object() else {
        return invalid_request("Request body must be a JSON object");
    };
    if let Err(message) = validate_input_tokens(record) {
        return invalid_request(&message);
    }
    // Legacy enforceApiKeyPolicy(request, model): the key's endpoint
    // category (`chat` covers `/v1/responses`) and model allowlist.
    if let Caller::Key(clients) = &caller {
        let Some(policy) = clients.authenticate(&parts.headers, ProviderProtocol::OpenAiResponses)
        else {
            return crate::error(StatusCode::UNAUTHORIZED, "Invalid API key");
        };
        if !policy.endpoint_allowed("chat") {
            return crate::error(StatusCode::FORBIDDEN, "Endpoint category is not allowed");
        }
        let model = record.get("model").and_then(Value::as_str).unwrap_or("");
        if !model.is_empty() && !policy.target_allowed(model) && !policy.combo_allowed(model) {
            return crate::error(StatusCode::FORBIDDEN, "Model is not allowed");
        }
    }
    let count = counter(
        record.get("provider").and_then(Value::as_str),
        record.get("model").and_then(Value::as_str),
    );
    Json(serde_json::json!({
        "object": "response.input_tokens",
        "input_tokens": count_responses_input(record, &count),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16_length(text: &str) -> i64 {
        text.encode_utf16().count() as i64
    }

    #[test]
    fn local_counts_match_the_legacy_routes() {
        let oracle: Value =
            serde_json::from_str(include_str!("token_count_oracle.json")).expect("oracle");
        for case in oracle["count_tokens"].as_array().expect("cases") {
            let result = validate_count_tokens(&case["body"]);
            match case.get("error") {
                Some(error) => assert_eq!(
                    result.expect_err("refused"),
                    error["details"].as_array().cloned().unwrap_or_default(),
                    "{}",
                    case["body"]
                ),
                None => {
                    let data = result.expect("valid");
                    assert_eq!(data, case["data"], "{}", case["body"]);
                    assert_eq!(
                        estimate_messages(&data, &utf16_length),
                        case["estimate"].as_i64().expect("estimate"),
                        "{}",
                        case["body"]
                    );
                }
            }
        }
        for case in oracle["input_tokens"].as_array().expect("cases") {
            // The route answers a non-object body before the schema runs.
            let Some(record) = case["body"].as_object() else {
                continue;
            };
            match case.get("message") {
                Some(message) => assert_eq!(
                    validate_input_tokens(record).expect_err("refused"),
                    message.as_str().expect("message"),
                ),
                None => {
                    validate_input_tokens(record).expect("valid");
                    assert_eq!(
                        count_responses_input(record, &utf16_length),
                        case["count"].as_i64().expect("count"),
                        "{}",
                        case["body"]
                    );
                }
            }
        }
        for case in oracle["plausible"].as_array().expect("cases") {
            assert_eq!(
                plausible_input_tokens(case["tokens"].as_f64().expect("tokens"), &case["body"]),
                case["plausible"].as_bool().expect("plausible"),
                "{case}"
            );
        }
    }

    #[test]
    fn counts_use_the_context_encoding() {
        let text = "Hello there, how are you doing today?";
        assert_eq!(
            counter(None, Some("claude-sonnet-4"))(text),
            codex_tokens::count_text_tokens_in(text, Encoding::Cl100k)
        );
        assert_eq!(
            counter(Some("cx"), None)(text),
            codex_tokens::count_text_tokens(text)
        );
        // js-tiktoken refuses special tokens; the legacy falls back to a quarter.
        assert_eq!(
            codex_tokens::count_text_tokens_in("a<|fim_prefix|>b", Encoding::Cl100k),
            4
        );
        assert!(codex_tokens::count_text_tokens_in(text, Encoding::Cl100k) > 0);
    }
}
