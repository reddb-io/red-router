//! Speech-only providers (legacy `audioRegistry` speech entries whose audio
//! passes through and the matching branches of `handleAudioSpeech`): Fish
//! Audio, Deepgram, ElevenLabs, Cartesia, Soniox, PlayHT, Inworld and AWS
//! Polly, the speech of the Hyperbolic, NVIDIA, Hugging Face, Gemini, MiniMax
//! and Xiaomi MiMo chat accounts, and the speech of Kie media accounts.
//!
//! Such an account holds a static API key and its TTS endpoint (the legacy
//! registry's unless configured) under the explicit `openai-speech` protocol,
//! so only speech requests reach it. Each attempt sends the request its legacy
//! handler builds for the validated body: its own JSON body, URL (ElevenLabs'
//! voice path, Deepgram's model query) and authentication headers, which take
//! the place of the account's authentication scheme.
//!
//! The shaped providers run the legacy handler's exchange themselves through
//! the SSRF-checked direct client ([`execute`]): Gemini's inline PCM becomes
//! WAV, MiniMax answers hex audio, MiMo base64 audio in a chat answer, Kie a
//! task that is polled and whose audio is downloaded (never from a private
//! host), and an AWS Polly account signs its request with SigV4 (its key is
//! `accessKeyId:secretAccessKey[:sessionToken]`, the region the endpoint's).
//! The exchanges replay the oracle `speech-flows` exactly; serde keeps JSON
//! object keys sorted, so a provider answer naming several audio URLs in
//! unnamed fields may find another one first than the legacy scan.
//!
//! The local and keyless engines are speech-only accounts too: a self-hosted
//! OpenAI-compatible TTS server (`selfhosted-tts`, the default body at the
//! server's full speech URL), Coqui and Tortoise servers at their configured
//! URL, gTTS (Google Translate's `batchexecute` RPC, one call per 100 UTF-16
//! units of text and the MP3 parts joined), Edge TTS (the Bing translator
//! token page, then SSML posted to `tfettts`, retried once with a fresh token
//! on a 429 or 403; the legacy token cache is not kept) and the operator's
//! own device ([`crate::local_device_tts`]). A plain HTTP engine URL is
//! reached only at a private address, which needs the daemon's private-target
//! setting unless it is a literal loopback address.

use crate::audio_speech::{js_string, js_trim, truthy, INVALID_REQUEST};
use axum::http::{HeaderMap, HeaderValue};
use serde_json::{json, Map, Value};
use std::time::Duration;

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
        AWS_POLLY => flow_url(AWS_POLLY),
        SELF_HOSTED_TTS | GTTS | EDGE_TTS | LOCAL_DEVICE => flow_url(provider),
        // The legacy registry's `localhost`, as a literal loopback address so
        // an account works without the private-target setting.
        COQUI => Some("http://127.0.0.1:5002/api/tts"),
        TORTOISE => Some("http://127.0.0.1:5000/api/tts"),
        _ => None,
    }
}

/// The legacy self-hosted OpenAI-compatible TTS provider.
pub(crate) const SELF_HOSTED_TTS: &str = "selfhosted-tts";
/// The legacy Coqui TTS server provider.
pub(crate) const COQUI: &str = "coqui";
/// The legacy Tortoise TTS server provider.
pub(crate) const TORTOISE: &str = "tortoise";
/// The legacy Google Translate TTS provider.
pub(crate) const GTTS: &str = "gtts";
/// The legacy Edge TTS (Bing translator) provider.
pub(crate) const EDGE_TTS: &str = "edge-tts";
/// The legacy local device TTS provider.
pub(crate) const LOCAL_DEVICE: &str = "local-device";
/// The keyless engines: their accounts carry no credential.
pub(crate) fn keyless(provider: &str) -> bool {
    matches!(provider, COQUI | TORTOISE | GTTS | EDGE_TTS | LOCAL_DEVICE)
}

/// Legacy `resolveSelfhostedSpeechUrl`: a self-hosted TTS connection's
/// `baseUrl` (the server root) with `/v1/audio/speech` appended unless it
/// already names it; `None` when it is blank.
pub(crate) fn self_hosted_speech_url(base: &str) -> Option<String> {
    let base = js_trim(base).trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    Some(if base.ends_with("/v1/audio/speech") {
        base.to_owned()
    } else {
        format!("{base}/v1/audio/speech")
    })
}

/// Legacy gTTS executor constants.
const GTTS_MAX_UNITS: usize = 100;
const GTTS_RPC_ID: &str = "jQ1olc";
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";
/// Legacy Edge TTS executor constants.
const EDGE_DEFAULT_VOICE: &str = "vi-VN-HoaiMyNeural";
const EDGE_TOKEN_URL: &str = "https://www.bing.com/translator";
const EDGE_QUERY: &str = "isVertical=1&&IG=1&IID=translator.5023&SFX=1";
const EDGE_MIN_AUDIO: usize = 1024;

/// The most audio bytes a shaped speech answer may carry.
const MAX_SPEECH_ANSWER: usize = 64 * 1024 * 1024;
const SPEECH_TIMEOUT: Duration = Duration::from_secs(120);
const JSON_TYPE: &str = "application/json";
/// Legacy `pollKieAudioResult`: `kieExecutor.pollTask` every two seconds for
/// at most a minute.
const KIE_POLL_INTERVAL: Duration = Duration::from_secs(2);
const KIE_POLL_DEADLINE: Duration = Duration::from_secs(60);
const KIE_IMAGE_EXTENSIONS: [&str; 6] = ["jpg", "jpeg", "png", "webp", "gif", "svg"];
/// Legacy `findAudioUrlDeep`: the keys read before any other field.
const KIE_AUDIO_KEYS: [&str; 8] = [
    "audio_url",
    "audioUrl",
    "stream_audio_url",
    "streamAudioUrl",
    "resultUrl",
    "url",
    "downloadUrl",
    "resultUrls",
];
/// The AWS Polly speech-only provider.
pub(crate) const AWS_POLLY: &str = "aws-polly";
/// Legacy `audioRegistry`: Gemini TTS is registered as `google` and runs on
/// the gemini account's key (`credentialProviderId: "gemini"`).
pub(crate) const GEMINI_SPEECH_ALIAS: &str = "google";
/// AWS SigV4 `awsEncode`: `encodeURIComponent` that also escapes `!'()*`.
const AWS_UNRESERVED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// The legacy registry's endpoint of a speech provider whose request or
/// answer the router shapes itself (`handleAudioSpeech` branches
/// `hyperbolic`, `nvidia-tts`, `huggingface-tts`, `inworld`, `gemini-tts`,
/// `minimax-tts`, `xiaomi-mimo-tts`, `kie-audio` and `aws-polly`).
fn flow_url(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "hyperbolic" => "https://api.hyperbolic.xyz/v1/audio/generation",
        "nvidia" => "https://integrate.api.nvidia.com/v1/audio/speech",
        "huggingface" => "https://api-inference.huggingface.co/models",
        "inworld" => "https://api.inworld.ai/tts/v1/voice",
        "gemini" => "https://generativelanguage.googleapis.com/v1beta/models",
        "minimax" => "https://api.minimax.io/v1/t2a_v2",
        "xiaomi-mimo" => "https://api.xiaomimimo.com/v1/chat/completions",
        "xiaomi-mimo-token-plan" => "https://token-plan-sgp.xiaomimimo.com/v1/chat/completions",
        "kie" => "https://api.kie.ai",
        AWS_POLLY => "https://polly.us-east-1.amazonaws.com",
        // Legacy vertexGenerateSpeech: the account's publisher model (vertex_flow).
        "vertex" => crate::vertex::EXPRESS_GEMINI_BASE_URL,
        SELF_HOSTED_TTS => "http://127.0.0.1:8880/v1/audio/speech",
        COQUI => "http://localhost:5002/api/tts",
        TORTOISE => "http://localhost:5000/api/tts",
        GTTS => "https://translate.google.com/_/TranslateWebserverUi/data/batchexecute",
        EDGE_TTS => "https://www.bing.com/tfettts",
        // A marker the account keeps; nothing is fetched.
        LOCAL_DEVICE => "http://127.0.0.1/local-device",
        _ => return None,
    })
}

/// Whether an attempt on the provider runs a shaped speech exchange.
pub(crate) fn shapes(provider: &str) -> bool {
    flow_url(provider).is_some()
}

