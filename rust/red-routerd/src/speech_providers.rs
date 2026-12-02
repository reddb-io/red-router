//! Speech-only providers (legacy `audioRegistry` speech entries whose audio
//! passes through and the matching branches of `handleAudioSpeech`): Fish
//! Audio, Deepgram, ElevenLabs, Cartesia, Soniox and PlayHT.
//!
//! Such an account holds a static API key and its TTS endpoint (the legacy
//! registry's unless configured) under the explicit `openai-speech` protocol,
//! so only speech requests reach it. Each attempt sends the request its legacy
//! handler builds for the validated body: its own JSON body, URL (ElevenLabs'
//! voice path, Deepgram's model query) and authentication headers, which take
//! the place of the account's authentication scheme.

use crate::audio_speech::{js_trim, truthy, INVALID_REQUEST};
use axum::http::{HeaderMap, HeaderValue};
use serde_json::{json, Value};

const ELEVENLABS_DEFAULT_VOICE: &str = "21m00Tcm4TlvDq8ikWAM";
const ELEVENLABS_UNKNOWN_VOICE: &str = "Unknown ElevenLabs voice. Provide a real ElevenLabs voice_id, a supported OpenAI voice name (alloy, echo, fable, onyx, nova, shimmer), or a known ElevenLabs display name.";
const SONIOX_DEFAULT_VOICE: &str = "Adrian";
const SONIOX_DEFAULT_LANGUAGE: &str = "en";
const OPENAI_STOCK_VOICES: [&str; 13] = [
    "alloy", "ash", "ballad", "cedar", "coral", "echo", "fable", "marin", "nova", "onyx", "sage",
    "shimmer", "verse",
];
const PLAYHT_DEFAULT_VOICE: &str =
    "s3://voice-cloning-zero-shot/d9ff78ba-d016-47f6-b0ef-dd630f59414e/female-cs/manifest.json";

/// The legacy registry's TTS endpoint of a speech-only provider.
pub(crate) fn tts_url(provider: &str) -> Option<&'static str> {
    match provider {
        crate::fish_audio::PROVIDER => Some(crate::fish_audio::TTS_URL),
        "deepgram" => Some("https://api.deepgram.com/v1/speak"),
        "elevenlabs" => Some("https://api.elevenlabs.io/v1/text-to-speech"),
        "cartesia" => Some("https://api.cartesia.ai/tts/bytes"),
        "soniox" => Some("https://tts-rt.soniox.com/tts"),
        "playht" => Some("https://api.play.ht/api/v2/tts/stream"),
        _ => None,
    }
}

