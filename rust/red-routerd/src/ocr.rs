//! Document OCR (legacy `/v1/ocr` route and `handleOcr`) on Mistral chat
//! accounts: the Mistral OCR API beside the account's chat endpoint, with the
//! account's key.
//!
//! The route keeps the legacy checks in order (the JSON body, the
//! `v1OcrSchema` validation, the key policy under the `ocr` category, the
//! provider's credentials, the OCR provider of the model) and passes the
//! validated body through with the model id like `MISTRAL_PASSTHROUGH`. An
//! Azure Document Intelligence account (a media account at its resource
//! endpoint) analyzes the document like `AZURE_DI_TRANSFORMATION` and polls
//! the `Operation-Location` like `pollOcrOperation`. The Vertex DeepSeek OCR
//! provider has no native account and answers the legacy missing-credentials
//! 400. Like the legacy route (`costUsd: 0`) OCR is not charged.
use super::*;

const OCR_CATEGORY: &str = "ocr";
const DEFAULT_MODEL: &str = "mistral-ocr-latest";
/// The legacy `OCR_PROVIDERS` registry: each provider and its models.
const PROVIDERS: [(&str, &[&str]); 3] = [
    ("mistral", &["mistral-ocr-latest"]),
    ("azure-document-intelligence", &["prebuilt-read"]),
    ("vertex-deepseek-ocr", &["deepseek-ocr-maas"]),
];
/// The Mistral OCR endpoint path (`https://api.mistral.ai/v1/ocr`), at the
/// origin of the account's chat endpoint.
const MISTRAL_OCR_PATH: &str = "/v1/ocr";
const OCR_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_OCR_ANSWER: usize = 64 * 1024 * 1024;
const AZURE: &str = crate::media_providers::AZURE_DOCUMENT_INTELLIGENCE;
/// Legacy `AZURE_DI_API_VERSION`, `OCR_POLL_MAX_ATTEMPTS` and
/// `OCR_POLL_INTERVAL_MS`.
const AZURE_API_VERSION: &str = "2024-11-30";
const AZURE_POLL_ATTEMPTS: usize = 30;
const AZURE_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// JavaScript `String(value)` for a JSON value.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => crate::a2a::js_number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => text.clone(),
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

/// Legacy `azureDiSource`: a data URL's payload, else the document's URL.
fn azure_source(document: &Value) -> Value {
    let Some(document) = document.as_object() else {
        return json!({});
    };
    let url = ["document_url", "image_url"]
        .into_iter()
        .find_map(|key| document.get(key).filter(|value| !value.is_null()))
        .map_or_else(String::new, js_string);
    if let Some(data) = url.strip_prefix("data:") {
        return json!({"base64Source": data.split_once(',').map_or("", |(_, payload)| payload)});
    }
    if url.is_empty() {
        json!({})
    } else {
        json!({ "urlSource": url })
    }
}

/// Legacy `AZURE_DI_TRANSFORMATION.buildRequest`'s analyze URL.
fn azure_url(base: &str, model: &str) -> String {
    format!(
        "{}/documentintelligence/documentModels/{model}:analyze?api-version={AZURE_API_VERSION}&outputContentFormat=markdown",
        base.trim_end_matches('/')
    )
}

/// Legacy `AZURE_DI_TRANSFORMATION.parseResponse`: the whole-document
/// markdown as one page; nothing where the legacy handler throws.
fn azure_answer(raw: &Value) -> Option<Value> {
    if raw.is_null() {
        return None;
    }
    let result = raw.get("analyzeResult").filter(|value| !value.is_null());
    let markdown = result
        .and_then(|result| result.get("content"))
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or_else(|| Value::from(""));
    let pages = match result.and_then(|result| result.get("pages")) {
        Some(Value::Array(items)) => Value::from(items.len()),
        Some(Value::String(text)) => Value::from(text.encode_utf16().count()),
        Some(Value::Object(object)) => object
            .get("length")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| Value::from(1)),
        _ => Value::from(1),
    };
    Some(json!({
        "pages": [{"index": 0, "markdown": markdown}],
        "model": "prebuilt-read",
        "usage_info": {"pages_processed": pages},
    }))
}