/// Whether a chat account of the provider also speaks, at the legacy
/// registry's endpoint (a MiMo account at its own chat endpoint) with its key.
pub(crate) fn chat_account_speaks(provider: &str) -> bool {
    matches!(
        provider,
        "hyperbolic"
            | "nvidia"
            | "huggingface"
            | "gemini"
            | "vertex"
            | "minimax"
            | "xiaomi-mimo"
            | "xiaomi-mimo-token-plan"
    )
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
    /// Gemini: the inline PCM of a `generateContent` answer, as WAV.
    GeminiPcm,
    /// Vertex: the inline PCM of a `generateContent` answer as WAV; a failed
    /// call is the handler's own error (legacy `vertexError`).
    VertexPcm,
    /// MiniMax: hex audio in a `base_resp` envelope.
    MinimaxHex,
    /// Xiaomi MiMo: audio passed through, or base64 in a chat answer, of
    /// this type.
    Mimo(&'static str),
    /// Kie: the `createTask` answer, then the record polling and the audio
    /// download.
    Kie {
        status_url: String,
        authorization: String,
    },
    /// gTTS: one `batchexecute` call per body, the MP3 parts joined.
    Gtts(Vec<String>),
    /// Edge TTS: the Bing token page, then the SSML synthesis.
    Edge { text: String, voice: String },
    /// The operator's device, with the voice when one is named.
    LocalDevice(Option<String>),
}

/// A shaped request: its URL, headers, body and answer shape.
type Shaped = (String, Vec<(&'static str, String)>, String, Shape);

/// One speech exchange the router runs itself.
pub(crate) struct Flow {
    url: String,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
    shape: Shape,
}

/// The legacy request of a shaped speech provider for a validated speech
/// body; `None` for any other provider, and the legacy status and message
/// when the handler refuses the body. Inworld, MiMo, Kie and AWS Polly
/// accounts speak at their own endpoint.
pub(crate) fn flow(
    provider: &str,
    payload: &[u8],
    model: &str,
    key: &str,
    upstream: &reqwest::Url,
) -> Option<Result<Flow, (u16, String)>> {
    let registry = flow_url(provider)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or_default()
        });
    Some(build_flow(
        provider, registry, payload, model, key, upstream, now,
    ))
}

/// Legacy `vertexGenerateSpeech`: the account's publisher model called with
/// its bearer (on the regional host) or its Express key (in the query).
pub(crate) fn vertex_flow(
    payload: &[u8],
    model: &str,
    key: &str,
    query_key: bool,
    upstream: &reqwest::Url,
) -> Result<Flow, (u16, String)> {
    let body = serde_json::from_slice::<Value>(payload).map_err(|_| invalid(INVALID_REQUEST))?;
    let (url, headers) =
        crate::vertex::media_request(upstream, key, query_key, model, "generateContent")
            .map_err(|message| (500, format!("Speech request failed: {message}")))?;
    let input = body.get("input").cloned().unwrap_or(Value::Null);
    Ok(Flow {
        url,
        headers,
        body: crate::vertex::speech_body(&input, body.get("voice"))
            .to_string()
            .into_bytes(),
        shape: Shape::VertexPcm,
    })
}

fn invalid(message: &str) -> (u16, String) {
    (400, message.to_owned())
}

/// Legacy `getStringValue`: a string with content, trimmed.
fn string_value(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
}

/// JavaScript `a || b`.
fn either<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    first.filter(|value| truthy(value)).or(second)
}

/// A number field when it is one (`typeof value === "number"`), else the
/// default.
fn number_or(value: Option<&Value>, fallback: Value) -> Value {
    value
        .filter(|value| value.is_number())
        .cloned()
        .unwrap_or(fallback)
}

fn build_flow(
    provider: &str,
    registry: &str,
    payload: &[u8],
    model: &str,
    key: &str,
    upstream: &reqwest::Url,
    now: i64,
) -> Result<Flow, (u16, String)> {
    let body = serde_json::from_slice::<Value>(payload).map_err(|_| invalid(INVALID_REQUEST))?;
    let input_value = body.get("input").cloned().unwrap_or(Value::Null);
    let input = input_value.to_string();
    let voice = body.get("voice").filter(|voice| truthy(voice));
    let bearer = vec![
        ("content-type", JSON_TYPE.to_owned()),
        ("authorization", format!("Bearer {key}")),
    ];
    let (url, headers, shaped, shape): Shaped = match provider {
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
                return Err(invalid("Invalid model ID"));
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
                    return Err(invalid(
                        "Inworld TTS supports response_format mp3, wav, opus, or pcm only",
                    ))
                }
            };
            let voice = voice.map_or_else(String::new, |voice| format!("\"voiceId\":{voice},"));
            (
                upstream.as_str().to_owned(),
                vec![
                    ("content-type", JSON_TYPE.to_owned()),
                    ("authorization", format!("Basic {key}")),
                ],
                format!(
                    "{{\"text\":{input},{voice}\"modelId\":{},\"audioConfig\":{{\"audioEncoding\":\"{encoding}\"}}}}",
                    json!(model)
                ),
                Shape::InworldBase64(mime),
            )
        }
        // Legacy handleGeminiTtsSpeech (`geminiGenerateSpeech`): the API key
        // header, the trimmed voice or Kore.
        "gemini" => {
            let voice = string_value(body.get("voice")).unwrap_or("Kore");
            let encoded = percent_encoding::utf8_percent_encode(
                model,
                crate::control_plane::files_api::URI_COMPONENT,
            );
            (
                format!("{registry}/{encoded}:generateContent"),
                vec![
                    ("content-type", JSON_TYPE.to_owned()),
                    ("x-goog-api-key", key.to_owned()),
                ],
                json!({
                    "contents": [{"parts": [{"text": input_value}]}],
                    "generationConfig": {
                        "responseModalities": ["AUDIO"],
                        "speechConfig": {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": voice}}},
                    },
                })
                .to_string(),
                Shape::GeminiPcm,
            )
        }
        // Legacy handleMinimaxSpeech: T2A v2 with hex output.
        "minimax" => {
            let voice = body
                .get("voice")
                .and_then(Value::as_str)
                .filter(|voice| !voice.is_empty())
                .unwrap_or("English_expressive_narrator");
            let model = if model.is_empty() {
                "speech-2.8-hd"
            } else {
                model
            };
            (
                registry.to_owned(),
                bearer,
                json!({
                    "model": model,
                    "text": input_value,
                    "stream": false,
                    "language_boost": "auto",
                    "output_format": "hex",
                    "voice_setting": {
                        "voice_id": voice,
                        "speed": number_or(body.get("speed"), json!(1)),
                        "vol": 1,
                        "pitch": 0,
                    },
                    "audio_setting": {"sample_rate": 32000, "bitrate": 128000, "format": "mp3", "channel": 1},
                })
                .to_string(),
                Shape::MinimaxHex,
            )
        }
        // Legacy handleXiaomiMimoSpeech: chat/completions with an audio
        // config, at the account's chat endpoint.
        "xiaomi-mimo" | "xiaomi-mimo-token-plan" => {
            let mime = mimo_mime(body.get("response_format")).ok_or_else(|| {
                invalid("Xiaomi MiMo TTS supports response_format mp3 or wav only")
            })?;
            (
                mimo_url(upstream),
                bearer,
                json!({
                    "model": model,
                    "messages": [{"role": "assistant", "content": input_value}],
                    "audio": {"format": mime, "voice": voice.cloned().unwrap_or_else(|| json!("mimo_default"))},
                })
                .to_string(),
                Shape::Mimo(mime),
            )
        }
        // Legacy handleKieAudioSpeech: an ElevenLabs task on the account's
        // API base.
        "kie" => {
            let base = upstream.as_str().trim_end_matches('/');
            let empty = Map::new();
            let object = body.as_object().unwrap_or(&empty);
            let or_empty = |name: &str| {
                body.get(name)
                    .filter(|value| truthy(value))
                    .cloned()
                    .unwrap_or_else(|| json!(""))
            };
            let task = json!({
                "model": model,
                "callBackUrl": crate::media_providers::kie_callback(object),
                "input": {
                    "text": input_value,
                    "voice": kie_voice(body.get("voice")),
                    "stability": number_or(body.get("stability"), json!(0.5)),
                    "similarity_boost": number_or(body.get("similarity_boost"), json!(0.75)),
                    "style": number_or(body.get("style"), json!(0)),
                    "speed": number_or(body.get("speed"), json!(1)),
                    "timestamps": body.get("timestamps") == Some(&Value::Bool(true)),
                    "previous_text": or_empty("previous_text"),
                    "next_text": or_empty("next_text"),
                    "language_code": or_empty("language_code"),
                },
            });
            let authorization = format!("Bearer {key}");
            (
                format!("{base}/api/v1/jobs/createTask"),
                vec![
                    ("authorization", authorization.clone()),
                    ("content-type", JSON_TYPE.to_owned()),
                ],
                task.to_string(),
                Shape::Kie {
                    status_url: format!("{base}/api/v1/jobs/recordInfo"),
                    authorization,
                },
            )
        }
        AWS_POLLY => polly(&body, model, key, upstream, now)?,
        // Legacy default branch for selfhosted-tts: the OpenAI-compatible
        // body at the server's speech URL, the key as a bearer token.
        SELF_HOSTED_TTS => {
            let shaped = crate::audio_speech::attempt_body(payload, model)
                .map_err(invalid)
                .map(|shaped| String::from_utf8_lossy(&shaped).into_owned())?;
            let mut headers = vec![("content-type", JSON_TYPE.to_owned())];
            if !key.is_empty() {
                headers.push(("authorization", format!("Bearer {key}")));
            }
            (
                upstream.as_str().to_owned(),
                headers,
                shaped,
                Shape::Stream("audio/mpeg"),
            )
        }
        // Legacy handleCoquiSpeech: `{text, speaker_id}`, no authentication.
        COQUI => {
            let mut shaped = json!({"text": input_value});
            if let Some(voice) = voice {
                shaped["speaker_id"] = voice.clone();
            }
            (
                upstream.as_str().to_owned(),
                vec![("content-type", JSON_TYPE.to_owned())],
                shaped.to_string(),
                Shape::Stream("audio/wav"),
            )
        }
        // Legacy handleTortoiseSpeech: `{text, voice}`, the voice `random`
        // unless named.
        TORTOISE => (
            upstream.as_str().to_owned(),
            vec![("content-type", JSON_TYPE.to_owned())],
            json!({"text": input_value, "voice": voice.cloned().unwrap_or_else(|| json!("random"))})
                .to_string(),
            Shape::Stream("audio/wav"),
        ),
        // Legacy handleGttsSpeech: the voice (else the model unless
        // `default`) is the language.
        GTTS => {
            let model_value = json!(model);
            let lang = gtts_lang(voice.or_else(|| (model != "default").then_some(&model_value)));
            let chunks = gtts_chunks(body.get("input").and_then(Value::as_str).unwrap_or_default());
            if chunks.is_empty() {
                return Err(invalid("gTTS requires non-empty input text"));
            }
            (
                upstream.as_str().to_owned(),
                vec![
                    (
                        "content-type",
                        "application/x-www-form-urlencoded;charset=utf-8".to_owned(),
                    ),
                    ("user-agent", BROWSER_USER_AGENT.to_owned()),
                    ("referer", "http://translate.google.com/".to_owned()),
                ],
                String::new(),
                Shape::Gtts(
                    chunks
                        .iter()
                        .map(|chunk| gtts_rpc_body(chunk, &lang))
                        .collect(),
                ),
            )
        }
        // Legacy handleEdgeTtsSpeech: the trimmed voice, else the legacy
        // fork's default.
        EDGE_TTS => {
            let mut base = upstream.clone();
            base.set_query(None);
            let voice = body
                .get("voice")
                .and_then(Value::as_str)
                .map(js_trim)
                .filter(|voice| !voice.is_empty())
                .unwrap_or(EDGE_DEFAULT_VOICE);
            (
                format!("{base}?{EDGE_QUERY}"),
                Vec::new(),
                String::new(),
                Shape::Edge {
                    text: body
                        .get("input")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    voice: voice.to_owned(),
                },
            )
        }
        // Legacy handleLocalDeviceSpeech, behind the operator's setting.
        LOCAL_DEVICE => {
            let text = body
                .get("input")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(refused) = crate::local_device_tts::refusal(
                crate::local_device_tts::enabled(),
                crate::local_device_tts::SUPPORTED_PLATFORM,
                text,
            ) {
                return Err(refused);
            }
            let voice = body
                .get("voice")
                .and_then(Value::as_str)
                .map(js_trim)
                .filter(|voice| !voice.is_empty())
                .map(str::to_owned);
            (
                String::new(),
                Vec::new(),
                text.to_owned(),
                Shape::LocalDevice(voice),
            )
        }
        _ => return Err(invalid(INVALID_REQUEST)),
    };
    Ok(Flow {
        url,
        headers,
        body: shaped.into_bytes(),
        shape,
    })
}

