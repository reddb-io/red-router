//! Offline import of the legacy registered keys and their issuance limits
//! (`src/lib/db/migrations/008_registered_keys.sql`: `registered_keys`,
//! `provider_key_limits` and `account_key_limits`).
//!
//! The legacy store keeps only each key's SHA-256 and display prefix, so the
//! rows are copied as they are: revoked and expired keys stay listed, the
//! issuance counters and their window keys carry over (a stale window resets
//! on the next check, as it would have in the legacy store) and timestamps
//! keep their legacy text. A destination that already holds registered keys
//! or limits is refused.
use crate::control_plane::registered_keys;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct RegisteredKeyImport {
    pub keys: usize,
    pub revoked: usize,
    pub provider_limits: usize,
    pub account_limits: usize,
}

pub async fn import(
    source: &Path,
    destination: &Path,
) -> Result<RegisteredKeyImport, &'static str> {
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

fn valid_text(value: &str, maximum: usize) -> bool {
    value.chars().count() <= maximum && !value.chars().any(char::is_control)
}

fn valid_time(value: &str) -> bool {
    value.len() <= 64 && !value.chars().any(char::is_control)
}

async fn present(input: &mut SqliteConnection, table: &str) -> Result<bool, &'static str> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
    )
    .bind(table)
    .fetch_one(&mut *input)
    .await
    .map(|count| count > 0)
    .map_err(|_| "cannot inspect legacy registered keys")
}

