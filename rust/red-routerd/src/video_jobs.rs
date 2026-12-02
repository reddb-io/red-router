//! Video generation for xAI (legacy `/v1/videos/*` routes).
//!
//! The asynchronous job flow follows `src/app/api/v1/_shared/xaiAsyncVideo.ts`
//! with the durable `video_jobs` table of `src/lib/db/videoJobs.ts`: a job is
//! reserved before the billable POST, bound to the account that took it, and a
//! submission whose outcome is unknown is never sent again. Jobs belong to the
//! presented key through the SHA-256 of the key (the legacy owner hash, so
//! imported jobs keep their owners), and `GET /v1/videos/{id}` polls only the
//! account the job was created on. The synchronous route is the `xai-video`
//! branch of `handleVideoGeneration` (`xaiGrokImagineHandler.ts`): create the
//! job, poll it, answer the finished video, priced per video second under
//! native usage accounting like the legacy `calculateModalCost("video")`.
use super::*;
use percent_encoding::utf8_percent_encode;
use serde_json::{json, Map, Value};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_video_jobs (id TEXT PRIMARY KEY, owner_hash TEXT NOT NULL, idempotency_hash TEXT, request_hash TEXT NOT NULL, action TEXT NOT NULL CHECK (action IN ('generations', 'edits', 'extensions')), provider TEXT NOT NULL, model TEXT NOT NULL, connection_id TEXT NOT NULL, upstream_request_id TEXT, state TEXT NOT NULL CHECK (state IN ('reserved', 'submitted', 'uncertain', 'failed')), created_at TEXT NOT NULL, updated_at TEXT NOT NULL, UNIQUE (owner_hash, idempotency_hash))";
pub(crate) const CREATE_OWNER_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_video_jobs_owner ON redrouter_video_jobs (owner_hash, created_at)";
pub(crate) const CREATE_UPSTREAM_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_video_jobs_upstream ON redrouter_video_jobs (owner_hash, upstream_request_id)";
/// The legacy job actions and states (the table's `CHECK` constraints).
pub(crate) const ACTIONS: [&str; 3] = ["generations", "edits", "extensions"];
pub(crate) const STATES: [&str; 4] = ["reserved", "submitted", "uncertain", "failed"];

/// Legacy `CREATE_TIMEOUT_MS` and `POLL_TIMEOUT_MS`.
const CREATE_TIMEOUT: Duration = Duration::from_secs(120);
const POLL_TIMEOUT: Duration = Duration::from_secs(15);
/// Legacy `MAX_BODY_BYTES` and `MAX_MULTIPART_BODY_BYTES`.
const MAX_JSON_BODY: usize = 2 * 1024 * 1024;
const MAX_MULTIPART_BODY: usize = 64 * 1024 * 1024;
const MAX_IDEMPOTENCY_KEY: usize = 256;
/// The most of a provider answer read (a job id or a job status).
const MAX_PROVIDER_ANSWER: usize = 1024 * 1024;
const XAI: &str = "xai";
const XAI_MODEL: &str = "grok-imagine-video";
const XAI_ROUTE: &str = "xai/grok-imagine-video";
/// The legacy endpoint category of `/v1/videos` (`endpointCategories.ts`).
const VIDEO_CATEGORY: &str = "video";
/// Legacy `handleXaiVideoGeneration` defaults.
const SYNC_TIMEOUT_MS: f64 = 300_000.0;
const SYNC_POLL_INTERVAL_MS: f64 = 2_500.0;
const SYNC_FALLBACK: &str = "Video generation provider error";
/// Node's message for a fetch that never got an answer.
const FETCH_FAILED: &str = "fetch failed";
const INVALID_BODY: &str = "Invalid video body";
const IDEMPOTENCY_CONFLICT: &str = "Idempotency-Key was used for a different video request";
/// The keys of the legacy `createSchema`, in the order zod writes them.
const SHAPE: [&str; 7] = [
    "model",
    "prompt",
    "image",
    "duration",
    "aspect_ratio",
    "resolution",
    "video_id",
];
/// Legacy `VIDEO_PROVIDERS` ids and aliases, in registry order
/// (`parseModelFromRegistry`; oracle `video-generation`).
const REGISTRY: [(&str, Option<&str>); 26] = [
    ("agnes", None),
    ("qwen-cloud-token-plan", Some("qct")),
    ("bailian-coding-plan", Some("bcp")),
    ("vertex", None),
    ("fal-ai", None),
    ("googleflow", Some("flow")),
    ("kie", None),
    ("haiper", None),
    ("leonardo", None),
    ("pollinations", None),
    ("minimax", None),
    ("together", None),
    ("replicate", None),
    ("comfyui", None),
    ("sdwebui", None),
    ("veoaifree-web", Some("veo-free")),
    ("runwayml", None),
    ("deepinfra", None),
    ("alibaba", Some("ali")),
    ("qwen-cloud", Some("qwc")),
    ("segmind", None),
    ("novita", None),
    ("xai", None),
    ("uc", None),
    ("adobe-firefly", Some("firefly")),
    ("nanogpt", None),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Generations,
    Edits,
    Extensions,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Self::Generations => "generations",
            Self::Edits => "edits",
            Self::Extensions => "extensions",
        }
    }
}

/// A stored job (legacy `VideoJob`), without its owner.
#[derive(Clone, Debug)]
struct VideoJob {
    id: String,
    request_hash: String,
    provider: String,
    connection_id: String,
    upstream_request_id: Option<String>,
    state: String,
}

type JobRow = (String, String, String, String, Option<String>, String);

const JOB_COLUMNS: &str = "id, request_hash, provider, connection_id, upstream_request_id, state";

impl VideoJob {
    fn from_row(row: JobRow) -> Self {
        Self {
            id: row.0,
            request_hash: row.1,
            provider: row.2,
            connection_id: row.3,
            upstream_request_id: row.4,
            state: row.5,
        }
    }

    /// The confirmed provider job id (`upstreamRequestId`, when not empty).
    fn upstream_id(&self) -> Option<&str> {
        self.upstream_request_id
            .as_deref()
            .filter(|id| !id.is_empty())
    }
}

/// Legacy `VideoJobReservation`.
enum Reservation {
    Created(VideoJob),
    Existing(VideoJob),
    Conflict,
}

/// A job to reserve (legacy `ReserveVideoJobInput`, the owner hashed).
struct NewJob<'a> {
    owner_hash: &'a str,
    idempotency_hash: Option<&'a str>,
    request_hash: &'a str,
    action: Action,
    connection_id: &'a str,
}

const STORAGE_UNAVAILABLE: &str = "video job storage unavailable";

fn iso_now() -> Result<String, &'static str> {
    chrono::DateTime::from_timestamp_millis(unix_time_ms()?)
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .ok_or("invalid clock")
}

