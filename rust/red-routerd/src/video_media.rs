//! Synchronous video generation for the media-only accounts (legacy
//! `handleVideoGeneration` branches `kie-video`, `haiper-video`,
//! `leonardo-video`, `segmind` and `fal-ai-video`).
//!
//! Each handler is written against a small [`Transport`], so the legacy
//! handlers' requests and answers replay exactly in the unit tests (oracle
//! `video-media`, recorded from the legacy handlers with scripted provider
//! answers). Over HTTP every request goes through the SSRF-checked direct
//! client: the provider calls honour the daemon's private-target setting and
//! a video download never reaches a private host.
use super::*;

/// The legacy `getConfiguredTimeout()` default of the fal queue.
const FAL_TIMEOUT_MS: f64 = 120_000.0;
/// Haiper and Leonardo poll every five seconds for five minutes.
const FIXED_POLL: Duration = Duration::from_secs(5);
const FIXED_DEADLINE: Duration = Duration::from_secs(300);
const JSON_TYPE: &str = "application/json";

/// The providers this module serves.
pub(super) const SERVED: [&str; 5] = ["kie", "haiper", "leonardo", "segmind", "fal-ai"];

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
}

/// The HTTP transport: a direct client pinned to each host's checked
/// addresses, the answer read up to the exchange's limit.
struct Http {
    allow_private: bool,
}

impl Transport for Http {
    async fn send(&mut self, exchange: Exchange) -> Result<Answer, Failure> {
        let url = reqwest::Url::parse(&exchange.url).map_err(|_| Failure::Network)?;
        let allow_private = self.allow_private && !exchange.download;
        let client = super::super::search::direct_client(&url, allow_private)
            .await
            .ok_or(Failure::Network)?;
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
        _ => Err((
            400,
            format!("Video provider {provider} is not served by the native router"),
        )),
    }
}

fn sanitized(message: &str) -> String {
    crate::error_sanitization::sanitize_error_message(message)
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
enum KieState {
    Success,
    Failed,
    Pending,
}

/// Legacy `normalizeKieTaskState`.
fn kie_state(record: &Value) -> KieState {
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
fn kie_result_json(record: &Value) -> Value {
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

/// Legacy `extensionFromMedia` for video.
fn fal_format(item: &Value) -> String {
    let content_type = string_value(item.get("content_type"));
    if let Some((_, subtype)) = content_type.and_then(|content_type| content_type.split_once('/')) {
        return subtype.split('/').next().unwrap_or_default().to_owned();
    }
    let candidate = string_value(item.get("file_name"))
        .or_else(|| string_value(item.get("url")))
        .unwrap_or_default();
    file_extension(candidate).unwrap_or_else(|| "mp4".to_owned())
}

/// Legacy `normalizeFalMediaResult` for video.
fn fal_result(payload: &Value) -> Outcome {
    let item = payload.get("video").filter(|item| !item.is_null());
    let Some(url) = string_value(item.and_then(|item| item.get("url"))) else {
        return Err((502, "Fal video generation returned no media URL".to_owned()));
    };
    let created = number_value(payload.get("created")).unwrap_or(0.0);
    let format = item.map(fal_format).unwrap_or_default();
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
fn fal_failure(failure: Failure, url: &str, timeout_ms: f64) -> (u16, String) {
    match failure {
        Failure::Network => (
            502,
            format!("Fal video provider error: {}", sanitized(FETCH_FAILED)),
        ),
        Failure::TimedOut => (
            504,
            format!(
                "Fal video provider error: {}",
                sanitized(&format!(
                    "Request to {url} timed out after {}ms",
                    js_number_json(timeout_ms)
                ))
            ),
        ),
    }
}

/// Legacy `handleFalVideoGeneration` (`runFalQueue`): submit to the model's
/// queue, poll the request status, then read the finished video's URL.
async fn fal<T: Transport>(
    transport: &mut T,
    base: &str,
    key: &str,
    model: &str,
    input: &SyncInput,
) -> Outcome {
    if key.is_empty() {
        return Err((401, "Fal API key is required".to_owned()));
    }
    let started = Instant::now();
    let authorization = format!("Key {key}");
    let request = fal_body(model, input.prompt.as_deref(), &input.body);
    let resolved = fal_model(model, &request);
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
                fal_stringify(&request),
            )
            .timeout(duration_ms(FAL_TIMEOUT_MS)),
        )
        .await
        .map_err(|failure| fal_failure(failure, &queue_url, FAL_TIMEOUT_MS))?;
    if !created.ok() {
        return Err((created.status, utf16_prefix(&created.restringified(), 500)));
    }
    let payload = created.json().unwrap_or_else(|| json!({}));
    let Some(request_id) = string_value(payload.get("request_id")) else {
        return fal_result(&payload);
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
            .map_err(|failure| fal_failure(failure, &status_url, timeout_ms))?;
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
                    .map_err(|failure| fal_failure(failure, &response_url, timeout_ms))?;
                if !result.ok() {
                    return Err((result.status, utf16_prefix(&result.restringified(), 500)));
                }
                return fal_result(&result.json().unwrap_or_else(|| json!({})));
            }
            Some(state) if !matches!(state, "IN_QUEUE" | "IN_PROGRESS") => {
                return Err((
                    502,
                    format!("Fal video generation ended with status {state}"),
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
            "Fal video generation timed out after {}ms",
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
    struct Replay {
        script: VecDeque<Option<Answer>>,
        seen: Vec<Exchange>,
    }

    impl Transport for Replay {
        async fn send(&mut self, exchange: Exchange) -> Result<Answer, Failure> {
            self.seen.push(exchange);
            self.script.pop_front().flatten().ok_or(Failure::Network)
        }

        async fn sleep(&mut self, _: Duration) {}
    }

    #[tokio::test]
    async fn media_video_handlers_replay_the_legacy_handlers() {
        let oracle: Value = serde_json::from_str(include_str!("video_media_oracle.json")).unwrap();
        for case in oracle.as_array().unwrap() {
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
            let base = crate::media_providers::default_base_url(provider).unwrap();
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
