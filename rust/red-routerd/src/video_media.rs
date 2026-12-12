//! Synchronous video generation for the media-only accounts (legacy
//! `handleVideoGeneration` branches `kie-video`, `haiper-video`,
//! `leonardo-video`, `segmind`, `fal-ai-video` and the local `comfyui` and
//! `sdwebui-video` engines at the account's operator-configured base) and for the chat
//! accounts of DeepInfra, the Alibaba family and Agnes (`deepinfra-video`,
//! `dashscope-video` and the Agnes job presets), which present the chat
//! account's key to the provider's video API. A custom model that declares
//! the `videos` endpoint runs here too (`handleVideoGeneration` with a
//! `resolvedProvider`): its `generationConfig.preset` job preset (Agnes,
//! muapi, Sora), or the OpenAI-compatible endpoint beside its node's base URL.
//!
//! Each handler is written against a small [`Transport`], so the legacy
//! handlers' requests and answers replay exactly in the unit tests (oracle
//! `video-media`, recorded from the legacy handlers with scripted provider
//! answers). Over HTTP every request goes through the SSRF-checked direct
//! client: the provider calls honour the daemon's private-target setting and
//! a video download never reaches a private host.
use super::*;

#[path = "music_media.rs"]
pub(super) mod music;
#[path = "vertex_media.rs"]
pub(super) mod vertex_media;

/// The legacy `getConfiguredTimeout()` default of the fal queue.
const FAL_TIMEOUT_MS: f64 = 120_000.0;
/// Haiper and Leonardo poll every five seconds for five minutes.
const FIXED_POLL: Duration = Duration::from_secs(5);
const FIXED_DEADLINE: Duration = Duration::from_secs(300);
const JSON_TYPE: &str = "application/json";

/// The media-only providers this module serves.
pub(super) const SERVED: [&str; 8] = [
    "kie", "haiper", "leonardo", "segmind", "fal-ai", "comfyui", "sdwebui", "uc",
];
/// ComfyUI's history polling (`pollComfyResult` for video).
const COMFY_POLL: Duration = Duration::from_secs(2);
const COMFY_TIMEOUT_MS: u64 = 300_000;
/// The chat providers whose accounts also generate video here.
pub(super) const DUAL_USE: [&str; 7] = [
    "agnes",
    "deepinfra",
    "alibaba",
    "qwen-cloud",
    "bailian-coding-plan",
    "qwen-cloud-token-plan",
    "nanogpt",
];
/// The path of the legacy registry's nanogpt video endpoint (format
/// `openai-video`, `https://nano-gpt.com/api/v1/video/generations`), at the
/// origin of the account's chat endpoint.
const NANOGPT_VIDEO_PATH: &str = "/api/v1/video/generations";

/// A finished generation: the answer's `created` when the provider gives it
/// (fal), otherwise the current time, and the videos.
pub(super) struct Generated {
    pub(super) created: Option<f64>,
    pub(super) data: Vec<Value>,
}

impl Generated {
    pub(super) fn now(data: Vec<Value>) -> Self {
        Self {
            created: None,
            data,
        }
    }
}

type Outcome = Result<Generated, (u16, String)>;

/// One request a handler sends.
#[derive(Clone, Debug)]
struct Exchange {
    method: reqwest::Method,
    url: String,
    headers: Vec<(&'static str, String)>,
    body: Option<Vec<u8>>,
    timeout: Duration,
    /// The most answer bytes read.
    limit: usize,
    /// A finished video's download, never sent to a private host.
    download: bool,
}

impl Exchange {
    fn get(url: String, headers: Vec<(&'static str, String)>) -> Self {
        Self {
            method: reqwest::Method::GET,
            url,
            headers,
            body: None,
            timeout: POLL_TIMEOUT,
            limit: MAX_PROVIDER_ANSWER,
            download: false,
        }
    }

    fn post(url: String, headers: Vec<(&'static str, String)>, body: String) -> Self {
        Self {
            method: reqwest::Method::POST,
            url,
            headers,
            body: Some(body.into_bytes()),
            timeout: CREATE_TIMEOUT,
            limit: MAX_PROVIDER_ANSWER,
            download: false,
        }
    }

    fn download(url: String) -> Self {
        Self {
            timeout: CREATE_TIMEOUT,
            limit: MAX_VIDEO_DOWNLOAD,
            download: true,
            ..Self::get(url, Vec::new())
        }
    }

    fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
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

    fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    /// `isJsonObject(data) ? data : {}`.
    fn object(&self) -> Value {
        self.json()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}))
    }

    /// `JSON.stringify(await response.json().catch(() => ({})))`.
    fn restringified(&self) -> String {
        serde_json::from_slice::<Ordered>(&self.body)
            .map_or_else(|_| "{}".to_owned(), |answer| answer.stringify())
    }

    fn base64(&self) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(&self.body)
    }
}

/// Why a request got no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Network,
    TimedOut,
}

trait Transport {
    async fn send(&mut self, exchange: Exchange) -> Result<Answer, Failure>;
    async fn sleep(&mut self, duration: Duration);
    /// A random workflow seed (`Math.floor(Math.random() * 2 ** 32)`).
    fn seed(&mut self) -> u32;
}

/// The HTTP transport: a direct client pinned to each host's checked
/// addresses, the answer read up to the exchange's limit.
struct Http {
    allow_private: bool,
    /// A chat account's endpoint and its pinned client, used for requests to
    /// that origin.
    pinned: Option<(reqwest::Url, reqwest::Client)>,
}

impl Transport for Http {
    async fn send(&mut self, exchange: Exchange) -> Result<Answer, Failure> {
        let url = reqwest::Url::parse(&exchange.url).map_err(|_| Failure::Network)?;
        let allow_private = self.allow_private && !exchange.download;
        let client = match &self.pinned {
            Some((upstream, client)) if !exchange.download && upstream.origin() == url.origin() => {
                client.clone()
            }
            _ => super::super::search::direct_client(&url, allow_private)
                .await
                .ok_or(Failure::Network)?,
        };
        let mut request = client
            .request(exchange.method, url)
            .timeout(exchange.timeout);
        for (name, value) in exchange.headers {
            request = request.header(name, value);
        }
        if let Some(body) = exchange.body {
            request = request.body(body);
        }
        let failure = |error: reqwest::Error| {
            if error.is_timeout() {
                Failure::TimedOut
            } else {
                Failure::Network
            }
        };
        let mut response = request.send().await.map_err(failure)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failure)? {
            if body.len().saturating_add(chunk.len()) > exchange.limit {
                return Err(Failure::Network);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Answer { status, body })
    }

    async fn sleep(&mut self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    fn seed(&mut self) -> u32 {
        let mut bytes = [0; 4];
        if getrandom::fill(&mut bytes).is_err() {
            return 0;
        }
        u32::from_le_bytes(bytes)
    }
}

/// Generate through a media-only account.
pub(super) async fn generate(
    provider: &str,
    account: &MediaAccount,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let mut transport = Http {
        allow_private: account.allow_private,
        pinned: None,
    };
    run(
        provider,
        &mut transport,
        &account.base_url,
        account.api_key.as_str(),
        model,
        input,
    )
    .await
}

/// Generate through a chat account of a provider that also serves video: its
/// key goes to the provider's video API (beside the account's endpoint, or
/// the Alibaba region's media base).
pub(super) async fn generate_for_target(
    provider: &str,
    target: &crate::ModelTarget,
    allow_private: bool,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let key = target
        .provider_key
        .to_str()
        .ok()
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let base = match provider {
        "deepinfra" => deepinfra_base(&target.upstream),
        "agnes" => origin_base(&target.upstream),
        "nanogpt" => format!("{}{NANOGPT_VIDEO_PATH}", origin_base(&target.upstream)),
        _ => dashscope_media_base(provider, target.upstream.as_str()),
    };
    let mut transport = Http {
        allow_private,
        pinned: Some((target.upstream.clone(), target.client.clone())),
    };
    run(provider, &mut transport, &base, key, model, input).await
}

/// Generate through an account of a custom video model's provider: its key
/// goes to the model's job preset or to the OpenAI-compatible video endpoint
/// beside the node's base URL (legacy `providerSpecificData.baseUrl`).
pub(super) async fn generate_custom(
    target: &crate::ModelTarget,
    allow_private: bool,
    node_base: Option<&str>,
    preset: Option<&str>,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let key = target
        .provider_key
        .to_str()
        .ok()
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let mut transport = Http {
        allow_private,
        pinned: Some((target.upstream.clone(), target.client.clone())),
    };
    custom(&mut transport, node_base, preset, key, model, input).await
}

/// The native answer for a custom video model without a preset on a provider
/// that has no node base URL: the legacy fallback host is not contacted.
const CUSTOM_WITHOUT_BASE: &str =
    "Custom video model is not served by the native router: its provider has no base URL";

/// Legacy `handleVideoGeneration` for a custom model: a row with a
/// `generationConfig.preset` runs that job preset at the node's base URL
/// (`resolveJobBaseUrl`, the preset's own host without one), an unknown
/// preset is the legacy 502, and a row without one posts to the
/// OpenAI-compatible endpoint `resolveVideoBaseUrl` gives.
async fn custom<T: Transport>(
    transport: &mut T,
    node_base: Option<&str>,
    preset: Option<&str>,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let node_base = node_base
        .map(crate::audio_speech::js_trim)
        .filter(|base| !base.is_empty())
        .map(|base| base.trim_end_matches('/'));
    match preset {
        Some(name) => {
            let Some(preset) = job_preset(name) else {
                return Err((502, format!("Unknown video job preset: {name}")));
            };
            let base = node_base.unwrap_or(preset.fallback);
            job(transport, preset, base, key, model, input).await
        }
        None => {
            let Some(base) = node_base else {
                return Err((400, CUSTOM_WITHOUT_BASE.to_owned()));
            };
            let endpoint = if base.ends_with("/videos/generations") {
                base.to_owned()
            } else {
                format!("{base}/videos/generations")
            };
            openai_video(transport, &endpoint, key, model, input).await
        }
    }
}

async fn run<T: Transport>(
    provider: &str,
    transport: &mut T,
    base_url: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let base = base_url.strip_suffix('/').unwrap_or(base_url);
    match provider {
        "kie" => kie(transport, base, key, model, input).await,
        "haiper" => haiper(transport, base, key, input).await,
        "leonardo" => leonardo(transport, base, key, input).await,
        "segmind" => segmind(transport, base, key, model, input).await,
        "fal-ai" => fal(transport, base, key, model, input).await,
        "comfyui" => comfyui(transport, base, model, input).await,
        "sdwebui" => sdwebui(transport, base, input).await,
        "deepinfra" => deepinfra(transport, base, key, model, input).await,
        "agnes" => agnes(transport, base, key, model, input).await,
        "nanogpt" => openai_video(transport, base, key, model, input).await,
        "uc" => uc(transport, base, key, model, input).await,
        "alibaba" | "qwen-cloud" | "bailian-coding-plan" | "qwen-cloud-token-plan" => {
            dashscope(transport, provider, base, key, model, input).await
        }
        _ => Err((
            400,
            format!("Video provider {provider} is not served by the native router"),
        )),
    }
}

fn sanitized(message: &str) -> String {
    crate::error_sanitization::sanitize_error_message(message)
}

// ---------------------------------------------------------------- UC direct

/// The uc-direct video endpoint beside the account's API base (legacy
/// `UC_DIRECT_VIDEO_URL`, `https://api.uncensored.com/api/v1/videos/generations`).
const UC_VIDEO_PATH: &str = "/videos/generations";
/// Legacy `UC_DEFAULT_VIDEO_MODEL`.
const UC_DEFAULT_MODEL: &str = "wan-2.2-spicy";
/// Legacy `UC_POLL_TIMEOUT_MS_DEFAULT` and `UC_POLL_INTERVAL_MS_DEFAULT`.
const UC_POLL_TIMEOUT_MS: f64 = 300_000.0;
const UC_POLL_INTERVAL_MS: f64 = 3_000.0;
/// A UC key that is not a uc-direct key names the persona web session, which
/// has no native credential.
const UC_WEB_SESSION: &str = "UC video needs a web-session credential";

/// Legacy `extractUcDirectVideo`.
#[derive(Default)]
struct UcJob {
    url: Option<String>,
    status_url: Option<String>,
    status: Option<String>,
    request_id: Option<String>,
}

fn uc_job(answer: &Value) -> UcJob {
    let mut job = UcJob::default();
    let Some(record) = answer.as_object() else {
        return job;
    };
    let non_empty = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    job.status = record
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_owned);
    job.status_url = record
        .get("status_url")
        .and_then(Value::as_str)
        .map(str::to_owned);
    job.request_id = non_empty(
        ["request_id", "id", "job_id"]
            .into_iter()
            .find_map(|key| record.get(key).filter(|value| !value.is_null())),
    );
    if let Some(Value::Array(items)) = record.get("data") {
        job.url = items.iter().find_map(|item| non_empty(item.get("url")));
    }
    job.url = job
        .url
        .or_else(|| non_empty(record.get("url")))
        .or_else(|| non_empty(record.get("video_url")))
        .or_else(|| non_empty(record.get("video").and_then(|video| video.get("url"))))
        .or_else(|| non_empty(record.get("output")));
    job
}

/// Legacy `isDirectFailed`.
fn uc_failed(job: &UcJob) -> bool {
    matches!(
        job.status.as_deref().map(str::to_lowercase).as_deref(),
        Some("failed" | "error" | "canceled" | "cancelled")
    )
}