impl ControlPlane {
    fn video_pool(&self) -> Result<&sqlx::AnyPool, &'static str> {
        self.0.database.sql_pool().ok_or(STORAGE_UNAVAILABLE)
    }

    /// Legacy `getVideoJob`: only the owning key reads the account binding.
    async fn video_job(
        &self,
        id: &str,
        owner_hash: &str,
    ) -> Result<Option<VideoJob>, &'static str> {
        sqlx::query_as::<_, JobRow>(&format!(
            "SELECT {JOB_COLUMNS} FROM redrouter_video_jobs WHERE id = $1 AND owner_hash = $2"
        ))
        .bind(id)
        .bind(owner_hash)
        .fetch_optional(self.video_pool()?)
        .await
        .map(|row| row.map(VideoJob::from_row))
        .map_err(|_| STORAGE_UNAVAILABLE)
    }

    /// Legacy `getVideoJobByUpstreamId`: a provider job id resolves only when
    /// one submitted job of the owner carries it.
    async fn video_job_by_upstream(
        &self,
        id: &str,
        owner_hash: &str,
    ) -> Result<Option<VideoJob>, &'static str> {
        let mut rows = sqlx::query_as::<_, JobRow>(&format!(
            "SELECT {JOB_COLUMNS} FROM redrouter_video_jobs WHERE upstream_request_id = $1 AND owner_hash = $2 AND state = 'submitted' LIMIT 2"
        ))
        .bind(id)
        .bind(owner_hash)
        .fetch_all(self.video_pool()?)
        .await
        .map_err(|_| STORAGE_UNAVAILABLE)?;
        Ok(if rows.len() == 1 {
            rows.pop().map(VideoJob::from_row)
        } else {
            None
        })
    }

    /// `getVideoJob(id) || getVideoJobByUpstreamId(id)`.
    async fn owned_video_job(
        &self,
        id: &str,
        owner_hash: &str,
    ) -> Result<Option<VideoJob>, &'static str> {
        match self.video_job(id, owner_hash).await? {
            Some(job) => Ok(Some(job)),
            None => self.video_job_by_upstream(id, owner_hash).await,
        }
    }

    /// Legacy `getVideoJobByIdempotency`.
    async fn video_job_by_idempotency(
        &self,
        owner_hash: &str,
        idempotency_hash: &str,
    ) -> Result<Option<VideoJob>, &'static str> {
        sqlx::query_as::<_, JobRow>(&format!(
            "SELECT {JOB_COLUMNS} FROM redrouter_video_jobs WHERE owner_hash = $1 AND idempotency_hash = $2"
        ))
        .bind(owner_hash)
        .bind(idempotency_hash)
        .fetch_optional(self.video_pool()?)
        .await
        .map(|row| row.map(VideoJob::from_row))
        .map_err(|_| STORAGE_UNAVAILABLE)
    }

    /// Legacy `reserveVideoJob`: a repeated key answers the original job
    /// without another billable request and a changed payload conflicts. The
    /// table's unique key settles competing reservations.
    async fn reserve_video_job(&self, job: &NewJob<'_>) -> Result<Reservation, &'static str> {
        let classify = |existing: VideoJob| {
            if existing.request_hash == job.request_hash {
                Reservation::Existing(existing)
            } else {
                Reservation::Conflict
            }
        };
        if let Some(idempotency_hash) = job.idempotency_hash {
            if let Some(existing) = self
                .video_job_by_idempotency(job.owner_hash, idempotency_hash)
                .await?
            {
                return Ok(classify(existing));
            }
        }
        let id = random_uuid_v4()?;
        let now = iso_now()?;
        let inserted = sqlx::query("INSERT INTO redrouter_video_jobs (id, owner_hash, idempotency_hash, request_hash, action, provider, model, connection_id, upstream_request_id, state, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, 'reserved', $9, $10)")
            .bind(&id)
            .bind(job.owner_hash)
            .bind(job.idempotency_hash.map(str::to_owned))
            .bind(job.request_hash)
            .bind(job.action.as_str())
            .bind(XAI)
            .bind(XAI_MODEL)
            .bind(job.connection_id)
            .bind(&now)
            .bind(&now)
            .execute(self.video_pool()?)
            .await;
        match (inserted, job.idempotency_hash) {
            (Ok(_), _) => Ok(Reservation::Created(VideoJob {
                id,
                request_hash: job.request_hash.to_owned(),
                provider: XAI.to_owned(),
                connection_id: job.connection_id.to_owned(),
                upstream_request_id: None,
                state: "reserved".to_owned(),
            })),
            // A competing reservation took the key first.
            (Err(_), Some(idempotency_hash)) => self
                .video_job_by_idempotency(job.owner_hash, idempotency_hash)
                .await?
                .map(classify)
                .ok_or(STORAGE_UNAVAILABLE),
            (Err(_), None) => Err(STORAGE_UNAVAILABLE),
        }
    }

    /// Legacy `markVideoJobSubmitted`.
    async fn mark_video_job_submitted(
        &self,
        id: &str,
        upstream_request_id: &str,
    ) -> Result<bool, &'static str> {
        sqlx::query("UPDATE redrouter_video_jobs SET state = 'submitted', upstream_request_id = $1, updated_at = $2 WHERE id = $3 AND state = 'reserved'")
            .bind(upstream_request_id)
            .bind(iso_now()?)
            .bind(id)
            .execute(self.video_pool()?)
            .await
            .map(|done| done.rows_affected() == 1)
            .map_err(|_| STORAGE_UNAVAILABLE)
    }

    /// Legacy `markVideoJobUncertain` and `markVideoJobFailed`: only a
    /// reserved job moves.
    async fn transition_video_job(
        &self,
        id: &str,
        state: &'static str,
    ) -> Result<bool, &'static str> {
        sqlx::query("UPDATE redrouter_video_jobs SET state = $1, updated_at = $2 WHERE id = $3 AND state = 'reserved'")
            .bind(state)
            .bind(iso_now()?)
            .bind(id)
            .execute(self.video_pool()?)
            .await
            .map(|done| done.rows_affected() == 1)
            .map_err(|_| STORAGE_UNAVAILABLE)
    }
}

/// Legacy `errorResponse` with a status that may not be a constant.
fn fail(status: u16, message: &str) -> Response {
    crate::legacy_error_response(
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        message,
    )
}

fn storage_unavailable() -> Response {
    fail(503, "Video job storage unavailable")
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The values of a header joined like the Fetch `Headers.get`; an error for
/// a value that is not visible ASCII.
fn header_text(headers: &HeaderMap, name: &str) -> Result<Option<String>, ()> {
    let mut values = Vec::new();
    for value in headers.get_all(name) {
        values.push(value.to_str().map_err(|_| ())?);
    }
    Ok((!values.is_empty()).then(|| values.join(", ")))
}

/// `Prefer: respond-async` opts into the job flow.
fn prefers_async(headers: &HeaderMap) -> bool {
    headers
        .get_all("prefer")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|part| part.trim() == "respond-async")
}

/// `/^application\/json(?:;|$)/i`.
fn is_json(content_type: &str) -> bool {
    let lower = content_type.to_ascii_lowercase();
    lower == "application/json" || lower.starts_with("application/json;")
}

/// `/^multipart\/form-data;.*\bboundary=[^;\s]+/i`.
fn is_multipart(content_type: &str) -> bool {
    let lower = content_type.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("multipart/form-data;") else {
        return false;
    };
    let bytes = rest.as_bytes();
    rest.match_indices("boundary=").any(|(at, _)| {
        let word_start =
            at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
        let value = bytes.get(at + "boundary=".len());
        word_start && value.is_some_and(|byte| *byte != b';' && !byte.is_ascii_whitespace())
    })
}

