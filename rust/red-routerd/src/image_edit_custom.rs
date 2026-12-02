//! Image edits on a custom OpenAI-compatible node (the last branch of the
//! legacy `/v1/images/edits` route and `handleOpenAIImageEdit`).
//!
//! After the route's own checks (prompt, every candidate a valid image, an
//! image, a model) a `<node>/<model>` request, the node named by its prefix
//! or its legacy id, applies the key policy under the `images` category,
//! allows one reference image, takes the first usable account of the node the
//! key's connection grants allow and forwards the legacy multipart form to
//! `<node base URL>/images/edits` (`resolveImageBaseUrl`). The answer is read
//! like `fetchImageEndpoint`: the provider's `data` items, at least one with
//! an image, and its truthy `created`. The request and the answer reading
//! replay the oracle `image-edit-custom`; the node is reached on the
//! account's pinned client or, at another origin, through the SSRF-checked
//! direct client, and one image is charged under native usage accounting.
use super::*;
use crate::image_edit::{EditInput, Reference};

const EDIT_FALLBACK: &str = "Image edit provider error";
/// The legacy `getConfiguredTimeout()` default.
const EDIT_TIMEOUT_MS: u64 = 120_000;
const MAX_ANSWER: usize = 64 * 1024 * 1024;
const EMPTY_ANSWER: &str = "Image provider returned a success status without an image payload";

fn thrown(message: &str) -> String {
    format!(
        "Image provider error: {}",
        crate::error_sanitization::sanitize_error_message(message)
    )
}

/// Legacy `resolveImageBaseUrl(credentials, fallback, "edits")` for a node's
/// base URL: the base that already names the edits path, or the edits path
/// beside it (in place of a generations path).
fn edit_url(base: &str) -> String {
    let trimmed = crate::audio_speech::js_trim(base).trim_end_matches('/');
    if trimmed.ends_with("/images/edits") {
        return trimmed.to_owned();
    }
    let stripped = trimmed
        .strip_suffix("/images/generations")
        .unwrap_or(trimmed);
    format!("{stripped}/images/edits")
}

/// The legacy multipart form: the model, the prompt, the size and the
/// response format when given, one image, and the reference image as
/// `image.png` under its content type.
fn multipart_body(boundary: &str, model: &str, input: &EditInput, image: &Reference) -> Vec<u8> {
    let mut body = Vec::new();
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    };
    field("model", model);
    field("prompt", &input.prompt);
    if let Some(size) = &input.size {
        field("size", size);
    }
    if let Some(format) = &input.response_format {
        field("response_format", format);
    }
    field("n", "1");
    // A content type that could not be one part header line reads as absent.
    let mime = if image.mime.is_empty() || image.mime.chars().any(char::is_control) {
        "image/png"
    } else {
        image.mime.as_str()
    };
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"image.png\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&image.bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// Legacy `fetchImageEndpoint` on the provider's answer: a failure's status
/// and text, or the truthy `created` and the `data` items, of which at least
/// one must carry an image.
fn read_answer(status: u16, body: &[u8]) -> Result<(Option<Value>, Vec<Value>), (u16, String)> {
    if !(200..300).contains(&status) {
        return Err((status, String::from_utf8_lossy(body).into_owned()));
    }
    let data: Value = serde_json::from_slice(body).map_err(|_| (502, thrown("Invalid JSON")))?;
    let items = data
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let usable = items.iter().any(|item| {
        item.as_object().is_some_and(|item| {
            ["b64_json", "url"].iter().any(|key| {
                item.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
            })
        })
    });
    if !usable {
        return Err((
            502,
            crate::error_sanitization::sanitize_error_message(EMPTY_ANSWER),
        ));
    }
    let created = data
        .get("created")
        .filter(|created| truthy(created))
        .cloned();
    Ok((created, items))
}

/// Post the form with the account's credential and read the answer.
async fn send(
    target: &crate::ModelTarget,
    allow_private: bool,
    url: &str,
    boundary: &str,
    body: Vec<u8>,
) -> Result<(u16, Vec<u8>), (u16, String)> {
    let failed = || (502, thrown(FETCH_FAILED));
    let parsed = reqwest::Url::parse(url).map_err(|_| failed())?;
    let client = if parsed.origin() == target.upstream.origin() {
        target.client.clone()
    } else {
        crate::control_plane::search::direct_client(&parsed, allow_private)
            .await
            .ok_or_else(failed)?
    };
    let failure = |error: reqwest::Error| {
        if error.is_timeout() {
            (
                504,
                thrown(&format!(
                    "Request to {url} timed out after {EDIT_TIMEOUT_MS}ms"
                )),
            )
        } else {
            failed()
        }
    };
    let mut response = client
        .post(parsed)
        .timeout(Duration::from_millis(EDIT_TIMEOUT_MS))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header(header::AUTHORIZATION, target.provider_key.clone())
        .body(body)
        .send()
        .await
        .map_err(failure)?;
    let status = response.status().as_u16();
    let mut answer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failure)? {
        if answer.len().saturating_add(chunk.len()) > MAX_ANSWER {
            return Err(failed());
        }
        answer.extend_from_slice(&chunk);
    }
    Ok((status, answer))
}

/// Serve an edit request whose body passed the route's checks when its model
/// names a provider node of the caller's organization; `None` leaves the
/// request to the other edit providers.
pub(crate) async fn edit(
    state: &ProxyState,
    headers: &HeaderMap,
    input: &EditInput,
) -> Option<Response> {
    let (control, policies) = client_policies(state).await.ok()?;
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let policy = clients.authenticate(headers, ProviderProtocol::OpenAi)?;
    let (named, model) = input.model.as_deref()?.split_once('/')?;
    if model.is_empty() {
        return None;
    }
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let node = control.provider_node_named(tenant, named).await?;
    Some(edit_on_node(state, &control, policy, headers, input, &node).await)
}

