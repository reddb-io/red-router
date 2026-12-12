//! Video generation for Vertex Veo, xAI, Novita, Runway and the media-only accounts
//! (legacy `/v1/videos/*` routes; see `video_media.rs` for the latter).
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

#[path = "image_edit_custom.rs"]
mod custom_edit;
#[path = "jina_foundation.rs"]
mod jina_foundation;
#[path = "video_media.rs"]
pub(crate) mod media;
#[path = "video_registry.rs"]
mod video_registry;
use video_registry::parse_video_model;
#[path = "ocr.rs"]
mod ocr;
#[path = "image_upscale.rs"]
mod upscale;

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
const VERTEX: &str = "vertex";
/// Vertex entries in the legacy videoRegistry.ts bare-model index.
const VEO_MODELS: [&str; 3] = [
    "veo-3.0-generate-001",
    "veo-3.0-fast-generate-001",
    "veo-2.0-generate-001",
];
const XAI: &str = "xai";
const XAI_MODEL: &str = "grok-imagine-video";
const XAI_ROUTE: &str = "xai/grok-imagine-video";
const NOVITA: &str = "novita";
const RUNWAY: &str = "runwayml";
const RUNWAY_VERSION: &str = "2024-11-06";
/// Runway models that only animate a prompt image.
const RUNWAY_IMAGE_REQUIRED: [&str; 1] = ["gen4_turbo"];
const RUNWAY_FAILED: [&str; 5] = ["FAILED", "CANCELED", "CANCELLED", "ABORTED", "DELETED"];
/// The most video bytes a Runway output download may hold.
const MAX_VIDEO_DOWNLOAD: usize = 256 * 1024 * 1024;
/// The local no-auth engine of the legacy registry (`authType: "none"`) that
/// is not served: Veo AI Free drives a web session through its executor.
/// ComfyUI and SD WebUI run at their account's operator-configured base.
const LOCAL_ENGINES: [&str; 1] = ["veoaifree-web"];
/// The legacy registry's `unsupportedReason` of Google Flow, whose handler
/// fails fast once the Antigravity credential is found.
const GOOGLE_FLOW_UNSUPPORTED: &str = "Google Flow video generation requires a browser-session transport (Flow/Cloud Code session with reCAPTCHA) and is not supported over the stored OAuth bearer. Generate video via labs.google/flow directly for now.";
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
    admit_category(control, policy, model, VIDEO_CATEGORY).await
}

/// Legacy `enforceApiKeyPolicy` on a media generation route of the category.
async fn admit_category(
    control: &ControlPlane,
    policy: &ClientPolicy,
    model: Option<&str>,
    category: &str,
) -> Option<Response> {
    if !policy.endpoint_allowed(category) {
        return Some(fail(
            403,
            &format!("Endpoint category \"{category}\" is not allowed for this API key"),
        ));
    }
    admit_model(control, policy, model).await
}

