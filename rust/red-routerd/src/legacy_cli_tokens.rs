//! Offline import of the legacy CLI access tokens
//! (`src/lib/db/migrations/100_cli_access_tokens.sql`).
//!
//! The legacy store keeps only each token's SHA-256 and display prefix, so
//! the rows are copied as they are and every imported token keeps working
//! with the secret its holder already has. Revoked and expired tokens are
//! imported too: they stay listed and keep refusing. A scope outside `read`,
//! `write` and `admin` is stored as `read`, the scope the legacy
//! `normalizeScope` gave it. A destination that already holds tokens is
//! refused.
use crate::control_plane::cli_tokens;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct CliTokenImport {
    pub imported: usize,
    pub revoked: usize,
    /// Rows whose stored scope was not a legacy scope and imported as `read`.
    pub normalized_scopes: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<CliTokenImport, &'static str> {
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

/// Printable ASCII without spaces: ids and prefixes travel in headers.
fn valid_token_text(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn valid_time(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && !value.chars().any(char::is_control)
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<CliTokenImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = CliTokenImport::default();
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cli_access_tokens'",
    )
    .fetch_one(&mut *input)
    .await
    .map_err(|_| "cannot inspect legacy CLI access tokens")?;
    if present == 0 {
        return Ok(report);
    }
    let rows = sqlx::query("SELECT id, token_hash, token_prefix, name, scope, created_at, last_used_at, expires_at, revoked_at FROM cli_access_tokens ORDER BY id")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy CLI access tokens")?;
    if rows.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start CLI access token import")?;
    sqlx::query(cli_tokens::CREATE)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot initialize destination CLI access tokens")?;
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_cli_access_tokens")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination CLI access tokens unavailable")?;
    if existing != 0 {
        return Err("destination CLI access tokens are already configured");
    }
    let mut hashes = HashSet::new();
    for row in &rows {
        let invalid = |_| "invalid legacy CLI access token";
        let id: String = row.try_get("id").map_err(invalid)?;
        let hash: String = row.try_get("token_hash").map_err(invalid)?;
        let prefix: String = row.try_get("token_prefix").map_err(invalid)?;
        let name: String = row.try_get("name").map_err(invalid)?;
        let scope: Option<String> = row.try_get("scope").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let last_used_at: Option<String> = row.try_get("last_used_at").map_err(invalid)?;
        let expires_at: Option<String> = row.try_get("expires_at").map_err(invalid)?;
        let revoked_at: Option<String> = row.try_get("revoked_at").map_err(invalid)?;
        if !valid_token_text(&id, 128) {
            return Err("invalid legacy CLI access token id");
        }
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("invalid legacy CLI access token hash");
        }
        let hash = hash.to_ascii_lowercase();
        if !hashes.insert(hash.clone()) {
            return Err("duplicate legacy CLI access token hash");
        }
        if !valid_token_text(&prefix, 64) {
            return Err("invalid legacy CLI access token prefix");
        }
        if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
            return Err("invalid legacy CLI access token name");
        }
        if !valid_time(&created_at)
            || [&last_used_at, &expires_at, &revoked_at]
                .iter()
                .any(|at| at.as_deref().is_some_and(|at| !valid_time(at)))
        {
            return Err("invalid legacy CLI access token timestamp");
        }
        let parsed = scope.as_deref().and_then(cli_tokens::Scope::parse);
        report.normalized_scopes += usize::from(parsed.is_none());
        let scope = parsed.unwrap_or(cli_tokens::Scope::Read);
        sqlx::query("INSERT INTO redrouter_cli_access_tokens (id, token_hash, token_prefix, name, scope, created_at, last_used_at, expires_at, revoked_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&hash)
            .bind(&prefix)
            .bind(&name)
            .bind(scope.as_str())
            .bind(&created_at)
            .bind(&last_used_at)
            .bind(&expires_at)
            .bind(&revoked_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination CLI access token")?;
        report.imported += 1;
        report.revoked += usize::from(revoked_at.is_some());
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit CLI access token import")?;
    Ok(report)
}