/// A provider answer read up to the OCR limit.
async fn read_answer(mut response: reqwest::Response) -> Option<Vec<u8>> {
    let mut answer = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if answer.len().saturating_add(chunk.len()) <= MAX_OCR_ANSWER => {
                answer.extend_from_slice(&chunk);
            }
            Ok(None) => return Some(answer),
            _ => return None,
        }
    }
}

/// Legacy `buildSanitizedUpstreamErrorResponse` for a failed OCR call.
fn upstream_failure(status: u16, answer: &[u8]) -> Response {
    let text = String::from_utf8_lossy(answer);
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        Json(crate::public_error::sanitized_upstream_error_body(
            status,
            &text,
            &format!("OCR provider returned HTTP {status}"),
        )),
    )
        .into_response()
}

/// Legacy `pollOcrOperation`: every second, at most 30 times, until the
/// analysis succeeds or fails.
async fn azure_poll(
    url: &str,
    credential: &HeaderValue,
    allow_private: bool,
) -> Result<Value, Box<Response>> {
    let failed = || Box::new(fail(500, "OCR request failed"));
    let analysis_failed = || Box::new(fail(502, "OCR analysis failed"));
    let url = reqwest::Url::parse(url).map_err(|_| failed())?;
    let client = crate::control_plane::search::direct_client(&url, allow_private)
        .await
        .ok_or_else(failed)?;
    for _ in 0..AZURE_POLL_ATTEMPTS {
        tokio::time::sleep(AZURE_POLL_INTERVAL).await;
        let response = client
            .get(url.clone())
            .timeout(OCR_TIMEOUT)
            .header("ocp-apim-subscription-key", credential.clone())
            .send()
            .await
            .map_err(|_| failed())?;
        if !response.status().is_success() {
            return Err(analysis_failed());
        }
        let answer = read_answer(response).await.ok_or_else(failed)?;
        let polled: Value = serde_json::from_slice(&answer).map_err(|_| failed())?;
        if polled.is_null() {
            return Err(failed());
        }
        match polled.get("status").and_then(Value::as_str) {
            Some("succeeded") => return Ok(polled),
            Some("failed") => return Err(analysis_failed()),
            _ => {}
        }
    }
    Err(Box::new(fail(504, "OCR analysis timed out")))
}

/// Legacy `handleOcr` with `AZURE_DI_TRANSFORMATION` on an Azure Document
/// Intelligence account.
async fn azure_ocr(account: &MediaAccount, model: &str, body: &Map<String, Value>) -> Response {
    let failed = || fail(500, "OCR request failed");
    let Ok(url) = reqwest::Url::parse(&azure_url(&account.base_url, model)) else {
        return failed();
    };
    let Some(client) =
        crate::control_plane::search::direct_client(&url, account.allow_private).await
    else {
        return failed();
    };
    let Ok(mut credential) = HeaderValue::from_str(account.api_key.as_str()) else {
        return failed();
    };
    credential.set_sensitive(true);
    let source = azure_source(body.get("document").unwrap_or(&Value::Null));
    let sent = client
        .post(url)
        .timeout(OCR_TIMEOUT)
        .header(header::CONTENT_TYPE, "application/json")
        .header("ocp-apim-subscription-key", credential.clone())
        .body(source.to_string())
        .send()
        .await;
    let Ok(response) = sent else {
        return failed();
    };
    let status = response.status().as_u16();
    let poll = response
        .headers()
        .get("operation-location")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let Some(answer) = read_answer(response).await else {
        return failed();
    };
    if !(200..300).contains(&status) {
        return upstream_failure(status, &answer);
    }
    let data = match poll {
        Some(poll) => match azure_poll(&poll, &credential, account.allow_private).await {
            Ok(data) => data,
            Err(refusal) => return *refusal,
        },
        None => match serde_json::from_slice::<Value>(&answer) {
            Ok(data) => data,
            Err(_) => return failed(),
        },
    };
    match azure_answer(&data) {
        Some(parsed) => Json(parsed).into_response(),
        None => failed(),
    }
}

