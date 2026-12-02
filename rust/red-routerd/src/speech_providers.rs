//! Speech-only providers (legacy `audioRegistry` speech entries whose audio
//! passes through and the matching branches of `handleAudioSpeech`): Fish
//! Audio, Deepgram, ElevenLabs, Cartesia, Soniox, PlayHT and Inworld, and the
//! speech of the Hyperbolic, NVIDIA and Hugging Face chat accounts.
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
        "inworld" => flow_url("inworld"),
        _ => None,
    }
}

/// The most audio bytes a shaped speech answer may carry.
const MAX_SPEECH_ANSWER: usize = 64 * 1024 * 1024;
const SPEECH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// The legacy registry's endpoint of a speech provider whose request or
/// answer the router shapes itself (`handleAudioSpeech` branches
/// `hyperbolic`, `nvidia-tts`, `huggingface-tts` and `inworld`).
fn flow_url(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "hyperbolic" => "https://api.hyperbolic.xyz/v1/audio/generation",
        "nvidia" => "https://integrate.api.nvidia.com/v1/audio/speech",
        "huggingface" => "https://api-inference.huggingface.co/models",
        "inworld" => "https://api.inworld.ai/tts/v1/voice",
        _ => return None,
    })
}

/// Whether a chat account of the provider also speaks, at the legacy
/// registry's endpoint with its key.
pub(crate) fn chat_account_speaks(provider: &str) -> bool {
    matches!(provider, "hyperbolic" | "nvidia" | "huggingface")
}