/// Legacy `jobIdSchema`: `^[A-Za-z0-9_-]{1,512}$`.
fn valid_job_id(value: &str) -> bool {
    (1..=512).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// A zod `z.string().max(n)` length: UTF-16 code units.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Legacy `createSchema` (passthrough).
fn valid_create_body(body: &Value) -> bool {
    let Some(object) = body.as_object() else {
        return false;
    };
    let short = |key: &str, max: usize| match object.get(key) {
        None => true,
        Some(Value::String(text)) => utf16_len(text) <= max,
        Some(_) => false,
    };
    let model = match object.get("model") {
        None => true,
        Some(Value::String(model)) => model == XAI_ROUTE || model == XAI_MODEL,
        Some(_) => false,
    };
    let duration = match object.get("duration") {
        None => true,
        Some(Value::Number(number)) => number
            .as_f64()
            .is_some_and(|duration| duration.is_finite() && duration > 0.0),
        Some(_) => false,
    };
    let video_id = match object.get("video_id") {
        None => true,
        Some(Value::String(id)) => (1..=512).contains(&utf16_len(id)),
        Some(_) => false,
    };
    model
        && short("prompt", 100_000)
        && short("image", 1_000_000)
        && duration
        && short("aspect_ratio", 32)
        && short("resolution", 32)
        && video_id
}

/// `JSON.stringify` of a number: integers without a fraction, `null` for a
/// value that is not finite.
fn js_number_json(value: f64) -> String {
    if !value.is_finite() {
        "null".to_owned()
    } else if value == 0.0 {
        "0".to_owned()
    } else if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

/// A JSON value with its object keys in their written order, written back
/// like `JSON.stringify` (`serde_json` sorts object keys here).
#[derive(Clone, Debug, PartialEq)]
enum Ordered {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Ordered>),
    Object(Vec<(String, Ordered)>),
}

struct OrderedVisitor;

impl<'de> serde::de::Visitor<'de> for OrderedVisitor {
    type Value = Ordered;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Ordered, E> {
        Ok(Ordered::Null)
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Ordered, E> {
        Ok(Ordered::Bool(value))
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Ordered, E> {
        Ok(Ordered::Number(value as f64))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Ordered, E> {
        Ok(Ordered::Number(value as f64))
    }

    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Ordered, E> {
        Ok(Ordered::Number(value))
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Ordered, E> {
        Ok(Ordered::String(value.to_owned()))
    }

    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Ordered, E> {
        Ok(Ordered::String(value))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Ordered, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Ordered>()? {
            items.push(item);
        }
        Ok(Ordered::Array(items))
    }

    /// `JSON.parse`: a repeated key keeps its first position and its last value.
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
        let mut entries: Vec<(String, Ordered)> = Vec::new();
        let mut positions: HashMap<String, usize> = HashMap::new();
        while let Some((key, value)) = map.next_entry::<String, Ordered>()? {
            match positions.get(&key) {
                Some(&position) => entries[position].1 = value,
                None => {
                    positions.insert(key.clone(), entries.len());
                    entries.push((key, value));
                }
            }
        }
        Ok(Ordered::Object(entries))
    }
}

impl<'de> serde::Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(OrderedVisitor)
    }
}

impl Ordered {
    fn write(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) => out.push_str(&js_number_json(*value)),
            Self::String(value) => out.push_str(&Value::from(value.as_str()).to_string()),
            Self::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Self::Object(entries) => {
                out.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::from(key.as_str()).to_string());
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }

    fn stringify(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }
}

/// `JSON.stringify({ ...parsed.data, model: "grok-imagine-video" })` of the
/// zod output: the schema keys first in their schema order, then the others
/// in their written order; the model keeps its place or comes last.
fn forward_body(text: &str) -> Option<String> {
    let Ordered::Object(entries) = serde_json::from_str::<Ordered>(text).ok()? else {
        return None;
    };
    let mut ordered: Vec<(String, Ordered)> = Vec::with_capacity(entries.len() + 1);
    for key in SHAPE {
        if let Some(entry) = entries.iter().find(|(name, _)| name == key) {
            ordered.push(entry.clone());
        }
    }
    ordered.extend(
        entries
            .into_iter()
            .filter(|(name, _)| !SHAPE.contains(&name.as_str())),
    );
    set_key(&mut ordered, "model", XAI_MODEL);
    Some(Ordered::Object(ordered).stringify())
}

fn set_key(entries: &mut Vec<(String, Ordered)>, key: &str, value: &str) {
    let value = Ordered::String(value.to_owned());
    match entries.iter_mut().find(|(name, _)| name == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key.to_owned(), value)),
    }
}

/// `JSON.stringify({ ...JSON.parse(forwardBody), video_id })`.
fn with_video_id(forward: &[u8], video_id: &str) -> Option<Vec<u8>> {
    let Ordered::Object(mut entries) = serde_json::from_slice::<Ordered>(forward).ok()? else {
        return None;
    };
    set_key(&mut entries, "video_id", video_id);
    Some(Ordered::Object(entries).stringify().into_bytes())
}

/// The create request hash: action, content type and the forwarded body.
fn request_hash(action: Action, content_type: &str, body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(action.as_str().as_bytes());
    hasher.update([0]);
    hasher.update(content_type.as_bytes());
    hasher.update([0]);
    hasher.update(body);
    hex::encode(hasher.finalize())
}

/// The legacy accepted answer (`accepted`): 202 with the job and the account
/// it is bound to.
fn accepted(job: &VideoJob) -> Response {
    let status = if job.state == "submitted" {
        "pending"
    } else {
        job.state.as_str()
    };
    let mut response = (
        StatusCode::ACCEPTED,
        Json(json!({
            "request_id": job.upstream_id().unwrap_or(&job.id),
            "job_id": job.id,
            "status": status,
            "object": "video",
        })),
    )
        .into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&job.connection_id) {
        headers.insert("x-9router-connection-id", value.clone());
        headers.insert("x-omniroute-connection-id", value);
    }
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("x-9router-connection-id, x-omniroute-connection-id"),
    );
    response
}

/// An earlier reservation under the same key (legacy prior lookup).
fn prior_answer(prior: &VideoJob, request_hash: &str) -> Response {
    if prior.request_hash != request_hash {
        fail(409, IDEMPOTENCY_CONFLICT)
    } else if prior.state == "submitted" {
        accepted(prior)
    } else {
        fail(
            409,
            &format!("Video request {} has no confirmed submission", prior.id),
        )
    }
}

/// A submission whose outcome is unknown: never retried.
fn uncertain(job_id: &str) -> Response {
    let mut body = crate::public_error::build_error_body(
        502,
        "Video submission outcome is unknown; do not retry with a new key",
        None,
        &crate::public_error::Classification::default(),
    );
    if let Some(object) = body.as_object_mut() {
        object.insert("request_id".to_owned(), json!(job_id));
        object.insert("status".to_owned(), json!("uncertain"));
    }
    (StatusCode::BAD_GATEWAY, Json(body)).into_response()
}