/// Legacy `buildDirectSuccess`.
fn uc_finished(job: UcJob, url: String) -> Generated {
    let mut video = Map::new();
    video.insert("url".to_owned(), Value::from(url));
    video.insert("format".to_owned(), Value::from("mp4"));
    if let Some(id) = job.request_id {
        video.insert("request_id".to_owned(), Value::from(id));
    }
    if let Some(status) = job.status.filter(|status| !status.is_empty()) {
        video.insert("status".to_owned(), Value::from(status));
    }
    Generated::now(vec![Value::Object(video)])
}

/// Legacy `normalizePositiveNumber` of a body field.
fn uc_positive(input: &SyncInput, key: &str, fallback: f64) -> f64 {
    let value = input
        .body
        .get(key)
        .map_or(f64::NAN, super::jina_foundation::js_number);
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

/// The first 500 UTF-16 code units of a text (`text.slice(0, 500)`).
fn utf16_head(text: &str) -> &str {
    let mut units = 0;
    let mut end = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > 500 {
            break;
        }
        end = index + character.len_utf8();
    }
    &text[..end]
}

/// Legacy `handleUcVideoGeneration` on the uc-direct REST path: submit the
/// job with the account's `X-api-key`, then poll its `status_url` until the
/// video, a failed status or the deadline; a callback-only job answers its id.
async fn uc<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let Some(prompt) = input.prompt.as_deref() else {
        return Err((400, "Prompt is required for UC video generation".to_owned()));
    };
    if !crate::media_providers::uc_direct_key(key) {
        return Err((400, UC_WEB_SESSION.to_owned()));
    }
    let key = crate::audio_speech::js_trim(key).to_owned();
    // Legacy resolveUcVideoModel.
    let model = model
        .strip_prefix("uc-direct/")
        .or_else(|| model.strip_prefix("uc/"))
        .unwrap_or(model);
    let model = if model.is_empty() {
        UC_DEFAULT_MODEL
    } else {
        model
    };
    let mut body = Map::new();
    body.insert("model".to_owned(), Value::from(model));
    body.insert("prompt".to_owned(), Value::from(prompt));
    for field in ["size", "aspect_ratio", "resolution"] {
        if let Some(Value::String(text)) = input.body.get(field) {
            let text = crate::audio_speech::js_trim(text);
            if !text.is_empty() {
                body.insert(field.to_owned(), Value::from(text));
            }
        }
    }
    if let Some(duration) = input.body.get("duration").filter(|value| !value.is_null()) {
        let duration = super::jina_foundation::js_number(duration);
        if duration.is_finite() {
            body.insert("duration".to_owned(), crate::a2a::js_number_value(duration));
        }
    }
    // Legacy resolveUcInputImage.
    if let Some(image) = ["image", "image_url", "input_image", "media"]
        .into_iter()
        .filter_map(|field| input.body.get(field).and_then(Value::as_str))
        .map(crate::audio_speech::js_trim)
        .find(|image| !image.is_empty())
    {
        body.insert("image".to_owned(), Value::from(image));
    }
    let fetch_failed = || (502, sanitized(FETCH_FAILED));
    let answer = transport
        .send(Exchange::post(
            format!("{base}{UC_VIDEO_PATH}"),
            vec![
                ("x-api-key", key.clone()),
                ("content-type", JSON_TYPE.to_owned()),
            ],
            Value::Object(body).to_string(),
        ))
        .await
        .map_err(|_| fetch_failed())?;
    if !answer.ok() {
        let text = answer.text();
        let detail = utf16_head(&text);
        return Err((
            answer.status,
            if detail.is_empty() {
                format!("UC direct video generation failed (HTTP {})", answer.status)
            } else {
                detail.to_owned()
            },
        ));
    }
    let Some(submitted) = answer.json() else {
        return Err((
            502,
            "UC direct returned a non-JSON video response".to_owned(),
        ));
    };
    let mut job = uc_job(&submitted);
    let job_failed = |job: &UcJob| {
        format!(
            "UC direct video job failed (status: {})",
            job.status.as_deref().unwrap_or_default()
        )
    };
    if uc_failed(&job) {
        return Err((502, job_failed(&job)));
    }
    if let Some(url) = job.url.take() {
        return Ok(uc_finished(job, url));
    }
    let Some(status_url) = job.status_url.take().filter(|url| !url.is_empty()) else {
        return match job.request_id {
            Some(id) => {
                let status = job
                    .status
                    .filter(|status| !status.is_empty())
                    .unwrap_or_else(|| "pending".to_owned());
                Ok(Generated::now(vec![json!({
                    "request_id": id, "status": status, "format": "mp4"
                })]))
            }
            None => Err((
                502,
                "UC direct video job returned no url, status_url, or job id".to_owned(),
            )),
        };
    };
    let timeout =
        Duration::try_from_secs_f64(uc_positive(input, "timeout_ms", UC_POLL_TIMEOUT_MS) / 1000.0)
            .ok();
    let interval = Duration::try_from_secs_f64(
        uc_positive(input, "poll_interval_ms", UC_POLL_INTERVAL_MS) / 1000.0,
    )
    .unwrap_or(Duration::MAX);
    let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
    loop {
        let answer = transport
            .send(Exchange::get(
                status_url.clone(),
                vec![("x-api-key", key.clone())],
            ))
            .await
            .map_err(|_| fetch_failed())?;
        if !answer.ok() {
            return Err((
                answer.status,
                format!("UC direct status poll failed (HTTP {})", answer.status),
            ));
        }
        let Some(polled) = answer.json() else {
            return Err((
                502,
                "UC direct status poll returned a non-JSON response".to_owned(),
            ));
        };
        let mut job = uc_job(&polled);
        if uc_failed(&job) {
            return Err((502, job_failed(&job)));
        }
        if let Some(url) = job.url.take() {
            return Ok(uc_finished(job, url));
        }
        if deadline.is_some_and(|deadline| {
            Instant::now()
                .checked_add(interval)
                .is_none_or(|next| next >= deadline)
        }) {
            break;
        }
        transport.sleep(interval).await;
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            break;
        }
    }
    Err((
        504,
        "UC direct video generation timed out waiting for a result".to_owned(),
    ))
}

/// A failure the legacy handler threw and caught: the error's `String()`,
/// sanitized.
fn thrown(status: u16, message: &str) -> (u16, String) {
    let message = sanitized(message);
    if message.is_empty() {
        (status, "Video provider error".to_owned())
    } else {
        (status, message)
    }
}

/// A thrown error the legacy handler did not catch.
fn uncaught() -> (u16, String) {
    (502, SYNC_FALLBACK.to_owned())
}

fn fetch_failed(_: Failure) -> (u16, String) {
    (502, FETCH_FAILED.to_owned())
}

/// JavaScript `a || b || ...` over optional values.
fn first_truthy<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> Option<&'a Value> {
    values.into_iter().flatten().find(|value| truthy(value))
}

fn mp4_url(url: String) -> Value {
    json!({ "url": url, "format": "mp4" })
}

fn mp4_data(answer: &Answer) -> Value {
    json!({ "b64_json": answer.base64(), "format": "mp4" })
}

// ---------------------------------------------------------------- Kie

/// The KIE `createTask` body of `handleKieVideoGeneration`.
fn kie_payload(model: &str, prompt: &str, body: &Map<String, Value>) -> String {
    let duration = first_truthy([body.get("duration")]).map_or_else(|| "5".to_owned(), js_string);
    let aspect_ratio = body
        .get("aspect_ratio")
        .and_then(Value::as_str)
        .unwrap_or("16:9");
    let sound = body.get("sound") == Some(&Value::Bool(true));
    format!(
        "{{\"model\":{},\"input\":{{\"prompt\":{},\"duration\":{},\"aspect_ratio\":{},\"sound\":{sound}}}}}",
        Value::from(model),
        Value::from(prompt),
        Value::from(duration),
        Value::from(aspect_ratio),
    )
}

fn object_field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|field| field.is_object())
}

/// Legacy `getKieTaskId`.
fn kie_task_id(created: &Value) -> Option<String> {
    let data = object_field(created, "data");
    first_truthy([
        data.and_then(|data| data.get("taskId")),
        created.get("taskId"),
    ])
    .map(js_string)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum KieState {
    Success,
    Failed,
    Pending,
}

/// Legacy `normalizeKieTaskState`.
pub(crate) fn kie_state(record: &Value) -> KieState {
    let data = object_field(record, "data");
    let field = |key: &str| data.and_then(|data| data.get(key));
    let state = [
        field("status"),
        field("state"),
        field("successFlag"),
        record.get("msg"),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_null())
    .map_or_else(|| "PENDING".to_owned(), js_string)
    .to_uppercase();
    if matches!(
        state.as_str(),
        "SUCCESS" | "1" | "FINISHED" | "COMPLETE" | "COMPLETED"
    ) || state.contains("SUCCESS")
    {
        KieState::Success
    } else if matches!(state.as_str(), "FAIL" | "FAILED" | "ERROR" | "2" | "3")
        || state.contains("FAIL")
        || state.contains("ERROR")
    {
        KieState::Failed
    } else {
        KieState::Pending
    }
}

/// Legacy `parseKieResultJson`.
pub(crate) fn kie_result_json(record: &Value) -> Value {
    let result = object_field(record, "data").and_then(|data| data.get("resultJson"));
    let parsed = match result {
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok(),
        other => other.cloned(),
    };
    parsed.filter(Value::is_object).unwrap_or_else(|| json!({}))
}

/// Legacy `normalizeKieVideoResult`.
fn kie_urls(record: &Value) -> Vec<String> {
    let result = kie_result_json(record);
    let response = object_field(record, "data").and_then(|data| object_field(data, "response"));
    let urls = [
        result.get("resultUrls"),
        result.get("videoUrls"),
        response.and_then(|response| response.get("resultUrls")),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_array);
    urls.into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The failure message of a failed KIE task.
fn kie_failure(record: &Value) -> String {
    let data = object_field(record, "data");
    let field = |key: &str| data.and_then(|data| data.get(key));
    first_truthy([field("failMsg"), field("errorMessage"), record.get("msg")])
        .map_or_else(|| "KIE video task failed".to_owned(), js_string)
}

/// The message of a `createTask` answer without a task id.
fn kie_create_error(created: &Value) -> String {
    first_truthy([
        created.get("msg"),
        created.get("message"),
        created.get("error"),
    ])
    .map_or_else(
        || "KIE video generation did not return taskId".to_owned(),
        js_string,
    )
}

/// Legacy `handleKieVideoGeneration` with `kieExecutor`: create the task,
/// poll its record until a final state or the deadline.
async fn kie<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let body = &input.body;
    let timeout = duration_ms(positive_or(body.get("timeout_ms"), SYNC_TIMEOUT_MS));
    let interval = duration_ms(positive_or(
        body.get("poll_interval_ms"),
        SYNC_POLL_INTERVAL_MS,
    ));
    if key.is_empty() {
        return Err((401, "KIE API key is required".to_owned()));
    }
    let network = |_| thrown(502, "TypeError: fetch failed");
    let authorization = format!("Bearer {key}");
    let created = transport
        .send(Exchange::post(
            format!("{base}/api/v1/jobs/createTask"),
            vec![
                ("authorization", authorization.clone()),
                ("content-type", JSON_TYPE.to_owned()),
            ],
            kie_payload(model, input.prompt.as_deref().unwrap_or_default(), body),
        ))
        .await
        .map_err(network)?;
    if !created.ok() {
        let text = created.text();
        let message = if text.is_empty() {
            format!("Kie createTask failed with status {}", created.status)
        } else {
            text
        };
        return Err(thrown(created.status, &format!("Error: {message}")));
    }
    let created = created.object();
    let Some(task_id) = kie_task_id(&created) else {
        return Err((502, kie_create_error(&created)));
    };
    let mut status_url = reqwest::Url::parse(&format!("{base}/api/v1/jobs/recordInfo"))
        .map_err(|_| network(Failure::Network))?;
    status_url.query_pairs_mut().append_pair("taskId", &task_id);
    let deadline = Instant::now().checked_add(timeout);
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        let polled = transport
            .send(Exchange::get(
                status_url.to_string(),
                vec![("authorization", authorization.clone())],
            ))
            .await
            .map_err(network)?;
        if !polled.ok() {
            let text = polled.text();
            let message = if text.is_empty() {
                format!("Kie poll failed with status {}", polled.status)
            } else {
                text
            };
            return Err(thrown(polled.status, &format!("Error: {message}")));
        }
        let record = polled.object();
        match kie_state(&record) {
            KieState::Success => {
                return Ok(Generated::now(
                    kie_urls(&record).into_iter().map(mp4_url).collect(),
                ))
            }
            KieState::Failed => return Err((502, kie_failure(&record))),
            KieState::Pending => transport.sleep(interval).await,
        }
    }
    Err(thrown(504, "Error: Kie task timed out"))
}

// ---------------------------------------------------------------- Haiper and Leonardo

/// The JSON of a prompt field, absent like `JSON.stringify` drops `undefined`.
fn prompt_field(input: &SyncInput) -> String {
    input.prompt.as_deref().map_or_else(String::new, |prompt| {
        format!("\"prompt\":{},", Value::from(prompt))
    })
}

