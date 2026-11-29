//! Image edits for OpenRouter (legacy `/v1/images/edits` route,
//! `extractImageEditInputFromJson`, `parseDataUrl` and
//! `handleOpenRouterImageEdit`).
//!
//! The client sends a multipart form (Open WebUI's image edit) or JSON with
//! data URL images. This module reads either into the legacy edit input,
//! applies the legacy field checks, and builds OpenRouter's unified Image API
//! body (`POST .../images` with `input_references`), so the request then
//! travels the ordinary proxy path (key policy, model routing, credentials).

use crate::audio_transcription::Form;
use base64::Engine;
use serde_json::{json, Map, Value};

/// The legacy answer when the body is neither a multipart form nor a valid
/// JSON edit body.
pub(crate) const INVALID_BODY: &str =
    "Invalid request body. Send multipart/form-data or JSON with a data-URL image.";
/// Every non-Codex, non-Firefly, non-fal provider takes one reference image.
pub(crate) const ONE_REFERENCE: &str =
    "This image edit provider currently supports only one reference image";
const IMAGE_FIELDS: [&str; 2] = ["image", "image[]"];
static NULL: Value = Value::Null;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reference {
    pub(crate) mime: String,
    pub(crate) bytes: Vec<u8>,
}

/// The legacy `EditInput`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EditInput {
    pub(crate) prompt: String,
    pub(crate) model: Option<String>,
    pub(crate) size: Option<String>,
    pub(crate) response_format: Option<String>,
    pub(crate) images: Vec<Reference>,
    /// Every submitted image candidate, parsed or not.
    pub(crate) count: usize,
}

/// JavaScript `String.prototype.trim` whitespace.
fn js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(js_whitespace)
}

/// `decodeURIComponent`: `%XX` escapes must form valid UTF-8.
fn decode_uri_component(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let hex = std::str::from_utf8(hex).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok().map(String::into_bytes)
}

/// Legacy `parseDataUrl`: `data:[mime][;base64],payload`; a base64 payload
/// must be canonical, any other payload is percent-decoded; empty images and
/// anything else are `None`.
pub(crate) fn parse_data_url(value: &Value) -> Option<Reference> {
    let rest = js_trim(value.as_str()?).strip_prefix("data:")?;
    let mime_end = rest.find([';', ',']).unwrap_or(rest.len());
    let (mime, rest) = rest.split_at(mime_end);
    let mime = if mime.is_empty() { "image/png" } else { mime }.to_owned();
    let bytes = if let Some(payload) = rest.strip_prefix(";base64,") {
        let unpadded = payload.trim_end_matches('=');
        if payload.is_empty()
            || !payload.len().is_multiple_of(4)
            || payload.len() - unpadded.len() > 2
            || !unpadded
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
        {
            return None;
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .ok()?;
        if base64::engine::general_purpose::STANDARD.encode(&bytes) != payload {
            return None;
        }
        bytes
    } else {
        decode_uri_component(rest.strip_prefix(',')?)?
    };
    (!bytes.is_empty()).then_some(Reference { mime, bytes })
}

fn trimmed_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The route's `ImageEditJsonSchema` and legacy
/// `extractImageEditInputFromJson`; `None` is a malformed body.
pub(crate) fn from_json(body: &Value) -> Option<EditInput> {
    let object = body.as_object()?;
    if ["prompt", "model", "size", "response_format"]
        .iter()
        .any(|key| object.get(*key).is_some_and(|value| !value.is_string()))
        || object
            .get("images")
            .is_some_and(|images| !images.is_array())
    {
        return None;
    }
    let mut candidates: Vec<&Value> = Vec::new();
    if let Some(image) = object.get("image") {
        candidates.push(image);
    }
    for entry in object
        .get("images")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        // `e.image_url ?? e.url ?? e.b64_json` on an object (arrays too).
        candidates.push(match entry {
            Value::Object(entry) => ["image_url", "url", "b64_json"]
                .iter()
                .find_map(|key| entry.get(*key).filter(|value| !value.is_null()))
                .unwrap_or(&NULL),
            Value::Array(_) => &NULL,
            scalar => scalar,
        });
    }
    Some(EditInput {
        prompt: object
            .get("prompt")
            .and_then(Value::as_str)
            .map(js_trim)
            .unwrap_or_default()
            .to_owned(),
        model: trimmed_text(object.get("model")),
        size: trimmed_text(object.get("size")),
        response_format: trimmed_text(object.get("response_format")),
        count: candidates.len(),
        images: candidates.into_iter().filter_map(parse_data_url).collect(),
    })
}