/// Legacy `enforceApiKeyPolicy` on a route outside every endpoint category:
/// the requested model, the key's spend windows and its rate limit.
async fn admit_model(
    control: &ControlPlane,
    policy: &ClientPolicy,
    model: Option<&str>,
) -> Option<Response> {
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

/// The key's accounts in provider-strategy order, restricted to this tenant,
/// the key's connection grants and the requested model.
async fn routed_targets(
    control: &ControlPlane,
    policy: &ClientPolicy,
    provider: &str,
    model: &str,
) -> Vec<crate::ModelTarget> {
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let route = format!("{provider}/{model}");
    control
        .direct_provider_targets(tenant, &route, ProviderProtocol::OpenAi, policy)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// The asynchronous xAI and OCR paths present bearer tokens only.
async fn video_targets(
    control: &ControlPlane,
    policy: &ClientPolicy,
    provider: &str,
    model: &str,
) -> Vec<crate::ModelTarget> {
    routed_targets(control, policy, provider, model)
        .await
        .into_iter()
        .filter(|target| target.auth_scheme == ProviderAuthScheme::Bearer)
        .collect()
}

/// The connection and model lockouts are shared with chat. Only active
/// cooldowns contribute a reset time, never terminal or ungranted accounts.
async fn media_available(
    availability: &crate::availability::ProviderAvailability,
    model: &str,
    earliest: &mut Option<u64>,
) -> Result<bool, &'static str> {
    use crate::availability::AvailabilityDecision;
    match availability.try_acquire(model).await? {
        AvailabilityDecision::Permit(_) => Ok(true),
        AvailabilityDecision::Blocked {
            retry_after_ms,
            terminal_status,
            ..
        } => {
            if terminal_status.is_none() {
                let until = u64::try_from(unix_time_ms()?)
                    .unwrap_or_default()
                    .saturating_add(retry_after_ms);
                *earliest = Some(earliest.map_or(until, |time| time.min(until)));
            }
            Ok(false)
        }
    }
}

fn media_unavailable(reason: &'static str) -> Box<Response> {
    Box::new(crate::error(StatusCode::SERVICE_UNAVAILABLE, reason))
}

/// Synchronous media on a chat account. Use the native provider to select
/// connections and the caller's spelling in the HTTP error.
async fn routed_media_target(
    control: &ControlPlane,
    policy: &ClientPolicy,
    provider: &str,
    model: &str,
    named: &str,
) -> Result<Option<crate::ModelTarget>, Box<Response>> {
    let leased = control
        .leased_connections()
        .await
        .map_err(media_unavailable)?;
    let targets = routed_targets(control, policy, provider, model).await;
    let now = unix_time_ms().map_err(media_unavailable)?;
    let mut earliest: Option<u64> = None;
    for target in targets {
        if target
            .provider_id
            .as_deref()
            .is_some_and(|id| leased.contains(id))
            || (target.credential_expires_at_unix > 0
                && now / 1_000 >= target.credential_expires_at_unix)
            || !(target.auth_scheme == ProviderAuthScheme::Bearer
                || (provider == VERTEX && target.auth_scheme == ProviderAuthScheme::QueryKey))
        {
            continue;
        }
        if let Some(availability) = &target.availability {
            if !media_available(availability, &target.model, &mut earliest)
                .await
                .map_err(media_unavailable)?
            {
                continue;
            }
        }
        return Ok(Some(target));
    }
    if let Some(until) = earliest {
        return Err(Box::new(crate::control_plane::web_fetch::rate_limited(
            named, until,
        )));
    }
    Ok(None)
}

/// `POST /v1/videos/generations`: the job flow with `Prefer: respond-async`,
/// otherwise the synchronous generation.
pub async fn generations(State(state): State<ProxyState>, request: Request) -> Response {
    if prefers_async(request.headers()) {
        return create_job(state, request, Action::Generations).await;
    }
    generate(state, request).await
}

/// `POST /v1/music/generations` (see `music_media.rs`).
pub async fn music_generations(State(state): State<ProxyState>, request: Request) -> Response {
    media::music::generate(state, request).await
}

/// Whether a `/v1/images/edits` model is a fal edit model (see
/// `image_edit_fal.rs`).
pub(crate) fn fal_edit_model(model: &str) -> bool {
    upscale::fal_edit::edit_model(model).is_some()
}

/// A `/v1/images/edits` request for a fal edit model, its body checked.
pub(crate) async fn fal_image_edit(
    state: ProxyState,
    headers: HeaderMap,
    input: crate::image_edit::EditInput,
) -> Response {
    upscale::fal_edit::edit(state, headers, input).await
}

/// A `/v1/images/edits` request, its body checked, for a model of a custom
/// provider node (see `image_edit_custom.rs`); `None` when the model names
/// no node of the caller's organization.
pub(crate) async fn custom_image_edit(
    state: &ProxyState,
    headers: &HeaderMap,
    input: &crate::image_edit::EditInput,
) -> Option<Response> {
    custom_edit::edit(state, headers, input).await
}

/// `POST /v1/ocr` (see `ocr.rs`).
pub async fn ocr_documents(State(state): State<ProxyState>, request: Request) -> Response {
    ocr::ocr(state, request).await
}

/// `POST /v1/images/upscale` (see `image_upscale.rs`).
pub async fn images_upscale(State(state): State<ProxyState>, request: Request) -> Response {
    upscale::upscale(state, request).await
}

/// `POST /v1/classify` (see `jina_foundation.rs`).
pub async fn classify(State(state): State<ProxyState>, request: Request) -> Response {
    jina_foundation::classify(state, request).await
}

/// `POST /v1/segment` (see `jina_foundation.rs`).
pub async fn segment(State(state): State<ProxyState>, request: Request) -> Response {
    jina_foundation::segment(state, request).await
}

/// Legacy `OPTIONS` of `/v1/classify` and `/v1/segment`.
pub async fn jina_options() -> Response {
    jina_foundation::options()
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
    let mut targets = video_targets(&control, policy, XAI, XAI_MODEL).await;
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
    let targets = video_targets(&control, policy, XAI, XAI_MODEL).await;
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

/// Legacy `isVideoPromptOptional`: the image-to-video models that need no
/// prompt.
fn prompt_optional(provider: &str, model: &str) -> bool {
    (model == "happyhorse-1.1-i2v"
        && matches!(
            provider,
            "alibaba" | "bailian-coding-plan" | "qwen-cloud-token-plan" | "qwen-cloud"
        ))
        || (provider == "qwen-cloud" && model == "wan2.7-i2v")
        || (provider == "alibaba" && matches!(model, "wan2.7-i2v-2026-04-25" | "wan2.6-i2v-flash"))
}

/// Legacy `resolveVideoCredentialProvider`: Google Flow presents the
/// Antigravity credential.
fn credential_provider(provider: &str) -> &str {
    if provider == "googleflow" {
        "antigravity"
    } else {
        provider
    }
}

/// The registry formats `handleVideoGeneration` has no branch for, which
/// answer `Unsupported video format` once the credentials are found.
fn unsupported_format(provider: &str) -> Option<&'static str> {
    match provider {
        "pollinations" => Some("pollinations-video"),
        "minimax" => Some("minimax-video"),
        "together" => Some("together-video"),
        "replicate" => Some("replicate-video"),
        _ => None,
    }
}

/// The JSON number of a matched run of decimal digits.
fn digits_number(digits: &str) -> f64 {
    digits.parse::<f64>().unwrap_or(f64::NAN)
}

/// The `/^(\d+)\s*[x*]\s*(\d+)/` dimensions of a Novita `size`.
fn novita_size(size: &str) -> Option<(f64, f64)> {
    let js_space = |c: char| c.is_whitespace() || c == '\u{feff}';
    let width_len = size.bytes().take_while(u8::is_ascii_digit).count();
    if width_len == 0 {
        return None;
    }
    let rest = size[width_len..].trim_start_matches(js_space);
    let rest = rest
        .strip_prefix('x')
        .or_else(|| rest.strip_prefix('*'))?
        .trim_start_matches(js_space);
    let height_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if height_len == 0 {
        return None;
    }
    Some((
        digits_number(&size[..width_len]),
        digits_number(&rest[..height_len]),
    ))
}

/// Legacy `normalizeNovitaVideoParams` + `buildNovitaSubmitBody`.
fn novita_payload(prompt: &str, body: &Map<String, Value>) -> String {
    let mut fields = vec![format!("\"prompt\":{}", Value::from(prompt))];
    if let Some(negative) = body
        .get("negative_prompt")
        .and_then(Value::as_str)
        .filter(|negative| !negative.is_empty())
    {
        fields.push(format!("\"negative_prompt\":{}", Value::from(negative)));
    }
    if let Some(duration) = body
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|duration| duration.is_finite() && *duration > 0.0)
    {
        fields.push(format!("\"duration\":{}", js_number_json(duration)));
    }
    if let Some((width, height)) = body
        .get("size")
        .and_then(Value::as_str)
        .and_then(novita_size)
    {
        fields.push(format!("\"width\":{}", js_number_json(width)));
        fields.push(format!("\"height\":{}", js_number_json(height)));
    }
    format!("{{{}}}", fields.join(","))
}

