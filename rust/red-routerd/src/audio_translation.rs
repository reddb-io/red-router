//! Whisper translate-to-English (legacy `/v1/audio/translations` route and
//! `handleAudioTranslation`).
//!
//! The client uploads a Whisper multipart form. The route keeps the upload as
//! a JSON body (the model, the file and the forwarded fields) so it travels the
//! ordinary proxy path, and each attempt rebuilds the legacy
//! `buildMultipartBody` upload for the routed model.

use crate::audio_transcription::Form;
use base64::Engine;
use serde_json::{json, Value};

/// Legacy `AUDIO_TRANSLATION_PROVIDERS`: both serve `/audio/translations`
/// beside their chat endpoint.
pub(crate) fn serves_translations(provider: &str) -> bool {
    matches!(provider, "openai" | "groq")
}

/// The fields the legacy handler forwards besides the model, in its order.
const EXTRA_FIELDS: [&str; 3] = ["prompt", "response_format", "temperature"];

/// The legacy route and handler checks (`Missing model`, `file is required`),
/// then the internal JSON body.
pub(crate) fn json_body(form: &Form) -> Result<Vec<u8>, &'static str> {
    let model = form
        .first_text("model")
        .filter(|model| !model.is_empty())
        .ok_or("Missing model")?;
    let file = form.first_file("file").ok_or("file is required")?;
    let fields: Vec<Value> = EXTRA_FIELDS
        .iter()
        .filter_map(|name| form.first_text(name).map(|value| json!([name, value])))
        .collect();
    serde_json::to_vec(&json!({
        "model": model,
        "file": {
            "data": base64::engine::general_purpose::STANDARD.encode(file.bytes()),
            "name": file.file_name().unwrap_or_default(),
            "type": file.content_type().unwrap_or_default(),
        },
        "fields": fields,
    }))
    .map_err(|_| "Invalid multipart form data")
}

/// Legacy `getUploadedFileName` with the header escaping of
/// `buildMultipartBody`: `.opus` uploads are named `.ogg`, an unnamed upload is
/// `audio.wav`, and quotes and line breaks become underscores.
pub(crate) fn upload_name(name: &str) -> String {
    let name = if name.is_empty() {
        "audio.wav".to_owned()
    } else if name.len() >= 5 && name.as_bytes()[name.len() - 5..].eq_ignore_ascii_case(b".opus") {
        format!("{}.ogg", &name[..name.len() - 5])
    } else {
        name.to_owned()
    };
    name.replace(['"', '\r', '\n'], "_")
}

/// The multipart body of one attempt and its `Content-Type`: the routed
/// model, the forwarded fields, then the file (legacy `buildMultipartBody`).
pub(crate) fn attempt_body(
    payload: &[u8],
    routed_model: &str,
    boundary: &str,
) -> Result<(Vec<u8>, String), &'static str> {
    const INVALID: &str = "Invalid multipart form data";
    let body: Value = serde_json::from_slice(payload).map_err(|_| INVALID)?;
    let file = body.get("file").ok_or(INVALID)?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(file["data"].as_str().ok_or(INVALID)?)
        .map_err(|_| INVALID)?;
    let mut fields = vec![("model".to_owned(), routed_model.to_owned())];
    for field in body["fields"].as_array().ok_or(INVALID)? {
        let (Some(name), Some(value)) = (field[0].as_str(), field[1].as_str()) else {
            return Err(INVALID);
        };
        fields.push((name.to_owned(), value.to_owned()));
    }
    let mut out = Vec::with_capacity(data.len() + 512);
    for (name, value) in fields {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    let content_type = file["type"]
        .as_str()
        .filter(|value| !value.is_empty())
        .unwrap_or("application/octet-stream");
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {content_type}\r\n\r\n",
            upload_name(file["name"].as_str().unwrap_or_default())
        )
        .as_bytes(),
    );
    out.extend_from_slice(&data);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok((out, format!("multipart/form-data; boundary={boundary}")))
}

/// A fresh multipart boundary (legacy `----OmniRouteAudioBoundary<time>`).
pub(crate) fn boundary() -> Result<String, &'static str> {
    let mut value = [0_u8; 12];
    getrandom::fill(&mut value).map_err(|_| "multipart boundary unavailable")?;
    Ok(format!(
        "----RedRouterAudioBoundary{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value)
    ))
}

