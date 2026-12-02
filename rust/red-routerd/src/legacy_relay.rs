//! Offline import of the legacy relay tokens (`relay_tokens`, legacy
//! migration 067 and `src/lib/db/relayProxies.ts`).
//!
//! A native relay token runs as a client key, which no legacy token names
//! (the legacy inner call was anonymous). Populated tokens import only when
//! the operator names an imported client key in
//! `RED_ROUTER_LEGACY_RELAY_CLIENT_KEY`; every token is then bound to it and
//! keeps its hash (so its secret keeps working), prefix, limits, patterns,
//! state and timestamps. Without it the cutover refuses. The minute counters
//! (`relay_rate_limits`) are runtime state and the logs (`relay_logs`) are
//! archived.
use crate::control_plane::relay;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;

/// The operator setting naming the client key imported relay tokens run as.
pub const CLIENT_KEY_ENV: &str = "RED_ROUTER_LEGACY_RELAY_CLIENT_KEY";

#[derive(Debug, Default, serde::Serialize)]
pub struct RelayImport {
    pub tokens: usize,
    pub client_key_id: Option<String>,
}

pub async fn import(source: &Path, destination: &Path) -> Result<RelayImport, &'static str> {
    let client_key = std::env::var(CLIENT_KEY_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    import_as(source, destination, client_key.as_deref()).await
}

pub async fn import_as(
    source: &Path,
    destination: &Path,
    client_key: Option<&str>,
) -> Result<RelayImport, &'static str> {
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
    let result = copy(&mut input, &mut output, client_key).await;
    let _ = input.close().await;
    let _ = output.close().await;
    result
}

