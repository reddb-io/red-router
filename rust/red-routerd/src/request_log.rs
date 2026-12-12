//! The per-attempt request log (legacy `call_logs`, written by `saveCallLog`
//! from `attemptLogging.ts`).
//!
//! Every upstream attempt of a proxied request leaves one row: which account
//! and model served it, the status and failure class, the time to response
//! headers and whether the client streamed. The attempts of one request share
//! a `request_id`, so a fallback chain reads in order. Tokens and cost are not
//! copied here: a row names the usage ledger event of its attempt, and the
//! report joins the ledger, so a streamed answer settled after the headers
//! still shows its usage. The log lives in the configured SQLite, PostgreSQL
//! or remote RedDB database.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Serialize;
use sqlx::{AnyPool, Row};

enum SqlBind {
    Integer(i64),
    Text(String),
}

impl From<i64> for SqlBind {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<String> for SqlBind {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

/// SQLx's `QueryBuilder<Any>` writes `?` for every bind, which PostgreSQL
/// does not accept through the Any driver. Both SQL backends accept `$n`.
struct SqlQuery {
    sql: String,
    binds: Vec<SqlBind>,
}

impl SqlQuery {
    fn new(sql: &str) -> Self {
        Self {
            sql: sql.to_owned(),
            binds: Vec::new(),
        }
    }

    fn push(&mut self, sql: impl AsRef<str>) -> &mut Self {
        self.sql.push_str(sql.as_ref());
        self
    }

    fn push_bind(&mut self, value: impl Into<SqlBind>) -> &mut Self {
        self.binds.push(value.into());
        self.sql.push_str(&format!("${}", self.binds.len()));
        self
    }

    async fn fetch_all(&self, pool: &AnyPool) -> Result<Vec<sqlx::any::AnyRow>, sqlx::Error> {
        let mut query = sqlx::query(&self.sql);
        for value in &self.binds {
            query = match value {
                SqlBind::Integer(value) => query.bind(*value),
                SqlBind::Text(value) => query.bind(value.clone()),
            };
        }
        query.fetch_all(pool).await
    }

    async fn fetch_one(&self, pool: &AnyPool) -> Result<sqlx::any::AnyRow, sqlx::Error> {
        let mut query = sqlx::query(&self.sql);
        for value in &self.binds {
            query = match value {
                SqlBind::Integer(value) => query.bind(*value),
                SqlBind::Text(value) => query.bind(value.clone()),
            };
        }
        query.fetch_one(pool).await
    }
}

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_request_log (id TEXT PRIMARY KEY, created_at_unix_ms BIGINT NOT NULL, request_id TEXT NOT NULL, attempt BIGINT NOT NULL, tenant_id TEXT NOT NULL, key_id TEXT NOT NULL, protocol TEXT NOT NULL, requested_model TEXT NOT NULL, model TEXT NOT NULL, provider TEXT NOT NULL, provider_id TEXT NOT NULL, status BIGINT NOT NULL, error TEXT NOT NULL, duration_ms BIGINT NOT NULL, stream BIGINT NOT NULL, usage_event_id TEXT NOT NULL, ttft_ms BIGINT)";
pub(crate) const CREATE_REDDB: &str = "CREATE TABLE IF NOT EXISTS redrouter_request_log (id TEXT PRIMARY KEY, created_at_unix_ms TIMESTAMP_MS NOT NULL, request_id TEXT NOT NULL, attempt BIGINT NOT NULL, tenant_id TEXT NOT NULL, key_id TEXT NOT NULL, protocol TEXT NOT NULL, requested_model TEXT NOT NULL, model TEXT NOT NULL, provider TEXT NOT NULL, provider_id TEXT NOT NULL, status BIGINT NOT NULL, error TEXT NOT NULL, duration_ms BIGINT NOT NULL, stream BIGINT NOT NULL, usage_event_id TEXT NOT NULL, ttft_ms BIGINT)";
pub(crate) const CREATE_TIME_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_request_log_time ON redrouter_request_log (created_at_unix_ms, id)";
pub(crate) const CREATE_TENANT_TIME_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_request_log_tenant_time ON redrouter_request_log (tenant_id, created_at_unix_ms, id)";
pub(crate) const CREATE_REQUEST_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_request_log_request ON redrouter_request_log (request_id, attempt)";

const INSERT: &str = "INSERT INTO redrouter_request_log (id, created_at_unix_ms, request_id, attempt, tenant_id, key_id, protocol, requested_model, model, provider, provider_id, status, error, duration_ms, stream, usage_event_id, ttft_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)";

/// Longest text field kept; longer values are cut on a character boundary.
const MAX_FIELD: usize = 256;
pub(crate) const MAX_PAGE: i64 = 200;

/// One attempt, as the proxy records it.
#[derive(Clone, Debug)]
pub(crate) struct Attempt {
    pub id: String,
    pub created_at_unix_ms: i64,
    pub request_id: String,
    pub attempt: i64,
    pub tenant_id: String,
    pub key_id: String,
    pub protocol: &'static str,
    pub requested_model: String,
    pub model: String,
    pub provider: String,
    pub provider_id: String,
    pub status: u16,
    pub error: String,
    pub duration_ms: i64,
    pub stream: bool,
    pub usage_event_id: String,
    /// Time from the attempt's send to the first body chunk the client
    /// pulled, for streamed attempts (legacy `call_logs.ttft_ms`, the first
    /// forwarded SSE chunk rather than a token boundary).
    pub ttft_ms: Option<i64>,
}

fn bounded(value: &str) -> String {
    if value.len() <= MAX_FIELD {
        return value.to_owned();
    }
    let mut end = MAX_FIELD;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

pub(crate) async fn insert(pool: &AnyPool, attempt: &Attempt) -> Result<(), &'static str> {
    sqlx::query(INSERT)
        .bind(bounded(&attempt.id))
        .bind(attempt.created_at_unix_ms)
        .bind(bounded(&attempt.request_id))
        .bind(attempt.attempt)
        .bind(bounded(&attempt.tenant_id))
        .bind(bounded(&attempt.key_id))
        .bind(attempt.protocol)
        .bind(bounded(&attempt.requested_model))
        .bind(bounded(&attempt.model))
        .bind(bounded(&attempt.provider))
        .bind(bounded(&attempt.provider_id))
        .bind(i64::from(attempt.status))
        .bind(bounded(&attempt.error))
        .bind(attempt.duration_ms.max(0))
        .bind(i64::from(attempt.stream))
        .bind(bounded(&attempt.usage_event_id))
        .bind(attempt.ttft_ms.map(|value| value.max(0)))
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write request log")
}

pub(crate) async fn insert_remote(
    database: &crate::storage::Database,
    attempt: &Attempt,
) -> Result<(), &'static str> {
    use reddb_client::Value;
    let values = [
        Value::Text(bounded(&attempt.id)),
        Value::Int(attempt.created_at_unix_ms),
        Value::Text(bounded(&attempt.request_id)),
        Value::Int(attempt.attempt),
        Value::Text(bounded(&attempt.tenant_id)),
        Value::Text(bounded(&attempt.key_id)),
        Value::Text(attempt.protocol.to_owned()),
        Value::Text(bounded(&attempt.requested_model)),
        Value::Text(bounded(&attempt.model)),
        Value::Text(bounded(&attempt.provider)),
        Value::Text(bounded(&attempt.provider_id)),
        Value::Int(i64::from(attempt.status)),
        Value::Text(bounded(&attempt.error)),
        Value::Int(attempt.duration_ms.max(0)),
        Value::Int(i64::from(attempt.stream)),
        Value::Text(bounded(&attempt.usage_event_id)),
        attempt
            .ttft_ms
            .map_or(Value::Null, |value| Value::Int(value.max(0))),
    ];
    database
        .remote_query(INSERT, &values)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write request log")
}

fn elapsed_ms(started: std::time::Instant) -> i64 {
    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)
}

