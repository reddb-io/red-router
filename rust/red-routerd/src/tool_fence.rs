//! The durable execution fence of server-owned tool calls (legacy
//! `src/lib/skills/toolExecutionFence.ts` and `src/lib/db/skillExecutionFence.ts`
//! over `server_tool_executions`), on the SQLite store as
//! `redrouter_server_tool_executions`.
//!
//! A call is claimed once per client key, request identity and tool call id
//! with its name and input digest. A retry of the same request replays the
//! finished result (or its error) instead of running the tool again; a call
//! still running elsewhere is waited on for up to two seconds, then reported
//! in progress; an expired claim is unknown; the same call id with another
//! tool or input is a conflict. Stored output is sanitized and bounded
//! (32768 characters, 4096 for errors).
use serde_json::{json, Value};
use sqlx::{AnyPool, Row};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_server_tool_executions (id TEXT PRIMARY KEY, api_key_id TEXT NOT NULL, request_identity TEXT NOT NULL, tool_call_id TEXT NOT NULL, tool_name TEXT NOT NULL, input_digest TEXT NOT NULL, output TEXT, status TEXT NOT NULL, error_message TEXT, duration_ms BIGINT, claim_expires_at BIGINT NOT NULL, completed_at TEXT, created_at TEXT NOT NULL, UNIQUE (api_key_id, request_identity, tool_call_id))";

const MAX_OUTPUT_CHARS: usize = 32_768;
const MAX_ERROR_CHARS: usize = 4_096;
const POLL_INTERVAL_MS: u64 = 50;
const MAX_POLL_MS: u64 = 2_000;

/// A finished call's stored result.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Finished {
    pub(crate) success: bool,
    pub(crate) output: Value,
    pub(crate) error: Option<String>,
}

/// Legacy `ServerToolClaim`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Claim {
    Claimed(String),
    Replay(Finished),
    InProgress(String),
    Unknown,
    IdentityConflict,
}

/// One claim request.
pub(crate) struct Call<'a> {
    pub(crate) api_key_id: &'a str,
    pub(crate) request_identity: &'a str,
    pub(crate) tool_call_id: &'a str,
    pub(crate) tool_name: &'a str,
    pub(crate) input_digest: &'a str,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

fn now_iso() -> String {
    crate::control_plane::memories::iso(now_ms()).unwrap_or_default()
}

fn new_id() -> Result<String, &'static str> {
    let mut value = [0_u8; 16];
    getrandom::fill(&mut value).map_err(|_| "cannot generate a tool execution id")?;
    value[6] = (value[6] & 0x0f) | 0x40;
    value[8] = (value[8] & 0x3f) | 0x80;
    let hex = hex::encode(value);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// A stored row's result, `None` while it runs.
fn finished(status: &str, output: Option<String>, error: Option<String>) -> Option<Finished> {
    if status == "running" {
        return None;
    }
    let output = output.map_or(Value::Null, |text| {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    });
    Some(Finished {
        success: status == "success",
        output,
        error,
    })
}