/// Legacy `handleHaiperVideoGeneration`: submit a four-second job, poll it
/// every five seconds and download the finished video.
async fn haiper<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    input: &SyncInput,
) -> Outcome {
    let payload = format!(
        "{{{}\"duration\":4,\"aspect_ratio\":\"16:9\"}}",
        prompt_field(input)
    );
    let created = transport
        .send(Exchange::post(
            format!("{base}/jobs/gen2/text2video"),
            vec![
                ("content-type", JSON_TYPE.to_owned()),
                ("haiper_key", key.to_owned()),
            ],
            payload,
        ))
        .await
        .map_err(fetch_failed)?;
    if !created.ok() {
        return Err((created.status, created.text()));
    }
    let created = created
        .json()
        .filter(|created| !created.is_null())
        .ok_or_else(uncaught)?;
    let job_id = created
        .get("job_id")
        .map_or_else(|| "undefined".to_owned(), js_string);
    let status_url = format!("{base}/jobs/{}", encoded(&job_id));
    let deadline = Instant::now().checked_add(FIXED_DEADLINE);
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        transport.sleep(FIXED_POLL).await;
        let polled = transport
            .send(Exchange::get(
                status_url.clone(),
                vec![("haiper_key", key.to_owned())],
            ))
            .await
            .map_err(fetch_failed)?;
        let status = polled
            .json()
            .filter(|status| !status.is_null())
            .ok_or_else(uncaught)?;
        let state = status.get("status").and_then(Value::as_str);
        if matches!(state, Some("completed" | "succeeded")) {
            let output = status.get("output");
            if let Some(url) = first_truthy([
                status.get("creation_url"),
                output.and_then(|output| output.get("video_url")),
            ]) {
                let video = transport
                    .send(Exchange::download(js_string(url)))
                    .await
                    .map_err(fetch_failed)?;
                return Ok(Generated::now(vec![mp4_data(&video)]));
            }
        }
        if state == Some("failed") {
            return Err((502, "Haiper video generation failed".to_owned()));
        }
    }
    Err((504, "Haiper video generation timed out".to_owned()))
}

/// Legacy `handleLeonardoVideoGeneration`: submit a Phoenix generation, poll
/// it every five seconds and download the finished video.
async fn leonardo<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    input: &SyncInput,
) -> Outcome {
    let authorization = format!("Bearer {key}");
    let payload = format!(
        "{{\"modelId\":\"phoenix\",{}\"width\":1024,\"height\":576,\"num_frames\":24}}",
        prompt_field(input)
    );
    let created = transport
        .send(Exchange::post(
            format!("{base}/generations"),
            vec![
                ("content-type", JSON_TYPE.to_owned()),
                ("authorization", authorization.clone()),
            ],
            payload,
        ))
        .await
        .map_err(fetch_failed)?;
    if !created.ok() {
        return Err((created.status, created.text()));
    }
    let created = created
        .json()
        .filter(|created| !created.is_null())
        .ok_or_else(uncaught)?;
    let job = created.get("sdGenerationJob");
    let Some(generation_id) = first_truthy([job.and_then(|job| job.get("generationId"))]) else {
        return Err((502, "No generation ID returned".to_owned()));
    };
    let status_url = format!("{base}/generations/{}", encoded(&js_string(generation_id)));
    let deadline = Instant::now().checked_add(FIXED_DEADLINE);
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        transport.sleep(FIXED_POLL).await;
        let polled = transport
            .send(Exchange::get(
                status_url.clone(),
                vec![("authorization", authorization.clone())],
            ))
            .await
            .map_err(fetch_failed)?;
        let status = polled
            .json()
            .filter(|status| !status.is_null())
            .ok_or_else(uncaught)?;
        let generation = first_truthy([status.get("generations_by_pk")]).unwrap_or(&status);
        let state = generation.get("status").and_then(Value::as_str);
        if state == Some("COMPLETE") {
            let first = generation
                .get("generated_images")
                .and_then(|images| images.get(0));
            if let Some(url) = first_truthy([first.and_then(|image| image.get("url"))]) {
                let video = transport
                    .send(Exchange::download(js_string(url)))
                    .await
                    .map_err(fetch_failed)?;
                return Ok(Generated::now(vec![mp4_data(&video)]));
            }
        }
        if state == Some("FAILED") {
            return Err((502, "Leonardo video generation failed".to_owned()));
        }
    }
    Err((504, "Leonardo video generation timed out".to_owned()))
}

// ---------------------------------------------------------------- Segmind

/// Legacy `buildSegmindVideoBody`.
fn segmind_payload(prompt: &str, body: &Map<String, Value>) -> String {
    let mut fields = vec![format!("\"prompt\":{}", Value::from(prompt))];
    if let Some(negative) = body.get("negative_prompt").and_then(Value::as_str) {
        fields.push(format!("\"negative_prompt\":{}", Value::from(negative)));
    }
    if let Some(seed) = body.get("seed").and_then(Value::as_f64) {
        fields.push(format!("\"seed\":{}", js_number_json(seed)));
    }
    if body
        .get("duration")
        .is_some_and(|duration| !duration.is_null())
    {
        fields.push(format!(
            "\"duration\":{}",
            js_number_json(js_number(body.get("duration")))
        ));
    }
    if let Some(aspect_ratio) = body.get("aspect_ratio").and_then(Value::as_str) {
        fields.push(format!("\"aspect_ratio\":{}", Value::from(aspect_ratio)));
    }
    format!("{{{}}}", fields.join(","))
}

/// Legacy `handleSegmindVideoGeneration` with `segmindRequest`: the model's
/// endpoint answers the video bytes.
async fn segmind<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let payload = segmind_payload(input.prompt.as_deref().unwrap_or_default(), &input.body);
    let answer = transport
        .send(
            Exchange::post(
                format!("{base}/{model}"),
                vec![
                    ("content-type", JSON_TYPE.to_owned()),
                    ("x-api-key", key.to_owned()),
                ],
                payload,
            )
            .limit(MAX_VIDEO_DOWNLOAD),
        )
        .await
        .map_err(|_| {
            (
                502,
                format!("Video provider error: {}", sanitized(FETCH_FAILED)),
            )
        })?;
    if !answer.ok() {
        let message = sanitized(&answer.text());
        return Err(if message.is_empty() {
            (
                answer.status,
                format!("Segmind request failed ({})", answer.status),
            )
        } else {
            (answer.status, message)
        });
    }
    Ok(Generated::now(vec![mp4_data(&answer)]))
}

// ---------------------------------------------------------------- Local engines

/// `(body.size || "512x512").split("x").map(Number)` with each side
/// `|| 512`; a size that is not a string is the legacy uncaught error.
fn engine_size(body: &Map<String, Value>) -> Result<(f64, f64), (u16, String)> {
    let size = match body.get("size").filter(|size| truthy(size)) {
        None => "512x512",
        Some(Value::String(size)) => size.as_str(),
        Some(_) => return Err(uncaught()),
    };
    let mut parts = size.split('x');
    let side = |part: Option<&str>| {
        let number = part.map_or(f64::NAN, js_text_number);
        if number.is_nan() || number == 0.0 {
            512.0
        } else {
            number
        }
    };
    Ok((side(parts.next()), side(parts.next())))
}

/// `value || fallback`.
fn or_value(value: Option<&Value>, fallback: Ordered) -> Ordered {
    value
        .filter(|value| truthy(value))
        .map_or(fallback, ordered)
}

fn object(entries: Vec<(&str, Ordered)>) -> Ordered {
    Ordered::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn text(value: &str) -> Ordered {
    Ordered::String(value.to_owned())
}

/// A workflow link `[node, slot]`.
fn link(node: &str, slot: f64) -> Ordered {
    Ordered::Array(vec![text(node), Ordered::Number(slot)])
}

/// A JavaScript text field: absent when the value is.
fn text_field(prompt: Option<&str>) -> Vec<(&'static str, Ordered)> {
    prompt
        .map(|prompt| ("text", text(prompt)))
        .into_iter()
        .collect()
}

/// The legacy AnimateDiff workflow of `handleComfyUIVideoGeneration`.
fn comfy_workflow(model: &str, input: &SyncInput, seed: u32) -> Result<Ordered, (u16, String)> {
    let body = &input.body;
    let (width, height) = engine_size(body)?;
    let mut positive = text_field(input.prompt.as_deref());
    positive.push(("clip", link("1", 1.0)));
    let negative = vec![
        ("text", or_value(body.get("negative_prompt"), text(""))),
        ("clip", link("1", 1.0)),
    ];
    Ok(object(vec![
        (
            "1",
            object(vec![
                ("class_type", text("CheckpointLoaderSimple")),
                ("inputs", object(vec![("ckpt_name", text(model))])),
            ]),
        ),
        (
            "2",
            object(vec![
                ("class_type", text("CLIPTextEncode")),
                ("inputs", object(positive)),
            ]),
        ),
        (
            "3",
            object(vec![
                ("class_type", text("CLIPTextEncode")),
                ("inputs", object(negative)),
            ]),
        ),
        (
            "4",
            object(vec![
                ("class_type", text("EmptyLatentImage")),
                (
                    "inputs",
                    object(vec![
                        ("width", Ordered::Number(width)),
                        ("height", Ordered::Number(height)),
                        (
                            "batch_size",
                            or_value(body.get("frames"), Ordered::Number(16.0)),
                        ),
                    ]),
                ),
            ]),
        ),
        (
            "5",
            object(vec![
                ("class_type", text("KSampler")),
                (
                    "inputs",
                    object(vec![
                        ("seed", Ordered::Number(f64::from(seed))),
                        ("steps", or_value(body.get("steps"), Ordered::Number(20.0))),
                        ("cfg", or_value(body.get("cfg_scale"), Ordered::Number(7.0))),
                        ("sampler_name", text("euler")),
                        ("scheduler", text("normal")),
                        ("denoise", Ordered::Number(1.0)),
                        ("model", link("1", 0.0)),
                        ("positive", link("2", 0.0)),
                        ("negative", link("3", 0.0)),
                        ("latent_image", link("4", 0.0)),
                    ]),
                ),
            ]),
        ),
        (
            "6",
            object(vec![
                ("class_type", text("VAEDecode")),
                (
                    "inputs",
                    object(vec![("samples", link("5", 0.0)), ("vae", link("1", 2.0))]),
                ),
            ]),
        ),
        (
            "7",
            object(vec![
                ("class_type", text("SaveAnimatedWEBP")),
                (
                    "inputs",
                    object(vec![
                        ("filename_prefix", text("omniroute_video")),
                        ("fps", or_value(body.get("fps"), Ordered::Number(8.0))),
                        ("lossless", Ordered::Bool(false)),
                        ("quality", Ordered::Number(80.0)),
                        ("method", text("default")),
                        ("images", link("6", 0.0)),
                    ]),
                ),
            ]),
        ),
    ]))
}

/// `Object.values` order: integer keys ascending, then the others.
fn js_values(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(entries) => {
            let index = |key: &str| {
                key.parse::<u32>()
                    .ok()
                    .filter(|number| *number != u32::MAX && number.to_string() == key)
            };
            let mut numeric: Vec<(u32, &Value)> = entries
                .iter()
                .filter_map(|(key, value)| index(key).map(|number| (number, value)))
                .collect();
            numeric.sort_by_key(|(number, _)| *number);
            numeric
                .into_iter()
                .map(|(_, value)| value)
                .chain(
                    entries
                        .iter()
                        .filter(|(key, _)| index(key).is_none())
                        .map(|(_, value)| value),
                )
                .collect()
        }
        _ => Vec::new(),
    }
}

/// A finished ComfyUI history entry's outputs (`outputs` with a key).
fn comfy_outputs<'a>(history: &'a Value, prompt_id: &str) -> Option<&'a Value> {
    history
        .get(prompt_id)
        .filter(|entry| entry.is_object())
        .and_then(|entry| entry.get("outputs"))
        .filter(|outputs| !js_values(outputs).is_empty())
}

/// Legacy `extractComfyOutputFiles`: (filename, subfolder, type).
fn comfy_files(outputs: &Value) -> Vec<(String, String, String)> {
    let field =
        |file: &Value, key: &str| file.get(key).filter(|value| truthy(value)).map(js_string);
    js_values(outputs)
        .into_iter()
        .filter_map(|node| {
            first_truthy([node.get("images"), node.get("gifs"), node.get("audio")])
                .and_then(Value::as_array)
        })
        .flatten()
        .map(|file| {
            (
                file.get("filename")
                    .map_or_else(|| "undefined".to_owned(), js_string),
                field(file, "subfolder").unwrap_or_default(),
                field(file, "type").unwrap_or_else(|| "output".to_owned()),
            )
        })
        .collect()
}

/// A 2xx answer the legacy handler parsed with `response.json()`.
fn engine_json(answer: &Answer) -> Result<Value, (u16, String)> {
    answer
        .json()
        .ok_or_else(|| thrown(502, "SyntaxError: invalid JSON answer"))
}

/// Legacy `handleComfyUIVideoGeneration` with the shared ComfyUI client:
/// queue the workflow, poll its history every two seconds for five minutes and
/// download each output file as a WebP animation.
async fn comfyui<T: Transport>(
    transport: &mut T,
    base: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let workflow = comfy_workflow(model, input, transport.seed())?;
    comfy_run(transport, base, workflow, "webp").await
}

