//! Provider-scoped inference routes and the Ollama chat alias: legacy
//! `/v1/providers/{provider}/chat/completions` and `/embeddings` (the model
//! prefixed with, or checked against, the provider before the ordinary
//! routes run) and `/v1/api/chat` (`handleChat` with its event stream turned
//! into Ollama JSON lines by `transformToOllama`), and
//! `/v1/providers/{provider}/models` (one provider's catalog rows).

use crate::{ProviderProtocol, ProxyState};
use axum::{
    body::{Body, Bytes},
    extract::{Path, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::Response,
};
use futures_util::StreamExt;
use serde_json::Value;

/// Legacy `getRegistryEntry(provider)`: the registry id and alias of a
/// provider id or alias.
fn registry_entry(provider: &str) -> Option<(&str, &str)> {
    crate::model_permissions::legacy_provider_spellings(provider)
        .map(|[id, alias]| (id.as_str(), alias.as_str()))
}

/// Why a provider-scoped body is refused before the ordinary route runs.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ScopeRefusal(pub(crate) String);

/// Legacy provider-scoped chat body: a `provider/model` must name this
/// provider (by id, alias or the spelling in the path) and a bare model
/// takes the provider alias as its prefix.
pub(crate) fn scope_chat_body(
    raw_provider: &str,
    id: &str,
    alias: &str,
    body: &mut Value,
) -> Result<(), ScopeRefusal> {
    let Some(object) = body.as_object_mut() else {
        return Err(ScopeRefusal(
            "Request body must be a JSON object".to_owned(),
        ));
    };
    let model = match object.get("model") {
        None => return Ok(()),
        Some(Value::String(model)) => model.clone(),
        Some(_) => return Err(ScopeRefusal("model must be a string".to_owned())),
    };
    if model.is_empty() {
        return Ok(());
    }
    let parts: Vec<&str> = model.split('/').collect();
    if parts.len() >= 2 {
        let prefix = parts[0];
        if prefix != alias && prefix != raw_provider && prefix != id {
            return Err(ScopeRefusal(format!(
                "Model \"{model}\" does not belong to provider \"{raw_provider}\". Expected prefix: {alias}/"
            )));
        }
    } else {
        object.insert(
            "model".to_owned(),
            Value::String(format!("{alias}/{model}")),
        );
    }
    Ok(())
}

/// Legacy provider-scoped embeddings body: a bare model takes the provider
/// alias as its prefix, and the prefix must name this provider.
pub(crate) fn scope_embeddings_body(
    raw_provider: &str,
    id: &str,
    alias: &str,
    body: &mut Value,
) -> Result<(), ScopeRefusal> {
    let Some(object) = body.as_object_mut() else {
        return Err(ScopeRefusal("Invalid request".to_owned()));
    };
    let Some(model) = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
    else {
        return Ok(());
    };
    let model = if model.contains('/') {
        model
    } else {
        let prefixed = format!("{alias}/{model}");
        object.insert("model".to_owned(), Value::String(prefixed.clone()));
        prefixed
    };
    let prefix = model.split('/').next().unwrap_or_default();
    if prefix != alias && prefix != raw_provider && prefix != id {
        return Err(ScopeRefusal(format!(
            "Model \"{model}\" does not belong to provider \"{raw_provider}\""
        )));
    }
    Ok(())
}

async fn provider_scoped(
    state: ProxyState,
    raw_provider: String,
    request: Request,
    protocol: ProviderProtocol,
) -> Response {
    if let Some(refusal) = crate::authenticate_before_body(&state, &request, protocol).await {
        return refusal;
    }
    let Some((id, alias)) = registry_entry(&raw_provider) else {
        return crate::legacy_error_response(
            StatusCode::BAD_REQUEST,
            &format!("Unknown provider: {raw_provider}"),
        );
    };
    let Some((parts, bytes)) = crate::read_route_body(&state, request).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Ok(mut body) = serde_json::from_slice::<Value>(&bytes) else {
        return crate::legacy_error_response(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let scoped = if protocol == ProviderProtocol::OpenAiEmbeddings {
        scope_embeddings_body(&raw_provider, id, alias, &mut body)
    } else {
        scope_chat_body(&raw_provider, id, alias, &mut body)
    };
    if let Err(ScopeRefusal(message)) = scoped {
        return crate::legacy_error_response(StatusCode::BAD_REQUEST, &message);
    }
    let Ok(json) = serde_json::to_vec(&body) else {
        return crate::legacy_error_response(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let mut parts = parts;
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    parts.headers.remove(header::CONTENT_LENGTH);
    let request = Request::from_parts(parts, Body::from(json));
    if protocol == ProviderProtocol::OpenAiEmbeddings {
        crate::embeddings(State(state), request).await
    } else {
        crate::chat(State(state), request).await
    }
}

/// Legacy `POST /v1/providers/{provider}/chat/completions`.
pub(crate) async fn provider_chat(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    request: Request,
) -> Response {
    provider_scoped(state, provider, request, ProviderProtocol::OpenAi).await
}

/// Legacy `POST /v1/providers/{provider}/embeddings`.
pub(crate) async fn provider_embeddings(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    request: Request,
) -> Response {
    provider_scoped(state, provider, request, ProviderProtocol::OpenAiEmbeddings).await
}

/// Legacy `SERVICE_BACKEND_PLUGIN_IDS`: their listing reads the
/// `serviceModels` namespace, which cutover refuses when populated, so a
/// native store always lists them empty.
const SERVICE_BACKEND_PLUGIN_IDS: [&str; 2] = ["9router", "cliproxyapi"];

/// Legacy `isCompatibleProviderConnectionId`: the generated
/// openai-compatible / anthropic-compatible connection id shapes.
pub(crate) fn is_compatible_provider_connection_id(provider: &str) -> bool {
    // `cc-` is itself in `[0-9a-f-]`, so the anthropic shapes share one prefix.
    let lower = provider.to_ascii_lowercase();
    [
        "openai-compatible-chat-",
        "openai-compatible-responses-",
        "anthropic-compatible-",
    ]
    .iter()
    .filter_map(|prefix| lower.strip_prefix(prefix))
    .any(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    })
}

/// The ids and prefix a provider-scoped listing accepts as owners.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ListingScope {
    pub(crate) id: String,
    pub(crate) alias: String,
    pub(crate) compatible_prefix: Option<String>,
}

/// Legacy `toUnprefixedModelId`: the `root` when set, else the id without
/// the provider alias, id or compatible prefix.
fn unprefixed_model_id(scope: &ListingScope, model: &serde_json::Map<String, Value>) -> String {
    if let Some(root) = model
        .get("root")
        .and_then(Value::as_str)
        .filter(|root| !root.trim().is_empty())
    {
        return root.to_owned();
    }
    let id = model.get("id").and_then(Value::as_str).unwrap_or_default();
    for prefix in [
        Some(&scope.alias),
        Some(&scope.id),
        scope.compatible_prefix.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(rest) = id
            .strip_prefix(prefix.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
        {
            return rest.to_owned();
        }
    }
    id.to_owned()
}

/// Legacy provider listing over the unified catalog payload: the rows the
/// provider owns, unprefixed, first spelling wins, `parent` nulled.
pub(crate) fn scope_model_listing(scope: &ListingScope, payload: &Value) -> Option<Value> {
    let data = payload.get("data")?.as_array()?;
    let mut seen = std::collections::HashSet::new();
    let mut listed = Vec::new();
    for model in data {
        let Some(object) = model.as_object() else {
            continue;
        };
        let Some(owner) = object.get("owned_by").and_then(Value::as_str) else {
            continue;
        };
        if owner != scope.id
            && owner != scope.alias
            && scope.compatible_prefix.as_deref() != Some(owner)
        {
            continue;
        }
        let id = unprefixed_model_id(scope, object);
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let mut row = object.clone();
        row.insert("id".to_owned(), Value::String(id));
        row.insert("parent".to_owned(), Value::Null);
        listed.push(Value::Object(row));
    }
    let object = payload
        .get("object")
        .filter(|object| truthy(object))
        .cloned()
        .unwrap_or_else(|| Value::String("list".to_owned()));
    Some(serde_json::json!({ "object": object, "data": listed }))
}

fn invalid_provider(raw_provider: &str) -> Response {
    let body = serde_json::json!({
        "error": {
            "message": format!("Unknown provider: {raw_provider}"),
            "type": "invalid_request_error",
            "code": "invalid_provider"
        }
    });
    json_response(StatusCode::BAD_REQUEST, &body)
}

fn json_response(status: StatusCode, body: &Value) -> Response {
    let mut response = Response::new(Body::from(body.to_string()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// Legacy `OPTIONS /v1/providers/{provider}/models`.
pub(crate) async fn provider_models_options() -> Response {
    let mut response = Response::new(Body::empty());
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("*"),
    );
    response
}

/// Legacy `GET /v1/providers/{provider}/models`: one provider's rows of the
/// unified catalog with unprefixed ids.
pub(crate) async fn provider_models(
    State(state): State<ProxyState>,
    Path(raw_provider): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if SERVICE_BACKEND_PLUGIN_IDS.contains(&raw_provider.as_str()) {
        return json_response(
            StatusCode::OK,
            &serde_json::json!({ "object": "list", "data": [] }),
        );
    }
    let scope = if let Some((id, alias)) = registry_entry(&raw_provider) {
        ListingScope {
            id: id.to_owned(),
            alias: alias.to_owned(),
            compatible_prefix: None,
        }
    } else if is_compatible_provider_connection_id(&raw_provider) {
        let prefix = match &state.control_plane {
            Some(control) => control.provider_node_prefix(&raw_provider).await,
            None => None,
        };
        ListingScope {
            id: raw_provider.clone(),
            alias: raw_provider.clone(),
            compatible_prefix: prefix
                .map(|prefix| prefix.trim().to_owned())
                .filter(|prefix| !prefix.is_empty()),
        }
    } else {
        return invalid_provider(&raw_provider);
    };
    let response = crate::models(State(state), uri, headers).await;
    if !response.status().is_success() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return crate::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Model catalog unavailable",
        );
    };
    let scoped = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|payload| scope_model_listing(&scope, &payload));
    let Some(scoped) = scoped else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    // The catalog's length and encoding do not describe the smaller body.
    for name in [
        header::CONTENT_LENGTH,
        header::CONTENT_ENCODING,
        header::TRANSFER_ENCODING,
    ] {
        parts.headers.remove(name);
    }
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Response::from_parts(parts, Body::from(scoped.to_string()))
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `String(value)` for the scalar keys and ids the stream carries.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => {
            crate::response_cache::js_number(number.as_f64().unwrap_or_default())
        }
        Value::Bool(value) => value.to_string(),
        Value::Null => "null".to_owned(),
        Value::Array(_) | Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// Whether a key is a canonical array index, which JavaScript objects
/// enumerate first, in ascending order.
fn array_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index.to_string() == key && index != u32::MAX).then_some(index)
}

struct PendingCall {
    id: Option<String>,
    name: String,
    arguments: String,
}

/// Legacy `transformToOllama` over the bytes of an OpenAI event stream.
pub(crate) struct OllamaStream {
    model: String,
    buffer: Vec<u8>,
    pending: Vec<(String, PendingCall)>,
    completed: Vec<PendingCall>,
}

impl OllamaStream {
    pub(crate) fn new(model: &Value) -> Self {
        Self {
            model: serde_json::to_string(model).unwrap_or_else(|_| "null".to_owned()),
            buffer: Vec::new(),
            pending: Vec::new(),
            completed: Vec::new(),
        }
    }

    /// `JSON.stringify({ model, message, done }) + "\n"`, in the legacy key
    /// order; `message_tail` holds the message keys after `role`.
    fn line(&self, message_tail: &str, done: bool) -> String {
        format!(
            "{{\"model\":{},\"message\":{{\"role\":\"assistant\"{message_tail}}},\"done\":{done}}}\n",
            self.model
        )
    }

    fn end(&self) -> String {
        self.line(",\"content\":\"\"", true)
    }

    /// The pending calls in JavaScript `Object.values` order: array index
    /// keys ascending, then the other keys as inserted.
    fn pending_in_order(&self) -> Vec<&PendingCall> {
        let mut indexed: Vec<(u32, &PendingCall)> = Vec::new();
        let mut named: Vec<&PendingCall> = Vec::new();
        for (key, call) in &self.pending {
            match array_index(key) {
                Some(index) => indexed.push((index, call)),
                None => named.push(call),
            }
        }
        indexed.sort_by_key(|(index, _)| *index);
        indexed
            .into_iter()
            .map(|(_, call)| call)
            .chain(named)
            .collect()
    }

    /// One `data:` payload; a payload the legacy try block rejects emits
    /// nothing further.
    fn data(&mut self, data: &str, out: &mut String) {
        let Ok(parsed) = serde_json::from_str::<Value>(data) else {
            return;
        };
        if parsed.is_null() {
            return;
        }
        let choice = parsed
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first());
        let delta = choice
            .and_then(|choice| choice.get("delta"))
            .filter(|delta| truthy(delta))
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        let thinking = crate::responses_helpers::readable_reasoning(&delta);
        if let Some(calls) = delta.get("tool_calls").filter(|calls| truthy(calls)) {
            // `for (const tc of toolCalls)` over a non-array throws.
            let Some(calls) = calls.as_array() else {
                return;
            };
            for call in calls {
                if call.is_null() {
                    // `tc.index` of null throws.
                    return;
                }
                let key = call
                    .get("index")
                    .map_or_else(|| "undefined".to_owned(), js_string);
                let id = call.get("id").filter(|id| !id.is_null()).map(js_string);
                let position = self
                    .pending
                    .iter()
                    .position(|(existing, _)| *existing == key);
                if let (Some(index), Some(id)) = (position, id.as_ref()) {
                    if !id.is_empty() && self.pending[index].1.id.as_ref() != Some(id) {
                        let (_, finished) = self.pending.remove(index);
                        self.completed.push(finished);
                    }
                }
                let position = match self
                    .pending
                    .iter()
                    .position(|(existing, _)| *existing == key)
                {
                    Some(position) => position,
                    None => {
                        self.pending.push((
                            key,
                            PendingCall {
                                id,
                                name: String::new(),
                                arguments: String::new(),
                            },
                        ));
                        self.pending.len() - 1
                    }
                };
                let function = call.get("function");
                for (field, target) in [("name", 0), ("arguments", 1)] {
                    if let Some(value) = function
                        .and_then(|function| function.get(field))
                        .filter(|value| truthy(value))
                    {
                        let call = &mut self.pending[position].1;
                        let text = js_string(value);
                        if target == 0 {
                            call.name.push_str(&text);
                        } else {
                            call.arguments.push_str(&text);
                        }
                    }
                }
            }
        }
        if !thinking.is_empty() {
            let thinking = serde_json::to_string(&thinking).unwrap_or_default();
            out.push_str(&self.line(&format!(",\"content\":\"\",\"thinking\":{thinking}"), false));
        }
        if let Some(content) = delta.get("content").filter(|content| truthy(content)) {
            let content = serde_json::to_string(content).unwrap_or_default();
            out.push_str(&self.line(&format!(",\"content\":{content}"), false));
        }
        let finish = choice
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(Value::as_str);
        if !matches!(finish, Some("tool_calls" | "stop")) {
            return;
        }
        if self.completed.is_empty() && self.pending.is_empty() {
            if finish == Some("stop") {
                out.push_str(&self.end());
            }
            return;
        }
        let mut formatted = Vec::new();
        for call in self.completed.iter().chain(self.pending_in_order()) {
            let arguments = if call.arguments.is_empty() {
                "{}"
            } else {
                call.arguments.as_str()
            };
            // `JSON.parse` throws: the pending calls stay.
            let Ok(arguments) = serde_json::from_str::<Value>(arguments) else {
                return;
            };
            let name = serde_json::to_string(&call.name).unwrap_or_default();
            formatted.push(format!(
                "{{\"function\":{{\"name\":{name},\"arguments\":{}}}}}",
                serde_json::to_string(&arguments).unwrap_or_default()
            ));
        }
        out.push_str(&self.line(
            &format!(",\"content\":\"\",\"tool_calls\":[{}]", formatted.join(",")),
            true,
        ));
        // Legacy `pendingToolCalls = {}`; the completed calls are kept.
        self.pending.clear();
    }

    /// One network chunk: the complete lines it ends, in order, stopping at
    /// a `[DONE]` like the legacy transform's early return.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> String {
        self.buffer.extend_from_slice(chunk);
        let Some(last_newline) = self.buffer.iter().rposition(|byte| *byte == b'\n') else {
            return String::new();
        };
        let complete: Vec<u8> = self.buffer.drain(..=last_newline).collect();
        let text = String::from_utf8_lossy(&complete).into_owned();
        let mut out = String::new();
        for line in text.split('\n') {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = crate::audio_speech::js_trim(data);
            if data == "[DONE]" {
                out.push_str(&self.end());
                return out;
            }
            self.data(data, &mut out);
        }
        out
    }

    /// The legacy `flush`: one final done line.
    pub(crate) fn finish(&self) -> String {
        self.end()
    }
}