/// Legacy `getXaiAsyncVideo` answer from a provider status.
fn status_view(job_id: &str, upstream_id: &str, data: &Map<String, Value>) -> Value {
    let reported = data.get("status").and_then(Value::as_str);
    let status = ["pending", "processing", "done", "failed"]
        .into_iter()
        .find(|known| reported == Some(*known))
        .unwrap_or("pending");
    let mut view = Map::new();
    view.insert("request_id".to_owned(), json!(upstream_id));
    view.insert("job_id".to_owned(), json!(job_id));
    view.insert("status".to_owned(), json!(status));
    if let Some(progress) = data.get("progress").filter(|value| value.is_number()) {
        view.insert("progress".to_owned(), progress.clone());
    }
    if status == "done" {
        let url = data
            .get("video")
            .and_then(|video| video.get("url"))
            .and_then(Value::as_str)
            .filter(|url| {
                reqwest::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            });
        if let Some(url) = url {
            view.insert("video".to_owned(), json!({ "url": url }));
        }
    }
    if status == "failed" {
        view.insert("error".to_owned(), json!("Video generation failed"));
    }
    Value::Object(view)
}

/// The videos endpoint beside an account's chat URL (`.../v1/videos/<tail>`).
fn videos_url(target: &crate::ModelTarget, tail: &str) -> Option<reqwest::Url> {
    let prefix = target
        .upstream
        .path()
        .strip_suffix("/chat/completions")?
        .to_owned();
    let mut url = target.upstream.clone();
    url.set_path(&format!("{prefix}/videos/{tail}"));
    url.set_query(None);
    Some(url)
}

fn encoded(id: &str) -> String {
    utf8_percent_encode(id, super::files_api::URI_COMPONENT).to_string()
}

/// A provider answer, at most `MAX_PROVIDER_ANSWER` bytes.
async fn read_bounded(mut response: reqwest::Response) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > MAX_PROVIDER_ANSWER {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

/// `response.json().catch(() => ({}))`.
async fn read_json(response: reqwest::Response) -> Value {
    read_bounded(response)
        .await
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({}))
}

/// Legacy `withInjectionGuard` around the video routes: a body that parses
/// as JSON is checked by the prompt injection guard (`SECURITY_001`); any
/// other body passes to the route's own checks.
async fn injection_guard(state: &ProxyState, body: &[u8]) -> Option<Response> {
    let parsed = serde_json::from_slice::<Value>(body).ok()?;
    let mode = match &state.control_plane {
        Some(control) => control.guardrail_settings().await.injection_guard_mode(),
        None => crate::guardrails::GuardrailSettings::default().injection_guard_mode(),
    };
    let decision = crate::guardrail_filters::evaluate_injection(
        &parsed,
        mode,
        crate::guardrail_filters::block_threshold(),
    );
    decision.blocked.then(|| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {
                "message": "Request blocked: potential prompt injection detected",
                "type": "injection_detected",
                "code": "SECURITY_001",
                "detections": decision.detections.len(),
            }})),
        )
            .into_response()
    })
}

/// The key policies and the control plane behind a video route.
async fn client_policies(
    state: &ProxyState,
) -> Result<(ControlPlane, Option<Arc<ClientPolicies>>), &'static str> {
    let control = state
        .control_plane
        .clone()
        .ok_or("Management API is disabled")?;
    let policies = control
        .client_policies()
        .await
        .map_err(|_| "Client key policy unavailable")?;
    Ok((control, policies))
}

fn policies_unavailable(reason: &'static str) -> Response {
    if reason == "Management API is disabled" {
        crate::error(StatusCode::NOT_FOUND, reason)
    } else {
        crate::error(StatusCode::SERVICE_UNAVAILABLE, reason)
    }
}

/// The owner a key's jobs are bound to: the SHA-256 of the presented key,
/// like the legacy `owner_hash` of `extractApiKey`.
fn owner_hash(headers: &HeaderMap) -> String {
    sha256_hex(
        crate::policy::extract_candidate(headers, ProviderProtocol::OpenAi)
            .unwrap_or_default()
            .as_bytes(),
    )
}

/// Legacy `enforceApiKeyPolicy` on a video route: the endpoint category, the
/// requested model, the key's spend windows and its rate limit.
async fn admit(
    control: &ControlPlane,
    policy: &ClientPolicy,
    model: Option<&str>,
) -> Option<Response> {
    if !policy.endpoint_allowed(VIDEO_CATEGORY) {
        return Some(fail(
            403,
            "Endpoint category \"video\" is not allowed for this API key",
        ));
    }
    if let Some(model) = model {
        if !policy.route_allowed(model) || !policy.target_allowed(model) {
            return Some(fail(
                403,
                &format!("Model \"{model}\" is not allowed for this API key"),
            ));
        }
    }
    let limits = policy.spend_limits();
    if limits.enabled() {
        let now_ms = crate::unix_time_ms();
        let exceeded = match policy.identity() {
            Some(identity) => control.key_spend_exceeded(identity, limits, now_ms).await,
            None => Err("client key spend windows unavailable"),
        };
        match exceeded {
            Ok(None) => {}
            Ok(Some(exceeded)) => {
                return Some(crate::spend_windows::rejection(&exceeded, false, now_ms))
            }
            Err(_) => {
                return Some(crate::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "API key usage limit unavailable",
                ))
            }
        }
    }
    let allowed = match policy.identity() {
        Some(identity) => match control.admit_client_request(identity).await {
            Ok(Some(allowed)) => allowed,
            Ok(None) => policy.allow_request(),
            Err(_) => {
                return Some(crate::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Client rate-limit accounting unavailable",
                ))
            }
        },
        None => policy.allow_request(),
    };
    if !allowed {
        return Some(crate::error(
            StatusCode::TOO_MANY_REQUESTS,
            "Client rate limit exceeded",
        ));
    }
    None
}

/// The key's xAI accounts that can take a video request, the provider's
/// account strategy first; only bearer credentials are presented to xAI.
async fn xai_targets(
    control: &ControlPlane,
    policy: &ClientPolicy,
    model: &str,
) -> Vec<crate::ModelTarget> {
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let route = format!("{XAI}/{model}");
    match control
        .direct_provider_targets(tenant, &route, ProviderProtocol::OpenAi, policy)
        .await
    {
        Ok(Some(targets)) => targets
            .into_iter()
            .filter(|target| target.auth_scheme == ProviderAuthScheme::Bearer)
            .collect(),
        _ => Vec::new(),
    }
}

/// `POST /v1/videos/generations`: the job flow with `Prefer: respond-async`,
/// otherwise the synchronous generation.
pub async fn generations(State(state): State<ProxyState>, request: Request) -> Response {
    if prefers_async(request.headers()) {
        return create_job(state, request, Action::Generations).await;
    }
    generate(state, request).await
}

/// `POST /v1/videos/edits`.
pub async fn edits(State(state): State<ProxyState>, request: Request) -> Response {
    create_job(state, request, Action::Edits).await
}

/// `POST /v1/videos/extensions`.
pub async fn extensions(State(state): State<ProxyState>, request: Request) -> Response {
    create_job(state, request, Action::Extensions).await
}