fn text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
    client_key: Option<&str>,
) -> Result<RelayImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'relay_tokens'",
    )
    .fetch_one(&mut *input)
    .await
    .map_err(|_| "cannot inspect legacy relay tokens")?;
    let mut report = RelayImport::default();
    if present == 0 {
        return Ok(report);
    }
    let rows = sqlx::query("SELECT id, name, token_hash, token_prefix, description, combo_id, allowed_models, max_tokens_per_request, max_requests_per_minute, max_requests_per_day, max_cost_per_day, enabled, created_at, updated_at, expires_at, last_used_at, metadata FROM relay_tokens ORDER BY created_at, id")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy relay tokens")?;
    if rows.is_empty() {
        return Ok(report);
    }
    let Some(client_key) = client_key else {
        return Err("legacy relay tokens need a client key to run as: set RED_ROUTER_LEGACY_RELAY_CLIENT_KEY to an imported client key id; no relay tokens imported");
    };
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start relay token import")?;
    let known: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_control_client_keys WHERE id = ?")
            .bind(client_key)
            .fetch_one(&mut *target)
            .await
            .map_err(|_| "destination client keys unavailable")?;
    if known != 1 {
        return Err("RED_ROUTER_LEGACY_RELAY_CLIENT_KEY must name an imported client key; no relay tokens imported");
    }
    for statement in [
        relay::CREATE_TOKENS,
        relay::CREATE_RATE_LIMITS,
        relay::CREATE_LOGS,
        relay::CREATE_LOGS_INDEX,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination relay tokens")?;
    }
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_relay_tokens")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination relay tokens unavailable")?;
    if existing != 0 {
        return Err("destination relay tokens are already in use");
    }
    for row in &rows {
        let invalid = |_| "invalid legacy relay token";
        let id: String = row.try_get("id").map_err(invalid)?;
        let name: String = row.try_get("name").map_err(invalid)?;
        let token_hash: String = row.try_get("token_hash").map_err(invalid)?;
        let token_prefix: String = row.try_get("token_prefix").map_err(invalid)?;
        let description: Option<String> = row.try_get("description").map_err(invalid)?;
        let combo_id: Option<String> = row.try_get("combo_id").map_err(invalid)?;
        let allowed_models: Option<String> = row.try_get("allowed_models").map_err(invalid)?;
        let max_tokens: Option<i64> = row.try_get("max_tokens_per_request").map_err(invalid)?;
        let per_minute: Option<i64> = row.try_get("max_requests_per_minute").map_err(invalid)?;
        let per_day: Option<i64> = row.try_get("max_requests_per_day").map_err(invalid)?;
        let max_cost: Option<f64> = row.try_get("max_cost_per_day").map_err(invalid)?;
        let enabled: Option<i64> = row.try_get("enabled").map_err(invalid)?;
        let created_at: i64 = row.try_get("created_at").map_err(invalid)?;
        let updated_at: i64 = row.try_get("updated_at").map_err(invalid)?;
        let expires_at: Option<i64> = row.try_get("expires_at").map_err(invalid)?;
        let last_used_at: Option<i64> = row.try_get("last_used_at").map_err(invalid)?;
        let metadata: Option<String> = row.try_get("metadata").map_err(invalid)?;
        let allowed_models = allowed_models.unwrap_or_else(|| "[]".to_owned());
        let patterns_valid = serde_json::from_str::<Vec<String>>(&allowed_models).is_ok();
        let metadata = metadata.unwrap_or_else(|| "{}".to_owned());
        let hash_valid = token_hash.len() == 64
            && token_hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        let per_minute = per_minute.unwrap_or(60);
        let per_day = per_day.unwrap_or(10_000);
        if !text(&id, 256)
            || !text(&name, 1_024)
            || !hash_valid
            || !text(&token_prefix, 64)
            || !patterns_valid
            || per_minute <= 0
            || per_day <= 0
            || !matches!(enabled, None | Some(0 | 1))
            || max_cost.is_some_and(|cost| !cost.is_finite() || cost < 0.0)
        {
            return Err("invalid legacy relay token");
        }
        sqlx::query("INSERT INTO redrouter_relay_tokens (id, name, token_hash, token_prefix, description, combo_id, allowed_models, max_tokens_per_request, max_requests_per_minute, max_requests_per_day, max_cost_per_day, enabled, created_at, updated_at, expires_at, last_used_at, metadata, client_key_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&name)
            .bind(&token_hash)
            .bind(&token_prefix)
            .bind(description.unwrap_or_default())
            .bind(&combo_id)
            .bind(&allowed_models)
            .bind(max_tokens.unwrap_or(128_000))
            .bind(per_minute)
            .bind(per_day)
            .bind(max_cost.unwrap_or(0.0))
            .bind(enabled.unwrap_or(1))
            .bind(created_at)
            .bind(updated_at)
            .bind(expires_at)
            .bind(last_used_at)
            .bind(&metadata)
            .bind(client_key)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination relay token")?;
        report.tokens += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit relay token import")?;
    report.client_key_id = Some(client_key.to_owned());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn database(path: &Path, sql: &str) {
        let mut connection = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true),
        )
        .await
        .unwrap();
        sqlx::raw_sql(sql).execute(&mut connection).await.unwrap();
        connection.close().await.unwrap();
    }

    #[tokio::test]
    async fn legacy_relay_tokens_need_an_imported_client_key() {
        let directory = tempfile::TempDir::new().unwrap();
        let source = directory.path().join("legacy.sqlite");
        let destination = directory.path().join("native.sqlite");
        let hash = "a".repeat(64);
        database(&source, &format!(
            "CREATE TABLE relay_tokens (id TEXT PRIMARY KEY, name TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE, token_prefix TEXT NOT NULL, description TEXT DEFAULT '', combo_id TEXT, allowed_models TEXT DEFAULT '[]', max_tokens_per_request INTEGER DEFAULT 128000, max_requests_per_minute INTEGER DEFAULT 60, max_requests_per_day INTEGER DEFAULT 10000, max_cost_per_day REAL DEFAULT 0, enabled INTEGER DEFAULT 1, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, expires_at INTEGER, last_used_at INTEGER, metadata TEXT DEFAULT '{{}}');
             INSERT INTO relay_tokens (id, name, token_hash, token_prefix, allowed_models, created_at, updated_at) VALUES ('rl_1', 'edge', '{hash}', 'rl_abcdefgh', '[\"claude-*\"]', 1767323045, 1767323045);"
        ))
        .await;
        database(
            &destination,
            "CREATE TABLE redrouter_control_client_keys (id TEXT PRIMARY KEY); INSERT INTO redrouter_control_client_keys VALUES ('key-a');",
        )
        .await;
        let refusal = import_as(&source, &destination, None).await.unwrap_err();
        assert!(refusal.contains(CLIENT_KEY_ENV));
        assert!(import_as(&source, &destination, Some("key-b"))
            .await
            .is_err());
        let report = import_as(&source, &destination, Some("key-a"))
            .await
            .unwrap();
        assert_eq!(report.tokens, 1);
        assert_eq!(report.client_key_id.as_deref(), Some("key-a"));
        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
                .await
                .unwrap();
        let row: (String, String, String, i64) = sqlx::query_as(
            "SELECT token_hash, allowed_models, client_key_id, max_requests_per_minute FROM redrouter_relay_tokens WHERE id = 'rl_1'",
        )
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(
            row,
            (hash, "[\"claude-*\"]".to_owned(), "key-a".to_owned(), 60)
        );
        connection.close().await.unwrap();
    }
}
