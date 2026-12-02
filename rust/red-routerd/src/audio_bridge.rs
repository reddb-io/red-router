//! The audio bridge guardrail (priority 6), ported from the legacy
//! `src/lib/guardrails/audioBridge.ts` and `audioBridgeHelpers.ts`.
//!
//! The top-level audio parts of a chat request's `messages` (`input_audio`,
//! `audio_url`, Anthropic-style `source` blocks with an `audio/*` media type)
//! bound for a model that cannot hear are transcribed by a speech-to-text
//! model and replaced by `[Audio N]: <transcript>` text parts: up to the
//! configured clip count, the configured model (else the first transcription
//! model of the legacy registry whose provider the key reaches), the shared
//! result cache, fail-partial transcripts, and the "(unavailable …)" stubs
//! when the target is known not to hear and nothing could be transcribed.
//!
//! Each transcription is a Whisper-style multipart upload to the daemon's
//! own `/v1/audio/transcriptions` in process, as the calling key (the legacy
//! self-loop). A remote clip is fetched through the daemon's public-only
//! fetch (25 MiB, like the legacy).

use crate::media_parts::{detect_media_parts, MediaKind, MediaShape};
use crate::modality_bridge::ModalityBridgeSettings;
use crate::vision_bridge::{js_trim, VisionCatalog};
use base64::Engine;
use serde_json::{json, Value};
use std::future::Future;
use std::time::Duration;

/// The legacy remote clip ceiling.
pub(crate) const MAX_REMOTE_BYTES: usize = 25 * 1024 * 1024;

/// Legacy `AUDIO_FORMAT_MIME`.
fn format_mime(format: &str) -> Option<&'static str> {
    Some(match format {
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "m4a" | "mp4" => "audio/mp4",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "webm" => "audio/webm",
        _ => return None,
    })
}

/// Legacy `AUDIO_MIME_FORMAT`.
fn mime_format(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "audio/aac" => "aac",
        "audio/flac" => "flac",
        "audio/mp4" => "mp4",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/ogg" => "ogg",
        "audio/opus" => "opus",
        "audio/wav" | "audio/wave" | "audio/x-wav" => "wav",
        "audio/webm" => "webm",
        _ => return None,
    })
}

/// The legacy registry's transcription models, in registry order (pinned by
/// `audio_bridge_oracle.json`).
const TRANSCRIPTION_MODELS: [&str; 46] = [
    "vertex/gemini-2.5-flash",
    "vertex/gemini-2.5-pro",
    "vertex/gemini-2.0-flash",
    "openai/whisper-1",
    "openai/gpt-4o-transcription",
    "openrouter/deepgram/nova-3",
    "openrouter/microsoft/mai-transcribe-1.5",
    "openrouter/nvidia/parakeet-tdt-0.6b-v3",
    "openrouter/mistralai/voxtral-mini-transcribe",
    "openrouter/qwen/qwen3-asr-flash-2026-02-10",
    "openrouter/google/chirp-3",
    "openrouter/openai/gpt-4o-mini-transcribe",
    "openrouter/openai/whisper-large-v3",
    "openrouter/openai/whisper-large-v3-turbo",
    "openrouter/openai/whisper-1",
    "openrouter/openai/gpt-4o-transcribe",
    "cohere/cohere-transcribe-03-2026",
    "groq/whisper-large-v3",
    "groq/whisper-large-v3-turbo",
    "groq/distil-whisper-large-v3-en",
    "deepgram/nova-3",
    "deepgram/nova-2",
    "deepgram/whisper-large",
    "pollinations/whisper",
    "together/openai/whisper-large-v3",
    "together/openai/whisper-large-v3-turbo",
    "assemblyai/universal-3-pro",
    "assemblyai/universal-2",
    "soniox/stt-async-v5",
    "soniox/stt-async-v4",
    "nvidia/parakeet-ctc-1.1b-asr",
    "nvidia/openai/whisper-large-v3",
    "huggingface/openai/whisper-large-v3-turbo",
    "huggingface/openai/whisper-large-v3",
    "qwen/qwen3-asr",
    "kie/elevenlabs/speech-to-text",
    "kie/elevenlabs/audio-isolation",
    "gladia/solaria-1",
    "gladia/solaria-mini",
    "rev-ai/machine",
    "rev-ai/low_cost",
    "rev-ai/fusion",
    "speechmatics/enhanced",
    "nanogpt/whisper-1",
    "nanogpt/gpt-4o-transcription",
    "selfhosted-stt/whisper-1",
];

