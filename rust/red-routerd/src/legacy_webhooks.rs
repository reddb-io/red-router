//! Offline import of the legacy event webhooks (the `webhooks` table of
//! `src/lib/db/webhooks.ts`).
//!
//! Every row is checked like the native admin API checks a new webhook (kind,
//! target, events, description, metadata) and refused otherwise, so a
//! webhook the native daemon could not deliver never imports silently. The
//! legacy signing secret (plaintext in the legacy store) and metadata
//! (`enc:v1` or plaintext JSON) are re-encrypted under the native storage key.
//! The enabled flag, failure counter and last delivery carry over; the
//! delivery history (`webhook_deliveries`) is archived with the other logs.
use crate::control_plane::webhooks;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::BTreeMap;
use std::path::Path;
use zeroize::Zeroizing;

#[derive(Debug, Default, serde::Serialize)]
pub struct WebhookImport {
    pub imported: usize,
    /// Webhooks carrying a signing secret.
    pub signed: usize,
    /// Webhooks carrying metadata (a Telegram bot token).
    pub with_metadata: usize,
    pub disabled: usize,
}

/// A legacy SQLite `datetime('now')` (UTC) or an ISO timestamp.
fn legacy_time_ms(value: &str) -> Option<i64> {
    chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
        .map(|time| time.and_utc().timestamp_millis())
        .ok()
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(value)
                .ok()
                .map(|time| time.timestamp_millis())
        })
}

pub(crate) fn optional_time(value: Option<String>) -> Result<Option<i64>, &'static str> {
    value
        .filter(|value| !value.is_empty())
        .map(|value| legacy_time_ms(&value).ok_or("invalid legacy webhook timestamp"))
        .transpose()
}

