//! Offline import of the legacy management MCP server's tool audit trail
//! (`mcp_tool_audit`, migration `002`) into `redrouter_mcp_tool_audit`,
//! and of the CCR store's durable tier (`ccr_blocks`, migration `139`)
//! into `redrouter_ccr_blocks`.
//!
//! Every audit row keeps its tool, input hash, output summary, duration, key
//! id, success flag, error code and `datetime('now')` timestamp, so
//! `/api/mcp/audit` and its 24-hour statistics read on. Row ids are
//! renumbered in the legacy order. Every unexpired CCR block keeps its owner
//! (the legacy key id the key importer keeps, an MCP session, or the
//! anonymous owner), content, sizes, content type, source and timestamps; an
//! expired block is dropped, as the legacy reader would. Each destination
//! table must be empty.
use crate::control_plane::mcp_server;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct McpImport {
    pub audit_entries: usize,
    pub ccr_blocks: usize,
    pub expired_ccr_blocks: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<McpImport, &'static str> {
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
) -> Result<McpImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = McpImport::default();
    copy_audit(input, output, &mut report).await?;
    copy_blocks(input, output, &mut report).await?;
    Ok(report)
}

async fn copy_audit(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
    report: &mut McpImport,
) -> Result<(), &'static str> {
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('mcp_tool_audit')")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot inspect legacy MCP audit")?;
    if columns.is_empty() {
        return Ok(());
    }
    let rows = sqlx::query("SELECT tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code, created_at FROM mcp_tool_audit ORDER BY id")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy MCP audit")?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start MCP audit import")?;
    for statement in [
        mcp_server::CREATE_AUDIT,
        mcp_server::CREATE_AUDIT_TOOL_INDEX,
        mcp_server::CREATE_AUDIT_CREATED_INDEX,
        mcp_server::CREATE_AUDIT_KEY_INDEX,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination MCP audit table")?;
    }
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_mcp_tool_audit")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination MCP audit table unavailable")?;
    if existing != 0 {
        return Err("destination MCP audit table is already in use");
    }
    for row in &rows {
        let invalid = |_| "invalid legacy MCP audit entry";
        let tool: String = row.try_get("tool_name").map_err(invalid)?;
        let input_hash: Option<String> = row.try_get("input_hash").map_err(invalid)?;
        let output_summary: Option<String> = row.try_get("output_summary").map_err(invalid)?;
        let duration_ms: Option<i64> = row.try_get("duration_ms").map_err(invalid)?;
        let api_key_id: Option<String> = row.try_get("api_key_id").map_err(invalid)?;
        let success: Option<i64> = row.try_get("success").map_err(invalid)?;
        let error_code: Option<String> = row.try_get("error_code").map_err(invalid)?;
        let created_at: Option<String> = row.try_get("created_at").map_err(invalid)?;
        if tool.is_empty()
            || !valid_text(&tool, 256)
            || [
                input_hash.as_ref(),
                output_summary.as_ref(),
                api_key_id.as_ref(),
                error_code.as_ref(),
                created_at.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(|text| !valid_text(text, 64 * 1024))
        {
            return Err("invalid legacy MCP audit entry");
        }
        sqlx::query("INSERT INTO redrouter_mcp_tool_audit (tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&tool)
            .bind(&input_hash)
            .bind(&output_summary)
            .bind(duration_ms)
            .bind(&api_key_id)
            .bind(success)
            .bind(&error_code)
            .bind(&created_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination MCP audit entry")?;
        report.audit_entries += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit MCP audit import")?;
    Ok(())
}

async fn copy_blocks(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
    report: &mut McpImport,
) -> Result<(), &'static str> {
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('ccr_blocks')")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot inspect legacy CCR blocks")?;
    if columns.is_empty() {
        return Ok(());
    }
    let rows = sqlx::query("SELECT principal_id, hash, content, bytes, chars, lines, content_type, source, created_at, last_accessed_at, expires_at FROM ccr_blocks ORDER BY rowid")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy CCR blocks")?;
    if rows.is_empty() {
        return Ok(());
    }
    let now = crate::compression_ccr::now_ms();
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start CCR block import")?;
    for statement in [
        crate::compression_ccr::CREATE_BLOCKS,
        crate::compression_ccr::CREATE_BLOCKS_EXPIRY_INDEX,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination CCR block table")?;
    }
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_ccr_blocks")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination CCR block table unavailable")?;
    if existing != 0 {
        return Err("destination CCR block table is already in use");
    }
    for row in &rows {
        let invalid = |_| "invalid legacy CCR block";
        let principal: String = row.try_get("principal_id").map_err(invalid)?;
        let hash: String = row.try_get("hash").map_err(invalid)?;
        let content: String = row.try_get("content").map_err(invalid)?;
        let content_type: String = row.try_get("content_type").map_err(invalid)?;
        let source: String = row.try_get("source").map_err(invalid)?;
        let numbers: Vec<i64> = [
            "bytes",
            "chars",
            "lines",
            "created_at",
            "last_accessed_at",
            "expires_at",
        ]
        .into_iter()
        .map(|column| row.try_get::<i64, _>(column))
        .collect::<Result<_, _>>()
        .map_err(invalid)?;
        if principal.is_empty()
            || !valid_text(&principal, 256)
            || hash.len() != 24
            || !hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            || content.len() > crate::compression_ccr::MAX_BLOCK_BYTES
            || !valid_text(&content_type, 512)
            || !valid_text(&source, 64)
            || numbers.iter().any(|number| *number < 0)
        {
            return Err("invalid legacy CCR block");
        }
        if numbers[5] <= now {
            report.expired_ccr_blocks += 1;
            continue;
        }
        sqlx::query("INSERT INTO redrouter_ccr_blocks (principal_id, hash, content, bytes, chars, lines, content_type, source, created_at, last_accessed_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&principal)
            .bind(&hash)
            .bind(&content)
            .bind(numbers[0])
            .bind(numbers[1])
            .bind(numbers[2])
            .bind(&content_type)
            .bind(&source)
            .bind(numbers[3])
            .bind(numbers[4])
            .bind(numbers[5])
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination CCR block")?;
        report.ccr_blocks += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit CCR block import")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn audit_rows_import_in_order() {
        let directory =
            std::env::temp_dir().join(format!("track-ee-legacy-mcp-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let source = directory.join("legacy.sqlite");
        let destination = directory.join("native.sqlite");
        let _ = std::fs::remove_file(&source);
        let _ = std::fs::remove_file(&destination);
        let mut legacy = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&source)
                .create_if_missing(true),
        )
        .await
        .unwrap();
        for statement in [
            "CREATE TABLE mcp_tool_audit (id INTEGER PRIMARY KEY AUTOINCREMENT, tool_name TEXT NOT NULL, input_hash TEXT, output_summary TEXT, duration_ms INTEGER, api_key_id TEXT, success INTEGER DEFAULT 1, error_code TEXT, created_at TEXT DEFAULT (datetime('now')))",
            "INSERT INTO mcp_tool_audit (tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code, created_at) VALUES ('omniroute_get_health', 'abc', '{}', 12, 'key-1', 1, NULL, '2026-01-01 00:00:00')",
            "INSERT INTO mcp_tool_audit (tool_name, input_hash, output_summary, duration_ms, api_key_id, success, error_code, created_at) VALUES ('omniroute_ccr_store', 'def', '(null)', 0, NULL, 0, 'scope_denied:missing_scopes', '2026-01-01 00:00:01')",
            "CREATE TABLE ccr_blocks (principal_id TEXT NOT NULL, hash TEXT NOT NULL, content TEXT NOT NULL, bytes INTEGER NOT NULL, chars INTEGER NOT NULL, lines INTEGER NOT NULL, content_type TEXT NOT NULL DEFAULT 'text/plain', source TEXT NOT NULL DEFAULT 'compression', created_at INTEGER NOT NULL, last_accessed_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, PRIMARY KEY (principal_id, hash))",
            "INSERT INTO ccr_blocks VALUES ('key-1', '0123456789abcdef01234567', 'kept block', 10, 10, 1, 'text/plain', 'compression', 1, 1, 99999999999999)",
            "INSERT INTO ccr_blocks VALUES ('key-1', 'fedcba9876543210fedcba98', 'old block', 9, 9, 1, 'text/plain', 'mcp', 1, 1, 2)",
        ] {
            sqlx::query(statement).execute(&mut legacy).await.unwrap();
        }
        legacy.close().await.unwrap();
        SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&destination)
                .create_if_missing(true),
        )
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
        let report = import(&source, &destination).await.unwrap();
        assert_eq!(report.audit_entries, 2);
        assert_eq!(report.ccr_blocks, 1);
        assert_eq!(report.expired_ccr_blocks, 1);
        let mut native =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
                .await
                .unwrap();
        let rows: Vec<(String, Option<String>, i64)> = sqlx::query_as(
            "SELECT tool_name, error_code, success FROM redrouter_mcp_tool_audit ORDER BY id",
        )
        .fetch_all(&mut native)
        .await
        .unwrap();
        assert_eq!(
            rows,
            [
                ("omniroute_get_health".to_owned(), None, 1),
                (
                    "omniroute_ccr_store".to_owned(),
                    Some("scope_denied:missing_scopes".to_owned()),
                    0
                ),
            ]
        );
        let blocks: Vec<(String, String)> =
            sqlx::query_as("SELECT principal_id, content FROM redrouter_ccr_blocks")
                .fetch_all(&mut native)
                .await
                .unwrap();
        assert_eq!(blocks, [("key-1".to_owned(), "kept block".to_owned())]);
        native.close().await.unwrap();
        // A second import refuses the table already in use.
        assert!(import(&source, &destination).await.is_err());
        let _ = std::fs::remove_dir_all(&directory);
    }
}
