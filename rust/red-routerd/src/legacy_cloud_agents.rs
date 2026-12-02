//! Offline import of the legacy cloud agents: `cloud_agent_credentials`
//! (migration `061_cloud_agent_credentials.sql`, written by
//! `src/lib/cloudAgent/credentials.ts`) and `cloud_agent_tasks` (created by
//! `src/lib/cloudAgent/db.ts`) into `redrouter_cloud_agent_credentials` and
//! `redrouter_cloud_agent_tasks`.
//!
//! A credential's API key (`enc:v1` or plaintext) is re-encrypted under the
//! native storage key; a provider the native adapters do not know, an empty
//! key or an invalid base URL refuses. A task keeps its id, provider,
//! external id, status, prompt, source, options, result, activities and
//! error; its timestamps become ISO 8601 instants. The destination tables
//! must be empty.
use crate::cloud_agents;
use crate::control_plane::{cloud_agents_api, memories};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct CloudAgentImport {
    pub credentials: usize,
    pub tasks: usize,
}

const STATUSES: [&str; 6] = [
    "queued",
    "running",
    "awaiting_approval",
    "completed",
    "failed",
    "cancelled",
];

pub async fn import(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<CloudAgentImport, &'static str> {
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
    let result = copy(&mut input, &mut output, storage_key).await;
    let _ = input.close().await;
    let _ = output.close().await;
    result
}

async fn has_table(input: &mut SqliteConnection, table: &str) -> Result<bool, &'static str> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
    )
    .bind(table)
    .fetch_one(&mut *input)
    .await
    .map(|count| count > 0)
    .map_err(|_| "cannot inspect legacy cloud agent tables")
}

/// A legacy timestamp (`datetime('now')` or ISO) as an ISO 8601 instant.
fn instant(text: &str) -> Option<String> {
    memories::js_date_ms(text).and_then(memories::iso)
}

fn json_text(text: Option<String>, fallback: &str) -> String {
    text.filter(|text| serde_json::from_str::<serde_json::Value>(text).is_ok())
        .unwrap_or_else(|| fallback.to_owned())
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
    storage_key: &str,
) -> Result<CloudAgentImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = CloudAgentImport::default();
    let credentials = if has_table(input, "cloud_agent_credentials").await? {
        sqlx::query("SELECT provider_id, api_key_encrypted, base_url, updated_at FROM cloud_agent_credentials ORDER BY provider_id")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy cloud agent credentials")?
    } else {
        Vec::new()
    };
    let tasks = if has_table(input, "cloud_agent_tasks").await? {
        sqlx::query("SELECT id, provider_id, external_id, status, prompt, source, options, result, activities, error, created_at, updated_at, completed_at FROM cloud_agent_tasks ORDER BY rowid")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy cloud agent tasks")?
    } else {
        Vec::new()
    };
    if credentials.is_empty() && tasks.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start cloud agent import")?;
    for statement in [
        cloud_agents_api::CREATE_TASKS,
        cloud_agents_api::CREATE_TASKS_INDEX,
        cloud_agents_api::CREATE_CREDENTIALS,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination cloud agent tables")?;
    }
    let existing: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM redrouter_cloud_agent_tasks) + (SELECT COUNT(*) FROM redrouter_cloud_agent_credentials)",
    )
    .fetch_one(&mut *target)
    .await
    .map_err(|_| "destination cloud agent tables unavailable")?;
    if existing != 0 {
        return Err("destination cloud agent tables are already in use");
    }
    for row in &credentials {
        let invalid = |_| "invalid legacy cloud agent credential";
        let provider: String = row.try_get("provider_id").map_err(invalid)?;
        let stored: String = row.try_get("api_key_encrypted").map_err(invalid)?;
        let base_url: Option<String> = row.try_get("base_url").map_err(invalid)?;
        let updated_at: Option<String> = row.try_get("updated_at").map_err(invalid)?;
        if cloud_agents::provider_name(&provider).is_none() {
            return Err("legacy cloud agent credential names an unknown provider");
        }
        if base_url
            .as_deref()
            .is_some_and(|url| url::Url::parse(url).is_err())
        {
            return Err("invalid legacy cloud agent credential");
        }
        let key = crate::product::decrypt(&stored, Some(storage_key))
            .map_err(|_| "cannot decrypt legacy cloud agent credential")?;
        if key.is_empty() {
            return Err("invalid legacy cloud agent credential");
        }
        let encrypted = crate::control_plane::encrypt(
            &key,
            &cloud_agents_api::credential_aad(&provider),
            storage_key,
        )?;
        let updated = updated_at
            .as_deref()
            .and_then(instant)
            .ok_or("invalid legacy cloud agent credential")?;
        sqlx::query("INSERT INTO redrouter_cloud_agent_credentials (provider_id, api_key_encrypted, base_url, updated_at) VALUES (?, ?, ?, ?)")
            .bind(&provider)
            .bind(&encrypted)
            .bind(&base_url)
            .bind(&updated)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination cloud agent credential")?;
        report.credentials += 1;
    }
    for row in &tasks {
        let invalid = |_| "invalid legacy cloud agent task";
        let id: String = row.try_get("id").map_err(invalid)?;
        let provider: String = row.try_get("provider_id").map_err(invalid)?;
        let external_id: Option<String> = row.try_get("external_id").map_err(invalid)?;
        let status: String = row.try_get("status").map_err(invalid)?;
        let prompt: String = row.try_get("prompt").map_err(invalid)?;
        let source: Option<String> = row.try_get("source").map_err(invalid)?;
        let options: Option<String> = row.try_get("options").map_err(invalid)?;
        let result: Option<String> = row.try_get("result").map_err(invalid)?;
        let activities: Option<String> = row.try_get("activities").map_err(invalid)?;
        let error: Option<String> = row.try_get("error").map_err(invalid)?;
        let created_at: Option<String> = row.try_get("created_at").map_err(invalid)?;
        let updated_at: Option<String> = row.try_get("updated_at").map_err(invalid)?;
        let completed_at: Option<String> = row.try_get("completed_at").map_err(invalid)?;
        if id.is_empty()
            || id.len() > 256
            || cloud_agents::provider_name(&provider).is_none()
            || !STATUSES.contains(&status.as_str())
        {
            return Err("invalid legacy cloud agent task");
        }
        let created = created_at
            .as_deref()
            .and_then(instant)
            .ok_or("invalid legacy cloud agent task")?;
        let updated = match updated_at.as_deref() {
            Some(text) => instant(text).ok_or("invalid legacy cloud agent task")?,
            None => created.clone(),
        };
        let completed = match completed_at.as_deref() {
            Some(text) => Some(instant(text).ok_or("invalid legacy cloud agent task")?),
            None => None,
        };
        sqlx::query("INSERT INTO redrouter_cloud_agent_tasks (id, provider_id, external_id, status, prompt, source, options, result, activities, error, created_at, updated_at, completed_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&provider)
            .bind(&external_id)
            .bind(&status)
            .bind(&prompt)
            .bind(json_text(source, "{}"))
            .bind(json_text(options, "{}"))
            .bind(result.filter(|text| serde_json::from_str::<serde_json::Value>(text).is_ok()))
            .bind(json_text(activities, "[]"))
            .bind(&error)
            .bind(&created)
            .bind(&updated)
            .bind(&completed)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination cloud agent task")?;
        report.tasks += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit cloud agent import")?;
    Ok(report)
}