/// Legacy `AudioPart`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AudioPart {
    pub(crate) message_index: usize,
    pub(crate) part_index: usize,
    pub(crate) reference: String,
    // Mirrors the legacy part (the oracle reads it).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) shape: MediaShape,
    pub(crate) format: Option<String>,
}

/// Legacy `formatFromRef`: a data URI's audio type, else a URL path's known
/// extension.
fn format_from_ref(reference: &str) -> Option<String> {
    if let Some(rest) = reference
        .get(..5)
        .filter(|prefix| prefix.eq_ignore_ascii_case("data:"))
        .map(|_| &reference[5..])
    {
        let mime: String = rest
            .chars()
            .take_while(|ch| *ch != ';' && *ch != ',')
            .collect();
        if !mime.is_empty() {
            return mime_format(&mime.to_lowercase()).map(str::to_owned);
        }
    }
    let url = url::Url::parse(reference).ok()?;
    let path = url.path();
    if !path.contains('.') {
        return None;
    }
    let extension = path.rsplit('.').next()?.to_lowercase();
    format_mime(&extension).map(|_| extension)
}

/// Legacy `formatForDetectedPart`.
fn part_format(part: Option<&Value>, reference: &str) -> Option<String> {
    let Some(part) = part.filter(|part| part.is_object()) else {
        return format_from_ref(reference);
    };
    if let Some(format) = part
        .get("input_audio")
        .and_then(|audio| audio.get("format"))
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|format| !format.is_empty())
    {
        return Some(format.to_lowercase());
    }
    if let Some(media) = part
        .get("source")
        .and_then(|source| source.get("media_type"))
        .and_then(Value::as_str)
    {
        return mime_format(&media.to_lowercase())
            .map(str::to_owned)
            .or_else(|| format_from_ref(reference));
    }
    format_from_ref(reference)
}

/// Legacy `extractAudioParts`: top-level audio parts with a reference.
pub(crate) fn extract_audio_parts(messages: &[Value]) -> Vec<AudioPart> {
    detect_media_parts(messages)
        .into_iter()
        .filter(|part| {
            part.kind == MediaKind::Audio
                && !part.nested
                && !part.reference.is_empty()
                && matches!(
                    part.shape,
                    MediaShape::InputAudio | MediaShape::AudioUrl | MediaShape::AudioSource
                )
        })
        .map(|part| {
            let raw = messages
                .get(part.message_index)
                .and_then(|message| message.get("content"))
                .and_then(Value::as_array)
                .and_then(|content| content.get(part.part_index));
            AudioPart {
                format: part_format(raw, &part.reference),
                message_index: part.message_index,
                part_index: part.part_index,
                reference: part.reference,
                shape: part.shape,
            }
        })
        .collect()
}

/// Legacy `replaceAudioParts`: each transcript replaces its part of
/// `messages` with a text part; a `None` keeps the clip.
pub(crate) fn replace_audio_parts(
    body: &mut Value,
    parts: &[AudioPart],
    transcripts: &[Option<String>],
) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for (part, transcript) in parts.iter().zip(transcripts) {
        let Some(transcript) = transcript else {
            continue;
        };
        if let Some(slot) = messages
            .get_mut(part.message_index)
            .and_then(|message| message.get_mut("content"))
            .and_then(Value::as_array_mut)
            .and_then(|content| content.get_mut(part.part_index))
        {
            *slot = json!({"type": "text", "text": transcript});
        }
    }
}

/// Legacy `selectAudioBridgeModel`: the configured model unless its provider
/// is known to be unusable, else (`auto` or blank) the first registry
/// transcription model whose provider is usable.
pub(crate) fn select_model(
    configured: &str,
    usable: impl Fn(&str) -> Option<bool>,
) -> Option<String> {
    let fixed = js_trim(configured);
    if !fixed.is_empty() && fixed != "auto" {
        return (usable(fixed) != Some(false)).then(|| fixed.to_owned());
    }
    TRANSCRIPTION_MODELS
        .iter()
        .copied()
        .find(|candidate| usable(candidate) == Some(true))
        .map(str::to_owned)
}

