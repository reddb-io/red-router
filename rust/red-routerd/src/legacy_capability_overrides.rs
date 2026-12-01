//! Offline import of the legacy model capability overrides
//! (`model_capability_overrides`, `src/lib/db/modelCapabilityOverrides.ts`)
//! and context window overrides (`model_context_overrides`,
//! `src/lib/db/modelContextOverrides.ts`), which the legacy admin route
//! serves together under the `context_length` key.
//!
//! Operator (`manual`) context windows import as `context_length`; the
//! reconciler's `auto:discovery` windows are dropped and counted, since the
//! native synced provider inventories carry the discovered windows.
//!
//! Each row keeps its exact `provider/model` target, key, value and
//! `refreshed_at`. The provider spelling is resolved as the native router
//! names providers: a legacy alias to its canonical provider (`antigravity`
//! to `agy`), a compatible provider definition id to the prefix its native
//! definition routes under. Rows the legacy reader ignores are dropped and
//! counted: unknown keys, values that are not positive integers or a valid
//! effort list, and compatible definition ids no definition carries. A
//! leftover `max_token` row is read as `max_output_tokens` unless that row
//! exists, as the legacy migration 135 does. A row the native store cannot
//! represent, or two spellings that resolve to the same target with
//! different values, refuses the import.
use crate::control_plane::model_capability_overrides::{
    document, normalized_value, OverrideKey, StoredOverride,
};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct CapabilityOverrideImport {
    /// Legacy rows read.
    pub found: usize,
    /// Overrides written to the native store.
    pub imported: usize,
    /// Rows the legacy reader ignores (unknown keys, invalid values,
    /// definitions that no longer exist).
    pub dropped: usize,
    /// The destination already held exactly these overrides.
    pub already_present: bool,
}

const COMPATIBLE_PREFIXES: [&str; 3] = [
    "openai-compatible-",
    "anthropic-compatible-",
    "claude-code-compatible-",
];

struct LegacyRow {
    provider: String,
    model_id: String,
    key: String,
    value: String,
    refreshed_at: String,
    /// Read from `model_context_overrides`: only these carry `context_length`.
    context_table: bool,
}

/// The native provider a legacy provider spelling names; `Ok(None)` for a
/// compatible definition id that no definition carries.
fn native_provider(
    provider: &str,
    prefixes: &HashMap<String, Option<String>>,
) -> Result<Option<String>, &'static str> {
    if let Some(prefix) = prefixes.get(provider) {
        let prefix = prefix
            .as_deref()
            .map(str::trim)
            .filter(|prefix| !prefix.is_empty())
            .ok_or("a legacy capability override names a provider definition without a prefix")?;
        return Ok(Some(prefix.to_owned()));
    }
    if COMPATIBLE_PREFIXES
        .iter()
        .any(|prefix| provider.starts_with(prefix))
    {
        return Ok(None);
    }
    Ok(Some(
        crate::model_permissions::native_provider_type(
            crate::model_permissions::legacy_provider_id(provider).unwrap_or(provider),
        )
        .to_owned(),
    ))
}

/// The native overrides of the legacy rows and how many were dropped.
fn convert(
    rows: Vec<LegacyRow>,
    prefixes: &HashMap<String, Option<String>>,
) -> Result<(Vec<StoredOverride>, usize), &'static str> {
    let modern_output: std::collections::HashSet<(String, String)> = rows
        .iter()
        .filter(|row| row.key == "max_output_tokens")
        .map(|row| (row.provider.clone(), row.model_id.clone()))
        .collect();
    let mut dropped = 0;
    let mut converted: BTreeMap<(String, String, OverrideKey), StoredOverride> = BTreeMap::new();
    for row in rows {
        let key = match row.key.as_str() {
            "max_token"
                if modern_output.contains(&(row.provider.clone(), row.model_id.clone())) =>
            {
                None
            }
            "max_token" => Some(OverrideKey::MaxOutputTokens),
            "context_length" if !row.context_table => None,
            other => OverrideKey::parse(other),
        };
        let value = serde_json::from_str::<serde_json::Value>(&row.value).ok();
        let (Some(key), Some(value)) = (
            key,
            key.zip(value)
                .and_then(|(key, value)| normalized_value(key, &value)),
        ) else {
            dropped += 1;
            continue;
        };
        let Some(provider) = native_provider(&row.provider, prefixes)? else {
            dropped += 1;
            continue;
        };
        let entry = StoredOverride {
            provider,
            model_id: row.model_id,
            key,
            value,
            refreshed_at: row.refreshed_at,
        };
        match converted.get(&(entry.provider.clone(), entry.model_id.clone(), key)) {
            Some(existing) if existing.value != entry.value => {
                return Err(
                    "legacy capability overrides resolve to the same target with different values",
                );
            }
            Some(existing) if existing.refreshed_at >= entry.refreshed_at => {}
            _ => {
                converted.insert((entry.provider.clone(), entry.model_id.clone(), key), entry);
            }
        }
    }
    Ok((converted.into_values().collect(), dropped))
}