/// A successful attempt whose row waits for its response body to end, so the
/// row carries the whole duration and, for streams, the time to the first
/// chunk (legacy `saveCallLog` runs when the stream completes). Dropping it
/// writes the row: a body that ended cleanly keeps its status, one that broke
/// or that the client abandoned is marked.
pub(crate) struct Pending {
    control: crate::control_plane::ControlPlane,
    attempt: Option<Attempt>,
    started: std::time::Instant,
    first_chunk_ms: Option<i64>,
    last_chunk_ms: Option<i64>,
    chunks: u32,
    outcome: Option<&'static str>,
    /// The routing strategy the routing event names (`direct` or the
    /// combo's).
    strategy: &'static str,
}

/// Error label of a stream that failed after its headers.
pub(crate) const STREAM_INTERRUPTED: &str = "stream_interrupted";
/// Error label of a body the client stopped reading before it ended.
pub(crate) const CLIENT_DISCONNECTED: &str = "client_disconnected";
/// Error label of a success the request moved past to another attempt.
pub(crate) const SUPERSEDED: &str = "superseded";

impl Pending {
    pub(crate) fn new(
        control: crate::control_plane::ControlPlane,
        attempt: Attempt,
        started: std::time::Instant,
        strategy: &'static str,
    ) -> Self {
        Self {
            control,
            attempt: Some(attempt),
            started,
            first_chunk_ms: None,
            last_chunk_ms: None,
            chunks: 0,
            outcome: None,
            strategy,
        }
    }

    /// The final response is not the success this attempt received (its body
    /// could not be read or translated): log the response the client got.
    pub(crate) fn replaced_by(&mut self, status: u16) {
        if let Some(attempt) = self.attempt.as_mut() {
            attempt.status = status;
            if attempt.error.is_empty() {
                attempt.error = "invalid_upstream_response".to_owned();
            }
        }
    }

    fn chunk(&mut self) {
        let now = elapsed_ms(self.started);
        if self.first_chunk_ms.is_none() {
            self.first_chunk_ms = Some(now);
        }
        self.last_chunk_ms = Some(now);
        self.chunks = self.chunks.saturating_add(1);
    }

    /// The mean gap between forwarded chunks of a stream (legacy
    /// `streamItlMs`), with at least two chunks.
    fn inter_chunk_ms(&self) -> Option<f64> {
        match (self.first_chunk_ms, self.last_chunk_ms) {
            (Some(first), Some(last)) if self.chunks >= 2 => {
                Some((last - first) as f64 / f64::from(self.chunks - 1))
            }
            _ => None,
        }
    }

    pub(crate) fn finish(&mut self, outcome: &'static str) {
        self.outcome.get_or_insert(outcome);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let Some(mut attempt) = self.attempt.take() else {
            return;
        };
        attempt.duration_ms = elapsed_ms(self.started);
        if attempt.stream {
            attempt.ttft_ms = self.first_chunk_ms;
        }
        let outcome = self.outcome.unwrap_or(CLIENT_DISCONNECTED);
        if !outcome.is_empty() && attempt.error.is_empty() {
            attempt.error = outcome.to_owned();
        }
        let inter_chunk_ms = attempt.stream.then(|| self.inter_chunk_ms()).flatten();
        crate::routing_events::observe_attempt(&attempt, self.strategy, inter_chunk_ms);
        // The write is a background task; without a runtime there is none.
        if tokio::runtime::Handle::try_current().is_ok() {
            // Legacy chatCore runPluginOnStreamCompleteHook once a stream
            // ends, with the usage of its settled row.
            if attempt.stream
                && attempt.error != SUPERSEDED
                && self.control.plugins_listen("onStreamComplete")
            {
                let mut payload = serde_json::json!({
                    "status": attempt.status,
                    "requestId": attempt.request_id,
                    "timing": {"latencyMs": attempt.duration_ms},
                    "model": attempt.model,
                    "provider": attempt.provider,
                });
                if let Some(ttft) = attempt.ttft_ms {
                    payload["timing"]["ttft"] = serde_json::json!(ttft);
                }
                if !attempt.error.is_empty() {
                    payload["errorCode"] = serde_json::json!(attempt.error);
                }
                self.control
                    .plugin_on_stream_complete(payload, attempt.usage_event_id.clone());
            }
            self.control.record_request_attempt(attempt);
        }
    }
}

/// Wrap a response body so its pending row is written when the body ends.
pub(crate) fn observe(body: axum::body::Body, pending: Pending) -> axum::body::Body {
    use futures_util::StreamExt;
    axum::body::Body::from_stream(futures_util::stream::unfold(
        (body.into_data_stream(), Some(pending)),
        |(mut stream, mut pending)| async move {
            match stream.next().await {
                Some(Ok(chunk)) => {
                    if !chunk.is_empty() {
                        if let Some(pending) = pending.as_mut() {
                            pending.chunk();
                        }
                    }
                    Some((Ok(chunk), (stream, pending)))
                }
                Some(Err(error)) => {
                    if let Some(mut pending) = pending.take() {
                        pending.finish(STREAM_INTERRUPTED);
                    }
                    Some((Err(error), (stream, None)))
                }
                None => {
                    if let Some(mut pending) = pending.take() {
                        pending.finish("");
                    }
                    None
                }
            }
        },
    ))
}

/// Legacy `retention.callLogs` (30 days by default) and
/// `CALL_LOGS_TABLE_MAX_ROWS` (100,000): rows older than the retention, and
/// the oldest rows past the cap, are deleted.
pub(crate) const DEFAULT_RETENTION_DAYS: i64 = 30;
pub(crate) const DEFAULT_MAX_ROWS: i64 = 100_000;
/// One background prune per this many writes.
pub(crate) const PRUNE_EVERY: u64 = 500;

static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn positive_env(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

/// The configured retention: `CALL_LOG_RETENTION_DAYS` and
/// `CALL_LOGS_TABLE_MAX_ROWS`, else the legacy defaults.
pub(crate) fn retention() -> (i64, i64) {
    (
        positive_env("CALL_LOG_RETENTION_DAYS", DEFAULT_RETENTION_DAYS),
        positive_env("CALL_LOGS_TABLE_MAX_ROWS", DEFAULT_MAX_ROWS),
    )
}

/// Whether this write should also prune (every `PRUNE_EVERY`-th write).
pub(crate) fn prune_due() -> bool {
    WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % PRUNE_EVERY == PRUNE_EVERY - 1
}

/// Delete rows older than the retention, then the oldest rows past the cap.
pub(crate) async fn prune(
    pool: &AnyPool,
    now_unix_ms: i64,
    retention_days: i64,
    max_rows: i64,
) -> Result<u64, &'static str> {
    let cutoff = now_unix_ms.saturating_sub(retention_days.saturating_mul(24 * 60 * 60 * 1000));
    let mut deleted =
        sqlx::query("DELETE FROM redrouter_request_log WHERE created_at_unix_ms < $1")
            .bind(cutoff)
            .execute(pool)
            .await
            .map_err(|_| "cannot prune request log")?
            .rows_affected();
    // The newest row beyond the cap marks where the kept rows end.
    let boundary: Option<(i64, String)> = sqlx::query(
        "SELECT created_at_unix_ms, id FROM redrouter_request_log ORDER BY created_at_unix_ms DESC, id DESC LIMIT 1 OFFSET $1",
    )
    .bind(max_rows.saturating_sub(1).max(0))
    .fetch_optional(pool)
    .await
    .map_err(|_| "cannot prune request log")?
    .map(|row| {
        Ok::<_, &'static str>((
            row.try_get::<i64, _>("created_at_unix_ms")
                .map_err(|_| "cannot prune request log")?,
            row.try_get::<String, _>("id")
                .map_err(|_| "cannot prune request log")?,
        ))
    })
    .transpose()?;
    if let Some((timestamp, id)) = boundary {
        deleted += sqlx::query(
            "DELETE FROM redrouter_request_log WHERE created_at_unix_ms < $1 OR (created_at_unix_ms = $1 AND id < $2)",
        )
        .bind(timestamp)
        .bind(&id)
        .execute(pool)
        .await
        .map_err(|_| "cannot prune request log")?
        .rows_affected();
        if pool.connect_options().database_url.scheme() != "sqlite" {
            sqlx::query("DELETE FROM redrouter_log_export_receipts WHERE logged_ms < $1 OR (logged_ms = $1 AND log_id < $2)")
                .bind(timestamp).bind(id).execute(pool).await
                .map_err(|_| "cannot prune log export receipts")?;
        }
    }
    if pool.connect_options().database_url.scheme() != "sqlite" {
        sqlx::query("DELETE FROM redrouter_log_export_receipts WHERE logged_ms < $1")
            .bind(cutoff)
            .execute(pool)
            .await
            .map_err(|_| "cannot prune log export receipts")?;
    }
    Ok(deleted)
}