/// Node's lenient `Buffer.from(text, "base64")`: URL-safe letters accepted,
/// anything else skipped, decoding stops at padding.
fn lenient_base64(text: &str) -> Vec<u8> {
    let mut cleaned: String = text
        .chars()
        .take_while(|ch| *ch != '=')
        .filter_map(|ch| match ch {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '+' | '/' => Some(ch),
            '-' => Some('+'),
            '_' => Some('/'),
            _ => None,
        })
        .collect();
    if cleaned.len() % 4 == 1 {
        cleaned.pop();
    }
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(cleaned)
        .unwrap_or_default()
}

/// What the audio bridge needs from the daemon.
pub(crate) trait AudioHost: Sync {
    /// One multipart upload to the daemon's transcription route as the
    /// calling key: the answer's status and body text.
    fn transcribe(
        &self,
        body: Vec<u8>,
        boundary: String,
    ) -> impl Future<Output = Result<(u16, String), String>> + Send;

    /// A public remote clip's bytes and content type.
    fn fetch_clip(
        &self,
        url: &str,
    ) -> impl Future<Output = Result<(Vec<u8>, String), String>> + Send;

    /// A fresh multipart boundary suffix.
    fn boundary_suffix(&self) -> String;
}

/// Legacy `resolveAudioBytes`.
async fn clip_bytes<H: AudioHost>(
    host: &H,
    reference: &str,
) -> Result<(Vec<u8>, Option<String>), String> {
    // ASCII lowering keeps byte offsets, so the payload slices the original.
    let lower = reference.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("data:") {
        if let Some((mime, _)) = rest.split_once(";base64,") {
            if !mime.is_empty() && !mime.contains([';', ',']) {
                let data = &reference[5 + mime.len() + ";base64,".len()..];
                if !data.is_empty() {
                    return Ok((lenient_base64(data), Some(mime.to_owned())));
                }
            }
        }
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let (bytes, content_type) = host.fetch_clip(reference).await?;
        let mime = js_trim(content_type.split(';').next().unwrap_or_default()).to_lowercase();
        return Ok((bytes, Some(mime)));
    }
    Ok((lenient_base64(reference), None))
}

/// Legacy `buildTranscriptionMultipartBody` (no extra fields).
fn multipart_body(bytes: &[u8], format: &str, mime: &str, model: &str, boundary: &str) -> Vec<u8> {
    let cleaned: String = format
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        .collect();
    let file_name = format!(
        "audio.{}",
        if cleaned.is_empty() { "wav" } else { &cleaned }
    );
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: {mime}\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(
        format!(
            "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n--{boundary}--\r\n"
        )
        .as_bytes(),
    );
    body
}

/// Legacy `safeMime`: a `type/subtype` token, else octet-stream.
fn safe_mime(mime: &str) -> &str {
    let token = |text: &str| {
        let mut chars = text.chars();
        chars.next().is_some_and(|ch| ch.is_ascii_alphanumeric())
            && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-'))
    };
    match mime.split_once('/') {
        Some((kind, subtype)) if token(kind) && token(subtype) => mime,
        _ => "application/octet-stream",
    }
}

/// Legacy `callAudioTranscription`.
pub(crate) async fn transcribe<H: AudioHost>(
    host: &H,
    part: &AudioPart,
    model: &str,
    timeout_ms: f64,
) -> Result<String, String> {
    let call = async {
        let (bytes, detected) = clip_bytes(host, &part.reference).await?;
        let configured = part
            .format
            .as_deref()
            .map(|format| js_trim(format).to_lowercase())
            .filter(|format| !format.is_empty());
        let format = configured
            .or_else(|| detected.as_deref().and_then(mime_format).map(str::to_owned))
            .unwrap_or_else(|| "wav".to_owned());
        let mime = detected
            .clone()
            .filter(|mime| mime.starts_with("audio/"))
            .or_else(|| format_mime(&format).map(str::to_owned))
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let boundary = format!("----OmniRouteAudioBridge{}", host.boundary_suffix());
        let body = multipart_body(&bytes, &format, safe_mime(&mime), model, &boundary);
        let (status, text) = host.transcribe(body, boundary).await?;
        if !(200..300).contains(&status) {
            return Err(format!("Audio transcription failed ({status})"));
        }
        let data: Value = serde_json::from_str(&text)
            .map_err(|_| "Audio transcription returned an invalid response".to_owned())?;
        data.get("text")
            .and_then(Value::as_str)
            .map(|text| js_trim(text).to_owned())
            .ok_or_else(|| "Audio transcription returned an invalid response".to_owned())
    };
    let timeout = Duration::from_millis(timeout_ms.max(0.0) as u64);
    match tokio::time::timeout(timeout, call).await {
        Ok(result) => result,
        Err(_) => Err("Audio transcription timed out".to_owned()),
    }
}