/// The shared ComfyUI client (`submitComfyWorkflow`, `pollComfyResult`,
/// `extractComfyOutputFiles` and `fetchComfyOutput`): queue the workflow,
/// poll its history and answer each output file as base64 of the format.
async fn comfy_run<T: Transport>(
    transport: &mut T,
    base: &str,
    workflow: Ordered,
    format: &str,
) -> Outcome {
    let network = |_| thrown(502, "TypeError: fetch failed");
    let payload = object(vec![("prompt", workflow)]).stringify();
    let submitted = transport
        .send(Exchange::post(
            format!("{base}/prompt"),
            vec![("content-type", JSON_TYPE.to_owned())],
            payload,
        ))
        .await
        .map_err(network)?;
    if !submitted.ok() {
        return Err(thrown(
            502,
            &format!(
                "Error: ComfyUI submit failed ({}): {}",
                submitted.status,
                submitted.text()
            ),
        ));
    }
    let submitted = engine_json(&submitted)?;
    let Some(prompt_id) = submitted
        .get("prompt_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
    else {
        return Err(thrown(
            502,
            "Error: ComfyUI submit failed: missing prompt_id",
        ));
    };
    let history_url = format!("{base}/history/{}", encoded(&prompt_id));
    let started = Instant::now();
    let outputs = loop {
        if started.elapsed() >= Duration::from_millis(COMFY_TIMEOUT_MS) {
            return Err(thrown(
                502,
                &format!("Error: ComfyUI prompt {prompt_id} timed out after {COMFY_TIMEOUT_MS}ms"),
            ));
        }
        transport.sleep(COMFY_POLL).await;
        let polled = transport
            .send(Exchange::get(history_url.clone(), Vec::new()))
            .await
            .map_err(network)?;
        if !polled.ok() {
            continue;
        }
        let history = engine_json(&polled)?;
        if let Some(outputs) = comfy_outputs(&history, &prompt_id) {
            break outputs.clone();
        }
    };
    let mut videos = Vec::new();
    for (filename, subfolder, kind) in comfy_files(&outputs) {
        let mut url =
            reqwest::Url::parse(&format!("{base}/view")).map_err(|_| network(Failure::Network))?;
        url.query_pairs_mut()
            .append_pair("filename", &filename)
            .append_pair("subfolder", &subfolder)
            .append_pair("type", &kind);
        let file = transport
            .send(Exchange::get(url.to_string(), Vec::new()).limit(MAX_VIDEO_DOWNLOAD))
            .await
            .map_err(network)?;
        if !file.ok() {
            return Err(thrown(
                502,
                &format!("Error: ComfyUI fetch output failed ({})", file.status),
            ));
        }
        videos.push(json!({ "b64_json": file.base64(), "format": format }));
    }
    Ok(Generated::now(videos))
}

/// Legacy `handleSDWebUIVideoGeneration`: one AnimateDiff call answering the
/// video (or frames) as base64.
async fn sdwebui<T: Transport>(transport: &mut T, base: &str, input: &SyncInput) -> Outcome {
    let body = &input.body;
    let (width, height) = engine_size(body)?;
    let mut payload: Vec<(&str, Ordered)> = input
        .prompt
        .as_deref()
        .map(|prompt| ("prompt", text(prompt)))
        .into_iter()
        .collect();
    payload.extend([
        (
            "negative_prompt",
            or_value(body.get("negative_prompt"), text("")),
        ),
        ("width", Ordered::Number(width)),
        ("height", Ordered::Number(height)),
        ("steps", or_value(body.get("steps"), Ordered::Number(20.0))),
        (
            "cfg_scale",
            or_value(body.get("cfg_scale"), Ordered::Number(7.0)),
        ),
        (
            "frames",
            or_value(body.get("frames"), Ordered::Number(16.0)),
        ),
        ("fps", or_value(body.get("fps"), Ordered::Number(8.0))),
    ]);
    let answer = transport
        .send(
            Exchange::post(
                format!("{base}/animatediff/v1/generate"),
                vec![("content-type", JSON_TYPE.to_owned())],
                object(payload).stringify(),
            )
            .limit(MAX_VIDEO_DOWNLOAD),
        )
        .await
        .map_err(|_| thrown(502, "TypeError: fetch failed"))?;
    if !answer.ok() {
        return Err((answer.status, answer.text()));
    }
    let data = engine_json(&answer)?;
    let mp4 = |data: Option<&Value>| match data {
        Some(data) => json!({ "b64_json": data, "format": "mp4" }),
        None => json!({ "format": "mp4" }),
    };
    let videos = if let Some(video) = data.get("video").filter(|video| truthy(video)) {
        vec![mp4(Some(video))]
    } else {
        data.get("images")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|image| {
                if image.is_string() {
                    mp4(Some(image))
                } else {
                    mp4(image.get("image"))
                }
            })
            .collect()
    };
    Ok(Generated::now(videos))
}

// ---------------------------------------------------------------- Agnes job presets

/// The origin of an account's endpoint (`https://apihub.agnes-ai.com` for
/// the stock Agnes account).
fn origin_base(upstream: &reqwest::Url) -> String {
    let mut url = upstream.clone();
    url.set_path("");
    url.set_query(None);
    url.set_fragment(None);
    url.as_str().trim_end_matches('/').to_owned()
}

/// A legacy `VIDEO_JOB_PRESETS` entry.
struct JobPreset {
    name: &'static str,
    /// `baseUrlFallback`, for a connection without a base URL.
    fallback: &'static str,
    /// The submit path; `{model}` is the encoded model.
    submit_path: &'static str,
    task_path: &'static str,
    poll_template: &'static str,
    result_path: &'static str,
    /// muapi presents the key as a raw `x-api-key`, the others as a bearer.
    raw_key: bool,
    body: JobBody,
}

/// A preset's `buildBody`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum JobBody {
    /// The model, the prompt and the other fields.
    Agnes,
    /// Agnes 2.5 also sends a numeric `seconds` as a string.
    AgnesSeconds,
    /// The prompt, a numeric `duration` and the other fields; no model.
    Muapi,
    /// The model, the prompt, a numeric `duration` as the string `seconds`
    /// and the other fields.
    Sora,
}

const AGNES_HOST: &str = "https://apihub.agnes-ai.com";
static AGNES: JobPreset = JobPreset {
    name: "agnes-video-job",
    fallback: AGNES_HOST,
    submit_path: "/v1/videos",
    task_path: "video_id",
    poll_template: "/agnesapi?video_id={taskId}&model_name={model}",
    result_path: "metadata.url",
    raw_key: false,
    body: JobBody::Agnes,
};
static AGNES_SECONDS: JobPreset = JobPreset {
    name: "agnes-video-2.5-job",
    fallback: AGNES_HOST,
    submit_path: "/v1/videos",
    task_path: "id",
    poll_template: "/v1/videos/{taskId}",
    result_path: "metadata.url",
    raw_key: false,
    body: JobBody::AgnesSeconds,
};
static MUAPI: JobPreset = JobPreset {
    name: "muapi-video-job",
    fallback: "https://api.muapi.ai",
    submit_path: "/api/v1/{model}",
    task_path: "request_id",
    poll_template: "/api/v1/predictions/{taskId}/result",
    result_path: "outputs",
    raw_key: true,
    body: JobBody::Muapi,
};
static SORA: JobPreset = JobPreset {
    name: "sora-job",
    fallback: "https://api.openai.com",
    submit_path: "/v1/videos",
    task_path: "id",
    poll_template: "/v1/videos/{taskId}",
    result_path: "data",
    raw_key: false,
    body: JobBody::Sora,
};

/// Legacy `getVideoJobPreset`.
fn job_preset(name: &str) -> Option<&'static JobPreset> {
    [&AGNES, &AGNES_SECONDS, &MUAPI, &SORA]
        .into_iter()
        .find(|preset| preset.name == name)
}

/// The preset of an Agnes model (`jobPreset` of the registry model, else
/// the provider format `agnes-video-job`).
fn agnes_preset(model: &str) -> &'static JobPreset {
    if matches!(model, "agnes-video-2.5-flash" | "agnes-video-2.5") {
        &AGNES_SECONDS
    } else {
        &AGNES
    }
}

/// Legacy `readPath`: a dot path through objects and arrays.
fn read_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        current = match current {
            Value::Array(items) => {
                let index = js_text_number(segment);
                if index.fract() != 0.0 || index < 0.0 || index >= items.len() as f64 {
                    return None;
                }
                items.get(index as usize)?
            }
            Value::Object(object) => object.get(segment)?,
            _ => return None,
        };
    }
    Some(current)
}

/// Legacy `readStringPath`.
fn read_string_path<'a>(value: &'a Value, path: &str) -> Option<&'a str> {
    read_path(value, path)
        .and_then(Value::as_str)
        .filter(|text| !crate::audio_speech::js_trim(text).is_empty())
}

#[derive(Debug, PartialEq, Eq)]
enum JobState {
    Done,
    Failed,
    Pending,
}

/// Legacy `isDoneStatus` with the presets' `completed` and `failed`.
fn job_state(status: Option<&Value>) -> JobState {
    let Some(status) = status.and_then(Value::as_str) else {
        return JobState::Pending;
    };
    match crate::audio_speech::js_trim(status).to_lowercase().as_str() {
        "failed" | "error" | "cancelled" | "canceled" => JobState::Failed,
        "completed" | "succeeded" | "success" | "done" => JobState::Done,
        _ => JobState::Pending,
    }
}

/// Legacy `NON_VIDEO_EXTENSION` on the URL before its query or fragment.
fn is_image_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let lower = path.to_ascii_lowercase();
    [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg", ".ico",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension))
}

/// Legacy `extractUrl`: the first video URL in a value.
fn extract_url(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let trimmed = crate::audio_speech::js_trim(text);
            if trimmed.is_empty() {
                return None;
            }
            let wrapped = (trimmed.starts_with('{') && trimmed.ends_with('}'))
                || (trimmed.starts_with('[') && trimmed.ends_with(']'));
            if wrapped {
                if let Some(found) = serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .and_then(|parsed| extract_url(&parsed))
                {
                    return Some(found);
                }
            }
            let lower = trimmed.to_ascii_lowercase();
            let linked = ["http://", "https://", "data:video/", "/"]
                .iter()
                .any(|prefix| lower.starts_with(prefix));
            (linked && !is_image_url(trimmed)).then(|| trimmed.to_owned())
        }
        Value::Array(items) => items.iter().find_map(extract_url),
        Value::Object(object) => {
            let direct = [
                "url",
                "video_url",
                "videoUrl",
                "download_url",
                "downloadUrl",
                "output_url",
                "outputUrl",
                "file_url",
                "fileUrl",
            ]
            .iter()
            .filter_map(|key| object.get(*key))
            .filter(|value| string_value(Some(value)).is_some())
            .find_map(extract_url);
            direct.or_else(|| {
                ["metadata", "data", "outputs", "output", "result", "video"]
                    .iter()
                    .filter_map(|key| object.get(*key))
                    .filter(|value| !value.is_null())
                    .find_map(extract_url)
            })
        }
        _ => None,
    }
}

/// Legacy `readDocumentedResult`.
fn documented_result(found: Option<&Value>) -> Option<String> {
    let found = found?;
    if let Some(text) = string_value(Some(found)) {
        return Some(text.to_owned());
    }
    let first = found.as_array()?.first()?;
    string_value(Some(first))
        .or_else(|| string_value(first.as_object().and_then(|entry| entry.get("url"))))
        .map(str::to_owned)
}

/// Legacy `readResultUrl`.
fn result_url(data: &Value, path: &str) -> Option<String> {
    let documented = read_path(data, path);
    documented
        .and_then(extract_url)
        .or_else(|| extract_url(data))
        .or_else(|| documented_result(documented))
}

/// `Number(value)` when finite and positive, floored
/// (`resolveVideoJobPollingOverrides`).
fn polling_override(value: Option<&Value>) -> Option<f64> {
    let number = js_number(value);
    (number.is_finite() && number > 0.0).then(|| number.floor())
}

/// Legacy `fetchJson`'s failure for a request without an answer.
fn job_failure(failure: Failure, url: &str) -> (u16, String) {
    match failure {
        Failure::Network => (
            502,
            format!("Video provider error: {}", sanitized(FETCH_FAILED)),
        ),
        Failure::TimedOut => (
            504,
            format!(
                "Video provider error: {}",
                sanitized(&format!(
                    "Request to {url} timed out after {}ms",
                    js_number_json(FAL_TIMEOUT_MS)
                ))
            ),
        ),
    }
}

/// Legacy `fetchJson`: a failed answer's status and text, or its JSON.
async fn job_json<T: Transport>(
    transport: &mut T,
    exchange: Exchange,
) -> Result<Value, (u16, String)> {
    let url = exchange.url.clone();
    let answer = transport
        .send(exchange.timeout(duration_ms(FAL_TIMEOUT_MS)))
        .await
        .map_err(|failure| job_failure(failure, &url))?;
    if !answer.ok() {
        return Err((answer.status, answer.text()));
    }
    answer.json().ok_or_else(|| {
        (
            502,
            format!("Video provider error: {}", sanitized("invalid JSON answer")),
        )
    })
}

/// The Agnes registry models: the job preset of the model.
async fn agnes<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    job(transport, agnes_preset(model), base, key, model, input).await
}

/// A preset's submit body (`buildBody` over the legacy `extras`).
fn job_payload(preset: &JobPreset, model: &str, input: &SyncInput) -> String {
    let body = &input.body;
    let mut payload = Vec::new();
    if preset.body != JobBody::Muapi {
        payload.push(("model".to_owned(), Ordered::String(model.to_owned())));
    }
    if let Some(prompt) = &input.prompt {
        payload.push(("prompt".to_owned(), Ordered::String(prompt.clone())));
    }
    if let Some(duration @ Value::Number(seconds)) = body.get("duration") {
        match preset.body {
            JobBody::Muapi => payload.push(("duration".to_owned(), ordered(duration))),
            JobBody::Sora => payload.push((
                "seconds".to_owned(),
                Ordered::String(js_number_json(seconds.as_f64().unwrap_or(f64::NAN))),
            )),
            JobBody::Agnes | JobBody::AgnesSeconds => {}
        }
    }
    for (name, value) in body {
        if !matches!(
            name.as_str(),
            "model" | "prompt" | "duration" | "poll_interval_ms" | "max_polls"
        ) {
            assign(&mut payload, name, ordered(value));
        }
    }
    if preset.body == JobBody::AgnesSeconds {
        if let Some(seconds) = body.get("seconds").and_then(Value::as_f64) {
            assign(
                &mut payload,
                "seconds",
                Ordered::String(js_number_json(seconds)),
            );
        }
    }
    Ordered::Object(payload).stringify()
}