/// Legacy `parseNovitaTaskId`.
fn novita_task_id(answer: &Value) -> Option<&str> {
    answer
        .get("task_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// A Novita task-result answer (legacy `parseNovitaTaskResult`).
#[derive(Debug, PartialEq)]
enum NovitaTask {
    /// Still queued or processing, with its status.
    Pending(String),
    /// Finished with the video URL.
    Video(String),
    /// Finished without a video, with the reason.
    Failed(String),
}

fn novita_task(answer: &Value) -> NovitaTask {
    let task = answer.get("task").filter(|task| task.is_object());
    let status = task
        .and_then(|task| task.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");
    if matches!(status, "TASK_STATUS_FAILED" | "FAILED" | "UNKNOWN_ERROR") {
        let reason = task
            .and_then(|task| task.get("reason"))
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty());
        return NovitaTask::Failed(
            reason.map_or_else(|| format!("Novita video task {status}"), str::to_owned),
        );
    }
    if !matches!(status, "TASK_STATUS_SUCCEED" | "SUCCEED" | "SUCCEEDED") {
        return NovitaTask::Pending(status.to_owned());
    }
    match answer
        .get("videos")
        .and_then(Value::as_array)
        .and_then(|videos| videos.first())
        .and_then(|video| video.get("video_url"))
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
    {
        Some(url) => NovitaTask::Video(url.to_owned()),
        None => NovitaTask::Failed("Novita task succeeded but returned no video_url".to_owned()),
    }
}

/// A Novita async API URL beside the account's endpoint
/// (`https://api.novita.ai/v3/async/...` for the stock account).
fn novita_url(target: &crate::ModelTarget, tail: &str, query: Option<&str>) -> reqwest::Url {
    let mut url = target.upstream.clone();
    url.set_path(&format!("/v3/async/{tail}"));
    url.set_query(query);
    url
}

/// Legacy `handleNovitaVideoGeneration`: submit the task to the model's
/// endpoint, poll the shared task-result endpoint until a final status or
/// the deadline, and answer the video URL or the status and message of the
/// failure.
async fn novita_generate(
    target: &crate::ModelTarget,
    model: &str,
    input: &SyncInput,
) -> Result<Value, (u16, String)> {
    let interval = duration_ms(positive_or(
        input.body.get("poll_interval_ms"),
        SYNC_POLL_INTERVAL_MS,
    ));
    let timeout = duration_ms(positive_or(input.body.get("timeout_ms"), SYNC_TIMEOUT_MS));
    let payload = novita_payload(input.prompt.as_deref().unwrap_or_default(), &input.body);
    let submitted = target
        .client
        .post(novita_url(target, model, None))
        .header(header::AUTHORIZATION, target.provider_key.clone())
        .header(header::CONTENT_TYPE, "application/json")
        .timeout(CREATE_TIMEOUT)
        .body(payload)
        .send()
        .await
        .map_err(|_| (502, FETCH_FAILED.to_owned()))?;
    let submit_status = submitted.status();
    let submitted = read_json(submitted).await;
    let Some(task_id) = novita_task_id(&submitted).map(str::to_owned) else {
        let message = submitted
            .get("message")
            .filter(|message| truthy(message))
            .map_or_else(|| "Novita did not return a task_id".to_owned(), js_string);
        let status = if submit_status.is_success() {
            502
        } else {
            submit_status.as_u16()
        };
        return Err((status, message));
    };
    let deadline = Instant::now().checked_add(timeout);
    let query = format!("task_id={}", encoded(&task_id));
    let mut last_status = "UNKNOWN".to_owned();
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        tokio::time::sleep(interval).await;
        let polled = target
            .client
            .get(novita_url(target, "task-result", Some(&query)))
            .header(header::AUTHORIZATION, target.provider_key.clone())
            .timeout(POLL_TIMEOUT)
            .send()
            .await
            .map_err(|_| (502, FETCH_FAILED.to_owned()))?;
        match novita_task(&read_json(polled).await) {
            NovitaTask::Pending(status) => last_status = status,
            NovitaTask::Video(url) => return Ok(Value::String(url)),
            NovitaTask::Failed(reason) => {
                return Err((
                    502,
                    crate::error_sanitization::sanitize_error_message(&reason),
                ))
            }
        }
    }
    Err((
        504,
        format!("Novita task {task_id} timed out (status: {last_status})"),
    ))
}

/// The credential a synchronous generation runs with.
enum Credential {
    /// A routed account of a provider that also serves chat.
    Target(Box<crate::ModelTarget>),
    /// A media-only account.
    Media(MediaAccount),
}

/// A media-only account: its API base, key and whether private hosts are
/// allowed for it.
struct MediaAccount {
    base_url: String,
    api_key: Zeroizing<String>,
    allow_private: bool,
}

/// Legacy `getProviderCredentialsWithQuotaPreflight` for a media account:
/// a usable account, every admitted account cooling down (the earliest
/// reset), or none.
enum MediaLookup {
    Ready(MediaAccount),
    RateLimited(u64),
    Missing,
}

impl ControlPlane {
    /// Native media providers use the same connection grants and lease
    /// exclusions as custom nodes. Missing credentials stay distinct from
    /// temporary unavailability until the route builds its own response.
    async fn media_account(
        &self,
        policy: &ClientPolicy,
        provider: &str,
        model: &str,
    ) -> Result<Option<MediaAccount>, Box<Response>> {
        let tenant = policy
            .identity()
            .map_or("red", |identity| identity.tenant_id.as_ref());
        let leased = self.leased_connections().await.map_err(media_unavailable)?;
        let native = if provider == "googleflow" {
            "agy"
        } else {
            provider
        };
        let lookup = self
            .media_account_for_model(tenant, native, model, |id| {
                policy.provider_allowed(Some(id)) && !leased.contains(id)
            })
            .await
            .map_err(media_unavailable)?;
        match lookup {
            MediaLookup::Ready(account) => Ok(Some(account)),
            MediaLookup::RateLimited(until) => Err(Box::new(
                crate::control_plane::web_fetch::rate_limited(provider, until),
            )),
            MediaLookup::Missing => Ok(None),
        }
    }

    /// The first usable account of a provider among those the filter admits,
    /// in pool order: an account with a terminal status is skipped, and one
    /// cooling down makes the provider rate limited when no other is free.
    async fn media_account_lookup(
        &self,
        tenant_id: &str,
        provider: &str,
        admitted: impl Fn(&str) -> bool,
    ) -> Result<MediaLookup, &'static str> {
        self.media_account_for_model(tenant_id, provider, "", admitted)
            .await
    }

    async fn media_account_for_model(
        &self,
        tenant_id: &str,
        provider: &str,
        model: &str,
        admitted: impl Fn(&str) -> bool,
    ) -> Result<MediaLookup, &'static str> {
        let accounts = {
            let snapshot = self.0.routes.read().await;
            let pools = match &*snapshot {
                RouteSnapshot::Legacy(pools) | RouteSnapshot::Current(_, pools) => pools,
                RouteSnapshot::Unavailable => return Err("provider route snapshot unavailable"),
            };
            pools
                .get(&(tenant_id.to_owned(), provider.to_owned()))
                .cloned()
                .unwrap_or_default()
        };
        let mut earliest: Option<u64> = None;
        for account in accounts
            .iter()
            .filter(|account| account.record.enabled && admitted(&account.record.id))
        {
            let availability = self.availability_for(&account.record.id).await;
            if !media_available(&availability, model, &mut earliest).await? {
                continue;
            }
            let api_key = decrypt_async(
                &account.record.credential_ciphertext,
                &account.record.id,
                self.0.encryption_key.as_str(),
            )
            .await?;
            return Ok(MediaLookup::Ready(MediaAccount {
                base_url: account.record.upstream_url.clone(),
                api_key,
                allow_private: self.0.allow_private,
            }));
        }
        Ok(earliest.map_or(MediaLookup::Missing, MediaLookup::RateLimited))
    }
}