/// Legacy `createXaiAsyncVideo`.
async fn create_job(state: ProxyState, request: Request, action: Action) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let (control, policies) = match client_policies(&state).await {
        Ok(found) => found,
        Err(reason) => return policies_unavailable(reason),
    };
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let Some(policy) = clients.authenticate(&headers, ProviderProtocol::OpenAi) else {
        return crate::error(StatusCode::UNAUTHORIZED, "Invalid API key");
    };
    let owner = owner_hash(&headers);
    let content_type = header_text(&headers, header::CONTENT_TYPE.as_str())
        .ok()
        .flatten()
        .unwrap_or_default();
    let json_body = is_json(&content_type);
    let multipart = is_multipart(&content_type);
    let limit = if multipart {
        MAX_MULTIPART_BODY
    } else {
        MAX_JSON_BODY
    };
    let Ok(bytes) = to_bytes(body, limit).await else {
        return if json_body || multipart {
            fail(413, INVALID_BODY)
        } else {
            fail(415, "Unsupported video content type")
        };
    };
    // Legacy withInjectionGuard, around the route.
    if let Some(blocked) = injection_guard(&state, &bytes).await {
        return blocked;
    }
    if !json_body && !multipart {
        return fail(415, "Unsupported video content type");
    }
    let idempotency_key = match header_text(&headers, "idempotency-key") {
        Ok(None) => None,
        Ok(Some(key)) if key.is_empty() => None,
        Ok(Some(key))
            if !crate::audio_speech::js_trim(&key).is_empty()
                && utf16_len(&key) <= MAX_IDEMPOTENCY_KEY =>
        {
            Some(key)
        }
        _ => return fail(400, "Invalid Idempotency-Key"),
    };
    let mut source_video_id = None;
    let mut forward = if json_body {
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return fail(400, INVALID_BODY);
        };
        // TextDecoder drops a byte order mark.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let Ok(parsed) = serde_json::from_str::<Value>(text) else {
            return fail(400, INVALID_BODY);
        };
        if !valid_create_body(&parsed) {
            return fail(400, "Invalid video request");
        }
        source_video_id = parsed
            .get("video_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // A bare-model body is forwarded byte for byte, as upstream does.
        if parsed.get("model").and_then(Value::as_str) == Some(XAI_MODEL) {
            text.as_bytes().to_vec()
        } else {
            match forward_body(text) {
                Some(forward) => forward.into_bytes(),
                None => return fail(400, INVALID_BODY),
            }
        }
    } else {
        if bytes.is_empty() {
            return fail(400, "Empty multipart video body");
        }
        bytes.to_vec()
    };
    drop(bytes);
    if let Some(refusal) = admit(&control, policy, Some(XAI_ROUTE)).await {
        return refusal;
    }
    let source_job = match (action, &source_video_id) {
        (Action::Extensions, Some(id)) => match control.owned_video_job(id, &owner).await {
            Ok(job) => job,
            Err(_) => return storage_unavailable(),
        },
        _ => None,
    };
    if let Some(job) = &source_job {
        let Some(upstream_id) = job.upstream_id().filter(|_| job.state == "submitted") else {
            return fail(409, "Source video job has no confirmed submission");
        };
        // Local job ids are stable for idempotency, but xAI expects its own.
        if json_body && source_video_id.as_deref() == Some(job.id.as_str()) {
            forward = match with_video_id(&forward, upstream_id) {
                Some(forward) => forward,
                None => return fail(400, INVALID_BODY),
            };
        }
    }
    let requested_connection = match header_text(&headers, "x-connection-id") {
        Ok(None) => None,
        Ok(Some(id)) if id.is_empty() => None,
        Ok(Some(id)) if valid_job_id(&id) => Some(id),
        _ => return fail(400, "Invalid x-connection-id"),
    };
    if let (Some(job), Some(requested)) = (&source_job, &requested_connection) {
        if *requested != job.connection_id {
            return fail(409, "Source video belongs to a different connection");
        }
    }
    let pinned = source_job
        .as_ref()
        .map(|job| job.connection_id.clone())
        .or(requested_connection);
    let request_hash = request_hash(action, &content_type, &forward);
    let idempotency_hash = idempotency_key
        .as_deref()
        .map(|key| sha256_hex(key.as_bytes()));
    if let Some(idempotency_hash) = &idempotency_hash {
        match control
            .video_job_by_idempotency(&owner, idempotency_hash)
            .await
        {
            Ok(Some(prior)) => return prior_answer(&prior, &request_hash),
            Ok(None) => {}
            Err(_) => return storage_unavailable(),
        }
    }
    // Legacy getProviderCredentials: an account another owner leases
    // (session leases) takes no video work.
    let leased = match control.leased_connections().await {
        Ok(leased) => leased,
        Err(_) => return storage_unavailable(),
    };
    let mut targets = xai_targets(&control, policy, XAI_MODEL).await;
    targets.retain(|target| {
        target
            .provider_id
            .as_deref()
            .is_none_or(|id| !leased.contains(id))
    });
    let target = match &pinned {
        Some(pinned) => targets
            .iter()
            .find(|target| target.provider_id.as_deref() == Some(pinned.as_str())),
        None => targets.first(),
    };
    let Some(target) = target else {
        return fail(
            503,
            if targets.is_empty() {
                "No available xAI video connection"
            } else {
                "Pinned xAI video connection is unavailable"
            },
        );
    };
    let Some(connection_id) = target.provider_id.as_deref().map(str::to_owned) else {
        return fail(503, "No available xAI video connection");
    };
    let Some(url) = videos_url(target, action.as_str()) else {
        return fail(503, "xAI video provider is unavailable");
    };
    let job = match control
        .reserve_video_job(&NewJob {
            owner_hash: &owner,
            idempotency_hash: idempotency_hash.as_deref(),
            request_hash: &request_hash,
            action,
            connection_id: &connection_id,
        })
        .await
    {
        Ok(Reservation::Created(job)) => job,
        Ok(Reservation::Existing(job)) => return prior_answer(&job, &request_hash),
        Ok(Reservation::Conflict) => return fail(409, IDEMPOTENCY_CONFLICT),
        Err(_) => return storage_unavailable(),
    };
    let mut submission = target
        .client
        .post(url)
        .header(header::AUTHORIZATION, target.provider_key.clone())
        .header(header::CONTENT_TYPE, content_type.as_str())
        .timeout(CREATE_TIMEOUT)
        .body(forward);
    if let Some(key) = &idempotency_key {
        submission = submission.header("Idempotency-Key", key.as_str());
    }
    let upstream = match submission.send().await {
        Ok(upstream) => upstream,
        Err(_) => {
            let _ = control.transition_video_job(&job.id, "uncertain").await;
            return uncertain(&job.id);
        }
    };
    let status = upstream.status();
    if !status.is_success() {
        let server = status.is_server_error();
        let _ = control
            .transition_video_job(&job.id, if server { "uncertain" } else { "failed" })
            .await;
        return fail(
            if server { 502 } else { status.as_u16() },
            "xAI video submission failed",
        );
    }
    let upstream_id = read_bounded(upstream)
        .await
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|answer| {
            answer
                .get("request_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|id| !id.is_empty() && utf16_len(id) <= 512);
    let Some(upstream_id) = upstream_id else {
        let _ = control.transition_video_job(&job.id, "uncertain").await;
        return fail(
            502,
            "xAI accepted the video request without a usable job ID",
        );
    };
    if control
        .mark_video_job_submitted(&job.id, &upstream_id)
        .await
        != Ok(true)
    {
        return fail(503, "Video job state could not be committed");
    }
    accepted(&VideoJob {
        state: "submitted".to_owned(),
        upstream_request_id: Some(upstream_id),
        ..job
    })
}

/// `GET /v1/videos/{id}` (legacy `getXaiAsyncVideo`): only the account bound
/// at creation is polled, never another.
pub async fn poll(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, policies) = match client_policies(&state).await {
        Ok(found) => found,
        Err(reason) => return policies_unavailable(reason),
    };
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let Some(policy) = clients.authenticate(&headers, ProviderProtocol::OpenAi) else {
        return crate::error(StatusCode::UNAUTHORIZED, "Invalid API key");
    };
    if !valid_job_id(&id) {
        return fail(400, "Invalid video request ID");
    }
    if let Some(refusal) = admit(&control, policy, None).await {
        return refusal;
    }
    let job = match control.owned_video_job(&id, &owner_hash(&headers)).await {
        Ok(Some(job)) => job,
        Ok(None) => return fail(404, "Video job not found"),
        Err(_) => return storage_unavailable(),
    };
    match job.state.as_str() {
        "reserved" | "uncertain" => return accepted(&job),
        "failed" => return fail(502, "Video submission was rejected"),
        _ => {}
    }
    let Some(upstream_id) = job.upstream_id().filter(|_| job.provider == XAI) else {
        return fail(503, "Video job cannot be polled");
    };
    let targets = xai_targets(&control, policy, XAI_MODEL).await;
    let Some(target) = targets
        .iter()
        .find(|target| target.provider_id.as_deref() == Some(job.connection_id.as_str()))
    else {
        return fail(503, "Creating video connection is unavailable");
    };
    // Legacy isConnectionUnavailableToAuxiliaryActivity: a leased account
    // is not polled.
    match control.leased_connections().await {
        Ok(leased) if leased.contains(&job.connection_id) => {
            return fail(409, "xAI video connection is leased");
        }
        Ok(_) => {}
        Err(_) => return storage_unavailable(),
    }
    let Some(url) = videos_url(target, &encoded(upstream_id)) else {
        return fail(503, "Video provider is unavailable");
    };
    let answer = target
        .client
        .get(url)
        .header(header::AUTHORIZATION, target.provider_key.clone())
        .header(header::ACCEPT, "application/json")
        .timeout(POLL_TIMEOUT)
        .send()
        .await;
    let answer = match answer {
        Ok(answer) if answer.status().is_success() => answer,
        _ => return fail(502, "xAI video status is temporarily unavailable"),
    };
    let data = read_bounded(answer)
        .await
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let Some(Value::Object(data)) = data else {
        return fail(502, "Invalid xAI video status response");
    };
    Json(status_view(&job.id, upstream_id, &data)).into_response()
}