/// Legacy `handleVideoJobGeneration`: submit the preset's job, poll it up to
/// `max_polls` times and read the finished video's URL.
async fn job<T: Transport>(
    transport: &mut T,
    preset: &JobPreset,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let body = &input.body;
    let max_polls = polling_override(body.get("max_polls")).map_or(60, |polls| polls as u64);
    let interval = duration_ms(polling_override(body.get("poll_interval_ms")).unwrap_or(2_000.0));
    let mut headers = vec![("content-type", JSON_TYPE.to_owned())];
    if !key.is_empty() {
        if preset.raw_key {
            headers.push(("x-api-key", key.to_owned()));
        } else {
            headers.push(("authorization", format!("Bearer {key}")));
        }
    }
    let submitted = job_json(
        transport,
        Exchange::post(
            format!(
                "{base}{}",
                preset.submit_path.replacen("{model}", &encoded(model), 1)
            ),
            headers.clone(),
            job_payload(preset, model, input),
        ),
    )
    .await?;
    let Some(task_id) = [preset.task_path, "video_id", "task_id", "id", "request_id"]
        .iter()
        .find_map(|path| read_string_path(&submitted, path))
        .map(str::to_owned)
    else {
        return Err((
            502,
            format!("Video provider did not return a job id ({})", preset.name),
        ));
    };
    let poll_url = format!(
        "{base}{}",
        preset
            .poll_template
            .replacen("{taskId}", &encoded(&task_id), 1)
            .replacen("{model}", &encoded(model), 1)
    );
    for _ in 0..max_polls {
        transport.sleep(interval).await;
        let polled = job_json(transport, Exchange::get(poll_url.clone(), headers.clone())).await?;
        let status = ["status", "status", "task_status", "state"]
            .iter()
            .filter_map(|path| read_path(&polled, path))
            .find(|status| !status.is_null());
        match job_state(status) {
            JobState::Done => {
                return match result_url(&polled, preset.result_path) {
                    Some(url) => Ok(Generated::now(vec![mp4_url(url)])),
                    None => Err((
                        502,
                        format!(
                            "Video job completed but no result URL found ({})",
                            preset.name
                        ),
                    )),
                };
            }
            JobState::Failed => {
                return Err((502, format!("Video job failed ({})", preset.name)));
            }
            JobState::Pending => {}
        }
    }
    Err((
        504,
        format!(
            "Video job timed out after {max_polls} polls ({})",
            preset.name
        ),
    ))
}

// ---------------------------------------------------------------- DeepInfra

/// The DeepInfra inference API beside the account's endpoint
/// (`https://api.deepinfra.com/v1/inference` for the stock account).
fn deepinfra_base(upstream: &reqwest::Url) -> String {
    let mut url = upstream.clone();
    url.set_path("/v1/inference");
    url.set_query(None);
    url.set_fragment(None);
    url.as_str().trim_end_matches('/').to_owned()
}

/// Legacy `buildDeepinfraVideoRequestBody`.
fn deepinfra_payload(prompt: &str, body: &Map<String, Value>) -> String {
    let mut fields = vec![format!("\"prompt\":{}", Value::from(prompt))];
    if let Some(negative) = body
        .get("negative_prompt")
        .and_then(Value::as_str)
        .filter(|negative| !negative.is_empty())
    {
        fields.push(format!("\"negative_prompt\":{}", Value::from(negative)));
    }
    let image = body
        .get("image")
        .filter(|image| !image.is_null())
        .or_else(|| body.get("image_url"));
    if let Some(image) = image
        .and_then(Value::as_str)
        .filter(|image| !image.is_empty())
    {
        fields.push(format!("\"image\":{}", Value::from(image)));
    }
    if let Some(seed) = number_value(body.get("seed")) {
        fields.push(format!("\"seed\":{}", js_number_json(seed)));
    }
    format!("{{{}}}", fields.join(","))
}

/// Legacy `extractDeepinfraErrorMessage`.
fn deepinfra_error(data: &Value) -> Option<String> {
    if !(data.is_object() || data.is_array()) {
        return None;
    }
    let direct = ["error", "detail", "message"]
        .iter()
        .filter_map(|key| data.get(*key))
        .find(|value| !value.is_null());
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    text(direct)
        .or_else(|| text(direct.and_then(|direct| direct.get("message"))))
        .or_else(|| {
            text(
                data.get("inference_status")
                    .and_then(|status| status.get("error")),
            )
        })
}

/// Legacy `handleDeepinfraVideoGeneration`: one synchronous inference call
/// answering the video URL.
async fn deepinfra<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    if key.is_empty() {
        return Err((401, "DeepInfra API key is required".to_owned()));
    }
    let answer = transport
        .send(Exchange::post(
            format!("{base}/{model}"),
            vec![
                ("authorization", format!("Bearer {key}")),
                ("content-type", JSON_TYPE.to_owned()),
            ],
            deepinfra_payload(input.prompt.as_deref().unwrap_or_default(), &input.body),
        ))
        .await
        .map_err(|_| thrown(502, "TypeError: fetch failed"))?;
    let data = answer
        .json()
        .filter(|data| !data.is_null())
        .unwrap_or_else(|| json!({}));
    if !answer.ok() {
        return Err((
            answer.status,
            deepinfra_error(&data)
                .unwrap_or_else(|| format!("DeepInfra returned HTTP {}", answer.status)),
        ));
    }
    match data
        .get("video_url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
    {
        Some(url) => Ok(Generated::now(vec![mp4_url(url.to_owned())])),
        None => Err((
            502,
            deepinfra_error(&data).unwrap_or_else(|| {
                "DeepInfra video generation did not return video_url".to_owned()
            }),
        )),
    }
}

// ------------------------------------------------------- OpenAI-format video

/// V8's `JSON.parse` message for a body that is not JSON (the short form).
fn json_syntax_error(text: &str) -> String {
    match text.trim_start().chars().next() {
        None => "Unexpected end of JSON input".to_owned(),
        Some(first) => format!("Unexpected token '{first}', \"{text}\" is not valid JSON"),
    }
}

/// Legacy `handleOpenAIVideoGeneration` (nanogpt's `openai-video` format):
/// one JSON POST of the model, the prompt and a numeric duration, answering
/// the provider's `created` and `data`.
async fn openai_video<T: Transport>(
    transport: &mut T,
    endpoint: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let mut body = format!(
        "{{\"model\":{},\"prompt\":{}",
        Value::from(model),
        Value::from(input.prompt.as_deref().unwrap_or_default())
    );
    if let Some(Value::Number(duration)) = input.body.get("duration") {
        body.push_str(&format!(
            ",\"duration\":{}",
            js_number_json(duration.as_f64().unwrap_or(f64::NAN))
        ));
    }
    body.push('}');
    let failed = |message: &str| format!("Video provider error: {}", sanitized(message));
    let answer = transport
        .send(Exchange::post(
            endpoint.to_owned(),
            vec![
                ("content-type", JSON_TYPE.to_owned()),
                ("authorization", format!("Bearer {key}")),
            ],
            body,
        ))
        .await
        .map_err(|failure| match failure {
            Failure::TimedOut => (
                504,
                failed(&format!("Request to {endpoint} timed out after 120000ms")),
            ),
            Failure::Network => (502, failed(FETCH_FAILED)),
        })?;
    if !answer.ok() {
        return Err((answer.status, answer.text()));
    }
    let Some(data) = answer.json() else {
        return Err((502, failed(&json_syntax_error(&answer.text()))));
    };
    if data.is_null() {
        return Err((
            502,
            failed("Cannot read properties of null (reading 'created')"),
        ));
    }
    let created = data
        .get("created")
        .filter(|created| truthy(created))
        .and_then(Value::as_f64);
    let videos = match data.get("data") {
        Some(Value::Array(items)) => items.clone(),
        Some(other) if truthy(other) => vec![other.clone()],
        _ => Vec::new(),
    };
    Ok(Generated {
        created,
        data: videos,
    })
}

// ---------------------------------------------------------------- DashScope

/// The registered video models of the Alibaba family (legacy registry).
fn dashscope_models(provider: &str) -> &'static [&'static str] {
    const HAPPYHORSE: [&str; 3] = [
        "happyhorse-1.1-i2v",
        "happyhorse-1.1-t2v",
        "happyhorse-1.1-r2v",
    ];
    match provider {
        "alibaba" => &[
            "happyhorse-1.1-i2v",
            "happyhorse-1.1-t2v",
            "happyhorse-1.1-r2v",
            "happyhorse-1.0-video-edit",
            "wan2.7-i2v-2026-04-25",
            "wan2.6-i2v-flash",
            "wan2.7-t2v-2026-06-12",
            "wan2.7-r2v-2026-06-12",
            "wan2.7-videoedit",
        ],
        "qwen-cloud" => &[
            "happyhorse-1.1-i2v",
            "happyhorse-1.1-t2v",
            "happyhorse-1.1-r2v",
            "happyhorse-1.0-video-edit",
            "wan2.7-t2v",
            "wan2.7-i2v",
            "wan2.7-r2v-2026-06-12",
            "wan2.7-videoedit",
        ],
        "bailian-coding-plan" | "qwen-cloud-token-plan" => &HAPPYHORSE,
        _ => &[],
    }
}

/// The text with an ASCII-case-insensitive suffix replaced.
fn replace_suffix(text: &str, suffixes: &[&str], replacement: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    suffixes
        .iter()
        .find(|suffix| lower.ends_with(*suffix))
        .map(|suffix| format!("{}{replacement}", &text[..text.len() - suffix.len()]))
}

/// Legacy `resolveAlibabaProviderMediaBaseUrl` for a connection whose
/// endpoint already holds its region: the Coding Plan presets take the
/// region's media host, any other endpoint its `/api/v1` root.
fn dashscope_media_base(provider: &str, endpoint: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if provider == "bailian-coding-plan" {
        let normalized = replace_suffix(trimmed, &["/chat/completions", "/messages"], "")
            .unwrap_or_else(|| trimmed.to_owned())
            .to_lowercase();
        let preset = |hosts: [&str; 2]| {
            hosts
                .iter()
                .any(|host| normalized == format!("https://{host}/apps/anthropic/v1"))
        };
        if preset([
            "token-plan.ap-southeast-1.maas.aliyuncs.com",
            "coding-intl.dashscope.aliyuncs.com",
        ]) {
            return "https://coding-intl.dashscope.aliyuncs.com/api/v1".to_owned();
        }
        if preset([
            "token-plan.cn-beijing.maas.aliyuncs.com",
            "coding.dashscope.aliyuncs.com",
        ]) {
            return "https://coding.dashscope.aliyuncs.com/api/v1".to_owned();
        }
    }
    let compatible = replace_suffix(
        trimmed,
        &[
            "/compatible-mode/v1/chat/completions",
            "/compatible-mode/v1/models",
            "/compatible-mode/v1",
        ],
        "/api/v1",
    )
    .unwrap_or_else(|| trimmed.to_owned());
    replace_suffix(
        &compatible,
        &[
            "/apps/anthropic/v1/messages",
            "/apps/anthropic/messages",
            "/apps/anthropic/v1",
            "/apps/anthropic",
        ],
        "/api/v1",
    )
    .unwrap_or(compatible)
}

const MEDIA_TYPES: [&str; 7] = [
    "first_frame",
    "last_frame",
    "first_clip",
    "reference_image",
    "reference_video",
    "video",
    "driving_audio",
];

/// Legacy `DashscopeMediaItem`.
#[derive(Clone)]
struct MediaItem {
    kind: &'static str,
    url: String,
    voice: Option<String>,
}

impl MediaItem {
    /// Legacy `copyDashscopeMediaItem` as a JSON object.
    fn copy(&self, kind: &'static str) -> Ordered {
        let mut entries = vec![
            ("type".to_owned(), Ordered::String(kind.to_owned())),
            ("url".to_owned(), Ordered::String(self.url.clone())),
        ];
        if let Some(voice) = &self.voice {
            entries.push(("reference_voice".to_owned(), Ordered::String(voice.clone())));
        }
        Ordered::Object(entries)
    }

    /// A `{ type, url }` entry.
    fn plain(&self, kind: &'static str) -> Ordered {
        Ordered::Object(vec![
            ("type".to_owned(), Ordered::String(kind.to_owned())),
            ("url".to_owned(), Ordered::String(self.url.clone())),
        ])
    }
}

fn trimmed_text(value: Option<&Value>) -> Option<&str> {
    string_value(value)
}

/// Legacy `toDashscopeMediaItem`.
fn media_item(value: Option<&Value>, fallback: &'static str) -> Option<MediaItem> {
    match value? {
        Value::String(text) => {
            let url = crate::audio_speech::js_trim(text);
            (!url.is_empty()).then(|| MediaItem {
                kind: fallback,
                url: url.to_owned(),
                voice: None,
            })
        }
        Value::Object(object) => {
            let url = ["url", "image_url", "video_url", "audio_url"]
                .iter()
                .find_map(|key| trimmed_text(object.get(*key)))?;
            let kind = object
                .get("type")
                .and_then(Value::as_str)
                .and_then(|kind| MEDIA_TYPES.iter().find(|known| **known == kind))
                .copied()
                .unwrap_or(fallback);
            Some(MediaItem {
                kind,
                url: url.to_owned(),
                voice: trimmed_text(object.get("reference_voice")).map(str::to_owned),
            })
        }
        _ => None,
    }
}