/// Legacy `resolveRunwayPromptImage`.
fn runway_prompt_image(body: &Map<String, Value>) -> Option<Value> {
    let options = body.get("provider_options");
    let option = |key: &str| options.and_then(|options| options.get(key));
    let direct = [
        body.get("promptImage"),
        body.get("prompt_image"),
        body.get("image"),
        body.get("image_url"),
        body.get("imageUrl"),
        option("promptImage"),
        option("prompt_image"),
    ];
    for candidate in direct.into_iter().flatten() {
        match candidate {
            Value::String(text) => {
                let text = crate::audio_speech::js_trim(text);
                if !text.is_empty() {
                    return Some(Value::from(text));
                }
            }
            Value::Object(_) | Value::Array(_) => return Some(candidate.clone()),
            _ => {}
        }
    }
    [
        body.get("imageUrls"),
        body.get("image_urls"),
        option("imageUrls"),
        option("image_urls"),
    ]
    .into_iter()
    .flatten()
    .find(|candidate| candidate.as_array().is_some_and(|items| !items.is_empty()))
    .cloned()
}

/// Legacy `resolveRunwayRatio`.
fn runway_ratio(body: &Map<String, Value>) -> &'static str {
    let aspect = match body.get("aspect_ratio") {
        Some(Value::String(aspect)) => Some(aspect.as_str()),
        _ => body.get("aspectRatio").and_then(Value::as_str),
    };
    match aspect {
        Some("1280:720" | "16:9") => return "1280:720",
        Some("720:1280" | "9:16") => return "720:1280",
        _ => {}
    }
    let size = body.get("size").and_then(Value::as_str).unwrap_or_default();
    let mut parts = size.split('x');
    let width = parts.next().map_or(f64::NAN, js_text_number);
    let height = parts.next().map_or(f64::NAN, js_text_number);
    if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
        if width >= height {
            "1280:720"
        } else {
            "720:1280"
        }
    } else {
        "1280:720"
    }
}

/// A finite JSON number (`Number.isFinite` without coercion).
fn finite_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// Legacy `resolveRunwayDuration`: whole seconds from 2 to 10, 5 by default.
fn runway_duration(body: &Map<String, Value>) -> f64 {
    let clamp = |seconds: f64| (seconds + 0.5).floor().clamp(2.0, 10.0);
    if let Some(duration) = finite_number(body.get("duration")) {
        return clamp(duration);
    }
    match (
        finite_number(body.get("frames")),
        finite_number(body.get("fps")),
    ) {
        (Some(frames), Some(fps)) if fps > 0.0 => {
            let seconds = frames / fps;
            if seconds.is_finite() {
                clamp(seconds)
            } else {
                5.0
            }
        }
        _ => 5.0,
    }
}

/// Legacy `resolvePositiveInteger`.
fn positive_integer(value: Option<&Value>, fallback: f64) -> f64 {
    let number = js_number(value);
    if number.is_finite() && number > 0.0 {
        number.floor()
    } else {
        fallback
    }
}

/// The Runway task body of `handleRunwayVideoGeneration`.
fn runway_payload(
    model: &str,
    prompt: Option<&str>,
    body: &Map<String, Value>,
    image: Option<&Value>,
) -> String {
    let mut fields = vec![format!("\"model\":{}", Value::from(model))];
    if let Some(prompt) = prompt {
        fields.push(format!("\"promptText\":{}", Value::from(prompt)));
    }
    fields.push(format!("\"ratio\":\"{}\"", runway_ratio(body)));
    fields.push(format!(
        "\"duration\":{}",
        js_number_json(runway_duration(body))
    ));
    if let Some(image) = image {
        fields.push(format!("\"promptImage\":{image}"));
    }
    if let Some(seed) = finite_number(body.get("seed")) {
        fields.push(format!(
            "\"seed\":{}",
            js_number_json(seed.floor().max(0.0))
        ));
    }
    format!("{{{}}}", fields.join(","))
}

