//! Offline staging of the legacy costed-usage sinks (`redrouter_usage_sinks`,
//! `src/lib/db/usageSinks.ts`), which the cutover used to refuse because a
//! sink holds transport credentials. Each sink is staged as one record
//! encrypted with the native storage key (its credential fields decrypted
//! with the legacy key first, never stored in plain text), and an operator
//! adopts it online as a native usage export (`legacy_usage_sink_adoption`),
//! which validates it like any export the admin API creates.
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;

pub(crate) const CREATE_STAGED: &str = "CREATE TABLE IF NOT EXISTS redrouter_legacy_usage_sinks_staged (sink_id TEXT PRIMARY KEY, name TEXT NOT NULL, sink_type TEXT NOT NULL, encrypted_record TEXT NOT NULL, adopted_export_id TEXT)";

/// The encryption context of a staged sink record.
pub(crate) fn staged_aad(id: &str) -> String {
    format!("legacy-usage-sink:{id}")
}

#[derive(Debug, Default, serde::Serialize)]
pub struct UsageSinkStage {
    pub staged: u64,
}

/// Legacy `parseConfig`: the `config` column, else the original webhook
/// `url` / `secret_encrypted` columns.
fn legacy_config(
    config: Option<&str>,
    url: &str,
    secret: &str,
) -> Result<serde_json::Map<String, serde_json::Value>, &'static str> {
    if let Some(raw) = config.filter(|raw| !raw.trim().is_empty()) {
        if let Ok(serde_json::Value::Object(object)) = serde_json::from_str(raw) {
            return Ok(object);
        }
    }
    let mut object = serde_json::Map::new();
    object.insert("url".into(), serde_json::Value::String(url.to_owned()));
    object.insert(
        "secret".into(),
        serde_json::Value::String(secret.to_owned()),
    );
    Ok(object)
}

pub async fn stage(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<UsageSinkStage, &'static str> {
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
    let read = async {
        let present: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='redrouter_usage_sinks'",
        )
        .fetch_one(&mut input)
        .await
        .map_err(|_| "cannot inspect legacy usage sinks")?;
        if present == 0 {
            return Ok(Vec::new());
        }
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('redrouter_usage_sinks')")
                .fetch_all(&mut input)
                .await
                .map_err(|_| "cannot inspect legacy usage sinks")?;
        let optional = |name: &str| {
            if columns.iter().any(|column| column == name) {
                name.to_owned()
            } else {
                format!("NULL AS {name}")
            }
        };
        let sql = format!(
            "SELECT id, name, url, secret_encrypted, mode, window_sec, api_key_ids, enabled, {}, {} FROM redrouter_usage_sinks ORDER BY created_at, id",
            optional("type"),
            optional("config")
        );
        let rows = sqlx::query(&sql)
            .fetch_all(&mut input)
            .await
            .map_err(|_| "cannot read legacy usage sinks")?;
        if rows.len() > 1_000 {
            return Err("too many legacy usage sinks");
        }
        let mut records = Vec::with_capacity(rows.len());
        for row in &rows {
            let text = |name: &str| -> Result<Option<String>, &'static str> {
                row.try_get::<Option<String>, _>(name)
                    .map_err(|_| "invalid legacy usage sink")
            };
            let id = text("id")?.ok_or("invalid legacy usage sink")?;
            if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
                return Err("invalid legacy usage sink");
            }
            let name = text("name")?.unwrap_or_default();
            let sink_type = text("type")?
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "webhook".to_owned());
            if !matches!(sink_type.as_str(), "webhook" | "sqs" | "kafka" | "reddb") {
                return Err("legacy usage sink transport requires migration");
            }
            let mode = text("mode")?.unwrap_or_default();
            if !matches!(mode.as_str(), "instant" | "window") {
                return Err("invalid legacy usage sink mode");
            }
            let window_sec = row
                .try_get::<Option<i64>, _>("window_sec")
                .map_err(|_| "invalid legacy usage sink")?;
            let api_key_ids: Vec<String> = match text("api_key_ids")?.as_deref().map(str::trim) {
                None | Some("" | "null") => Vec::new(),
                Some(raw) => {
                    serde_json::from_str(raw).map_err(|_| "invalid legacy usage sink key filter")?
                }
            };
            let enabled = row
                .try_get::<Option<i64>, _>("enabled")
                .map_err(|_| "invalid legacy usage sink")?
                == Some(1);
            let mut config = legacy_config(
                text("config")?.as_deref(),
                &text("url")?.unwrap_or_default(),
                &text("secret_encrypted")?.unwrap_or_default(),
            )?;
            // Credential fields are stored encrypted with the legacy key.
            for value in config.values_mut() {
                if let serde_json::Value::String(stored) = value {
                    if stored.starts_with("enc:") {
                        let plaintext = crate::product::decrypt(stored, Some(storage_key))
                            .map_err(|_| "cannot decrypt a legacy usage sink credential")?;
                        *stored = plaintext.to_string();
                    }
                } else if !matches!(value, serde_json::Value::Bool(_) | serde_json::Value::Number(_) | serde_json::Value::Null) {
                    return Err("legacy usage sink configuration requires migration");
                }
            }
            let record = serde_json::json!({
                "id": id,
                "name": name,
                "type": sink_type,
                "mode": mode,
                "window_sec": window_sec,
                "api_key_ids": api_key_ids,
                "enabled": enabled,
                "config": config,
            });
            records.push((id, name, sink_type, record));
        }
        Ok::<_, &'static str>(records)
    }
    .await;
    let _ = input.close().await;
    let records = read?;
    if records.is_empty() {
        return Ok(UsageSinkStage::default());
    }
    let mut output = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(destination)
            .busy_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .map_err(|_| "cannot open destination database")?;
    let write = async {
        let mut transaction = output
            .begin()
            .await
            .map_err(|_| "cannot stage legacy usage sinks")?;
        sqlx::query(CREATE_STAGED)
            .execute(&mut *transaction)
            .await
            .map_err(|_| "cannot stage legacy usage sinks")?;
        let mut staged = 0;
        for (id, name, sink_type, record) in &records {
            let plaintext = zeroize::Zeroizing::new(
                serde_json::to_string(record).map_err(|_| "invalid legacy usage sink")?,
            );
            let encrypted =
                crate::control_plane::encrypt(plaintext.as_str(), &staged_aad(id), storage_key)?;
            sqlx::query("INSERT INTO redrouter_legacy_usage_sinks_staged (sink_id, name, sink_type, encrypted_record) VALUES (?, ?, ?, ?) ON CONFLICT (sink_id) DO NOTHING")
                .bind(id)
                .bind(name)
                .bind(sink_type)
                .bind(encrypted)
                .execute(&mut *transaction)
                .await
                .map_err(|_| "cannot stage legacy usage sinks")?;
            staged += 1;
        }
        transaction
            .commit()
            .await
            .map_err(|_| "cannot stage legacy usage sinks")?;
        Ok::<_, &'static str>(staged)
    }
    .await;
    let _ = output.close().await;
    Ok(UsageSinkStage { staged: write? })
}