async fn table_exists(connection: &mut SqliteConnection, name: &str) -> Result<bool, &'static str> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?")
            .bind(name)
            .fetch_one(connection)
            .await
            .map_err(|_| "cannot inspect legacy database")?;
    Ok(count != 0)
}

pub async fn import(
    source: &Path,
    destination: &Path,
) -> Result<CapabilityOverrideImport, &'static str> {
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
    let result = async {
        for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
            sqlx::query(statement)
                .execute(&mut input)
                .await
                .map_err(|_| "cannot initialize legacy database")?;
        }
        let mut rows = Vec::new();
        let mut auto_windows = 0;
        if table_exists(&mut input, "model_context_overrides").await? {
            for row in sqlx::query(
                "SELECT provider, model_id, CAST(real_context AS TEXT) AS real_context, source, refreshed_at FROM model_context_overrides ORDER BY provider, model_id",
            )
            .fetch_all(&mut input)
            .await
            .map_err(|_| "cannot read legacy context overrides")?
            {
                let text = |name: &str| -> Result<String, &'static str> {
                    row.try_get::<String, _>(name)
                        .map_err(|_| "invalid legacy context override")
                };
                if text("source")?.starts_with("auto:") {
                    auto_windows += 1;
                    continue;
                }
                rows.push(LegacyRow {
                    provider: text("provider")?,
                    model_id: text("model_id")?,
                    key: "context_length".to_owned(),
                    value: text("real_context")?,
                    refreshed_at: text("refreshed_at")?,
                    context_table: true,
                });
            }
        }
        let capability_rows = if table_exists(&mut input, "model_capability_overrides").await? {
            sqlx::query(
                "SELECT provider, model_id, override_key, override_value, refreshed_at FROM model_capability_overrides ORDER BY provider, model_id, override_key",
            )
            .fetch_all(&mut input)
            .await
            .map_err(|_| "cannot read legacy capability overrides")?
        } else {
            Vec::new()
        };
        for row in capability_rows {
            let text = |name: &str| -> Result<String, &'static str> {
                row.try_get::<String, _>(name)
                    .map_err(|_| "invalid legacy capability override")
            };
            rows.push(LegacyRow {
                provider: text("provider")?,
                model_id: text("model_id")?,
                key: text("override_key")?,
                value: text("override_value")?,
                refreshed_at: text("refreshed_at")?,
                context_table: false,
            });
        }
        let found = rows.len() + auto_windows;
        if rows.is_empty() {
            return Ok(CapabilityOverrideImport {
                found,
                dropped: auto_windows,
                ..CapabilityOverrideImport::default()
            });
        }
        let mut prefixes = HashMap::new();
        if table_exists(&mut input, "provider_nodes").await? {
            for row in sqlx::query("SELECT id, prefix FROM provider_nodes")
                .fetch_all(&mut input)
                .await
                .map_err(|_| "cannot read legacy provider definitions")?
            {
                let id: String = row
                    .try_get("id")
                    .map_err(|_| "invalid legacy provider definition")?;
                let prefix: Option<String> = row
                    .try_get("prefix")
                    .map_err(|_| "invalid legacy provider definition")?;
                prefixes.insert(id, prefix);
            }
        }
        let (entries, dropped) = convert(rows, &prefixes)?;
        let dropped = dropped + auto_windows;
        let imported = entries.len();
        if imported == 0 {
            return Ok(CapabilityOverrideImport {
                found,
                dropped,
                ..CapabilityOverrideImport::default()
            });
        }
        let config_json = document(entries)
            .map_err(|_| "legacy capability overrides cannot be represented natively")?;
        let mut target = output
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|_| "cannot start capability overrides import")?;
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT config_json FROM redrouter_control_model_capability_overrides WHERE id='global'",
        )
        .fetch_optional(&mut *target)
        .await
        .map_err(|_| "cannot inspect destination capability overrides")?;
        let already_present = match existing {
            Some(existing) => {
                let existing: serde_json::Value = serde_json::from_str(&existing)
                    .map_err(|_| "invalid destination capability overrides")?;
                let incoming: serde_json::Value = serde_json::from_str(&config_json)
                    .map_err(|_| "invalid legacy capability overrides")?;
                if existing != incoming {
                    return Err("destination contains different model capability overrides");
                }
                true
            }
            None => {
                sqlx::query(
                    "INSERT INTO redrouter_control_model_capability_overrides (id,config_json,revision) VALUES ('global',?,1)",
                )
                .bind(&config_json)
                .execute(&mut *target)
                .await
                .map_err(|_| "cannot import capability overrides")?;
                false
            }
        };
        target
            .commit()
            .await
            .map_err(|_| "cannot commit capability overrides import")?;
        Ok(CapabilityOverrideImport {
            found,
            imported: if already_present { 0 } else { imported },
            dropped,
            already_present,
        })
    }
    .await;
    let output_close = output.close().await;
    let input_close = input.close().await;
    if output_close.is_err() || input_close.is_err() {
        return Err("cannot close migration database");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(provider: &str, model: &str, key: &str, value: &str, at: &str) -> LegacyRow {
        LegacyRow {
            provider: provider.to_owned(),
            model_id: model.to_owned(),
            key: key.to_owned(),
            value: value.to_owned(),
            refreshed_at: at.to_owned(),
            context_table: false,
        }
    }

    #[test]
    fn rows_convert_like_the_legacy_reader_reads_them() {
        let prefixes = HashMap::from([
            (
                "openai-compatible-abc".to_owned(),
                Some("mynode".to_owned()),
            ),
            ("openai-compatible-bare".to_owned(), None),
        ]);
        let (entries, dropped) = convert(
            vec![
                row(
                    "codex",
                    "gpt-5.6",
                    "max_output_tokens",
                    "64000",
                    "2026-01-02 00:00:00",
                ),
                row(
                    "codex",
                    "gpt-5.6",
                    "max_token",
                    "1000",
                    "2026-01-01 00:00:00",
                ),
                row(
                    "claude",
                    "opus",
                    "max_token",
                    "32000",
                    "2026-01-01 00:00:00",
                ),
                row(
                    "antigravity",
                    "gemini-3",
                    "reasoning_efforts",
                    "[\"low\",\"high\"]",
                    "x",
                ),
                row(
                    "openai-compatible-abc",
                    "llama",
                    "max_input_tokens",
                    "8000",
                    "y",
                ),
                row(
                    "openai-compatible-gone",
                    "llama",
                    "max_input_tokens",
                    "8000",
                    "y",
                ),
                row("codex", "gpt-5.6", "max_input_tokens", "0", "z"),
                row("codex", "gpt-5.6", "reasoning_efforts", "[\"turbo\"]", "z"),
                row("codex", "gpt-5.6", "unknown_key", "1", "z"),
                row("codex", "gpt-5.6", "max_input_tokens", "not json", "z"),
            ],
            &prefixes,
        )
        .unwrap();
        assert_eq!(dropped, 6);
        let summary: Vec<(String, String, OverrideKey, serde_json::Value)> = entries
            .into_iter()
            .map(|entry| (entry.provider, entry.model_id, entry.key, entry.value))
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "agy".to_owned(),
                    "gemini-3".to_owned(),
                    OverrideKey::ReasoningEfforts,
                    serde_json::json!(["low", "high"])
                ),
                (
                    "claude".to_owned(),
                    "opus".to_owned(),
                    OverrideKey::MaxOutputTokens,
                    serde_json::json!(32000)
                ),
                (
                    "codex".to_owned(),
                    "gpt-5.6".to_owned(),
                    OverrideKey::MaxOutputTokens,
                    serde_json::json!(64000)
                ),
                (
                    "mynode".to_owned(),
                    "llama".to_owned(),
                    OverrideKey::MaxInputTokens,
                    serde_json::json!(8000)
                ),
            ]
        );
        assert!(convert(
            vec![row(
                "openai-compatible-bare",
                "m",
                "max_input_tokens",
                "1",
                "x"
            )],
            &prefixes
        )
        .is_err());
        assert_eq!(
            convert(
                vec![
                    row("antigravity", "m", "max_input_tokens", "1", "x"),
                    row("agy", "m", "max_input_tokens", "2", "x"),
                ],
                &prefixes
            )
            .err(),
            Some("legacy capability overrides resolve to the same target with different values")
        );
    }
}
