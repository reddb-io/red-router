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
//!
//! The legacy task routes read an agent's key from its active provider
//! connection instead (`getCloudAgentCredentials` in
//! `src/lib/cloudAgent/api.ts`: the first active `provider_connections` row
//! named after the agent, by priority then most recent update, with a
//! non-empty `api_key`, else `access_token`). An agent without a
//! `cloud_agent_credentials` row imports that key, re-encrypted, so an install
//! that kept its keys only on provider connections keeps working.
use crate::cloud_agents;
use crate::control_plane::{cloud_agents_api, memories};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;
use zeroize::Zeroizing;

#[derive(Debug, Default, serde::Serialize)]
pub struct CloudAgentImport {
    pub credentials: usize,
    /// Of `credentials`, the keys read from active provider connections.
    pub connection_credentials: usize,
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

/// The key a legacy task route would use for an agent: the first active
/// provider connection named after it (priority, then most recent update)
/// with a non-empty trimmed `api_key`, else `access_token`, and that
/// connection's update instant (now when it has none).
async fn connection_key(
    input: &mut SqliteConnection,
    provider: &str,
    storage_key: &str,
) -> Result<Option<(Zeroizing<String>, String)>, &'static str> {
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('provider_connections')")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot inspect legacy provider connections")?;
    let has = |name: &str| columns.iter().any(|column| column == name);
    if !has("provider") || !has("is_active") || !(has("api_key") || has("access_token")) {
        return Ok(None);
    }
    let column = |name: &'static str| if has(name) { name } else { "NULL" };
    let statement = format!(
        "SELECT {} AS api_key, {} AS access_token, {} AS updated_at FROM provider_connections WHERE provider = ? AND is_active = 1 ORDER BY {} ASC, {} DESC",
        column("api_key"),
        column("access_token"),
        column("updated_at"),
        column("priority"),
        column("updated_at"),
    );
    let rows = sqlx::query(&statement)
        .bind(provider)
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy provider connections")?;
    for row in &rows {
        let invalid = |_| "invalid legacy provider connection key";
        for field in ["api_key", "access_token"] {
            let Some(stored) = row.try_get::<Option<String>, _>(field).map_err(invalid)? else {
                continue;
            };
            let key = crate::product::decrypt(&stored, Some(storage_key))
                .map_err(|_| "cannot decrypt legacy provider connection key")?;
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            let updated_at: Option<String> = row.try_get("updated_at").unwrap_or(None);
            let updated = updated_at
                .as_deref()
                .and_then(instant)
                .or_else(|| memories::iso(memories::now_ms()))
                .ok_or("invalid legacy provider connection key")?;
            return Ok(Some((Zeroizing::new(key.to_owned()), updated)));
        }
    }
    Ok(None)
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
    let mut fallback = Vec::new();
    if has_table(input, "provider_connections").await? {
        for (provider, _) in cloud_agents::PROVIDERS {
            let stored = credentials.iter().any(|row| {
                row.try_get::<String, _>("provider_id").ok().as_deref() == Some(provider)
            });
            if stored {
                continue;
            }
            if let Some((key, updated)) = connection_key(input, provider, storage_key).await? {
                fallback.push((provider, key, updated));
            }
        }
    }
    if credentials.is_empty() && tasks.is_empty() && fallback.is_empty() {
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
    for (provider, key, updated) in &fallback {
        let encrypted = crate::control_plane::encrypt(
            key,
            &cloud_agents_api::credential_aad(provider),
            storage_key,
        )?;
        sqlx::query("INSERT INTO redrouter_cloud_agent_credentials (provider_id, api_key_encrypted, base_url, updated_at) VALUES (?, ?, NULL, ?)")
            .bind(*provider)
            .bind(&encrypted)
            .bind(updated)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination cloud agent credential")?;
        report.credentials += 1;
        report.connection_credentials += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    #[tokio::test]
    async fn agents_without_a_stored_key_import_their_provider_connection_key() {
        let mut input = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(
            r#"CREATE TABLE cloud_agent_credentials (provider_id TEXT PRIMARY KEY, api_key_encrypted TEXT NOT NULL, base_url TEXT, updated_at TEXT NOT NULL);
            INSERT INTO cloud_agent_credentials VALUES ('jules', 'store-jules', NULL, '2026-01-01 00:00:00');
            CREATE TABLE provider_connections (id TEXT PRIMARY KEY, provider TEXT NOT NULL, priority INTEGER DEFAULT 0, is_active INTEGER DEFAULT 1, access_token TEXT, api_key TEXT, updated_at TEXT);
            INSERT INTO provider_connections VALUES
              ('c1', 'jules', 1, 1, NULL, 'connection-jules', '2026-02-01 00:00:00'),
              ('c2', 'devin', 0, 0, NULL, 'inactive-devin', '2026-02-01 00:00:00'),
              ('c3', 'devin', 2, 1, NULL, 'second-devin', '2026-02-03 00:00:00'),
              ('c4', 'devin', 1, 1, ' devin-token ', '  ', '2026-02-02 00:00:00'),
              ('c5', 'cursor-cloud', 1, 1, NULL, '', '2026-02-02 00:00:00'),
              ('c6', 'openai', 1, 1, NULL, 'not-an-agent', '2026-02-02 00:00:00');"#,
        )
        .execute(&mut input)
        .await
        .unwrap();
        let mut output = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        let report = copy(&mut input, &mut output, KEY).await.unwrap();
        assert_eq!(
            (
                report.credentials,
                report.connection_credentials,
                report.tasks
            ),
            (2, 1, 0)
        );
        let rows = sqlx::query(
            "SELECT provider_id, api_key_encrypted, base_url, updated_at FROM redrouter_cloud_agent_credentials ORDER BY provider_id",
        )
        .fetch_all(&mut output)
        .await
        .unwrap();
        let stored: Vec<(String, String, Option<String>, String)> = rows
            .iter()
            .map(|row| {
                let provider: String = row.get("provider_id");
                let key = crate::control_plane::decrypt(
                    &row.get::<String, _>("api_key_encrypted"),
                    &cloud_agents_api::credential_aad(&provider),
                    KEY,
                )
                .unwrap();
                (
                    provider,
                    key.as_str().to_owned(),
                    row.get("base_url"),
                    row.get("updated_at"),
                )
            })
            .collect();
        assert_eq!(
            stored,
            [
                (
                    "devin".to_owned(),
                    "devin-token".to_owned(),
                    None,
                    "2026-02-02T00:00:00.000Z".to_owned()
                ),
                (
                    "jules".to_owned(),
                    "store-jules".to_owned(),
                    None,
                    "2026-01-01T00:00:00.000Z".to_owned()
                ),
            ]
        );
    }

    #[tokio::test]
    async fn an_undecryptable_provider_connection_key_refuses() {
        let mut input = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(
            r#"CREATE TABLE provider_connections (id TEXT PRIMARY KEY, provider TEXT NOT NULL, priority INTEGER DEFAULT 0, is_active INTEGER DEFAULT 1, access_token TEXT, api_key TEXT, updated_at TEXT);
            INSERT INTO provider_connections VALUES ('c1', 'codex-cloud', 1, 1, NULL, 'enc:v1:00:00:00', '2026-02-01 00:00:00');"#,
        )
        .execute(&mut input)
        .await
        .unwrap();
        let mut output = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        assert_eq!(
            copy(&mut input, &mut output, KEY).await.unwrap_err(),
            "cannot decrypt legacy provider connection key"
        );
    }
}
