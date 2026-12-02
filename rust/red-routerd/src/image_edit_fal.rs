//! fal image edits (the `fal-ai` branch of the legacy `/v1/images/edits`
//! route and `handleFalAIImageEdit`): the FLUX.2 edit models on a fal media
//! account, at fal's synchronous host.
//!
//! After the route's own checks (prompt, every candidate a valid image, an
//! image, a model) a `fal-ai/<edit model>` request applies the key policy
//! under the `images` category, allows up to ten reference images, takes the
//! first usable fal account the key's connection grants allow and sends the
//! legacy JSON body to `<model>/edit`. The answer is read like
//! `normalizeProviderImagePayload` with `b64_json` output: an image given by
//! URL is downloaded like `resolveImageSource` (public hosts only). The
//! handler replays the oracle `image-edit-fal`; one image is charged under
//! native usage accounting.
use super::*;
use crate::image_edit::EditInput;

const EDIT_FALLBACK: &str = "Image edit provider error";
/// Legacy `FAL_IMAGE_EDIT_MODELS` and `FAL_IMAGE_EDIT_MAX_REFERENCES`.
const EDIT_MODELS: [&str; 3] = [
    "fal-ai/flux-2-flex",
    "fal-ai/flux-2-pro",
    "fal-ai/flux-2-max",
];
const MAX_REFERENCES: usize = 10;
/// fal's synchronous host (the image registry's base) beside the queue host
/// a fal media account keeps for video and music.
const QUEUE_HOST: &str = "://queue.fal.run";
const SYNC_HOST: &str = "://fal.run";

/// The fal edit model a `/v1/images/edits` model names (legacy
/// `parseImageModel` with `isFalImageEditModel`).
pub(crate) fn edit_model(model: &str) -> Option<&str> {
    model
        .strip_prefix("fal-ai/")
        .filter(|rest| EDIT_MODELS.contains(rest))
}

/// Serve a fal edit request whose body passed the route's checks.
pub(crate) async fn edit(state: ProxyState, headers: HeaderMap, input: EditInput) -> Response {
    let (control, policies) = match client_policies(&state).await {
        Ok(found) => found,
        Err(reason) => return policies_unavailable(reason),
    };
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let Some(policy) = clients.authenticate(&headers, ProviderProtocol::OpenAi) else {
        return crate::error(StatusCode::UNAUTHORIZED, "Invalid API key");
    };
    let full = input.model.clone().unwrap_or_default();
    let Some(model) = edit_model(&full).map(str::to_owned) else {
        return fail(400, "Missing required field: model");
    };
    if let Some(refusal) = admit_category(&control, policy, Some(&full), "images").await {
        return refusal;
    }
    if input.count > MAX_REFERENCES {
        return fail(
            400,
            "This image edit provider currently supports only one reference image",
        );
    }
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let account = match control
        .media_account_where(tenant, "fal-ai", |id| policy.provider_allowed(Some(id)))
        .await
    {
        Ok(account) => account,
        Err(reason) => return crate::error(StatusCode::SERVICE_UNAVAILABLE, reason),
    };
    let Some(account) = account else {
        return fail(401, "No credentials for provider: fal-ai");
    };
    let usage = match begin_usage(
        &state,
        &control,
        policy,
        (&headers, &json!({ "model": full })),
        ("fal-ai", &model),
        crate::native_usage::UsageKind::Image,
    )
    .await
    {
        Ok(usage) => usage,
        Err(refusal) => return *refusal,
    };
    let mut transport = Http {
        allow_private: account.allow_private,
    };
    let base = account.base_url.replacen(QUEUE_HOST, SYNC_HOST, 1);
    let edited = run(
        &mut transport,
        &base,
        account.api_key.as_str(),
        &model,
        &input,
    )
    .await;
    let (created, data) = match edited {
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
                    provider: "fal-ai",
                    model: &model,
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

/// Legacy `FAL_PRESET_SIZES`.
fn preset_size(size: &str) -> Option<&'static str> {
    Some(match size {
        "1024x1024" => "square_hd",
        "512x512" => "square",
        "1792x1024" | "1024x576" => "landscape_16_9",
        "1024x1792" | "576x1024" => "portrait_16_9",
        "1024x768" => "landscape_4_3",
        "768x1024" => "portrait_4_3",
        "1536x1024" => "landscape_3_2",
        "1024x1536" => "portrait_3_2",
        _ => return None,
    })
}

/// Legacy `mapFalImageSize(size, "auto")` as JSON text.
fn image_size(size: Option<&str>) -> String {
    let Some(size) = size else {
        return "\"auto\"".to_owned();
    };
    if let Some(preset) = preset_size(size) {
        return format!("\"{preset}\"");
    }
    if !size.contains('x') {
        return "\"auto\"".to_owned();
    }
    let mut parts = size.split('x');
    let mut side = |raw: Option<&str>| {
        let value = raw.map_or(f64::NAN, js_text_number);
        if value.is_finite() && value > 0.0 {
            value
        } else {
            1024.0
        }
    };
    let width = side(parts.next());
    let height = side(parts.next());
    format!(
        "{{\"width\":{},\"height\":{}}}",
        js_number_json(width),
        js_number_json(height)
    )
}

/// Legacy `normalizeRequestedImageFormat(body, "png", ["jpeg", "png"])`.
fn output_format(response_format: Option<&str>) -> &'static str {
    match response_format.map(str::to_lowercase).as_deref() {
        Some("jpeg") => "jpeg",
        _ => "png",
    }
}