/// Legacy `claimServerToolExecution`.
pub(crate) async fn claim(
    pool: &AnyPool,
    call: &Call<'_>,
    lease_ms: u64,
) -> Result<Claim, &'static str> {
    let id = new_id()?;
    let now = now_ms();
    let expires = now.saturating_add(i64::try_from(lease_ms).unwrap_or(i64::MAX));
    let inserted = sqlx::query("INSERT INTO redrouter_server_tool_executions (id, api_key_id, request_identity, tool_call_id, tool_name, input_digest, status, claim_expires_at, created_at) VALUES (?, ?, ?, ?, ?, ?, 'running', ?, ?) ON CONFLICT DO NOTHING")
        .bind(&id)
        .bind(call.api_key_id)
        .bind(call.request_identity)
        .bind(call.tool_call_id)
        .bind(call.tool_name)
        .bind(call.input_digest)
        .bind(expires)
        .bind(now_iso())
        .execute(pool)
        .await
        .map_err(|_| "cannot claim the tool execution")?;
    if inserted.rows_affected() == 1 {
        return Ok(Claim::Claimed(id));
    }
    let Some(row) = sqlx::query("SELECT id, tool_name, input_digest, status, output, error_message, claim_expires_at FROM redrouter_server_tool_executions WHERE api_key_id = ? AND request_identity = ? AND tool_call_id = ?")
        .bind(call.api_key_id)
        .bind(call.request_identity)
        .bind(call.tool_call_id)
        .fetch_optional(pool)
        .await
        .map_err(|_| "cannot read the tool execution")?
    else {
        return Ok(Claim::Unknown);
    };
    let invalid = |_| "cannot read the tool execution";
    let existing_id: String = row.try_get("id").map_err(invalid)?;
    let name: String = row.try_get("tool_name").map_err(invalid)?;
    let digest: String = row.try_get("input_digest").map_err(invalid)?;
    if name != call.tool_name || digest != call.input_digest {
        return Ok(Claim::IdentityConflict);
    }
    let status: String = row.try_get("status").map_err(invalid)?;
    let output: Option<String> = row.try_get("output").map_err(invalid)?;
    let error: Option<String> = row.try_get("error_message").map_err(invalid)?;
    if let Some(result) = finished(&status, output, error) {
        return Ok(Claim::Replay(result));
    }
    let expires: i64 = row.try_get("claim_expires_at").map_err(invalid)?;
    if expires <= now {
        return Ok(Claim::Unknown);
    }
    Ok(Claim::InProgress(existing_id))
}

/// A sanitized, bounded stored value (legacy `sanitizeAndBounded`).
fn bounded(value: &Value, max_chars: usize) -> Option<String> {
    if value.is_null() {
        return None;
    }
    if let Value::String(text) = value {
        let safe = crate::error_sanitization::sanitize_error_message(text);
        return Some(safe.chars().take(max_chars).collect());
    }
    let text = crate::error_sanitization::sanitize_upstream_details(value).to_string();
    if text.chars().count() <= max_chars {
        return Some(text);
    }
    let mut length = max_chars.saturating_sub(40);
    while length > 0 {
        let preview: String = text.chars().take(length).collect();
        let candidate = json!({"truncated": true, "preview": preview}).to_string();
        if candidate.chars().count() <= max_chars {
            return Some(candidate);
        }
        length = length.saturating_sub(20);
    }
    let preview: String = text.chars().take(20).collect();
    Some(json!({"truncated": true, "preview": preview}).to_string())
}

/// Legacy `finalizeServerToolExecution`.
pub(crate) async fn finalize(
    pool: &AnyPool,
    id: &str,
    result: Result<&Value, &str>,
    duration_ms: u64,
) -> Result<(), &'static str> {
    let (status, output, error) = match result {
        Ok(value) => ("success", bounded(value, MAX_OUTPUT_CHARS), None),
        Err(message) => (
            "error",
            None,
            bounded(&Value::from(message), MAX_ERROR_CHARS),
        ),
    };
    sqlx::query("UPDATE redrouter_server_tool_executions SET status = ?, output = ?, error_message = ?, duration_ms = ?, completed_at = ? WHERE id = ? AND status = 'running'")
        .bind(status)
        .bind(output)
        .bind(error)
        .bind(i64::try_from(duration_ms).unwrap_or(i64::MAX))
        .bind(now_iso())
        .bind(id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|_| "cannot finalize the tool execution")
}