fn remote_column<'a>(row: &'a reddb_client::Row, name: &str) -> Option<&'a reddb_client::ValueOut> {
    row.iter()
        .find(|(column, _)| {
            column.eq_ignore_ascii_case(name)
                || column
                    .rsplit_once('.')
                    .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(name))
        })
        .map(|(_, value)| value)
}

fn remote_text(row: &reddb_client::Row, name: &str) -> Result<String, &'static str> {
    match remote_column(row, name) {
        Some(reddb_client::ValueOut::String(value)) => Ok(value.clone()),
        _ => Err("invalid request log"),
    }
}

fn remote_integer(row: &reddb_client::Row, name: &str) -> Result<i64, &'static str> {
    match remote_column(row, name) {
        Some(reddb_client::ValueOut::Integer(value)) => Ok(*value),
        _ => Err("invalid request log"),
    }
}

fn remote_optional_integer(
    row: &reddb_client::Row,
    name: &str,
) -> Result<Option<i64>, &'static str> {
    match remote_column(row, name) {
        None | Some(reddb_client::ValueOut::Null) => Ok(None),
        Some(reddb_client::ValueOut::Integer(value)) => Ok(Some(*value)),
        _ => Err("invalid request log"),
    }
}

pub(crate) async fn prune_remote(
    database: &crate::storage::Database,
    now_unix_ms: i64,
    retention_days: i64,
    max_rows: i64,
) -> Result<u64, &'static str> {
    use reddb_client::Value;
    let cutoff = now_unix_ms.saturating_sub(retention_days.saturating_mul(24 * 60 * 60 * 1000));
    let mut deleted = database
        .remote_query(
            "DELETE FROM redrouter_request_log WHERE created_at_unix_ms < $1",
            &[Value::Int(cutoff)],
        )
        .await
        .map_err(|_| "cannot prune request log")?
        .affected;
    let boundary = database
        .remote_query(
            "SELECT created_at_unix_ms, id FROM redrouter_request_log ORDER BY created_at_unix_ms DESC, id DESC LIMIT 1 OFFSET $1",
            &[Value::Int(max_rows.saturating_sub(1).max(0))],
        )
        .await
        .map_err(|_| "cannot prune request log")?;
    if let Some(row) = boundary.rows.first() {
        let timestamp = remote_integer(row, "created_at_unix_ms")?;
        let id = remote_text(row, "id")?;
        deleted += database
            .remote_query(
                "DELETE FROM redrouter_request_log WHERE created_at_unix_ms < $1 OR (created_at_unix_ms = $1 AND id < $2)",
                &[Value::Int(timestamp), Value::Text(id.clone())],
            )
            .await
            .map_err(|_| "cannot prune request log")?
            .affected;
        database.remote_query(
            "DELETE FROM redrouter_log_export_receipts WHERE logged_ms < $1 OR (logged_ms = $1 AND log_id < $2)",
            &[Value::Int(timestamp), Value::Text(id)],
        ).await.map_err(|_| "cannot prune log export receipts")?;
    }
    database
        .remote_query(
            "DELETE FROM redrouter_log_export_receipts WHERE logged_ms < $1",
            &[Value::Int(cutoff)],
        )
        .await
        .map_err(|_| "cannot prune log export receipts")?;
    Ok(deleted)
}

/// Filters of `GET /api/admin/request-log`.
#[derive(Default, Debug)]
pub(crate) struct Query {
    pub tenant_id: Option<String>,
    pub key_id: Option<String>,
    pub request_id: Option<String>,
    pub provider_id: Option<String>,
    /// `ok` (2xx) or `error` (anything else).
    pub outcome: Option<String>,
    pub from_unix_ms: i64,
    pub to_unix_ms: i64,
    pub limit: i64,
    pub cursor: Option<String>,
}

/// A logged attempt with the usage its ledger event settled, if any.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Entry {
    pub id: String,
    pub created_at_unix_ms: i64,
    pub request_id: String,
    pub attempt: i64,
    pub tenant_id: String,
    pub key_id: String,
    pub protocol: String,
    pub requested_model: String,
    pub model: String,
    pub provider: String,
    pub provider_id: String,
    pub status: i64,
    pub error: Option<String>,
    pub duration_ms: i64,
    pub ttft_ms: Option<i64>,
    pub stream: bool,
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Usage {
    pub tokens_input: i64,
    pub tokens_output: i64,
    pub tokens_cache_read: i64,
    pub tokens_cache_creation: i64,
    pub tokens_reasoning: i64,
    /// `None` when the model had no known price.
    pub amount_usd: Option<f64>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Page {
    pub requests: Vec<Entry>,
    pub next_cursor: Option<String>,
}

fn valid_filter(value: &Option<String>) -> bool {
    value
        .as_deref()
        .is_none_or(|value| !value.is_empty() && value.len() <= 128)
}

fn encode_cursor(entry: &Entry) -> String {
    format!(
        "{}.{}",
        entry.created_at_unix_ms,
        URL_SAFE_NO_PAD.encode(entry.id.as_bytes())
    )
}

fn decode_cursor(value: Option<&str>) -> Result<Option<(i64, String)>, &'static str> {
    let Some(value) = value else {
        return Ok(None);
    };
    let invalid = "invalid request log query";
    if value.is_empty() || value.len() > 512 {
        return Err(invalid);
    }
    let (timestamp, id) = value.split_once('.').ok_or(invalid)?;
    let timestamp = timestamp.parse::<i64>().map_err(|_| invalid)?;
    let id =
        String::from_utf8(URL_SAFE_NO_PAD.decode(id).map_err(|_| invalid)?).map_err(|_| invalid)?;
    if id.is_empty() || id.len() > MAX_FIELD {
        return Err(invalid);
    }
    Ok(Some((timestamp, id)))
}

pub(crate) fn validate(query: &Query) -> Result<(), &'static str> {
    if !(valid_filter(&query.tenant_id)
        && valid_filter(&query.key_id)
        && valid_filter(&query.request_id)
        && valid_filter(&query.provider_id))
        || query
            .outcome
            .as_deref()
            .is_some_and(|outcome| !matches!(outcome, "ok" | "error"))
        || query.from_unix_ms < 0
        || query.from_unix_ms >= query.to_unix_ms
        || !(1..=MAX_PAGE).contains(&query.limit)
    {
        return Err("invalid request log query");
    }
    decode_cursor(query.cursor.as_deref())?;
    Ok(())
}

/// Newest first, `limit` rows per page, with the cursor of the next page.
/// Totals of the logged requests in a window (legacy `/api/usage/analytics`
/// summary: success rate, average latency, fallback rate and the error type
/// breakdown).
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct Summary {
    /// Distinct request ids with an attempt in the window.
    pub requests: i64,
    pub attempts: i64,
    /// Requests with an attempt that succeeded (2xx, no failure label).
    pub served_requests: i64,
    pub success_rate_pct: f64,
    /// Served requests that needed more than one attempt. The legacy counted
    /// a served model that differed from the requested one; here the attempts
    /// of a request are correlated, so the fallback is the attempt chain.
    pub fallback_requests: i64,
    pub fallback_rate_pct: f64,
    pub avg_latency_ms: i64,
    /// Over streamed attempts that forwarded a chunk; `None` when none did.
    pub avg_ttft_ms: Option<i64>,
    /// Failed attempts by failure label (`http_<status>` when unlabelled),
    /// most frequent first.
    pub errors: Vec<ErrorCount>,
}

#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct ErrorCount {
    pub error: String,
    pub count: i64,
}