/// `Array.isArray(value) ? value : [value]`.
fn spread(value: Option<&Value>) -> Vec<Option<&Value>> {
    match value {
        Some(Value::Array(items)) => items.iter().map(Some).collect(),
        other => vec![other],
    }
}

/// Legacy `addDashscopeMedia` over its already spread values.
fn add_media(media: &mut Vec<MediaItem>, values: Vec<Option<&Value>>, kind: &'static str) {
    for value in values.into_iter().flat_map(spread) {
        media.extend(media_item(value, kind));
    }
}

fn dedupe(media: Vec<MediaItem>) -> Vec<MediaItem> {
    let mut seen = std::collections::HashSet::new();
    media
        .into_iter()
        .filter(|item| seen.insert((item.kind, item.url.clone())))
        .collect()
}

/// Legacy `collectDashscopeMedia`.
fn collect_media(body: &Map<String, Value>) -> Vec<MediaItem> {
    if let Some(Value::Array(items)) = body.get("media") {
        let explicit: Vec<MediaItem> = items
            .iter()
            .filter(|item| item.is_object())
            .filter_map(|item| media_item(Some(item), "reference_image"))
            .collect();
        if !explicit.is_empty() {
            return dedupe(explicit);
        }
    }
    let mut media = Vec::new();
    let images = ["image", "image_url", "imageUrls", "image_urls"]
        .iter()
        .flat_map(|key| spread(body.get(*key)));
    for (index, value) in images.enumerate() {
        let kind = if index == 0 {
            "first_frame"
        } else {
            "reference_image"
        };
        media.extend(media_item(value, kind));
    }
    add_media(
        &mut media,
        spread(body.get("reference_images")),
        "reference_image",
    );
    let videos = ["video", "video_url", "videoUrls", "video_urls"];
    add_media(
        &mut media,
        videos.iter().map(|key| body.get(*key)).collect(),
        "video",
    );
    add_media(
        &mut media,
        spread(body.get("reference_videos")),
        "reference_video",
    );
    let audio = ["audio", "audio_url"];
    add_media(
        &mut media,
        audio.iter().map(|key| body.get(*key)).collect(),
        "driving_audio",
    );
    dedupe(media)
}

/// The `/^(\d+)[x*](\d+)$/i` dimensions of a trimmed size.
fn dashscope_size(size: Option<&Value>) -> Option<(f64, f64)> {
    let size = crate::audio_speech::js_trim(size?.as_str()?);
    let (width, height) = size.split_once(['x', 'X', '*'])?;
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(width) || !digits(height) {
        return None;
    }
    Some((width.parse().ok()?, height.parse().ok()?))
}

/// Legacy `normalizeHappyHorseResolution`.
fn happyhorse_resolution(body: &Map<String, Value>) -> Option<String> {
    if let Some(resolution) = body.get("resolution").and_then(Value::as_str) {
        let resolution = crate::audio_speech::js_trim(resolution);
        if resolution.eq_ignore_ascii_case("720p") || resolution.eq_ignore_ascii_case("1080p") {
            return Some(resolution.to_ascii_uppercase());
        }
    }
    let (width, height) = dashscope_size(body.get("size"))?;
    Some(
        if width.max(height) >= 1920.0 {
            "1080P"
        } else {
            "720P"
        }
        .to_owned(),
    )
}

/// Legacy `normalizeHappyHorseRatio`.
fn happyhorse_ratio(body: &Map<String, Value>) -> Option<String> {
    let explicit = [body.get("ratio"), body.get("aspect_ratio")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(crate::audio_speech::js_trim)
        .find(|ratio| {
            ratio.split_once(':').is_some_and(|(left, right)| {
                [left, right]
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
            })
        });
    if let Some(ratio) = explicit {
        return Some(ratio.to_owned());
    }
    let (width, height) = dashscope_size(body.get("size"))?;
    let ratio = if width == height {
        "1:1"
    } else if width * 9.0 == height * 16.0 {
        "16:9"
    } else if width * 16.0 == height * 9.0 {
        "9:16"
    } else if width * 3.0 == height * 4.0 {
        "4:3"
    } else if width * 4.0 == height * 3.0 {
        "3:4"
    } else {
        return None;
    };
    Some(ratio.to_owned())
}

/// `JSON.parse` of a value with its keys as `serde_json` holds them.
fn ordered(value: &Value) -> Ordered {
    match value {
        Value::Null => Ordered::Null,
        Value::Bool(value) => Ordered::Bool(*value),
        Value::Number(number) => Ordered::Number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => Ordered::String(text.clone()),
        Value::Array(items) => Ordered::Array(items.iter().map(ordered).collect()),
        Value::Object(object) => Ordered::Object(
            object
                .iter()
                .map(|(key, value)| (key.clone(), ordered(value)))
                .collect(),
        ),
    }
}

/// A JavaScript property assignment: an existing key keeps its place.
fn assign(entries: &mut Vec<(String, Ordered)>, key: &str, value: Ordered) {
    match entries.iter_mut().find(|(name, _)| name == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key.to_owned(), value)),
    }
}

/// Legacy `buildModernDashscopeParameters`.
fn dashscope_parameters(body: &Map<String, Value>, include_ratio: bool) -> Ordered {
    let mut parameters = match body.get("parameters").map(ordered) {
        Some(Ordered::Object(entries)) => entries,
        _ => Vec::new(),
    };
    if let Some(resolution) = happyhorse_resolution(body) {
        assign(&mut parameters, "resolution", Ordered::String(resolution));
    }
    if let Some(ratio) = happyhorse_ratio(body).filter(|_| include_ratio) {
        assign(&mut parameters, "ratio", Ordered::String(ratio));
    }
    let duration = body.get("duration").filter(|duration| !duration.is_null());
    if let Some(seconds) = duration
        .map(|duration| js_number(Some(duration)))
        .filter(|seconds| seconds.is_finite())
    {
        assign(&mut parameters, "duration", Ordered::Number(seconds));
    }
    for flag in ["prompt_extend", "watermark"] {
        if let Some(value) = body.get(flag).and_then(Value::as_bool) {
            assign(&mut parameters, flag, Ordered::Bool(value));
        }
    }
    if let Some(seed) =
        number_value(body.get("seed")).filter(|seed| seed.fract() == 0.0 && *seed >= 0.0)
    {
        assign(&mut parameters, "seed", Ordered::Number(seed));
    }
    if let Some(shot) = trimmed_text(body.get("shot_type")) {
        assign(
            &mut parameters,
            "shot_type",
            Ordered::String(shot.to_owned()),
        );
    }
    Ordered::Object(parameters)
}

/// Legacy `buildDashscopeInput`.
fn dashscope_input(prompt: &str, body: &Map<String, Value>) -> Vec<(String, Ordered)> {
    let mut input = Vec::new();
    if !prompt.is_empty() {
        input.push(("prompt".to_owned(), Ordered::String(prompt.to_owned())));
    }
    if let Some(negative) = trimmed_text(body.get("negative_prompt")) {
        input.push((
            "negative_prompt".to_owned(),
            Ordered::String(negative.to_owned()),
        ));
    }
    input
}

fn dashscope_payload_of(
    model: &str,
    input: Vec<(String, Ordered)>,
    parameters: Ordered,
) -> Ordered {
    Ordered::Object(vec![
        ("model".to_owned(), Ordered::String(model.to_owned())),
        ("input".to_owned(), Ordered::Object(input)),
        ("parameters".to_owned(), parameters),
    ])
}

fn is_frame(item: &MediaItem) -> bool {
    matches!(item.kind, "first_frame" | "reference_image")
}

fn is_video(item: &MediaItem) -> bool {
    matches!(item.kind, "video" | "first_clip" | "reference_video")
}

/// The first frame of an image-to-video request.
fn first_frame(media: &[MediaItem]) -> Option<&MediaItem> {
    media
        .iter()
        .find(|item| item.kind == "first_frame")
        .or_else(|| media.iter().find(|item| item.kind == "reference_image"))
}

/// Legacy `buildHappyHorsePayload`.
fn happyhorse_payload(
    model: &str,
    prompt: &str,
    body: &Map<String, Value>,
) -> Result<Ordered, String> {
    let mut input = dashscope_input(prompt, body);
    let media = collect_media(body);
    if model.ends_with("-i2v") {
        let frame = first_frame(&media)
            .ok_or_else(|| format!("Image input is required for video model: {model}"))?;
        input.push((
            "media".to_owned(),
            Ordered::Array(vec![frame.plain("first_frame")]),
        ));
    } else if model.ends_with("-r2v") {
        let references: Vec<Ordered> = media
            .iter()
            .filter(|item| is_frame(item))
            .map(|item| item.plain("reference_image"))
            .collect();
        if references.is_empty() {
            return Err(format!(
                "Reference image input is required for video model: {model}"
            ));
        }
        input.push(("media".to_owned(), Ordered::Array(references)));
    }
    Ok(dashscope_payload_of(
        model,
        input,
        dashscope_parameters(body, !model.ends_with("-i2v")),
    ))
}

/// Legacy `buildAlibabaMediaPayload` (alibaba and qwen-cloud).
fn alibaba_payload(
    provider: &str,
    model: &str,
    prompt: &str,
    body: &Map<String, Value>,
) -> Result<Ordered, String> {
    if matches!(
        model,
        "happyhorse-1.1-i2v" | "happyhorse-1.1-t2v" | "happyhorse-1.1-r2v"
    ) {
        return happyhorse_payload(model, prompt, body);
    }
    let mut input = dashscope_input(prompt, body);
    let media = collect_media(body);
    let include_ratio = match model {
        "happyhorse-1.0-video-edit" | "wan2.7-videoedit" => {
            let source = media
                .iter()
                .find(|item| is_video(item))
                .ok_or_else(|| format!("Video input is required for video model: {model}"))?;
            let mut entries = vec![source.plain("video")];
            entries.extend(
                media
                    .iter()
                    .filter(|item| is_frame(item))
                    .map(|item| item.copy("reference_image")),
            );
            input.push(("media".to_owned(), Ordered::Array(entries)));
            true
        }
        "wan2.7-t2v" | "wan2.7-t2v-2026-06-12" => {
            if let Some(audio) = media.iter().find(|item| item.kind == "driving_audio") {
                input.push(("audio_url".to_owned(), Ordered::String(audio.url.clone())));
            }
            true
        }
        "wan2.7-i2v" | "wan2.7-i2v-2026-04-25" | "wan2.6-i2v-flash" => {
            let frame = first_frame(&media)
                .ok_or_else(|| format!("Image input is required for video model: {model}"))?;
            let mut entries = vec![frame.plain("first_frame")];
            entries.extend(
                media
                    .iter()
                    .filter(|item| matches!(item.kind, "last_frame" | "driving_audio"))
                    .map(|item| item.copy(item.kind)),
            );
            input.push(("media".to_owned(), Ordered::Array(entries)));
            false
        }
        "wan2.7-r2v-2026-06-12" => {
            let references: Vec<Ordered> = media
                .iter()
                .filter_map(|item| match item.kind {
                    "first_frame" | "last_frame" | "reference_image" => {
                        Some(item.copy("reference_image"))
                    }
                    "video" | "first_clip" | "reference_video" => {
                        Some(item.copy("reference_video"))
                    }
                    _ => None,
                })
                .collect();
            if references.is_empty() {
                return Err(format!(
                    "Reference image or video input is required for video model: {model}"
                ));
            }
            input.push(("media".to_owned(), Ordered::Array(references)));
            true
        }
        _ => return Err(format!("Unsupported {provider} video model: {model}")),
    };
    Ok(dashscope_payload_of(
        model,
        input,
        dashscope_parameters(body, include_ratio),
    ))
}

/// Legacy `handleDashscopeVideoGeneration`: create the async synthesis task,
/// poll it until a final status or the deadline.
async fn dashscope<T: Transport>(
    transport: &mut T,
    provider: &str,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let started = Instant::now();
    let body = &input.body;
    let timeout = duration_ms(positive_or(body.get("timeout_ms"), SYNC_TIMEOUT_MS));
    let interval = duration_ms(positive_or(
        body.get("poll_interval_ms"),
        SYNC_POLL_INTERVAL_MS,
    ));
    if !dashscope_models(provider).contains(&model) {
        return Err((400, format!("Unsupported {provider} video model: {model}")));
    }
    if key.is_empty() {
        return Err((401, "Alibaba DashScope API key is required".to_owned()));
    }
    let prompt = input.prompt.as_deref().unwrap_or_default();
    let payload = if matches!(provider, "alibaba" | "qwen-cloud") {
        alibaba_payload(provider, model, prompt, body)
    } else {
        happyhorse_payload(model, prompt, body)
    }
    .map_err(|error| (400, error))?;
    let network = |_| thrown(502, "TypeError: fetch failed");
    let authorization = format!("Bearer {key}");
    let created = transport
        .send(Exchange::post(
            format!("{base}/services/aigc/video-generation/video-synthesis"),
            vec![
                ("authorization", authorization.clone()),
                ("content-type", JSON_TYPE.to_owned()),
                ("x-dashscope-async", "enable".to_owned()),
            ],
            payload.stringify(),
        ))
        .await
        .map_err(network)?;
    let created = created.json().unwrap_or_else(|| json!({}));
    let first_error = |value: &Value| {
        value
            .get("errors")
            .and_then(|errors| errors.get(0))
            .and_then(|error| error.get("message"))
            .cloned()
    };
    let output = created.get("output");
    let Some(task_id) = first_truthy([output.and_then(|output| output.get("task_id"))]) else {
        let fallback = first_error(&created);
        return Err((
            502,
            first_truthy([created.get("message"), fallback.as_ref()]).map_or_else(
                || "DashScope video generation did not return task_id".to_owned(),
                js_string,
            ),
        ));
    };
    let task_id = js_string(task_id);
    let status_url = format!("{base}/tasks/{}", encoded(&task_id));
    let deadline = started.checked_add(timeout);
    let mut last_status = "PENDING".to_owned();
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        transport.sleep(interval).await;
        let polled = transport
            .send(Exchange::get(
                status_url.clone(),
                vec![("authorization", authorization.clone())],
            ))
            .await
            .map_err(network)?;
        let polled = polled.json().unwrap_or_else(|| json!({}));
        let output = polled.get("output");
        let field = |key: &str| output.and_then(|output| output.get(key));
        let status = first_truthy([field("task_status")]);
        last_status = status.map_or_else(|| "PENDING".to_owned(), js_string);
        match status.and_then(Value::as_str) {
            Some("SUCCEEDED") => {
                return match first_truthy([field("video_url")]) {
                    Some(url) => Ok(Generated::now(vec![json!({ "url": url, "format": "mp4" })])),
                    None => Err((502, "DashScope task SUCCEEDED but no video_url".to_owned())),
                };
            }
            Some("FAILED" | "UNKNOWN_ERROR") => {
                let fallback = output.and_then(first_error);
                return Err((
                    502,
                    first_truthy([field("message"), fallback.as_ref()])
                        .map_or_else(|| "DashScope video task FAILED".to_owned(), js_string),
                ));
            }
            _ => {}
        }
    }
    Err((
        504,
        format!("DashScope task {task_id} timed out (status: {last_status})"),
    ))
}