/// A UTF-16 unit JavaScript's `\s` and `trim` treat as white space.
fn js_space_unit(unit: u16) -> bool {
    matches!(
        unit,
        0x09..=0x0d
            | 0x20
            | 0xa0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
            | 0xfeff
    )
}

/// A character JavaScript's `\s` treats as white space.
fn js_space(c: char) -> bool {
    u16::try_from(u32::from(c)).is_ok_and(js_space_unit)
}

/// `String.prototype.trim` over UTF-16 units.
fn trim_units(units: &[u16]) -> &[u16] {
    let start = units
        .iter()
        .position(|unit| !js_space_unit(*unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|unit| !js_space_unit(*unit))
        .map_or(start, |last| last + 1);
    &units[start..end.max(start)]
}

/// Legacy `normalizeGttsLang`: a simple language code, else English.
fn gtts_lang(value: Option<&Value>) -> String {
    let lang = value
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or_default();
    let (primary, region) = match lang.split_once('-') {
        Some((primary, region)) => (primary, Some(region)),
        None => (lang, None),
    };
    let valid = (2..=3).contains(&primary.len())
        && primary.bytes().all(|byte| byte.is_ascii_lowercase())
        && region.is_none_or(|region| {
            (2..=8).contains(&region.len())
                && region.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
    let lang = if valid { lang } else { "en" };
    lang.to_owned()
}

/// Legacy `chunkGttsText`: at most 100 UTF-16 units a chunk, split at the
/// last white space within the limit, else hard.
fn gtts_chunks(text: &str) -> Vec<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut remaining = trim_units(&units);
    let mut chunks = Vec::new();
    while remaining.len() > GTTS_MAX_UNITS {
        let split = (1..=GTTS_MAX_UNITS)
            .rev()
            .find(|index| js_space_unit(remaining[*index]))
            .unwrap_or(GTTS_MAX_UNITS);
        chunks.push(trim_units(&remaining[..split]));
        remaining = trim_units(&remaining[split..]);
    }
    chunks.push(remaining);
    chunks
        .into_iter()
        .filter(|chunk| !chunk.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// Legacy `buildGttsRpcBody`.
fn gtts_rpc_body(text: &str, lang: &str) -> String {
    let inner = json!([text, lang, true, "null"]).to_string();
    let envelope = json!([[[GTTS_RPC_ID, inner, null, "generic"]]]).to_string();
    format!(
        "f.req={}&",
        percent_encoding::utf8_percent_encode(
            &envelope,
            crate::control_plane::files_api::URI_COMPONENT
        )
    )
}

/// Legacy `parseBatchExecuteResponse`: the base64 audio of the first
/// `["wrb.fr", "jQ1olc", ...]` entry.
fn gtts_audio(raw: &str) -> Option<String> {
    let cleaned = raw
        .strip_prefix(")]}'")
        .map_or(raw, |rest| rest.strip_prefix('\n').unwrap_or(rest));
    cleaned
        .split('\n')
        .filter(|line| {
            let line = js_trim(line);
            !line.is_empty() && !line.bytes().all(|byte| byte.is_ascii_digit())
        })
        .find_map(|line| {
            let outer = serde_json::from_str::<Value>(line).ok()?;
            outer.as_array()?.iter().find_map(|entry| {
                let entry = entry.as_array()?;
                if entry.first()?.as_str()? != "wrb.fr" || entry.get(1)?.as_str()? != GTTS_RPC_ID {
                    return None;
                }
                let inner = serde_json::from_str::<Value>(entry.get(2)?.as_str()?).ok()?;
                let audio = inner.as_array()?.first()?.as_str()?;
                (!audio.is_empty()).then(|| audio.to_owned())
            })
        })
}

/// Legacy `getBingTtsToken`: the key and token of
/// `params_AbusePreventionHelper = [key, "token", ...`.
fn bing_token(html: &str) -> Option<(String, String)> {
    const MARK: &str = "params_AbusePreventionHelper";
    let mut from = 0;
    while let Some(found) = html[from..].find(MARK) {
        from += found + MARK.len();
        let fields = html[from..]
            .trim_start_matches(js_space)
            .strip_prefix('=')
            .map(|rest| rest.trim_start_matches(js_space))
            .and_then(|rest| rest.strip_prefix('['))
            .and_then(|rest| rest.split_once(','))
            .and_then(|(key, rest)| Some((key, rest.split_once(',')?.0)))
            .filter(|(key, token)| !key.is_empty() && !token.is_empty());
        if let Some((key, token)) = fields {
            return Some((key.to_owned(), token.replace('"', "")));
        }
    }
    None
}

/// Legacy `bingTtsRequest`: the SSML (the text as is) with the token, as a
/// form body.
fn edge_body(text: &str, voice: &str, key: &str, token: &str) -> String {
    let lang = voice.split('-').take(2).collect::<Vec<_>>().join("-");
    let gender = if voice.to_lowercase().contains("male") {
        "Male"
    } else {
        "Female"
    };
    let ssml = format!(
        "<speak version='1.0' xml:lang='{lang}'><voice xml:lang='{lang}' xml:gender='{gender}' name='{voice}'><prosody rate='0.00%'>{text}</prosody></voice></speak>"
    );
    ::url::form_urlencoded::Serializer::new(String::new())
        .append_pair("ssml", &ssml)
        .append_pair("token", token)
        .append_pair("key", key)
        .finish()
}

/// Legacy `normalizeXiaomiMimoMimeType`.
fn mimo_mime(format: Option<&Value>) -> Option<&'static str> {
    match string_value(format).map(str::to_lowercase).as_deref() {
        None | Some("mp3" | "audio/mp3" | "audio/mpeg") => Some("audio/mpeg"),
        Some("wav" | "audio/wav") => Some("audio/wav"),
        Some(_) => None,
    }
}

/// Legacy `normalizeXiaomiMimoSpeechUrl` of the account's chat endpoint.
/// The speech target of a chat account sits beside its chat endpoint
/// (`.../audio/speech`), so that suffix is the chat endpoint's.
fn mimo_url(upstream: &reqwest::Url) -> String {
    let base = upstream.as_str().trim_end_matches('/');
    let base = base.strip_suffix("/audio/speech").unwrap_or(base);
    format!(
        "{}/chat/completions",
        without_suffix(base, "/chat/completions")
    )
}

/// The text without a suffix compared ignoring ASCII case.
fn without_suffix<'a>(text: &'a str, suffix: &str) -> &'a str {
    match text.len().checked_sub(suffix.len()) {
        Some(cut) if text.is_char_boundary(cut) && text[cut..].eq_ignore_ascii_case(suffix) => {
            &text[..cut]
        }
        _ => text,
    }
}

/// Legacy `normalizeKieElevenLabsVoice`: the OpenAI voice names map to
/// ElevenLabs voices, a blank voice is Rachel.
fn kie_voice(voice: Option<&Value>) -> String {
    let voice = voice
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or_default();
    let alias = match voice.to_lowercase().as_str() {
        "alloy" => "Rachel",
        "echo" => "Adam",
        "fable" => "Brian",
        "onyx" => "Antoni",
        "nova" => "Bella",
        "shimmer" => "Dorothy",
        _ if voice.is_empty() => "Rachel",
        _ => voice,
    };
    alias.to_owned()
}

/// The AWS region of a Polly endpoint (`polly.<region>.amazonaws.com`),
/// else the legacy default region.
fn polly_region(upstream: &reqwest::Url) -> String {
    let host = upstream.host_str().unwrap_or_default();
    let labels: Vec<&str> = host.split('.').collect();
    match labels.as_slice() {
        ["polly" | "polly-fips", region, "amazonaws", "com"]
        | ["polly" | "polly-fips", region, "amazonaws", "com", "cn"]
            if !region.is_empty() =>
        {
            (*region).to_owned()
        }
        _ => "us-east-1".to_owned(),
    }
}

/// Legacy `resolveAwsPollyBaseUrl`: the base without `/v1/speech` or
/// trailing slashes.
fn polly_base(base: &str) -> String {
    without_suffix(base.trim_end_matches('/'), "/v1/speech")
        .trim_end_matches('/')
        .to_owned()
}

/// The native AWS Polly account of a legacy connection's provider data: its
/// endpoint, access key id and session token (the legacy `region`, `baseUrl`,
/// `accessKeyId` and `sessionToken` fields and their aliases), or `None` when
/// the connection has no access key id or a base whose host does not carry
/// its signing region.
pub(crate) fn legacy_polly(data: &Value) -> Option<(String, String, Option<String>)> {
    let text = |name: &str| string_value(data.get(name)).map(str::to_owned);
    let access = text("accessKeyId").or_else(|| text("awsAccessKeyId"))?;
    let region = text("region")
        .or_else(|| text("awsRegion"))
        .or_else(|| {
            ["AWS_REGION", "AWS_DEFAULT_REGION"]
                .into_iter()
                .filter_map(|name| std::env::var(name).ok())
                .find(|value| !value.is_empty())
        })
        .unwrap_or_else(|| "us-east-1".to_owned());
    let base = polly_base(
        &text("baseUrl").unwrap_or_else(|| format!("https://polly.{region}.amazonaws.com")),
    );
    let url = reqwest::Url::parse(&base).ok()?;
    let token = text("sessionToken").or_else(|| text("awsSessionToken"));
    let separated = |value: &str| !value.contains(':');
    (polly_region(&url) == region && separated(&access) && token.as_deref().is_none_or(separated))
        .then_some((base, access, token))
}

/// Legacy `handleAwsPollySpeech`: the Polly body signed with AWS SigV4. The
/// account's key is `accessKeyId:secretAccessKey[:sessionToken]`.
fn polly(
    body: &Value,
    model: &str,
    key: &str,
    upstream: &reqwest::Url,
    now: i64,
) -> Result<Shaped, (u16, String)> {
    let mut parts = key.splitn(3, ':');
    let (access, secret, token) = match (parts.next(), parts.next()) {
        (Some(access), Some(secret)) => (
            js_trim(access),
            js_trim(secret),
            parts.next().map(js_trim).filter(|token| !token.is_empty()),
        ),
        _ => ("", "", None),
    };
    if access.is_empty() {
        return Err(invalid(
            "AWS Polly requires providerSpecificData.accessKeyId",
        ));
    }
    if secret.is_empty() {
        return Err((401, "No AWS Secret Access Key for AWS Polly".to_owned()));
    }
    let region = polly_region(upstream);
    let url = format!("{}/v1/speech", polly_base(upstream.as_str()));
    let format = string_value(body.get("response_format")).map(str::to_lowercase);
    let output = match format.as_deref() {
        Some("pcm" | "wav") => "pcm",
        Some("opus" | "ogg_opus") => "ogg_opus",
        Some("ogg" | "ogg_vorbis") => "ogg_vorbis",
        Some("json") => "json",
        _ => "mp3",
    };
    let sample_rate = string_value(either(body.get("sample_rate"), body.get("sampleRate")))
        .map(str::to_owned)
        .or_else(|| match output {
            "ogg_opus" => Some("48000".to_owned()),
            "pcm" => Some("16000".to_owned()),
            _ => None,
        });
    let engine = Some(js_trim(model))
        .filter(|engine| !engine.is_empty())
        .unwrap_or("standard");
    let engine = if ["standard", "neural", "long-form", "generative"].contains(&engine) {
        engine
    } else {
        "standard"
    };
    let text_type = match string_value(either(body.get("text_type"), body.get("textType")))
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("ssml") => "ssml",
        Some("text") => "text",
        _ if string_value(body.get("input")).is_some_and(|input| input.starts_with("<speak")) => {
            "ssml"
        }
        _ => "text",
    };
    let voice = string_value(body.get("voice")).unwrap_or("Joanna");
    let mut fields = vec![
        ("Engine", json!(engine)),
        ("OutputFormat", json!(output)),
        ("Text", body.get("input").cloned().unwrap_or(Value::Null)),
        ("TextType", json!(text_type)),
        ("VoiceId", json!(voice)),
    ];
    if let Some(language) =
        string_value(either(body.get("language_code"), body.get("languageCode")))
    {
        fields.push(("LanguageCode", json!(language)));
    }
    if let Some(rate) = sample_rate {
        fields.push(("SampleRate", json!(rate)));
    }
    let serialized = format!(
        "{{{}}}",
        fields
            .iter()
            .map(|(name, value)| format!("\"{name}\":{value}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let parsed = reqwest::Url::parse(&url).map_err(|_| invalid(INVALID_REQUEST))?;
    let signer = SigV4 {
        region: &region,
        access,
        secret,
        token,
    };
    let headers = signer
        .sign(&parsed, &serialized, now)
        .ok_or_else(|| invalid(INVALID_REQUEST))?;
    let fallback = if output == "pcm" {
        "audio/pcm"
    } else {
        "audio/mpeg"
    };
    Ok((url, headers, serialized, Shape::Stream(fallback)))
}

/// AWS credentials for one SigV4 signature (legacy `signAwsRequest`).
struct SigV4<'a> {
    region: &'a str,
    access: &'a str,
    secret: &'a str,
    token: Option<&'a str>,
}

impl SigV4<'_> {
    /// The headers of a signed Polly `POST` (the host header is the URL's).
    fn sign(
        &self,
        url: &reqwest::Url,
        body: &str,
        now: i64,
    ) -> Option<Vec<(&'static str, String)>> {
        use sha2::{Digest, Sha256};
        let timestamp = ::time::OffsetDateTime::from_unix_timestamp(now).ok()?;
        let date = format!(
            "{:04}{:02}{:02}",
            timestamp.year(),
            u8::from(timestamp.month()),
            timestamp.day()
        );
        let amz_date = format!(
            "{date}T{:02}{:02}{:02}Z",
            timestamp.hour(),
            timestamp.minute(),
            timestamp.second()
        );
        let host = match url.port() {
            Some(port) => format!("{}:{port}", url.host_str()?),
            None => url.host_str()?.to_owned(),
        };
        let payload_hash = hex::encode(Sha256::digest(body.as_bytes()));
        let mut canonical = std::collections::BTreeMap::from([
            ("content-type", JSON_TYPE.to_owned()),
            ("host", host),
            ("x-amz-content-sha256", payload_hash.clone()),
            ("x-amz-date", amz_date.clone()),
        ]);
        if let Some(token) = self.token {
            canonical.insert("x-amz-security-token", token.to_owned());
        }
        let signed = canonical.keys().copied().collect::<Vec<_>>().join(";");
        let header_text: String = canonical
            .iter()
            .map(|(name, value)| {
                format!(
                    "{name}:{}\n",
                    value.split_whitespace().collect::<Vec<_>>().join(" ")
                )
            })
            .collect();
        let path = url
            .path()
            .split('/')
            .map(|segment| {
                let decoded = percent_encoding::percent_decode_str(segment).decode_utf8_lossy();
                percent_encoding::utf8_percent_encode(&decoded, AWS_UNRESERVED).to_string()
            })
            .collect::<Vec<_>>()
            .join("/");
        let mut query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        query.sort();
        let query = query
            .iter()
            .map(|(name, value)| {
                format!(
                    "{}={}",
                    percent_encoding::utf8_percent_encode(name, AWS_UNRESERVED),
                    percent_encoding::utf8_percent_encode(value, AWS_UNRESERVED)
                )
            })
            .collect::<Vec<_>>()
            .join("&");
        let request = format!("POST\n{path}\n{query}\n{header_text}\n{signed}\n{payload_hash}");
        let scope = format!("{date}/{}/polly/aws4_request", self.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            hex::encode(Sha256::digest(request.as_bytes()))
        );
        let hmac = crate::audit_export::hmac_sha256;
        let key = hmac(format!("AWS4{}", self.secret).as_bytes(), date.as_bytes());
        let key = hmac(&key, self.region.as_bytes());
        let key = hmac(&key, b"polly");
        let key = hmac(&key, b"aws4_request");
        let signature = hex::encode(hmac(&key, string_to_sign.as_bytes()));
        let mut headers: Vec<(&'static str, String)> = canonical
            .into_iter()
            .filter(|(name, _)| *name != "host")
            .collect();
        headers.push((
            "authorization",
            format!(
                "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
                self.access
            ),
        ));
        Some(headers)
    }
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

/// Legacy `pcmToWav` with `parsePcmSampleRate`: a 16-bit mono WAV header
/// before the PCM (24 kHz unless the type names a rate).
fn pcm_to_wav(pcm: &[u8], mime: &str) -> Option<Vec<u8>> {
    let lower = mime.to_ascii_lowercase();
    let digits = lower.match_indices("rate=").find_map(|(at, found)| {
        let digits: String = lower[at + found.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        (!digits.is_empty()).then_some(digits)
    });
    let rate = match digits {
        Some(digits) => digits.parse::<u32>().ok()?,
        None => 24_000,
    };
    let length = u32::try_from(pcm.len()).ok()?;
    let mut wav = Vec::with_capacity(pcm.len() + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&length.checked_add(36)?.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&rate.checked_mul(2)?.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&length.to_le_bytes());
    wav.extend_from_slice(pcm);
    Some(wav)
}

/// JavaScript `Number(value)` for the envelope fields MiniMax answers.
fn js_number_of(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let text = js_trim(text);
            if text.is_empty() {
                0.0
            } else {
                text.parse().unwrap_or(f64::NAN)
            }
        }
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Null => 0.0,
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

/// One request a shaped exchange sends.
#[derive(Clone, Debug)]
struct Exchange {
    method: reqwest::Method,
    url: String,
    headers: Vec<(&'static str, String)>,
    body: Option<Vec<u8>>,
    /// An audio download, which never reaches a private host.
    download: bool,
}

impl Exchange {
    fn post(url: String, headers: Vec<(&'static str, String)>, body: Vec<u8>) -> Self {
        Self {
            method: reqwest::Method::POST,
            url,
            headers,
            body: Some(body),
            download: false,
        }
    }

    fn get(url: String, headers: Vec<(&'static str, String)>) -> Self {
        Self {
            method: reqwest::Method::GET,
            url,
            headers,
            body: None,
            download: false,
        }
    }

    fn download(url: String) -> Self {
        Self {
            download: true,
            ..Self::get(url, Vec::new())
        }
    }
}

/// A provider's answer.
struct Answer {
    status: u16,
    content_type: Option<String>,
    body: Vec<u8>,
    /// The `Set-Cookie` values (`headers.getSetCookie()`).
    cookies: Vec<String>,
}

impl Answer {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// `await response.json()`, which throws on a body that is not JSON.
    fn json(&self) -> Result<Value, Thrown> {
        serde_json::from_slice(&self.body).map_err(|_| Thrown(false))
    }

    /// The answer's type, else the fallback (legacy `audioStreamResponse`).
    fn audio(self, fallback: &str) -> Outcome {
        let mime = self
            .content_type
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| fallback.to_owned());
        Outcome::Audio(mime, self.body)
    }
}

/// An error the legacy handler did not answer itself (a failed fetch, an
/// answer it cannot decode); whether it was a timeout.
#[derive(Debug)]
struct Thrown(bool);

/// What a shaped exchange answers.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// The audio and its type.
    Audio(String, Vec<u8>),
    /// A failed provider call: its status and text, answered like
    /// `upstreamErrorResponse`.
    Upstream(u16, Vec<u8>),
    /// The handler's own `errorResponse`.
    Local(u16, String),
}

type Ran = Result<Outcome, Thrown>;

trait Transport {
    async fn send(&mut self, exchange: Exchange) -> Result<Answer, Thrown>;
    async fn sleep(&mut self, duration: Duration);
    /// The time since the transport started.
    fn elapsed(&self) -> Duration;
}

/// The HTTP transport: the SSRF-checked direct client for each host, the
/// answer read up to [`MAX_SPEECH_ANSWER`].
struct Http {
    allow_private: bool,
    started: std::time::Instant,
}

impl Transport for Http {
    async fn send(&mut self, exchange: Exchange) -> Result<Answer, Thrown> {
        let url = reqwest::Url::parse(&exchange.url).map_err(|_| Thrown(false))?;
        let allow_private = self.allow_private && !exchange.download;
        // A plain HTTP engine URL is reached only at a private address.
        let client = if url.scheme() == "http" && !exchange.download {
            private_http_client(&url, allow_private).await
        } else {
            crate::control_plane::search::direct_client(&url, allow_private).await
        }
        .ok_or(Thrown(false))?;
        let mut request = client.request(exchange.method, url).timeout(SPEECH_TIMEOUT);
        for (name, value) in exchange.headers {
            request = request.header(name, value);
        }
        if let Some(body) = exchange.body {
            request = request.body(body);
        }
        let failure = |error: reqwest::Error| Thrown(error.is_timeout());
        let mut response = request.send().await.map_err(failure)?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let cookies = response
            .headers()
            .get_all(axum::http::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(str::to_owned)
            .collect();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failure)? {
            if body.len().saturating_add(chunk.len()) > MAX_SPEECH_ANSWER {
                return Err(Thrown(false));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Answer {
            status,
            content_type,
            body,
            cookies,
        })
    }

    async fn sleep(&mut self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

/// Run a shaped speech exchange through the SSRF-checked direct client: the
/// audio as a provider answer, a failed call's status and text as is (the
/// speech route answers it like `upstreamErrorResponse`), the handler's own
/// error marked as such, and `Err` (a transport failure, `true` for a
/// timeout) where the legacy handler would throw.
pub(crate) async fn execute(flow: Flow, allow_private: bool) -> Result<reqwest::Response, bool> {
    if let Shape::LocalDevice(voice) = &flow.shape {
        let text = String::from_utf8_lossy(&flow.body);
        let outcome = match crate::local_device_tts::synthesize(&text, voice.as_deref()).await {
            Ok(audio) => Outcome::Audio("audio/mpeg".to_owned(), audio),
            Err((status, message)) => Outcome::Local(status, message),
        };
        return Ok(response(outcome));
    }
    let mut transport = Http {
        allow_private,
        started: std::time::Instant::now(),
    };
    let outcome = run(&mut transport, flow)
        .await
        .map_err(|Thrown(timed_out)| timed_out)?;
    Ok(response(outcome))
}

fn response(outcome: Outcome) -> reqwest::Response {
    let (status, content_type, body, local) = match outcome {
        Outcome::Audio(mime, audio) => (200, mime, audio, false),
        Outcome::Upstream(status, text) => (status, JSON_TYPE.to_owned(), text, false),
        Outcome::Local(status, message) => (
            status,
            JSON_TYPE.to_owned(),
            json!({"error": {"message": message}})
                .to_string()
                .into_bytes(),
            true,
        ),
    };
    let mut built = axum::http::Response::new(reqwest::Body::from(body));
    *built.status_mut() =
        axum::http::StatusCode::from_u16(status).unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
    if let Ok(value) = HeaderValue::from_str(&content_type) {
        built
            .headers_mut()
            .insert(axum::http::header::CONTENT_TYPE, value);
    }
    if local {
        built.headers_mut().insert(
            crate::transcription_providers::LOCAL_ERROR_HEADER,
            HeaderValue::from_static("1"),
        );
    }
    reqwest::Response::from(built)
}

/// The `{error: {message, code}}` body a Kie task error answers with.
fn kie_envelope(message: &str, status: u16) -> Vec<u8> {
    json!({"error": {"message": message, "code": status}})
        .to_string()
        .into_bytes()
}

async fn run<T: Transport>(transport: &mut T, flow: Flow) -> Ran {
    let Flow {
        url,
        headers,
        body,
        shape,
    } = flow;
    let shape = match shape {
        Shape::Gtts(bodies) => return Ok(gtts(transport, &url, &headers, bodies).await),
        Shape::Edge { text, voice } => return Ok(edge(transport, &url, &text, &voice).await),
        shape => shape,
    };
    let sent = transport.send(Exchange::post(url, headers, body)).await;
    if let Shape::Kie {
        status_url,
        authorization,
    } = shape
    {
        return match sent {
            Ok(created) => kie(transport, created, &status_url, authorization).await,
            // Legacy createTask threw: its status (502) and message.
            Err(_) => Ok(Outcome::Upstream(502, kie_envelope("fetch failed", 502))),
        };
    }
    let answer = sent?;
    if !answer.ok() && shape == Shape::VertexPcm {
        return Ok(Outcome::Local(
            500,
            format!(
                "Speech request failed: {}",
                crate::vertex::media_error_message(answer.status, &answer.body)
            ),
        ));
    }
    if !answer.ok() {
        return Ok(Outcome::Upstream(answer.status, answer.body));
    }
    shaped(&shape, answer)
}

/// The outcome of a successful single exchange.
fn shaped(shape: &Shape, answer: Answer) -> Ran {
    let thrown = || Thrown(false);
    Ok(match shape {
        Shape::Stream(fallback) => answer.audio(fallback),
        Shape::HyperbolicBase64 => {
            let data = answer.json()?;
            let audio = data
                .get("audio")
                .and_then(Value::as_str)
                .and_then(decode_base64)
                .ok_or_else(thrown)?;
            Outcome::Audio("audio/mpeg".to_owned(), audio)
        }
        Shape::InworldBase64(fallback) => {
            let data = answer.json()?;
            let audio = match data.get("audioContent") {
                None | Some(Value::Null) => Vec::new(),
                Some(value) => value.as_str().and_then(decode_base64).ok_or_else(thrown)?,
            };
            let mime = data
                .get("contentType")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or(fallback);
            Outcome::Audio(mime.to_owned(), audio)
        }
        // Legacy geminiGenerateSpeech and vertexGenerateSpeech: `extractInlineAudio`,
        // then pcmToWav.
        Shape::GeminiPcm | Shape::VertexPcm => {
            let data = answer.json()?;
            let inline = data["candidates"][0]["content"]["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|part| &part["inlineData"])
                .find(|inline| inline["data"].as_str().is_some_and(|data| !data.is_empty()));
            let Some(inline) = inline else {
                return Ok(Outcome::Local(
                    500,
                    if *shape == Shape::VertexPcm {
                        "Speech request failed: Vertex TTS returned no audio content"
                    } else {
                        "Speech request failed: Gemini TTS response did not contain audio data"
                    }
                    .to_owned(),
                ));
            };
            let pcm = inline["data"]
                .as_str()
                .and_then(decode_base64)
                .ok_or_else(thrown)?;
            let mime = inline["mimeType"]
                .as_str()
                .unwrap_or("audio/L16;rate=24000");
            Outcome::Audio(
                "audio/wav".to_owned(),
                pcm_to_wav(&pcm, mime).ok_or_else(thrown)?,
            )
        }
        // Legacy handleMinimaxSpeech after a successful call.
        Shape::MinimaxHex => {
            let data = serde_json::from_slice::<Value>(&answer.body)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            let envelope = either(data.get("base_resp"), data.get("baseResp"));
            let field = |name: &str| envelope.and_then(|envelope| envelope.get(name));
            let code = [field("status_code"), field("statusCode")]
                .into_iter()
                .flatten()
                .find(|value| !value.is_null())
                .map_or(0.0, js_number_of);
            if code.partial_cmp(&0.0) != Some(std::cmp::Ordering::Equal) {
                let message = [field("status_msg"), field("statusMsg"), data.get("message")]
                    .into_iter()
                    .flatten()
                    .find(|value| truthy(value))
                    .map(js_string)
                    .unwrap_or_default();
                let message = if message.is_empty() {
                    "upstream error".to_owned()
                } else {
                    message
                };
                return Ok(Outcome::Local(502, format!("MiniMax TTS: {message}")));
            }
            let audio = data["data"]["audio"]
                .as_str()
                .map(js_trim)
                .unwrap_or_default();
            if audio.is_empty() {
                return Ok(Outcome::Local(
                    502,
                    "MiniMax TTS: MiniMax TTS returned no audio".to_owned(),
                ));
            }
            match hex::decode(audio) {
                Ok(bytes) => Outcome::Audio("audio/mpeg".to_owned(), bytes),
                Err(_) => Outcome::Local(
                    502,
                    "MiniMax TTS: MiniMax TTS returned invalid audio".to_owned(),
                ),
            }
        }
        // Legacy handleXiaomiMimoSpeech after a successful call.
        Shape::Mimo(mime) => {
            if answer
                .content_type
                .as_deref()
                .is_some_and(|value| value.starts_with("audio/"))
            {
                return Ok(answer.audio(mime));
            }
            let data = answer.json()?;
            let message = &data["choices"][0]["message"]["audio"];
            let direct = either(data.get("audio"), data.get("output_audio"));
            let item = &data["data"][0];
            let found = [
                Some(&message["data"]),
                Some(&message["b64_json"]),
                direct.map(|direct| &direct["data"]),
                direct.map(|direct| &direct["b64_json"]),
                Some(&item["b64_json"]),
                Some(&item["audio"]),
                data.get("audioContent"),
                data.get("audio_content"),
            ]
            .into_iter()
            .find_map(string_value);
            let Some(encoded) = found else {
                return Ok(Outcome::Local(
                    502,
                    "Xiaomi MiMo TTS response did not contain audio data".to_owned(),
                ));
            };
            Outcome::Audio(
                (*mime).to_owned(),
                decode_base64(encoded).ok_or_else(thrown)?,
            )
        }
        Shape::Kie { .. } | Shape::Gtts(_) | Shape::Edge { .. } | Shape::LocalDevice(_) => {
            return Err(thrown())
        }
    })
}

/// The answer of a thrown legacy fetch the gTTS and Edge TTS handlers catch.
fn fetch_failed_locally() -> Outcome {
    Outcome::Local(502, "fetch failed".to_owned())
}

/// Legacy `synthesizeGtts`: each chunk's RPC in turn, the decoded MP3 parts
/// joined; a failed call answers its status and text.
async fn gtts<T: Transport>(
    transport: &mut T,
    url: &str,
    headers: &[(&'static str, String)],
    bodies: Vec<String>,
) -> Outcome {
    let mut audio = Vec::new();
    for body in bodies {
        let sent = Exchange::post(url.to_owned(), headers.to_vec(), body.into_bytes());
        let Ok(answer) = transport.send(sent).await else {
            return fetch_failed_locally();
        };
        let text = answer.text();
        if !answer.ok() {
            let message = if text.is_empty() {
                format!("gTTS upstream error ({})", answer.status)
            } else {
                text
            };
            return Outcome::Local(answer.status, message);
        }
        let Some(encoded) = gtts_audio(&text) else {
            return Outcome::Local(502, "gTTS response did not contain audio data".to_owned());
        };
        match decode_base64(&encoded) {
            Some(part) => audio.extend_from_slice(&part),
            None => return Outcome::Local(502, "gTTS synthesis failed".to_owned()),
        }
    }
    Outcome::Audio("audio/mpeg".to_owned(), audio)
}

/// Legacy `getBingTtsToken` without its cache: the key, token and cookies
/// of the translator page, or the handler's error.
async fn edge_token<T: Transport>(transport: &mut T) -> Result<(String, String, String), Outcome> {
    let page = Exchange::get(
        EDGE_TOKEN_URL.to_owned(),
        vec![
            ("user-agent", BROWSER_USER_AGENT.to_owned()),
            ("accept-language", "vi,en-US;q=0.9,en;q=0.8".to_owned()),
        ],
    );
    let answer = transport
        .send(page)
        .await
        .map_err(|_| fetch_failed_locally())?;
    if !answer.ok() {
        return Err(Outcome::Local(
            answer.status,
            format!("Bing translator fetch failed: {}", answer.status),
        ));
    }
    let cookie = answer
        .cookies
        .iter()
        .map(|cookie| cookie.split(';').next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("; ");
    let (key, token) = bing_token(&answer.text())
        .ok_or_else(|| Outcome::Local(502, "Failed to parse Bing token".to_owned()))?;
    Ok((key, token, cookie))
}

/// Legacy `synthesizeEdgeTts`: a 429 or 403 retries once with a fresh
/// token; an answer under 1 KiB is empty audio.
async fn edge<T: Transport>(transport: &mut T, url: &str, text: &str, voice: &str) -> Outcome {
    let mut retried = false;
    loop {
        let (key, token, cookie) = match edge_token(transport).await {
            Ok(token) => token,
            Err(outcome) => return outcome,
        };
        let mut headers = vec![
            (
                "content-type",
                "application/x-www-form-urlencoded".to_owned(),
            ),
            ("accept", "*/*".to_owned()),
            ("origin", "https://www.bing.com".to_owned()),
            ("referer", "https://www.bing.com/translator".to_owned()),
            ("user-agent", BROWSER_USER_AGENT.to_owned()),
        ];
        if !cookie.is_empty() {
            headers.push(("cookie", cookie));
        }
        let body = edge_body(text, voice, &key, &token).into_bytes();
        let Ok(answer) = transport
            .send(Exchange::post(url.to_owned(), headers, body))
            .await
        else {
            return fetch_failed_locally();
        };
        if matches!(answer.status, 403 | 429) && !retried {
            retried = true;
            continue;
        }
        if !answer.ok() {
            let text = answer.text();
            let units: Vec<u16> = text.encode_utf16().take(200).collect();
            let detail = String::from_utf16_lossy(&units);
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(" - {detail}")
            };
            return Outcome::Local(
                answer.status,
                format!("Bing TTS failed: {}{suffix}", answer.status),
            );
        }
        if answer.body.len() < EDGE_MIN_AUDIO {
            return Outcome::Local(502, "Bing TTS returned empty audio".to_owned());
        }
        return Outcome::Audio("audio/mpeg".to_owned(), answer.body);
    }
}

/// A client for a plain HTTP engine URL: every address it resolves to must
/// be private, which needs the daemon's private-target setting unless the
/// host is a literal loopback address. The client is pinned to the checked
/// addresses and follows no redirect.
async fn private_http_client(url: &reqwest::Url, allow_private: bool) -> Option<reqwest::Client> {
    let host = url.host()?;
    let port = url.port_or_known_default()?;
    let (addresses, literal): (Vec<std::net::SocketAddr>, bool) = match host {
        ::url::Host::Ipv4(ip) => (vec![std::net::SocketAddr::new(ip.into(), port)], true),
        ::url::Host::Ipv6(ip) => (vec![std::net::SocketAddr::new(ip.into(), port)], true),
        ::url::Host::Domain(domain) => (
            tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::lookup_host((domain, port)),
            )
            .await
            .ok()?
            .ok()?
            .collect(),
            false,
        ),
    };
    let loopback = literal && addresses.iter().all(|address| address.ip().is_loopback());
    if addresses.is_empty()
        || !(allow_private || loopback)
        || !addresses
            .iter()
            .all(|address| crate::private_http_address(address.ip()))
    {
        return None;
    }
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10));
    if let ::url::Host::Domain(domain) = host {
        builder = builder.resolve_to_addrs(domain, &addresses);
    }
    builder.build().ok()
}

/// Legacy `findAudioUrlDeep`: an `http(s)` link that is not an image.
fn deep_audio_url(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            let image = KIE_IMAGE_EXTENSIONS.iter().any(|extension| {
                lower
                    .match_indices(&format!(".{extension}"))
                    .any(|(at, found)| {
                        matches!(lower[at + found.len()..].chars().next(), None | Some('?'))
                    })
            });
            ((lower.starts_with("http://") || lower.starts_with("https://")) && !image)
                .then(|| text.clone())
        }
        Value::Array(items) => items.iter().find_map(deep_audio_url),
        Value::Object(map) => KIE_AUDIO_KEYS
            .iter()
            .filter_map(|key| map.get(*key))
            .find_map(deep_audio_url)
            .or_else(|| map.values().find_map(deep_audio_url)),
        _ => None,
    }
}

/// Legacy `findKieAudioUrl`.
fn kie_audio_url(record: &Value) -> Option<String> {
    let empty = json!({});
    let data = record
        .get("data")
        .filter(|data| data.is_object())
        .unwrap_or(&empty);
    let result = crate::control_plane::video_jobs::media::kie_result_json(record);
    let response = data.get("response");
    let mut candidates: Vec<&Value> = response.into_iter().collect();
    candidates.push(data);
    candidates.push(&result);
    let arrays = [
        response,
        data.get("data"),
        result.get("data"),
        result.get("result"),
    ];
    for items in arrays.into_iter().flatten().filter_map(Value::as_array) {
        candidates.extend(items);
    }
    candidates.into_iter().find_map(deep_audio_url)
}

/// Legacy `handleKieAudioSpeech` after `createTask` answered: poll the task
/// or download the audio the answer names.
async fn kie<T: Transport>(
    transport: &mut T,
    created: Answer,
    status_url: &str,
    authorization: String,
) -> Ran {
    if !created.ok() {
        let text = created.text();
        let message = if text.is_empty() {
            format!("Kie createTask failed with status {}", created.status)
        } else {
            text
        };
        return Ok(Outcome::Upstream(
            created.status,
            kie_envelope(&message, created.status),
        ));
    }
    let data = created.json()?;
    let data = if data.is_object() { data } else { json!({}) };
    let task = [data["data"].get("taskId"), data.get("taskId")]
        .into_iter()
        .flatten()
        .find(|value| truthy(value))
        .map(js_string);
    if let Some(task) = task {
        return kie_poll(transport, status_url, &task, authorization).await;
    }
    if let Some(url) = kie_audio_url(&data) {
        return Ok(match transport.send(Exchange::download(url)).await {
            Ok(audio) => audio.audio("audio/mpeg"),
            Err(_) => Outcome::Local(500, "Speech request failed: fetch failed".to_owned()),
        });
    }
    let message = [data.get("msg"), data.get("message")]
        .into_iter()
        .flatten()
        .find(|value| truthy(value))
        .map_or_else(
            || "Kie audio generation did not return taskId or audio URL".to_owned(),
            js_string,
        );
    Ok(Outcome::Local(502, message))
}

/// Legacy `pollKieAudioResult` with `kieExecutor.pollTask`.
async fn kie_poll<T: Transport>(
    transport: &mut T,
    status_url: &str,
    task: &str,
    authorization: String,
) -> Ran {
    use crate::control_plane::video_jobs::media::{kie_state, KieState};
    let mut url = reqwest::Url::parse(status_url).map_err(|_| Thrown(false))?;
    url.query_pairs_mut().append_pair("taskId", task);
    let fetch_failed = || Outcome::Local(504, "fetch failed".to_owned());
    let start = transport.elapsed();
    while transport.elapsed().saturating_sub(start) < KIE_POLL_DEADLINE {
        let polled = match transport
            .send(Exchange::get(
                url.to_string(),
                vec![("authorization", authorization.clone())],
            ))
            .await
        {
            Ok(polled) => polled,
            Err(_) => return Ok(fetch_failed()),
        };
        if !polled.ok() {
            let text = polled.text();
            let message = if text.is_empty() {
                format!("Kie poll failed with status {}", polled.status)
            } else {
                text
            };
            return Ok(Outcome::Local(polled.status, message));
        }
        let record = polled.json()?;
        let record = if record.is_object() {
            record
        } else {
            json!({})
        };
        match kie_state(&record) {
            KieState::Success => {
                let Some(audio) = kie_audio_url(&record) else {
                    return Ok(Outcome::Local(
                        502,
                        "Kie audio task completed without audio URL".to_owned(),
                    ));
                };
                return Ok(match transport.send(Exchange::download(audio)).await {
                    Ok(audio) => audio.audio("audio/mpeg"),
                    Err(_) => fetch_failed(),
                });
            }
            KieState::Failed => {
                return Ok(Outcome::Local(
                    504,
                    "Kie audio generation timed out or failed".to_owned(),
                ))
            }
            KieState::Pending => transport.sleep(KIE_POLL_INTERVAL).await,
        }
    }
    Ok(Outcome::Local(504, "Kie task timed out".to_owned()))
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

    /// Replays recorded provider answers and records the exchanges sent.
    struct Scripted {
        answers: std::collections::VecDeque<Option<Answer>>,
        seen: Vec<Exchange>,
        clock: Duration,
    }

    impl Transport for Scripted {
        async fn send(&mut self, exchange: Exchange) -> Result<Answer, Thrown> {
            self.seen.push(exchange);
            self.answers.pop_front().flatten().ok_or(Thrown(false))
        }

        async fn sleep(&mut self, duration: Duration) {
            self.clock += duration;
        }

        fn elapsed(&self) -> Duration {
            self.clock
        }
    }

    fn error_message(text: &str) -> Value {
        serde_json::from_str::<Value>(text).unwrap()["error"]["message"].clone()
    }

    #[tokio::test]
    async fn shaped_speech_replays_the_legacy_handlers() {
        use base64::Engine as _;
        let oracle: Value = serde_json::from_str(include_str!("speech_flows_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let provider = case["provider"].as_str().unwrap();
            let mut body = case["body"].clone();
            body["model"] = json!(format!("{provider}/{}", case["model"].as_str().unwrap()));
            let upstream = reqwest::Url::parse(case["base"].as_str().unwrap()).unwrap();
            let built = build_flow(
                provider,
                flow_url(provider).unwrap(),
                &serde_json::to_vec(&body).unwrap(),
                case["model"].as_str().unwrap(),
                case["key"].as_str().unwrap_or("secret"),
                &upstream,
                case["now"].as_i64().unwrap_or_default(),
            );
            let result = &case["result"];
            let status = result["status"].as_u64().unwrap() as u16;
            let requests = case["requests"].as_array().unwrap();
            let flow = match built {
                Ok(flow) => flow,
                Err((refused, message)) => {
                    assert!(requests.is_empty(), "{case}");
                    assert_eq!(refused, status, "{case}");
                    assert_eq!(
                        error_message(result["body"].as_str().unwrap()),
                        json!(crate::error_sanitization::sanitize_error_message(&message)),
                        "{case}"
                    );
                    continue;
                }
            };
            let answers = case["responses"]
                .as_array()
                .unwrap()
                .iter()
                .map(|answer| {
                    (answer["throw"] != true).then(|| Answer {
                        status: answer["status"].as_u64().unwrap() as u16,
                        content_type: answer["type"].as_str().map(str::to_owned),
                        body: answer["body"].as_str().unwrap().as_bytes().to_vec(),
                        cookies: answer["cookies"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|cookie| cookie.as_str().unwrap().to_owned())
                            .collect(),
                    })
                })
                .collect();
            let mut transport = Scripted {
                answers,
                seen: Vec::new(),
                clock: Duration::ZERO,
            };
            let outcome = run(&mut transport, flow).await.unwrap();
            assert_eq!(transport.seen.len(), requests.len(), "{case}");
            for (sent, request) in transport.seen.iter().zip(requests) {
                assert_eq!(sent.method.as_str(), request["method"], "{case}");
                assert_eq!(sent.url, request["url"].as_str().unwrap(), "{case}");
                let mut expected = request["headers"].as_object().unwrap().clone();
                // The client sends the URL's host itself.
                expected.remove("host");
                let headers: serde_json::Map<String, Value> = sent
                    .headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), json!(value)))
                    .collect();
                assert_eq!(headers, expected, "{case}");
                let sent_body = sent
                    .body
                    .as_deref()
                    .map(|body| String::from_utf8(body.to_vec()).unwrap());
                match request["body"].as_str() {
                    // The SigV4 signature covers the exact bytes; the gTTS
                    // and Edge TTS bodies are forms.
                    Some(text) if matches!(provider, AWS_POLLY | GTTS | EDGE_TTS) => {
                        assert_eq!(sent_body.as_deref(), Some(text), "{case}")
                    }
                    Some(text) => assert_eq!(
                        serde_json::from_str::<Value>(&sent_body.unwrap()).unwrap(),
                        serde_json::from_str::<Value>(text).unwrap(),
                        "{case}"
                    ),
                    None => assert_eq!(sent_body, None, "{case}"),
                }
            }
            match outcome {
                Outcome::Audio(mime, audio) => {
                    assert_eq!(status, 200, "{case}");
                    assert_eq!(mime, result["type"].as_str().unwrap(), "{case}");
                    assert_eq!(
                        base64::engine::general_purpose::STANDARD.encode(audio),
                        result["body"].as_str().unwrap(),
                        "{case}"
                    );
                }
                Outcome::Upstream(failed, text) => {
                    assert_eq!(failed, status, "{case}");
                    let text = String::from_utf8(text).unwrap();
                    assert_eq!(
                        serde_json::from_str::<Value>(result["body"].as_str().unwrap()).unwrap(),
                        json!({"error": {
                            "message": crate::audio_speech::failure_message(&text, failed),
                            "code": failed,
                        }}),
                        "{case}"
                    );
                }
                Outcome::Local(failed, message) => {
                    assert_eq!(failed, status, "{case}");
                    assert_eq!(
                        error_message(result["body"].as_str().unwrap()),
                        json!(crate::error_sanitization::sanitize_error_message(&message)),
                        "{case}"
                    );
                }
            }
        }
    }

    #[test]
    fn shaped_speech_accounts_follow_the_legacy_registry() {
        assert!(chat_account_speaks("nvidia") && chat_account_speaks("minimax"));
        assert!(!chat_account_speaks("inworld") && !chat_account_speaks("kie"));
        assert!(shapes("kie") && shapes(AWS_POLLY) && !shapes("openai"));
        assert_eq!(
            tts_url(AWS_POLLY),
            Some("https://polly.us-east-1.amazonaws.com")
        );
        assert_eq!(decode_base64("SGk").as_deref(), Some(b"Hi".as_slice()));
        assert!(flow(
            "openai",
            b"{}",
            "tts-1",
            "k",
            &reqwest::Url::parse("https://a.example").unwrap()
        )
        .is_none());
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        assert_eq!(
            mimo_url(&url("https://router.example/v1/CHAT/completions/")),
            "https://router.example/v1/chat/completions"
        );
        assert_eq!(
            mimo_url(&url("https://api.xiaomimimo.com/v1/audio/speech")),
            "https://api.xiaomimimo.com/v1/chat/completions"
        );
        assert_eq!(
            polly_region(&url("https://polly.eu-west-1.amazonaws.com")),
            "eu-west-1"
        );
        assert_eq!(polly_region(&url("https://polly.example")), "us-east-1");
        assert_eq!(
            polly_base("https://polly.eu-west-1.amazonaws.com/V1/Speech/"),
            "https://polly.eu-west-1.amazonaws.com"
        );
        assert_eq!(
            legacy_polly(
                &json!({"accessKeyId": " AKID ", "region": "eu-west-1", "sessionToken": "T"})
            ),
            Some((
                "https://polly.eu-west-1.amazonaws.com".to_owned(),
                "AKID".to_owned(),
                Some("T".to_owned())
            ))
        );
        assert_eq!(
            legacy_polly(
                &json!({"awsAccessKeyId": "AKID", "region": "eu-west-1", "baseUrl": "https://polly.example/v1/speech"})
            ),
            None,
            "a base without the signing region"
        );
        assert_eq!(legacy_polly(&json!({"region": "eu-west-1"})), None);
        assert_eq!(
            build_flow(
                AWS_POLLY,
                "https://polly.us-east-1.amazonaws.com",
                br#"{"input":"hi"}"#,
                "neural",
                "AKID: ",
                &url("https://polly.us-east-1.amazonaws.com"),
                0
            )
            .err(),
            Some((401, "No AWS Secret Access Key for AWS Polly".to_owned()))
        );
        assert_eq!(
            pcm_to_wav(b"", "audio/L16;rate=x;rate=8000").unwrap()[24..28],
            8000_u32.to_le_bytes()
        );
        assert_eq!(pcm_to_wav(b"", "audio/L16;rate=99999999999"), None);
        assert_eq!(
            kie_audio_url(
                &json!({"data": {"url": "https://cdn.example/cover.PNG?x=1", "z": ["https://cdn.example/a.mp3"]}})
            ),
            Some("https://cdn.example/a.mp3".to_owned())
        );
    }

    #[test]
    fn local_engines_follow_the_legacy_executors() {
        assert!(keyless(COQUI) && keyless(LOCAL_DEVICE) && !keyless(SELF_HOSTED_TTS));
        assert!(shapes(GTTS) && shapes(EDGE_TTS) && shapes(TORTOISE));
        assert_eq!(tts_url(COQUI), Some("http://127.0.0.1:5002/api/tts"));
        assert_eq!(
            self_hosted_speech_url(" http://kokoro.lan:8880// ").as_deref(),
            Some("http://kokoro.lan:8880/v1/audio/speech")
        );
        assert_eq!(
            self_hosted_speech_url("http://h/v1/audio/speech/").as_deref(),
            Some("http://h/v1/audio/speech")
        );
        assert_eq!(self_hosted_speech_url("  "), None);
        assert_eq!(gtts_lang(Some(&json!(" pt-BR "))), "pt-BR");
        assert_eq!(gtts_lang(Some(&json!("yue"))), "yue");
        assert_eq!(gtts_lang(Some(&json!("EN"))), "en");
        assert_eq!(gtts_lang(Some(&json!("en-a"))), "en");
        assert_eq!(gtts_lang(Some(&json!(7))), "en");
        assert_eq!(gtts_lang(None), "en");
        assert!(gtts_chunks(" \u{3000} ").is_empty());
        // An astral character is two UTF-16 units of the limit.
        let chunks = gtts_chunks(&"\u{1f600}".repeat(60));
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], "\u{1f600}".repeat(50));
        assert_eq!(
            bing_token("a params_AbusePreventionHelper: 1; params_AbusePreventionHelper = [12,\"t\"\"k\",3]"),
            Some(("12".to_owned(), "tk".to_owned()))
        );
        assert_eq!(
            bing_token("params_AbusePreventionHelper = [,\"t\",1]"),
            None
        );
        assert_eq!(
            gtts_audio(")]}'\n[[\"wrb.fr\",\"other\",\"[\\\"x\\\"]\"],[\"wrb.fr\",\"jQ1olc\",\"[\\\"QUJD\\\"]\"]]")
                .as_deref(),
            Some("QUJD")
        );
        assert_eq!(
            gtts_audio("12\n[[\"wrb.fr\",\"jQ1olc\",\"[\\\"\\\"]\"]]"),
            None
        );
        let ip = |text: &str| text.parse::<std::net::IpAddr>().unwrap();
        assert!(crate::private_http_address(ip("127.0.0.1")));
        assert!(crate::private_http_address(ip("192.168.1.20")));
        assert!(!crate::private_http_address(ip("8.8.8.8")));
        assert!(!crate::private_http_address(ip("169.254.169.254")));
    }

    #[tokio::test]
    async fn plain_http_engines_are_reached_only_at_private_addresses() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        assert!(
            private_http_client(&url("http://127.0.0.1:5002/api/tts"), false)
                .await
                .is_some()
        );
        assert!(
            private_http_client(&url("http://10.0.0.7:5002/api/tts"), false)
                .await
                .is_none()
        );
        assert!(
            private_http_client(&url("http://10.0.0.7:5002/api/tts"), true)
                .await
                .is_some()
        );
        assert!(private_http_client(&url("http://8.8.8.8/api/tts"), true)
            .await
            .is_none());
        assert!(
            private_http_client(&url("http://169.254.169.254/latest"), true)
                .await
                .is_none()
        );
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