/// Most error labels a summary returns.
const MAX_ERROR_LABELS: i64 = 50;

fn percent(part: i64, whole: i64) -> f64 {
    if whole <= 0 {
        return 0.0;
    }
    (part as f64 * 10_000.0 / whole as f64).round() / 100.0
}

/// The window and the tenant, key and account filters of a query (the
/// request id, outcome and cursor are listing filters).
fn push_scope(rows: &mut SqlQuery, query: &Query) {
    rows.push(" WHERE r.created_at_unix_ms >= ")
        .push_bind(query.from_unix_ms)
        .push(" AND r.created_at_unix_ms < ")
        .push_bind(query.to_unix_ms);
    for (column, value) in [
        ("r.tenant_id", &query.tenant_id),
        ("r.key_id", &query.key_id),
        ("r.provider_id", &query.provider_id),
    ] {
        if let Some(value) = value {
            rows.push(format!(" AND {column} = "))
                .push_bind(value.clone());
        }
    }
}

pub(crate) async fn summary(pool: &AnyPool, query: &Query) -> Result<Summary, &'static str> {
    validate(query)?;
    let unavailable = "request log unavailable";
    let mut totals = SqlQuery::new(
        "SELECT COUNT(*) AS requests, CAST(COALESCE(SUM(attempts), 0) AS BIGINT) AS attempts, COALESCE(SUM(served), 0) AS served, COALESCE(SUM(CASE WHEN served = 1 AND attempts > 1 THEN 1 ELSE 0 END), 0) AS fallbacks FROM (SELECT r.request_id, COUNT(*) AS attempts, MAX(CASE WHEN r.status >= 200 AND r.status < 300 AND r.error = '' THEN 1 ELSE 0 END) AS served FROM redrouter_request_log r",
    );
    push_scope(&mut totals, query);
    totals.push(" GROUP BY r.request_id) per_request");
    let totals = totals.fetch_one(pool).await.map_err(|_| unavailable)?;
    let mut latency = SqlQuery::new(
        "SELECT CAST(COALESCE(ROUND(AVG(r.duration_ms)), 0) AS BIGINT) AS avg_latency, CAST(ROUND(AVG(r.ttft_ms)) AS BIGINT) AS avg_ttft FROM redrouter_request_log r",
    );
    push_scope(&mut latency, query);
    let latency = latency.fetch_one(pool).await.map_err(|_| unavailable)?;
    let mut errors = SqlQuery::new(
        "SELECT CASE WHEN r.error = '' THEN 'http_' || CAST(r.status AS TEXT) ELSE r.error END AS label, COUNT(*) AS count FROM redrouter_request_log r",
    );
    push_scope(&mut errors, query);
    errors
        .push(" AND (r.status < 200 OR r.status >= 300 OR r.error <> '') GROUP BY label ORDER BY count DESC, label ASC LIMIT ")
        .push_bind(MAX_ERROR_LABELS);
    let errors = errors.fetch_all(pool).await.map_err(|_| unavailable)?;
    let invalid = "invalid request log";
    let integer =
        |row: &sqlx::any::AnyRow, name: &str| row.try_get::<i64, _>(name).map_err(|_| invalid);
    let requests = integer(&totals, "requests")?;
    let served_requests = integer(&totals, "served")?;
    let fallback_requests = integer(&totals, "fallbacks")?;
    Ok(Summary {
        requests,
        attempts: integer(&totals, "attempts")?,
        served_requests,
        success_rate_pct: percent(served_requests, requests),
        fallback_requests,
        fallback_rate_pct: percent(fallback_requests, requests),
        avg_latency_ms: integer(&latency, "avg_latency")?,
        avg_ttft_ms: latency
            .try_get::<Option<i64>, _>("avg_ttft")
            .map_err(|_| invalid)?,
        errors: errors
            .iter()
            .map(|row| {
                Ok(ErrorCount {
                    error: row.try_get::<String, _>("label").map_err(|_| invalid)?,
                    count: integer(row, "count")?,
                })
            })
            .collect::<Result<_, &'static str>>()?,
    })
}

/// One provider and model of the latency stats (legacy
/// `ModelLatencyStatsEntry` of `getModelLatencyStats`).
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LatencyStats {
    pub provider: String,
    pub model: String,
    /// `provider/model`.
    pub key: String,
    pub total_requests: i64,
    pub successful_requests: i64,
    /// 0 to 1.
    pub success_rate: f64,
    pub avg_latency_ms: i64,
    pub p50_latency_ms: i64,
    pub p95_latency_ms: i64,
    pub p99_latency_ms: i64,
    pub latency_std_dev: i64,
    pub avg_ttft_ms: i64,
    #[serde(rename = "avgE2ELatencyMs")]
    pub avg_e2e_latency_ms: i64,
    pub avg_tokens_per_second: f64,
}

/// The samples of one provider and model (legacy `LatencyBucket`).
#[derive(Default)]
struct LatencyBucket {
    total: i64,
    successful: i64,
    latencies: [Vec<f64>; 2],
    ttfts: [Vec<f64>; 2],
    rates: [Vec<f64>; 2],
}

/// `Math.round`.
fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

/// Legacy `percentile`: the nearest rank of a sorted sample.
fn percentile(sorted: &[f64], rank: f64) -> f64 {
    match sorted.len() {
        0 => 0.0,
        1 => sorted[0],
        length => sorted[js_round((length - 1) as f64 * rank).clamp(0, length as i64 - 1) as usize],
    }
}

/// Legacy `stdDev` (the population deviation).
fn std_dev(values: &[f64], average: f64) -> f64 {
    if values.len() <= 1 {
        return 0.0;
    }
    let variance = values
        .iter()
        .map(|value| (value - average).powi(2))
        .sum::<f64>()
        / values.len() as f64;
    variance.max(0.0).sqrt()
}

/// Most attempts the latency stats read, by default and at most.
pub(crate) const DEFAULT_LATENCY_ROWS: i64 = 10_000;
pub(crate) const MAX_LATENCY_ROWS: i64 = 50_000;

