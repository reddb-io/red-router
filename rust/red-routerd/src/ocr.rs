//! Document OCR (legacy `/v1/ocr` route and `handleOcr`) on Mistral chat
//! accounts: the Mistral OCR API beside the account's chat endpoint, with the
//! account's key.
//!
//! The route keeps the legacy checks in order (the JSON body, the
//! `v1OcrSchema` validation, the key policy under the `ocr` category, the
//! provider's credentials, the OCR provider of the model) and passes the
//! validated body through with the model id like `MISTRAL_PASSTHROUGH`. The
//! Azure Document Intelligence and Vertex DeepSeek OCR providers have no
//! native account and answer the legacy missing-credentials 400. Like the
//! legacy route (`costUsd: 0`) OCR is not charged.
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
    let Ok(mut response) = sent else {
        return fail(500, "OCR request failed");
    };
    let status = response.status().as_u16();
    let mut answer = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if answer.len().saturating_add(chunk.len()) <= MAX_OCR_ANSWER => {
                answer.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            _ => return fail(500, "OCR request failed"),
        }
    }
    if !(200..300).contains(&status) {
        let text = String::from_utf8_lossy(&answer);
        return (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            Json(crate::public_error::sanitized_upstream_error_body(
                status,
                &text,
                &format!("OCR provider returned HTTP {status}"),
            )),
        )
            .into_response();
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
}
