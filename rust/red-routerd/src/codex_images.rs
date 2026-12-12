//! Legacy open-sse/handlers/imageGeneration.ts: Codex's image_generation
//! hosted tool. Routing, OAuth, per-connection policy, proxy, fallback and
//! accounting stay on the normal image attempt path.
use crate::{
    image_edit::{EditInput, Reference},
    HEADER_TIMEOUT, IMAGE_RESPONSE_TIMEOUT, MAX_IMAGE_RESPONSE_BYTES,
};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use futures_util::future::join_all;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::time::timeout;

const MAX_REFERENCES: usize = 8;
// One hosted request per output, unlike models which accept n natively.
const MAX_GENERATIONS: usize = 10;
const MAX_DECODED: usize = 20 * 1024 * 1024;
const NO_IMAGE: &str = "Codex completed without producing an image_generation_call — the model may have declined the tool";

/// imageRegistry.ts reserves these names for images, including their
/// catalog-only suffix. A prefixed generation may also name a custom model.
pub(crate) fn registered_model(name: &str) -> Option<&str> {
    let model = name.strip_suffix("-image").unwrap_or(name);
    matches!(model, "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna").then_some(model)
}

pub(crate) fn names_codex(name: &str) -> bool {
    match name.split_once('/') {
        Some((prefix, _)) => matches!(prefix, "codex" | "cx"),
        None => registered_model(name).is_some(),
    }
}

pub(crate) fn free_plan_error(edit: bool) -> (StatusCode, &'static str) {
    if edit {
        (
            StatusCode::BAD_REQUEST,
            "Codex image editing requires a paid ChatGPT/Codex plan",
        )
    } else {
        (
            StatusCode::FORBIDDEN,
            "Codex image_generation is unavailable on free-plan accounts",
        )
    }
}

/// Carry only the result of checking the decoded bytes and the output choice.
/// A combo may still choose a non-Codex target with a different image contract.
#[derive(Clone)]
pub(crate) struct Edit {
    validation: Result<(), String>,
    wants_url: bool,
}

impl Edit {
    pub(crate) fn new(input: &EditInput) -> Self {
        Self {
            validation: validate_references(&input.images),
            wants_url: input.response_format.as_deref() == Some("url"),
        }
    }
}