/// Legacy `readMultipartImage`: text fields from the first entry of each
/// name (a file there reads as absent), every `image`/`image[]` entry
/// counted, the non-empty files kept.
pub(crate) fn from_form(form: &Form) -> EditInput {
    let text = |name: &str| {
        form.first_text(name)
            .map(js_trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    EditInput {
        prompt: form
            .first_text("prompt")
            .map(js_trim)
            .unwrap_or_default()
            .to_owned(),
        model: text("model"),
        size: text("size"),
        response_format: text("response_format"),
        images: form
            .files_named(&IMAGE_FIELDS)
            .filter(|file| !file.bytes().is_empty())
            .map(|file| Reference {
                mime: file
                    .content_type()
                    .map(str::to_ascii_lowercase)
                    .filter(|mime| !mime.is_empty())
                    .unwrap_or_else(|| "image/png".to_owned()),
                bytes: file.bytes().to_vec(),
            })
            .collect(),
        count: form.count_named(&IMAGE_FIELDS),
    }
}

/// The legacy route checks, in order, then OpenRouter's body (legacy
/// `handleOpenRouterImageEdit`): every reference image is kept so the
/// one-reference limit is checked once the provider is known.
pub(crate) fn upstream_body(input: &EditInput) -> Result<Vec<u8>, &'static str> {
    if input.prompt.is_empty() {
        return Err("Missing required field: prompt");
    }
    if input.count != input.images.len() {
        return Err("Invalid reference image");
    }
    if input.images.is_empty() {
        return Err("Missing required field: image");
    }
    let model = input
        .model
        .as_deref()
        .ok_or("Missing required field: model")?;
    let references: Vec<Value> = input
        .images
        .iter()
        .map(|image| {
            json!({"type":"image_url","image_url":{"url":format!(
                "data:{};base64,{}",
                image.mime,
                base64::engine::general_purpose::STANDARD.encode(&image.bytes)
            )}})
        })
        .collect();
    let mut body = Map::new();
    body.insert("model".to_owned(), json!(model));
    body.insert("prompt".to_owned(), json!(input.prompt));
    body.insert("input_references".to_owned(), Value::Array(references));
    body.insert("n".to_owned(), json!(1));
    if let Some(size) = &input.size {
        body.insert("size".to_owned(), json!(size));
    }
    serde_json::to_vec(&Value::Object(body)).map_err(|_| INVALID_BODY)
}

/// The attempt body: the routed model, refused past one reference image.
pub(crate) fn attempt_body(payload: &[u8], routed_model: &str) -> Result<Vec<u8>, &'static str> {
    let mut body: Value = serde_json::from_slice(payload).map_err(|_| INVALID_BODY)?;
    if body["input_references"]
        .as_array()
        .is_some_and(|references| references.len() > 1)
    {
        return Err(ONE_REFERENCE);
    }
    body["model"] = json!(routed_model);
    serde_json::to_vec(&body).map_err(|_| INVALID_BODY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(value: &Value) -> Option<Value> {
        let value = value.as_object()?;
        Some(json!({
            "mime": value["mime"],
            "b64": value["b64"],
        }))
    }

    fn view(input: &EditInput) -> Value {
        json!({
            "prompt": input.prompt,
            "model": input.model,
            "size": input.size,
            "response_format": input.response_format,
            "images": input.images.iter().map(|image| json!({
                "mime": image.mime,
                "b64": base64::engine::general_purpose::STANDARD.encode(&image.bytes),
            })).collect::<Vec<_>>(),
            "count": input.count,
        })
    }

    #[test]
    fn json_inputs_and_data_urls_match_the_legacy_readers() {
        let oracle: Value = serde_json::from_str(include_str!("image_edit_oracle.json")).unwrap();
        for case in oracle["data_urls"].as_array().unwrap() {
            let actual = parse_data_url(&case["value"]).map(|parsed| {
                json!({
                    "mime": parsed.mime,
                    "b64": base64::engine::general_purpose::STANDARD.encode(&parsed.bytes),
                })
            });
            assert_eq!(actual, reference(&case["result"]), "{}", case["value"]);
        }
        for case in oracle["json_bodies"].as_array().unwrap() {
            let actual = from_json(&case["body"]).map(|input| view(&input));
            let expected = (!case["result"].is_null()).then(|| case["result"].clone());
            assert_eq!(actual, expected, "{}", case["body"]);
        }
    }

    #[test]
    fn forms_read_like_the_legacy_multipart_reader() {
        let body = concat!(
            "--b\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\n make it blue \r\n",
            "--b\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nopenrouter/m\r\n",
            "--b\r\nContent-Disposition: form-data; name=\"size\"\r\n\r\n\r\n",
            "--b\r\nContent-Disposition: form-data; name=\"image[]\"; filename=\"a.png\"\r\n",
            "Content-Type: IMAGE/JPEG\r\n\r\nABC\r\n",
            "--b\r\nContent-Disposition: form-data; name=\"image\"; filename=\"b\"\r\n\r\nD\r\n",
            "--b--\r\n"
        );
        let form = crate::audio_transcription::parse_form(body.as_bytes(), "b").unwrap();
        let input = from_form(&form);
        assert_eq!(input.prompt, "make it blue");
        assert_eq!(input.model.as_deref(), Some("openrouter/m"));
        assert_eq!(input.size, None);
        assert_eq!(
            input.images,
            [
                Reference {
                    mime: "image/jpeg".into(),
                    bytes: b"ABC".to_vec()
                },
                Reference {
                    mime: "image/png".into(),
                    bytes: b"D".to_vec()
                }
            ]
        );
        assert_eq!(input.count, 2);
        // An empty file and a text `image` field count but are not images; a
        // file in the prompt slot reads as no prompt.
        let body = concat!(
            "--b\r\nContent-Disposition: form-data; name=\"prompt\"; filename=\"p\"\r\n\r\nx\r\n",
            "--b\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nlater\r\n",
            "--b\r\nContent-Disposition: form-data; name=\"image\"; filename=\"\"\r\n\r\n\r\n",
            "--b\r\nContent-Disposition: form-data; name=\"image\"\r\n\r\ntext\r\n",
            "--b--\r\n"
        );
        let form = crate::audio_transcription::parse_form(body.as_bytes(), "b").unwrap();
        let input = from_form(&form);
        assert_eq!(
            (input.prompt.as_str(), input.images.len(), input.count),
            ("", 0, 2)
        );
        assert_eq!(upstream_body(&input), Err("Missing required field: prompt"));
    }

    #[test]
    fn the_openrouter_body_follows_the_legacy_checks_and_shape() {
        let input = |count: usize, images: usize, model: Option<&str>| EditInput {
            prompt: "make it blue".into(),
            model: model.map(str::to_owned),
            size: Some("1024x1024".into()),
            response_format: Some("b64_json".into()),
            images: (0..images)
                .map(|_| Reference {
                    mime: "image/png".into(),
                    bytes: vec![1, 2, 3],
                })
                .collect(),
            count,
        };
        assert_eq!(
            upstream_body(&input(2, 1, Some("m"))),
            Err("Invalid reference image")
        );
        assert_eq!(
            upstream_body(&input(0, 0, Some("m"))),
            Err("Missing required field: image")
        );
        assert_eq!(
            upstream_body(&input(1, 1, None)),
            Err("Missing required field: model")
        );
        let body = upstream_body(&input(1, 1, Some("openrouter/m"))).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "model":"openrouter/m","prompt":"make it blue","n":1,"size":"1024x1024",
                "input_references":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AQID"}}]
            })
        );
        let routed: Value =
            serde_json::from_slice(&attempt_body(&body, "black-forest-labs/flux").unwrap())
                .unwrap();
        assert_eq!(routed["model"], "black-forest-labs/flux");
        let two = upstream_body(&input(2, 2, Some("m"))).unwrap();
        assert_eq!(attempt_body(&two, "m"), Err(ONE_REFERENCE));
    }
}