/// Legacy `extractUpstreamErrorMessage` of the translation handler: the first
/// truthy of `error.message`, a string `error` and `message`, else the raw
/// text or `Upstream error (N)`.
pub(crate) fn failure_message(text: &str, status: u16) -> String {
    let fallback = || {
        if text.is_empty() {
            format!("Upstream error ({status})")
        } else {
            text.to_owned()
        }
    };
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return fallback();
    };
    let found = [
        parsed.get("error").and_then(|error| error.get("message")),
        parsed.get("error").filter(|error| error.is_string()),
        parsed.get("message"),
    ]
    .into_iter()
    .flatten()
    .find(|value| crate::audio_speech::truthy(value));
    found
        .map(|value| match value {
            Value::String(text) => text.clone(),
            Value::Object(_) => "[object Object]".to_owned(),
            other => other.to_string(),
        })
        .unwrap_or_else(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(entries: &Value, file_bytes: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for entry in entries.as_array().unwrap() {
            let name = entry[0].as_str().unwrap();
            body.extend_from_slice(b"--t\r\n");
            match &entry[1] {
                Value::String(value) => {
                    body.extend_from_slice(
                        format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}")
                            .as_bytes(),
                    );
                }
                file => {
                    // A quote or line break cannot travel in the header, so
                    // the already-escaped name stands in (`upload_name` is
                    // checked on its own below).
                    let file_name = file["name"]
                        .as_str()
                        .unwrap()
                        .replace(['"', '\r', '\n'], "_");
                    body.extend_from_slice(
                        format!(
                            "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\n"
                        )
                        .as_bytes(),
                    );
                    if let Some(kind) = file["type"].as_str().filter(|kind| !kind.is_empty()) {
                        body.extend_from_slice(format!("Content-Type: {kind}\r\n").as_bytes());
                    }
                    body.extend_from_slice(b"\r\n");
                    body.extend_from_slice(file_bytes);
                }
            }
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--t--\r\n");
        body
    }

    #[test]
    fn translation_uploads_match_the_legacy_multipart_body() {
        let oracle: Value =
            serde_json::from_str(include_str!("media_endpoints_oracle.json")).unwrap();
        for case in oracle["translations"].as_array().unwrap() {
            let file_bytes = case["result"]
                .as_array()
                .and_then(|parts| parts.last())
                .map(|part| {
                    base64::engine::general_purpose::STANDARD
                        .decode(part["body"].as_str().unwrap())
                        .unwrap()
                })
                .unwrap_or_default();
            let parsed =
                crate::audio_transcription::parse_form(&form(&case["entries"], &file_bytes), "t")
                    .unwrap();
            let built = json_body(&parsed)
                .and_then(|payload| attempt_body(&payload, "whisper-1", "B").map(|(body, _)| body));
            if case["result"].is_null() {
                assert_eq!(built.err(), case["message"].as_str(), "{}", case["entries"]);
                continue;
            }
            let built = built.unwrap();
            let text: String = built.iter().map(|byte| char::from(*byte)).collect();
            let parts: Vec<Value> = text
                .split("--B")
                .skip(1)
                .filter(|part| !part.starts_with("--"))
                .map(|part| {
                    let part = &part[2..part.len() - 2];
                    let (head, body) = part.split_once("\r\n\r\n").unwrap();
                    let bytes: Vec<u8> = body.chars().map(|c| c as u8).collect();
                    json!({
                        "head": head.replace("\r\n", "|"),
                        "body": base64::engine::general_purpose::STANDARD.encode(bytes),
                    })
                })
                .collect();
            assert_eq!(Value::Array(parts), case["result"], "{}", case["entries"]);
        }
    }

    #[test]
    fn translation_failures_take_the_legacy_message() {
        assert_eq!(failure_message("", 502), "Upstream error (502)");
        assert_eq!(failure_message("oops", 500), "oops");
        assert_eq!(
            failure_message(r#"{"error":{"message":"bad file"}}"#, 400),
            "bad file"
        );
        assert_eq!(failure_message(r#"{"error":"flat"}"#, 400), "flat");
        assert_eq!(
            failure_message(r#"{"error":{"message":""},"message":"top"}"#, 400),
            "top"
        );
        assert_eq!(failure_message("{}", 400), "{}");
        assert!(boundary()
            .unwrap()
            .starts_with("----RedRouterAudioBoundary"));
        assert_eq!(upload_name("a\"b\r\nc.wav"), "a_b__c.wav");
        assert_eq!(upload_name("voice.OPUS"), "voice.ogg");
        assert_eq!(upload_name("é.opus"), "é.ogg");
        assert_eq!(upload_name(""), "audio.wav");
    }
}
