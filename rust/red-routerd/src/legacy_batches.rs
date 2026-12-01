//! Offline import of the legacy Batch API tables
//! (`src/lib/db/migrations/028_create_files_and_batches.sql` and
//! `112_batch_item_checkpoints.sql`): uploaded files with their content,
//! batches and their per-line checkpoints.
//!
//! A row keeps its legacy owner: native client key ids are the legacy key
//! ids, the deployment key stays `env-key`, and a row the dashboard session
//! created (no owner) becomes `dashboard-session`, readable only by a
//! `manage` or `admin` key, as the legacy session alone could read it. Each
//! batch must name imported files, and each checkpoint an imported batch.
use crate::control_plane::{batches_api, files_api};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::HashSet;
use std::path::Path;

/// The owner of a legacy row that the dashboard session created.
pub const DASHBOARD_SESSION_OWNER: &str = "dashboard-session";
const STATUSES: [&str; 8] = [
    "validating",
    "failed",
    "in_progress",
    "finalizing",
    "completed",
    "expired",
    "cancelling",
    "cancelled",
];
const CHECKPOINT_STATUSES: [&str; 4] = ["pending", "processing", "completed", "errored"];

#[derive(Debug, Default, serde::Serialize)]
pub struct BatchImport {
    pub files: usize,
    pub batches: usize,
    pub checkpoints: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<BatchImport, &'static str> {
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

async fn table_present(input: &mut SqliteConnection, name: &str) -> Result<bool, &'static str> {
    let present: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(name)
            .fetch_one(&mut *input)
            .await
            .map_err(|_| "cannot inspect legacy batch tables")?;
    Ok(present > 0)
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn owner(value: Option<String>) -> Result<String, &'static str> {
    match value.filter(|owner| !owner.is_empty()) {
        None => Ok(DASHBOARD_SESSION_OWNER.to_owned()),
        Some(owner) if valid_id(&owner) => Ok(owner),
        Some(_) => Err("invalid legacy batch owner"),
    }
}

