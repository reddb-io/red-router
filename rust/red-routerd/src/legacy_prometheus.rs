//! Offline import of the legacy Prometheus scrape settings: the
//! `prometheusMetricsEnabled` switch and the encrypted scrape token
//! (`_prometheusMetricsToken`, `src/lib/db/metricsToken.ts`). The token is
//! decrypted with the legacy storage key and kept only as its SHA-256 digest,
//! so a scraper configured with it keeps working after the cutover.
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct PrometheusImport {
    pub enabled: bool,
    pub token: bool,
}

pub async fn import(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<PrometheusImport, &'static str> {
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
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='key_value'",
        )
        .fetch_one(&mut input)
        .await
        .map_err(|_| "cannot inspect legacy settings")?;
        if present == 0 {
            return Ok((None, None));
        }
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM key_value WHERE namespace='settings' AND key IN ('prometheusMetricsEnabled','_prometheusMetricsToken')")
            .fetch_all(&mut input)
            .await
            .map_err(|_| "cannot read legacy settings")?;
        let find = |name: &str| {
            rows.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        Ok::<_, &'static str>((
            find("prometheusMetricsEnabled"),
            find("_prometheusMetricsToken"),
        ))
    }
    .await;
    let _ = input.close().await;
    let (enabled, token) = read?;
    let enabled = match enabled
        .as_deref()
        .map(serde_json::from_str::<serde_json::Value>)
    {
        None => false,
        Some(Ok(serde_json::Value::Bool(value))) => value,
        Some(Ok(serde_json::Value::Null)) => false,
        Some(_) => return Err("invalid legacy Prometheus setting"),
    };
    let digest = match token
        .as_deref()
        .map(serde_json::from_str::<serde_json::Value>)
    {
        None | Some(Ok(serde_json::Value::Null)) => None,
        Some(Ok(serde_json::Value::String(stored))) if stored.is_empty() => None,
        Some(Ok(serde_json::Value::String(stored))) => {
            let plaintext = crate::product::decrypt(&stored, Some(storage_key))
                .map_err(|_| "cannot decrypt the legacy Prometheus scrape token")?;
            if plaintext.is_empty() || plaintext.len() > 512 {
                return Err("invalid legacy Prometheus scrape token");
            }
            Some(crate::control_plane::prometheus_metrics::token_digest(
                &plaintext,
            ))
        }
        Some(_) => return Err("invalid legacy Prometheus scrape token"),
    };
    if !enabled && digest.is_none() {
        return Ok(PrometheusImport::default());
    }
    let mut output = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(destination)
            .busy_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .map_err(|_| "cannot open destination database")?;
    let write = async {
        sqlx::query(crate::control_plane::prometheus_metrics::CREATE_STATE)
            .execute(&mut output)
            .await
            .map_err(|_| "cannot write metrics settings")?;
        sqlx::query("INSERT INTO redrouter_prometheus_metrics (id, enabled, token_sha256) VALUES ('config', ?, ?) ON CONFLICT (id) DO UPDATE SET enabled = excluded.enabled, token_sha256 = excluded.token_sha256")
            .bind(i64::from(enabled))
            .bind(digest.clone().unwrap_or_default())
            .execute(&mut output)
            .await
            .map_err(|_| "cannot write metrics settings")?;
        Ok::<_, &'static str>(())
    }
    .await;
    let _ = output.close().await;
    write?;
    Ok(PrometheusImport {
        enabled,
        token: digest.is_some(),
    })
}
