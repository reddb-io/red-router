//! Fish Audio text to speech (legacy `open-sse/executors/fishAudioTts.ts` and
//! the `fishaudio` entry of `audioRegistry`).
//!
//! A Fish Audio account holds a static API key and the TTS endpoint
//! (`https://api.fish.audio/v1/tts` unless configured) under the explicit
//! `openai-speech` protocol, so only speech requests reach it. Its attempt
//! sends the JSON body of `buildFishAudioSpeechPayload`, with the routed model
//! in a `model` header, instead of the OpenAI speech body; the audio passes
//! through like any speech answer. Voice-model management lives in
//! `fish_audio_voices.rs`.

use crate::audio_speech::js_trim;
use serde_json::{json, Map, Value};

/// The provider type of a Fish Audio account.
pub(crate) const PROVIDER: &str = "fishaudio";
/// Legacy `audioRegistry.fishaudio.baseUrl`.
pub(crate) const TTS_URL: &str = "https://api.fish.audio/v1/tts";
/// Legacy `FISH_AUDIO_API_BASE` of the voice-model proxy.
pub(crate) const API_BASE: &str = "https://api.fish.audio";
/// Legacy `SPEECH_PROVIDER_COMPATIBILITY_ALIASES` spelling of the provider.
pub(crate) const SPEECH_ALIAS: &str = "fish-audio";

const FORMATS: [&str; 4] = ["wav", "pcm", "mp3", "opus"];
const LATENCY: [&str; 3] = ["low", "normal", "balanced"];
const SAMPLE_RATES: [i64; 6] = [8000, 16000, 24000, 32000, 44100, 48000];
const MP3_BITRATES: [i64; 3] = [64, 128, 192];
const OPUS_BITRATES: [i64; 5] = [-1000, 24000, 32000, 48000, 64000];
const REFERENCE_MESSAGE: &str =
    "reference_id must be a non-empty string or array of non-empty strings";
const REFERENCES_MESSAGE: &str = "inline references require Fish Audio MessagePack; create a persistent voice via /v1/providers/fishaudio/voices and pass its id as voice/reference_id";

/// The API base of the voice-model proxy for an account's TTS endpoint: the
/// configured endpoint without its `/v1/tts`, else the public API.
pub(crate) fn api_base(tts_url: &str) -> &str {
    tts_url.strip_suffix("/v1/tts").unwrap_or(API_BASE)
}

/// JavaScript `String(number)` for the bounds the legacy messages name.
fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// A number as `JSON.stringify` writes the JavaScript value.
fn js_json_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// Legacy `numberOption`: absent is unset, anything but a finite number (or
/// an integer when required) inside the bounds is refused.
fn number_option(
    value: Option<&Value>,
    name: &str,
    min: Option<f64>,
    max: Option<f64>,
    integer: bool,
) -> Result<Option<Value>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let number = value
        .as_f64()
        .filter(|number| number.is_finite())
        .ok_or_else(|| format!("{name} must be a finite number"))?;
    if integer && number.fract() != 0.0 {
        return Err(format!("{name} must be an integer"));
    }
    if let Some(min) = min.filter(|min| number < *min) {
        return Err(format!("{name} must be >= {}", js_number(min)));
    }
    if let Some(max) = max.filter(|max| number > *max) {
        return Err(format!("{name} must be <= {}", js_number(max)));
    }
    Ok(Some(js_json_number(number)))
}

/// Legacy `booleanOption`.
fn boolean_option(value: Option<&Value>, name: &str) -> Result<Option<Value>, String> {
    match value {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(Value::Bool(*flag))),
        Some(_) => Err(format!("{name} must be a boolean")),
    }
}

/// Legacy `enumOption` over a string set.
fn text_option(
    value: Option<&Value>,
    name: &str,
    allowed: &[&str],
) -> Result<Option<Value>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) if allowed.contains(&text.as_str()) => {
            Ok(Some(Value::String(text.clone())))
        }
        Some(_) => Err(format!("{name} must be one of: {}", allowed.join(", "))),
    }
}