// ---------------------------------------------------------------- fal

/// Legacy `stringValue`: a string, trimmed, when not empty.
fn string_value(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(crate::audio_speech::js_trim)
        .filter(|text| !text.is_empty())
}

/// Legacy `stringArray`.
fn string_array(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| string_value(Some(item)))
        .collect()
}

/// Legacy `numberValue`: a finite number.
fn number_value(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// JavaScript `Math.round` (halves round up).
fn js_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

fn fal_duration(value: Option<&Value>) -> String {
    let text = value.and_then(Value::as_str);
    if let Some(text) = text.filter(|text| matches!(*text, "4s" | "6s" | "8s")) {
        return text.to_owned();
    }
    match number_value(value) {
        Some(seconds) if [4.0, 6.0, 8.0].contains(&seconds) => format!("{seconds}s"),
        _ => "8s".to_owned(),
    }
}

/// The digits before a final `s` (`/^(\d+)s$/`).
fn whole_seconds(text: &str) -> Option<f64> {
    let digits = text.strip_suffix('s')?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse::<f64>().ok()
}

fn grok_duration(value: Option<&Value>) -> f64 {
    if let Some(seconds) = number_value(value) {
        return js_round(seconds);
    }
    value
        .and_then(Value::as_str)
        .and_then(|text| whole_seconds(crate::audio_speech::js_trim(text)))
        .unwrap_or(6.0)
}

/// `/^\d+(?:\.\d+)?s$/` seconds.
fn decimal_seconds(text: &str) -> Option<f64> {
    let number = text.strip_suffix('s')?;
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (number, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(whole) || !fraction.is_none_or(digits) {
        return None;
    }
    number.parse::<f64>().ok()
}

fn gemini_duration(value: Option<&Value>) -> f64 {
    let parsed = number_value(value).or_else(|| {
        value
            .and_then(Value::as_str)
            .and_then(|text| decimal_seconds(crate::audio_speech::js_trim(text)))
    });
    parsed.map_or(8.0, |seconds| js_round(seconds).clamp(3.0, 10.0))
}

/// `JSON.stringify` of the values a fal body holds.
fn js_json(value: &Value) -> String {
    match value {
        Value::Number(number) => number
            .as_f64()
            .map_or_else(|| number.to_string(), js_number_json),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(js_json).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

type FalBody = Vec<(&'static str, Value)>;

fn number(value: f64) -> Value {
    serde_json::from_str(&js_number_json(value)).unwrap_or(Value::Null)
}

/// Legacy `buildFalVideoRequestBody`.
fn fal_body(model: &str, prompt: Option<&str>, body: &Map<String, Value>) -> FalBody {
    let prompt = Value::from(prompt.map(crate::audio_speech::js_trim).unwrap_or_default());
    let aspect_ratio = Value::from(string_value(body.get("aspect_ratio")).unwrap_or("16:9"));
    if model.starts_with("google/gemini-omni-flash") {
        let mut request = vec![
            ("prompt", prompt),
            ("aspect_ratio", aspect_ratio),
            ("duration", number(gemini_duration(body.get("duration")))),
        ];
        let image = string_value(body.get("image_url"))
            .or_else(|| string_array(body.get("image_urls")).first().copied());
        if let Some(image) = image {
            request.push(("image_url", Value::from(image)));
        }
        return request;
    }
    if model.starts_with("xai/grok-imagine-video/") {
        let mut request = vec![
            ("prompt", prompt),
            ("aspect_ratio", aspect_ratio),
            ("duration", number(grok_duration(body.get("duration")))),
            (
                "resolution",
                Value::from(string_value(body.get("resolution")).unwrap_or("720p")),
            ),
        ];
        let images = string_array(body.get("image_urls"));
        match images.as_slice() {
            [] => {}
            [image] => request.push(("image_url", Value::from(*image))),
            images => request.push(("reference_image_urls", Value::from(images.to_vec()))),
        }
        return request;
    }
    let resolution = string_value(body.get("resolution")).unwrap_or(
        if body.get("quality").and_then(Value::as_str) == Some("hd") {
            "1080p"
        } else {
            "720p"
        },
    );
    let generate_audio = body
        .get("generate_audio")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut request = vec![
        ("prompt", prompt),
        ("aspect_ratio", aspect_ratio),
        ("duration", Value::from(fal_duration(body.get("duration")))),
        ("resolution", Value::from(resolution)),
        ("generate_audio", Value::from(generate_audio)),
    ];
    for field in ["negative_prompt", "safety_tolerance"] {
        if let Some(value) = string_value(body.get(field)) {
            request.push((field, Value::from(value)));
        }
    }
    if let Some(seed) = number_value(body.get("seed")) {
        request.push(("seed", number(seed)));
    }
    if let Some(auto_fix) = body.get("auto_fix").and_then(Value::as_bool) {
        request.push(("auto_fix", Value::from(auto_fix)));
    }
    request
}

fn fal_field<'a>(request: &'a FalBody, key: &str) -> Option<&'a Value> {
    request
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

fn fal_stringify(request: &FalBody) -> String {
    let fields: Vec<String> = request
        .iter()
        .map(|(name, value)| format!("{}:{}", Value::from(*name), js_json(value)))
        .collect();
    format!("{{{}}}", fields.join(","))
}

/// Legacy `resolveFalModel` for video, read from the built body.
fn fal_model(model: &str, request: &FalBody) -> String {
    if model.starts_with("google/gemini-omni-flash") && !model.ends_with("/image-to-video") {
        let has_image = fal_field(request, "image_url").is_some_and(Value::is_string)
            || !string_array(fal_field(request, "image_urls")).is_empty();
        return if has_image {
            "google/gemini-omni-flash/image-to-video".to_owned()
        } else {
            model.to_owned()
        };
    }
    if !model.starts_with("xai/grok-imagine-video/") {
        return model.to_owned();
    }
    let suffix = if fal_field(request, "reference_image_urls").is_some_and(Value::is_array) {
        "reference-to-video"
    } else if fal_field(request, "image_url").is_some_and(Value::is_string) {
        "image-to-video"
    } else {
        "text-to-video"
    };
    format!("xai/grok-imagine-video/{suffix}")
}

/// The `/\.([a-z0-9]+)(?:\?|$)/i` extension of a file name or URL.
fn file_extension(candidate: &str) -> Option<String> {
    candidate.match_indices('.').find_map(|(index, _)| {
        let rest = &candidate[index + 1..];
        let length = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
        let after = rest.as_bytes().get(length);
        (length > 0 && matches!(after, None | Some(b'?')))
            .then(|| rest[..length].to_ascii_lowercase())
    })
}

/// What a fal queue generates (the legacy `MediaKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FalKind {
    Video,
    Music,
}

impl FalKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Music => "music",
        }
    }
}

/// Legacy `extensionFromMedia`.
fn fal_format(item: &Value, kind: FalKind) -> String {
    let content_type = string_value(item.get("content_type"));
    if let Some((_, subtype)) = content_type.and_then(|content_type| content_type.split_once('/')) {
        return subtype.split('/').next().unwrap_or_default().to_owned();
    }
    let candidate = string_value(item.get("file_name"))
        .or_else(|| string_value(item.get("url")))
        .unwrap_or_default();
    file_extension(candidate).unwrap_or_else(|| {
        match kind {
            FalKind::Video => "mp4",
            FalKind::Music => "wav",
        }
        .to_owned()
    })
}

/// Legacy `normalizeFalMediaResult`.
fn fal_result(payload: &Value, kind: FalKind) -> Outcome {
    let field = match kind {
        FalKind::Video => "video",
        FalKind::Music => "audio",
    };
    let item = payload.get(field).filter(|item| !item.is_null());
    let Some(url) = string_value(item.and_then(|item| item.get("url"))) else {
        return Err((
            502,
            format!("Fal {} generation returned no media URL", kind.as_str()),
        ));
    };
    let created = number_value(payload.get("created")).unwrap_or(0.0);
    let format = item.map(|item| fal_format(item, kind)).unwrap_or_default();
    Ok(Generated {
        created: Some(created),
        data: vec![json!({ "url": url, "format": format })],
    })
}

/// Legacy `absoluteFalUrl`.
fn absolute_fal_url(value: Option<&Value>, base: &str) -> Option<String> {
    let url = string_value(value)?;
    Some(
        if url.starts_with("http://") || url.starts_with("https://") {
            url.to_owned()
        } else {
            format!("{base}/{}", url.strip_prefix('/').unwrap_or(url))
        },
    )
}

/// A fal request that got no answer.
fn fal_failure(failure: Failure, url: &str, timeout_ms: f64, kind: FalKind) -> (u16, String) {
    let kind = kind.as_str();
    match failure {
        Failure::Network => (
            502,
            format!("Fal {kind} provider error: {}", sanitized(FETCH_FAILED)),
        ),
        Failure::TimedOut => (
            504,
            format!(
                "Fal {kind} provider error: {}",
                sanitized(&format!(
                    "Request to {url} timed out after {}ms",
                    js_number_json(timeout_ms)
                ))
            ),
        ),
    }
}

/// Legacy `handleFalVideoGeneration`: the video body and model, then the
/// queue.
async fn fal<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    let request = fal_body(model, input.prompt.as_deref(), &input.body);
    let resolved = fal_model(model, &request);
    fal_queue(
        transport,
        base,
        key,
        resolved,
        fal_stringify(&request),
        FalKind::Video,
    )
    .await
}