/// The synchronous route's body (`v1ImageGenerationSchema`): the trimmed
/// model, the trimmed prompt when present, and the other fields as sent.
struct SyncInput {
    model: String,
    prompt: Option<String>,
    body: Map<String, Value>,
}

fn sync_input(body: &Value) -> Option<SyncInput> {
    let object = body.as_object()?;
    let model = crate::audio_speech::model_id(object.get("model"))?.to_owned();
    let prompt = match object.get("prompt") {
        None => None,
        Some(Value::String(prompt)) => {
            let prompt = crate::audio_speech::js_trim(prompt);
            if prompt.is_empty() {
                return None;
            }
            Some(prompt.to_owned())
        }
        Some(_) => return None,
    };
    Some(SyncInput {
        model,
        prompt,
        body: object.clone(),
    })
}

/// Legacy `hasUnsafeModelIdSyntax`.
fn unsafe_model_id(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    model.contains(['?', '#', '\\'])
        || ["%2e", "%2f", "%5c", "%23", "%3f", "%00"]
            .iter()
            .any(|escape| lower.contains(escape))
        || model
            .split('/')
            .any(|segment| segment == "." || segment == "..")
}

/// Legacy `parseVideoModel`: a registry prefix (id or alias) names the
/// provider; of the bare names only xAI's model is known natively.
fn parse_video_model(model: &str) -> Option<(&'static str, &str)> {
    if unsafe_model_id(model) {
        return None;
    }
    for (id, alias) in REGISTRY {
        for prefix in std::iter::once(id).chain(alias) {
            if let Some(rest) = model
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix('/'))
            {
                return Some((id, rest));
            }
        }
    }
    (model == XAI_MODEL).then_some((XAI, model))
}

/// JavaScript `String(value)` for the values a provider answer carries.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number
            .as_f64()
            .map_or_else(|| number.to_string(), js_number_json),
        Value::Bool(value) => value.to_string(),
        Value::Null => "null".to_owned(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => js_string(item),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// JavaScript `Number(value)` for the request fields the handler reads.
fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Object(_)) => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(value)) => f64::from(u8::from(*value)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => js_text_number(text),
        Some(Value::Array(items)) if items.is_empty() => 0.0,
        Some(Value::Array(_)) => f64::NAN,
    }
}

fn js_text_number(text: &str) -> f64 {
    let text = crate::audio_speech::js_trim(text);
    match text {
        "" => 0.0,
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ => {
            let radix = match text.get(..2) {
                Some("0x" | "0X") => Some(16),
                Some("0o" | "0O") => Some(8),
                Some("0b" | "0B") => Some(2),
                _ => None,
            };
            if let Some(radix) = radix {
                return u64::from_str_radix(&text[2..], radix)
                    .map_or(f64::NAN, |value| value as f64);
            }
            if text.bytes().all(|byte| {
                byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E')
            }) {
                text.parse::<f64>().unwrap_or(f64::NAN)
            } else {
                f64::NAN
            }
        }
    }
}

/// JavaScript truthiness.
fn truthy(value: &Value) -> bool {
    crate::audio_speech::truthy(value)
}

/// Legacy `buildXaiVideoPayload`.
fn xai_payload(model: &str, prompt: &str, body: &Map<String, Value>) -> String {
    let mut fields = vec![
        format!("\"model\":{}", Value::from(model)),
        format!("\"prompt\":{}", Value::from(prompt)),
    ];
    if let Some(Value::String(image)) = body.get("image") {
        fields.push(format!("\"image\":{}", Value::from(image.as_str())));
    }
    if let Some(duration) = body.get("duration").filter(|value| !value.is_null()) {
        fields.push(format!(
            "\"duration\":{}",
            js_number_json(js_number(Some(duration)))
        ));
    }
    for key in ["aspect_ratio", "resolution"] {
        if let Some(Value::String(text)) = body.get(key) {
            fields.push(format!("\"{key}\":{}", Value::from(text.as_str())));
        }
    }
    format!("{{{}}}", fields.join(","))
}

/// `Number(x) > 0 ? Number(x) : fallback`.
fn positive_or(value: Option<&Value>, fallback: f64) -> f64 {
    let number = js_number(value);
    if number > 0.0 {
        number
    } else {
        fallback
    }
}

fn duration_ms(milliseconds: f64) -> Duration {
    Duration::try_from_secs_f64(milliseconds / 1000.0).unwrap_or(Duration::from_secs(86_400))
}

