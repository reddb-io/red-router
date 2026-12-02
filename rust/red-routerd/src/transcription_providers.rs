//! Transcription provider formats (legacy `handleAudioTranscription` branches
//! `deepgram`, `assemblyai`, `gladia`, `soniox`, `nvidia-asr`,
//! `huggingface-asr`, `kie-audio`, `rev-ai` and `speechmatics`).
//!
//! The route keeps the upload beside the request (`audio_transcription`), so
//! a transcription travels the ordinary proxy path (key policy, model routing,
//! provider credentials). An attempt on one of these providers then runs the
//! legacy handler's exchange in place of the single upstream send: a raw or
//! multipart upload, and for the asynchronous providers the job submission,
//! the two-second polling for at most 120 seconds and the transcript fetch.
//! The outcome answers like the legacy handler: `{text}` (Deepgram's with
//! `noSpeechDetected`, Soniox's verbose segments when asked), the
//! `upstreamErrorResponse` of a failed provider call, or the handler's own
//! `errorResponse` (a failed or timed-out job).
//!
//! Which accounts serve them: AssemblyAI, Gladia, Rev AI and Speechmatics
//! accounts are transcription-only (a static key and the legacy registry's
//! API base under the `openai-transcriptions` protocol); the speech-only
//! Deepgram and Soniox accounts and the NVIDIA and Hugging Face chat accounts
//! also transcribe, at the legacy registry's endpoint (a Deepgram account's
//! `/v1/listen` beside its `/v1/speak`), and a Kie media account at its own
//! API base (a task with the upload as base64, polled at `recordInfo`). A
//! self-hosted STT account (`selfhosted-stt`) is transcription-only too: it
//! keeps the full transcriptions URL of its server and takes the default
//! multipart upload (`audio_transcription`).
//!
//! Each handler is written against a small [`Transport`], so the legacy
//! handlers' requests and answers replay exactly in the unit tests (oracle
//! `transcription-providers`). Over HTTP every call goes through the
//! SSRF-checked direct client, honouring the daemon's private-target setting.

use crate::audio_speech::{js_string, js_trim, truthy};
use base64::Engine as _;
use serde_json::Value;
use std::time::Duration;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const POLL_DEADLINE: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ANSWER: usize = 32 * 1024 * 1024;
const JSON_TYPE: &str = "application/json";
const INVALID: &str = "Invalid multipart body";

/// Marks a synthetic answer that carries the handler's own error (legacy
/// `errorResponse`) rather than a provider's.
pub(crate) const LOCAL_ERROR_HEADER: &str = "x-red-router-transcription-error";

/// The legacy registry's transcription endpoint (`audioRegistry` `baseUrl`).
fn registry_url(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "deepgram" => "https://api.deepgram.com/v1/listen",
        "assemblyai" => "https://api.assemblyai.com/v2/transcript",
        "gladia" => "https://api.gladia.io/v2/pre-recorded",
        "soniox" => "https://api.soniox.com/v1/transcriptions",
        "nvidia" => "https://integrate.api.nvidia.com/v1/audio/transcriptions",
        "huggingface" => "https://api-inference.huggingface.co/models",
        "rev-ai" => "https://api.rev.ai/speechtotext/v1",
        "speechmatics" => "https://asr.api.speechmatics.com/v2/jobs",
        "kie" => "https://api.kie.ai",
        // Legacy vertexTranscribe: the account's publisher model.
        "vertex" => crate::vertex::EXPRESS_GEMINI_BASE_URL,
        _ => return None,
    })
}

/// The API base of a transcription-only provider, whose accounts serve
/// nothing else.
pub(crate) fn transcription_only_url(provider: &str) -> Option<&'static str> {
    match provider {
        "assemblyai" | "gladia" | "rev-ai" | "speechmatics" => registry_url(provider),
        // The legacy registry's placeholder; the server's URL replaces it.
        crate::audio_transcription::SELF_HOSTED_STT => {
            Some("http://127.0.0.1:8080/v1/audio/transcriptions")
        }
        _ => None,
    }
}

/// Whether a speech-only, chat or media account of the provider also
/// transcribes.
pub(crate) fn account_transcribes(provider: &str) -> bool {
    matches!(
        provider,
        "deepgram" | "soniox" | "nvidia" | "huggingface" | "kie" | "vertex"
    )
}

/// Whether an attempt on the provider runs its legacy transcription handler.
pub(crate) fn serves(provider: &str) -> bool {
    registry_url(provider).is_some()
}

/// The API base an attempt uses: a transcription-only account's own, a
/// Deepgram account's `/v1/listen` beside its `/v1/speak`, else the legacy
/// registry's.
pub(crate) fn base_url(provider: &str, upstream: &reqwest::Url) -> Option<String> {
    let registry = registry_url(provider)?;
    if transcription_only_url(provider).is_some() || matches!(provider, "kie" | "vertex") {
        return Some(upstream.as_str().trim_end_matches('/').to_owned());
    }
    if provider == "deepgram" {
        if let Some(prefix) = upstream.path().strip_suffix("/v1/speak") {
            let mut listen = upstream.clone();
            listen.set_path(&format!("{prefix}/v1/listen"));
            listen.set_query(None);
            return Some(listen.to_string());
        }
    }
    Some(registry.to_owned())
}

/// The upload a transcription request keeps beside its JSON body.
struct Upload {
    bytes: Vec<u8>,
    /// The client's file name.
    name: String,
    /// The upload's type, lowercased like a `Blob` type.
    content_type: String,
    /// The first text value of each option field.
    options: serde_json::Map<String, Value>,
    granularities: Vec<String>,
}