/// Legacy `getModelLatencyStats` over the newest `max_rows` attempts of
/// the window: per provider and model, the request and success counts, the
/// latency average, percentiles and deviation, the time to first chunk and
/// the generation rate (output tokens per second after the first chunk), from
/// the successful attempts when there are `min_samples` of them, else from
/// all; pairs under `min_samples` are left out.
pub(crate) async fn latency_stats(
    pool: &AnyPool,
    query: &Query,
    provider: Option<&str>,
    model: Option<&str>,
    min_samples: usize,
    max_rows: i64,
) -> Result<Vec<LatencyStats>, &'static str> {
    validate(query)?;
    if !(1..=MAX_LATENCY_ROWS).contains(&max_rows) || min_samples == 0 {
        return Err("invalid request log query");
    }
    let mut rows = SqlQuery::new(
        "SELECT r.provider, r.model, r.status, r.error, r.duration_ms, r.ttft_ms, l.tokens_output, l.tokens_reasoning FROM redrouter_request_log r LEFT JOIN redrouter_usage_ledger l ON r.usage_event_id <> '' AND l.event_id = r.usage_event_id",
    );
    push_scope(&mut rows, query);
    for (column, value) in [("r.provider", provider), ("r.model", model)] {
        if let Some(value) = value {
            rows.push(format!(" AND {column} = "))
                .push_bind(value.to_owned());
        }
    }
    rows.push(" ORDER BY r.created_at_unix_ms DESC, r.id DESC LIMIT ")
        .push_bind(max_rows);
    let rows = rows
        .fetch_all(pool)
        .await
        .map_err(|_| "request log unavailable")?;
    let invalid = "invalid request log";
    let mut buckets: Vec<((String, String), LatencyBucket)> = Vec::new();
    for row in &rows {
        let text = |name: &str| row.try_get::<String, _>(name).map_err(|_| invalid);
        let number = |name: &str| {
            row.try_get::<Option<i64>, _>(name)
                .map(|value| value.unwrap_or(0).max(0) as f64)
                .map_err(|_| invalid)
        };
        let (provider, model) = (text("provider")?, text("model")?);
        if provider.is_empty() || model.is_empty() {
            continue;
        }
        let status = row.try_get::<i64, _>("status").map_err(|_| invalid)?;
        let success = (200..300).contains(&status) && text("error")?.is_empty();
        let key = (provider, model);
        let index = match buckets.iter().position(|(known, _)| *known == key) {
            Some(index) => index,
            None => {
                buckets.push((key, LatencyBucket::default()));
                buckets.len() - 1
            }
        };
        let bucket = &mut buckets[index].1;
        bucket.total += 1;
        if success {
            bucket.successful += 1;
        }
        let latency = number("duration_ms")?;
        if latency <= 0.0 {
            continue;
        }
        let ttft = number("ttft_ms")?;
        let tokens = number("tokens_output")?.max(number("tokens_reasoning")?);
        let generation = if ttft > 0.0 && ttft < latency {
            latency - ttft
        } else {
            latency
        };
        let rate = (tokens > 0.0).then(|| tokens / (generation / 1000.0));
        for (set, include) in [(0, true), (1, success)] {
            if !include {
                continue;
            }
            bucket.latencies[set].push(latency);
            if ttft > 0.0 {
                bucket.ttfts[set].push(ttft);
            }
            if let Some(rate) = rate {
                bucket.rates[set].push(rate);
            }
        }
    }
    Ok(buckets
        .into_iter()
        .filter_map(|((provider, model), bucket)| {
            let set = usize::from(bucket.latencies[1].len() >= min_samples);
            let mut sorted = bucket.latencies[set].clone();
            if sorted.len() < min_samples {
                return None;
            }
            sorted.sort_by(f64::total_cmp);
            let average = mean(&sorted);
            Some(LatencyStats {
                key: format!("{provider}/{model}"),
                provider,
                model,
                total_requests: bucket.total,
                successful_requests: bucket.successful,
                success_rate: if bucket.total > 0 {
                    bucket.successful as f64 / bucket.total as f64
                } else {
                    0.0
                },
                avg_latency_ms: js_round(average),
                p50_latency_ms: js_round(percentile(&sorted, 0.5)),
                p95_latency_ms: js_round(percentile(&sorted, 0.95)),
                p99_latency_ms: js_round(percentile(&sorted, 0.99)),
                latency_std_dev: js_round(std_dev(&sorted, average)),
                avg_ttft_ms: js_round(mean(&bucket.ttfts[set])),
                avg_e2e_latency_ms: js_round(average),
                avg_tokens_per_second: js_round(mean(&bucket.rates[set]) * 100.0) as f64 / 100.0,
            })
        })
        .collect())
}