async fn rows(
    input: &mut SqliteConnection,
    table: &str,
    sql: &str,
) -> Result<Vec<sqlx::sqlite::SqliteRow>, &'static str> {
    if !present(input, table).await? {
        return Ok(Vec::new());
    }
    sqlx::query(sql)
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy registered keys")
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<RegisteredKeyImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = RegisteredKeyImport::default();
    let keys = rows(input, "registered_keys", "SELECT id, key, key_prefix, name, provider, account_id, is_active, revoked_at, expires_at, idempotency_key, daily_budget, hourly_budget, daily_used, hourly_used, last_reset_day, last_reset_hour, created_at, updated_at FROM registered_keys ORDER BY rowid").await?;
    let mut limits = Vec::new();
    for (scope, table, column) in [
        ("provider", "provider_key_limits", "provider"),
        ("account", "account_key_limits", "account_id"),
    ] {
        let found = rows(input, table, &format!("SELECT {column} AS subject, max_active_keys, daily_issue_limit, hourly_issue_limit, daily_issued, hourly_issued, last_reset_day, last_reset_hour, updated_at FROM {table} ORDER BY rowid")).await?;
        limits.extend(found.into_iter().map(|row| (scope, row)));
    }
    if keys.is_empty() && limits.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start registered key import")?;
    for statement in [
        registered_keys::CREATE,
        registered_keys::CREATE_PROVIDER_INDEX,
        registered_keys::CREATE_ACCOUNT_INDEX,
        registered_keys::CREATE_LIMITS,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination registered keys")?;
    }
    let existing: i64 = sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM redrouter_registered_keys) + (SELECT COUNT(*) FROM redrouter_registered_key_limits)")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination registered keys unavailable")?;
    if existing != 0 {
        return Err("destination registered keys are already configured");
    }
    let mut hashes = HashSet::new();
    let mut idempotency_keys = HashSet::new();
    for row in &keys {
        let invalid = |_| "invalid legacy registered key";
        let id: String = row.try_get("id").map_err(invalid)?;
        let hash: String = row.try_get("key").map_err(invalid)?;
        let prefix: String = row.try_get("key_prefix").map_err(invalid)?;
        let name: String = row.try_get("name").map_err(invalid)?;
        let provider: String = row.try_get("provider").map_err(invalid)?;
        let account_id: String = row.try_get("account_id").map_err(invalid)?;
        let active: i64 = row.try_get("is_active").map_err(invalid)?;
        let revoked_at: Option<String> = row.try_get("revoked_at").map_err(invalid)?;
        let expires_at: Option<String> = row.try_get("expires_at").map_err(invalid)?;
        let idempotency_key: Option<String> = row.try_get("idempotency_key").map_err(invalid)?;
        let daily_budget: Option<i64> = row.try_get("daily_budget").map_err(invalid)?;
        let hourly_budget: Option<i64> = row.try_get("hourly_budget").map_err(invalid)?;
        let daily_used: i64 = row.try_get("daily_used").map_err(invalid)?;
        let hourly_used: i64 = row.try_get("hourly_used").map_err(invalid)?;
        let last_reset_day: String = row.try_get("last_reset_day").map_err(invalid)?;
        let last_reset_hour: String = row.try_get("last_reset_hour").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        if id.is_empty() || !valid_text(&id, 128) {
            return Err("invalid legacy registered key id");
        }
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("invalid legacy registered key hash");
        }
        let hash = hash.to_ascii_lowercase();
        if !hashes.insert(hash.clone()) {
            return Err("duplicate legacy registered key hash");
        }
        if idempotency_key
            .as_ref()
            .is_some_and(|key| !idempotency_keys.insert(key.clone()))
        {
            return Err("duplicate legacy registered key idempotency key");
        }
        if !valid_text(&prefix, 64)
            || !valid_text(&name, 1024)
            || !valid_text(&provider, 256)
            || !valid_text(&account_id, 256)
            || idempotency_key
                .as_deref()
                .is_some_and(|key| !valid_text(key, 1024))
        {
            return Err("invalid legacy registered key text");
        }
        if !matches!(active, 0 | 1) {
            return Err("invalid legacy registered key state");
        }
        if [&created_at, &updated_at, &last_reset_day, &last_reset_hour]
            .iter()
            .any(|at| !valid_time(at))
            || [&revoked_at, &expires_at]
                .iter()
                .any(|at| at.as_deref().is_some_and(|at| !valid_time(at)))
        {
            return Err("invalid legacy registered key timestamp");
        }
        if [daily_budget, hourly_budget]
            .iter()
            .any(|budget| budget.is_some_and(|budget| budget <= 0))
            || daily_used < 0
            || hourly_used < 0
        {
            return Err("invalid legacy registered key budget");
        }
        sqlx::query("INSERT INTO redrouter_registered_keys (id, key_hash, key_prefix, name, provider, account_id, is_active, revoked_at, expires_at, idempotency_key, daily_budget, hourly_budget, daily_used, hourly_used, last_reset_day, last_reset_hour, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&hash)
            .bind(&prefix)
            .bind(&name)
            .bind(&provider)
            .bind(&account_id)
            .bind(active)
            .bind(&revoked_at)
            .bind(&expires_at)
            .bind(&idempotency_key)
            .bind(daily_budget)
            .bind(hourly_budget)
            .bind(daily_used)
            .bind(hourly_used)
            .bind(&last_reset_day)
            .bind(&last_reset_hour)
            .bind(&created_at)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination registered key")?;
        report.keys += 1;
        report.revoked += usize::from(active == 0);
    }
    for (scope, row) in &limits {
        let invalid = |_| "invalid legacy registered key limit";
        let subject: String = row.try_get("subject").map_err(invalid)?;
        let maximum: Option<i64> = row.try_get("max_active_keys").map_err(invalid)?;
        let daily_limit: Option<i64> = row.try_get("daily_issue_limit").map_err(invalid)?;
        let hourly_limit: Option<i64> = row.try_get("hourly_issue_limit").map_err(invalid)?;
        let daily_issued: i64 = row.try_get("daily_issued").map_err(invalid)?;
        let hourly_issued: i64 = row.try_get("hourly_issued").map_err(invalid)?;
        let last_reset_day: String = row.try_get("last_reset_day").map_err(invalid)?;
        let last_reset_hour: String = row.try_get("last_reset_hour").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        if !valid_text(&subject, 256) {
            return Err("invalid legacy registered key limit subject");
        }
        if [maximum, daily_limit, hourly_limit]
            .iter()
            .any(|limit| limit.is_some_and(|limit| limit <= 0))
            || daily_issued < 0
            || hourly_issued < 0
        {
            return Err("invalid legacy registered key limit");
        }
        if [&last_reset_day, &last_reset_hour, &updated_at]
            .iter()
            .any(|at| !valid_time(at))
        {
            return Err("invalid legacy registered key limit timestamp");
        }
        sqlx::query("INSERT INTO redrouter_registered_key_limits (scope, subject, max_active_keys, daily_issue_limit, hourly_issue_limit, daily_issued, hourly_issued, last_reset_day, last_reset_hour, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(*scope)
            .bind(&subject)
            .bind(maximum)
            .bind(daily_limit)
            .bind(hourly_limit)
            .bind(daily_issued)
            .bind(hourly_issued)
            .bind(&last_reset_day)
            .bind(&last_reset_hour)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination registered key limit")?;
        if *scope == "provider" {
            report.provider_limits += 1;
        } else {
            report.account_limits += 1;
        }
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit registered key import")?;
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

    const SCHEMA: &str = r#"
        CREATE TABLE registered_keys (id TEXT PRIMARY KEY, key TEXT NOT NULL UNIQUE, key_prefix TEXT NOT NULL, name TEXT NOT NULL, provider TEXT NOT NULL DEFAULT '', account_id TEXT NOT NULL DEFAULT '', is_active INTEGER NOT NULL DEFAULT 1, revoked_at TEXT, expires_at TEXT, idempotency_key TEXT UNIQUE, daily_budget INTEGER, hourly_budget INTEGER, daily_used INTEGER NOT NULL DEFAULT 0, hourly_used INTEGER NOT NULL DEFAULT 0, last_reset_day TEXT NOT NULL DEFAULT '', last_reset_hour TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL DEFAULT (datetime('now')), updated_at TEXT NOT NULL DEFAULT (datetime('now')));
        CREATE TABLE provider_key_limits (provider TEXT PRIMARY KEY, max_active_keys INTEGER, daily_issue_limit INTEGER, hourly_issue_limit INTEGER, daily_issued INTEGER NOT NULL DEFAULT 0, hourly_issued INTEGER NOT NULL DEFAULT 0, last_reset_day TEXT NOT NULL DEFAULT '', last_reset_hour TEXT NOT NULL DEFAULT '', updated_at TEXT NOT NULL DEFAULT (datetime('now')));
        CREATE TABLE account_key_limits (account_id TEXT PRIMARY KEY, max_active_keys INTEGER, daily_issue_limit INTEGER, hourly_issue_limit INTEGER, daily_issued INTEGER NOT NULL DEFAULT 0, hourly_issued INTEGER NOT NULL DEFAULT 0, last_reset_day TEXT NOT NULL DEFAULT '', last_reset_hour TEXT NOT NULL DEFAULT '', updated_at TEXT NOT NULL DEFAULT (datetime('now')));
    "#;

    const ROWS: &str = r#"
        INSERT INTO registered_keys VALUES ('k1', 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA', 'ork_abcdefgh', 'ci', 'openai', 'acct-1', 1, NULL, '2030-01-01T00:00:00Z', 'idem-1', 10, NULL, 3, 1, '2026-01-02', '2026-01-02T03', '2026-01-02 03:04:05', '2026-01-02 03:04:05');
        INSERT INTO registered_keys VALUES ('k2', 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 'ork_zyxwvuts', 'old', '', '', 0, '2026-01-03 00:00:00', NULL, NULL, NULL, NULL, 0, 0, '', '', '2026-01-01 00:00:00', '2026-01-03 00:00:00');
        INSERT INTO provider_key_limits VALUES ('openai', 5, NULL, 2, 1, 1, '2026-01-02', '2026-01-02T03', '2026-01-02 03:04:05');
        INSERT INTO account_key_limits VALUES ('acct-1', NULL, 3, NULL, 1, 1, '2026-01-02', '2026-01-02T03', '2026-01-02 03:04:05');
    "#;

    #[tokio::test]
    async fn legacy_keys_and_limits_import_once() {
        let directory = tempfile::TempDir::new().unwrap();
        let source = directory.path().join("legacy.sqlite");
        let destination = directory.path().join("native.sqlite");
        database(&source, &format!("{SCHEMA}{ROWS}")).await;
        database(&destination, "SELECT 1").await;
        let report = import(&source, &destination).await.unwrap();
        assert_eq!(
            (
                report.keys,
                report.revoked,
                report.provider_limits,
                report.account_limits
            ),
            (2, 1, 1, 1)
        );
        let mut saved =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
                .await
                .unwrap();
        let keys: Vec<String> = sqlx::query_scalar("SELECT id || '|' || key_hash || '|' || is_active || '|' || COALESCE(idempotency_key, '-') || '|' || created_at FROM redrouter_registered_keys ORDER BY id")
            .fetch_all(&mut saved)
            .await
            .unwrap();
        assert_eq!(
            keys,
            [
                format!("k1|{}|1|idem-1|2026-01-02 03:04:05", "a".repeat(64)),
                format!("k2|{}|0|-|2026-01-01 00:00:00", "b".repeat(64)),
            ]
        );
        let limits: Vec<String> = sqlx::query_scalar("SELECT scope || '|' || subject || '|' || COALESCE(max_active_keys, '-') || '|' || COALESCE(daily_issue_limit, '-') || '|' || COALESCE(hourly_issue_limit, '-') FROM redrouter_registered_key_limits ORDER BY scope")
            .fetch_all(&mut saved)
            .await
            .unwrap();
        assert_eq!(limits, ["account|acct-1|-|3|-", "provider|openai|5|-|2"]);
        saved.close().await.unwrap();
        assert_eq!(
            import(&source, &destination).await.unwrap_err(),
            "destination registered keys are already configured"
        );
    }

    #[tokio::test]
    async fn an_empty_legacy_store_imports_nothing() {
        let directory = tempfile::TempDir::new().unwrap();
        let source = directory.path().join("legacy.sqlite");
        let destination = directory.path().join("native.sqlite");
        database(&source, SCHEMA).await;
        database(&destination, "SELECT 1").await;
        let report = import(&source, &destination).await.unwrap();
        assert_eq!(
            report.keys + report.provider_limits + report.account_limits,
            0
        );
    }
}