/// How a shaped speech answer becomes the audio.
#[derive(Debug, PartialEq)]
enum Shape {
    /// The audio passes through with the provider's type, else this one.
    Stream(&'static str),
    /// Hyperbolic: `{audio: "<base64>"}`.
    HyperbolicBase64,
    /// Inworld: `{audioContent: "<base64>", contentType}`, else this type.
    InworldBase64(&'static str),
}

/// One speech exchange the router runs itself.
pub(crate) struct Flow {
    url: String,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
    shape: Shape,
}

/// The legacy request of a shaped speech provider for a validated speech
/// body; `None` for any other provider, and the legacy 400 message when the
/// handler refuses the body. An Inworld account speaks at its own endpoint.
pub(crate) fn flow(
    provider: &str,
    payload: &[u8],
    model: &str,
    key: &str,
    upstream: &reqwest::Url,
) -> Option<Result<Flow, String>> {
    let registry = flow_url(provider)?;
    Some(build_flow(
        provider, registry, payload, model, key, upstream,
    ))
}

fn build_flow(
    provider: &str,
    registry: &str,
    payload: &[u8],
    model: &str,
    key: &str,
    upstream: &reqwest::Url,
) -> Result<Flow, String> {
    let body = serde_json::from_slice::<Value>(payload).map_err(|_| INVALID_REQUEST.to_owned())?;
    let input = body
        .get("input")
        .cloned()
        .unwrap_or(Value::Null)
        .to_string();
    let voice = body.get("voice").filter(|voice| truthy(voice));
    let bearer = vec![
        ("content-type", "application/json".to_owned()),
        ("authorization", format!("Bearer {key}")),
    ];
    let (url, headers, shaped, shape) = match provider {
        // Legacy handleHyperbolicSpeech.
        "hyperbolic" => (
            registry.to_owned(),
            bearer,
            format!("{{\"text\":{input}}}"),
            Shape::HyperbolicBase64,
        ),
        // Legacy handleNvidiaTtsSpeech.
        "nvidia" => (
            registry.to_owned(),
            bearer,
            format!(
                "{{\"input\":{{\"text\":{input}}},\"voice\":{},\"model\":{}}}",
                voice.cloned().unwrap_or_else(|| json!("default")),
                json!(model)
            ),
            Shape::Stream("audio/wav"),
        ),
        // Legacy handleHuggingFaceTtsSpeech: the model in the path.
        "huggingface" => {
            if !valid_path_segment(model) {
                return Err("Invalid model ID".to_owned());
            }
            (
                format!("{registry}/{model}"),
                bearer,
                format!("{{\"inputs\":{input}}}"),
                Shape::Stream("audio/wav"),
            )
        }
        // Legacy handleInworldSpeech: Basic authentication, the encoding of
        // the requested format.
        "inworld" => {
            let format = body
                .get("response_format")
                .and_then(Value::as_str)
                .map_or_else(|| "mp3".to_owned(), str::to_lowercase);
            let (encoding, mime) = match format.as_str() {
                "mp3" => ("MP3", "audio/mpeg"),
                "wav" => ("WAV", "audio/wav"),
                "opus" => ("OPUS", "audio/opus"),
                "pcm" => ("PCM", "audio/pcm"),
                _ => {
                    return Err(
                        "Inworld TTS supports response_format mp3, wav, opus, or pcm only"
                            .to_owned(),
                    )
                }
            };
            let voice = voice.map_or_else(String::new, |voice| format!("\"voiceId\":{voice},"));
            (
                upstream.as_str().to_owned(),
                vec![
                    ("content-type", "application/json".to_owned()),
                    ("authorization", format!("Basic {key}")),
                ],
                format!(
                    "{{\"text\":{input},{voice}\"modelId\":{},\"audioConfig\":{{\"audioEncoding\":\"{encoding}\"}}}}",
                    json!(model)
                ),
                Shape::InworldBase64(mime),
            )
        }
        _ => return Err(INVALID_REQUEST.to_owned()),
    };
    Ok(Flow {
        url,
        headers,
        body: shaped.into_bytes(),
        shape,
    })
}

/// `atob`: standard base64, padding optional, ASCII white space ignored.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let compact: String = text
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\u{c}' | '\r'))
        .collect();
    engine.decode(compact).ok()
}

/// The audio and its type from a successful answer, or `None` when the
/// legacy handler would throw (an answer that is not the JSON it reads).
fn shaped_audio(
    shape: &Shape,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> Option<(String, Vec<u8>)> {
    match shape {
        Shape::Stream(fallback) => Some((
            content_type
                .filter(|value| !value.is_empty())
                .unwrap_or(fallback)
                .to_owned(),
            body,
        )),
        Shape::HyperbolicBase64 => {
            let data: Value = serde_json::from_slice(&body).ok()?;
            let audio = decode_base64(data.get("audio")?.as_str()?)?;
            Some(("audio/mpeg".to_owned(), audio))
        }
        Shape::InworldBase64(fallback) => {
            let data: Value = serde_json::from_slice(&body).ok()?;
            let audio = match data.get("audioContent") {
                None | Some(Value::Null) => Vec::new(),
                Some(value) => decode_base64(value.as_str()?)?,
            };
            let mime = data
                .get("contentType")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or(fallback);
            Some((mime.to_owned(), audio))
        }
    }
}

/// Run a shaped speech exchange through the SSRF-checked direct client: the
/// audio as a provider answer, a failed call's status and text as is (the
/// speech route answers it like `upstreamErrorResponse`), and `Err(false)`
/// (a transport failure) where the legacy handler would throw.
pub(crate) async fn execute(flow: Flow, allow_private: bool) -> Result<reqwest::Response, bool> {
    let url = reqwest::Url::parse(&flow.url).map_err(|_| false)?;
    let client = crate::control_plane::search::direct_client(&url, allow_private)
        .await
        .ok_or(false)?;
    let mut request = client.post(url).timeout(SPEECH_TIMEOUT).body(flow.body);
    for (name, value) in flow.headers {
        request = request.header(name, value);
    }
    let mut response = request.send().await.map_err(|error| error.is_timeout())?;
    let status = response.status();
    let content_type = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.is_timeout())? {
        if body.len().saturating_add(chunk.len()) > MAX_SPEECH_ANSWER {
            return Err(false);
        }
        body.extend_from_slice(&chunk);
    }
    let (status, content_type, body) = if status.is_success() {
        let (mime, audio) =
            shaped_audio(&flow.shape, content_type.as_deref(), body).ok_or(false)?;
        (axum::http::StatusCode::OK, mime, audio)
    } else {
        (status, "application/json".to_owned(), body)
    };
    let mut built = axum::http::Response::new(reqwest::Body::from(body));
    *built.status_mut() = status;
    if let Ok(value) = HeaderValue::from_str(&content_type) {
        built
            .headers_mut()
            .insert(axum::http::header::CONTENT_TYPE, value);
    }
    Ok(reqwest::Response::from(built))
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
    fn shaped_speech_follows_the_legacy_handlers() {
        use base64::Engine as _;
        let oracle: Value = serde_json::from_str(include_str!("speech_flows_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let provider = case["provider"].as_str().unwrap();
            let mut body = case["body"].clone();
            body["model"] = json!(format!("{provider}/{}", case["model"].as_str().unwrap()));
            let upstream = reqwest::Url::parse(case["base"].as_str().unwrap()).unwrap();
            let built = flow(
                provider,
                &serde_json::to_vec(&body).unwrap(),
                case["model"].as_str().unwrap(),
                "secret",
                &upstream,
            )
            .unwrap();
            let result = &case["result"];
            let requests = case["requests"].as_array().unwrap();
            let Some(request) = requests.first() else {
                assert_eq!(result["status"], 400, "{case}");
                let message: Value =
                    serde_json::from_str(result["body"].as_str().unwrap()).unwrap();
                assert_eq!(built.err().as_deref(), message["error"]["message"].as_str());
                continue;
            };
            let built = built.unwrap();
            assert_eq!(built.url, request["url"].as_str().unwrap(), "{case}");
            assert_eq!(
                String::from_utf8(built.body.clone()).unwrap(),
                request["body"].as_str().unwrap(),
                "{case}"
            );
            let headers: serde_json::Map<String, Value> = built
                .headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), json!(value)))
                .collect();
            assert_eq!(Value::Object(headers), request["headers"], "{case}");
            let answer = &case["responses"][0];
            if answer["status"] != 200 {
                continue;
            }
            let (mime, audio) = shaped_audio(
                &built.shape,
                answer["type"].as_str(),
                answer["body"].as_str().unwrap().as_bytes().to_vec(),
            )
            .unwrap();
            assert_eq!(mime, result["type"].as_str().unwrap(), "{case}");
            assert_eq!(
                base64::engine::general_purpose::STANDARD.encode(audio),
                result["body"].as_str().unwrap(),
                "{case}"
            );
        }
        assert!(chat_account_speaks("nvidia") && !chat_account_speaks("inworld"));
        assert_eq!(decode_base64("SGk").as_deref(), Some(b"Hi".as_slice()));
        assert!(flow(
            "openai",
            b"{}",
            "tts-1",
            "k",
            &reqwest::Url::parse("https://a.example").unwrap()
        )
        .is_none());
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
