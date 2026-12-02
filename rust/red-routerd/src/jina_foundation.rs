//! Jina classification and segmentation (legacy `/v1/classify` and
//! `/v1/segment` routes over `handleJinaFoundationProxy`) on `jina-ai`
//! accounts (see `jina_ai.rs`).
//!
//! The route keeps the legacy checks in order after the key authenticates:
//! the prompt injection guard, the JSON body (`Invalid JSON body`), the
//! `v1ClassifySchema` or `v1SegmentSchema` validation (`Invalid request`),
//! the key policy for the requested model (`jina-ai/classify` without one,
//! always `jina-ai/segment`; neither route has an endpoint category), then the
//! first usable `jina-ai` account of the tenant: none is the legacy 400
//! `No credentials for provider: jina-ai`, every account cooling down the
//! rate-limited 429. Like the legacy route the key's connection grants do not
//! narrow the account. The validated body goes to the account's classify
//! endpoint or the segmenter with the account's bearer, and the answer is
//! shaped like the legacy proxy: a success passes the provider's JSON through
//! (a body that is not JSON becomes `{"error": <its first 500 characters>}`)
//! with the open-sse CORS headers, a failure is the legacy `errorResponse`
//! with the provider's message and status, and a transport failure is the
//! 500 `Jina request failed: fetch failed`. The call log, the cost headers and
//! the environment-key fallback are not ported; the validated body's keys
//! are sent sorted rather than in their written order. Like the legacy route
//! (`costUsd: 0`) neither call is charged.
use super::*;

const PROVIDER: &str = crate::jina_ai::PROVIDER;
const CLASSIFY_POLICY_MODEL: &str = "jina-ai/classify";
const SEGMENT_POLICY_MODEL: &str = "jina-ai/segment";
const JINA_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_JINA_ANSWER: usize = 32 * 1024 * 1024;
/// The open-sse `CORS_HEADERS` (`open-sse/utils/cors.ts`).
const CORS_METHODS: &str = "GET, POST, PUT, DELETE, PATCH, OPTIONS";
const CORS_HEADERS: &str = "Content-Type, Authorization, x-api-key, anthropic-version, x-omniroute-connection, x-internal-test, accept, x-red-router-hint, x-red-router-reasoning, x-red-router-token-saver, x-red-router-decision, x-red-router-chain";
const CORS_EXPOSE: &str = "X-RedRouter-Served-Model, X-RedRouter-Cost-USD, X-RedRouter-Catalog-Version, X-RedRouter-Reasoning, X-RedRouter-Reason, X-RedRouter-Retry-At, X-9Router-Reason, X-9Router-Retry-At, Retry-After";

#[derive(Clone, Copy)]
enum Route {
    Classify,
    Segment,
}

/// Zod `z.string().trim().min(1)`: the trimmed text.
fn trimmed(value: &Value) -> Option<Value> {
    let text = crate::audio_speech::js_trim(value.as_str()?);
    (!text.is_empty()).then(|| Value::from(text))
}

/// JavaScript `Number(value)` for a JSON value (`z.coerce.number()`).
pub(super) fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => js_string_number(text),
        Value::Array(items) if items.is_empty() => 0.0,
        // `String([item])` is the item's own text (`""` for null).
        Value::Array(items) if items.len() == 1 => match &items[0] {
            Value::Null => 0.0,
            Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
            Value::String(text) => js_string_number(text),
            nested @ Value::Array(_) => js_number(nested),
            Value::Bool(_) | Value::Object(_) => f64::NAN,
        },
        _ => f64::NAN,
    }
}

