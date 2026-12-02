//! Offline import of the legacy exclusive connection leases
//! (`exclusive_connection_leases`, `src/lib/db/exclusiveConnectionLeases.ts`).
//!
//! Every row keeps its id, owner hash, key, account, generation, state and
//! timestamps, so a live lease keeps fencing its owner after the cutover and
//! an owner's next lease continues its generation count. An expired active
//! row is expired by the daemon on first use, as the legacy store does.
use crate::control_plane::session_leases;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct SessionLeaseImport {
    pub imported: usize,
    pub active: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<SessionLeaseImport, &'static str> {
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
) -> Result<SessionLeaseImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'exclusive_connection_leases'",
    )
    .fetch_one(&mut *input)
    .await
    .map_err(|_| "cannot inspect legacy session leases")?;
    let mut report = SessionLeaseImport::default();
    if present == 0 {
        return Ok(report);
    }
    let rows = sqlx::query("SELECT id, lease_owner_hash, api_key_id, provider, connection_id, generation, state, acquired_at, renewed_at, expires_at, ended_at, end_reason FROM exclusive_connection_leases ORDER BY id")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy session leases")?;
    if rows.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start session lease import")?;
    for statement in [
        session_leases::CREATE,
        session_leases::CREATE_ACTIVE_OWNER_INDEX,
        session_leases::CREATE_ACTIVE_CONNECTION_INDEX,
        session_leases::CREATE_HISTORY_INDEX,
        session_leases::CREATE_EXPIRY_INDEX,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination session leases")?;
    }
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_session_leases")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination session leases unavailable")?;
    if existing != 0 {
        return Err("destination session leases are already in use");
    }
    for row in &rows {
        let invalid = |_| "invalid legacy session lease";
        let id: i64 = row.try_get("id").map_err(invalid)?;
        let owner_hash: String = row.try_get("lease_owner_hash").map_err(invalid)?;
        let api_key_id: String = row.try_get("api_key_id").map_err(invalid)?;
        let provider: String = row.try_get("provider").map_err(invalid)?;
        let connection_id: String = row.try_get("connection_id").map_err(invalid)?;
        let generation: i64 = row.try_get("generation").map_err(invalid)?;
        let state: String = row.try_get("state").map_err(invalid)?;
        let acquired_at: String = row.try_get("acquired_at").map_err(invalid)?;
        let renewed_at: String = row.try_get("renewed_at").map_err(invalid)?;
        let expires_at: String = row.try_get("expires_at").map_err(invalid)?;
        let ended_at: Option<String> = row.try_get("ended_at").map_err(invalid)?;
        let end_reason: Option<String> = row.try_get("end_reason").map_err(invalid)?;
        if id <= 0
            || !hash(&owner_hash)
            || !text(&api_key_id, 256)
            || !text(&provider, 256)
            || !text(&connection_id, 512)
            || generation <= 0
            || !session_leases::STATES.contains(&state.as_str())
            || !text(&acquired_at, 64)
            || !text(&renewed_at, 64)
            || !text(&expires_at, 64)
            || ended_at.as_deref().is_some_and(|value| !text(value, 64))
            || end_reason.as_deref().is_some_and(|value| !text(value, 64))
        {
            return Err("invalid legacy session lease");
        }
        sqlx::query("INSERT INTO redrouter_session_leases (id, lease_owner_hash, api_key_id, provider, connection_id, generation, state, acquired_at, renewed_at, expires_at, ended_at, end_reason) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(id)
            .bind(&owner_hash)
            .bind(&api_key_id)
            .bind(&provider)
            .bind(&connection_id)
            .bind(generation)
            .bind(&state)
            .bind(&acquired_at)
            .bind(&renewed_at)
            .bind(&expires_at)
            .bind(&ended_at)
            .bind(&end_reason)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination session lease")?;
        report.imported += 1;
        if state == "ACTIVE" {
            report.active += 1;
        }
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit session lease import")?;
    Ok(report)
}