pub async fn import(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<WebhookImport, &'static str> {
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
) -> Result<WebhookImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('webhooks')")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot inspect legacy webhooks")?;
    let mut report = WebhookImport::default();
    if columns.is_empty() {
        return Ok(report);
    }
    let has = |column: &str| columns.iter().any(|name| name == column);
    // `kind` and `metadata_encrypted` were added by a later legacy migration.
    let kind = if has("kind") { "kind" } else { "'custom'" };
    let metadata = if has("metadata_encrypted") {
        "CAST(metadata_encrypted AS TEXT)"
    } else {
        "NULL"
    };
    let rows = sqlx::query(&format!(
        "SELECT id, url, events, secret, enabled, description, created_at, last_triggered_at, last_status, failure_count, {kind} AS kind, {metadata} AS metadata FROM webhooks ORDER BY id"
    ))
    .fetch_all(&mut *input)
    .await
    .map_err(|_| "cannot read legacy webhooks")?;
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
        .map_err(|_| "cannot start webhook import")?;
    for statement in [
        webhooks::CREATE,
        webhooks::CREATE_DELIVERIES,
        webhooks::CREATE_DELIVERIES_INDEX,
        webhooks::CREATE_METADATA,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination webhooks")?;
    }
    for row in &rows {
        let invalid = |_| "invalid legacy webhook";
        let id: String = row.try_get("id").map_err(invalid)?;
        if id.is_empty() || id.chars().count() > 128 || id.chars().any(char::is_control) {
            return Err("invalid legacy webhook id");
        }
        let url: String = row.try_get("url").map_err(invalid)?;
        let kind = row
            .try_get::<Option<String>, _>("kind")
            .map_err(invalid)?
            .unwrap_or_else(|| "custom".to_owned());
        webhooks::validate_kind(&kind).map_err(|_| "unsupported legacy webhook kind")?;
        // Private targets are checked again on every delivery, against the
        // daemon's own policy; cloud metadata addresses are refused here.
        webhooks::validate_target(&kind, &url, true).map_err(|_| "invalid legacy webhook URL")?;
        let events = row
            .try_get::<Option<String>, _>("events")
            .map_err(invalid)?
            .unwrap_or_else(|| r#"["*"]"#.to_owned());
        let events: Vec<String> =
            serde_json::from_str(&events).map_err(|_| "invalid legacy webhook events")?;
        webhooks::validate_events(&events).map_err(|_| "unsupported legacy webhook events")?;
        let description = row
            .try_get::<Option<String>, _>("description")
            .map_err(invalid)?
            .unwrap_or_default();
        if description.chars().count() > 1_000 {
            return Err("invalid legacy webhook description");
        }
        let enabled = row
            .try_get::<Option<i64>, _>("enabled")
            .map_err(invalid)?
            .unwrap_or(1)
            != 0;
        let secret = row
            .try_get::<Option<String>, _>("secret")
            .map_err(invalid)?
            .filter(|secret| !secret.is_empty())
            .map(Zeroizing::new);
        let secret_ciphertext = match secret {
            Some(secret) => {
                let plain = crate::product::decrypt(&secret, Some(storage_key))
                    .map_err(|_| "cannot decrypt legacy webhook secret")?;
                if plain.is_empty() || plain.chars().count() > 500 {
                    return Err("invalid legacy webhook secret");
                }
                crate::control_plane::encrypt(&plain, &webhooks::secret_aad(&id), storage_key)?
            }
            None => String::new(),
        };
        let metadata = row
            .try_get::<Option<String>, _>("metadata")
            .map_err(invalid)?
            .filter(|metadata| !metadata.is_empty())
            .map(Zeroizing::new);
        let metadata_ciphertext = match metadata {
            Some(metadata) => {
                let plain = crate::product::decrypt(&metadata, Some(storage_key))
                    .map_err(|_| "cannot decrypt legacy webhook metadata")?;
                let parsed: BTreeMap<String, String> = serde_json::from_str(plain.as_str())
                    .map_err(|_| "invalid legacy webhook metadata")?;
                webhooks::validate_metadata(&parsed)
                    .map_err(|_| "invalid legacy webhook metadata")?;
                if parsed.is_empty() {
                    None
                } else {
                    let plain = Zeroizing::new(
                        serde_json::to_string(&parsed)
                            .map_err(|_| "invalid legacy webhook metadata")?,
                    );
                    Some(crate::control_plane::encrypt(
                        &plain,
                        &webhooks::metadata_aad(&id),
                        storage_key,
                    )?)
                }
            }
            None => None,
        };
        let created_at = optional_time(row.try_get("created_at").map_err(invalid)?)?.unwrap_or(now);
        let last_triggered_at = optional_time(row.try_get("last_triggered_at").map_err(invalid)?)?;
        let last_status: Option<i64> = row.try_get("last_status").map_err(invalid)?;
        let failure_count = row
            .try_get::<Option<i64>, _>("failure_count")
            .map_err(invalid)?
            .unwrap_or(0)
            .max(0);
        let existing: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_webhooks WHERE id = ?")
                .bind(&id)
                .fetch_one(&mut *target)
                .await
                .map_err(|_| "destination webhooks unavailable")?;
        if existing != 0 {
            return Err("destination webhook already exists");
        }
        sqlx::query("INSERT INTO redrouter_webhooks (id, url, events_json, secret_ciphertext, enabled, description, kind, created_at_unix_ms, last_triggered_at_unix_ms, last_status, failure_count) VALUES (?,?,?,?,?,?,?,?,?,?,?)")
            .bind(&id)
            .bind(&url)
            .bind(serde_json::to_string(&events).map_err(|_| "invalid legacy webhook events")?)
            .bind(&secret_ciphertext)
            .bind(i64::from(enabled))
            .bind(&description)
            .bind(&kind)
            .bind(created_at)
            .bind(last_triggered_at)
            .bind(last_status)
            .bind(failure_count)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination webhook")?;
        if let Some(ciphertext) = &metadata_ciphertext {
            sqlx::query("INSERT INTO redrouter_webhook_metadata (webhook_id, metadata_ciphertext) VALUES (?,?)")
                .bind(&id)
                .bind(ciphertext)
                .execute(&mut *target)
                .await
                .map_err(|_| "cannot write destination webhook")?;
            report.with_metadata += 1;
        }
        report.imported += 1;
        report.signed += usize::from(!secret_ciphertext.is_empty());
        report.disabled += usize::from(!enabled);
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit webhook import")?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_timestamps_parse_in_both_stored_forms() {
        assert_eq!(legacy_time_ms("1970-01-01 00:00:01"), Some(1_000));
        assert_eq!(
            legacy_time_ms("2026-01-02T03:04:05.678Z"),
            Some(1_767_323_045_678)
        );
        assert_eq!(legacy_time_ms("yesterday"), None);
        assert_eq!(optional_time(None), Ok(None));
        assert_eq!(optional_time(Some(String::new())), Ok(None));
        assert_eq!(
            optional_time(Some("soon".to_owned())),
            Err("invalid legacy webhook timestamp")
        );
    }
}