/// Legacy `parseOcrModel`: a provider prefix, else a registered model id.
fn parse_ocr_model(model: &str) -> (Option<&'static str>, Option<&str>) {
    if unsafe_model_id(model) {
        return (None, None);
    }
    for (id, _) in PROVIDERS {
        if let Some(rest) = model
            .strip_prefix(id)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            return (Some(id), Some(rest));
        }
    }
    let provider = PROVIDERS
        .iter()
        .find(|(_, models)| models.contains(&model))
        .map(|(id, _)| *id);
    (provider, Some(model))
}

/// Zod `z.string().trim().min(1)`: the trimmed text.
fn trimmed(value: &Value) -> Option<Value> {
    let text = crate::audio_speech::js_trim(value.as_str()?);
    (!text.is_empty()).then(|| Value::from(text))
}

/// Legacy `v1OcrDocumentSchema`: a document object naming a `document_url`
/// or an `image_url`, or a non-empty string; the parsed (trimmed) value.
fn document(value: &Value) -> Option<Value> {
    match value {
        Value::String(_) => trimmed(value),
        Value::Object(object) => {
            let mut parsed = object.clone();
            for key in ["type", "document_url"] {
                if let Some(field) = object.get(key) {
                    parsed.insert(key.to_owned(), trimmed(field)?);
                }
            }
            match object.get("image_url") {
                None | Some(Value::Object(_)) => {}
                Some(field) => {
                    parsed.insert("image_url".to_owned(), trimmed(field)?);
                }
            }
            (parsed.contains_key("document_url") || parsed.contains_key("image_url"))
                .then_some(Value::Object(parsed))
        }
        _ => None,
    }
}

/// Zod `v1OcrSchema`: the validated body, or nothing (`Invalid request`).
fn validated(body: &Value) -> Option<Map<String, Value>> {
    let mut object = body.as_object()?.clone();
    if let Some(model) = object.get("model") {
        let model = crate::audio_speech::model_id(Some(model))?.to_owned();
        object.insert("model".to_owned(), Value::from(model));
    }
    let parsed = document(object.get("document")?)?;
    object.insert("document".to_owned(), parsed);
    Some(object)
}