/// A JSON text column, kept only when it parses.
fn json_text(value: Option<String>) -> Option<String> {
    value.filter(|text| serde_json::from_str::<serde_json::Value>(text).is_ok())
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<BatchImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = BatchImport::default();
    let files = if table_present(input, "files").await? {
        sqlx::query("SELECT id, bytes, created_at, filename, purpose, content, mime_type, api_key_id, deleted_at, expires_at FROM files ORDER BY created_at, id")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy files")?
    } else {
        Vec::new()
    };
    let batches = if table_present(input, "batches").await? {
        sqlx::query("SELECT * FROM batches ORDER BY created_at, id")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy batches")?
    } else {
        Vec::new()
    };
    let checkpoints = if table_present(input, "batch_item_checkpoints").await? {
        sqlx::query("SELECT batch_id, line_number, custom_id, status, result_json, error_json, created_at, updated_at FROM batch_item_checkpoints ORDER BY batch_id, line_number")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy batch checkpoints")?
    } else {
        Vec::new()
    };
    if files.is_empty() && batches.is_empty() && checkpoints.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start batch import")?;
    for statement in [
        files_api::CREATE,
        files_api::CREATE_OWNER_INDEX,
        batches_api::CREATE,
        batches_api::CREATE_OWNER_INDEX,
        batches_api::CREATE_ITEMS,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination batch tables")?;
    }
    for table in [
        "redrouter_files",
        "redrouter_batches",
        "redrouter_batch_items",
    ] {
        let existing: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&mut *target)
            .await
            .map_err(|_| "destination batch tables unavailable")?;
        if existing != 0 {
            return Err("destination batch tables are already in use");
        }
    }
    let mut file_ids = HashSet::new();
    for row in &files {
        let invalid = |_| "invalid legacy file";
        let id: String = row.try_get("id").map_err(invalid)?;
        let filename: String = row.try_get("filename").map_err(invalid)?;
        let purpose: String = row.try_get("purpose").map_err(invalid)?;
        let bytes: i64 = row.try_get("bytes").map_err(invalid)?;
        if !valid_id(&id) || bytes < 0 || filename.len() > 4096 || purpose.len() > 256 {
            return Err("invalid legacy file");
        }
        sqlx::query("INSERT INTO redrouter_files (id, owner, tenant_id, bytes, created_at, filename, purpose, content, mime_type, expires_at, deleted_at) VALUES (?, ?, 'red', ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(owner(row.try_get("api_key_id").map_err(invalid)?)?)
            .bind(bytes)
            .bind(row.try_get::<i64, _>("created_at").map_err(invalid)?)
            .bind(&filename)
            .bind(&purpose)
            .bind(row.try_get::<Option<Vec<u8>>, _>("content").map_err(invalid)?)
            .bind(row.try_get::<Option<String>, _>("mime_type").map_err(invalid)?)
            .bind(row.try_get::<Option<i64>, _>("expires_at").map_err(invalid)?)
            .bind(row.try_get::<Option<i64>, _>("deleted_at").map_err(invalid)?)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination file")?;
        file_ids.insert(id);
        report.files += 1;
    }
    let mut batch_ids = HashSet::new();
    for row in &batches {
        let invalid = |_| "invalid legacy batch";
        let id: String = row.try_get("id").map_err(invalid)?;
        let status: String = row.try_get("status").map_err(invalid)?;
        let endpoint: String = row.try_get("endpoint").map_err(invalid)?;
        let input_file: String = row.try_get("input_file_id").map_err(invalid)?;
        let output_file: Option<String> = row.try_get("output_file_id").map_err(invalid)?;
        let error_file: Option<String> = row.try_get("error_file_id").map_err(invalid)?;
        if !valid_id(&id) || !STATUSES.contains(&status.as_str()) || endpoint.len() > 256 {
            return Err("invalid legacy batch");
        }
        if [Some(&input_file), output_file.as_ref(), error_file.as_ref()]
            .into_iter()
            .flatten()
            .any(|file| !file_ids.contains(file))
        {
            return Err("legacy batch names a file the import does not have");
        }
        let time = |column: &str| row.try_get::<Option<i64>, _>(column).map_err(invalid);
        let count = |column: &str| {
            row.try_get::<Option<i64>, _>(column)
                .map(|value| value.unwrap_or(0))
                .map_err(invalid)
        };
        let text = |column: &str| row.try_get::<Option<String>, _>(column).map_err(invalid);
        sqlx::query("INSERT INTO redrouter_batches (id, owner, tenant_id, endpoint, completion_window, status, input_file_id, output_file_id, error_file_id, created_at, in_progress_at, expires_at, finalizing_at, completed_at, failed_at, expired_at, cancelling_at, cancelled_at, total, completed, failed, metadata, errors, model, usage, output_expires_after_seconds, output_expires_after_anchor) VALUES (?, ?, 'red', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(owner(text("api_key_id")?)?)
            .bind(&endpoint)
            .bind(row.try_get::<String, _>("completion_window").map_err(invalid)?)
            .bind(&status)
            .bind(&input_file)
            .bind(&output_file)
            .bind(&error_file)
            .bind(row.try_get::<i64, _>("created_at").map_err(invalid)?)
            .bind(time("in_progress_at")?)
            .bind(time("expires_at")?)
            .bind(time("finalizing_at")?)
            .bind(time("completed_at")?)
            .bind(time("failed_at")?)
            .bind(time("expired_at")?)
            .bind(time("cancelling_at")?)
            .bind(time("cancelled_at")?)
            .bind(count("request_counts_total")?)
            .bind(count("request_counts_completed")?)
            .bind(count("request_counts_failed")?)
            .bind(json_text(text("metadata")?))
            .bind(json_text(text("errors")?))
            .bind(text("model")?)
            .bind(json_text(text("usage")?))
            .bind(time("output_expires_after_seconds")?)
            .bind(text("output_expires_after_anchor")?)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination batch")?;
        batch_ids.insert(id);
        report.batches += 1;
    }
    for row in &checkpoints {
        let invalid = |_| "invalid legacy batch checkpoint";
        let batch: String = row.try_get("batch_id").map_err(invalid)?;
        let status: String = row.try_get("status").map_err(invalid)?;
        if !batch_ids.contains(&batch) {
            return Err("legacy batch checkpoint names a batch the import does not have");
        }
        if !CHECKPOINT_STATUSES.contains(&status.as_str()) {
            return Err("invalid legacy batch checkpoint");
        }
        sqlx::query("INSERT INTO redrouter_batch_items (batch_id, line_number, custom_id, status, result, error, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&batch)
            .bind(row.try_get::<i64, _>("line_number").map_err(invalid)?)
            .bind(row.try_get::<Option<String>, _>("custom_id").map_err(invalid)?)
            .bind(&status)
            .bind(json_text(
                row.try_get::<Option<String>, _>("result_json")
                    .map_err(invalid)?,
            ))
            .bind(json_text(
                row.try_get::<Option<String>, _>("error_json")
                    .map_err(invalid)?,
            ))
            .bind(row.try_get::<i64, _>("created_at").map_err(invalid)?)
            .bind(row.try_get::<i64, _>("updated_at").map_err(invalid)?)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination batch checkpoint")?;
        report.checkpoints += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit batch import")?;
    Ok(report)
}