/// What the audio bridge did to a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AudioOutcome {
    Unchanged,
    /// `parts` clips were replaced (legacy `clipsProcessed`) by the
    /// transcription `model` (legacy `sttModel`, `unavailable` for stubs).
    Transcribed {
        parts: usize,
        model: String,
    },
}

impl AudioOutcome {
    /// The legacy `x-omniroute-modality-bridge` segment.
    pub(crate) fn header_segment(&self) -> Option<String> {
        match self {
            Self::Transcribed { parts, model } if *parts > 0 => Some(format!(
                "audio->text;model={};parts={parts}",
                crate::vision_bridge::header_token(model)
            )),
            _ => None,
        }
    }
}

/// Whether the bridge could act at all, checked before the key's catalog is
/// read.
pub(crate) fn wants(body: &Value, settings: &ModalityBridgeSettings) -> bool {
    body.get("model")
        .and_then(Value::as_str)
        .is_some_and(|model| !model.is_empty())
        && settings.audio().enabled
        && body
            .get("messages")
            .and_then(Value::as_array)
            .is_some_and(|messages| !extract_audio_parts(messages).is_empty())
}

fn record(failure: bool, cache_hit: bool) {
    crate::modality_bridge::record_bridge_use(
        crate::modality_bridge::Modality::Audio,
        crate::modality_bridge::BridgeUse {
            failure,
            cache_hit,
            ..Default::default()
        },
    );
}

fn stubs(count: usize) -> Vec<Option<String>> {
    (1..=count)
        .map(|index| {
            Some(format!(
                "[Audio {index}]: (unavailable — no STT provider connected)"
            ))
        })
        .collect()
}

