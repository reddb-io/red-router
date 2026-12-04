//! The OpenAI Batch API (legacy `src/lib/db/batches.ts`,
//! `open-sse/services/batchProcessor.ts` and the `/v1/batches` routes).
//!
//! A batch reads a JSONL input file of the caller (`files_api.rs`), runs
//! every line through the ordinary proxy path as the client key that created
//! it, and writes the answers and the failures to `batch_output` files. The
//! legacy processor presents the key's stored secret; native keys keep only
//! a hash, so each line carries an in-process `BatchPrincipal` extension that
//! no HTTP client can set, and the proxy resolves that key's live policy
//! (a disabled or revoked key fails every remaining line). Lines are
//! checkpointed: after a restart a batch resumes, and a line interrupted
//! before its answer was recorded is an error rather than a replay. At most
//! `BATCH_MAX_CONCURRENT` batches (default 1) run at once.
use super::files_api::{Caller, FileRefusal};
use super::*;
use crate::usage_store::{Dialect, Query, Session, UsageRow};
use axum::body::Bytes;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;
use tower::ServiceExt;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_batches (id TEXT PRIMARY KEY, owner TEXT NOT NULL, tenant_id TEXT NOT NULL, endpoint TEXT NOT NULL, completion_window TEXT NOT NULL, status TEXT NOT NULL, input_file_id TEXT NOT NULL, output_file_id TEXT, error_file_id TEXT, created_at BIGINT NOT NULL, in_progress_at BIGINT, expires_at BIGINT, finalizing_at BIGINT, completed_at BIGINT, failed_at BIGINT, expired_at BIGINT, cancelling_at BIGINT, cancelled_at BIGINT, total BIGINT NOT NULL, completed BIGINT NOT NULL, failed BIGINT NOT NULL, metadata TEXT, errors TEXT, model TEXT, usage TEXT, output_expires_after_seconds BIGINT, output_expires_after_anchor TEXT)";
pub(crate) const CREATE_OWNER_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_batches_owner ON redrouter_batches (owner, created_at)";
pub(crate) const CREATE_ITEMS: &str = "CREATE TABLE IF NOT EXISTS redrouter_batch_items (batch_id TEXT NOT NULL, line_number BIGINT NOT NULL, custom_id TEXT, status TEXT NOT NULL, result TEXT, error TEXT, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, PRIMARY KEY (batch_id, line_number))";

pub(crate) const CREATE_BATCH_WORKERS: &str = "CREATE TABLE IF NOT EXISTS redrouter_batch_workers (batch_id TEXT PRIMARY KEY, holder TEXT NOT NULL, lease_until BIGINT NOT NULL)";
pub(crate) const REDDB_SCHEMA: [&str; 5] = [
    CREATE_BATCH_WORKERS,
    "CREATE TABLE IF NOT EXISTS redrouter_batches (id TEXT PRIMARY KEY, owner TEXT NOT NULL, tenant_id TEXT NOT NULL, endpoint TEXT NOT NULL, completion_window TEXT NOT NULL, status TEXT NOT NULL, input_file_id TEXT NOT NULL, output_file_id TEXT, error_file_id TEXT, recorded_at BIGINT NOT NULL, in_progress_at BIGINT, expires_at BIGINT, finalizing_at BIGINT, completed_at BIGINT, failed_at BIGINT, expired_at BIGINT, cancelling_at BIGINT, cancelled_at BIGINT, total BIGINT NOT NULL, completed BIGINT NOT NULL, failed BIGINT NOT NULL, batch_metadata TEXT, errors TEXT, model TEXT, usage TEXT, output_expires_after_seconds BIGINT, output_expires_after_anchor TEXT)",
    "CREATE INDEX IF NOT EXISTS redrouter_batches_owner ON redrouter_batches (owner, recorded_at, id)",
    "CREATE TABLE IF NOT EXISTS redrouter_batch_items (record_id TEXT PRIMARY KEY, batch_id TEXT NOT NULL, line_number BIGINT NOT NULL, custom_id TEXT, status TEXT NOT NULL, result TEXT, error TEXT, recorded_at BIGINT NOT NULL, checkpoint_at BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS redrouter_batch_items_parent ON redrouter_batch_items (batch_id, line_number)",
];

fn batch_time(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Red {
        "recorded_at"
    } else {
        "created_at"
    }
}

fn batch_metadata(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Red {
        "batch_metadata"
    } else {
        "metadata"
    }
}

fn batch_columns(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Red {
        r#"id, owner, tenant_id, endpoint, completion_window, status, input_file_id, output_file_id, error_file_id, recorded_at AS "created_at", in_progress_at, expires_at, finalizing_at, completed_at, failed_at, expired_at, cancelling_at, cancelled_at, total, completed, failed, batch_metadata AS "metadata", errors, model, usage, output_expires_after_seconds, output_expires_after_anchor"#
    } else {
        BATCH_COLUMNS
    }
}

/// Legacy `SUPPORTED_BATCH_ENDPOINTS`.
const LEGACY_ENDPOINTS: [&str; 7] = [
    "/v1/responses",
    "/v1/chat/completions",
    "/v1/embeddings",
    "/v1/completions",
    "/v1/moderations",
    "/v1/images/generations",
    "/v1/videos/generations",
];
const DEFAULT_BATCH_EXPIRATION_SECONDS: i64 = 30 * 24 * 60 * 60;
const DEFAULT_LIST_LIMIT: u64 = 20;
const MAX_LIST_LIMIT: u64 = 100;
/// Legacy `BATCH_ITEM_DISPATCH_TIMEOUT_MS`.
const ITEM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const MAX_ITEM_ATTEMPTS: u32 = 200;

fn env_number(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

/// Legacy `BATCH_MAX_CONCURRENT` (default one batch at a time).
static RUNNING: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| {
    tokio::sync::Semaphore::new(usize::try_from(env_number("BATCH_MAX_CONCURRENT", 1)).unwrap_or(1))
});

/// The batches this process is running, so a resume never starts a second
/// runner for the same batch.
static ACTIVE: LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(Default::default);

/// Removes a batch from `ACTIVE` when its runner ends.
struct ActiveGuard(String);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            active.remove(&self.0);
        }
    }
}

/// The client key a batch line runs as (an in-process request extension).
#[derive(Clone, Debug)]
pub(crate) struct BatchPrincipal(pub(crate) Arc<str>);

fn unavailable() -> FileRefusal {
    FileRefusal(StatusCode::SERVICE_UNAVAILABLE, "Batch storage unavailable")
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

fn hex_id(prefix: &str) -> String {
    let id = random_uuid_v4().unwrap_or_default().replace('-', "");
    format!("{prefix}{id}")
}

/// A stored batch (legacy `BatchRecord`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Batch {
    pub(crate) id: String,
    pub(crate) owner: String,
    pub(crate) tenant_id: String,
    pub(crate) endpoint: String,
    pub(crate) completion_window: String,
    pub(crate) status: String,
    pub(crate) input_file_id: String,
    pub(crate) output_file_id: Option<String>,
    pub(crate) error_file_id: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) in_progress_at: Option<i64>,
    pub(crate) expires_at: Option<i64>,
    pub(crate) finalizing_at: Option<i64>,
    pub(crate) completed_at: Option<i64>,
    pub(crate) failed_at: Option<i64>,
    pub(crate) expired_at: Option<i64>,
    pub(crate) cancelling_at: Option<i64>,
    pub(crate) cancelled_at: Option<i64>,
    pub(crate) total: i64,
    pub(crate) completed: i64,
    pub(crate) failed: i64,
    pub(crate) metadata: Option<Value>,
    pub(crate) errors: Option<Value>,
    pub(crate) model: Option<String>,
    pub(crate) usage: Option<Value>,
    pub(crate) output_expires_after_seconds: Option<i64>,
    pub(crate) output_expires_after_anchor: Option<String>,
}