pub(crate) async fn list(pool: &AnyPool, query: &Query) -> Result<Page, &'static str> {
    validate(query)?;
    let cursor = decode_cursor(query.cursor.as_deref())?;
    let mut rows = SqlQuery::new(
        "SELECT r.id, r.created_at_unix_ms, r.request_id, r.attempt, r.tenant_id, r.key_id, r.protocol, r.requested_model, r.model, r.provider, r.provider_id, r.status, r.error, r.duration_ms, r.stream, r.ttft_ms, l.tokens_input, l.tokens_output, l.tokens_cache_read, l.tokens_cache_creation, l.tokens_reasoning, l.amount_microusd, l.pricing_known FROM redrouter_request_log r LEFT JOIN redrouter_usage_ledger l ON r.usage_event_id <> '' AND l.event_id = r.usage_event_id WHERE r.created_at_unix_ms >= ",
    );
    rows.push_bind(query.from_unix_ms)
        .push(" AND r.created_at_unix_ms < ")
        .push_bind(query.to_unix_ms);
    for (column, value) in [
        ("r.tenant_id", &query.tenant_id),
        ("r.key_id", &query.key_id),
        ("r.request_id", &query.request_id),
        ("r.provider_id", &query.provider_id),
    ] {
        if let Some(value) = value {
            rows.push(format!(" AND {column} = "))
                .push_bind(value.clone());
        }
    }
    match query.outcome.as_deref() {
        Some("ok") => {
            rows.push(" AND r.status >= 200 AND r.status < 300 AND r.error = ''");
        }
        Some("error") => {
            rows.push(" AND (r.status < 200 OR r.status >= 300 OR r.error <> '')");
        }
        _ => {}
    }
    if let Some((timestamp, id)) = &cursor {
        rows.push(" AND (r.created_at_unix_ms < ")
            .push_bind(*timestamp)
            .push(" OR (r.created_at_unix_ms = ")
            .push_bind(*timestamp)
            .push(" AND r.id < ")
            .push_bind(id.clone())
            .push("))");
    }
    rows.push(" ORDER BY r.created_at_unix_ms DESC, r.id DESC LIMIT ")
        .push_bind(query.limit + 1);
    let mut rows = rows
        .fetch_all(pool)
        .await
        .map_err(|_| "request log unavailable")?;
    let page_size = usize::try_from(query.limit).map_err(|_| "invalid request log query")?;
    let has_more = rows.len() > page_size;
    rows.truncate(page_size);
    let invalid = "invalid request log";
    let requests = rows
        .iter()
        .map(|row| {
            let text = |name: &str| row.try_get::<String, _>(name).map_err(|_| invalid);
            let integer = |name: &str| row.try_get::<i64, _>(name).map_err(|_| invalid);
            let optional = |name: &str| row.try_get::<Option<i64>, _>(name).map_err(|_| invalid);
            let usage = match optional("tokens_input")? {
                None => None,
                Some(tokens_input) => Some(Usage {
                    tokens_input,
                    tokens_output: optional("tokens_output")?.unwrap_or_default(),
                    tokens_cache_read: optional("tokens_cache_read")?.unwrap_or_default(),
                    tokens_cache_creation: optional("tokens_cache_creation")?.unwrap_or_default(),
                    tokens_reasoning: optional("tokens_reasoning")?.unwrap_or_default(),
                    amount_usd: (optional("pricing_known")? == Some(1)).then(|| {
                        optional("amount_microusd")
                            .ok()
                            .flatten()
                            .unwrap_or_default() as f64
                            / 1_000_000.0
                    }),
                }),
            };
            let error = text("error")?;
            Ok(Entry {
                id: text("id")?,
                created_at_unix_ms: integer("created_at_unix_ms")?,
                request_id: text("request_id")?,
                attempt: integer("attempt")?,
                tenant_id: text("tenant_id")?,
                key_id: text("key_id")?,
                protocol: text("protocol")?,
                requested_model: text("requested_model")?,
                model: text("model")?,
                provider: text("provider")?,
                provider_id: text("provider_id")?,
                status: integer("status")?,
                error: (!error.is_empty()).then_some(error),
                duration_ms: integer("duration_ms")?,
                ttft_ms: optional("ttft_ms")?,
                stream: integer("stream")? == 1,
                usage,
            })
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    let next_cursor = has_more
        .then(|| requests.last().map(encode_cursor))
        .flatten();
    Ok(Page {
        requests,
        next_cursor,
    })
}

fn remote_bind(
    sql: &mut String,
    params: &mut Vec<reddb_client::Value>,
    column: &str,
    value: reddb_client::Value,
) {
    params.push(value);
    sql.push_str(&format!(" AND {column} = ${}", params.len()));
}

fn remote_projection(columns: &[&str]) -> String {
    columns
        .iter()
        .map(|column| format!("r.{column} AS {column}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn remote_scope(query: &Query) -> (String, Vec<reddb_client::Value>) {
    use reddb_client::Value;
    let mut sql = String::from(" WHERE r.created_at_unix_ms >= $1 AND r.created_at_unix_ms < $2");
    let mut params = vec![Value::Int(query.from_unix_ms), Value::Int(query.to_unix_ms)];
    for (column, value) in [
        ("r.tenant_id", &query.tenant_id),
        ("r.key_id", &query.key_id),
        ("r.provider_id", &query.provider_id),
    ] {
        if let Some(value) = value {
            remote_bind(&mut sql, &mut params, column, Value::Text(value.clone()));
        }
    }
    (sql, params)
}

async fn remote_usage(
    database: &crate::storage::Database,
    event_ids: &[String],
) -> Result<std::collections::HashMap<String, Usage>, &'static str> {
    use reddb_client::Value;
    let mut usage = std::collections::HashMap::new();
    let mut unique = event_ids
        .iter()
        .filter(|id| !id.is_empty())
        .cloned()
        .collect::<Vec<_>>();
    unique.sort();
    unique.dedup();
    for batch in unique.chunks(64) {
        if batch.is_empty() {
            continue;
        }
        // RedDB 1.48.1 parses equality placeholders, but not placeholders in
        // IN (...); bind each id in a bounded OR expression instead.
        let where_clause = (1..=batch.len())
            .map(|index| format!("event_id = ${index}"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let sql = format!(
            "SELECT event_id, tokens_input, tokens_output, tokens_cache_read, tokens_cache_creation, tokens_reasoning, amount_microusd, pricing_known FROM redrouter_usage_ledger WHERE {where_clause}"
        );
        let params = batch.iter().cloned().map(Value::Text).collect::<Vec<_>>();
        let rows = database
            .remote_query(&sql, &params)
            .await
            .map_err(|_| "request log unavailable")?;
        for row in &rows.rows {
            let event_id = remote_text(row, "event_id")?;
            let priced = remote_integer(row, "pricing_known")? == 1;
            let amount_microusd = remote_integer(row, "amount_microusd")?;
            usage.insert(
                event_id,
                Usage {
                    tokens_input: remote_integer(row, "tokens_input")?,
                    tokens_output: remote_integer(row, "tokens_output")?,
                    tokens_cache_read: remote_integer(row, "tokens_cache_read")?,
                    tokens_cache_creation: remote_integer(row, "tokens_cache_creation")?,
                    tokens_reasoning: remote_integer(row, "tokens_reasoning")?,
                    amount_usd: priced.then_some(amount_microusd as f64 / 1_000_000.0),
                },
            );
        }
    }
    Ok(usage)
}

pub(crate) async fn list_remote(
    database: &crate::storage::Database,
    query: &Query,
) -> Result<Page, &'static str> {
    use reddb_client::Value;
    validate(query)?;
    let cursor = decode_cursor(query.cursor.as_deref())?;
    let (mut scope, mut params) = remote_scope(query);
    if let Some(request_id) = &query.request_id {
        remote_bind(
            &mut scope,
            &mut params,
            "r.request_id",
            Value::Text(request_id.clone()),
        );
    }
    match query.outcome.as_deref() {
        Some("ok") => scope.push_str(" AND r.status >= 200 AND r.status < 300 AND r.error = ''"),
        Some("error") => {
            scope.push_str(" AND (r.status < 200 OR r.status >= 300 OR r.error <> '')")
        }
        _ => {}
    }
    if let Some((timestamp, id)) = cursor {
        params.push(Value::Int(timestamp));
        let first = params.len();
        params.push(Value::Int(timestamp));
        let second = params.len();
        params.push(Value::Text(id));
        scope.push_str(&format!(
            " AND (r.created_at_unix_ms < ${first} OR (r.created_at_unix_ms = ${second} AND r.id < ${}))",
            params.len()
        ));
    }
    params.push(Value::Int(query.limit + 1));
    let projection = remote_projection(&[
        "id",
        "created_at_unix_ms",
        "request_id",
        "attempt",
        "tenant_id",
        "key_id",
        "protocol",
        "requested_model",
        "model",
        "provider",
        "provider_id",
        "status",
        "error",
        "duration_ms",
        "stream",
        "usage_event_id",
        "ttft_ms",
    ]);
    let sql = format!(
        "SELECT {projection} FROM redrouter_request_log r{scope} ORDER BY r.created_at_unix_ms DESC, r.id DESC LIMIT ${}",
        params.len()
    );
    let result = database
        .remote_query(&sql, &params)
        .await
        .map_err(|_| "request log unavailable")?;
    let page_size = usize::try_from(query.limit).map_err(|_| "invalid request log query")?;
    let has_more = result.rows.len() > page_size;
    let mut requests = Vec::with_capacity(page_size.min(result.rows.len()));
    let mut event_ids = Vec::new();
    for row in result.rows.iter().take(page_size) {
        let event_id = remote_text(row, "usage_event_id")?;
        if !event_id.is_empty() {
            event_ids.push(event_id.clone());
        }
        let error = remote_text(row, "error")?;
        requests.push((
            Entry {
                id: remote_text(row, "id")?,
                created_at_unix_ms: remote_integer(row, "created_at_unix_ms")?,
                request_id: remote_text(row, "request_id")?,
                attempt: remote_integer(row, "attempt")?,
                tenant_id: remote_text(row, "tenant_id")?,
                key_id: remote_text(row, "key_id")?,
                protocol: remote_text(row, "protocol")?,
                requested_model: remote_text(row, "requested_model")?,
                model: remote_text(row, "model")?,
                provider: remote_text(row, "provider")?,
                provider_id: remote_text(row, "provider_id")?,
                status: remote_integer(row, "status")?,
                error: (!error.is_empty()).then_some(error),
                duration_ms: remote_integer(row, "duration_ms")?,
                ttft_ms: remote_optional_integer(row, "ttft_ms")?,
                stream: remote_integer(row, "stream")? == 1,
                usage: None,
            },
            event_id,
        ));
    }
    let usage = remote_usage(database, &event_ids).await?;
    let requests = requests
        .into_iter()
        .map(|(mut entry, event_id)| {
            entry.usage = usage.get(&event_id).cloned();
            entry
        })
        .collect::<Vec<_>>();
    let next_cursor = has_more
        .then(|| requests.last().map(encode_cursor))
        .flatten();
    Ok(Page {
        requests,
        next_cursor,
    })
}

pub(crate) async fn summary_remote(
    database: &crate::storage::Database,
    query: &Query,
) -> Result<Summary, &'static str> {
    use reddb_client::Value;
    validate(query)?;
    let (scope, base_params) = remote_scope(query);
    let mut cursor: Option<(i64, String)> = None;
    let mut requests = std::collections::HashMap::<String, (i64, bool)>::new();
    let mut errors = std::collections::HashMap::<String, i64>::new();
    let (mut attempts, mut total_latency, mut ttft_count, mut total_ttft) =
        (0_i64, 0_i64, 0_i64, 0_i64);
    loop {
        let projection = remote_projection(&[
            "id",
            "created_at_unix_ms",
            "request_id",
            "status",
            "error",
            "duration_ms",
            "ttft_ms",
        ]);
        let mut sql = format!("SELECT {projection} FROM redrouter_request_log r{scope}");
        let mut params = base_params.clone();
        if let Some((timestamp, id)) = &cursor {
            params.push(Value::Int(*timestamp));
            let first = params.len();
            params.push(Value::Int(*timestamp));
            let second = params.len();
            params.push(Value::Text(id.clone()));
            sql.push_str(&format!(
                " AND (r.created_at_unix_ms < ${first} OR (r.created_at_unix_ms = ${second} AND r.id < ${}))",
                params.len()
            ));
        }
        params.push(Value::Int(500));
        sql.push_str(&format!(
            " ORDER BY r.created_at_unix_ms DESC, r.id DESC LIMIT ${}",
            params.len()
        ));
        let result = database
            .remote_query(&sql, &params)
            .await
            .map_err(|_| "request log unavailable")?;
        let count = result.rows.len();
        for row in &result.rows {
            let status = remote_integer(row, "status")?;
            let error = remote_text(row, "error")?;
            let served = (200..300).contains(&status) && error.is_empty();
            let request_id = remote_text(row, "request_id")?;
            let state = requests.entry(request_id).or_insert((0, false));
            state.0 += 1;
            state.1 |= served;
            attempts += 1;
            total_latency = total_latency.saturating_add(remote_integer(row, "duration_ms")?);
            if let Some(ttft) = remote_optional_integer(row, "ttft_ms")? {
                total_ttft = total_ttft.saturating_add(ttft);
                ttft_count += 1;
            }
            if !served {
                let label = if error.is_empty() {
                    format!("http_{status}")
                } else {
                    error
                };
                *errors.entry(label).or_default() += 1;
            }
        }
        cursor = result
            .rows
            .last()
            .map(|row| {
                Ok::<_, &'static str>((
                    remote_integer(row, "created_at_unix_ms")?,
                    remote_text(row, "id")?,
                ))
            })
            .transpose()?;
        if count < 500 {
            break;
        }
    }
    let request_count = i64::try_from(requests.len()).unwrap_or(i64::MAX);
    let served_requests =
        i64::try_from(requests.values().filter(|(_, served)| *served).count()).unwrap_or(i64::MAX);
    let fallback_requests = i64::try_from(
        requests
            .values()
            .filter(|(count, served)| *count > 1 && *served)
            .count(),
    )
    .unwrap_or(i64::MAX);
    let mut errors = errors
        .into_iter()
        .map(|(error, count)| ErrorCount { error, count })
        .collect::<Vec<_>>();
    errors.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.error.cmp(&b.error)));
    errors.truncate(MAX_ERROR_LABELS as usize);
    Ok(Summary {
        requests: request_count,
        attempts,
        served_requests,
        success_rate_pct: percent(served_requests, request_count),
        fallback_requests,
        fallback_rate_pct: percent(fallback_requests, request_count),
        avg_latency_ms: if attempts > 0 {
            (total_latency as f64 / attempts as f64).round() as i64
        } else {
            0
        },
        avg_ttft_ms: (ttft_count > 0)
            .then(|| (total_ttft as f64 / ttft_count as f64).round() as i64),
        errors,
    })
}

