//! Offline import of the legacy async video jobs
//! (`src/lib/db/migrations/190_video_jobs.sql`).
//!
//! A job keeps its id, its owner hash (the SHA-256 of the client key that
//! created it, which the native daemon computes the same way), its
//! idempotency and request hashes, the account it is bound to and its state,
//! so a client polls an imported job and repeats an idempotent submission
//! as before. A reserved or uncertain job is never resubmitted.
use crate::control_plane::video_jobs;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct VideoJobImport {
    pub imported: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<VideoJobImport, &'static str> {
    let source = std::fs::canonicalize(source).map_err(|_| "legacy database does not exist")?;
    let destination =
        std::fs::canonicalize(destination).map_err(|_| "destination database does not exist")?;
    if source == destination {
        return Err("legacy and destination databases must be different files");
    }
    let mut input = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(source).read_only(true),
    )
    .await
    .map_err(|_| "cannot open legacy database read-only")?;
    let mut output = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(destination)
            .busy_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .map_err(|_| "cannot open destination database")?;
    let result = copy(&mut input, &mut output).await;
    let _ = input.close().await;
    let _ = output.close().await;
    result
}

fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<VideoJobImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'video_jobs'",
    )
    .fetch_one(&mut *input)
    .await
    .map_err(|_| "cannot inspect legacy video jobs")?;
    let mut report = VideoJobImport::default();
    if present == 0 {
        return Ok(report);
    }
    let rows = sqlx::query("SELECT id, owner_hash, idempotency_hash, request_hash, action, provider, model, connection_id, upstream_request_id, state, created_at, updated_at FROM video_jobs ORDER BY created_at, id")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy video jobs")?;
    if rows.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start video job import")?;
    for statement in [
        video_jobs::CREATE,
        video_jobs::CREATE_OWNER_INDEX,
        video_jobs::CREATE_UPSTREAM_INDEX,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination video jobs")?;
    }
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_video_jobs")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination video jobs unavailable")?;
    if existing != 0 {
        return Err("destination video jobs are already in use");
    }
    for row in &rows {
        let invalid = |_| "invalid legacy video job";
        let id: String = row.try_get("id").map_err(invalid)?;
        let owner_hash: String = row.try_get("owner_hash").map_err(invalid)?;
        let idempotency_hash: Option<String> = row.try_get("idempotency_hash").map_err(invalid)?;
        let request_hash: String = row.try_get("request_hash").map_err(invalid)?;
        let action: String = row.try_get("action").map_err(invalid)?;
        let provider: String = row.try_get("provider").map_err(invalid)?;
        let model: String = row.try_get("model").map_err(invalid)?;
        let connection_id: String = row.try_get("connection_id").map_err(invalid)?;
        let upstream_request_id: Option<String> =
            row.try_get("upstream_request_id").map_err(invalid)?;
        let state: String = row.try_get("state").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        if !text(&id, 256)
            || !hash(&owner_hash)
            || idempotency_hash
                .as_deref()
                .is_some_and(|value| !hash(value))
            || !hash(&request_hash)
            || !video_jobs::ACTIONS.contains(&action.as_str())
            || !text(&provider, 256)
            || !text(&model, 256)
            || !text(&connection_id, 512)
            || upstream_request_id
                .as_deref()
                .is_some_and(|value| value.len() > 2048 || value.chars().any(char::is_control))
            || !video_jobs::STATES.contains(&state.as_str())
            || (state == "submitted"
                && upstream_request_id
                    .as_deref()
                    .unwrap_or_default()
                    .is_empty())
            || !text(&created_at, 64)
            || !text(&updated_at, 64)
        {
            return Err("invalid legacy video job");
        }
        sqlx::query("INSERT INTO redrouter_video_jobs (id, owner_hash, idempotency_hash, request_hash, action, provider, model, connection_id, upstream_request_id, state, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&owner_hash)
            .bind(&idempotency_hash)
            .bind(&request_hash)
            .bind(&action)
            .bind(&provider)
            .bind(&model)
            .bind(&connection_id)
            .bind(&upstream_request_id)
            .bind(&state)
            .bind(&created_at)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination video job")?;
        report.imported += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit video job import")?;
    Ok(report)
}