const BATCH_COLUMNS: &str = "id, owner, tenant_id, endpoint, completion_window, status, input_file_id, output_file_id, error_file_id, created_at, in_progress_at, expires_at, finalizing_at, completed_at, failed_at, expired_at, cancelling_at, cancelled_at, total, completed, failed, metadata, errors, model, usage, output_expires_after_seconds, output_expires_after_anchor";

fn json_column(value: Option<String>) -> Option<Value> {
    value.and_then(|text| serde_json::from_str(&text).ok())
}

impl Batch {
    fn from_row(row: &UsageRow) -> Result<Self, &'static str> {
        Ok(Self {
            id: row.get("id")?,
            owner: row.get("owner")?,
            tenant_id: row.get("tenant_id")?,
            endpoint: row.get("endpoint")?,
            completion_window: row.get("completion_window")?,
            status: row.get("status")?,
            input_file_id: row.get("input_file_id")?,
            output_file_id: row.get("output_file_id")?,
            error_file_id: row.get("error_file_id")?,
            created_at: row.get("created_at")?,
            in_progress_at: row.get("in_progress_at")?,
            expires_at: row.get("expires_at")?,
            finalizing_at: row.get("finalizing_at")?,
            completed_at: row.get("completed_at")?,
            failed_at: row.get("failed_at")?,
            expired_at: row.get("expired_at")?,
            cancelling_at: row.get("cancelling_at")?,
            cancelled_at: row.get("cancelled_at")?,
            total: row.get("total")?,
            completed: row.get("completed")?,
            failed: row.get("failed")?,
            metadata: json_column(row.get("metadata")?),
            errors: json_column(row.get("errors")?),
            model: row.get("model")?,
            usage: json_column(row.get("usage")?),
            output_expires_after_seconds: row.get("output_expires_after_seconds")?,
            output_expires_after_anchor: row.get("output_expires_after_anchor")?,
        })
    }

    /// Legacy `formatBatchResponse` (a zero time reads as null, as `||`).
    pub(crate) fn view(&self) -> Value {
        let time = |value: Option<i64>| value.filter(|value| *value != 0);
        json!({
            "id": self.id,
            "object": "batch",
            "endpoint": self.endpoint,
            "errors": self.errors,
            "input_file_id": self.input_file_id,
            "completion_window": self.completion_window,
            "status": self.status,
            "output_file_id": self.output_file_id,
            "error_file_id": self.error_file_id,
            "created_at": self.created_at,
            "in_progress_at": time(self.in_progress_at),
            "expires_at": time(self.expires_at),
            "finalizing_at": time(self.finalizing_at),
            "completed_at": time(self.completed_at),
            "failed_at": time(self.failed_at),
            "expired_at": time(self.expired_at),
            "cancelling_at": time(self.cancelling_at),
            "cancelled_at": time(self.cancelled_at),
            "request_counts": {
                "total": self.total,
                "completed": self.completed,
                "failed": self.failed,
            },
            "metadata": self.metadata,
            "model": self.model,
            "usage": self.usage,
        })
    }

    /// Legacy `getBatchOutputExpiresAt`.
    fn output_expires_at(&self) -> Option<i64> {
        if self.output_expires_after_anchor.as_deref() == Some("created_at") {
            if let Some(seconds) = self
                .output_expires_after_seconds
                .filter(|seconds| *seconds > 0)
            {
                return Some(self.created_at + seconds);
            }
        }
        [
            self.completed_at,
            self.failed_at,
            self.cancelled_at,
            self.expired_at,
        ]
        .into_iter()
        .flatten()
        .find(|time| *time != 0)
        .map(|time| time + DEFAULT_BATCH_EXPIRATION_SECONDS)
    }
}

/// One input line (legacy `BatchRequestItem`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    pub(crate) line_number: i64,
    pub(crate) custom_id: Option<String>,
    pub(crate) body: Map<String, Value>,
}