/// JavaScript `Number(text)`: blank is zero, a `0x`/`0o`/`0b` integer, else a
/// decimal literal (`Infinity` included).
fn js_string_number(text: &str) -> f64 {
    let text = crate::audio_speech::js_trim(text);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        let lower = text.to_ascii_lowercase();
        if let Some(digits) = lower.strip_prefix(prefix) {
            return u128::from_str_radix(digits, radix)
                .ok()
                .filter(|_| !digits.starts_with(['+', '-']))
                .map_or(f64::NAN, |value| value as f64);
        }
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Rust also reads `inf` and `nan`, which JavaScript does not.
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// Zod `v1ClassifySchema`: the validated body, or nothing.
fn classify_body(body: &Value) -> Option<Map<String, Value>> {
    let mut object = body.as_object()?.clone();
    if let Some(model) = object.get("model") {
        let model = crate::audio_speech::model_id(Some(model))?.to_owned();
        object.insert("model".to_owned(), Value::from(model));
    }
    if let Some(id) = object.get("classifier_id") {
        let id = trimmed(id)?;
        object.insert("classifier_id".to_owned(), id);
    }
    let input = match object.get("input")? {
        Value::Array(items) if !items.is_empty() => Value::Array(items.clone()),
        value @ Value::String(_) => trimmed(value)?,
        _ => return None,
    };
    object.insert("input".to_owned(), input);
    if let Some(labels) = object.get("labels") {
        let labels = labels
            .as_array()
            .filter(|labels| !labels.is_empty())?
            .iter()
            .map(trimmed)
            .collect::<Option<Vec<_>>>()?;
        object.insert("labels".to_owned(), Value::Array(labels));
    }
    Some(object)
}

/// Zod `v1SegmentSchema`: the validated body, or nothing.
fn segment_body(body: &Value) -> Option<Map<String, Value>> {
    let mut object = body.as_object()?.clone();
    let content = trimmed(object.get("content")?)?;
    object.insert("content".to_owned(), content);
    if let Some(tokenizer) = object.get("tokenizer") {
        let tokenizer = trimmed(tokenizer)?;
        object.insert("tokenizer".to_owned(), tokenizer);
    }
    for flag in ["return_tokens", "return_chunks"] {
        if object.get(flag).is_some_and(|value| !value.is_boolean()) {
            return None;
        }
    }
    if let Some(length) = object.get("max_chunk_length") {
        let length = js_number(length);
        if !(length.is_finite() && length > 0.0) {
            return None;
        }
        object.insert(
            "max_chunk_length".to_owned(),
            crate::a2a::js_number_value(length),
        );
    }
    Some(object)
}

fn with_cors(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        "access-control-allow-methods",
        HeaderValue::from_static(CORS_METHODS),
    );
    headers.insert(
        "access-control-allow-headers",
        HeaderValue::from_static(CORS_HEADERS),
    );
    headers.insert(
        "access-control-expose-headers",
        HeaderValue::from_static(CORS_EXPOSE),
    );
    response
}

/// The first 500 UTF-16 code units of a text (`text.slice(0, 500)`).
fn head(text: &str) -> String {
    let mut units = 0;
    let mut end = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > 500 {
            break;
        }
        end = index + character.len_utf8();
    }
    text[..end].to_owned()
}

/// Legacy `handleJinaFoundationProxy` answer for a provider reply.
fn answer(status: u16, body: &[u8]) -> Response {
    let text = String::from_utf8_lossy(body);
    let parsed = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({"error": head(&text)}))
    };
    if !(200..300).contains(&status) {
        let non_empty = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .filter(|message| !message.is_empty())
                .map(str::to_owned)
        };
        let error = parsed.get("error");
        let message = non_empty(parsed.get("message"))
            .or_else(|| match error {
                Some(Value::String(_)) => non_empty(error),
                Some(error) => non_empty(error.get("message")),
                None => None,
            })
            .unwrap_or_else(|| format!("Provider returned HTTP {status}"));
        return fail(status, &message);
    }
    with_cors((StatusCode::OK, Json(parsed)).into_response())
}

pub(crate) fn options() -> Response {
    let mut response = StatusCode::OK.into_response();
    let headers = response.headers_mut();
    headers.insert(
        "access-control-allow-methods",
        HeaderValue::from_static("POST, OPTIONS"),
    );
    headers.insert(
        "access-control-allow-headers",
        HeaderValue::from_static("*"),
    );
    response
}

pub(crate) async fn classify(state: ProxyState, request: Request) -> Response {
    foundation(state, request, Route::Classify).await
}

pub(crate) async fn segment(state: ProxyState, request: Request) -> Response {
    foundation(state, request, Route::Segment).await
}