async fn edit_on_node(
    state: &ProxyState,
    control: &ControlPlane,
    policy: &ClientPolicy,
    headers: &HeaderMap,
    input: &EditInput,
    node: &crate::storage::StoredProviderNode,
) -> Response {
    let full = input.model.as_deref().unwrap_or_default();
    let (named, model) = full.split_once('/').unwrap_or((full, ""));
    if let Some(refusal) = admit_category(control, policy, Some(full), "images").await {
        return refusal;
    }
    if input.count > 1 {
        return fail(400, crate::image_edit::ONE_REFERENCE);
    }
    let Some(image) = input.images.first() else {
        return fail(400, "Missing required field: image");
    };
    // Legacy getProviderCredentials skips accounts other owners lease.
    let leased = match control.leased_connections().await {
        Ok(leased) => leased,
        Err(_) => return storage_unavailable(),
    };
    let Some(target) = video_targets(control, policy, &node.prefix, model)
        .await
        .into_iter()
        .find(|target| {
            target
                .provider_id
                .as_deref()
                .is_none_or(|id| !leased.contains(id))
        })
    else {
        return fail(
            400,
            &format!("No credentials for custom image provider: {named}"),
        );
    };
    let usage = match begin_usage(
        state,
        control,
        policy,
        (headers, &json!({ "model": full })),
        (&node.prefix, model),
        crate::native_usage::UsageKind::Image,
    )
    .await
    {
        Ok(usage) => usage,
        Err(refusal) => return *refusal,
    };
    let mut seed = [0_u8; 16];
    let _ = getrandom::fill(&mut seed);
    let boundary = format!("----RedRouterImageEdit{}", hex::encode(seed));
    let sent = send(
        &target,
        control.0.allow_private,
        &edit_url(&node.base_url),
        &boundary,
        multipart_body(&boundary, model, input, image),
    )
    .await;
    let (created, data) = match sent.and_then(|(status, answer)| read_answer(status, &answer)) {
        Ok(edited) => edited,
        Err((status, message)) => {
            return (
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                Json(crate::upstream_error_payload::from_text(
                    &message,
                    EDIT_FALLBACK,
                )),
            )
                .into_response()
        }
    };
    if let Some(attempt) = usage {
        let recorded = control
            .record_native_unit_usage(
                &attempt.event_id,
                &attempt.identity,
                NativeUnitUsageRecord {
                    kind: crate::native_usage::UsageKind::Image,
                    provider: &node.prefix,
                    model,
                    units: 1,
                    price: attempt.price.as_ref(),
                    attribution: &attempt.attribution,
                },
            )
            .await;
        if recorded.is_err() {
            return crate::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Usage accounting unavailable",
            );
        }
    }
    let created = created.unwrap_or_else(|| {
        Value::from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
        )
    });
    Json(json!({ "created": created, "data": data })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn custom_node_edits_replay_the_legacy_handler() {
        let decode = |text: &Value| {
            base64::engine::general_purpose::STANDARD
                .decode(text.as_str().unwrap())
                .unwrap()
        };
        let oracle: Value =
            serde_json::from_str(include_str!("image_edit_custom_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let fields = &case["fields"];
            let text = |key: &str| fields[key].as_str().map(str::to_owned);
            let model = fields["model"].as_str().unwrap();
            let input = EditInput {
                prompt: text("prompt").unwrap(),
                model: Some(format!("media-node/{model}")),
                size: text("size"),
                response_format: text("responseFormat"),
                images: vec![Reference {
                    mime: text("imageMime").unwrap_or_default(),
                    bytes: decode(&case["image"]),
                }],
                count: 1,
            };
            let base = case["baseUrl"].as_str().unwrap();
            let request = &case["request"];
            assert_eq!(edit_url(base), request["url"], "{base}");
            assert_eq!(
                multipart_body("BOUNDARY", model, &input, &input.images[0]),
                decode(&request["body"]),
                "{fields}"
            );
            // A request without an answer is the transport's failure.
            if case["response"].get("throw").is_some() {
                assert_eq!(case["result"]["error"], thrown(FETCH_FAILED));
                continue;
            }
            let status = u16::try_from(case["response"]["status"].as_u64().unwrap()).unwrap();
            let answer = case["response"]["body"].as_str().unwrap();
            let result = match read_answer(status, answer.as_bytes()) {
                Ok((created, data)) => json!({
                    "success": true,
                    "data": {
                        "created": created.unwrap_or_else(|| Value::from("now")),
                        "data": data,
                    }
                }),
                Err((status, error)) => json!({"success": false, "status": status, "error": error}),
            };
            assert_eq!(result, case["result"], "{base} {answer}");
        }
        // A content type that cannot be a header line is sent as PNG.
        let input = EditInput {
            prompt: "p".into(),
            model: None,
            size: None,
            response_format: None,
            images: Vec::new(),
            count: 0,
        };
        let odd = Reference {
            mime: "image/png\r\nX-Injected: 1".into(),
            bytes: vec![1],
        };
        let body = String::from_utf8(multipart_body("B", "m", &input, &odd)).unwrap();
        assert!(body.contains("Content-Type: image/png\r\n\r\n\u{1}"));
        assert!(!body.contains("X-Injected"));
    }
}