/// The non-empty trimmed lines of an input file.
fn input_lines(content: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(content)
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Legacy `parseBatchItems`.
pub(crate) fn parse_items(content: &[u8], endpoint: &str) -> Result<Vec<Item>, String> {
    let mut items = Vec::new();
    for (index, line) in input_lines(content).iter().enumerate() {
        let number = index + 1;
        let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(line) else {
            // A JSON scalar parses in the legacy router, then fails the body check.
            return Err(match serde_json::from_str::<Value>(line) {
                Ok(_) => format!("Line {number} must include a JSON object body"),
                Err(_) => format!("Line {number} is not valid JSON"),
            });
        };
        let method = match parsed.get("method") {
            None | Some(Value::Null) => "POST".to_owned(),
            Some(Value::String(method)) if method.is_empty() => "POST".to_owned(),
            Some(Value::String(method)) => method.to_uppercase(),
            Some(other) => other.to_string().to_uppercase(),
        };
        if method != "POST" {
            return Err(format!(
                "Line {number} uses unsupported method {method}; only POST is supported"
            ));
        }
        if parsed.get("url").and_then(Value::as_str) != Some(endpoint) {
            let url = match parsed.get("url") {
                None => "undefined".to_owned(),
                Some(Value::String(url)) => url.clone(),
                Some(other) => other.to_string(),
            };
            return Err(format!(
                "Line {number} url {url} does not match batch endpoint {endpoint}"
            ));
        }
        let Some(Value::Object(body)) = parsed.get("body") else {
            return Err(format!("Line {number} must include a JSON object body"));
        };
        items.push(Item {
            line_number: number as i64,
            custom_id: parsed
                .get("custom_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            body: body.clone(),
        });
    }
    Ok(items)
}

/// Legacy `buildRequestBody`: chat-style endpoints never stream.
pub(crate) fn request_body(endpoint: &str, body: &Map<String, Value>) -> Value {
    let mut body = body.clone();
    if !matches!(endpoint, "/v1/embeddings" | "/v1/images/generations") {
        body.insert("stream".to_owned(), Value::Bool(false));
    }
    Value::Object(body)
}

/// Legacy `getBackoffDelayMs`: `base * 2^attempt`, capped, with ±20% jitter.
fn backoff_ms(attempt: u32) -> u64 {
    let base = env_number("BATCH_BACKOFF_BASE_MS", 5_000);
    let max = env_number("BATCH_BACKOFF_MAX_MS", 3_600_000);
    let exponential = base.saturating_mul(1_u64 << attempt.min(40)).min(max);
    let mut random = [0_u8; 2];
    let _ = getrandom::fill(&mut random);
    let jitter = 0.8 + f64::from(u16::from_le_bytes(random)) / f64::from(u16::MAX) * 0.4;
    (exponential as f64 * jitter) as u64
}

/// Legacy `getRetryDelayMs`: `Retry-After` seconds (an HTTP date is not
/// parsed here and falls back to the backoff).
fn retry_after_ms(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    value
        .parse::<f64>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(|seconds| (seconds * 1000.0) as u64)
}

/// Legacy `applyItemResult`: whether an answer counts as a success.
fn succeeded(status: u16, body: &Value) -> bool {
    status < 400 && body.get("error").is_none_or(Value::is_null)
}

/// Each line's checkpoint: its status, recorded answer and recorded error.
type Checkpoints = std::collections::HashMap<i64, (String, Option<Value>, Option<Value>)>;

/// The progress of a running batch (legacy `createBatchState`).
#[derive(Default)]
struct Progress {
    results: Vec<Value>,
    errors: Vec<Value>,
    completed: i64,
    failed: i64,
    input_tokens: i64,
    output_tokens: i64,
    reasoning_tokens: i64,
    model: Option<String>,
}

fn number(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_f64).map(|value| value as i64)
}

impl Progress {
    fn apply_result(&mut self, status: u16, body: &Value) {
        if !succeeded(status, body) {
            self.failed += 1;
            return;
        }
        self.completed += 1;
        if let Some(usage) = body.get("usage").filter(|usage| usage.is_object()) {
            // Legacy `a || b || 0`: a zero falls through.
            let pick = |first: &str, second: &str| {
                number(usage.get(first))
                    .filter(|value| *value != 0)
                    .or_else(|| number(usage.get(second)))
                    .unwrap_or(0)
            };
            self.input_tokens += pick("prompt_tokens", "input_tokens");
            self.output_tokens += pick("completion_tokens", "output_tokens");
            self.reasoning_tokens +=
                number(usage.pointer("/completion_tokens_details/reasoning_tokens")).unwrap_or(0);
        }
        if self.model.is_none() {
            self.model = body.get("model").and_then(Value::as_str).map(str::to_owned);
        }
    }

    fn usage(input: i64, output: i64, reasoning: i64) -> Value {
        json!({
            "input_tokens": input,
            "output_tokens": output,
            "total_tokens": input + output,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": reasoning},
        })
    }
}

impl ControlPlane {
    async fn batch_session(&self) -> Result<Session, FileRefusal> {
        Session::read(&self.0.database)
            .await
            .map_err(|_| unavailable())
    }

    pub(crate) async fn stored_batch(&self, id: &str) -> Result<Option<Batch>, FileRefusal> {
        let mut db = self.batch_session().await?;
        Query::new(format!(
            "SELECT {} FROM redrouter_batches WHERE id=$1",
            batch_columns(db.dialect())
        ))
        .bind(id)
        .fetch_optional(&mut db)
        .await
        .and_then(|row| row.as_ref().map(Batch::from_row).transpose())
        .map_err(|_| unavailable())
    }

    async fn set_batch_fields(
        &self,
        id: &str,
        fields: &[(&str, Value)],
    ) -> Result<(), FileRefusal> {
        self.update_batch_fields(id, fields, &[]).await.map(|_| ())
    }

    async fn update_batch_fields(
        &self,
        id: &str,
        fields: &[(&str, Value)],
        expected: &[&str],
    ) -> Result<bool, FileRefusal> {
        let mut db = self.batch_session().await?;
        let mut query = Query::new("UPDATE redrouter_batches SET ");
        for (index, (column, value)) in fields.iter().enumerate() {
            if index > 0 {
                query.push(", ");
            }
            query.push(column).push("=");
            match value {
                Value::Null => {
                    query.push("NULL");
                }
                Value::Number(number) => {
                    query.push_bind(number.as_i64().ok_or_else(unavailable)?);
                }
                Value::String(text) => {
                    query.push_bind(text);
                }
                other => {
                    query.push_bind(other.to_string());
                }
            }
        }
        query.push(" WHERE id=").push_bind(id);
        if !expected.is_empty() {
            // RedDB accepts bound equality predicates in this position.
            query.push(" AND (");
            for (index, status) in expected.iter().enumerate() {
                if index > 0 {
                    query.push(" OR ");
                }
                query.push("status=").push_bind(*status);
            }
            query.push(")");
        }
        query
            .execute(&mut db)
            .await
            .map(|rows| rows == 1)
            .map_err(|_| unavailable())
    }

    async fn fail_batch(&self, id: &str, reason: &str) {
        let _ = self
            .update_batch_fields(
                id,
                &[
                    ("status", json!("failed")),
                    ("failed_at", json!(now_secs())),
                    ("errors", json!([{ "message": reason }]).to_string().into()),
                ],
                &["validating", "in_progress", "finalizing"],
            )
            .await;
    }

    async fn checkpoint_items(&self, batch_id: &str, items: &[Item]) -> Result<(), FileRefusal> {
        let mut db = self.batch_session().await?;
        let now = now_secs();
        for item in items {
            let sql = if db.dialect() == Dialect::Red {
                Query::new("INSERT INTO redrouter_batch_items (record_id,batch_id,line_number,custom_id,status,recorded_at,checkpoint_at) VALUES ($1,$2,$3,$4,'pending',$5,$6) ON CONFLICT (record_id) DO NOTHING")
                    .bind(format!("{batch_id}:{}", item.line_number))
            } else {
                Query::new("INSERT INTO redrouter_batch_items (batch_id,line_number,custom_id,status,created_at,updated_at) VALUES ($1,$2,$3,'pending',$4,$5) ON CONFLICT (batch_id,line_number) DO NOTHING")
            };
            sql.bind(batch_id)
                .bind(item.line_number)
                .bind(item.custom_id.as_deref())
                .bind(now)
                .bind(now)
                .execute(&mut db)
                .await
                .map_err(|_| unavailable())?;
        }
        Ok(())
    }

    async fn item_checkpoints(&self, batch_id: &str) -> Result<Checkpoints, FileRefusal> {
        let mut db = self.batch_session().await?;
        let rows = Query::new(
            "SELECT line_number,status,result,error FROM redrouter_batch_items WHERE batch_id=$1",
        )
        .bind(batch_id)
        .fetch_all(&mut db)
        .await
        .map_err(|_| unavailable())?;
        rows.into_iter()
            .map(|row| {
                let read = || {
                    Ok((
                        row.get("line_number")?,
                        (
                            row.get("status")?,
                            json_column(row.get("result")?),
                            json_column(row.get("error")?),
                        ),
                    ))
                };
                read().map_err(|_: &'static str| unavailable())
            })
            .collect()
    }

    async fn mark_item(
        &self,
        batch_id: &str,
        line: i64,
        status: &str,
        result: Option<&Value>,
        error: Option<&Value>,
    ) -> Result<bool, FileRefusal> {
        let mut db = self.batch_session().await?;
        let clock = if db.dialect() == Dialect::Red {
            "checkpoint_at"
        } else {
            "updated_at"
        };
        let expected = if status == "processing" {
            "pending"
        } else {
            "processing"
        };
        Query::new(format!(
            "UPDATE redrouter_batch_items SET status=$1,result=$2,error=$3,{clock}=$4 WHERE batch_id=$5 AND line_number=$6 AND status=$7"
        ))
        .bind(status)
        .bind(result.map(Value::to_string))
        .bind(error.map(Value::to_string))
        .bind(now_secs())
        .bind(batch_id)
        .bind(line)
        .bind(expected)
        .execute(&mut db).await.map(|rows| rows == 1).map_err(|_| unavailable())
    }

    /// Legacy `createSuccessFile` and `createErrorFile`.
    async fn write_output_file(
        &self,
        batch: &Batch,
        suffix: &str,
        entries: &[Value],
    ) -> Result<Option<String>, FileRefusal> {
        if entries.is_empty() {
            return Ok(None);
        }
        let content = entries
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let caller = Caller {
            owner: batch.owner.clone(),
            tenant_id: batch.tenant_id.clone(),
            instance: false,
        };
        let file = self
            .create_file(
                &caller,
                &format!("batch_{}_{suffix}.jsonl", batch.id),
                "batch_output",
                "",
                content.as_bytes(),
                batch.output_expires_at(),
            )
            .await?;
        Ok(Some(file.id))
    }

    /// Legacy `finalizeBatch`.
    async fn finalize_batch(&self, batch_id: &str, progress: Progress) -> Result<(), FileRefusal> {
        let Some(current) = self.stored_batch(batch_id).await? else {
            return Ok(());
        };
        if current.status == "cancelling" {
            return self.finish_cancelling_batch(batch_id).await;
        }
        if !self
            .update_batch_fields(
                batch_id,
                &[
                    ("status", json!("finalizing")),
                    ("finalizing_at", json!(now_secs())),
                ],
                &["in_progress", "finalizing"],
            )
            .await?
        {
            return self.finish_cancelling_batch(batch_id).await;
        }
        let status_of = |result: &Value| {
            result
                .pointer("/response/status_code")
                .and_then(Value::as_u64)
                .map(|status| status as u16)
        };
        let body_of = |result: &Value| {
            result
                .pointer("/response/body")
                .cloned()
                .unwrap_or(Value::Null)
        };
        let (successes, failures): (Vec<Value>, Vec<Value>) =
            progress.results.iter().cloned().partition(|result| {
                status_of(result).is_some_and(|status| succeeded(status, &body_of(result)))
            });
        let completed = successes.len() as i64;
        let failed = (failures.len() + progress.errors.len()) as i64;
        let total = if current.total != 0 {
            current.total
        } else {
            completed + failed
        };
        // Legacy usage aggregation: `a ?? b ?? c ?? 0` over every answer.
        let (mut input, mut output, mut reasoning) = (0, 0, 0);
        for result in &progress.results {
            let Some(usage) = result.pointer("/response/body/usage") else {
                continue;
            };
            input += number(usage.get("prompt_tokens"))
                .or_else(|| number(usage.get("input_tokens")))
                .or_else(|| number(usage.get("total_tokens")))
                .unwrap_or(0);
            output += number(usage.get("completion_tokens")).unwrap_or(0);
            reasoning +=
                number(usage.pointer("/completion_tokens_details/reasoning_tokens")).unwrap_or(0);
        }
        let model = progress
            .results
            .iter()
            .find_map(|result| {
                result
                    .pointer("/response/body/model")
                    .and_then(Value::as_str)
            })
            .map(str::to_owned)
            .or(current.model.clone());
        let completion = now_secs();
        self.set_batch_fields(
            batch_id,
            &[
                ("total", json!(total)),
                ("completed", json!(completed)),
                ("failed", json!(failed)),
                ("model", model.map_or(Value::Null, Value::String)),
                (
                    "usage",
                    Progress::usage(input, output, reasoning).to_string().into(),
                ),
                ("completed_at", json!(completion)),
            ],
        )
        .await?;
        let batch = self.stored_batch(batch_id).await?.unwrap_or(current);
        let output_file = self.write_output_file(&batch, "output", &successes).await?;
        let mut error_entries = failures;
        error_entries.extend(progress.errors.iter().map(|error| {
            json!({
                "id": hex_id("batch_req_"),
                "custom_id": error["custom_id"],
                "response": null,
                "error": {"message": error["error"], "type": "batch_process_error"},
            })
        }));
        let error_file = match self
            .write_output_file(&batch, "error", &error_entries)
            .await
        {
            Ok(id) => id,
            Err(error) => {
                if let Some(id) = &output_file {
                    let _ = self.retire_stored_file(id, Some(&batch.owner)).await;
                }
                return Err(error);
            }
        };
        if !self
            .update_batch_fields(
                batch_id,
                &[
                    ("status", json!("completed")),
                    ("completed_at", json!(now_secs())),
                    ("output_file_id", json!(output_file)),
                    ("error_file_id", json!(error_file)),
                ],
                &["finalizing"],
            )
            .await?
        {
            for id in [output_file, error_file].into_iter().flatten() {
                self.retire_stored_file(&id, Some(&batch.owner)).await?;
            }
            return self.finish_cancelling_batch(batch_id).await;
        }
        Ok(())
    }

    async fn finish_cancelling_batch(&self, id: &str) -> Result<(), FileRefusal> {
        self.update_batch_fields(
            id,
            &[
                ("status", json!("cancelled")),
                ("cancelled_at", json!(now_secs())),
            ],
            &["cancelling"],
        )
        .await
        .map(|_| ())
    }

    async fn batch_cancelled(&self, batch_id: &str) -> bool {
        match self.stored_batch(batch_id).await {
            Ok(Some(batch)) => matches!(batch.status.as_str(), "cancelling" | "cancelled"),
            _ => true,
        }
    }
}

/// Send one line through the proxy as the batch's client key, retrying a
/// 429, 502 or 504 like the legacy `processSingleItemWithRetry` (up to the
/// legacy 24 hours and 200 attempts).
async fn dispatch(
    router: &axum::Router,
    endpoint: &str,
    owner: &Arc<str>,
    body: &Value,
) -> Result<(u16, Value), String> {
    let deadline = std::time::Instant::now()
        + std::time::Duration::from_millis(env_number("BATCH_RETRY_DURATION_MS", 86_400_000));
    let mut attempt = 1;
    loop {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(endpoint)
            .header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .map_err(|error| error.to_string())?;
        request
            .extensions_mut()
            .insert(BatchPrincipal(owner.clone()));
        let response =
            match tokio::time::timeout(ITEM_TIMEOUT, router.clone().oneshot(request)).await {
                Ok(Ok(response)) => response,
                Ok(Err(never)) => match never {},
                Err(_) => {
                    return Err(format!(
                        "Error: Batch item dispatch ({endpoint}) timed out after {}ms",
                        ITEM_TIMEOUT.as_millis()
                    ))
                }
            };
        let status = response.status().as_u16();
        if matches!(status, 429 | 502 | 504)
            && attempt < MAX_ITEM_ATTEMPTS
            && std::time::Instant::now() < deadline
        {
            let delay = retry_after_ms(response.headers()).unwrap_or_else(|| backoff_ms(attempt));
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            attempt += 1;
            continue;
        }
        let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024)
            .await
            .map_err(|error| error.to_string())?;
        let body = serde_json::from_slice::<Value>(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        return Ok((status, body));
    }
}

const BATCH_LEASE_SECS: i64 = 45;
const BATCH_LEASE_HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(10);

struct BatchHeartbeat {
    alive: Arc<std::sync::atomic::AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl BatchHeartbeat {
    fn alive(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl Drop for BatchHeartbeat {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ControlPlane {
    async fn claim_batch_worker(&self, batch_id: &str, holder: &str) -> Result<bool, FileRefusal> {
        let mut db = self.batch_session().await?;
        let now = now_secs();
        let inserted = Query::new("INSERT INTO redrouter_batch_workers (batch_id,holder,lease_until) VALUES ($1,$2,$3) ON CONFLICT (batch_id) DO NOTHING")
            .bind(batch_id).bind(holder).bind(now + BATCH_LEASE_SECS)
            .execute(&mut db).await.map_err(|_| unavailable())?;
        if inserted == 1 {
            return Ok(true);
        }
        Query::new("UPDATE redrouter_batch_workers SET holder=$1,lease_until=$2 WHERE batch_id=$3 AND lease_until<=$4")
            .bind(holder).bind(now + BATCH_LEASE_SECS).bind(batch_id).bind(now)
            .execute(&mut db).await.map(|rows| rows == 1).map_err(|_| unavailable())
    }

    async fn renew_batch_worker(&self, batch_id: &str, holder: &str) -> Result<bool, FileRefusal> {
        let mut db = self.batch_session().await?;
        let now = now_secs();
        Query::new("UPDATE redrouter_batch_workers SET lease_until=$1 WHERE batch_id=$2 AND holder=$3 AND lease_until>$4")
            .bind(now + BATCH_LEASE_SECS).bind(batch_id).bind(holder).bind(now)
            .execute(&mut db).await.map(|rows| rows == 1).map_err(|_| unavailable())
    }

    async fn release_batch_worker(&self, batch_id: &str, holder: &str) {
        if let Ok(mut db) = self.batch_session().await {
            let _ =
                Query::new("DELETE FROM redrouter_batch_workers WHERE batch_id=$1 AND holder=$2")
                    .bind(batch_id)
                    .bind(holder)
                    .execute(&mut db)
                    .await;
        }
    }

    fn maintain_batch_worker(&self, batch_id: String, holder: String) -> BatchHeartbeat {
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let shared = alive.clone();
        let control = self.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(BATCH_LEASE_HEARTBEAT).await;
                if !matches!(
                    control.renew_batch_worker(&batch_id, &holder).await,
                    Ok(true)
                ) {
                    shared.store(false, std::sync::atomic::Ordering::Release);
                    return;
                }
            }
        });
        BatchHeartbeat { alive, task }
    }
}

/// Run (or resume) one batch to its end (legacy `startBatch`,
/// `processBatchItems` and `finalizeBatch`).
pub(crate) async fn run_batch(state: ProxyState, control: ControlPlane, batch_id: String) {
    let fresh = ACTIVE
        .lock()
        .is_ok_and(|mut active| active.insert(batch_id.clone()));
    if !fresh {
        return;
    }
    let _active = ActiveGuard(batch_id.clone());
    let Ok(_permit) = RUNNING.acquire().await else {
        return;
    };
    let Ok(holder) = random_uuid_v4() else { return };
    if !matches!(
        control.claim_batch_worker(&batch_id, &holder).await,
        Ok(true)
    ) {
        return;
    }
    let worker = control.maintain_batch_worker(batch_id.clone(), holder.clone());
    run_claimed_batch(state, &control, &batch_id, &worker).await;
    drop(worker);
    control.release_batch_worker(&batch_id, &holder).await;
}

async fn run_claimed_batch(
    state: ProxyState,
    control: &ControlPlane,
    batch_id: &str,
    worker: &BatchHeartbeat,
) {
    let Ok(Some(batch)) = control.stored_batch(batch_id).await else {
        return;
    };
    match batch.status.as_str() {
        "cancelling" => {
            let _ = control.finish_cancelling_batch(&batch_id).await;
            return;
        }
        "validating" | "in_progress" | "finalizing" => {}
        _ => return,
    }
    let Ok(Some(content)) = control.stored_file_content(&batch.input_file_id).await else {
        control
            .fail_batch(&batch_id, "Input file content not found")
            .await;
        return;
    };
    let items = match parse_items(&content, &batch.endpoint) {
        Ok(items) => items,
        Err(reason) => {
            let lines = input_lines(&content).len() as i64;
            let _ = control
                .set_batch_fields(
                    &batch_id,
                    &[("total", json!(lines)), ("failed", json!(lines))],
                )
                .await;
            control.fail_batch(&batch_id, &reason).await;
            return;
        }
    };
    if control.checkpoint_items(&batch_id, &items).await.is_err() {
        control
            .fail_batch(&batch_id, "Batch storage unavailable")
            .await;
        return;
    }
    if batch.status == "validating"
        && !matches!(
            control
                .update_batch_fields(
                    &batch_id,
                    &[
                        ("status", json!("in_progress")),
                        ("in_progress_at", json!(now_secs())),
                        ("total", json!(items.len() as i64)),
                    ],
                    &["validating"],
                )
                .await,
            Ok(true)
        )
    {
        let _ = control.finish_cancelling_batch(&batch_id).await;
        return;
    }
    let Ok(checkpoints) = control.item_checkpoints(&batch_id).await else {
        return;
    };
    let router = crate::router(state);
    let owner: Arc<str> = Arc::from(batch.owner.as_str());
    let mut progress = Progress {
        model: batch.model.clone(),
        ..Progress::default()
    };
    for item in &items {
        if !worker.alive() {
            return;
        }
        if control.batch_cancelled(&batch_id).await {
            break;
        }
        // Legacy `applyRecoveredCheckpoint`.
        match checkpoints.get(&item.line_number) {
            Some((status, Some(result), _)) if status == "completed" => {
                let code = result
                    .pointer("/response/status_code")
                    .and_then(Value::as_u64)
                    .unwrap_or(500) as u16;
                progress.apply_result(
                    code,
                    result.pointer("/response/body").unwrap_or(&Value::Null),
                );
                progress.results.push(result.clone());
                continue;
            }
            Some((status, _, Some(error))) if status == "errored" => {
                progress.errors.push(error.clone());
                progress.failed += 1;
                continue;
            }
            Some((status, _, _)) if status == "processing" => {
                let error = json!({
                    "custom_id": item.custom_id,
                    "error": "Batch item was interrupted before its provider response was recorded; it was not replayed to avoid duplicate provider work.",
                });
                if !matches!(
                    control
                        .mark_item(&batch_id, item.line_number, "errored", None, Some(&error))
                        .await,
                    Ok(true)
                ) {
                    return;
                }
                progress.errors.push(error);
                progress.failed += 1;
                continue;
            }
            _ => {}
        }
        if !matches!(
            control
                .mark_item(&batch_id, item.line_number, "processing", None, None)
                .await,
            Ok(true)
        ) {
            return;
        }
        match dispatch(
            &router,
            &batch.endpoint,
            &owner,
            &request_body(&batch.endpoint, &item.body),
        )
        .await
        {
            Ok((status, body)) => {
                let wrapped = json!({
                    "id": hex_id("req_"),
                    "custom_id": item.custom_id,
                    "response": {"status_code": status, "body": body},
                });
                if !worker.alive()
                    || !matches!(
                        control
                            .mark_item(
                                &batch_id,
                                item.line_number,
                                "completed",
                                Some(&wrapped),
                                None
                            )
                            .await,
                        Ok(true)
                    )
                {
                    return;
                }
                progress.apply_result(status, &wrapped["response"]["body"]);
                progress.results.push(wrapped);
            }
            Err(reason) => {
                let error = json!({"custom_id": item.custom_id, "error": reason});
                if !worker.alive()
                    || !matches!(
                        control
                            .mark_item(&batch_id, item.line_number, "errored", None, Some(&error))
                            .await,
                        Ok(true)
                    )
                {
                    return;
                }
                progress.errors.push(error);
                progress.failed += 1;
            }
        }
        // Legacy `maybePersistProgress`: counts every line, usage every 50.
        let mut fields = vec![
            ("completed", json!(progress.completed)),
            ("failed", json!(progress.failed)),
            (
                "model",
                progress.model.clone().map_or(Value::Null, Value::String),
            ),
        ];
        if (progress.completed + progress.failed) % 50 == 0 {
            fields.push((
                "usage",
                Progress::usage(
                    progress.input_tokens,
                    progress.output_tokens,
                    progress.reasoning_tokens,
                )
                .to_string()
                .into(),
            ));
        }
        let _ = control.set_batch_fields(&batch_id, &fields).await;
    }
    if !worker.alive() {
        return;
    }
    if control.finalize_batch(&batch_id, progress).await.is_err() {
        control
            .fail_batch(&batch_id, "Batch finalization failed")
            .await;
    }
}

/// Resume the batches a previous process left pending (legacy
/// `processPendingBatches` stale recovery).
pub async fn resume_batches(state: ProxyState) {
    let Some(control) = state.control_plane.clone() else {
        return;
    };
    resume_pending_batches(&state, &control).await;
    // One cleanup loop per process (a configuration reload calls this again).
    static CLEANUP_STARTED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if CLEANUP_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let mut cleanup = tokio::time::interval(CLEANUP_INTERVAL);
    let mut resume = tokio::time::interval(std::time::Duration::from_secs(10));
    cleanup.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    resume.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    resume.tick().await;
    loop {
        tokio::select! {
            _ = cleanup.tick() => { let _ = control.cleanup_batches().await; }
            _ = resume.tick() => resume_pending_batches(&state, &control).await,
        }
    }
}

async fn resume_pending_batches(state: &ProxyState, control: &ControlPlane) {
    let Ok(mut db) = control.batch_session().await else {
        return;
    };
    let time = batch_time(db.dialect());
    let Ok(rows) = Query::new(format!(
        "SELECT id FROM redrouter_batches WHERE status IN ('validating','in_progress','finalizing','cancelling') ORDER BY {time} ASC"
    )).fetch_all(&mut db).await else { return };
    for id in rows.iter().filter_map(|row| row.get::<String>("id").ok()) {
        tokio::spawn(run_batch(state.clone(), control.clone(), id));
    }
}

async fn batch_caller(
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<(ControlPlane, Caller), FileRefusal> {
    let control = state.control_plane.clone().ok_or(FileRefusal(
        StatusCode::NOT_FOUND,
        "Management API is disabled",
    ))?;
    let caller = control
        .file_caller(
            state,
            headers,
            "batches",
            "Endpoint category \"batches\" is not allowed for this API key",
        )
        .await?;
    Ok((control, caller))
}

fn invalid(message: &'static str) -> FileRefusal {
    FileRefusal(StatusCode::BAD_REQUEST, message)
}

/// The legacy `v1BatchCreateSchema`, then the endpoints the daemon serves.
struct NewBatch {
    input_file_id: String,
    endpoint: String,
    metadata: Option<Value>,
    output_expires_after_seconds: Option<i64>,
}

fn parse_new_batch(body: &Value) -> Result<NewBatch, FileRefusal> {
    let body = body.as_object().ok_or(invalid("Invalid JSON body"))?;
    let input_file_id = body
        .get("input_file_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(invalid("input_file_id is required"))?;
    let endpoint = body
        .get("endpoint")
        .and_then(Value::as_str)
        .filter(|endpoint| LEGACY_ENDPOINTS.contains(endpoint))
        .ok_or(invalid(
            "endpoint must be one of the supported batch endpoints",
        ))?;
    if body.get("completion_window").and_then(Value::as_str) != Some("24h") {
        return Err(invalid("completion_window must be \"24h\""));
    }
    let metadata = match body.get("metadata") {
        None => None,
        Some(Value::Object(metadata)) => {
            if metadata.len() > 16 {
                return Err(invalid("metadata may have at most 16 keys"));
            }
            if metadata.iter().any(|(key, value)| {
                key.encode_utf16().count() > 64
                    || !value
                        .as_str()
                        .is_some_and(|value| value.encode_utf16().count() <= 512)
            }) {
                return Err(invalid(
                    "metadata keys must be at most 64 characters and values strings of at most 512",
                ));
            }
            Some(Value::Object(metadata.clone()))
        }
        Some(_) => return Err(invalid("metadata must be an object")),
    };
    let output_expires_after_seconds = match body.get("output_expires_after") {
        None => None,
        Some(Value::Object(expiry)) => {
            let seconds = expiry
                .get("seconds")
                .and_then(Value::as_f64)
                .filter(|seconds| {
                    seconds.fract() == 0.0 && (3600.0..=2_592_000.0).contains(seconds)
                });
            match (expiry.get("anchor").and_then(Value::as_str), seconds) {
                (Some("created_at"), Some(seconds)) => Some(seconds as i64),
                _ => {
                    return Err(invalid(
                        "output_expires_after needs anchor \"created_at\" and seconds between 3600 and 2592000",
                    ))
                }
            }
        }
        Some(_) => return Err(invalid("output_expires_after must be an object")),
    };
    Ok(NewBatch {
        input_file_id: input_file_id.to_owned(),
        endpoint: endpoint.to_owned(),
        metadata,
        output_expires_after_seconds,
    })
}

/// Legacy `POST /v1/batches`.
pub async fn create_batch(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, caller) = match batch_caller(&state, &headers).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    let input = match serde_json::from_slice::<Value>(&body)
        .map_err(|_| invalid("Invalid JSON body"))
        .and_then(|body| parse_new_batch(&body))
    {
        Ok(input) => input,
        Err(refusal) => return refusal.response(),
    };
    match control.stored_file(&input.input_file_id).await {
        Ok(Some(file)) if caller.can_access(&file.owner) => {}
        Ok(_) => return invalid("Input file not found").response(),
        Err(refusal) => return refusal.response(),
    }
    let mut db = match control.batch_session().await {
        Ok(db) => db,
        Err(refusal) => return refusal.response(),
    };
    let batch = Batch {
        id: format!("batch_{}", &hex_id("")[..24]),
        owner: caller.owner.clone(),
        tenant_id: caller.tenant_id.clone(),
        endpoint: input.endpoint,
        completion_window: "24h".to_owned(),
        status: "validating".to_owned(),
        input_file_id: input.input_file_id,
        created_at: now_secs(),
        metadata: input.metadata,
        output_expires_after_seconds: input.output_expires_after_seconds,
        output_expires_after_anchor: input
            .output_expires_after_seconds
            .map(|_| "created_at".to_owned()),
        ..Batch::default()
    };
    let (time, metadata) = (batch_time(db.dialect()), batch_metadata(db.dialect()));
    let inserted = Query::new(format!("INSERT INTO redrouter_batches (id,owner,tenant_id,endpoint,completion_window,status,input_file_id,{time},total,completed,failed,{metadata},output_expires_after_seconds,output_expires_after_anchor) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,0,0,0,$9,$10,$11)"))
        .bind(&batch.id)
        .bind(&batch.owner)
        .bind(&batch.tenant_id)
        .bind(&batch.endpoint)
        .bind(&batch.completion_window)
        .bind(&batch.status)
        .bind(&batch.input_file_id)
        .bind(batch.created_at)
        .bind(batch.metadata.as_ref().map(Value::to_string))
        .bind(batch.output_expires_after_seconds)
        .bind(batch.output_expires_after_anchor.as_deref())
        .execute(&mut db)
        .await;
    if inserted.is_err() {
        return unavailable().response();
    }
    tokio::spawn(run_batch(state.clone(), control, batch.id.clone()));
    Json(batch.view()).into_response()
}

/// Legacy `parseBatchListLimit`.
fn parse_limit(raw: Option<&str>) -> Result<u64, FileRefusal> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(DEFAULT_LIST_LIMIT);
    };
    // `Number(raw)`: surrounding whitespace is allowed.
    match raw.trim().parse::<f64>() {
        Ok(value) if value.fract() == 0.0 && (1.0..=MAX_LIST_LIMIT as f64).contains(&value) => {
            Ok(value as u64)
        }
        _ => Err(invalid("'limit' must be an integer between 1 and 100")),
    }
}

/// Legacy `GET /v1/batches`: newest first, keyset paging, owner scoped.
pub async fn list_batches(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> Response {
    let (control, caller) = match batch_caller(&state, &headers).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    let mut first: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        first
            .entry(key.into_owned())
            .or_insert_with(|| value.into_owned());
    }
    let limit = match parse_limit(first.get("limit").map(String::as_str)) {
        Ok(limit) => limit,
        Err(refusal) => return refusal.response(),
    };
    let owner = (!caller.instance).then_some(caller.owner.clone());
    let cursor = match first.get("after").filter(|after| !after.is_empty()) {
        Some(after) => match control.stored_batch(after).await {
            Ok(found) => {
                found.filter(|batch| owner.as_ref().is_none_or(|owner| &batch.owner == owner))
            }
            Err(refusal) => return refusal.response(),
        },
        None => None,
    };
    let mut db = match control.batch_session().await {
        Ok(db) => db,
        Err(refusal) => return refusal.response(),
    };
    let dialect = db.dialect();
    let table = |mut query: Query| {
        query.push(" FROM redrouter_batches WHERE 1=1");
        if let Some(owner) = &owner {
            query.push(" AND owner=").push_bind(owner);
        }
        query
    };
    let result = async {
        let total: i64 = table(Query::new("SELECT COUNT(*) AS total"))
            .fetch_one(&mut db)
            .await?
            .get("total")?;
        let mut list = table(Query::new(format!("SELECT {}", batch_columns(dialect))));
        let time = batch_time(dialect);
        if let Some(cursor) = cursor {
            list.push(&format!(" AND ({time} < "))
                .push_bind(cursor.created_at)
                .push(&format!(" OR ({time} = "))
                .push_bind(cursor.created_at)
                .push(" AND id < ")
                .push_bind(cursor.id)
                .push("))");
        }
        list.push(&format!(
            " ORDER BY {time} DESC,id DESC LIMIT {}",
            limit + 1
        ));
        let rows = list.fetch_all(&mut db).await?;
        let batches = rows
            .iter()
            .map(Batch::from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((batches, total))
    }
    .await;
    let Ok((mut batches, total)): Result<_, &'static str> = result else {
        return unavailable().response();
    };
    let has_more = batches.len() as u64 > limit;
    batches.truncate(limit as usize);
    Json(json!({
        "object": "list",
        "data": batches.iter().map(Batch::view).collect::<Vec<_>>(),
        "first_id": batches.first().map(|batch| batch.id.clone()),
        "last_id": batches.last().map(|batch| batch.id.clone()),
        "has_more": has_more,
        "total_count": total,
    }))
    .into_response()
}

async fn owned_batch(
    state: &ProxyState,
    headers: &HeaderMap,
    id: &str,
) -> Result<(ControlPlane, Batch), FileRefusal> {
    let (control, caller) = batch_caller(state, headers).await?;
    let batch = control
        .stored_batch(id)
        .await?
        .filter(|batch| caller.can_access(&batch.owner))
        .ok_or(FileRefusal(StatusCode::NOT_FOUND, "Batch not found"))?;
    Ok((control, batch))
}

/// Legacy `GET /v1/batches/{id}`.
pub async fn get_batch(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    match owned_batch(&state, &headers, &id).await {
        Ok((_, batch)) => Json(batch.view()).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `POST /v1/batches/{id}/cancel`: a running batch stops before its
/// next line; one not yet running is cancelled when its turn comes.
pub async fn cancel_batch(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, batch) = match owned_batch(&state, &headers, &id).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    if matches!(
        batch.status.as_str(),
        "completed" | "failed" | "cancelled" | "expired"
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {
                "message": format!("Batch {id} is already {}", batch.status),
                "type": "invalid_request_error",
            }})),
        )
            .into_response();
    }
    if batch.status != "cancelling" {
        if let Err(refusal) = control
            .update_batch_fields(
                &id,
                &[
                    ("status", json!("cancelling")),
                    ("cancelling_at", json!(now_secs())),
                ],
                &["validating", "in_progress", "finalizing"],
            )
            .await
        {
            return refusal.response();
        }
    }
    match control.stored_batch(&id).await {
        Ok(Some(batch)) => Json(batch.view()).into_response(),
        Ok(None) => FileRefusal(StatusCode::NOT_FOUND, "Batch not found").response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `INSTANCE_SWEEP_CHUNK` and `MAX_CHUNKS_PER_REQUEST`.
const SWEEP_CHUNK: i64 = 200;
const MAX_SWEEP_CHUNKS: usize = 25;
/// How often the background cleanup runs (the legacy one rides the 10 s poll).
const CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Legacy `parseBatchWindowSeconds`: `^(d+)([hdm])$`, 24 hours otherwise.
fn window_seconds(window: &str) -> i64 {
    let Some((split, unit)) = window.char_indices().last() else {
        return 24 * 3600;
    };
    let digits = &window[..split];
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return 24 * 3600;
    }
    let Ok(value) = digits.parse::<i64>() else {
        return 24 * 3600;
    };
    match unit {
        'h' => value * 3600,
        'd' => value * 86_400,
        'm' => value * 60,
        _ => 24 * 3600,
    }
}