/// Legacy `handleXaiVideoGeneration`: create the job, poll it until a final
/// status or the deadline, and answer the video URL or the status and
/// message of the failure.
async fn xai_generate(
    target: &crate::ModelTarget,
    model: &str,
    input: &SyncInput,
) -> Result<Value, (u16, String)> {
    let started = Instant::now();
    let deadline = started.checked_add(duration_ms(positive_or(
        input.body.get("timeout_ms"),
        SYNC_TIMEOUT_MS,
    )));
    let interval = duration_ms(positive_or(
        input.body.get("poll_interval_ms"),
        SYNC_POLL_INTERVAL_MS,
    ));
    let Some(create_url) = videos_url(target, "generations") else {
        return Err((502, SYNC_FALLBACK.to_owned()));
    };
    let payload = xai_payload(
        model,
        input.prompt.as_deref().unwrap_or_default(),
        &input.body,
    );
    let created = target
        .client
        .post(create_url)
        .header(header::AUTHORIZATION, target.provider_key.clone())
        .header(header::CONTENT_TYPE, "application/json")
        .timeout(CREATE_TIMEOUT)
        .body(payload)
        .send()
        .await
        .map_err(|_| (502, FETCH_FAILED.to_owned()))?;
    let created = read_json(created).await;
    let Some(request_id) = created
        .get("request_id")
        .filter(|id| truthy(id))
        .map(js_string)
    else {
        let message = created
            .get("error")
            .and_then(|error| error.get("message"))
            .filter(|message| truthy(message))
            .or_else(|| created.get("message").filter(|message| truthy(message)))
            .map_or_else(
                || "xAI video generation did not return request_id".to_owned(),
                js_string,
            );
        return Err((502, message));
    };
    let mut last_status = "pending".to_owned();
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        tokio::time::sleep(interval).await;
        let Some(status_url) = videos_url(target, &encoded(&request_id)) else {
            return Err((502, SYNC_FALLBACK.to_owned()));
        };
        let polled = target
            .client
            .get(status_url)
            .header(header::AUTHORIZATION, target.provider_key.clone())
            .timeout(POLL_TIMEOUT)
            .send()
            .await
            .map_err(|_| (502, FETCH_FAILED.to_owned()))?;
        let data = read_json(polled).await;
        let status = data.get("status").filter(|status| truthy(status));
        last_status = status.map_or_else(|| "pending".to_owned(), js_string);
        match status.and_then(Value::as_str) {
            Some("done") => {
                return data
                    .pointer("/video/url")
                    .filter(|url| truthy(url))
                    .cloned()
                    .ok_or_else(|| (502, "xAI video job done but no video.url".to_owned()))
            }
            Some("failed") => {
                return Err((
                    502,
                    data.get("error")
                        .filter(|error| truthy(error))
                        .map_or_else(|| "xAI video job failed".to_owned(), js_string),
                ))
            }
            _ => {}
        }
    }
    Err((
        504,
        format!("xAI video job {request_id} timed out (status: {last_status})"),
    ))
}

/// A reserved video attempt under native usage accounting.
struct UnitAttempt {
    identity: crate::policy::ClientIdentity,
    attribution: crate::native_usage::UsageAttribution,
    event_id: String,
    price: Option<crate::native_usage::UnitPrice>,
}

/// Reserve a native video attempt for keys that record usage; product
/// accounting has no video price and refuses like the other media.
async fn begin_usage(
    state: &ProxyState,
    control: &ControlPlane,
    policy: &ClientPolicy,
    headers: &HeaderMap,
    body: &Value,
    model: &str,
) -> Result<Option<UnitAttempt>, Box<Response>> {
    if state
        .product_connection
        .as_ref()
        .is_some_and(|connection| connection.usage_accounting_enabled())
    {
        return Err(Box::new(crate::error(
            StatusCode::BAD_REQUEST,
            "Usage accounting requires a supported protocol with verifiable terminal usage, all on the default tier",
        )));
    }
    let Some(identity) = policy
        .identity()
        .filter(|identity| {
            identity.usage_quota.is_some()
                || state.native_usage_reporting
                || policy.spend_limits().enabled()
        })
        .cloned()
    else {
        return Ok(None);
    };
    let attribution = crate::usage_attribution(headers, body).map_err(|()| {
        Box::new(crate::error(
            StatusCode::BAD_REQUEST,
            "Invalid usage attribution",
        ))
    })?;
    match control
        .begin_native_unit_usage(
            &identity,
            (XAI, model),
            crate::native_usage::UsageKind::Video,
            false,
            &attribution,
        )
        .await
    {
        Ok((event_id, price)) => Ok(Some(UnitAttempt {
            identity,
            attribution,
            event_id,
            price,
        })),
        Err("native usage quota exceeded") => Err(Box::new(crate::error(
            StatusCode::TOO_MANY_REQUESTS,
            "Client token or spend quota exceeded",
        ))),
        Err(_) => Err(Box::new(crate::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Native media usage reservation unavailable",
        ))),
    }
}

/// The video seconds a generation is charged for: `Number(body.duration) || 0`,
/// rounded up to whole seconds.
fn charged_seconds(body: &Map<String, Value>) -> u64 {
    let seconds = js_number(body.get("duration"));
    if seconds.is_finite() && seconds > 0.0 {
        seconds.ceil() as u64
    } else {
        0
    }
}