impl Upload {
    fn from_payload(payload: &[u8]) -> Result<Self, &'static str> {
        let body: Value = serde_json::from_slice(payload).map_err(|_| INVALID)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(body["input_audio"]["data"].as_str().ok_or(INVALID)?)
            .map_err(|_| INVALID)?;
        let upload = &body["upload"];
        Ok(Self {
            bytes,
            name: upload["name"].as_str().unwrap_or_default().to_owned(),
            content_type: upload["type"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase(),
            options: upload["options"].as_object().cloned().unwrap_or_default(),
            granularities: upload["granularities"]
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    /// `formData.get(key)` as a trimmed string, empty when absent.
    fn option(&self, key: &str) -> &str {
        self.options
            .get(key)
            .and_then(Value::as_str)
            .map(js_trim)
            .unwrap_or_default()
    }
}

/// One request a handler sends.
#[derive(Clone, Debug)]
struct Exchange {
    method: reqwest::Method,
    url: String,
    headers: Vec<(&'static str, String)>,
    body: Option<Vec<u8>>,
}

impl Exchange {
    fn get(url: String, headers: Vec<(&'static str, String)>) -> Self {
        Self {
            method: reqwest::Method::GET,
            url,
            headers,
            body: None,
        }
    }

    fn post(url: String, headers: Vec<(&'static str, String)>, body: Vec<u8>) -> Self {
        Self {
            method: reqwest::Method::POST,
            url,
            headers,
            body: Some(body),
        }
    }
}

/// A provider's answer.
struct Answer {
    status: u16,
    body: Vec<u8>,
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
        serde_json::from_slice(&self.body).map_err(|_| Thrown)
    }

    /// The legacy `upstreamErrorResponse` of a failed call.
    fn failed(&self) -> Outcome {
        Outcome::Upstream(self.status, self.text())
    }
}

/// An error the legacy handler did not catch (a failed fetch, an answer that
/// is not JSON).
#[derive(Debug)]
struct Thrown;

/// What a handler answers.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// A 200 JSON body.
    Transcript(String),
    /// A provider call failed: its status and text.
    Upstream(u16, String),
    /// The handler's own `errorResponse`.
    Local(u16, String),
}

type Flow = Result<Outcome, Thrown>;

trait Transport {
    async fn send(&mut self, exchange: Exchange) -> Result<Answer, Thrown>;
    async fn sleep(&mut self, duration: Duration);
    /// The time since the transport started.
    fn elapsed(&self) -> Duration;
}

/// The HTTP transport: a direct client pinned to each host's checked
/// addresses, the answer read up to [`MAX_ANSWER`].
struct Http {
    allow_private: bool,
    started: std::time::Instant,
}

impl Transport for Http {
    async fn send(&mut self, exchange: Exchange) -> Result<Answer, Thrown> {
        let url = reqwest::Url::parse(&exchange.url).map_err(|_| Thrown)?;
        let client = crate::control_plane::search::direct_client(&url, self.allow_private)
            .await
            .ok_or(Thrown)?;
        let mut request = client
            .request(exchange.method, url)
            .timeout(REQUEST_TIMEOUT);
        for (name, value) in exchange.headers {
            request = request.header(name, value);
        }
        if let Some(body) = exchange.body {
            request = request.body(body);
        }
        let mut response = request.send().await.map_err(|_| Thrown)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Thrown)? {
            if body.len().saturating_add(chunk.len()) > MAX_ANSWER {
                return Err(Thrown);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Answer { status, body })
    }

    async fn sleep(&mut self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

/// One transcription attempt on a provider this module serves.
pub(crate) struct Request {
    pub(crate) provider: String,
    pub(crate) base_url: String,
    pub(crate) key: String,
    pub(crate) model: String,
    pub(crate) payload: Vec<u8>,
    /// The key is the `key` query parameter (a Vertex Express account).
    pub(crate) query_key: bool,
}

/// Run the legacy handler of the attempt's provider; its outcome as the
/// provider answer the proxy path reads, or `Err(false)` (a transport
/// failure) for an error the legacy handler threw.
pub(crate) async fn execute(
    request: Request,
    allow_private: bool,
) -> Result<reqwest::Response, bool> {
    let outcome = match Upload::from_payload(&request.payload) {
        Ok(upload) => {
            let boundary = crate::audio_translation::boundary().map_err(|_| false)?;
            let mut transport = Http {
                allow_private,
                started: std::time::Instant::now(),
            };
            if request.provider == "vertex" {
                return Ok(response(
                    vertex(&mut transport, &request, &upload)
                        .await
                        .map_err(|Thrown| false)?,
                ));
            }
            run(
                &mut transport,
                &request.provider,
                &request.base_url,
                &request.key,
                &request.model,
                &upload,
                &boundary,
            )
            .await
            .map_err(|Thrown| false)?
        }
        Err(message) => Outcome::Local(400, message.to_owned()),
    };
    Ok(response(outcome))
}

fn response(outcome: Outcome) -> reqwest::Response {
    let (status, body, local) = match outcome {
        Outcome::Transcript(body) => (200, body, false),
        Outcome::Upstream(status, text) => (status, text, false),
        Outcome::Local(status, message) => (
            status,
            format!("{{\"error\":{{\"message\":{}}}}}", Value::from(message)),
            true,
        ),
    };
    let mut built = axum::http::Response::new(reqwest::Body::from(body));
    *built.status_mut() =
        axum::http::StatusCode::from_u16(status).unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
    built.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static(JSON_TYPE),
    );
    if local {
        built.headers_mut().insert(
            LOCAL_ERROR_HEADER,
            axum::http::HeaderValue::from_static("1"),
        );
    }
    reqwest::Response::from(built)
}

/// The handler's message of a synthetic local error answer.
pub(crate) fn local_error_message(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| value["error"]["message"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

async fn run<T: Transport>(
    transport: &mut T,
    provider: &str,
    base: &str,
    key: &str,
    model: &str,
    upload: &Upload,
    boundary: &str,
) -> Flow {
    let bearer = || vec![("authorization", format!("Bearer {key}"))];
    match provider {
        "deepgram" => deepgram(transport, base, key, model, upload).await,
        "assemblyai" => assemblyai(transport, base, bearer(), model, upload).await,
        "gladia" => gladia(transport, base, key, model, upload, boundary).await,
        "soniox" => soniox(transport, base, bearer(), model, upload, boundary).await,
        "nvidia" => nvidia(transport, base, bearer(), model, upload, boundary).await,
        "huggingface" => huggingface(transport, base, bearer(), model, upload).await,
        "rev-ai" => rev_ai(transport, base, bearer(), model, upload, boundary).await,
        "speechmatics" => speechmatics(transport, base, bearer(), model, upload, boundary).await,
        "kie" => kie(transport, base, key, model, upload).await,
        _ => Ok(Outcome::Local(
            400,
            format!("No transcription provider found for model \"{provider}/{model}\""),
        )),
    }
}

/// Legacy `vertexTranscribe` and its handler: the upload inline with the
/// instruction, the joined text as `{text}`, and a failure as the handler's
/// own error with the call's status (`Vertex transcription failed: ...`).
async fn vertex<T: Transport>(transport: &mut T, request: &Request, upload: &Upload) -> Flow {
    let failed = |status: u16, message: &str| {
        Outcome::Local(status, format!("Vertex transcription failed: {message}"))
    };
    let Ok(base) = reqwest::Url::parse(&request.base_url) else {
        return Ok(failed(500, crate::vertex::MEDIA_NO_CREDENTIAL));
    };
    let (url, headers) = match crate::vertex::media_request(
        &base,
        &request.key,
        request.query_key,
        &request.model,
        "generateContent",
    ) {
        Ok(built) => built,
        Err(message) => return Ok(failed(500, message)),
    };
    let option = |name: &str| upload.options.get(name).and_then(Value::as_str);
    let audio = base64::engine::general_purpose::STANDARD.encode(&upload.bytes);
    let body = crate::vertex::transcription_body(
        &audio,
        Some(upload.content_type.as_str()),
        option("prompt"),
        option("language"),
    );
    let answer = transport
        .send(Exchange::post(url, headers, body.to_string().into_bytes()))
        .await?;
    if !answer.ok() {
        let message = crate::vertex::media_error_message(answer.status, &answer.body);
        return Ok(failed(answer.status, &message));
    }
    let data = answer.json()?;
    Ok(Outcome::Transcript(
        serde_json::json!({"text": crate::vertex::transcript_text(&data)}).to_string(),
    ))
}

// ---------------------------------------------------------------- shaping

/// A JSON object of already serialized values in this order, the absent ones
/// left out like `JSON.stringify` drops `undefined`.
fn object(entries: &[(&str, Option<String>)]) -> String {
    let fields: Vec<String> = entries
        .iter()
        .filter_map(|(key, value)| {
            value
                .as_ref()
                .map(|value| format!("{}:{value}", Value::from(*key)))
        })
        .collect();
    format!("{{{}}}", fields.join(","))
}

fn json_text(text: &str) -> String {
    Value::from(text).to_string()
}

/// A number as `JSON.stringify` writes it.
fn json_number(value: f64) -> String {
    if value.is_finite() {
        crate::a2a::js_number(value)
    } else {
        "null".to_owned()
    }
}

/// `{ text: value || "" }`.
fn text_answer(value: Option<&Value>) -> Outcome {
    let text = value
        .filter(|value| truthy(value))
        .map_or_else(|| json_text(""), Value::to_string);
    Outcome::Transcript(object(&[("text", Some(text))]))
}

/// The first truthy value as `String()`, else the fallback.
fn message(values: &[Option<&Value>], fallback: &str) -> String {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| truthy(value))
        .map_or_else(|| fallback.to_owned(), js_string)
}

/// A field used in a template string: `String(value)`, `undefined` when absent.
fn template(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_owned(), js_string)
}

/// Legacy `buildMultipartBody`.
fn multipart(
    boundary: &str,
    fields: &[(&str, String)],
    file_field: &str,
    upload: &Upload,
) -> (Vec<u8>, String) {
    let mut out = Vec::with_capacity(upload.bytes.len() + 512);
    for (name, value) in fields {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    let content_type = if upload.content_type.is_empty() {
        "application/octet-stream"
    } else {
        upload.content_type.as_str()
    };
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{file_field}\"; filename=\"{}\"\r\nContent-Type: {content_type}\r\n\r\n",
            crate::audio_translation::upload_name(&upload.name)
        )
        .as_bytes(),
    );
    out.extend_from_slice(&upload.bytes);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (out, format!("multipart/form-data; boundary={boundary}"))
}

/// Legacy `resolveAudioContentType`: an `audio/*` type as is, else the type
/// of the file extension, else `application/octet-stream`.
fn audio_content_type(upload: &Upload) -> String {
    if upload.content_type.starts_with("audio/") {
        return upload.content_type.clone();
    }
    let name = upload.name.to_lowercase();
    let extension = if name.contains('.') {
        name.rsplit('.').next().unwrap_or_default()
    } else {
        ""
    };
    match extension {
        "mp3" => "audio/mpeg",
        "mp4" | "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "webm" => "audio/webm",
        "aac" => "audio/aac",
        "wma" => "audio/x-ms-wma",
        "opus" => "audio/opus",
        _ => "application/octet-stream",
    }
    .to_owned()
}

fn with(
    mut headers: Vec<(&'static str, String)>,
    name: &'static str,
    value: String,
) -> Vec<(&'static str, String)> {
    headers.push((name, value));
    headers
}

/// The legacy polling: wait two seconds before each status request, for at
/// most 120 seconds; an unsuccessful status answer is skipped. The decision
/// ends the polling with an outcome, `None` polls again.
async fn poll<T: Transport>(
    transport: &mut T,
    url: &str,
    headers: &[(&'static str, String)],
    mut decide: impl FnMut(&Value) -> Option<Flow>,
) -> Option<Flow> {
    let start = transport.elapsed();
    while transport.elapsed().saturating_sub(start) < POLL_DEADLINE {
        transport.sleep(POLL_INTERVAL).await;
        let polled = match transport
            .send(Exchange::get(url.to_owned(), headers.to_vec()))
            .await
        {
            Ok(polled) => polled,
            Err(thrown) => return Some(Err(thrown)),
        };
        if !polled.ok() {
            continue;
        }
        let result = match polled.json() {
            Ok(result) => result,
            Err(thrown) => return Some(Err(thrown)),
        };
        if let Some(decided) = decide(&result) {
            return Some(decided);
        }
    }
    None
}

// ---------------------------------------------------------------- handlers

/// Legacy `handleDeepgramTranscription`: the raw audio, the model and options
/// in the query, the transcript as `{text, noSpeechDetected}`.
async fn deepgram<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    upload: &Upload,
) -> Flow {
    let mut url = reqwest::Url::parse(base).map_err(|_| Thrown)?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("model", model)
            .append_pair("smart_format", "true")
            .append_pair("punctuate", "true");
        match upload.option("language") {
            "" => query.append_pair("detect_language", "true"),
            language => query.append_pair("language", language),
        };
    }
    let answer = transport
        .send(Exchange::post(
            url.to_string(),
            vec![
                ("authorization", format!("Token {key}")),
                ("content-type", audio_content_type(upload)),
            ],
            upload.bytes.clone(),
        ))
        .await?;
    if !answer.ok() {
        return Ok(answer.failed());
    }
    let data = answer.json()?;
    let transcript = data
        .pointer("/results/channels/0/alternatives/0/transcript")
        .filter(|value| !value.is_null());
    let no_speech = transcript.is_none_or(|value| value.as_str() == Some(""));
    Ok(Outcome::Transcript(object(&[
        (
            "text",
            Some(transcript.map_or_else(|| json_text(""), Value::to_string)),
        ),
        ("noSpeechDetected", Some(no_speech.to_string())),
    ])))
}

/// Legacy `handleAssemblyAITranscription`: upload, submit, poll.
async fn assemblyai<T: Transport>(
    transport: &mut T,
    base: &str,
    auth: Vec<(&'static str, String)>,
    model: &str,
    upload: &Upload,
) -> Flow {
    let uploaded = transport
        .send(Exchange::post(
            "https://api.assemblyai.com/v2/upload".to_owned(),
            with(
                auth.clone(),
                "content-type",
                "application/octet-stream".to_owned(),
            ),
            upload.bytes.clone(),
        ))
        .await?;
    if !uploaded.ok() {
        return Ok(uploaded.failed());
    }
    let uploaded = uploaded.json()?;
    let submit = object(&[
        (
            "audio_url",
            uploaded.get("upload_url").map(Value::to_string),
        ),
        ("speech_models", Some(format!("[{}]", json_text(model)))),
        ("language_detection", Some("true".to_owned())),
    ]);
    let submitted = transport
        .send(Exchange::post(
            base.to_owned(),
            with(auth.clone(), "content-type", JSON_TYPE.to_owned()),
            submit.into_bytes(),
        ))
        .await?;
    if !submitted.ok() {
        return Ok(submitted.failed());
    }
    let id = template(submitted.json()?.get("id"));
    let decided = poll(
        transport,
        &format!("{base}/{id}"),
        &auth,
        |result| match result.get("status").and_then(Value::as_str) {
            Some("completed") => Some(Ok(text_answer(result.get("text")))),
            Some("error") => Some(Ok(Outcome::Local(
                500,
                message(&[result.get("error")], "AssemblyAI transcription failed"),
            ))),
            _ => None,
        },
    )
    .await;
    decided.unwrap_or_else(|| {
        Ok(Outcome::Local(
            504,
            "AssemblyAI transcription timed out after 120s".to_owned(),
        ))
    })
}

/// Legacy `handleGladiaTranscription`: multipart upload, submit, poll the
/// result URL.
async fn gladia<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    upload: &Upload,
    boundary: &str,
) -> Flow {
    let auth = vec![("x-gladia-key", key.to_owned())];
    let (body, content_type) = multipart(boundary, &[], "file", upload);
    let uploaded = transport
        .send(Exchange::post(
            "https://api.gladia.io/v2/upload".to_owned(),
            with(auth.clone(), "content-type", content_type),
            body,
        ))
        .await?;
    if !uploaded.ok() {
        return Ok(uploaded.failed());
    }
    let uploaded = uploaded.json()?;
    let submit = object(&[
        ("audio_url", uploaded.get("audio_url").map(Value::to_string)),
        ("model", Some(json_text(model))),
    ]);
    let submitted = transport
        .send(Exchange::post(
            base.to_owned(),
            with(auth.clone(), "content-type", JSON_TYPE.to_owned()),
            submit.into_bytes(),
        ))
        .await?;
    if !submitted.ok() {
        return Ok(submitted.failed());
    }
    let submitted = submitted.json()?;
    let Some(result_url) = submitted.get("result_url").filter(|url| truthy(url)) else {
        return Ok(Outcome::Local(
            502,
            "Gladia did not return a result_url".to_owned(),
        ));
    };
    let decided = poll(
        transport,
        &js_string(result_url),
        &auth,
        |result| match result.get("status").and_then(Value::as_str) {
            Some("done") => Some(Ok(text_answer(
                result.pointer("/result/transcription/full_transcript"),
            ))),
            Some("error") => Some(Ok(Outcome::Local(
                500,
                message(
                    &[result.get("error_code"), result.get("error")],
                    "Gladia transcription failed",
                ),
            ))),
            _ => None,
        },
    )
    .await;
    decided.unwrap_or_else(|| {
        Ok(Outcome::Local(
            504,
            "Gladia transcription timed out after 120s".to_owned(),
        ))
    })
}

/// `token.field ?? fallback` for a millisecond field.
fn milliseconds(token: &Value, field: &str) -> Option<f64> {
    match token.get(field) {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_f64().unwrap_or(f64::NAN)),
    }
}

/// `token.text ?? ""` as the string a concatenation reads.
fn token_text(token: &Value) -> String {
    match token.get("text") {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string(value),
    }
}

/// `token.speaker == null ? null : String(token.speaker)`.
fn token_speaker(token: &Value) -> Option<String> {
    match token.get("speaker") {
        None | Some(Value::Null) => None,
        Some(value) => Some(js_string(value)),
    }
}

/// Legacy `readSonioxOptions` flags: `1`, `true`, `yes` or `on`, any case.
fn soniox_flag(upload: &Upload, keys: &[&str]) -> bool {
    keys.iter().any(|key| {
        let value = upload.option(key).to_ascii_lowercase();
        matches!(value.as_str(), "1" | "true" | "yes" | "on")
    })
}

/// Legacy `groupSonioxTokensBySpeaker` and the verbose answer of
/// `handleSonioxTranscription`.
fn soniox_verbose(tokens: &[Value], text: &str, want_words: bool) -> String {
    struct Segment {
        speaker: Option<String>,
        start_ms: f64,
        end_ms: f64,
        text: String,
    }
    let mut segments: Vec<Segment> = Vec::new();
    for token in tokens {
        let speaker = token_speaker(token);
        if let Some(previous) = segments
            .last_mut()
            .filter(|previous| previous.speaker == speaker)
        {
            if let Some(end) = milliseconds(token, "end_ms") {
                previous.end_ms = end;
            }
            previous.text.push_str(&token_text(token));
            continue;
        }
        let start = milliseconds(token, "start_ms");
        segments.push(Segment {
            speaker,
            start_ms: start.unwrap_or(0.0),
            end_ms: milliseconds(token, "end_ms").or(start).unwrap_or(0.0),
            text: token_text(token),
        });
    }
    let segments: Vec<String> = segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            object(&[
                ("id", Some(index.to_string())),
                ("start", Some(json_number(segment.start_ms / 1000.0))),
                ("end", Some(json_number(segment.end_ms / 1000.0))),
                ("text", Some(json_text(js_trim(&segment.text)))),
                ("speaker", segment.speaker.as_deref().map(json_text)),
            ])
        })
        .collect();
    let language = tokens
        .iter()
        .filter_map(|token| token.get("language").and_then(Value::as_str))
        .find(|language| !language.is_empty());
    let duration_ms = tokens
        .last()
        .map_or(0.0, |token| milliseconds(token, "end_ms").unwrap_or(0.0));
    let words = want_words.then(|| {
        let words: Vec<String> = tokens
            .iter()
            .map(|token| {
                let word = match token.get("text") {
                    None | Some(Value::Null) => json_text(""),
                    Some(value) => value.to_string(),
                };
                object(&[
                    ("word", Some(word)),
                    (
                        "start",
                        Some(json_number(
                            milliseconds(token, "start_ms").unwrap_or(0.0) / 1000.0,
                        )),
                    ),
                    (
                        "end",
                        Some(json_number(
                            milliseconds(token, "end_ms").unwrap_or(0.0) / 1000.0,
                        )),
                    ),
                    ("speaker", token_speaker(token).as_deref().map(json_text)),
                ])
            })
            .collect();
        format!("[{}]", words.join(","))
    });
    object(&[
        ("task", Some(json_text("transcribe"))),
        ("language", language.map(json_text)),
        ("duration", Some(json_number(duration_ms / 1000.0))),
        ("text", Some(json_text(text))),
        ("segments", Some(format!("[{}]", segments.join(",")))),
        ("words", words),
    ])
}

/// Legacy `handleSonioxTranscription`: upload, create the job, poll, fetch the
/// transcript; `{text}` unless diarization or `verbose_json` asks for segments.
async fn soniox<T: Transport>(
    transport: &mut T,
    base: &str,
    auth: Vec<(&'static str, String)>,
    model: &str,
    upload: &Upload,
    boundary: &str,
) -> Flow {
    let diarize = soniox_flag(
        upload,
        &[
            "enable_speaker_diarization",
            "diarization",
            "speaker_labels",
        ],
    );
    let verbose = diarize || upload.option("response_format").to_lowercase() == "verbose_json";
    let want_words = upload
        .granularities
        .iter()
        .any(|value| value.to_lowercase() == "word");
    let (body, content_type) = multipart(boundary, &[], "file", upload);
    let uploaded = transport
        .send(Exchange::post(
            "https://api.soniox.com/v1/files".to_owned(),
            with(auth.clone(), "content-type", content_type),
            body,
        ))
        .await?;
    if !uploaded.ok() {
        return Ok(uploaded.failed());
    }
    let file_id = uploaded.json()?.get("id").map(Value::to_string);
    let context = upload.option("context");
    let language = upload.option("language");
    let job = object(&[
        ("model", Some(json_text(model))),
        ("file_id", file_id),
        ("enable_language_identification", Some("true".to_owned())),
        (
            "enable_speaker_diarization",
            diarize.then(|| "true".to_owned()),
        ),
        ("context", (!context.is_empty()).then(|| json_text(context))),
        (
            "language_hints",
            (!language.is_empty()).then(|| format!("[{}]", json_text(language))),
        ),
    ]);
    let created = transport
        .send(Exchange::post(
            base.to_owned(),
            with(auth.clone(), "content-type", JSON_TYPE.to_owned()),
            job.into_bytes(),
        ))
        .await?;
    if !created.ok() {
        return Ok(created.failed());
    }
    let status_url = format!("{base}/{}", template(created.json()?.get("id")));
    let decided = poll(transport, &status_url, &auth, |result| {
        match result.get("status").and_then(Value::as_str) {
            Some("completed") => Some(Ok(Outcome::Transcript(String::new()))),
            Some("error") => Some(Ok(Outcome::Local(
                500,
                message(
                    &[result.get("error_message"), result.get("error")],
                    "Soniox transcription failed",
                ),
            ))),
            _ => None,
        }
    })
    .await;
    match decided {
        Some(Ok(Outcome::Transcript(_))) => {}
        Some(other) => return other,
        None => {
            return Ok(Outcome::Local(
                504,
                "Soniox transcription timed out after 120s".to_owned(),
            ))
        }
    }
    let fetched = transport
        .send(Exchange::get(format!("{status_url}/transcript"), auth))
        .await?;
    if !fetched.ok() {
        return Ok(fetched.failed());
    }
    let transcript = fetched.json()?;
    let tokens = transcript
        .get("tokens")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let text = match transcript.get("text").and_then(Value::as_str) {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => tokens.iter().map(token_text).collect(),
    };
    if !verbose {
        return Ok(Outcome::Transcript(object(&[(
            "text",
            Some(json_text(&text)),
        )])));
    }
    Ok(Outcome::Transcript(soniox_verbose(
        tokens, &text, want_words,
    )))
}

/// Legacy `handleNvidiaTranscription`: the multipart upload with the model.
async fn nvidia<T: Transport>(
    transport: &mut T,
    base: &str,
    auth: Vec<(&'static str, String)>,
    model: &str,
    upload: &Upload,
    boundary: &str,
) -> Flow {
    let (body, content_type) = multipart(boundary, &[("model", model.to_owned())], "file", upload);
    let answer = transport
        .send(Exchange::post(
            base.to_owned(),
            with(auth, "content-type", content_type),
            body,
        ))
        .await?;
    if !answer.ok() {
        return Ok(answer.failed());
    }
    let data = answer.json()?;
    let text = [data.get("text"), data.get("transcript")]
        .into_iter()
        .flatten()
        .find(|value| truthy(value));
    Ok(text_answer(text))
}

/// Legacy `handleHuggingFaceTranscription`: the raw audio to the model's path.
async fn huggingface<T: Transport>(
    transport: &mut T,
    base: &str,
    auth: Vec<(&'static str, String)>,
    model: &str,
    upload: &Upload,
) -> Flow {
    if model.contains("..") || model.contains("//") {
        return Ok(Outcome::Local(400, "Invalid model ID".to_owned()));
    }
    let answer = transport
        .send(Exchange::post(
            format!("{base}/{model}"),
            with(auth, "content-type", audio_content_type(upload)),
            upload.bytes.clone(),
        ))
        .await?;
    if !answer.ok() {
        return Ok(answer.failed());
    }
    Ok(text_answer(answer.json()?.get("text")))
}

/// Legacy `handleRevAiTranscription`: the job with its media, poll, the plain
/// text transcript.
/// Legacy `normalizeKieTranscriptionText`: the first string of the
/// response text, the result text, the data text and the record text.
fn kie_text(record: &Value) -> String {
    let data = record.get("data").filter(|data| data.is_object());
    let response = data
        .and_then(|data| data.get("response"))
        .filter(|response| response.is_object());
    [
        response.and_then(|response| response.get("text")),
        data.and_then(|data| data.get("resultText")),
        data.and_then(|data| data.get("text")),
        record.get("text"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_str)
    .unwrap_or_default()
    .to_owned()
}

/// The `{error: {message, code}}` answer of a failed Kie `createTask`.
fn kie_create_failure(status: u16, message: &str) -> Outcome {
    Outcome::Upstream(
        status,
        serde_json::json!({"error": {"message": message, "code": status}}).to_string(),
    )
}

/// Legacy `handleKieAudioTranscription` with `kieExecutor`: a task with the
/// upload as base64, then `pollKieTranscriptionResult` (the record polled
/// every two seconds for at most 120 seconds).
async fn kie<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    upload: &Upload,
) -> Flow {
    use crate::control_plane::video_jobs::media::{kie_state, KieState};
    let base = base.strip_suffix('/').unwrap_or(base);
    let authorization = format!("Bearer {key}");
    let task = object(&[
        ("model", Some(json_text(model))),
        (
            "input",
            Some(object(&[
                (
                    "file_name",
                    Some(json_text(&crate::audio_translation::upload_name(
                        &upload.name,
                    ))),
                ),
                (
                    "file_base64",
                    Some(json_text(
                        &base64::engine::general_purpose::STANDARD.encode(&upload.bytes),
                    )),
                ),
            ])),
        ),
    ]);
    let created = match transport
        .send(Exchange::post(
            format!("{base}/api/v1/jobs/createTask"),
            vec![
                ("authorization", authorization.clone()),
                ("content-type", JSON_TYPE.to_owned()),
            ],
            task.into_bytes(),
        ))
        .await
    {
        Ok(created) => created,
        Err(Thrown) => return Ok(kie_create_failure(502, "fetch failed")),
    };
    if !created.ok() {
        let text = created.text();
        let message = if text.is_empty() {
            format!("Kie createTask failed with status {}", created.status)
        } else {
            text
        };
        return Ok(kie_create_failure(created.status, &message));
    }
    let data = created.json()?;
    let task_id = [data["data"].get("taskId"), data.get("taskId")]
        .into_iter()
        .flatten()
        .find(|value| truthy(value))
        .map(js_string);
    let Some(task_id) = task_id else {
        return Ok(text_answer(
            [data["data"].get("text"), data.get("text")]
                .into_iter()
                .flatten()
                .find(|value| truthy(value)),
        ));
    };
    let mut url =
        reqwest::Url::parse(&format!("{base}/api/v1/jobs/recordInfo")).map_err(|_| Thrown)?;
    url.query_pairs_mut().append_pair("taskId", &task_id);
    let start = transport.elapsed();
    while transport.elapsed().saturating_sub(start) < POLL_DEADLINE {
        let polled = match transport
            .send(Exchange::get(
                url.to_string(),
                vec![("authorization", authorization.clone())],
            ))
            .await
        {
            Ok(polled) => polled,
            Err(Thrown) => return Ok(Outcome::Local(504, "fetch failed".to_owned())),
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
        match kie_state(&record) {
            KieState::Success => {
                return Ok(Outcome::Transcript(object(&[(
                    "text",
                    Some(json_text(&kie_text(&record))),
                )])))
            }
            KieState::Failed => {
                return Ok(Outcome::Local(
                    504,
                    "Kie transcription generation timed out or failed".to_owned(),
                ))
            }
            KieState::Pending => transport.sleep(POLL_INTERVAL).await,
        }
    }
    Ok(Outcome::Local(504, "Kie task timed out".to_owned()))
}

async fn rev_ai<T: Transport>(
    transport: &mut T,
    base: &str,
    auth: Vec<(&'static str, String)>,
    model: &str,
    upload: &Upload,
    boundary: &str,
) -> Flow {
    let options = object(&[("transcriber", Some(json_text(model)))]);
    let (body, content_type) = multipart(boundary, &[("options", options)], "media", upload);
    let submitted = transport
        .send(Exchange::post(
            format!("{base}/jobs"),
            with(auth.clone(), "content-type", content_type),
            body,
        ))
        .await?;
    if !submitted.ok() {
        return Ok(submitted.failed());
    }
    let job_url = format!("{base}/jobs/{}", template(submitted.json()?.get("id")));
    let decided = poll(transport, &job_url, &auth, |result| {
        match result.get("status").and_then(Value::as_str) {
            Some("transcribed") => Some(Ok(Outcome::Transcript(String::new()))),
            Some("failed") => Some(Ok(Outcome::Local(
                500,
                message(
                    &[result.get("failure_detail")],
                    "Rev AI transcription failed",
                ),
            ))),
            _ => None,
        }
    })
    .await;
    match decided {
        Some(Ok(Outcome::Transcript(_))) => {
            plain_transcript(transport, format!("{job_url}/transcript"), auth).await
        }
        Some(other) => other,
        None => Ok(Outcome::Local(
            504,
            "Rev AI transcription timed out after 120s".to_owned(),
        )),
    }
}

/// A finished job's plain text transcript as `{text}`.
async fn plain_transcript<T: Transport>(
    transport: &mut T,
    url: String,
    auth: Vec<(&'static str, String)>,
) -> Flow {
    let fetched = transport
        .send(Exchange::get(
            url,
            with(auth, "accept", "text/plain".to_owned()),
        ))
        .await?;
    if !fetched.ok() {
        return Ok(fetched.failed());
    }
    Ok(Outcome::Transcript(object(&[(
        "text",
        Some(json_text(&fetched.text())),
    )])))
}

/// Legacy `handleSpeechmaticsTranscription`: the batch job with its config,
/// poll, the `txt` transcript.
async fn speechmatics<T: Transport>(
    transport: &mut T,
    base: &str,
    auth: Vec<(&'static str, String)>,
    model: &str,
    upload: &Upload,
    boundary: &str,
) -> Flow {
    let config = format!(
        "{{\"type\":\"transcription\",\"transcription_config\":{{\"operating_point\":{}}}}}",
        json_text(model)
    );
    let (body, content_type) = multipart(boundary, &[("config", config)], "data_file", upload);
    let submitted = transport
        .send(Exchange::post(
            base.to_owned(),
            with(auth.clone(), "content-type", content_type),
            body,
        ))
        .await?;
    if !submitted.ok() {
        return Ok(submitted.failed());
    }
    let submitted = submitted.json()?;
    let Some(id) = submitted.get("id").filter(|id| truthy(id)) else {
        return Ok(Outcome::Local(
            502,
            "Speechmatics did not return a job id".to_owned(),
        ));
    };
    let job_url = format!("{base}/{}", js_string(id));
    let decided = poll(transport, &job_url, &auth, |result| {
        match result.pointer("/job/status").and_then(Value::as_str) {
            Some("done") => Some(Ok(Outcome::Transcript(String::new()))),
            Some("rejected") => Some(Ok(Outcome::Local(
                500,
                message(
                    &[result.pointer("/job/errors/0/message")],
                    "Speechmatics transcription failed",
                ),
            ))),
            _ => None,
        }
    })
    .await;
    match decided {
        Some(Ok(Outcome::Transcript(_))) => {
            plain_transcript(transport, format!("{job_url}/transcript?format=txt"), auth).await
        }
        Some(other) => other,
        None => Ok(Outcome::Local(
            504,
            "Speechmatics transcription timed out after 120s".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Replays scripted answers on a virtual clock and records the requests.
    struct Replay {
        answers: VecDeque<Value>,
        seen: Vec<Exchange>,
        clock: Duration,
    }

    impl Transport for Replay {
        async fn send(&mut self, exchange: Exchange) -> Result<Answer, Thrown> {
            self.seen.push(exchange);
            let answer = self.answers.pop_front().ok_or(Thrown)?;
            if answer.get("throw").is_some() {
                return Err(Thrown);
            }
            Ok(Answer {
                status: answer["status"].as_u64().unwrap() as u16,
                body: answer["body"].as_str().unwrap().as_bytes().to_vec(),
            })
        }

        async fn sleep(&mut self, duration: Duration) {
            self.clock += duration;
        }

        fn elapsed(&self) -> Duration {
            self.clock
        }
    }

    type Part<'a> = (&'a str, Option<&'a str>, Option<&'a str>, &'a [u8]);

    fn form_body(boundary: &str, parts: &[Part]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, file_name, content_type, content) in parts {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            let mut disposition = format!("Content-Disposition: form-data; name=\"{name}\"");
            if let Some(file_name) = file_name {
                disposition.push_str(&format!("; filename=\"{file_name}\""));
            }
            body.extend_from_slice(format!("{disposition}\r\n").as_bytes());
            if let Some(content_type) = content_type {
                body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
            }
            body.extend_from_slice(b"\r\n");
            body.extend_from_slice(content);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    /// The upload the route keeps for a case's form.
    fn upload_of(case: &Value) -> Upload {
        let model = format!(
            "{}/{}",
            case["provider"].as_str().unwrap(),
            case["model"].as_str().unwrap()
        );
        let file = &case["file"];
        let fields: Vec<(String, String)> = case["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| {
                (
                    field[0].as_str().unwrap().to_owned(),
                    field[1].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let mut parts: Vec<Part> = vec![("model", None, None, model.as_bytes())];
        for (name, value) in &fields {
            parts.push((name.as_str(), None, None, value.as_bytes()));
        }
        let content_type = file["type"].as_str().unwrap();
        parts.push((
            "file",
            Some(file["name"].as_str().unwrap()),
            (!content_type.is_empty()).then_some(content_type),
            file["data"].as_str().unwrap().as_bytes(),
        ));
        let body = form_body("frm", &parts);
        let form = crate::audio_transcription::parse_form(&body, "frm").unwrap();
        Upload::from_payload(&crate::audio_transcription::json_body(&form).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn handlers_replay_the_legacy_exchanges() {
        let oracle: Value =
            serde_json::from_str(include_str!("transcription_providers_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let provider = case["provider"].as_str().unwrap();
            let base = case["base"].as_str().unwrap();
            let label = format!("{provider} {} {}", case["model"], case["responses"]);
            let mut replay = Replay {
                answers: case["responses"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .cloned()
                    .collect(),
                seen: Vec::new(),
                clock: Duration::ZERO,
            };
            let outcome = run(
                &mut replay,
                provider,
                base,
                "secret",
                case["model"].as_str().unwrap(),
                &upload_of(case),
                "BOUNDARY",
            )
            .await;
            let requests = case["requests"].as_array().unwrap();
            assert_eq!(replay.seen.len(), requests.len(), "{label}");
            for (sent, expected) in replay.seen.iter().zip(requests) {
                assert_eq!(sent.method.as_str(), expected["method"], "{label}");
                assert_eq!(sent.url, expected["url"].as_str().unwrap(), "{label}");
                let headers: serde_json::Map<String, Value> = sent
                    .headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), Value::from(value.as_str())))
                    .collect();
                assert_eq!(&Value::Object(headers), &expected["headers"], "{label}");
                let body = sent
                    .body
                    .as_ref()
                    .map(|body| Value::from(String::from_utf8_lossy(body).into_owned()))
                    .unwrap_or(Value::Null);
                assert_eq!(body, expected["body"], "{label}");
            }
            let result = &case["result"];
            match outcome {
                Err(Thrown) => assert!(result.get("thrown").is_some(), "{label}"),
                Ok(Outcome::Transcript(body)) => {
                    assert_eq!(result["status"], 200, "{label}");
                    assert_eq!(body, result["body"].as_str().unwrap(), "{label}");
                }
                Ok(Outcome::Upstream(status, text)) => {
                    assert_eq!(result["status"], status, "{label}");
                    let body: Value =
                        serde_json::from_str(result["body"].as_str().unwrap()).unwrap();
                    assert_eq!(
                        body,
                        serde_json::json!({"error": {
                            "message": crate::audio_speech::failure_message(&text, status),
                            "code": status,
                        }}),
                        "{label}"
                    );
                }
                Ok(Outcome::Local(status, message)) => {
                    assert_eq!(result["status"], status, "{label}");
                    let body: Value =
                        serde_json::from_str(result["body"].as_str().unwrap()).unwrap();
                    assert_eq!(body["error"]["message"], message.as_str(), "{label}");
                }
            }
        }
    }

    #[test]
    fn accounts_and_endpoints_follow_the_registry() {
        let speak = reqwest::Url::parse("http://127.0.0.1:9/dg/v1/speak?x=1").unwrap();
        assert_eq!(
            base_url("deepgram", &speak).as_deref(),
            Some("http://127.0.0.1:9/dg/v1/listen")
        );
        let tts = reqwest::Url::parse("https://tts-rt.soniox.com/tts").unwrap();
        assert_eq!(
            base_url("soniox", &tts).as_deref(),
            Some("https://api.soniox.com/v1/transcriptions")
        );
        let own = reqwest::Url::parse("https://rev.example/speechtotext/v1/").unwrap();
        assert_eq!(
            base_url("rev-ai", &own).as_deref(),
            Some("https://rev.example/speechtotext/v1")
        );
        assert_eq!(base_url("openai", &own), None);
        assert!(transcription_only_url("gladia").is_some());
        assert!(transcription_only_url("deepgram").is_none());
        assert!(account_transcribes("nvidia") && serves("nvidia"));
        assert!(!serves("openai"));
        let kie = reqwest::Url::parse("http://127.0.0.1:9/kie/").unwrap();
        assert_eq!(
            base_url("kie", &kie).as_deref(),
            Some("http://127.0.0.1:9/kie")
        );
        assert!(account_transcribes("kie"));
        let own = crate::audio_transcription::SELF_HOSTED_STT;
        assert!(transcription_only_url(own).is_some() && !serves(own));
        assert_eq!(
            kie_text(&serde_json::json!({"text": "top", "data": {"response": {"text": 5}}})),
            "top"
        );
    }

    #[tokio::test]
    async fn outcomes_become_provider_answers() {
        let local = response(Outcome::Local(504, "timed out".to_owned()));
        assert_eq!(local.status().as_u16(), 504);
        assert!(local.headers().contains_key(LOCAL_ERROR_HEADER));
        assert_eq!(
            local_error_message(&local.text().await.unwrap()),
            "timed out"
        );
        let upstream = response(Outcome::Upstream(401, "nope".to_owned()));
        assert!(!upstream.headers().contains_key(LOCAL_ERROR_HEADER));
        assert_eq!(upstream.text().await.unwrap(), "nope");
        let invalid = execute(
            Request {
                provider: "deepgram".to_owned(),
                base_url: "https://api.deepgram.com/v1/listen".to_owned(),
                key: "k".to_owned(),
                model: "nova-3".to_owned(),
                payload: b"{}".to_vec(),
                query_key: false,
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(invalid.status().as_u16(), 400);
    }
}