impl ControlPlane {
    /// Legacy `isFileReferencedByOtherBatch`.
    async fn file_referenced_elsewhere(
        &self,
        file_id: &str,
        excluded: &[String],
    ) -> Result<bool, FileRefusal> {
        let mut db = self.batch_session().await?;
        let rows = Query::new("SELECT id FROM redrouter_batches WHERE input_file_id=$1 OR output_file_id=$2 OR error_file_id=$3")
            .bind(file_id).bind(file_id).bind(file_id).fetch_all(&mut db).await.map_err(|_| unavailable())?;
        let ids = rows
            .iter()
            .map(|row| row.get::<String>("id"))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| unavailable())?;
        Ok(ids.iter().any(|id| !excluded.contains(id)))
    }

    /// Legacy `deleteCompletedBatches` for one owner: completed batches in
    /// chunks of 200, at most 25 chunks a call; their files go with them
    /// unless another batch still names them.
    async fn delete_completed_batches(&self, owner: &str) -> Result<(i64, i64, bool), FileRefusal> {
        let (mut batches, mut files, mut more) = (0, 0, false);
        for chunk in 0..=MAX_SWEEP_CHUNKS {
            let ids = {
                let mut db = self.batch_session().await?;
                let time = batch_time(db.dialect());
                let rows = Query::new(format!("SELECT id FROM redrouter_batches WHERE status='completed' AND owner=$1 ORDER BY {time},id LIMIT $2"))
                    .bind(owner).bind(SWEEP_CHUNK).fetch_all(&mut db).await.map_err(|_| unavailable())?;
                rows.iter()
                    .map(|row| row.get::<String>("id"))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| unavailable())?
            };
            if ids.is_empty() {
                break;
            }
            if chunk == MAX_SWEEP_CHUNKS {
                more = true;
                break;
            }
            let mut file_ids: Vec<String> = Vec::new();
            for id in &ids {
                if let Some(batch) = self.stored_batch(id).await? {
                    for file in [
                        Some(batch.input_file_id),
                        batch.output_file_id,
                        batch.error_file_id,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if !file_ids.contains(&file) {
                            file_ids.push(file);
                        }
                    }
                }
            }
            for id in &ids {
                batches += crate::usage_store::transaction!(&self.0.database, async |db| {
                    let removed = Query::new("DELETE FROM redrouter_batches WHERE id=$1 AND owner=$2 AND status='completed'")
                        .bind(id).bind(owner).execute(db).await?;
                    if removed == 1 {
                        for sql in [
                            "DELETE FROM redrouter_batch_items WHERE batch_id=$1",
                            "DELETE FROM redrouter_batch_workers WHERE batch_id=$1",
                        ] {
                            Query::new(sql).bind(id).execute(db).await?;
                        }
                    }
                    Ok(removed)
                }).await.map_err(|_| unavailable())? as i64;
            }
            for file in &file_ids {
                if !self.file_referenced_elsewhere(file, &[]).await?
                    && self.retire_stored_file(file, Some(owner)).await?
                {
                    files += 1;
                }
            }
        }
        Ok((batches, files, more))
    }

    /// Legacy `cleanupExpiredBatches`: the files of finished batches past
    /// their expiry (the input 30 days after completion, the outputs per
    /// `getBatchOutputExpiresAt`), batches still validating past their
    /// window, and `batch` files older than 30 days (the 100 oldest a run).
    pub(crate) async fn cleanup_batches(&self) -> Result<(), FileRefusal> {
        let now = now_secs();
        let rows = {
            let mut db = self.batch_session().await?;
            let dialect = db.dialect();
            Query::new(format!(
                "SELECT {} FROM redrouter_batches WHERE status IN ('completed','failed','cancelled','expired') ORDER BY {} ASC",
                batch_columns(dialect), batch_time(dialect)
            )).fetch_all(&mut db).await.map_err(|_| unavailable())?
        };
        for row in &rows {
            let batch = Batch::from_row(row).map_err(|_| unavailable())?;
            let ended = [
                batch.completed_at,
                batch.failed_at,
                batch.cancelled_at,
                batch.expired_at,
            ]
            .into_iter()
            .flatten()
            .find(|time| *time != 0);
            let own = [batch.id.clone()];
            if ended.is_some_and(|ended| now > ended + DEFAULT_BATCH_EXPIRATION_SECONDS)
                && !self
                    .file_referenced_elsewhere(&batch.input_file_id, &own)
                    .await?
            {
                self.retire_stored_file(&batch.input_file_id, None).await?;
            }
            if batch
                .output_expires_at()
                .is_some_and(|expires| now > expires)
            {
                for file in [&batch.output_file_id, &batch.error_file_id]
                    .into_iter()
                    .flatten()
                {
                    if !self.file_referenced_elsewhere(file, &own).await? {
                        self.retire_stored_file(file, None).await?;
                    }
                }
            }
        }
        let validating = {
            let mut db = self.batch_session().await?;
            Query::new(format!(r#"SELECT id,completion_window,{} AS "created_at" FROM redrouter_batches WHERE status='validating'"#,batch_time(db.dialect())))
                .fetch_all(&mut db).await.map_err(|_| unavailable())?
        };
        for row in &validating {
            let id: String = row.get("id").map_err(|_| unavailable())?;
            let window: String = row.get("completion_window").map_err(|_| unavailable())?;
            let created: i64 = row.get("created_at").map_err(|_| unavailable())?;
            if now - created > window_seconds(&window) {
                self.update_batch_fields(
                    &id,
                    &[("status", json!("expired")), ("expired_at", json!(now))],
                    &["validating"],
                )
                .await?;
            }
        }
        for file in self.stale_file_candidates().await? {
            if file.purpose == "batch" && now - file.created_at > DEFAULT_BATCH_EXPIRATION_SECONDS {
                self.retire_stored_file(&file.id, None).await?;
            }
        }
        Ok(())
    }
}

/// Legacy `DELETE /v1/batches/delete-completed`: the caller's completed
/// batches and the files only they name.
pub async fn delete_completed_batches(
    State(state): State<ProxyState>,
    headers: HeaderMap,
) -> Response {
    let (control, caller) = match batch_caller(&state, &headers).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    match control.delete_completed_batches(&caller.owner).await {
        Ok((batches, files, more)) => Json(json!({
            "deleted": true,
            "deletedBatches": batches,
            "deletedFiles": files,
            "hasMore": more,
        }))
        .into_response(),
        Err(_) => FileRefusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to delete completed batches",
        )
        .response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_lines_parse_like_the_legacy_processor() {
        let good = b"{\"custom_id\":\"a\",\"method\":\"post\",\"url\":\"/v1/chat/completions\",\"body\":{\"model\":\"m\"}}\n\n  {\"url\":\"/v1/chat/completions\",\"body\":{}}  \n";
        let items = parse_items(good, "/v1/chat/completions").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].custom_id.as_deref(), Some("a"));
        assert_eq!((items[0].line_number, items[1].line_number), (1, 2));
        assert_eq!(items[1].custom_id, None);
        for (content, error) in [
            ("nope", "Line 1 is not valid JSON"),
            (
                "{\"method\":\"GET\",\"url\":\"/v1/chat/completions\",\"body\":{}}",
                "Line 1 uses unsupported method GET; only POST is supported",
            ),
            (
                "{\"url\":\"/v1/embeddings\",\"body\":{}}",
                "Line 1 url /v1/embeddings does not match batch endpoint /v1/chat/completions",
            ),
            (
                "{\"body\":{}}",
                "Line 1 url undefined does not match batch endpoint /v1/chat/completions",
            ),
            (
                "{\"url\":\"/v1/chat/completions\",\"body\":[]}",
                "Line 1 must include a JSON object body",
            ),
            ("3", "Line 1 must include a JSON object body"),
        ] {
            assert_eq!(
                parse_items(content.as_bytes(), "/v1/chat/completions"),
                Err(error.to_owned()),
                "{content}"
            );
        }
        let body = Map::from_iter([("model".to_owned(), json!("m"))]);
        assert_eq!(request_body("/v1/chat/completions", &body)["stream"], false);
        assert!(request_body("/v1/embeddings", &body)
            .get("stream")
            .is_none());
    }

    #[test]
    fn create_bodies_and_limits_follow_the_legacy_schema() {
        let ok = parse_new_batch(&json!({
            "input_file_id":"file-1","endpoint":"/v1/chat/completions","completion_window":"24h",
            "metadata":{"team":"red"},"output_expires_after":{"anchor":"created_at","seconds":7200}
        }))
        .unwrap();
        assert_eq!(
            (ok.endpoint.as_str(), ok.output_expires_after_seconds),
            ("/v1/chat/completions", Some(7200))
        );
        for body in [
            json!({"endpoint":"/v1/chat/completions","completion_window":"24h"}),
            json!({"input_file_id":"f","endpoint":"/v1/other","completion_window":"24h"}),
            json!({"input_file_id":"f","endpoint":"/v1/chat/completions","completion_window":"48h"}),
            json!({"input_file_id":"f","endpoint":"/v1/chat/completions","completion_window":"24h","output_expires_after":{"anchor":"created_at","seconds":60}}),
            json!({"input_file_id":"f","endpoint":"/v1/audio/speech","completion_window":"24h"}),
        ] {
            assert!(parse_new_batch(&body).is_err(), "{body}");
        }
        // Every legacy batch endpoint is served.
        for endpoint in LEGACY_ENDPOINTS {
            assert!(
                parse_new_batch(
                    &json!({"input_file_id":"f","endpoint":endpoint,"completion_window":"24h"})
                )
                .is_ok(),
                "{endpoint}"
            );
        }
        assert_eq!(parse_limit(None).unwrap(), 20);
        assert_eq!(
            (
                window_seconds("24h"),
                window_seconds("2d"),
                window_seconds("30m"),
                window_seconds("x"),
                window_seconds("h")
            ),
            (86_400, 172_800, 1_800, 86_400, 86_400)
        );
        assert_eq!(parse_limit(Some(" 7 ")).unwrap(), 7);
        assert!(
            parse_limit(Some("0")).is_err()
                && parse_limit(Some("101")).is_err()
                && parse_limit(Some("1.5")).is_err()
        );
        let mut progress = Progress::default();
        progress.apply_result(200, &json!({"model":"m","usage":{"prompt_tokens":0,"input_tokens":4,"completion_tokens":2}}));
        progress.apply_result(200, &json!({"error":{"message":"x"}}));
        assert_eq!(
            (
                progress.completed,
                progress.failed,
                progress.input_tokens,
                progress.output_tokens
            ),
            (1, 1, 4, 2)
        );
        assert_eq!(progress.model.as_deref(), Some("m"));
    }
}