/// The synchronous `POST /v1/videos/generations` (legacy `postHandler`
/// without `Prefer: respond-async`) for xAI.
async fn generate(state: ProxyState, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    // A batch line runs as the key that created the batch.
    let batch_owner = parts
        .extensions
        .get::<super::batches_api::BatchPrincipal>()
        .map(|principal| principal.0.clone());
    let headers = parts.headers;
    let (control, policies) = match client_policies(&state).await {
        Ok(found) => found,
        Err(reason) => return policies_unavailable(reason),
    };
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let authenticated = match &batch_owner {
        Some(owner) => clients.by_owner(owner),
        None => clients.authenticate(&headers, ProviderProtocol::OpenAi),
    };
    let Some(policy) = authenticated else {
        return crate::error(StatusCode::UNAUTHORIZED, "Invalid API key");
    };
    let limit = crate::body_limits::request_body_limit(
        "/v1/videos/generations",
        control.max_body_size_bytes().await,
    );
    let Ok(bytes) = to_bytes(body, limit).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    if let Some(blocked) = injection_guard(&state, &bytes).await {
        return blocked;
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return fail(400, "Invalid JSON body");
    };
    drop(bytes);
    let Some(input) = sync_input(&parsed) else {
        return fail(400, "Invalid request");
    };
    if let Some(refusal) = admit(&control, policy, Some(&input.model)).await {
        return refusal;
    }
    let Some((provider, routed)) = parse_video_model(&input.model) else {
        return fail(
            400,
            &format!(
                "Invalid video model: {}. Use format: provider/model",
                input.model
            ),
        );
    };
    if provider != XAI {
        return fail(
            400,
            &format!("Video provider {provider} is not served by the native router"),
        );
    }
    let routed = routed.to_owned();
    if input.prompt.is_none() {
        return fail(400, "Prompt is required");
    }
    // Legacy getProviderCredentials skips accounts other owners lease.
    let leased = match control.leased_connections().await {
        Ok(leased) => leased,
        Err(_) => return storage_unavailable(),
    };
    let targets = xai_targets(&control, policy, &routed).await;
    let Some(target) = targets.iter().find(|target| {
        target
            .provider_id
            .as_deref()
            .is_none_or(|id| !leased.contains(id))
    }) else {
        return fail(400, "No credentials for video provider: xai");
    };
    let usage = match begin_usage(&state, &control, policy, &headers, &parsed, &routed).await {
        Ok(usage) => usage,
        Err(refusal) => return *refusal,
    };
    let video_url = match xai_generate(target, &routed, &input).await {
        Ok(url) => url,
        Err((status, message)) => {
            return (
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                Json(crate::upstream_error_payload::from_text(
                    &message,
                    SYNC_FALLBACK,
                )),
            )
                .into_response()
        }
    };
    if let Some(attempt) = usage {
        let recorded = control
            .record_native_unit_usage(
                &attempt.event_id,
                &attempt.identity,
                NativeUnitUsageRecord {
                    kind: crate::native_usage::UsageKind::Video,
                    provider: XAI,
                    model: &routed,
                    units: charged_seconds(&input.body),
                    price: attempt.price.as_ref(),
                    attribution: &attempt.attribution,
                },
            )
            .await;
        if recorded.is_err() {
            return crate::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Usage accounting unavailable",
            );
        }
    }
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    Json(json!({
        "created": created,
        "data": [{ "url": video_url, "format": "mp4" }],
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("video_generation_oracle.json")).unwrap()
    }

    #[test]
    fn async_bodies_validate_and_forward_like_the_legacy_route() {
        for case in oracle()["async"].as_array().unwrap() {
            let raw = case["raw"].as_str().unwrap();
            let parsed: Value = serde_json::from_str(raw).unwrap();
            let valid = valid_create_body(&parsed);
            assert_eq!(valid, case["valid"].as_bool().unwrap(), "{raw}");
            if !valid {
                continue;
            }
            let forward = if parsed.get("model").and_then(Value::as_str) == Some(XAI_MODEL) {
                raw.to_owned()
            } else {
                forward_body(raw).unwrap()
            };
            assert_eq!(forward, case["forward"].as_str().unwrap(), "{raw}");
            assert_eq!(
                parsed.get("video_id").cloned().unwrap_or(Value::Null),
                case["video_id"],
                "{raw}"
            );
        }
    }

    #[test]
    fn sync_bodies_resolve_and_build_the_xai_payload_like_the_legacy_handler() {
        for case in oracle()["sync"].as_array().unwrap() {
            let body = &case["body"];
            let Some(input) = sync_input(body) else {
                assert_eq!(case["error"], "Invalid request", "{body}");
                continue;
            };
            assert_eq!(input.model, case["model"].as_str().unwrap(), "{body}");
            match case["provider"].as_str() {
                None => assert_eq!(parse_video_model(&input.model), None, "{body}"),
                Some(provider) => {
                    let (resolved, routed) = parse_video_model(&input.model).unwrap();
                    assert_eq!(resolved, provider, "{body}");
                    assert_eq!(routed, case["routed"].as_str().unwrap(), "{body}");
                    if provider == XAI {
                        assert_eq!(
                            xai_payload(
                                routed,
                                input.prompt.as_deref().unwrap_or_default(),
                                &input.body
                            ),
                            case["payload"].as_str().unwrap(),
                            "{body}"
                        );
                    }
                }
            }
        }
        let registry: Vec<(String, Option<String>)> =
            serde_json::from_value(oracle()["registry"].clone()).unwrap();
        let native: Vec<(String, Option<String>)> = REGISTRY
            .iter()
            .map(|(id, alias)| ((*id).to_owned(), alias.map(str::to_owned)))
            .collect();
        assert_eq!(native, registry);
    }

    #[test]
    fn job_helpers_follow_the_legacy_shapes() {
        assert!(is_json("application/json"));
        assert!(is_json("Application/JSON; charset=utf-8"));
        assert!(!is_json("application/json ; charset=utf-8"));
        assert!(!is_json("application/jsonx"));
        assert!(is_multipart("multipart/form-data; boundary=abc"));
        assert!(is_multipart("multipart/form-data;boundary=abc"));
        assert!(!is_multipart("multipart/form-data; boundary="));
        assert!(!is_multipart("multipart/form-data; xboundary=abc"));
        assert!(!is_multipart("multipart/form-data"));
        assert!(valid_job_id("job_1-A"));
        assert!(!valid_job_id(""));
        assert!(!valid_job_id("a/b"));
        assert!(!valid_job_id(&"a".repeat(513)));
        let mut headers = HeaderMap::new();
        headers.insert(
            "prefer",
            HeaderValue::from_static("return=minimal, respond-async"),
        );
        assert!(prefers_async(&headers));
        headers.insert("prefer", HeaderValue::from_static("respond-asyncx"));
        assert!(!prefers_async(&headers));
        assert_eq!(
            with_video_id(br#"{"prompt":"x","video_id":"local","n":1}"#, "xai-9").unwrap(),
            br#"{"prompt":"x","video_id":"xai-9","n":1}"#.to_vec()
        );
        assert_eq!(
            forward_body(r#"{"a":1,"a":2,"prompt":"p","n":5.0,"m":[1.5,-0.0,null]}"#).unwrap(),
            r#"{"prompt":"p","a":2,"n":5,"m":[1.5,0,null],"model":"grok-imagine-video"}"#
        );
        let hash = request_hash(Action::Edits, "application/json", b"{}");
        assert_eq!(hash.len(), 64);
        assert_ne!(
            hash,
            request_hash(Action::Extensions, "application/json", b"{}")
        );
        let mut data = Map::new();
        data.insert("status".to_owned(), json!("done"));
        data.insert("progress".to_owned(), json!(100));
        data.insert(
            "video".to_owned(),
            json!({"url": "https://cdn.example/v.mp4"}),
        );
        assert_eq!(
            status_view("job-1", "req-1", &data),
            json!({"request_id":"req-1","job_id":"job-1","status":"done","progress":100,"video":{"url":"https://cdn.example/v.mp4"}})
        );
        data.insert("video".to_owned(), json!({"url": "javascript:alert(1)"}));
        data.insert("progress".to_owned(), json!("50"));
        assert_eq!(
            status_view("job-1", "req-1", &data),
            json!({"request_id":"req-1","job_id":"job-1","status":"done"})
        );
        data.insert("status".to_owned(), json!("failed"));
        assert_eq!(
            status_view("job-1", "req-1", &data)["error"],
            "Video generation failed"
        );
        data.insert("status".to_owned(), json!("queued"));
        assert_eq!(status_view("job-1", "req-1", &data)["status"], "pending");
        assert_eq!(js_text_number(" 7 "), 7.0);
        assert_eq!(js_text_number("0x10"), 16.0);
        assert!(js_text_number("inf").is_nan());
        assert_eq!(js_string(&json!({"a":1})), "[object Object]");
        assert_eq!(js_string(&json!([1, null, "x"])), "1,,x");
        let mut body = Map::new();
        body.insert("duration".to_owned(), json!("5.2"));
        assert_eq!(charged_seconds(&body), 6);
        body.insert("duration".to_owned(), json!("abc"));
        assert_eq!(charged_seconds(&body), 0);
        assert!(unsafe_model_id("xai/../x"));
        assert!(unsafe_model_id("xai/a%2Fb"));
        assert!(!unsafe_model_id("xai/grok-imagine-video"));
        assert_eq!(
            parse_video_model("flow/veo-3"),
            Some(("googleflow", "veo-3"))
        );
    }
}