/// Legacy `transformToOllama(response, model)`: a successful event stream
/// becomes Ollama JSON lines; anything else passes through unchanged.
pub(crate) fn transform_to_ollama(response: Response, model: &Value) -> Response {
    let event_stream = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("text/event-stream"));
    if !response.status().is_success() || !event_stream {
        return response;
    }
    let transformer = OllamaStream::new(model);
    let stream = response.into_body().into_data_stream();
    let lines = futures_util::stream::unfold(Some((stream, transformer)), |state| async move {
        let (mut stream, mut transformer) = state?;
        match stream.next().await {
            Some(Ok(chunk)) => {
                let out = transformer.push(&chunk);
                Some((
                    Ok::<_, std::io::Error>(Bytes::from(out)),
                    Some((stream, transformer)),
                ))
            }
            _ => Some((Ok(Bytes::from(transformer.finish())), None)),
        }
    });
    let mut ndjson = Response::new(Body::from_stream(lines));
    ndjson.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    ndjson
}

/// Legacy `POST /v1/api/chat`: the ordinary chat route, its event stream
/// answered as Ollama JSON lines named by the request's model (`llama3.2`
/// when the body has none).
pub(crate) async fn ollama_chat(State(state): State<ProxyState>, request: Request) -> Response {
    if let Some(refusal) =
        crate::authenticate_before_body(&state, &request, ProviderProtocol::OpenAi).await
    {
        return refusal;
    }
    let Some((parts, bytes)) = crate::read_route_body(&state, request).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let model = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|body| body.get("model").cloned())
        .filter(truthy)
        .unwrap_or_else(|| Value::String("llama3.2".to_owned()));
    let request = Request::from_parts(parts, Body::from(bytes));
    let response = crate::chat(State(state), request).await;
    transform_to_ollama(response, &model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_listing_keeps_owned_rows_unprefixed_and_first_spelling() {
        let scope = ListingScope {
            id: "claude".to_owned(),
            alias: "cc".to_owned(),
            compatible_prefix: None,
        };
        let payload = serde_json::json!({
            "object": "list",
            "has_more": false,
            "data": [
                {"id":"cc/sonnet","owned_by":"cc","parent":"x"},
                {"id":"claude/sonnet","owned_by":"claude"},
                {"id":"claude/opus","root":"opus-root","owned_by":"claude"},
                {"id":"gpt-4o","owned_by":"openai"},
                {"id":"cc/haiku"},
                {"id":"","owned_by":"cc"}
            ]
        });
        let listed = scope_model_listing(&scope, &payload).unwrap();
        assert_eq!(
            listed,
            serde_json::json!({
                "object": "list",
                "data": [
                    {"id":"sonnet","owned_by":"cc","parent":null},
                    {"id":"opus-root","root":"opus-root","owned_by":"claude","parent":null}
                ]
            })
        );
        assert!(scope_model_listing(&scope, &serde_json::json!({"data": {}})).is_none());
        let compatible = ListingScope {
            id: "openai-compatible-chat-ab12".to_owned(),
            alias: "openai-compatible-chat-ab12".to_owned(),
            compatible_prefix: Some("mine".to_owned()),
        };
        let listed = scope_model_listing(
            &compatible,
            &serde_json::json!({"object":"","data":[{"id":"mine/m1","owned_by":"mine"}]}),
        )
        .unwrap();
        assert_eq!(
            listed,
            serde_json::json!({"object":"list","data":[{"id":"m1","owned_by":"mine","parent":null}]})
        );
    }

    #[test]
    fn compatible_connection_ids_follow_the_legacy_shapes() {
        for id in [
            "openai-compatible-chat-0f3a-11",
            "openai-compatible-responses-abc",
            "anthropic-compatible-cc-12ab",
            "Anthropic-Compatible-DEAD-beef",
        ] {
            assert!(is_compatible_provider_connection_id(id), "{id}");
        }
        for id in [
            "openai",
            "openai-compatible-12ab",
            "custom-compatible-chat-12",
            "openai-compatible-chat-",
            "anthropic-compatible-xyz",
        ] {
            assert!(!is_compatible_provider_connection_id(id), "{id}");
        }
    }

    #[test]
    fn provider_scoped_bodies_follow_the_legacy_prefix_rules() {
        let mut body = serde_json::json!({"model":"claude-sonnet-4","messages":[]});
        scope_chat_body("claude", "claude", "cc", &mut body).unwrap();
        assert_eq!(body["model"], "cc/claude-sonnet-4");
        for model in ["cc/x", "claude/x", "claude/x/y"] {
            let mut body = serde_json::json!({ "model": model });
            scope_chat_body("claude", "claude", "cc", &mut body).unwrap();
            assert_eq!(body["model"], model);
        }
        let mut body = serde_json::json!({"model":"openai/gpt-5"});
        assert_eq!(
            scope_chat_body("cc", "claude", "cc", &mut body),
            Err(ScopeRefusal(
                "Model \"openai/gpt-5\" does not belong to provider \"cc\". Expected prefix: cc/"
                    .to_owned()
            ))
        );
        let mut body = serde_json::json!({"model":7});
        assert_eq!(
            scope_chat_body("cc", "claude", "cc", &mut body),
            Err(ScopeRefusal("model must be a string".to_owned()))
        );
        let mut body = serde_json::json!([]);
        assert_eq!(
            scope_chat_body("cc", "claude", "cc", &mut body),
            Err(ScopeRefusal(
                "Request body must be a JSON object".to_owned()
            ))
        );
        let mut body = serde_json::json!({"model":""});
        scope_chat_body("cc", "claude", "cc", &mut body).unwrap();
        assert_eq!(body["model"], "");

        let mut body = serde_json::json!({"model":"text-embedding-3-small","input":"x"});
        scope_embeddings_body("openai", "openai", "openai", &mut body).unwrap();
        assert_eq!(body["model"], "openai/text-embedding-3-small");
        let mut body = serde_json::json!({"model":"mistral/embed","input":"x"});
        assert_eq!(
            scope_embeddings_body("openai", "openai", "openai", &mut body),
            Err(ScopeRefusal(
                "Model \"mistral/embed\" does not belong to provider \"openai\"".to_owned()
            ))
        );
    }

    #[test]
    fn event_streams_become_ollama_lines() {
        let model = Value::String("llama3.2".to_owned());
        let mut stream = OllamaStream::new(&model);
        let mut out = stream.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hel");
        assert_eq!(out, "");
        out.push_str(&stream.push(
            b"lo\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\n",
        ));
        out.push_str(&stream.push(b"data: not json\n: comment\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n"));
        out.push_str(
            &stream
                .push(b"data: [DONE]\ndata: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n"),
        );
        out.push_str(&stream.finish());
        assert_eq!(
            out,
            concat!(
                "{\"model\":\"llama3.2\",\"message\":{\"role\":\"assistant\",\"content\":\"Hello\"},\"done\":false}\n",
                "{\"model\":\"llama3.2\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"thinking\":\"hm\"},\"done\":false}\n",
                "{\"model\":\"llama3.2\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true}\n",
                "{\"model\":\"llama3.2\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true}\n",
                "{\"model\":\"llama3.2\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true}\n",
            )
        );

        let mut stream = OllamaStream::new(&model);
        let out = stream.push(concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"b\",\"function\":{\"name\":\"second\",\"arguments\":\"{}\"}}]}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"a\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"pa\"}}]}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\":1}\"}}]}}]}\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n",
        ).as_bytes());
        assert_eq!(
            out,
            "{\"model\":\"llama3.2\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"read\",\"arguments\":{\"path\":1}}},{\"function\":{\"name\":\"second\",\"arguments\":{}}}]},\"done\":true}\n"
        );
    }
}