/// Legacy `runFalQueue`: submit to the model's queue, poll the request
/// status, then read the finished media's URL.
async fn fal_queue<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    resolved: String,
    request: String,
    kind: FalKind,
) -> Outcome {
    if key.is_empty() {
        return Err((401, "Fal API key is required".to_owned()));
    }
    let started = Instant::now();
    let authorization = format!("Key {key}");
    let queue_model = if ["fal-ai/", "xai/", "google/"]
        .iter()
        .any(|prefix| resolved.starts_with(prefix))
    {
        resolved
    } else {
        format!("fal-ai/{resolved}")
    };
    let queue_url = format!("{base}/{queue_model}");
    let created = transport
        .send(
            Exchange::post(
                queue_url.clone(),
                vec![
                    ("authorization", authorization.clone()),
                    ("content-type", JSON_TYPE.to_owned()),
                ],
                request,
            )
            .timeout(duration_ms(FAL_TIMEOUT_MS)),
        )
        .await
        .map_err(|failure| fal_failure(failure, &queue_url, FAL_TIMEOUT_MS, kind))?;
    if !created.ok() {
        return Err((created.status, utf16_prefix(&created.restringified(), 500)));
    }
    let payload = created.json().unwrap_or_else(|| json!({}));
    let Some(request_id) = string_value(payload.get("request_id")) else {
        return fal_result(&payload, kind);
    };
    let status_url = absolute_fal_url(payload.get("status_url"), base)
        .unwrap_or_else(|| format!("{queue_url}/requests/{request_id}/status"));
    let response_url = absolute_fal_url(payload.get("response_url"), base)
        .unwrap_or_else(|| format!("{queue_url}/requests/{request_id}"));
    let remaining_ms = || FAL_TIMEOUT_MS - started.elapsed().as_secs_f64() * 1000.0;
    while remaining_ms() > 0.0 {
        let timeout_ms = FAL_TIMEOUT_MS.min(remaining_ms().max(1000.0)).floor();
        let polled = transport
            .send(
                Exchange::get(
                    status_url.clone(),
                    vec![("authorization", authorization.clone())],
                )
                .timeout(duration_ms(timeout_ms)),
            )
            .await
            .map_err(|failure| fal_failure(failure, &status_url, timeout_ms, kind))?;
        if !polled.ok() {
            return Err((polled.status, utf16_prefix(&polled.restringified(), 500)));
        }
        let status = polled.json().unwrap_or_else(|| json!({}));
        match string_value(status.get("status")) {
            Some("COMPLETED") => {
                let timeout_ms = FAL_TIMEOUT_MS.min(remaining_ms().max(1000.0)).floor();
                let result = transport
                    .send(
                        Exchange::get(
                            response_url.clone(),
                            vec![("authorization", authorization.clone())],
                        )
                        .timeout(duration_ms(timeout_ms)),
                    )
                    .await
                    .map_err(|failure| fal_failure(failure, &response_url, timeout_ms, kind))?;
                if !result.ok() {
                    return Err((result.status, utf16_prefix(&result.restringified(), 500)));
                }
                return fal_result(&result.json().unwrap_or_else(|| json!({})), kind);
            }
            Some(state) if !matches!(state, "IN_QUEUE" | "IN_PROGRESS") => {
                return Err((
                    502,
                    format!("Fal {} generation ended with status {state}", kind.as_str()),
                ));
            }
            _ => {}
        }
        let wait = remaining_ms().clamp(100.0, 1000.0);
        transport.sleep(duration_ms(wait)).await;
    }
    Err((
        504,
        format!(
            "Fal {} generation timed out after {}ms",
            kind.as_str(),
            js_number_json(FAL_TIMEOUT_MS)
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};

    /// A transport answering from the oracle's script and recording each
    /// request; a missing or failing answer is a failed fetch.
    pub(super) struct Replay {
        pub(super) script: VecDeque<Option<Answer>>,
        pub(super) seen: Vec<Exchange>,
    }

    impl Transport for Replay {
        async fn send(&mut self, exchange: Exchange) -> Result<Answer, Failure> {
            self.seen.push(exchange);
            self.script.pop_front().flatten().ok_or(Failure::Network)
        }

        async fn sleep(&mut self, _: Duration) {}

        fn seed(&mut self) -> u32 {
            0
        }
    }

    #[tokio::test]
    async fn media_video_handlers_replay_the_legacy_handlers() {
        let oracle: Value = serde_json::from_str(include_str!("video_media_oracle.json")).unwrap();
        for case in oracle["handlers"].as_array().unwrap() {
            let model = case["model"].as_str().unwrap();
            let mut body = case["body"].as_object().unwrap().clone();
            body.insert("model".to_owned(), Value::from(model));
            let input = sync_input(&Value::Object(body)).unwrap();
            let (provider, routed) = parse_video_model(model).unwrap();
            let script = case["responses"]
                .as_array()
                .unwrap()
                .iter()
                .map(|response| {
                    response.get("throw").is_none().then(|| Answer {
                        status: u16::try_from(response["status"].as_u64().unwrap()).unwrap(),
                        body: response["body"].as_str().unwrap().as_bytes().to_vec(),
                    })
                })
                .collect();
            let mut replay = Replay {
                script,
                seen: Vec::new(),
            };
            // A media account keeps the registry's API root; a chat account's
            // video base is the one the legacy handler used.
            let base = crate::media_providers::default_base_url(provider)
                .unwrap_or_else(|| case["base"].as_str().unwrap());
            let outcome = run(provider, &mut replay, base, "secret", routed, &input).await;
            let requests: Vec<Value> = replay
                .seen
                .iter()
                .map(|exchange| {
                    let headers: BTreeMap<&str, &str> = exchange
                        .headers
                        .iter()
                        .map(|(name, value)| (*name, value.as_str()))
                        .collect();
                    json!({
                        "method": exchange.method.as_str(),
                        "url": exchange.url,
                        "headers": headers,
                        "body": exchange.body.as_ref().map(|body| String::from_utf8(body.clone()).unwrap()),
                    })
                })
                .collect();
            let expected: Vec<Value> = case["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|request| {
                    let headers: BTreeMap<String, Value> = request["headers"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(name, value)| (name.clone(), value.clone()))
                        .collect();
                    json!({
                        "method": request["method"],
                        "url": request["url"],
                        "headers": headers,
                        "body": request["body"],
                    })
                })
                .collect();
            assert_eq!(requests, expected, "{model} {}", case["body"]);
            let result = match outcome {
                Ok(generated) => json!({
                    "success": true,
                    "data": {
                        "created": generated.created.map_or_else(|| Value::from("now"), number),
                        "data": generated.data,
                    }
                }),
                Err((status, error)) => json!({"success": false, "status": status, "error": error}),
            };
            assert_eq!(result, case["result"], "{model} {}", case["body"]);
        }
    }

    /// The requests a replay saw, as the oracle records them.
    fn seen_requests(replay: &Replay) -> Vec<Value> {
        replay
            .seen
            .iter()
            .map(|exchange| {
                let headers: BTreeMap<&str, &str> = exchange
                    .headers
                    .iter()
                    .map(|(name, value)| (*name, value.as_str()))
                    .collect();
                json!({
                    "method": exchange.method.as_str(),
                    "url": exchange.url,
                    "headers": headers,
                    "body": exchange.body.as_ref().map(|body| String::from_utf8(body.clone()).unwrap()),
                })
            })
            .collect()
    }

    #[tokio::test]
    async fn custom_video_models_replay_the_legacy_handler() {
        let oracle: Value = serde_json::from_str(include_str!("video_custom_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let model = case["model"].as_str().unwrap();
            let mut body = case["body"].as_object().unwrap().clone();
            body.insert(
                "model".to_owned(),
                Value::from(format!("media-node/{model}")),
            );
            let input = sync_input(&Value::Object(body)).unwrap();
            let script = case["responses"]
                .as_array()
                .unwrap()
                .iter()
                .map(|response| {
                    response.get("throw").is_none().then(|| Answer {
                        status: u16::try_from(response["status"].as_u64().unwrap()).unwrap(),
                        body: response["body"].as_str().unwrap().as_bytes().to_vec(),
                    })
                })
                .collect();
            let mut replay = Replay {
                script,
                seen: Vec::new(),
            };
            let outcome = custom(
                &mut replay,
                case["baseUrl"].as_str(),
                case["preset"].as_str(),
                "secret",
                model,
                &input,
            )
            .await;
            let expected: Vec<Value> = case["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|request| {
                    let headers: BTreeMap<String, Value> = request["headers"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(name, value)| (name.clone(), value.clone()))
                        .collect();
                    json!({
                        "method": request["method"],
                        "url": request["url"],
                        "headers": headers,
                        "body": request["body"],
                    })
                })
                .collect();
            assert_eq!(seen_requests(&replay), expected, "{model} {}", case["body"]);
            let result = match outcome {
                Ok(generated) => json!({
                    "success": true,
                    "data": {
                        "created": generated.created.map_or_else(|| Value::from("now"), number),
                        "data": generated.data,
                    }
                }),
                Err((status, error)) => json!({"success": false, "status": status, "error": error}),
            };
            assert_eq!(result, case["result"], "{model} {}", case["body"]);
        }
        // Without a node base URL a model without a preset has no endpoint:
        // the legacy fallback host is never contacted.
        let input = sync_input(&json!({"model": "openai/plain", "prompt": "a fox"})).unwrap();
        let mut replay = Replay {
            script: VecDeque::new(),
            seen: Vec::new(),
        };
        let refused = custom(&mut replay, None, None, "secret", "plain", &input).await;
        assert_eq!(refused.err(), Some((400, CUSTOM_WITHOUT_BASE.to_owned())));
        assert!(replay.seen.is_empty());
    }

    #[tokio::test]
    async fn uc_direct_video_replays_the_legacy_handler() {
        let oracle: Value = serde_json::from_str(include_str!("uc_video_oracle.json")).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let body = case["body"].as_object().unwrap().clone();
            let prompt = body
                .get("prompt")
                .and_then(Value::as_str)
                .map(crate::audio_speech::js_trim)
                .filter(|prompt| !prompt.is_empty())
                .map(str::to_owned);
            let input = SyncInput {
                model: case["model"].as_str().unwrap().to_owned(),
                prompt,
                body,
            };
            let model = case["model"].as_str().unwrap();
            let routed = model.strip_prefix("uc/").unwrap_or(model);
            let script = case["answers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|answer| {
                    answer.get("throw").is_none().then(|| Answer {
                        status: u16::try_from(answer["status"].as_u64().unwrap()).unwrap(),
                        body: match answer.get("text") {
                            Some(text) => text.as_str().unwrap().as_bytes().to_vec(),
                            None => match &answer["body"] {
                                Value::String(text) => text.as_bytes().to_vec(),
                                other => other.to_string().into_bytes(),
                            },
                        },
                    })
                })
                .collect();
            let mut replay = Replay {
                script,
                seen: Vec::new(),
            };
            let base = crate::media_providers::default_base_url("uc").unwrap();
            let outcome = run(
                "uc",
                &mut replay,
                base,
                " uai_sk_live_secret ",
                routed,
                &input,
            )
            .await;
            let sent: Vec<Value> = replay
                .seen
                .iter()
                .map(|exchange| {
                    let headers: BTreeMap<String, &str> = exchange
                        .headers
                        .iter()
                        .map(|(name, value)| ((*name).to_owned(), value.as_str()))
                        .collect();
                    json!({
                        "method": exchange.method.as_str(),
                        "url": exchange.url,
                        "headers": headers,
                        "body": exchange.body.as_ref().map(|body| serde_json::from_slice::<Value>(body).unwrap()),
                    })
                })
                .collect();
            let expected: Vec<Value> = case["sent"]
                .as_array()
                .unwrap()
                .iter()
                .map(|request| {
                    let headers: BTreeMap<String, Value> = request["headers"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
                        .collect();
                    json!({
                        "method": request["method"],
                        "url": request["url"],
                        "headers": headers,
                        "body": request["body"].as_str().map(|body| serde_json::from_str::<Value>(body).unwrap()),
                    })
                })
                .collect();
            assert_eq!(sent, expected, "{name}");
            let result = match outcome {
                Ok(generated) => json!({
                    "success": true,
                    "data": {"created": "<now>", "data": generated.data}
                }),
                Err((status, error)) => {
                    let mut failed = json!({"success": false, "status": status, "error": error});
                    if status == 429 {
                        failed["retryable"] = json!(true);
                    }
                    failed
                }
            };
            assert_eq!(result, case["result"], "{name}");
        }
        let blocked = SyncInput {
            model: "uc/t2v-turbo".to_owned(),
            prompt: Some("p".to_owned()),
            body: Map::new(),
        };
        let mut replay = Replay {
            script: VecDeque::new(),
            seen: Vec::new(),
        };
        let refused = run(
            "uc",
            &mut replay,
            "https://uc",
            "clerk-cookie",
            "t2v-turbo",
            &blocked,
        )
        .await;
        assert_eq!(refused.err(), Some((400, UC_WEB_SESSION.to_owned())));
        assert!(replay.seen.is_empty());
    }

    #[test]
    fn video_bases_follow_the_legacy_resolution() {
        let oracle: Value = serde_json::from_str(include_str!("video_media_oracle.json")).unwrap();
        for case in oracle["dashscopeBases"].as_array().unwrap() {
            assert_eq!(
                dashscope_media_base(
                    case["provider"].as_str().unwrap(),
                    case["endpoint"].as_str().unwrap()
                ),
                case["base"].as_str().unwrap(),
                "{case}"
            );
        }
        let stock = reqwest::Url::parse("https://api.deepinfra.com/v1/openai/chat/completions?x=1")
            .unwrap();
        assert_eq!(
            deepinfra_base(&stock),
            "https://api.deepinfra.com/v1/inference"
        );
    }

    #[test]
    fn job_results_follow_the_legacy_url_scan() {
        assert_eq!(job_state(Some(&json!(" Canceled "))), JobState::Failed);
        assert_eq!(job_state(Some(&json!(3))), JobState::Pending);
        assert_eq!(
            read_path(&json!({"a":[{"b":"x"}]}), "a.0.b"),
            Some(&json!("x"))
        );
        assert_eq!(read_path(&json!({"a":["x"]}), "a.1"), None);
        // The scan skips an image, but the documented value is the last resort.
        assert_eq!(
            result_url(
                &json!({"metadata":{"url":"https://cdn.example/v.JPG#t"}}),
                "metadata.url"
            )
            .as_deref(),
            Some("https://cdn.example/v.JPG#t")
        );
        assert_eq!(
            result_url(
                &json!({"metadata":{"url":"https://cdn.example/v.JPG#t"},"video":"/v.mp4"}),
                "metadata.url"
            )
            .as_deref(),
            Some("/v.mp4")
        );
        assert_eq!(
            result_url(&json!({"outputs":"[\"/files/v.mp4\"]"}), "outputs").as_deref(),
            Some("/files/v.mp4")
        );
        let stock = reqwest::Url::parse("https://apihub.agnes-ai.com/v1/chat/completions").unwrap();
        assert_eq!(origin_base(&stock), "https://apihub.agnes-ai.com");
    }

    #[test]
    fn kie_states_follow_the_legacy_normalizer() {
        assert_eq!(kie_state(&json!({})), KieState::Pending);
        assert_eq!(
            kie_state(&json!({"data":{"status":null,"state":"x_success"}})),
            KieState::Success
        );
        assert_eq!(
            kie_state(&json!({"data":{"successFlag":3}})),
            KieState::Failed
        );
        assert_eq!(kie_state(&json!({"msg":"error"})), KieState::Failed);
    }

    #[test]
    fn fal_extensions_follow_the_legacy_pattern() {
        assert_eq!(file_extension("a.mp4?x=1").as_deref(), Some("mp4"));
        assert_eq!(file_extension("https://cdn.example/x.y/clip"), None);
        assert_eq!(file_extension("a.b.MOV").as_deref(), Some("mov"));
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(gemini_duration(Some(&json!("2.5s"))), 3.0);
        assert_eq!(gemini_duration(Some(&json!("2.s"))), 8.0);
    }
}