/// Legacy in-progress wait: the finished result within two seconds, else
/// `None`.
pub(crate) async fn wait(pool: &AnyPool, id: &str) -> Result<Option<Finished>, &'static str> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(MAX_POLL_MS);
    loop {
        let row = sqlx::query("SELECT status, output, error_message FROM redrouter_server_tool_executions WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(|_| "cannot read the tool execution")?;
        if let Some(row) = row {
            let invalid = |_| "cannot read the tool execution";
            let status: String = row.try_get("status").map_err(invalid)?;
            let output: Option<String> = row.try_get("output").map_err(invalid)?;
            let error: Option<String> = row.try_get("error_message").map_err(invalid)?;
            if let Some(result) = finished(&status, output, error) {
                return Ok(Some(result));
            }
        }
        if std::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(std::time::Duration::from_millis(POLL_INTERVAL_MS)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> (tempfile::TempDir, AnyPool) {
        let directory = tempfile::TempDir::new().unwrap();
        let file = url::Url::from_file_path(directory.path().join("fence.sqlite")).unwrap();
        let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
        let database = crate::storage::Database::connect(crate::storage::Backend::Sqlite, &url)
            .await
            .unwrap();
        let pool = database.sql_pool().unwrap().clone();
        sqlx::query(CREATE).execute(&pool).await.unwrap();
        (directory, pool)
    }

    fn call<'a>(name: &'a str, digest: &'a str) -> Call<'a> {
        Call {
            api_key_id: "key-a",
            request_identity: "key-a:req:digest",
            tool_call_id: "call_1",
            tool_name: name,
            input_digest: digest,
        }
    }

    #[tokio::test]
    async fn a_call_runs_once_and_its_retries_replay_it() {
        let (_directory, pool) = pool().await;
        let Claim::Claimed(id) = claim(&pool, &call("memory_save", "d1"), 120_000)
            .await
            .unwrap()
        else {
            panic!("first claim");
        };
        // Still running: a retry is in progress after the wait.
        assert_eq!(
            claim(&pool, &call("memory_save", "d1"), 120_000)
                .await
                .unwrap(),
            Claim::InProgress(id.clone())
        );
        assert_eq!(wait(&pool, &id).await.unwrap(), None);
        finalize(&pool, &id, Ok(&json!({"success": true})), 5)
            .await
            .unwrap();
        let replay = Claim::Replay(Finished {
            success: true,
            output: json!({"success": true}),
            error: None,
        });
        assert_eq!(
            claim(&pool, &call("memory_save", "d1"), 120_000)
                .await
                .unwrap(),
            replay
        );
        assert_eq!(
            claim(&pool, &call("memory_save", "d2"), 120_000)
                .await
                .unwrap(),
            Claim::IdentityConflict
        );
        assert_eq!(
            claim(&pool, &call("memory_delete", "d1"), 120_000)
                .await
                .unwrap(),
            Claim::IdentityConflict
        );
    }

    #[tokio::test]
    async fn failures_replay_their_error_and_expired_claims_are_unknown() {
        let (_directory, pool) = pool().await;
        let Claim::Claimed(id) = claim(&pool, &call("memory_save", "d1"), 120_000)
            .await
            .unwrap()
        else {
            panic!("first claim");
        };
        finalize(&pool, &id, Err("Missing required field: key"), 1)
            .await
            .unwrap();
        assert_eq!(
            claim(&pool, &call("memory_save", "d1"), 120_000)
                .await
                .unwrap(),
            Claim::Replay(Finished {
                success: false,
                output: Value::Null,
                error: Some("Missing required field: key".to_owned()),
            })
        );
        let expired = Call {
            tool_call_id: "call_2",
            ..call("memory_save", "d1")
        };
        assert!(matches!(
            claim(&pool, &expired, 0).await.unwrap(),
            Claim::Claimed(_)
        ));
        assert_eq!(claim(&pool, &expired, 0).await.unwrap(), Claim::Unknown);
        let long = json!({"blob": "x".repeat(40_000)});
        let stored = bounded(&long, MAX_OUTPUT_CHARS).unwrap();
        assert!(stored.chars().count() <= MAX_OUTPUT_CHARS);
        // Sanitized and bounded, still JSON.
        assert!(serde_json::from_str::<Value>(&stored).is_ok());
    }
}