/// The legacy request body, in its key order.
fn request_body(input: &EditInput) -> String {
    use base64::Engine as _;
    let urls: Vec<Value> = input
        .images
        .iter()
        .map(|image| {
            let mime = if image.mime.is_empty() {
                "image/png"
            } else {
                image.mime.as_str()
            };
            let encoded = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
            Value::from(format!("data:{mime};base64,{encoded}"))
        })
        .collect();
    format!(
        "{{\"prompt\":{},\"image_urls\":{},\"image_size\":{},\"output_format\":\"{}\",\"sync_mode\":true,\"num_images\":1}}",
        Value::from(input.prompt.as_str()),
        Value::Array(urls),
        image_size(input.size.as_deref()),
        output_format(input.response_format.as_deref()),
    )
}

/// The legacy data URI pattern `^data:[^;]+;base64,(.+)$` (any case): the
/// base64 text.
fn data_uri_base64(text: &str) -> Option<&str> {
    let head = text.get(..5)?;
    if !head.eq_ignore_ascii_case("data:") {
        return None;
    }
    let rest = &text[5..];
    let semicolon = rest.find(';').filter(|at| *at > 0)?;
    let tail = &rest[semicolon..];
    if !tail
        .get(..8)
        .is_some_and(|marker| marker.eq_ignore_ascii_case(";base64,"))
    {
        return None;
    }
    let data = &tail[8..];
    (!data.is_empty() && !data.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some(data)
}

fn is_http_url(text: &str) -> bool {
    let head = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    head.starts_with("http://") || head.starts_with("https://")
}

/// Legacy `firstString`.
fn first_string<'a>(object: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .filter_map(|key| object.get(*key).and_then(Value::as_str))
        .find(|text| !text.is_empty())
}

/// Legacy `resolveImageSource(...).base64`.
async fn source_base64<T: Transport>(transport: &mut T, source: &str) -> Result<String, Thrown> {
    use base64::Engine as _;
    let trimmed = js_trim(source);
    if trimmed.is_empty() {
        return Err("Invalid image source".to_owned());
    }
    if let Some(data) = data_uri_base64(trimmed) {
        return Ok(data.to_owned());
    }
    if is_http_url(trimmed) {
        let (bytes, _) = remote_image(transport, trimmed).await?;
        return Ok(base64::engine::general_purpose::STANDARD.encode(bytes));
    }
    Ok(trimmed.to_owned())
}

/// Legacy `normalizeProviderImagePayload(payload, body, log, "b64_json")`.
async fn images<T: Transport>(
    transport: &mut T,
    payload: &Value,
    prompt: &str,
) -> Result<Vec<Value>, Thrown> {
    let mut candidates: Vec<Value> = Vec::new();
    for key in ["data", "images"] {
        if let Some(items) = payload.get(key).and_then(Value::as_array) {
            candidates.extend(items.iter().filter(|item| !item.is_null()).cloned());
        }
    }
    let truthy_field = |value: Option<&Value>| value.filter(|value| truthy(value)).cloned();
    if let Some(image) = truthy_field(payload.get("image")) {
        candidates.push(json!({ "b64_json": image }));
    }
    for url in [
        payload.get("url"),
        payload.get("sample"),
        payload
            .get("result")
            .and_then(|result| result.get("sample")),
    ] {
        if let Some(url) = truthy_field(url) {
            candidates.push(json!({ "url": url }));
        }
    }
    if let Some(items) = payload
        .get("result")
        .and_then(|result| result.get("images"))
        .and_then(Value::as_array)
    {
        candidates.extend(items.iter().filter(|item| !item.is_null()).cloned());
    }
    let mut out = Vec::new();
    for candidate in &candidates {
        let (url, mut b64) = match candidate {
            Value::String(text) => match data_uri_base64(text) {
                Some(data) => (None, Some(data.to_owned())),
                None if is_http_url(text) => (Some(text.as_str()), None),
                None => (None, Some(text.clone())),
            },
            Value::Object(object) => (
                first_string(object, &["url", "image_url", "sample", "file_url"]),
                first_string(object, &["b64_json", "image", "base64", "data"]).map(str::to_owned),
            ),
            _ => (None, None),
        };
        b64 = b64.filter(|b64| !b64.is_empty());
        if b64.is_none() {
            if let Some(url) = url {
                b64 = Some(source_base64(transport, url).await?).filter(|b64| !b64.is_empty());
            }
        }
        match (b64, url) {
            (Some(b64), _) => out.push(json!({ "b64_json": b64, "revised_prompt": prompt })),
            (None, Some(url)) => out.push(json!({ "url": url, "revised_prompt": prompt })),
            (None, None) => {}
        }
    }
    Ok(out)
}