/// Legacy `extractRunwayOutputUrls`.
fn runway_output_urls(task: &Value) -> Vec<String> {
    let output = task
        .get("output")
        .and_then(Value::as_array)
        .or_else(|| task.get("result").and_then(Value::as_array));
    output
        .into_iter()
        .flatten()
        .filter_map(|entry| match entry {
            Value::String(url) => Some(url.as_str()),
            Value::Object(entry) => ["url", "uri", "videoUrl", "video_url"]
                .iter()
                .filter_map(|key| entry.get(*key))
                .find(|value| truthy(value))
                .and_then(Value::as_str),
            _ => None,
        })
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Legacy `extractRunwayFailureMessage`.
fn runway_failure(task: &Value) -> Option<String> {
    let trimmed = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(crate::audio_speech::js_trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    [
        "failure",
        "failureReason",
        "error",
        "errorMessage",
        "message",
    ]
    .iter()
    .find_map(|key| trimmed(task.get(*key)))
    .or_else(|| {
        let failure = task.get("failure").filter(|failure| failure.is_object())?;
        ["message", "reason", "error", "code"]
            .iter()
            .find_map(|key| trimmed(failure.get(*key)))
    })
}

/// The first 400 UTF-16 units of a text (`slice(0, 400)`).
fn utf16_prefix(text: &str, units: usize) -> String {
    let mut taken = 0;
    text.chars()
        .take_while(|character| {
            taken += character.len_utf16();
            taken <= units
        })
        .collect()
}

/// A Runway API URL under the account's base.
fn runway_url(account: &MediaAccount, path: &str) -> Option<reqwest::Url> {
    reqwest::Url::parse(&format!("{}{path}", account.base_url.trim_end_matches('/'))).ok()
}

/// Download a finished Runway video as base64 (the default answer).
async fn runway_download(url: &str) -> Result<Value, (u16, String)> {
    use base64::Engine as _;
    let fetch_failed = || (502, FETCH_FAILED.to_owned());
    let url = reqwest::Url::parse(url).map_err(|_| fetch_failed())?;
    let client = super::search::direct_client(&url, false)
        .await
        .ok_or_else(fetch_failed)?;
    let mut response = client
        .get(url)
        .timeout(CREATE_TIMEOUT)
        .send()
        .await
        .map_err(|_| fetch_failed())?;
    if !response.status().is_success() {
        return Err((
            502,
            format!(
                "Runway output fetch failed ({})",
                response.status().as_u16()
            ),
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| fetch_failed())? {
        if bytes.len().saturating_add(chunk.len()) > MAX_VIDEO_DOWNLOAD {
            return Err((502, "Runway output is too large".to_owned()));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(json!({
        "b64_json": base64::engine::general_purpose::STANDARD.encode(&bytes),
        "format": "mp4",
    }))
}

/// Legacy `handleRunwayVideoGeneration`: submit a text- or image-to-video
/// task, poll it until it succeeds, fails or the deadline passes, and answer
/// the output URLs (`response_format: "url"`) or the downloaded videos.
async fn runway_generate(
    account: &MediaAccount,
    model: &str,
    input: &SyncInput,
) -> Result<Vec<Value>, (u16, String)> {
    let body = &input.body;
    let image = runway_prompt_image(body);
    if image.is_none() && RUNWAY_IMAGE_REQUIRED.contains(&model) {
        return Err((
            400,
            format!("Runway model {model} requires promptImage for image-to-video generation"),
        ));
    }
    let timeout_ms = positive_integer(body.get("timeout_ms"), SYNC_TIMEOUT_MS);
    let interval = duration_ms(positive_integer(body.get("poll_interval_ms"), 5_000.0));
    let fallback = || (502, SYNC_FALLBACK.to_owned());
    let path = if image.is_some() {
        "/image_to_video"
    } else {
        "/text_to_video"
    };
    let submit_url = runway_url(account, path).ok_or_else(fallback)?;
    let Some(client) = super::search::direct_client(&submit_url, account.allow_private).await
    else {
        return Err((502, FETCH_FAILED.to_owned()));
    };
    let authorization = format!("Bearer {}", account.api_key.as_str());
    let payload = runway_payload(model, input.prompt.as_deref(), body, image.as_ref());
    let submitted = client
        .post(submit_url)
        .header(header::AUTHORIZATION, &authorization)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-runway-version", RUNWAY_VERSION)
        .timeout(CREATE_TIMEOUT)
        .body(payload)
        .send()
        .await
        .map_err(|_| (502, FETCH_FAILED.to_owned()))?;
    let status = submitted.status();
    let text = read_bounded(submitted).await.unwrap_or_default();
    let text = String::from_utf8_lossy(&text).into_owned();
    if !status.is_success() {
        return Err((status.as_u16(), text));
    }
    let submitted: Value = serde_json::from_str(&text).map_err(|_| fallback())?;
    let Some(task_id) = submitted
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
    else {
        return Err((
            502,
            format!(
                "Runway submit did not return task id: {}",
                utf16_prefix(&submitted.to_string(), 400)
            ),
        ));
    };
    let deadline = Instant::now().checked_add(duration_ms(timeout_ms));
    let task_url =
        runway_url(account, &format!("/tasks/{}", encoded(&task_id))).ok_or_else(fallback)?;
    let mut last_status = "unknown".to_owned();
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        let polled = client
            .get(task_url.clone())
            .header(header::AUTHORIZATION, &authorization)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-runway-version", RUNWAY_VERSION)
            .timeout(POLL_TIMEOUT)
            .send()
            .await
            .map_err(|_| (502, FETCH_FAILED.to_owned()))?;
        let polled_status = polled.status();
        let text = read_bounded(polled).await.unwrap_or_default();
        if !polled_status.is_success() {
            return Err((
                polled_status.as_u16(),
                String::from_utf8_lossy(&text).into_owned(),
            ));
        }
        let task: Value = serde_json::from_slice(&text).map_err(|_| fallback())?;
        let raw_status = task.get("status").filter(|status| truthy(status));
        last_status = raw_status.map_or_else(|| "unknown".to_owned(), js_string);
        let status = raw_status
            .map_or_else(String::new, js_string)
            .to_uppercase();
        if status == "SUCCEEDED" {
            let urls = runway_output_urls(&task);
            if urls.is_empty() {
                return Err((
                    502,
                    crate::error_sanitization::sanitize_error_message(&format!(
                        "Runway task completed without output URLs: {}",
                        utf16_prefix(&task.to_string(), 400)
                    )),
                ));
            }
            if body.get("response_format").and_then(Value::as_str) == Some("url") {
                return Ok(urls
                    .into_iter()
                    .map(|url| json!({ "url": url, "format": "mp4" }))
                    .collect());
            }
            let mut videos = Vec::with_capacity(urls.len());
            for url in &urls {
                videos.push(runway_download(url).await?);
            }
            return Ok(videos);
        }
        if RUNWAY_FAILED.contains(&status.as_str()) {
            return Err((
                502,
                runway_failure(&task)
                    .unwrap_or_else(|| format!("Runway task failed with status {status}")),
            ));
        }
        tokio::time::sleep(interval).await;
    }
    Err((
        504,
        format!(
            "Runway task timeout after {}ms (taskId={task_id}, status={last_status})",
            js_number_json(timeout_ms)
        ),
    ))
}

/// A reserved video attempt under native usage accounting.
struct UnitAttempt {
    identity: crate::policy::ClientIdentity,
    attribution: crate::native_usage::UsageAttribution,
    event_id: String,
    price: Option<crate::native_usage::UnitPrice>,
}

/// Reserve a native video or music attempt for keys that record usage;
/// product accounting has no media price and refuses like the other media.
async fn begin_usage(
    state: &ProxyState,
    control: &ControlPlane,
    policy: &ClientPolicy,
    request: (&HeaderMap, &Value),
    route: (&str, &str),
    kind: crate::native_usage::UsageKind,
) -> Result<Option<UnitAttempt>, Box<Response>> {
    let (headers, body) = request;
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
        .begin_native_unit_usage(&identity, route, kind, false, &attribution)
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
/// without `Prefer: respond-async`): the body and key checks, then a video
/// combo or the one `provider/model` target.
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
    let request = (&headers, &parsed);
    // Legacy `executeVideoCombo`: a bare name that is a combo serves the
    // request through the combo's video targets.
    if !input.model.contains('/') {
        match video_combo_targets(&control, policy, &input.model).await {
            Ok(Some(targets)) => {
                return generate_combo(&state, &control, policy, request, &input, targets).await
            }
            Ok(None) => {}
            Err(()) => {
                return crate::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Combo routing policy unavailable",
                )
            }
        }
    }
    match attempt(&state, &control, policy, request, &input, &input.model).await {
        Attempt::Generated(won) => finish(&control, *won, &input.body).await,
        Attempt::Abort(response) => *response,
        Attempt::Refused { status, message } => fail(status, &message),
        Attempt::PromptRequired { .. } => fail(400, "Prompt is required"),
        Attempt::Failed {
            status, message, ..
        } => generation_failure(status, &message, SYNC_FALLBACK),
    }
}

/// The JSON answer of a failed generation (legacy `toJsonErrorPayload`).
fn generation_failure(status: u16, message: &str, fallback: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        Json(crate::upstream_error_payload::from_text(message, fallback)),
    )
        .into_response()
}

/// How one video target ended.
enum Attempt {
    /// The generation finished; its usage is recorded by the answer.
    Generated(Box<Won>),
    /// A failure that ends the request whatever the target (storage or
    /// accounting).
    Abort(Box<Response>),
    /// The route's own refusal (legacy `errorResponse`).
    Refused { status: u16, message: String },
    /// The target needs a prompt the request lacks.
    PromptRequired { provider: String },
    /// The provider handler's failure.
    Failed {
        provider: String,
        status: u16,
        message: String,
    },
}

/// A custom model that declares the `videos` endpoint (legacy
/// `resolveVideoModelTarget` past the registry).
struct CustomVideo {
    /// The provider as the request names it: the node's prefix or its id.
    named: String,
    /// The native provider whose accounts serve the model.
    provider: String,
    model: String,
    /// The model's `generationConfig.preset`.
    preset: Option<String>,
    /// The base URL of the provider's node, when it is one (legacy
    /// `providerSpecificData.baseUrl`).
    node_base: Option<String>,
}

/// Legacy `resolveVideoModelTarget` for a model outside the registry: the
/// `provider/model` of a custom model of the organization whose
/// `supportedEndpoints` include `videos`. The provider is a node's prefix
/// (the native provider name) or its legacy id.
async fn custom_video_model(
    control: &ControlPlane,
    tenant: &str,
    requested: &str,
) -> Option<CustomVideo> {
    if unsafe_model_id(requested) {
        return None;
    }
    let (named, model) = requested.split_once('/')?;
    let node = control.provider_node_named(tenant, named).await;
    let provider = node.as_ref().map_or(named, |node| node.prefix.as_str());
    let overrides = control.provider_model_overrides().await.ok()?;
    let preset = overrides
        .custom_endpoint_model(tenant, provider, model, "videos")?
        .preset
        .clone();
    Some(CustomVideo {
        named: named.to_owned(),
        provider: provider.to_owned(),
        model: model.to_owned(),
        preset,
        node_base: node.map(|node| node.base_url),
    })
}

/// The `provider/model` steps of the combo a bare model names, in the
/// combo's order (legacy `getComboByName` and `resolveComboTargets`); `None`
/// when no combo of the key's organization has the name. An imported combo
/// is found by its legacy name through its alias.
async fn video_combo_targets(
    control: &ControlPlane,
    policy: &ClientPolicy,
    name: &str,
) -> Result<Option<Vec<String>>, ()> {
    let Some(routes) = control.routes().await.map_err(|_| ())? else {
        return Ok(None);
    };
    let aliases = control.model_aliases_snapshot().await.map_err(|_| ())?;
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let id = if routes.contains_key(name) {
        name
    } else {
        match aliases.resolve_route(tenant, name) {
            Some(found) => found.id,
            None => return Ok(None),
        }
    };
    let Some(route) = routes
        .get(id)
        .filter(|route| !route.provider_direct && policy.tenant_allowed(&route.tenant_id))
    else {
        return Ok(None);
    };
    let mut targets: Vec<String> = Vec::new();
    for target in &route.targets {
        let Some(provider) = target.provider_name.as_deref() else {
            continue;
        };
        let requested = format!("{provider}/{}", target.model);
        if !targets.contains(&requested) {
            targets.push(requested);
        }
    }
    Ok(Some(targets))
}

/// Legacy `executeVideoCombo`: the combo's video-capable targets (registry
/// models and custom video models) all start at once and the first success
/// answers; when all fail, the first handler failure with a 400, 401 or 403
/// is reported, else the last failure. The targets still running when one
/// succeeds are dropped, which cancels their requests (the legacy left them
/// running), and only the answering target's usage is recorded.
async fn generate_combo(
    state: &ProxyState,
    control: &ControlPlane,
    policy: &ClientPolicy,
    request: (&HeaderMap, &Value),
    input: &SyncInput,
    targets: Vec<String>,
) -> Response {
    use futures_util::stream::{FuturesUnordered, StreamExt as _};
    let name = &input.model;
    if targets.is_empty() {
        return fail(400, &format!("Combo \"{name}\" has no usable targets"));
    }
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let mut capable = Vec::new();
    for target in targets {
        if parse_video_model(&target).is_some()
            || custom_video_model(control, tenant, &target).await.is_some()
        {
            capable.push(target);
        }
    }
    if capable.is_empty() {
        return fail(
            400,
            &format!("No video-capable targets in combo \"{name}\""),
        );
    }
    let mut running: FuturesUnordered<_> = capable
        .iter()
        .map(|target| attempt(state, control, policy, request, input, target))
        .collect();
    let mut last = None;
    let mut terminal = None;
    // A storage or accounting failure of one target does not stop the
    // others; it answers when no target succeeds.
    let mut aborted = None;
    while let Some(ended) = running.next().await {
        match ended {
            Attempt::Generated(won) => {
                drop(running);
                return finish(control, *won, &input.body).await;
            }
            Attempt::Abort(response) => {
                if aborted.is_none() {
                    aborted = Some(response);
                }
            }
            Attempt::Refused { status, message } => last = Some((status, message)),
            Attempt::PromptRequired { provider } => {
                last = Some((400, format!("[{provider}] Prompt is required")));
            }
            Attempt::Failed {
                provider,
                status,
                message,
            } => {
                let failure = (status, format!("[{provider}] {message}"));
                if matches!(status, 400 | 401 | 403) && terminal.is_none() {
                    terminal = Some(failure.clone());
                }
                last = Some(failure);
            }
        }
    }
    if let Some(response) = aborted {
        return *response;
    }
    let (status, message) = terminal
        .or(last)
        .unwrap_or_else(|| (502, "All combo targets failed".to_owned()));
    generation_failure(status, &message, "Video combo targets all failed")
}

/// A finished generation whose usage is not recorded yet.
struct Won {
    usage: Option<UnitAttempt>,
    /// The native provider the usage is recorded under.
    provider: String,
    routed: String,
    generated: media::Generated,
}

/// A handler's result as the target's outcome. `provider` is the provider
/// as the request names it and the native provider the usage is recorded
/// under.
fn outcome(
    usage: Option<UnitAttempt>,
    provider: (&str, &str),
    routed: &str,
    generated: Result<media::Generated, (u16, String)>,
) -> Attempt {
    let (named, provider) = provider;
    match generated {
        Ok(generated) => Attempt::Generated(Box::new(Won {
            usage,
            provider: provider.to_owned(),
            routed: routed.to_owned(),
            generated,
        })),
        Err((status, message)) => Attempt::Failed {
            provider: named.to_owned(),
            status,
            message,
        },
    }
}

/// Record the answering generation's usage and build the legacy success
/// body.
async fn finish(control: &ControlPlane, won: Won, body: &Map<String, Value>) -> Response {
    if let Some(attempt) = won.usage {
        let recorded = control
            .record_native_unit_usage(
                &attempt.event_id,
                &attempt.identity,
                NativeUnitUsageRecord {
                    kind: crate::native_usage::UsageKind::Video,
                    provider: &won.provider,
                    model: &won.routed,
                    units: charged_seconds(body),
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
    // fal answers its own `created`; the others the current time.
    let created = match won.generated.created {
        Some(created) => serde_json::from_str(&js_number_json(created)).unwrap_or(Value::Null),
        None => Value::from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
        ),
    };
    Json(json!({ "created": created, "data": won.generated.data })).into_response()
}

/// A custom video model (the legacy `isCustomModel` branch): a prompt is
/// required, the first usable account of the model's provider that the key
/// may use presents its key, and the model's preset or the OpenAI-compatible
/// endpoint generates.
async fn attempt_custom(
    state: &ProxyState,
    control: &ControlPlane,
    policy: &ClientPolicy,
    request: (&HeaderMap, &Value),
    input: &SyncInput,
    custom: CustomVideo,
) -> Attempt {
    if input.prompt.is_none() {
        return Attempt::PromptRequired {
            provider: custom.named,
        };
    }
    let target = match routed_media_target(
        control,
        policy,
        &custom.provider,
        &custom.model,
        &custom.named,
    )
    .await
    {
        Ok(Some(target)) => target,
        Ok(None) => {
            return Attempt::Refused {
                status: 400,
                message: format!("No credentials for custom video provider: {}", custom.named),
            }
        }
        Err(refusal) => return Attempt::Abort(refusal),
    };
    let usage = match begin_usage(
        state,
        control,
        policy,
        request,
        (&custom.provider, &custom.model),
        crate::native_usage::UsageKind::Video,
    )
    .await
    {
        Ok(usage) => usage,
        Err(refusal) => return Attempt::Abort(refusal),
    };
    let generated = media::generate_custom(
        &target,
        control.0.allow_private,
        custom.node_base.as_deref(),
        custom.preset.as_deref(),
        &custom.model,
        input,
    )
    .await;
    outcome(
        usage,
        (&custom.named, &custom.provider),
        &custom.model,
        generated,
    )
}

/// One `provider/model` video target (legacy `postHandler` past the combo
/// check, and a combo target of `executeVideoCombo`): the registry provider
/// or the custom video model, its credential and the generation.
async fn attempt(
    state: &ProxyState,
    control: &ControlPlane,
    policy: &ClientPolicy,
    request: (&HeaderMap, &Value),
    input: &SyncInput,
    model: &str,
) -> Attempt {
    let refused = |status: u16, message: String| Attempt::Refused { status, message };
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let Some((provider, routed)) = parse_video_model(model) else {
        if let Some(custom) = custom_video_model(control, tenant, model).await {
            return attempt_custom(state, control, policy, request, input, custom).await;
        }
        return refused(
            400,
            format!("Invalid video model: {model}. Use format: provider/model"),
        );
    };
    let routed = routed.to_owned();
    if input.prompt.is_none() && !prompt_optional(provider, &routed) {
        return Attempt::PromptRequired {
            provider: provider.to_owned(),
        };
    }
    if LOCAL_ENGINES.contains(&provider) {
        return refused(
            400,
            format!("Video provider {provider} is not served by the native router"),
        );
    }
    let credential = if provider == "googleflow" || crate::media_providers::is_media_only(provider)
    {
        match control.media_account(policy, provider, &routed).await {
            Ok(account) => account.map(Credential::Media),
            Err(refusal) => return Attempt::Abort(refusal),
        }
    } else {
        match routed_media_target(
            control,
            policy,
            credential_provider(provider),
            &routed,
            provider,
        )
        .await
        {
            Ok(account) => account.map(|target| Credential::Target(Box::new(target))),
            Err(refusal) => return Attempt::Abort(refusal),
        }
    };
    let Some(credential) = credential else {
        return refused(
            400,
            format!("No credentials for video provider: {provider}"),
        );
    };
    if provider == "googleflow" {
        return refused(501, GOOGLE_FLOW_UNSUPPORTED.to_owned());
    }
    if let Some(format) = unsupported_format(provider) {
        return refused(400, format!("Unsupported video format: {format}"));
    }
    if !matches!(provider, XAI | NOVITA | RUNWAY | VERTEX)
        && !media::SERVED.contains(&provider)
        && !media::DUAL_USE.contains(&provider)
    {
        return refused(
            400,
            format!("Video provider {provider} is not served by the native router"),
        );
    }
    let usage = match begin_usage(
        state,
        control,
        policy,
        request,
        (provider, &routed),
        crate::native_usage::UsageKind::Video,
    )
    .await
    {
        Ok(usage) => usage,
        Err(refusal) => return Attempt::Abort(refusal),
    };
    let mp4 = |url: Value| media::Generated::now(vec![json!({ "url": url, "format": "mp4" })]);
    let generated = match &credential {
        Credential::Media(account) if provider == RUNWAY => {
            runway_generate(account, &routed, input)
                .await
                .map(media::Generated::now)
        }
        Credential::Media(account) => media::generate(provider, account, &routed, input).await,
        Credential::Target(target) if provider == VERTEX => {
            media::vertex_media::generate(
                target,
                control.0.allow_private,
                media::vertex_media::Kind::Veo,
                input,
            )
            .await
        }
        Credential::Target(target) if media::DUAL_USE.contains(&provider) => {
            media::generate_for_target(provider, target, control.0.allow_private, &routed, input)
                .await
        }
        Credential::Target(target) if provider == NOVITA => {
            novita_generate(target, &routed, input).await.map(mp4)
        }
        Credential::Target(target) => xai_generate(target, &routed, input).await.map(mp4),
    };
    outcome(usage, (provider, provider), &routed, generated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("video_generation_oracle.json")).unwrap()
    }

    #[test]
    fn runway_requests_and_answers_follow_the_legacy_helpers() {
        let oracle: Value = serde_json::from_str(include_str!("video_runway_oracle.json")).unwrap();
        for case in oracle["submit"].as_array().unwrap() {
            let model = case["model"].as_str().unwrap();
            let body = case["body"].as_object().unwrap();
            let image = runway_prompt_image(body);
            if let Some(error) = case["error"].as_str() {
                assert!(
                    image.is_none() && RUNWAY_IMAGE_REQUIRED.contains(&model),
                    "{error}"
                );
                continue;
            }
            let path = if image.is_some() {
                "/image_to_video"
            } else {
                "/text_to_video"
            };
            assert_eq!(path, case["path"].as_str().unwrap(), "{body:?}");
            // Nested image objects are written with sorted keys; the values match.
            let payload: Value = serde_json::from_str(&runway_payload(
                model,
                body.get("prompt").and_then(Value::as_str),
                body,
                image.as_ref(),
            ))
            .unwrap();
            let expected: Value = serde_json::from_str(case["payload"].as_str().unwrap()).unwrap();
            assert_eq!(payload, expected, "{body:?}");
        }
        for case in oracle["answers"].as_array().unwrap() {
            let task = &case["task"];
            assert_eq!(
                runway_failure(task)
                    .map(Value::String)
                    .unwrap_or(Value::Null),
                case["failure"],
                "{task}"
            );
            assert_eq!(
                Value::from(runway_output_urls(task)),
                case["urls"],
                "{task}"
            );
        }
        assert_eq!(utf16_prefix("abc", 2), "ab");
        assert_eq!(utf16_prefix("a\u{1F600}b", 2), "a");
        assert!(crate::media_providers::is_media_only(RUNWAY));
    }

    #[test]
    fn novita_requests_and_answers_follow_the_legacy_helpers() {
        let oracle: Value = serde_json::from_str(include_str!("video_novita_oracle.json")).unwrap();
        for case in oracle["submit"].as_array().unwrap() {
            let body = case["body"].as_object().unwrap();
            let prompt = body["prompt"].as_str().unwrap();
            assert_eq!(
                novita_payload(prompt, body),
                case["payload"].as_str().unwrap(),
                "{body:?}"
            );
        }
        for case in oracle["pollUrls"].as_array().unwrap() {
            let url = case["url"].as_str().unwrap();
            let query = url.split_once('?').unwrap().1;
            assert_eq!(
                format!("task_id={}", encoded(case["taskId"].as_str().unwrap())),
                query
            );
        }
        for case in oracle["results"].as_array().unwrap() {
            let result = &case["result"];
            let expected = if !result["done"].as_bool().unwrap() {
                NovitaTask::Pending(result["status"].as_str().unwrap().to_owned())
            } else if let Some(url) = result["videoUrl"].as_str() {
                NovitaTask::Video(url.to_owned())
            } else {
                NovitaTask::Failed(result["errorMessage"].as_str().unwrap().to_owned())
            };
            assert_eq!(novita_task(&case["answer"]), expected, "{}", case["answer"]);
        }
        for case in oracle["taskIds"].as_array().unwrap() {
            assert_eq!(
                novita_task_id(&case["answer"]),
                case["taskId"].as_str(),
                "{}",
                case["answer"]
            );
        }
        assert!(prompt_optional("qwen-cloud", "wan2.7-i2v"));
        assert!(!prompt_optional("novita", "wan2.7-i2v"));
        assert_eq!(credential_provider("googleflow"), "antigravity");
        assert_eq!(unsupported_format("together"), Some("together-video"));
        assert_eq!(unsupported_format(NOVITA), None);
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
        let native: Vec<(String, Option<String>)> = super::video_registry::REGISTRY
            .iter()
            .map(|(id, alias, _)| ((*id).to_owned(), alias.map(str::to_owned)))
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