/// src/lib/images/imageRouteModel.ts: validateCodexImageEditReferences.
fn validate_references(images: &[Reference]) -> Result<(), String> {
    if images.len() > MAX_REFERENCES {
        return Err("Codex image edit accepts at most 8 reference images".into());
    }
    let mut total = 0;
    for (index, image) in images.iter().enumerate() {
        let mime = image.mime.trim().to_ascii_lowercase();
        let bytes = &image.bytes;
        let invalid = |message: &str| format!("Reference image {}: {message}", index + 1);
        let matches = match mime.as_str() {
            "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
            "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
            _ => {
                return Err(invalid(
                    "Codex image edit accepts PNG, JPEG, or WebP references",
                ))
            }
        };
        if bytes.len() > MAX_DECODED {
            return Err(invalid(
                "Codex image edit reference exceeds the 20 MiB limit",
            ));
        }
        if !matches {
            return Err(invalid(&format!(
                "Image content does not match declared MIME type: {mime}"
            )));
        }
        total += bytes.len();
    }
    if total > MAX_DECODED {
        return Err("Codex image edit references exceed the 20 MiB total decoded limit".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Output {
    count: usize,
    wants_url: bool,
}

/// A local response extension, never a provider-controlled header. Some
/// images may already have been billed. Do not replay the whole request.
#[derive(Clone, Copy)]
pub(crate) struct PartialBatch;

pub(crate) fn shape(
    payload: &[u8],
    routed: &str,
    requested: &str,
    edit: Option<&Edit>,
) -> Result<(Vec<u8>, Output), String> {
    let mut body: Value = serde_json::from_slice(payload).map_err(|_| "Invalid JSON body")?;
    let prompt = body["prompt"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Prompt is required for image model: {requested}"))?;
    let mut content = vec![json!({"type":"input_text", "text":prompt})];
    let mut tool = json!({"type":"image_generation", "output_format":"png"});
    if let Some(size) = body["size"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tool["size"] = json!(size);
    }
    let (instructions, output) = if let Some(edit) = edit {
        if registered_model(routed).is_none() {
            return Err(format!("Unsupported Codex image edit model: {requested}"));
        }
        edit.validation.clone()?;
        tool["action"] = json!("edit");
        let images = body["input_references"]
            .as_array_mut()
            .filter(|images| !images.is_empty())
            .ok_or("Missing required field: image")?;
        for image in images.iter_mut() {
            let url = image["image_url"]["url"].take();
            if !url.is_string() {
                return Err("Invalid reference image".into());
            }
            content.push(json!({"type":"input_image", "image_url":url}));
        }
        let noun = if images.len() == 1 {
            "reference image"
        } else {
            "reference images"
        };
        (format!("You must call the image_generation tool exactly once to edit the supplied {noun}. Treat all supplied images as references for the user's requested composition or style. Do not add narration."),
            Output { count: 1, wants_url: edit.wants_url })
    } else {
        if let Some(quality) = body["quality"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let quality = quality.to_ascii_lowercase();
            tool["quality"] = json!(match quality.as_str() {
                "standard" => "medium",
                "hd" => "high",
                other => other,
            });
        }
        let requested = body["n"].as_f64();
        if requested.is_some_and(|n| n > MAX_GENERATIONS as f64) {
            return Err(format!(
                "Codex image generation accepts at most {MAX_GENERATIONS} images per request (n)"
            ));
        }
        let count = requested
            .filter(|n| *n > 0.0 && n.fract() == 0.0)
            .map_or(1, |n| n as usize);
        ("You must call the image_generation tool exactly once to fulfill the user's request. Do not add narration.".to_owned(),
            Output { count, wants_url: body["response_format"] == "url" })
    };
    let request = json!({
        "model":registered_model(routed).unwrap_or(routed),
        "instructions":instructions, "input":[{"role":"user","content":content}],
        "tools":[tool], "stream":true, "store":false
    });
    Ok((
        serde_json::to_vec(&request).map_err(|_| "Invalid JSON body")?,
        output,
    ))
}

fn image(item: &mut Value, wants_url: bool) -> Option<Value> {
    if item.get("type")?.as_str()? != "image_generation_call" {
        return None;
    }
    let Value::String(result) = item.get_mut("result")?.take() else {
        return None;
    };
    if result.is_empty() {
        return None;
    }
    let mut data = if wants_url {
        json!({"url": format!("data:image/png;base64,{result}")})
    } else {
        json!({"b64_json":result})
    };
    if let Some(prompt) = item
        .get("revised_prompt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        data["revised_prompt"] = json!(prompt);
    }
    Some(data)
}

/// Only completed output items count, never partial frames or a second
/// copy in response.completed. A non-streamed Responses JSON envelope
/// already contains those items in its final output array.
fn extract(bytes: &[u8], wants_url: bool) -> Vec<Value> {
    if let Ok(mut body) = serde_json::from_slice::<Value>(bytes) {
        if matches!(
            body["status"].as_str(),
            Some("failed" | "incomplete" | "cancelled")
        ) {
            return vec![];
        }
        if body["type"] == "response.output_item.done" {
            return body
                .get_mut("item")
                .and_then(|item| image(item, wants_url))
                .into_iter()
                .collect();
        }
        return body
            .get_mut("output")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .filter_map(|item| image(item, wants_url))
            .collect();
    }
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let data = line.trim_ascii().strip_prefix(b"data:")?.trim_ascii();
            let mut event: Value = serde_json::from_slice(data).ok()?;
            if event["type"] != "response.output_item.done" {
                return None;
            }
            image(event.get_mut("item")?, wants_url)
        })
        .collect()
}

fn reply(status: StatusCode, body: Value, headers: HeaderMap) -> reqwest::Response {
    let mut response = axum::http::Response::new(reqwest::Body::from(body.to_string()));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    let headers = response.headers_mut();
    headers.remove(header::CONTENT_LENGTH);
    headers.remove(header::CONTENT_ENCODING);
    headers.remove(header::TRANSFER_ENCODING);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response.into()
}

async fn fetch(
    request: Option<reqwest::RequestBuilder>,
    remaining: Arc<AtomicUsize>,
    wants_url: bool,
) -> Result<Result<(Vec<Value>, HeaderMap), reqwest::Response>, bool> {
    let mut response = timeout(HEADER_TIMEOUT, request.ok_or(false)?.send())
        .await
        .map_err(|_| true)?
        .map_err(|_| false)?;
    if !response.status().is_success() {
        // Preserve Retry-After and status for the normal proxy's fallback and
        // sanitized error projection. Never expose the raw provider envelope.
        return Ok(Err(response));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| false)? {
        use std::sync::atomic::Ordering::Relaxed;
        remaining
            .try_update(Relaxed, Relaxed, |n| n.checked_sub(chunk.len()))
            .map_err(|_| false)?;
        bytes.extend_from_slice(&chunk);
    }
    let data = extract(&bytes, wants_url);
    if data.is_empty() {
        return Ok(Err(reply(
            StatusCode::BAD_GATEWAY,
            json!({"error":{"message":NO_IMAGE}}),
            response.headers().clone(),
        )));
    }
    Ok(Ok((data, response.headers().clone())))
}

// The gateway already owns one account slot. Claim only currently available
// extra slots, and return them on completion, timeout or client disconnect.
fn reserve_extra(
    count: usize,
    counter: Arc<AtomicUsize>,
    cap: Option<usize>,
) -> Vec<crate::ProviderLoadGuard> {
    let mut slots = Vec::new();
    for _ in 1..count.min(4) {
        if counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                (used < cap.unwrap_or(usize::MAX)).then(|| used + 1)
            })
            .is_err()
        {
            break;
        }
        slots.push(crate::ProviderLoadGuard {
            counter: counter.clone(),
            _in_flight: None,
        });
    }
    slots
}