/// The edit through fal's API: the answer's truthy `created` and the images.
async fn run<T: Transport>(
    transport: &mut T,
    base_url: &str,
    key: &str,
    model: &str,
    input: &EditInput,
) -> Result<(Option<Value>, Vec<Value>), (u16, String)> {
    let base = base_url.strip_suffix('/').unwrap_or(base_url);
    let thrown = |message: &str| {
        (
            502,
            format!(
                "Image provider error: {}",
                crate::error_sanitization::sanitize_error_message(message)
            ),
        )
    };
    let headers = vec![
        ("content-type", "application/json".to_owned()),
        ("authorization", format!("Key {key}")),
    ];
    let reply = transport
        .send(Call::post_json(
            format!("{base}/{model}/edit"),
            headers,
            request_body(input),
        ))
        .await
        .map_err(|message| thrown(&message))?;
    if !reply.ok() {
        return Err((reply.status, reply.text()));
    }
    let payload: Value = serde_json::from_slice(&reply.body).map_err(|_| thrown("Invalid JSON"))?;
    let data = images(transport, &payload, &input.prompt)
        .await
        .map_err(|message| thrown(&message))?;
    let created = payload
        .get("created")
        .filter(|created| truthy(created))
        .cloned();
    Ok((created, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_edit::Reference;
    use std::collections::{BTreeMap, VecDeque};

    struct Replay {
        script: VecDeque<Reply>,
        seen: Vec<Call>,
    }

    impl Transport for Replay {
        async fn send(&mut self, call: Call) -> Result<Reply, Thrown> {
            self.seen.push(call);
            self.script
                .pop_front()
                .ok_or_else(|| "fetch failed".to_owned())
        }

        async fn sleep(&mut self, _: Duration) {}
    }

    #[tokio::test]
    async fn fal_edits_replay_the_legacy_handler() {
        use base64::Engine as _;
        let decode = |text: &Value| {
            base64::engine::general_purpose::STANDARD
                .decode(text.as_str().unwrap())
                .unwrap()
        };
        let oracle: Value =
            serde_json::from_str(include_str!("image_edit_fal_oracle.json")).unwrap();
        for case in oracle["handlers"].as_array().unwrap() {
            let fields = &case["fields"];
            let text = |key: &str| fields[key].as_str().map(str::to_owned);
            let images: Vec<Reference> = case["images"]
                .as_array()
                .unwrap()
                .iter()
                .map(|image| Reference {
                    mime: image["mime"].as_str().unwrap().to_owned(),
                    bytes: decode(&image["base64"]),
                })
                .collect();
            let input = EditInput {
                prompt: text("prompt").unwrap(),
                model: None,
                size: text("size"),
                response_format: text("response_format"),
                count: images.len(),
                images,
            };
            let mut replay = Replay {
                script: case["responses"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|answer| Reply {
                        status: u16::try_from(answer["status"].as_u64().unwrap()).unwrap(),
                        content_type: answer["type"].as_str().map(str::to_owned),
                        location: None,
                        body: match answer.get("base64") {
                            Some(data) => decode(data),
                            None => answer["text"].as_str().unwrap().as_bytes().to_vec(),
                        },
                    })
                    .collect(),
                seen: Vec::new(),
            };
            let model = case["model"].as_str().unwrap();
            let outcome = run(
                &mut replay,
                "https://queue.fal.run"
                    .replacen(QUEUE_HOST, SYNC_HOST, 1)
                    .as_str(),
                "secret",
                model,
                &input,
            )
            .await;
            let requests: Vec<Value> = replay
                .seen
                .iter()
                .map(|call| {
                    let headers: BTreeMap<&str, &str> = call
                        .headers
                        .iter()
                        .map(|(name, value)| (*name, value.as_str()))
                        .collect();
                    json!({
                        "method": call.method.as_str(),
                        "url": call.url,
                        "headers": headers,
                        "body": call.json,
                    })
                })
                .collect();
            assert_eq!(Value::Array(requests), case["requests"], "{fields}");
            let result = match outcome {
                Ok((created, data)) => json!({
                    "success": true,
                    "data": {"created": created.unwrap_or_else(|| Value::from("now")), "data": data},
                }),
                Err((status, error)) => {
                    json!({"success": false, "status": status, "error": error})
                }
            };
            assert_eq!(result, case["result"], "{fields}");
        }
        for case in oracle["models"].as_array().unwrap() {
            let edit = case["model"]
                .as_str()
                .is_some_and(|model| EDIT_MODELS.contains(&model));
            assert_eq!(edit, case["edit"] == true, "{case}");
        }
        assert_eq!(
            edit_model("fal-ai/fal-ai/flux-2-pro"),
            Some("fal-ai/flux-2-pro")
        );
        assert_eq!(edit_model("fal-ai/flux-2-pro"), None);
    }
}
