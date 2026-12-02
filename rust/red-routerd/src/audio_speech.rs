//! OpenAI-compatible text to speech (legacy `/v1/audio/speech` route and the
//! default branch of `handleAudioSpeech`).
//!
//! The route validates the body like `v1AudioSpeechSchema` and forwards it
//! through the ordinary proxy path (key policy, model routing, provider
//! credentials); each attempt then builds the body its provider takes (the
//! OpenAI speech body of the legacy default branch, or Fish Audio's), and the
//! provider's audio stream passes through.

use serde_json::{json, Map, Value};

/// Legacy `validateBody` failure message.
pub(crate) const INVALID_REQUEST: &str = "Invalid request";

/// Legacy `audioRegistry` speech providers of the OpenAI format whose speech
/// endpoint sits beside their chat endpoint.
pub(crate) fn serves_speech(provider: &str) -> bool {
    matches!(provider, "openai" | "together" | "nanogpt" | "pollinations")
}

/// The refusal of a speech model whose provider has no native credential:
/// Vertex TTS needs a Google service-account credential and UC TTS a Clerk
/// web session, neither of which a native account holds.
pub(crate) fn unserved_provider(model: &str) -> Option<String> {
    let (prefix, _) = js_trim(model).split_once('/')?;
    let reason = match prefix {
        "vertex" => "it needs a Vertex service-account credential",
        "uc" | "ucn" => "UC TTS needs a web-session credential",
        _ => return None,
    };
    Some(format!(
        "Speech provider {prefix} is not served by the native router: {reason}"
    ))
}

/// JavaScript truthiness of a JSON value.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `String.prototype.trim`: JavaScript white space and line terminators.
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Zod `z.string().trim().min(1).max(200)` (the model id schema): the trimmed
/// string, at most 200 UTF-16 code units.
pub(crate) fn model_id(value: Option<&Value>) -> Option<&str> {
    let model = js_trim(value?.as_str()?);
    (!model.is_empty() && model.encode_utf16().count() <= 200).then_some(model)
}

/// Legacy `normalizeSpeechResponseFormat`.
fn response_format(value: Option<&Value>) -> String {
    match value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        None => "mp3".to_owned(),
        Some(text) => {
            let lower = text.to_lowercase();
            if lower == "ogg" {
                "opus".to_owned()
            } else {
                lower
            }
        }
    }
}

/// `v1AudioSpeechSchema` (a model id and a non-empty trimmed input, other
/// fields kept as its `catchall` does): the validated body the route forwards,
/// with the trimmed model and input. Each attempt shapes it for the chosen
/// provider (`attempt_body`, or `fish_audio::attempt_body`).
pub(crate) fn validated_body(body: &Value) -> Result<Vec<u8>, &'static str> {
    let object = body.as_object().ok_or(INVALID_REQUEST)?;
    let model = model_id(object.get("model")).ok_or(INVALID_REQUEST)?;
    let input = object
        .get("input")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|input| !input.is_empty())
        .ok_or(INVALID_REQUEST)?;
    let mut validated = object.clone();
    validated.insert("model".to_owned(), json!(model));
    validated.insert("input".to_owned(), json!(input));
    serde_json::to_vec(&Value::Object(validated)).map_err(|_| INVALID_REQUEST)
}

/// The legacy OpenAI-compatible speech body of a validated request for the
/// routed model: `voice || "alloy"`, the normalized response format and
/// `speed || 1.0`.
pub(crate) fn attempt_body(payload: &[u8], model: &str) -> Result<Vec<u8>, &'static str> {
    let body = serde_json::from_slice::<Value>(payload).map_err(|_| INVALID_REQUEST)?;
    let object = body.as_object().ok_or(INVALID_REQUEST)?;
    let input = object.get("input").cloned().ok_or(INVALID_REQUEST)?;
    let mut upstream = Map::new();
    upstream.insert("model".to_owned(), json!(model));
    upstream.insert("input".to_owned(), input);
    upstream.insert(
        "voice".to_owned(),
        object
            .get("voice")
            .filter(|voice| truthy(voice))
            .cloned()
            .unwrap_or_else(|| json!("alloy")),
    );
    upstream.insert(
        "response_format".to_owned(),
        json!(response_format(object.get("response_format"))),
    );
    upstream.insert(
        "speed".to_owned(),
        object
            .get("speed")
            .filter(|speed| truthy(speed))
            .cloned()
            .unwrap_or_else(|| json!(1)),
    );
    serde_json::to_vec(&Value::Object(upstream)).map_err(|_| INVALID_REQUEST)
}

/// JavaScript `String(value)` for the values an error body carries.
pub(crate) fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
        other => other.to_string(),
    }
}

/// Legacy `upstreamErrorResponse` message (`audioResponse.ts`): the first
/// truthy of `err_msg`, `error.message`, a string `error`, `message` and
/// `detail` (or `detail.message`), else the raw text or `Upstream error (N)`.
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
    let detail = parsed.get("detail");
    let candidates = [
        parsed.get("err_msg"),
        parsed.get("error").and_then(|error| error.get("message")),
        parsed.get("error").filter(|error| error.is_string()),
        parsed.get("message"),
        match detail {
            Some(Value::String(_)) => detail,
            Some(detail) => detail.get("message"),
            None => None,
        },
    ];
    let found = candidates.into_iter().flatten().find(|value| truthy(value));
    found.map(js_string).unwrap_or_else(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(value: Value) -> Result<Value, &'static str> {
        let validated = validated_body(&value)?;
        let model = serde_json::from_slice::<Value>(&validated).unwrap()["model"]
            .as_str()
            .unwrap()
            .to_owned();
        attempt_body(&validated, &model).map(|bytes| serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn speech_bodies_follow_the_legacy_schema_and_defaults() {
        let oracle: Value =
            serde_json::from_str(include_str!("media_endpoints_oracle.json")).unwrap();
        for case in oracle["bodies"].as_array().unwrap() {
            let actual = body(case["body"].clone()).ok();
            let expected = (!case["result"].is_null()).then(|| case["result"].clone());
            assert_eq!(actual, expected, "{}", case["body"]);
        }
        for case in oracle["errors"].as_array().unwrap() {
            let status = case["status"].as_u64().unwrap() as u16;
            assert_eq!(
                failure_message(case["text"].as_str().unwrap(), status),
                case["message"].as_str().unwrap(),
                "{}",
                case["text"]
            );
        }
    }

    #[test]
    fn speech_providers_are_the_openai_format_entries() {
        assert!(serves_speech("openai"));
        assert!(serves_speech("together"));
        assert!(!serves_speech("openrouter"));
        assert!(!serves_speech("elevenlabs"));
        assert_eq!(
            unserved_provider(" vertex/gemini-2.5-flash-preview-tts").as_deref(),
            Some("Speech provider vertex is not served by the native router: it needs a Vertex service-account credential")
        );
        assert!(unserved_provider("ucn/jade").is_some());
        assert_eq!(
            unserved_provider("google/gemini-2.5-flash-preview-tts"),
            None
        );
    }
}