/// `POST /v1/ocr` (legacy `postHandler`).
pub(crate) async fn ocr(state: ProxyState, request: Request) -> Response {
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
    let limit =
        crate::body_limits::request_body_limit("/v1/ocr", control.max_body_size_bytes().await);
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
    let Some(mut body) = validated(&parsed) else {
        return fail(400, "Invalid request");
    };
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_MODEL)
        .to_owned();
    if let Some(refusal) = admit_category(&control, policy, Some(&model), OCR_CATEGORY).await {
        return refusal;
    }
    let (provider, model_id) = parse_ocr_model(&model);
    let resolved = provider.unwrap_or("mistral");
    if resolved == AZURE {
        let tenant = policy
            .identity()
            .map_or("red", |identity| identity.tenant_id.as_ref());
        let account = match control
            .media_account_lookup(tenant, AZURE, |id| policy.provider_allowed(Some(id)))
            .await
        {
            Ok(MediaLookup::Ready(account)) => account,
            Ok(MediaLookup::RateLimited(until)) => {
                return crate::control_plane::web_fetch::rate_limited(AZURE, until)
            }
            Ok(MediaLookup::Missing) => {
                return fail(400, &format!("No credentials for provider: {AZURE}"))
            }
            Err(reason) => return crate::error(StatusCode::SERVICE_UNAVAILABLE, reason),
        };
        return azure_ocr(&account, model_id.unwrap_or_default(), &body).await;
    }
    let target = if resolved == "mistral" {
        video_targets(&control, policy, "mistral", DEFAULT_MODEL)
            .await
            .into_iter()
            .next()
    } else {
        None
    };
    let Some(target) = target else {
        return fail(400, &format!("No credentials for provider: {resolved}"));
    };
    let (Some(provider), Some(model_id)) = (provider, model_id) else {
        let available: Vec<&str> = PROVIDERS.iter().map(|(id, _)| *id).collect();
        return fail(
            400,
            &format!(
                "No OCR provider found for model \"{model}\". Available: {}",
                available.join(", ")
            ),
        );
    };
    if target.provider_key.as_bytes() == b"Bearer " || target.provider_key.is_empty() {
        return fail(401, &format!("No credentials for OCR provider: {provider}"));
    }
    body.insert("model".to_owned(), Value::from(model_id));
    let mut origin = target.upstream.clone();
    origin.set_path(MISTRAL_OCR_PATH);
    origin.set_query(None);
    origin.set_fragment(None);
    let Ok(payload) = serde_json::to_vec(&Value::Object(body)) else {
        return fail(500, "OCR request failed");
    };
    let sent = target
        .client
        .post(origin)
        .timeout(OCR_TIMEOUT)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, target.provider_key.clone())
        .body(payload)
        .send()
        .await;
    let Ok(response) = sent else {
        return fail(500, "OCR request failed");
    };
    let status = response.status().as_u16();
    let Some(answer) = read_answer(response).await else {
        return fail(500, "OCR request failed");
    };
    if !(200..300).contains(&status) {
        return upstream_failure(status, &answer);
    }
    match serde_json::from_slice::<Value>(&answer) {
        Ok(parsed) => Json(parsed).into_response(),
        Err(_) => fail(500, "OCR request failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_bodies_validate_like_the_legacy_schema() {
        assert_eq!(
            validated(
                &json!({"document":{"type":" document_url ","document_url":" https://a/b.pdf "}})
            ),
            Some(
                json!({"document":{"type":"document_url","document_url":"https://a/b.pdf"}})
                    .as_object()
                    .unwrap()
                    .clone()
            )
        );
        assert!(
            validated(&json!({"document":{"type":"image_url","image_url":{"url":"u"}}})).is_some()
        );
        assert!(validated(&json!({"document":" https://a/b.pdf "})).is_some());
        assert!(validated(&json!({"document":{"type":"x"}})).is_none());
        assert!(validated(&json!({"document":{"document_url":"  "}})).is_none());
        assert!(validated(&json!({"document":{"image_url":null}})).is_none());
        assert!(validated(&json!({"document":"  "})).is_none());
        assert!(validated(&json!({"model":"","document":"d"})).is_none());
        assert!(validated(&json!({"model":"m"})).is_none());
        assert_eq!(
            parse_ocr_model("mistral-ocr-latest"),
            (Some("mistral"), Some("mistral-ocr-latest"))
        );
        assert_eq!(
            parse_ocr_model("azure-document-intelligence/prebuilt-read"),
            (Some("azure-document-intelligence"), Some("prebuilt-read"))
        );
        assert_eq!(parse_ocr_model("other"), (None, Some("other")));
        assert_eq!(parse_ocr_model("../x"), (None, None));
    }

    #[test]
    fn azure_requests_and_answers_follow_the_legacy_transformation() {
        let oracle: Value = serde_json::from_str(include_str!("azure_ocr_oracle.json")).unwrap();
        for case in oracle["requests"].as_array().unwrap() {
            let base = case["base"].as_str().unwrap();
            assert_eq!(azure_url(base, "prebuilt-read"), case["url"], "{base}");
            let body: Value = serde_json::from_str(case["body"].as_str().unwrap()).unwrap();
            assert_eq!(
                azure_source(&case["document"]),
                body,
                "{}",
                case["document"]
            );
            assert_eq!(case["headers"]["Ocp-Apim-Subscription-Key"], "azure-key");
        }
        for case in oracle["parsed"].as_array().unwrap() {
            let expected = case.get("result").cloned();
            assert_eq!(
                azure_answer(&case["answer"]),
                expected,
                "{}",
                case["answer"]
            );
        }
        assert_eq!(
            azure_source(&json!("https://docs.example/a.pdf")),
            json!({})
        );
    }
}