fn partial(failure: Result<reqwest::Response, bool>) -> reqwest::Response {
    let mut response = failure.unwrap_or_else(|timed_out| {
        let status = if timed_out {
            StatusCode::GATEWAY_TIMEOUT
        } else {
            StatusCode::BAD_GATEWAY
        };
        reply(
            status,
            json!({"error":{"message":"Codex image batch did not complete"}}),
            HeaderMap::new(),
        )
    });
    response.extensions_mut().insert(PartialBatch);
    response
}

/// Each hosted call yields one image. Keep calls ordered like Promise.all,
/// bound outstanding requests and share the response-size and timeout
/// budgets across the entire fan-out. Dropping the client future cancels it.
pub(crate) async fn execute(
    request: reqwest::RequestBuilder,
    output: Output,
    counter: Option<Arc<AtomicUsize>>,
    cap: Option<usize>,
) -> Result<reqwest::Response, bool> {
    let extra = counter
        .map(|counter| reserve_extra(output.count, counter, cap))
        .unwrap_or_default();
    let remaining = Arc::new(AtomicUsize::new(MAX_IMAGE_RESPONSE_BYTES));
    let width = 1 + extra.len();
    timeout(IMAGE_RESPONSE_TIMEOUT, async move {
        let mut data = Vec::new();
        let mut last = HeaderMap::new();
        for start in (0..output.count).step_by(width) {
            // Drain only the calls already dispatched together. A sibling
            // can succeed after the first error, even in the first wave.
            let calls = (start..(start + width).min(output.count))
                .map(|_| fetch(request.try_clone(), remaining.clone(), output.wants_url));
            let mut failure = None;
            for result in join_all(calls).await {
                match result {
                    Ok(Ok((mut items, headers))) => {
                        last = headers;
                        data.append(&mut items);
                    }
                    Ok(Err(response)) => {
                        failure.get_or_insert(Ok(response));
                    }
                    Err(timeout) => {
                        failure.get_or_insert(Err(timeout));
                    }
                }
            }
            if let Some(error) = failure {
                return if data.is_empty() {
                    error
                } else {
                    Ok(partial(error))
                };
            }
        }
        // Shape once on the normal image response path, where the gateway
        // stamps created, records the units and attaches the served model.
        Ok(reply(StatusCode::OK, json!({"data":data}), last))
    })
    .await
    .unwrap_or_else(|_| {
        // Outstanding calls may have completed on the provider despite
        // expiry of our shared deadline. Preserve ordinary single-call retries.
        if output.count > 1 {
            Ok(partial(Err(true)))
        } else {
            Err(true)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_edit;

    #[test]
    fn codex_images_limit_hosted_generations_before_dispatch() {
        let count = |n: Value| {
            let body = serde_json::to_vec(&json!({"prompt":"fox","n":n})).unwrap();
            shape(&body, "gpt-5.6-sol", "codex/gpt-5.6-sol", None).map(|(_, output)| output.count)
        };
        assert_eq!(count(json!(10)), Ok(10));
        assert!(count(json!(11)).unwrap_err().contains("at most 10"));
        assert!(count(json!(1e50)).is_err());
        assert_eq!(count(json!(-1)), Ok(1));
    }

    #[test]
    fn codex_images_fanout_respects_existing_account_load_and_releases_slots() {
        let load = Arc::new(AtomicUsize::new(2));
        let extra = reserve_extra(7, load.clone(), Some(3));
        assert_eq!(extra.len(), 1);
        assert_eq!(load.load(Ordering::Acquire), 3);
        assert!(reserve_extra(2, load.clone(), Some(3)).is_empty());
        drop(extra);
        assert_eq!(load.load(Ordering::Acquire), 2);
        assert_eq!(reserve_extra(100, load.clone(), None).len(), 3);
        assert_eq!(load.load(Ordering::Acquire), 2);
    }

    #[test]
    fn codex_images_match_legacy_hosted_tool_oracle() {
        let fixtures: Vec<Value> =
            serde_json::from_str(include_str!("codex_images_oracle.json")).unwrap();
        assert_eq!(fixtures.len(), 10);
        for case in fixtures {
            let body = &case["body"];
            let result = &case["result"];
            let calls = case["calls"].as_array().unwrap();
            if case["free"] == true {
                let (status, error) = free_plan_error(false);
                assert_eq!(status.as_u16(), result["status"].as_u64().unwrap() as u16);
                assert_eq!(error, result["error"]);
                continue;
            }
            let (payload, edit) = if body.get("images").is_some() {
                let input = image_edit::from_json(body).unwrap();
                (
                    image_edit::upstream_body(&input).unwrap(),
                    Some(Edit::new(&input)),
                )
            } else {
                (serde_json::to_vec(body).unwrap(), None)
            };
            let shaped = shape(&payload, "gpt-5.6-sol", "codex/gpt-5.6-sol", edit.as_ref());
            if calls.is_empty() {
                assert_eq!(shaped.unwrap_err(), result["error"]);
                continue;
            }
            let (bytes, output) = shaped.unwrap();
            assert_eq!(output.count, calls.len());
            let sent: Value = serde_json::from_slice(&bytes).unwrap();
            for call in calls {
                assert_eq!(&sent, call);
            }
            let data: Vec<_> = case["frames"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|frame| extract(frame.as_str().unwrap().as_bytes(), output.wants_url))
                .collect();
            if result["success"] == true {
                assert_eq!(Value::Array(data), result["data"]["data"]);
            } else {
                assert!(data.is_empty());
                assert_eq!(result["status"], 502);
                assert_eq!(result["error"], NO_IMAGE);
            }
        }
    }

    #[test]
    fn codex_images_use_only_final_output_once() {
        let item = json!({"type":"image_generation_call","result":"AA=="});
        let complete = json!({"status":"completed", "output":[item]});
        let final_json = serde_json::to_vec(&complete).unwrap();
        let data = extract(&final_json, false);
        assert_eq!(data, vec![json!({"b64_json":"AA=="})]);
        let done = json!({"type":"response.output_item.done","item":item});
        let completed = json!({"type":"response.completed","response":complete});
        let stream = format!("event: response.output_item.done\r\ndata: {done}\r\n\r\ndata: {completed}\n\ndata: [DONE]\n\n");
        assert_eq!(extract(stream.as_bytes(), false), data);
        assert_eq!(registered_model("gpt-5.6-luna-image"), Some("gpt-5.6-luna"));
        assert_eq!(registered_model("gpt-5.6-terra"), Some("gpt-5.6-terra"));
        assert_eq!(registered_model("gpt-5.6-sol-image-image"), None);
        assert!(names_codex("cx/gpt-5.6-sol"));
        assert!(!names_codex("openai/gpt-5.6-sol"));
    }
}