pub(crate) async fn latency_stats_remote(
    database: &crate::storage::Database,
    query: &Query,
    provider: Option<&str>,
    model: Option<&str>,
    min_samples: usize,
    max_rows: i64,
) -> Result<Vec<LatencyStats>, &'static str> {
    use reddb_client::Value;
    validate(query)?;
    if !(1..=MAX_LATENCY_ROWS).contains(&max_rows) || min_samples == 0 {
        return Err("invalid request log query");
    }
    let (mut scope, mut base_params) = remote_scope(query);
    for (column, value) in [("r.provider", provider), ("r.model", model)] {
        if let Some(value) = value {
            remote_bind(
                &mut scope,
                &mut base_params,
                column,
                Value::Text(value.to_owned()),
            );
        }
    }
    let mut cursor: Option<(i64, String)> = None;
    let mut remaining = max_rows;
    let mut buckets: Vec<((String, String), LatencyBucket)> = Vec::new();
    while remaining > 0 {
        let projection = remote_projection(&[
            "id",
            "created_at_unix_ms",
            "provider",
            "model",
            "status",
            "error",
            "duration_ms",
            "ttft_ms",
            "usage_event_id",
        ]);
        let mut sql = format!("SELECT {projection} FROM redrouter_request_log r{scope}");
        let mut params = base_params.clone();
        if let Some((timestamp, id)) = &cursor {
            params.push(Value::Int(*timestamp));
            let first = params.len();
            params.push(Value::Int(*timestamp));
            let second = params.len();
            params.push(Value::Text(id.clone()));
            sql.push_str(&format!(
                " AND (r.created_at_unix_ms < ${first} OR (r.created_at_unix_ms = ${second} AND r.id < ${}))",
                params.len()
            ));
        }
        let batch_size = remaining.min(500);
        params.push(Value::Int(batch_size));
        sql.push_str(&format!(
            " ORDER BY r.created_at_unix_ms DESC, r.id DESC LIMIT ${}",
            params.len()
        ));
        let result = database
            .remote_query(&sql, &params)
            .await
            .map_err(|_| "request log unavailable")?;
        let count = result.rows.len();
        let event_ids = result
            .rows
            .iter()
            .map(|row| remote_text(row, "usage_event_id"))
            .collect::<Result<Vec<_>, _>>()?;
        let usage = remote_usage(database, &event_ids).await?;
        for row in &result.rows {
            let provider = remote_text(row, "provider")?;
            let model = remote_text(row, "model")?;
            if provider.is_empty() || model.is_empty() {
                continue;
            }
            let status = remote_integer(row, "status")?;
            let success = (200..300).contains(&status) && remote_text(row, "error")?.is_empty();
            let key = (provider, model);
            let index = match buckets.iter().position(|(known, _)| *known == key) {
                Some(index) => index,
                None => {
                    buckets.push((key, LatencyBucket::default()));
                    buckets.len() - 1
                }
            };
            let bucket = &mut buckets[index].1;
            bucket.total += 1;
            if success {
                bucket.successful += 1;
            }
            let latency = remote_integer(row, "duration_ms")?.max(0) as f64;
            if latency <= 0.0 {
                continue;
            }
            let ttft = remote_optional_integer(row, "ttft_ms")?
                .unwrap_or_default()
                .max(0) as f64;
            let event_id = remote_text(row, "usage_event_id")?;
            let tokens = usage.get(&event_id).map_or(0.0, |value| {
                value.tokens_output.max(value.tokens_reasoning).max(0) as f64
            });
            let generation = if ttft > 0.0 && ttft < latency {
                latency - ttft
            } else {
                latency
            };
            let rate = (tokens > 0.0).then(|| tokens / (generation / 1000.0));
            for (set, include) in [(0, true), (1, success)] {
                if !include {
                    continue;
                }
                bucket.latencies[set].push(latency);
                if ttft > 0.0 {
                    bucket.ttfts[set].push(ttft);
                }
                if let Some(rate) = rate {
                    bucket.rates[set].push(rate);
                }
            }
        }
        cursor = result
            .rows
            .last()
            .map(|row| {
                Ok::<_, &'static str>((
                    remote_integer(row, "created_at_unix_ms")?,
                    remote_text(row, "id")?,
                ))
            })
            .transpose()?;
        remaining -= i64::try_from(count).unwrap_or(i64::MAX);
        if count < usize::try_from(batch_size).unwrap_or(500) {
            break;
        }
    }
    Ok(buckets
        .into_iter()
        .filter_map(|((provider, model), bucket)| {
            let set = usize::from(bucket.latencies[1].len() >= min_samples);
            let mut sorted = bucket.latencies[set].clone();
            if sorted.len() < min_samples {
                return None;
            }
            sorted.sort_by(f64::total_cmp);
            let average = mean(&sorted);
            Some(LatencyStats {
                key: format!("{provider}/{model}"),
                provider,
                model,
                total_requests: bucket.total,
                successful_requests: bucket.successful,
                success_rate: if bucket.total > 0 {
                    bucket.successful as f64 / bucket.total as f64
                } else {
                    0.0
                },
                avg_latency_ms: js_round(average),
                p50_latency_ms: js_round(percentile(&sorted, 0.5)),
                p95_latency_ms: js_round(percentile(&sorted, 0.95)),
                p99_latency_ms: js_round(percentile(&sorted, 0.99)),
                latency_std_dev: js_round(std_dev(&sorted, average)),
                avg_ttft_ms: js_round(mean(&bucket.ttfts[set])),
                avg_e2e_latency_ms: js_round(average),
                avg_tokens_per_second: js_round(mean(&bucket.rates[set]) * 100.0) as f64 / 100.0,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query() -> Query {
        Query {
            from_unix_ms: 0,
            to_unix_ms: 10,
            limit: 50,
            ..Query::default()
        }
    }

    #[test]
    fn long_fields_are_cut_on_a_character_boundary() {
        assert_eq!(bounded("short"), "short");
        let long = "é".repeat(200);
        let cut = bounded(&long);
        assert!(cut.len() <= MAX_FIELD && long.starts_with(&cut));
        assert_eq!(cut.chars().count(), MAX_FIELD / 2);
    }

    #[test]
    fn a_cursor_round_trips_and_garbage_is_refused() {
        let entry = Entry {
            id: "rq_1".to_owned(),
            created_at_unix_ms: 1_700_000_000_000,
            request_id: String::new(),
            attempt: 0,
            tenant_id: String::new(),
            key_id: String::new(),
            protocol: String::new(),
            requested_model: String::new(),
            model: String::new(),
            provider: String::new(),
            provider_id: String::new(),
            status: 200,
            error: None,
            duration_ms: 1,
            ttft_ms: None,
            stream: false,
            usage: None,
        };
        let cursor = encode_cursor(&entry);
        assert_eq!(
            decode_cursor(Some(&cursor)).unwrap(),
            Some((1_700_000_000_000, "rq_1".to_owned()))
        );
        for bad in ["", "nodot", "x.cnFfMQ", "1.!!!", "1."] {
            assert!(decode_cursor(Some(bad)).is_err(), "{bad}");
        }
    }

    fn attempt(id: &str, created_at_unix_ms: i64) -> Attempt {
        Attempt {
            id: id.to_owned(),
            created_at_unix_ms,
            request_id: format!("rq_{id}"),
            attempt: 0,
            tenant_id: "red".to_owned(),
            key_id: String::new(),
            protocol: "chat",
            requested_model: "m".to_owned(),
            model: "m".to_owned(),
            provider: "p".to_owned(),
            provider_id: "p".to_owned(),
            status: 200,
            error: String::new(),
            duration_ms: 1,
            ttft_ms: None,
            stream: false,
            usage_event_id: String::new(),
        }
    }

    #[tokio::test]
    async fn pruning_keeps_the_retention_window_and_the_newest_rows() {
        let database =
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap();
        let pool = database.sql_pool().unwrap();
        let day = 24 * 60 * 60 * 1000;
        let now = 100 * day;
        for (id, age_days) in [("old", 31), ("a", 3), ("b", 2), ("c", 1)] {
            insert(pool, &attempt(id, now - age_days * day))
                .await
                .unwrap();
        }
        // 30 days drops "old"; a cap of two keeps the two newest.
        assert_eq!(prune(pool, now, 30, 2).await.unwrap(), 2);
        let page = list(
            pool,
            &Query {
                from_unix_ms: 0,
                to_unix_ms: now + 1,
                limit: 10,
                ..Query::default()
            },
        )
        .await
        .unwrap();
        let ids: Vec<&str> = page
            .requests
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        assert_eq!(ids, ["c", "b"]);
        // Nothing left to prune.
        assert_eq!(prune(pool, now, 30, 2).await.unwrap(), 0);
        assert_eq!(retention(), (DEFAULT_RETENTION_DAYS, DEFAULT_MAX_ROWS));
    }

    #[tokio::test]
    async fn the_summary_counts_requests_fallbacks_latency_and_errors() {
        let database =
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap();
        let pool = database.sql_pool().unwrap();
        let row =
            |id: &str, request: &str, attempt: i64, status: u16, error: &str, duration: i64| {
                Attempt {
                    request_id: request.to_owned(),
                    attempt,
                    status,
                    error: error.to_owned(),
                    duration_ms: duration,
                    ..self::attempt(id, 1_000 + attempt)
                }
            };
        // A fallback served on its second attempt, a streamed success, a
        // rate limit and a broken stream.
        let mut streamed = row("b", "rq_b", 0, 200, "", 200);
        streamed.stream = true;
        streamed.ttft_ms = Some(40);
        for attempt in [
            row("a0", "rq_a", 0, 503, "upstream_error", 100),
            row("a1", "rq_a", 1, 200, "", 300),
            streamed,
            row("c", "rq_c", 0, 429, "rate_limited", 50),
            row("d", "rq_d", 0, 200, STREAM_INTERRUPTED, 350),
        ] {
            insert(pool, &attempt).await.unwrap();
        }
        let window = Query {
            from_unix_ms: 0,
            to_unix_ms: 10_000,
            limit: 1,
            ..Query::default()
        };
        let summary = summary(pool, &window).await.unwrap();
        assert_eq!(
            summary,
            Summary {
                requests: 4,
                attempts: 5,
                served_requests: 2,
                success_rate_pct: 50.0,
                fallback_requests: 1,
                fallback_rate_pct: 25.0,
                avg_latency_ms: 200,
                avg_ttft_ms: Some(40),
                errors: vec![
                    ErrorCount {
                        error: "rate_limited".to_owned(),
                        count: 1
                    },
                    ErrorCount {
                        error: "stream_interrupted".to_owned(),
                        count: 1
                    },
                    ErrorCount {
                        error: "upstream_error".to_owned(),
                        count: 1
                    },
                ],
            }
        );
        // An empty window.
        let empty = summary_of_nothing(pool).await;
        assert_eq!(
            (empty.requests, empty.success_rate_pct, empty.avg_ttft_ms),
            (0, 0.0, None)
        );
        assert!(empty.errors.is_empty());
    }

    async fn summary_of_nothing(pool: &AnyPool) -> Summary {
        summary(
            pool,
            &Query {
                from_unix_ms: 20_000,
                to_unix_ms: 30_000,
                limit: 1,
                ..Query::default()
            },
        )
        .await
        .unwrap()
    }

    #[test]
    fn queries_are_bounded() {
        assert!(validate(&query()).is_ok());
        let cases: [fn(&mut Query); 6] = [
            |q| q.limit = 0,
            |q| q.limit = MAX_PAGE + 1,
            |q| q.to_unix_ms = q.from_unix_ms,
            |q| q.outcome = Some("maybe".to_owned()),
            |q| q.key_id = Some(String::new()),
            |q| q.cursor = Some("bad".to_owned()),
        ];
        for case in cases {
            let mut q = query();
            case(&mut q);
            assert!(validate(&q).is_err(), "{q:?}");
        }
        let mut ok = query();
        ok.outcome = Some("error".to_owned());
        ok.request_id = Some("rq".to_owned());
        assert!(validate(&ok).is_ok());
    }

    #[tokio::test]
    async fn latency_stats_follow_the_legacy_buckets() {
        let database =
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap();
        let pool = database.sql_pool().unwrap();
        let row = |id: &str, model: &str, status: u16, duration: i64, ttft: Option<i64>| Attempt {
            model: model.to_owned(),
            status,
            duration_ms: duration,
            ttft_ms: ttft,
            ..attempt(id, 1_000)
        };
        for attempt in [
            row("a", "m", 200, 100, Some(40)),
            row("b", "m", 200, 300, None),
            row("c", "m", 200, 200, Some(60)),
            row("d", "m", 503, 1_000, None),
            row("e", "other", 500, 50, None),
            row("f", "other", 200, 0, None),
        ] {
            insert(pool, &attempt).await.unwrap();
        }
        let window = Query {
            from_unix_ms: 0,
            to_unix_ms: 10_000,
            limit: 1,
            ..Query::default()
        };
        let stats = latency_stats(pool, &window, None, None, 1, DEFAULT_LATENCY_ROWS)
            .await
            .unwrap();
        assert_eq!(stats.len(), 2);
        let m = stats.iter().find(|entry| entry.model == "m").unwrap();
        assert_eq!(m.key, "p/m");
        assert_eq!((m.total_requests, m.successful_requests), (4, 3));
        assert_eq!(m.success_rate, 0.75);
        // The successful samples: 100, 200 and 300 ms.
        assert_eq!(m.avg_latency_ms, 200);
        assert_eq!(m.p50_latency_ms, 200);
        assert_eq!(m.p95_latency_ms, 300);
        assert_eq!(m.latency_std_dev, 82);
        assert_eq!(m.avg_ttft_ms, 50);
        assert_eq!(m.avg_tokens_per_second, 0.0);
        // "other" has no successful sample with a duration: all samples.
        let other = stats.iter().find(|entry| entry.model == "other").unwrap();
        assert_eq!((other.total_requests, other.avg_latency_ms), (2, 50));
        assert!(
            latency_stats(pool, &window, None, None, 2, DEFAULT_LATENCY_ROWS)
                .await
                .unwrap()
                .iter()
                .all(|entry| entry.model == "m")
        );
        assert!(
            latency_stats(pool, &window, None, Some("other"), 1, DEFAULT_LATENCY_ROWS)
                .await
                .unwrap()
                .iter()
                .all(|entry| entry.model == "other")
        );
        assert!(latency_stats(pool, &window, None, None, 1, 0)
            .await
            .is_err());
    }
}