/// Legacy `postHandler` of `/v1/classify` and `/v1/segment`.
async fn foundation(state: ProxyState, request: Request, route: Route) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let (control, policies) = match client_policies(&state).await {
        Ok(found) => found,
        Err(reason) => return policies_unavailable(reason),
    };
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let Some(policy) = clients.authenticate(&headers, ProviderProtocol::OpenAi) else {
        return crate::error(StatusCode::UNAUTHORIZED, "Invalid API key");
    };
    let limit = crate::body_limits::request_body_limit(
        parts.uri.path(),
        control.max_body_size_bytes().await,
    );
    let Ok(bytes) = to_bytes(body, limit).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    if let Some(blocked) = injection_guard(&state, &bytes).await {
        return blocked;
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return fail(400, "Invalid JSON body");
    };
    drop(bytes);
    let validated = match route {
        Route::Classify => classify_body(&parsed),
        Route::Segment => segment_body(&parsed),
    };
    let Some(body) = validated else {
        return fail(400, "Invalid request");
    };
    let policy_model = match route {
        Route::Classify => body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(CLASSIFY_POLICY_MODEL)
            .to_owned(),
        Route::Segment => SEGMENT_POLICY_MODEL.to_owned(),
    };
    if let Some(refusal) = admit_model(&control, policy, Some(&policy_model)).await {
        return refusal;
    }
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let account = match control
        .media_account_lookup(tenant, PROVIDER, |_| true)
        .await
    {
        Ok(MediaLookup::Ready(account)) => account,
        Ok(MediaLookup::RateLimited(until)) => {
            return crate::control_plane::web_fetch::rate_limited(PROVIDER, until)
        }
        Ok(MediaLookup::Missing) => {
            return fail(400, &format!("No credentials for provider: {PROVIDER}"))
        }
        Err(reason) => return crate::error(StatusCode::SERVICE_UNAVAILABLE, reason),
    };
    let transport_failed = || fail(500, "Jina request failed: fetch failed");
    let url = match route {
        Route::Classify => crate::jina_ai::classify_url(&account.base_url),
        Route::Segment => crate::jina_ai::segment_url(&account.base_url),
    };
    let Some(url) = url else {
        return transport_failed();
    };
    let Some(client) =
        crate::control_plane::search::direct_client(&url, account.allow_private).await
    else {
        return transport_failed();
    };
    let Ok(mut authorization) =
        HeaderValue::from_str(&format!("Bearer {}", account.api_key.as_str()))
    else {
        return fail(
            401,
            &format!("No credentials for Jina provider: {PROVIDER}"),
        );
    };
    authorization.set_sensitive(true);
    let Ok(payload) = serde_json::to_vec(&Value::Object(body)) else {
        return transport_failed();
    };
    let sent = client
        .post(url)
        .timeout(JINA_TIMEOUT)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .header(header::AUTHORIZATION, authorization)
        .body(payload)
        .send()
        .await;
    let Ok(mut response) = sent else {
        return transport_failed();
    };
    let status = response.status().as_u16();
    let mut reply = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if reply.len().saturating_add(chunk.len()) <= MAX_JINA_ANSWER => {
                reply.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            _ => return transport_failed(),
        }
    }
    answer(status, &reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn body_json(response: Response) -> Value {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        }
    }

    type Validate = fn(&Value) -> Option<Map<String, Value>>;

    #[tokio::test]
    async fn jina_routes_follow_the_legacy_oracle() {
        let oracle: Value =
            serde_json::from_str(include_str!("jina_foundation_oracle.json")).unwrap();
        let routes: [(&str, Validate); 2] =
            [("classify", classify_body), ("segment", segment_body)];
        for (key, validate) in routes {
            for case in oracle[key].as_array().unwrap() {
                let expected = case.get("result").cloned();
                assert_eq!(
                    validate(&case["body"]).map(Value::Object),
                    expected,
                    "{key} {}",
                    case["body"]
                );
            }
        }
        for case in oracle["proxy"].as_array().unwrap() {
            let sent = &case["sent"][0];
            assert_eq!(sent["headers"]["Authorization"], "Bearer jina-secret");
            assert_eq!(sent["headers"]["Accept"], "application/json");
            let reply = &case["answer"];
            if reply.get("throw").is_some() {
                assert_eq!(
                    case["body"]["error"]["message"],
                    "Jina request failed: fetch failed"
                );
                continue;
            }
            let response = answer(
                u16::try_from(reply["status"].as_u64().unwrap()).unwrap(),
                reply["body"].as_str().unwrap().as_bytes(),
            );
            assert_eq!(u64::from(response.status().as_u16()), case["status"]);
            let cors: Vec<Value> = [
                "access-control-allow-methods",
                "access-control-allow-headers",
                "access-control-expose-headers",
            ]
            .iter()
            .map(|name| {
                response
                    .headers()
                    .get(*name)
                    .map_or(Value::Null, |value| Value::from(value.to_str().unwrap()))
            })
            .collect();
            assert_eq!(Value::Array(cors), case["cors"], "{reply}");
            assert_eq!(body_json(response).await, case["body"], "{reply}");
        }
        assert_eq!(js_string_number(" 0x10 "), 16.0);
        assert!(js_string_number("1_0").is_nan());
        assert!(js_string_number("Infinity").is_infinite());
        assert_eq!(js_number(&json!([" 7 "])), 7.0);
        assert_eq!(head(&"é".repeat(600)).chars().count(), 500);
    }
}
