//! Offline import of the legacy log export destinations (the
//! `log_export_destinations` table of `src/lib/db/logExportDestinations.ts`).
//!
//! OTLP and BigQuery destinations are checked like a new destination of the
//! admin API and refused otherwise; their secret field (the OTLP headers or
//! the BigQuery service account key, `enc:v1` or plaintext) is re-encrypted
//! under the native key. The legacy cursor
//! points into `call_logs`, which is archived rather than imported, so the
//! native cursor starts at the beginning of the request log; the exported
//! total and the last run carry over.
use crate::control_plane::log_export;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;
use zeroize::Zeroizing;

type ParseConfig =
    fn(
        &serde_json::Map<String, serde_json::Value>,
        bool,
    ) -> Result<serde_json::Map<String, serde_json::Value>, Vec<log_export::ConfigIssue>>;

#[derive(Debug, Default, serde::Serialize)]
pub struct LogExportImport {
    pub imported: usize,
    pub disabled: usize,
}

pub async fn import(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<LogExportImport, &'static str> {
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

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
    storage_key: &str,
) -> Result<LogExportImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = LogExportImport::default();
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'log_export_destinations'",
    )
    .fetch_one(&mut *input)
    .await
    .map_err(|_| "cannot inspect legacy log export destinations")?;
    if present == 0 {
        return Ok(report);
    }
    let rows = sqlx::query("SELECT id, name, type, enabled, config, batch_size, include_bodies, max_body_bytes, max_rows_per_run, exported_total, last_run_at, last_status, last_error, created_at, updated_at FROM log_export_destinations ORDER BY id")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy log export destinations")?;
    if rows.is_empty() {
        return Ok(report);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "system clock is before the Unix epoch")?
        .as_millis();
    let now = i64::try_from(now).map_err(|_| "system clock is out of range")?;
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start log export import")?;
    sqlx::query(log_export::CREATE)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot initialize destination log exports")?;
    for row in &rows {
        let invalid = |_| "invalid legacy log export destination";
        let id: String = row.try_get("id").map_err(invalid)?;
        if id.is_empty() || id.chars().count() > 128 || id.chars().any(char::is_control) {
            return Err("invalid legacy log export destination id");
        }
        let kind: String = row.try_get("type").map_err(invalid)?;
        let (secret_field, parse): (&str, ParseConfig) = match kind.as_str() {
            "otlp" => ("headers", log_export::parse_otlp),
            "bigquery" => ("serviceAccountJson", log_export::parse_bigquery),
            _ => return Err("unsupported legacy log export destination type"),
        };
        let name: String = row.try_get("name").map_err(invalid)?;
        if !(1..=200).contains(&name.chars().count()) {
            return Err("invalid legacy log export destination name");
        }
        let raw = row
            .try_get::<Option<String>, _>("config")
            .map_err(invalid)?
            .unwrap_or_else(|| "{}".to_owned());
        let mut config = serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|value| value.as_object().cloned())
            .ok_or("invalid legacy log export configuration")?;
        // The secret field, decrypted for the check and re-encrypted below.
        if let Some(secret) = config
            .get(secret_field)
            .and_then(serde_json::Value::as_str)
            .filter(|secret| !secret.is_empty())
        {
            let stored = Zeroizing::new(secret.to_owned());
            let plain = crate::product::decrypt(&stored, Some(storage_key))
                .map_err(|_| "cannot decrypt a legacy log export secret")?;
            config.insert(secret_field.to_owned(), plain.as_str().into());
        }
        // Private targets are checked again on every send, against the
        // daemon's own policy; cloud metadata addresses are refused here.
        let mut config =
            parse(&config, true).map_err(|_| "invalid legacy log export configuration")?;
        let secret = config
            .remove(secret_field)
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|secret| !secret.is_empty())
            .map(Zeroizing::new);
        let secret_ciphertext = match secret {
            Some(secret) => {
                let mut fields = serde_json::Map::new();
                fields.insert(secret_field.to_owned(), secret.as_str().into());
                let plain = Zeroizing::new(serde_json::Value::Object(fields).to_string());
                crate::control_plane::encrypt(&plain, &log_export::secret_aad(&id), storage_key)?
            }
            None => String::new(),
        };
        let number = |column: &str, default: i64, range: std::ops::RangeInclusive<i64>| {
            let value = row
                .try_get::<Option<i64>, _>(column)
                .map_err(|_| "invalid legacy log export destination")?
                .unwrap_or(default);
            if range.contains(&value) {
                Ok(value)
            } else {
                Err("invalid legacy log export limits")
            }
        };
        let batch_size = number("batch_size", 500, 1..=10_000)?;
        let max_body_bytes = number("max_body_bytes", 262_144, 1_024..=5_000_000)?;
        let max_rows_per_run = number("max_rows_per_run", 10_000, 1..=1_000_000)?;
        let exported_total = number("exported_total", 0, 0..=i64::MAX)?;
        let enabled = row
            .try_get::<Option<i64>, _>("enabled")
            .map_err(invalid)?
            .unwrap_or(0)
            != 0;
        let include_bodies = row
            .try_get::<Option<i64>, _>("include_bodies")
            .map_err(invalid)?
            .unwrap_or(0)
            != 0;
        let time = |column: &str| -> Result<Option<i64>, &'static str> {
            crate::legacy_webhooks::optional_time(
                row.try_get(column)
                    .map_err(|_| "invalid legacy log export destination")?,
            )
        };
        let created_at = time("created_at")?.unwrap_or(now);
        let updated_at = time("updated_at")?.unwrap_or(created_at);
        let last_run_at = time("last_run_at")?;
        let last_status: Option<String> = row.try_get("last_status").map_err(invalid)?;
        if last_status
            .as_deref()
            .is_some_and(|status| !matches!(status, "success" | "failure"))
        {
            return Err("invalid legacy log export status");
        }
        let last_error: Option<String> = row.try_get("last_error").map_err(invalid)?;
        let existing: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM redrouter_log_export_destinations WHERE id = ?",
        )
        .bind(&id)
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination log exports unavailable")?;
        if existing != 0 {
            return Err("destination log export destination already exists");
        }
        sqlx::query("INSERT INTO redrouter_log_export_destinations (id, name, type, enabled, config_json, secret_ciphertext, batch_size, include_bodies, max_body_bytes, max_rows_per_run, cursor_row_id, exported_total, last_run_at_unix_ms, last_status, last_error, created_at_unix_ms, updated_at_unix_ms) VALUES (?,?,?,?,?,?,?,?,?,?,0,?,?,?,?,?,?)")
            .bind(&id)
            .bind(&name)
            .bind(&kind)
            .bind(i64::from(enabled))
            .bind(serde_json::Value::Object(std::mem::take(&mut config)).to_string())
            .bind(&secret_ciphertext)
            .bind(batch_size)
            .bind(i64::from(include_bodies))
            .bind(max_body_bytes)
            .bind(max_rows_per_run)
            .bind(exported_total)
            .bind(last_run_at)
            .bind(last_status.as_deref())
            .bind(last_error.as_deref())
            .bind(created_at)
            .bind(updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination log export")?;
        report.imported += 1;
        report.disabled += usize::from(!enabled);
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit log export import")?;
    Ok(report)
}
