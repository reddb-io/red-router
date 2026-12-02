//! Offline import of the legacy `memories` table
//! (`src/lib/db/migrations/015_create_memories.sql`, `023`, `083`, `111`)
//! into `redrouter_memories`.
//!
//! A memory keeps its legacy owner (`api_key_id`, the legacy client key id
//! the key importer keeps), session, type, key, content, metadata, ISO
//! timestamps, expiry and access telemetry; the full-text index is rebuilt
//! by the destination triggers. The legacy FTS and vector bookkeeping
//! (`memory_fts`, `memory_id`, `needs_reindex`, `memory_vec_meta`) is derived
//! data and is dropped. Metadata that does not parse is dropped, as the
//! legacy reader treats it as empty. The destination table must be empty.
use crate::control_plane::memories;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct MemoryImport {
    pub memories: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<MemoryImport, &'static str> {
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

fn valid_text(value: &str, max: usize) -> bool {
    value.len() <= max && !value.contains('\0')
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<MemoryImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('memories')")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot inspect legacy memories")?;
    let mut report = MemoryImport::default();
    if columns.is_empty() {
        return Ok(report);
    }
    let optional = |name: &str, fallback: &str| {
        if columns.iter().any(|column| column == name) {
            name.to_owned()
        } else {
            format!("{fallback} AS {name}")
        }
    };
    let sql = format!(
        "SELECT id, api_key_id, session_id, type, key, content, metadata, created_at, updated_at, expires_at, {}, {} FROM memories ORDER BY rowid",
        optional("access_count", "0"),
        optional("last_accessed_at", "NULL"),
    );
    let rows = sqlx::query(&sql)
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy memories")?;
    if rows.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start memory import")?;
    for statement in [
        memories::CREATE,
        memories::CREATE_KEY_INDEX,
        memories::CREATE_CREATED_INDEX,
        memories::CREATE_FTS,
        memories::CREATE_FTS_INSERT,
        memories::CREATE_FTS_DELETE,
        memories::CREATE_FTS_UPDATE,
        crate::control_plane::memory_vectors::CREATE,
        crate::control_plane::memory_vectors::CREATE_DELETE,
        crate::control_plane::memory_vectors::CREATE_UPDATE,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination memory table")?;
    }
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_memories")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination memory table unavailable")?;
    if existing != 0 {
        return Err("destination memory table is already in use");
    }
    let mut ids = HashSet::new();
    for row in &rows {
        let invalid = |_| "invalid legacy memory";
        let id: String = row.try_get("id").map_err(invalid)?;
        let api_key_id: String = row.try_get("api_key_id").map_err(invalid)?;
        let memory_type: String = row.try_get("type").map_err(invalid)?;
        let content: String = row.try_get("content").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        let session_id: Option<String> = row.try_get("session_id").map_err(invalid)?;
        let key: Option<String> = row.try_get("key").map_err(invalid)?;
        let expires_at: Option<String> = row.try_get("expires_at").map_err(invalid)?;
        let last_accessed_at: Option<String> = row.try_get("last_accessed_at").map_err(invalid)?;
        let access_count: i64 = row.try_get("access_count").map_err(invalid)?;
        if id.is_empty()
            || !valid_text(&id, 256)
            || id.chars().any(char::is_control)
            || !ids.insert(id.clone())
            || !valid_text(&api_key_id, 256)
            || !crate::memory::TYPES.contains(&memory_type.as_str())
            || !valid_text(&content, 1 << 24)
            || access_count < 0
            || [Some(&created_at), Some(&updated_at)]
                .into_iter()
                .chain([
                    session_id.as_ref(),
                    key.as_ref(),
                    expires_at.as_ref(),
                    last_accessed_at.as_ref(),
                ])
                .flatten()
                .any(|text| !valid_text(text, 4096))
        {
            return Err("invalid legacy memory");
        }
        let metadata: Option<String> = row
            .try_get::<Option<String>, _>("metadata")
            .map_err(invalid)?
            .filter(|text| serde_json::from_str::<serde_json::Value>(text).is_ok());
        sqlx::query("INSERT INTO redrouter_memories (id, api_key_id, session_id, type, key, content, metadata, created_at, updated_at, expires_at, access_count, last_accessed_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&api_key_id)
            .bind(&session_id)
            .bind(&memory_type)
            .bind(&key)
            .bind(&content)
            .bind(&metadata)
            .bind(&created_at)
            .bind(&updated_at)
            .bind(&expires_at)
            .bind(access_count)
            .bind(&last_accessed_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination memory")?;
        report.memories += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit memory import")?;
    Ok(report)
}