/// Legacy `enumOption` over a number set.
fn number_choice(
    value: Option<&Value>,
    name: &str,
    allowed: &[i64],
) -> Result<Option<Value>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    match value.as_f64() {
        Some(number) if allowed.iter().any(|choice| *choice as f64 == number) => {
            Ok(Some(js_json_number(number)))
        }
        _ => Err(format!(
            "{name} must be one of: {}",
            allowed
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// A list of strings that each trim to something (legacy `features` and the
/// array form of `reference_id`), trimmed.
fn trimmed_strings(items: &[Value]) -> Option<Vec<Value>> {
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(js_trim)
                .filter(|text| !text.is_empty())
                .map(|text| json!(text))
        })
        .collect()
}

/// Legacy `setReferenceId`.
fn reference_id(value: &Value) -> Result<Value, String> {
    match value {
        Value::String(text) if !js_trim(text).is_empty() => Ok(json!(js_trim(text))),
        Value::Array(items) if !items.is_empty() => trimmed_strings(items)
            .map(Value::Array)
            .ok_or_else(|| REFERENCE_MESSAGE.to_owned()),
        _ => Err(REFERENCE_MESSAGE.to_owned()),
    }
}

/// Legacy `normalizeResponseFormat`.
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

/// Legacy `buildFishAudioSpeechPayload` over a validated speech body: the
/// `/v1/tts` JSON body, or the reason its options are refused. The options
/// live under `provider_options.fishaudio`; inline reference audio is refused
/// (Fish takes it only as MessagePack).
pub(crate) fn speech_payload(body: &Value) -> Result<Value, String> {
    let empty = Map::new();
    let options = body
        .get("provider_options")
        .and_then(Value::as_object)
        .and_then(|options| options.get(PROVIDER))
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    if options.contains_key("references") {
        return Err(REFERENCES_MESSAGE.to_owned());
    }
    let format = response_format(body.get("response_format"));
    if !FORMATS.contains(&format.as_str()) {
        return Err(format!(
            "response_format must be one of: {}",
            FORMATS.join(", ")
        ));
    }
    let mut payload = Map::new();
    payload.insert(
        "text".to_owned(),
        body.get("input").cloned().unwrap_or(Value::Null),
    );
    payload.insert("format".to_owned(), json!(format));
    // `options.reference_id ?? body.voice`
    let reference = options
        .get("reference_id")
        .filter(|value| !value.is_null())
        .or_else(|| body.get("voice"));
    if let Some(reference) = reference {
        payload.insert("reference_id".to_owned(), reference_id(reference)?);
    }
    // Legacy applyGenerationOptions, checked in its order.
    let values = [
        (
            "temperature",
            number_option(
                options.get("temperature"),
                "temperature",
                Some(0.0),
                Some(1.0),
                false,
            )?,
        ),
        (
            "top_p",
            number_option(options.get("top_p"), "top_p", Some(0.0), Some(1.0), false)?,
        ),
        (
            "chunk_length",
            number_option(
                options.get("chunk_length"),
                "chunk_length",
                Some(100.0),
                Some(300.0),
                true,
            )?,
        ),
        (
            "normalize",
            boolean_option(options.get("normalize"), "normalize")?,
        ),
        (
            "sample_rate",
            number_choice(options.get("sample_rate"), "sample_rate", &SAMPLE_RATES)?,
        ),
        (
            "mp3_bitrate",
            number_choice(options.get("mp3_bitrate"), "mp3_bitrate", &MP3_BITRATES)?,
        ),
        (
            "opus_bitrate",
            number_choice(options.get("opus_bitrate"), "opus_bitrate", &OPUS_BITRATES)?,
        ),
        (
            "latency",
            text_option(options.get("latency"), "latency", &LATENCY)?,
        ),
        (
            "max_new_tokens",
            number_option(
                options.get("max_new_tokens"),
                "max_new_tokens",
                Some(1.0),
                None,
                true,
            )?,
        ),
        (
            "repetition_penalty",
            number_option(
                options.get("repetition_penalty"),
                "repetition_penalty",
                Some(0.0),
                None,
                false,
            )?,
        ),
        (
            "min_chunk_length",
            number_option(
                options.get("min_chunk_length"),
                "min_chunk_length",
                Some(0.0),
                Some(100.0),
                true,
            )?,
        ),
        (
            "condition_on_previous_chunks",
            boolean_option(
                options.get("condition_on_previous_chunks"),
                "condition_on_previous_chunks",
            )?,
        ),
        (
            "early_stop_threshold",
            number_option(
                options.get("early_stop_threshold"),
                "early_stop_threshold",
                Some(0.0),
                Some(1.0),
                false,
            )?,
        ),
    ];
    for (key, value) in values {
        if let Some(value) = value {
            payload.insert(key.to_owned(), value);
        }
    }
    if let Some(features) = options.get("features") {
        let features = features
            .as_array()
            .map(Vec::as_slice)
            .and_then(trimmed_strings)
            .ok_or_else(|| "features must be an array of non-empty strings".to_owned())?;
        payload.insert("features".to_owned(), Value::Array(features));
    }
    // Legacy applyProsody: `body.speed ?? prosody.speed`.
    let prosody = match options.get("prosody") {
        None | Some(Value::Null) => None,
        Some(Value::Object(prosody)) => Some(prosody),
        Some(_) => return Err("prosody must be an object".to_owned()),
    };
    let speed = body
        .get("speed")
        .filter(|value| !value.is_null())
        .or_else(|| prosody.and_then(|prosody| prosody.get("speed")));
    let speed = number_option(speed, "prosody.speed", Some(0.5), Some(2.0), false)?;
    let volume = number_option(
        prosody.and_then(|prosody| prosody.get("volume")),
        "prosody.volume",
        Some(-20.0),
        Some(20.0),
        false,
    )?;
    let normalize_loudness = boolean_option(
        prosody.and_then(|prosody| prosody.get("normalize_loudness")),
        "prosody.normalize_loudness",
    )?;
    let mut shaped = Map::new();
    for (key, value) in [
        ("speed", speed),
        ("volume", volume),
        ("normalize_loudness", normalize_loudness),
    ] {
        if let Some(value) = value {
            shaped.insert(key.to_owned(), value);
        }
    }
    if !shaped.is_empty() {
        payload.insert("prosody".to_owned(), Value::Object(shaped));
    }
    Ok(Value::Object(payload))
}

/// The body of a Fish Audio speech attempt, or the legacy
/// `Fish Audio: <reason>` 400 message.
pub(crate) fn attempt_body(payload: &[u8]) -> Result<Vec<u8>, String> {
    let body = serde_json::from_slice::<Value>(payload)
        .map_err(|_| crate::audio_speech::INVALID_REQUEST.to_owned())?;
    let shaped = speech_payload(&body).map_err(|reason| format!("Fish Audio: {reason}"))?;
    serde_json::to_vec(&shaped).map_err(|_| crate::audio_speech::INVALID_REQUEST.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_payloads_follow_the_legacy_builder() {
        let oracle: Value = serde_json::from_str(include_str!("fish_audio_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let validated = crate::audio_speech::validated_body(&case["body"]).unwrap();
            let validated: Value = serde_json::from_slice(&validated).unwrap();
            let actual = speech_payload(&validated);
            match case.get("error") {
                Some(error) => assert_eq!(actual, Err(error.as_str().unwrap().to_owned())),
                None => assert_eq!(actual, Ok(case["result"].clone()), "{}", case["body"]),
            }
        }
    }

    #[test]
    fn attempts_carry_the_legacy_error_prefix_and_voice_base() {
        assert_eq!(
            attempt_body(br#"{"input":"hi","response_format":"flac"}"#),
            Err("Fish Audio: response_format must be one of: wav, pcm, mp3, opus".to_owned())
        );
        assert_eq!(api_base(TTS_URL), API_BASE);
        assert_eq!(api_base("http://127.0.0.1:9/v1/tts"), "http://127.0.0.1:9");
        assert_eq!(api_base("https://proxy.example/tts"), API_BASE);
    }
}