/// Legacy `AudioBridgeGuardrail.preCall` (once the plan and the caller left
/// it on).
pub(crate) async fn run<H: AudioHost>(
    body: &mut Value,
    settings: &ModalityBridgeSettings,
    catalog: &VisionCatalog,
    host: &H,
) -> AudioOutcome {
    let Some(model) = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
    else {
        return AudioOutcome::Unchanged;
    };
    let Some(messages) = body
        .get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty())
    else {
        return AudioOutcome::Unchanged;
    };
    let runtime = settings.audio();
    if !runtime.enabled {
        return AudioOutcome::Unchanged;
    }
    let parts = extract_audio_parts(messages);
    if parts.is_empty() {
        return AudioOutcome::Unchanged;
    }
    let hears = catalog.audio(&model);
    if hears == Some(true) {
        return AudioOutcome::Unchanged;
    }
    let limited: Vec<AudioPart> = parts
        .into_iter()
        .take(runtime.max_clips.max(0.0) as usize)
        .collect();
    let configured = if runtime.model.is_empty() {
        "auto"
    } else {
        runtime.model.as_str()
    };
    let Some(stt_model) = select_model(configured, |candidate| catalog.usable(candidate)) else {
        if hears != Some(false) {
            return AudioOutcome::Unchanged;
        }
        for _ in &limited {
            record(true, false);
        }
        replace_audio_parts(body, &limited, &stubs(limited.len()));
        return AudioOutcome::Transcribed {
            parts: limited.len(),
            model: "unavailable".to_owned(),
        };
    };
    let cache_bounds = runtime.cache_enabled.then_some((
        runtime.cache_ttl_minutes * 60_000.0,
        runtime.cache_max_entries,
    ));
    let results =
        futures_util::future::join_all(limited.iter().enumerate().map(|(index, part)| {
            let stt_model = &stt_model;
            let timeout_ms = runtime.timeout_ms;
            async move {
                let key = cache_bounds.map(|_| {
                    crate::bridge_cache::CacheKey::new().digest(
                        &part.reference,
                        "audio-transcription",
                        stt_model,
                    )
                });
                let cached = match (cache_bounds, &key) {
                    (Some((ttl, entries)), Some(key)) => {
                        crate::bridge_cache::with_shared(ttl, entries, f64::INFINITY, |cache| {
                            cache
                                .get_entry(key, crate::bridge_cache::now_ms())
                                .map(|entry| entry.value)
                        })
                    }
                    _ => None,
                };
                let cache_hit = cached.is_some();
                let transcript = match cached {
                    Some(transcript) => transcript,
                    None => {
                        let transcript = transcribe(host, part, stt_model, timeout_ms).await?;
                        if let (Some((ttl, entries)), Some(key)) = (cache_bounds, &key) {
                            let entry = crate::bridge_cache::CacheEntry {
                                value: transcript.clone(),
                                producer_model: None,
                                metadata: None,
                            };
                            crate::bridge_cache::with_shared(
                                ttl,
                                entries,
                                f64::INFINITY,
                                |cache| {
                                    cache.set_entry(key, entry, crate::bridge_cache::now_ms());
                                },
                            );
                        }
                        transcript
                    }
                };
                record(false, cache_hit);
                Ok::<String, String>(format!("[Audio {}]: {transcript}", index + 1))
            }
        }))
        .await;
    let mut transcripts: Vec<Option<String>> = results
        .into_iter()
        .enumerate()
        .map(|(index, result)| match result {
            Ok(transcript) => Some(transcript),
            Err(error) => {
                eprintln!(
                    "AUDIO_BRIDGE failed to transcribe audio {}: {error}",
                    index + 1
                );
                record(true, false);
                None
            }
        })
        .collect();
    if hears == Some(false) && transcripts.iter().all(Option::is_none) {
        transcripts = stubs(transcripts.len());
    }
    let clips = transcripts
        .iter()
        .filter(|transcript| transcript.is_some())
        .count();
    if clips == 0 {
        return AudioOutcome::Unchanged;
    }
    replace_audio_parts(body, &limited, &transcripts);
    AudioOutcome::Transcribed {
        parts: clips,
        model: stt_model,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const ORACLE: &str = include_str!("audio_bridge_oracle.json");

    fn shape_name(shape: MediaShape) -> &'static str {
        match shape {
            MediaShape::InputAudio => "input_audio",
            MediaShape::AudioUrl => "audio_url",
            _ => "audio_source",
        }
    }

    // scripts/legacy-oracle/oracles/audio-bridge-oracle.mjs
    #[test]
    fn audio_parts_formats_and_model_selection_match_the_legacy() {
        let oracle: Value = serde_json::from_str(ORACLE).unwrap();
        let sets: Vec<Vec<Option<String>>> = vec![
            vec![],
            vec![Some("[Audio 1]: hi".to_owned())],
            std::iter::once(Some("[Audio 1]: a".to_owned()))
                .chain(std::iter::once(None))
                .chain(
                    (3..=13)
                        .map(|n| Some(format!("[Audio {n}]: {}", (b'a' + n as u8 - 1) as char))),
                )
                .collect(),
        ];
        for case in oracle["extract"].as_array().unwrap() {
            let body = &case["body"];
            let messages = body["messages"].as_array().unwrap();
            let parts = extract_audio_parts(messages);
            let got: Vec<Value> = parts
                .iter()
                .map(|part| {
                    let mut out = json!({
                        "messageIndex": part.message_index,
                        "partIndex": part.part_index,
                        "ref": part.reference,
                        "shape": shape_name(part.shape),
                    });
                    if let Some(format) = &part.format {
                        out["format"] = json!(format);
                    }
                    out
                })
                .collect();
            assert_eq!(Value::Array(got), case["parts"], "{body}");
            for (set, expected) in sets.iter().zip(case["replaced"].as_array().unwrap()) {
                let mut replaced = body.clone();
                replace_audio_parts(&mut replaced, &parts, set);
                assert_eq!(&replaced, expected, "{set:?}");
            }
        }
        let models: Vec<&str> = oracle["transcriptionModels"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(models, TRANSCRIPTION_MODELS);
        for case in oracle["selections"].as_array().unwrap() {
            let usable: Vec<&str> = case["usable"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let check = |model: &str| {
                let provider = model.split('/').next().unwrap_or_default();
                if provider == "missing" {
                    Some(false)
                } else if usable.contains(&provider) {
                    Some(true)
                } else if usable.is_empty() {
                    None
                } else {
                    Some(false)
                }
            };
            let configured = case["configured"].as_str().unwrap();
            assert_eq!(
                select_model(configured, check).as_deref(),
                case["selected"].as_str(),
                "{case}"
            );
        }
    }

    struct FakeHost {
        uploads: Mutex<Vec<(Vec<u8>, String)>>,
        answer: Result<(u16, String), String>,
    }

    impl AudioHost for FakeHost {
        async fn transcribe(
            &self,
            body: Vec<u8>,
            boundary: String,
        ) -> Result<(u16, String), String> {
            self.uploads.lock().unwrap().push((body, boundary));
            self.answer.clone()
        }

        async fn fetch_clip(&self, _url: &str) -> Result<(Vec<u8>, String), String> {
            Ok((b"ID3".to_vec(), "audio/MPEG; x=1".to_owned()))
        }

        fn boundary_suffix(&self) -> String {
            "abc".to_owned()
        }
    }

    fn catalog(rows: &[(&str, Option<bool>)]) -> VisionCatalog {
        VisionCatalog {
            principal: "audio-test".to_owned(),
            rows: Some(
                rows.iter()
                    .map(|(id, audio)| crate::vision_bridge::CatalogRow {
                        id: (*id).to_owned(),
                        vision: None,
                        audio: *audio,
                        video: None,
                        members: None,
                    })
                    .collect(),
            ),
        }
    }

    fn request() -> Value {
        json!({"model": "deepseek/deepseek-chat", "messages": [{"role": "user", "content": [
            {"type": "text", "text": "what was said?"},
            {"type": "input_audio", "input_audio": {"data": "UklGRg==", "format": "wav"}},
            {"type": "audio_url", "audio_url": {"url": "https://cdn.example.com/talk.mp3"}},
        ]}]})
    }

    #[tokio::test]
    async fn clips_are_transcribed_through_the_first_usable_registry_model() {
        let host = FakeHost {
            uploads: Mutex::new(Vec::new()),
            answer: Ok((200, r#"{"text":"  hello there "}"#.to_owned())),
        };
        let catalog = catalog(&[
            ("deepseek/deepseek-chat", Some(false)),
            ("groq/llama-3.3-70b", None),
        ]);
        let settings: ModalityBridgeSettings =
            serde_json::from_value(json!({"modalityBridgeCacheEnabled": false})).unwrap();
        let mut body = request();
        let outcome = run(&mut body, &settings, &catalog, &host).await;
        assert_eq!(
            outcome.header_segment().as_deref(),
            Some("audio->text;model=groq/whisper-large-v3;parts=2")
        );
        let content = &body["messages"][0]["content"];
        assert_eq!(
            content[1],
            json!({"type": "text", "text": "[Audio 1]: hello there"})
        );
        assert_eq!(
            content[2],
            json!({"type": "text", "text": "[Audio 2]: hello there"})
        );
        let uploads = host.uploads.lock().unwrap();
        let first = String::from_utf8_lossy(&uploads[0].0).into_owned();
        assert_eq!(uploads[0].1, "----OmniRouteAudioBridgeabc");
        assert_eq!(
            first,
            "------OmniRouteAudioBridgeabc\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF\r\n------OmniRouteAudioBridgeabc\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngroq/whisper-large-v3\r\n------OmniRouteAudioBridgeabc--\r\n"
        );
        let second = String::from_utf8_lossy(&uploads[1].0).into_owned();
        assert!(
            second.contains("filename=\"audio.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3\r\n")
        );
    }

    #[tokio::test]
    async fn a_deaf_target_without_a_transcriber_gets_stubs_and_an_unknown_one_is_left_alone() {
        let host = FakeHost {
            uploads: Mutex::new(Vec::new()),
            answer: Err("unreachable".to_owned()),
        };
        let settings = ModalityBridgeSettings::default();
        let mut body = request();
        let outcome = run(
            &mut body,
            &settings,
            &catalog(&[("deepseek/deepseek-chat", Some(false))]),
            &host,
        )
        .await;
        assert_eq!(
            outcome,
            AudioOutcome::Transcribed {
                parts: 2,
                model: "unavailable".to_owned()
            }
        );
        assert_eq!(
            body["messages"][0]["content"][2]["text"],
            "[Audio 2]: (unavailable — no STT provider connected)"
        );
        let mut unknown = request();
        unknown["model"] = json!("acme/unlisted-model");
        let original = unknown.clone();
        let outcome = run(&mut unknown, &settings, &catalog(&[]), &host).await;
        assert_eq!(outcome, AudioOutcome::Unchanged);
        assert_eq!(unknown, original);
        let mut hearing = request();
        let outcome = run(
            &mut hearing,
            &settings,
            &catalog(&[
                ("deepseek/deepseek-chat", Some(true)),
                ("openai/whisper-1", None),
            ]),
            &host,
        )
        .await;
        assert_eq!(outcome, AudioOutcome::Unchanged);
        assert!(host.uploads.lock().unwrap().is_empty());
    }
}