/// One speech attempt to a speech-only provider.
pub(crate) struct Attempt {
    /// The JSON body.
    pub(crate) body: Vec<u8>,
    /// The headers the provider authenticates and selects with.
    headers: Vec<(&'static str, String)>,
    /// A path segment after the TTS endpoint.
    path_segment: Option<String>,
    /// A query parameter on the TTS endpoint.
    query: Option<(&'static str, String)>,
}

impl Attempt {
    /// The attempt's URL from the account's TTS endpoint.
    pub(crate) fn apply_url(&self, url: &mut reqwest::Url) {
        if let Some(segment) = &self.path_segment {
            if let Ok(mut segments) = url.path_segments_mut() {
                segments.push(segment);
            }
        }
        if let Some((name, value)) = &self.query {
            url.query_pairs_mut().append_pair(name, value);
        }
    }

    /// The attempt's headers, or nothing when one is not a header value.
    pub(crate) fn header_map(&self) -> Option<HeaderMap> {
        let mut headers = HeaderMap::new();
        for (name, value) in &self.headers {
            let mut value = HeaderValue::from_str(value).ok()?;
            value.set_sensitive(true);
            headers.insert(*name, value);
        }
        Some(headers)
    }
}

/// Legacy `resolveElevenLabsVoiceId`.
fn elevenlabs_voice(voice: Option<&Value>) -> Option<String> {
    let voice = match voice {
        None | Some(Value::Null) => return Some(ELEVENLABS_DEFAULT_VOICE.to_owned()),
        Some(Value::String(voice)) => js_trim(voice),
        Some(_) => return None,
    };
    if voice.is_empty() {
        return Some(ELEVENLABS_DEFAULT_VOICE.to_owned());
    }
    let known = match voice.to_lowercase().as_str() {
        "alloy" | "rachel" => Some("21m00Tcm4TlvDq8ikWAM"),
        "echo" | "adam" => Some("pNInz6obpgDQGcFmaJgB"),
        "fable" | "brian" => Some("nPczCjzI2devNBz1zQrb"),
        "onyx" | "antoni" => Some("ErXwobaYiN019PkySvjV"),
        "nova" | "bella" => Some("EXAVITQu4vr4xnSDxMaL"),
        "shimmer" | "dorothy" => Some("ThT5KcBeYPX3keUQqHPh"),
        _ => None,
    };
    if let Some(known) = known {
        return Some(known.to_owned());
    }
    ((16..=32).contains(&voice.len()) && voice.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then(|| voice.to_owned())
}

/// Legacy `isValidPathSegment`.
fn valid_path_segment(segment: &str) -> bool {
    !segment.contains("..") && !segment.contains("//")
}

/// Legacy `resolveSonioxVoice`.
fn soniox_voice(voice: Option<&Value>) -> String {
    match voice.and_then(Value::as_str).map(js_trim) {
        Some(voice) if !voice.is_empty() && !OPENAI_STOCK_VOICES.contains(&voice) => {
            voice.to_owned()
        }
        _ => SONIOX_DEFAULT_VOICE.to_owned(),
    }
}

/// A field when JavaScript reads it as truthy, else the fallback.
fn or_default(value: Option<&Value>, fallback: Value) -> Value {
    value
        .filter(|value| truthy(value))
        .cloned()
        .unwrap_or(fallback)
}

/// The legacy request of a speech-only provider for a validated speech body,
/// the routed model and the account's key; `None` for any other provider, and
/// the legacy 400 message when the handler refuses the body.
pub(crate) fn attempt(
    provider: &str,
    payload: &[u8],
    model: &str,
    key: &str,
) -> Option<Result<Attempt, String>> {
    tts_url(provider)?;
    Some(build(provider, payload, model, key))
}

fn build(provider: &str, payload: &[u8], model: &str, key: &str) -> Result<Attempt, String> {
    let body = serde_json::from_slice::<Value>(payload).map_err(|_| INVALID_REQUEST.to_owned())?;
    let input = body.get("input").cloned().unwrap_or(Value::Null);
    let voice = body.get("voice");
    let mut path_segment = None;
    let mut query = None;
    let (headers, shaped) = match provider {
        // Legacy handleFishAudioSpeech: the model travels as a header.
        crate::fish_audio::PROVIDER => (
            vec![
                ("authorization", format!("Bearer {key}")),
                ("model", model.to_owned()),
            ],
            crate::fish_audio::speech_payload(&body)
                .map_err(|reason| format!("Fish Audio: {reason}"))?,
        ),
        // Legacy handleDeepgramSpeech: the model in the query, Token auth.
        "deepgram" => {
            query = Some(("model", model.to_owned()));
            (
                vec![("authorization", format!("Token {key}"))],
                json!({"text": input}),
            )
        }
        // Legacy handleElevenLabsSpeech: the resolved voice id in the path.
        "elevenlabs" => {
            if voice
                .and_then(Value::as_str)
                .is_some_and(|voice| !valid_path_segment(voice))
            {
                return Err("Invalid voice ID".to_owned());
            }
            let voice_id = elevenlabs_voice(voice).ok_or(ELEVENLABS_UNKNOWN_VOICE)?;
            path_segment = Some(voice_id);
            (
                vec![("xi-api-key", key.to_owned())],
                json!({"text": input, "model_id": model}),
            )
        }
        // Legacy handleCartesiaSpeech.
        "cartesia" => {
            let output_format =
                if body.get("response_format").and_then(Value::as_str) == Some("wav") {
                    json!({"container": "wav", "sample_rate": 44100})
                } else {
                    json!({"container": "mp3", "bit_rate": 128000, "sample_rate": 44100})
                };
            let mut shaped = json!({
                "model_id": model,
                "transcript": input,
                "output_format": output_format,
            });
            if let Some(voice) = voice.filter(|voice| truthy(voice)) {
                shaped["voice"] = json!({"mode": "id", "id": voice});
            }
            (
                vec![
                    ("x-api-key", key.to_owned()),
                    ("cartesia-version", "2024-06-10".to_owned()),
                ],
                shaped,
            )
        }
        // Legacy handleSonioxSpeech.
        "soniox" => {
            let format = body
                .get("response_format")
                .and_then(Value::as_str)
                .unwrap_or("mp3");
            let audio_format = if format == "pcm" { "pcm_s16le" } else { format };
            let language = body
                .get("language")
                .and_then(Value::as_str)
                .map(js_trim)
                .filter(|language| !language.is_empty())
                .unwrap_or(SONIOX_DEFAULT_LANGUAGE);
            (
                vec![("authorization", format!("Bearer {key}"))],
                json!({
                    "text": input,
                    "model": model,
                    "language": language,
                    "voice": soniox_voice(voice),
                    "audio_format": audio_format,
                }),
            )
        }
        // Legacy handlePlayHtSpeech: the key is stored as `userId:apiKey`.
        "playht" => {
            let mut parts = key.split(':');
            let user = parts.next().unwrap_or_default();
            let api_key = parts
                .next()
                .filter(|api_key| !api_key.is_empty())
                .unwrap_or(key);
            let engine = if model.is_empty() {
                "PlayDialog"
            } else {
                model
            };
            (
                vec![
                    ("accept", "audio/mpeg".to_owned()),
                    ("x-user-id", user.to_owned()),
                    ("authorization", format!("Bearer {api_key}")),
                ],
                json!({
                    "text": input,
                    "voice": or_default(voice, json!(PLAYHT_DEFAULT_VOICE)),
                    "voice_engine": engine,
                    "output_format": or_default(body.get("response_format"), json!("mp3")),
                    "speed": or_default(body.get("speed"), json!(1)),
                }),
            )
        }
        _ => return Err(INVALID_REQUEST.to_owned()),
    };
    Ok(Attempt {
        body: serde_json::to_vec(&shaped).map_err(|_| INVALID_REQUEST.to_owned())?,
        headers,
        path_segment,
        query,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_follow_the_legacy_handlers() {
        let oracle: Value =
            serde_json::from_str(include_str!("speech_providers_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let provider = case["provider"].as_str().unwrap();
            let payload = serde_json::to_vec(&case["body"]).unwrap();
            let built = attempt(
                provider,
                &payload,
                case["model"].as_str().unwrap(),
                case["key"].as_str().unwrap(),
            )
            .unwrap();
            let Some(request) = case.get("request") else {
                assert_eq!(case["status"], 400, "{case}");
                assert_eq!(
                    built.err().as_deref(),
                    case["message"].as_str(),
                    "{}",
                    case["body"]
                );
                continue;
            };
            let built = built.unwrap();
            let mut url = reqwest::Url::parse(tts_url(provider).unwrap()).unwrap();
            built.apply_url(&mut url);
            assert_eq!(url.as_str(), request["url"].as_str().unwrap(), "{case}");
            assert_eq!(
                serde_json::from_slice::<Value>(&built.body).unwrap(),
                request["body"],
                "{case}"
            );
            let mut expected = request["headers"].as_object().unwrap().clone();
            // The daemon sends its JSON content type with every attempt.
            expected.remove("content-type");
            let actual = built
                .header_map()
                .unwrap()
                .iter()
                .map(|(name, value)| {
                    (
                        name.as_str().to_owned(),
                        json!(value.to_str().unwrap().to_owned()),
                    )
                })
                .collect::<serde_json::Map<_, _>>();
            assert_eq!(actual, expected, "{case}");
        }
    }

    #[test]
    fn fish_audio_attempts_carry_the_legacy_error_prefix() {
        let refused = attempt(
            crate::fish_audio::PROVIDER,
            br#"{"input":"hi","response_format":"flac"}"#,
            "s1",
            "k",
        )
        .unwrap();
        assert_eq!(
            refused.err().as_deref(),
            Some("Fish Audio: response_format must be one of: wav, pcm, mp3, opus")
        );
        assert!(attempt("openai", b"{}", "tts-1", "k").is_none());
    }
}
