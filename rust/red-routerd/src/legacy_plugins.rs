//! Offline import of the legacy plugins: the `plugins` table (migration
//! `076_create_plugins.sql`, written by `src/lib/db/plugins.ts`) into
//! `redrouter_plugins`.
//!
//! A row keeps its id, name, version, metadata, status, configuration,
//! hooks, permissions and plugin directory (the plugin files stay where
//! they are; an `active` plugin reloads when the daemon starts). Its stored
//! manifest must still pass the manifest schema and name the row, its
//! status must be a legacy status and its timestamps become ISO 8601
//! instants; anything else refuses. The destination table must be empty.
//! `plugin_metrics` and `plugin_analytics` are archived.
use crate::control_plane::{memories, plugins_api};
use crate::plugins;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct PluginImport {
    pub plugins: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<PluginImport, &'static str> {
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

/// A legacy timestamp (`datetime('now')` or ISO) as an ISO 8601 instant.
fn instant(text: &str) -> Option<String> {
    memories::js_date_ms(text).and_then(memories::iso)
}

fn json_text(text: Option<String>, fallback: &str) -> String {
    text.filter(|text| serde_json::from_str::<serde_json::Value>(text).is_ok())
        .unwrap_or_else(|| fallback.to_owned())
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<PluginImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = PluginImport::default();
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'plugins'",
    )
    .fetch_one(&mut *input)
    .await
    .map_err(|_| "cannot inspect legacy plugin tables")?;
    if present == 0 {
        return Ok(report);
    }
    let rows = sqlx::query("SELECT id, name, version, description, author, license, main, source, tags, status, enabled, manifest, config, config_schema, hooks, permissions, plugin_dir, error_message, installed_at, updated_at, activated_at FROM plugins ORDER BY name")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy plugins")?;
    if rows.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start plugin import")?;
    sqlx::query(plugins_api::CREATE)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot initialize destination plugin table")?;
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_plugins")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination plugin table unavailable")?;
    if existing != 0 {
        return Err("destination plugin table is already in use");
    }
    for row in &rows {
        let invalid = |_| "invalid legacy plugin";
        let id: String = row.try_get("id").map_err(invalid)?;
        let name: String = row.try_get("name").map_err(invalid)?;
        let version: String = row.try_get("version").map_err(invalid)?;
        let description: Option<String> = row.try_get("description").map_err(invalid)?;
        let author: Option<String> = row.try_get("author").map_err(invalid)?;
        let license: Option<String> = row.try_get("license").map_err(invalid)?;
        let main: String = row.try_get("main").map_err(invalid)?;
        let source: String = row.try_get("source").map_err(invalid)?;
        let tags: Option<String> = row.try_get("tags").map_err(invalid)?;
        let status: String = row.try_get("status").map_err(invalid)?;
        let enabled: i64 = row.try_get("enabled").map_err(invalid)?;
        let manifest: String = row.try_get("manifest").map_err(invalid)?;
        let config: Option<String> = row.try_get("config").map_err(invalid)?;
        let config_schema: Option<String> = row.try_get("config_schema").map_err(invalid)?;
        let hooks: Option<String> = row.try_get("hooks").map_err(invalid)?;
        let permissions: Option<String> = row.try_get("permissions").map_err(invalid)?;
        let plugin_dir: String = row.try_get("plugin_dir").map_err(invalid)?;
        let error_message: Option<String> = row.try_get("error_message").map_err(invalid)?;
        let installed_at: String = row.try_get("installed_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        let activated_at: Option<String> = row.try_get("activated_at").map_err(invalid)?;
        let validated = serde_json::from_str::<serde_json::Value>(&manifest)
            .ok()
            .and_then(|raw| plugins::validate_manifest(&raw).ok())
            .ok_or("legacy plugin manifest is invalid")?;
        if id.is_empty()
            || plugins::manifest_name(&validated) != name
            || !plugins::STATUSES.contains(&status.as_str())
            || plugin_dir.is_empty()
        {
            return Err("invalid legacy plugin");
        }
        let installed = instant(&installed_at).ok_or("invalid legacy plugin")?;
        let updated = instant(&updated_at).ok_or("invalid legacy plugin")?;
        let activated = match activated_at.as_deref() {
            Some(text) => Some(instant(text).ok_or("invalid legacy plugin")?),
            None => None,
        };
        sqlx::query(&format!(
            "INSERT INTO redrouter_plugins ({}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            plugins_api::COLUMNS
        ))
        .bind(&id)
        .bind(&name)
        .bind(&version)
        .bind(&description)
        .bind(&author)
        .bind(license.unwrap_or_else(|| "MIT".to_owned()))
        .bind(&main)
        .bind(&source)
        .bind(json_text(tags, "[]"))
        .bind(&status)
        .bind(i64::from(enabled == 1))
        .bind(validated.to_string())
        .bind(json_text(config, "{}"))
        .bind(json_text(config_schema, "{}"))
        .bind(json_text(hooks, "[]"))
        .bind(json_text(permissions, "[]"))
        .bind(&plugin_dir)
        .bind(&error_message)
        .bind(&installed)
        .bind(&updated)
        .bind(&activated)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot write destination plugin")?;
        report.plugins += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit plugin import")?;
    Ok(report)
}
