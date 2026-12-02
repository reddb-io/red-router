//! Offline import of the legacy `skills` table
//! (`src/lib/db/migrations/016_create_skills.sql` and `027`) into
//! `redrouter_skills`.
//!
//! A skill keeps its id, owner (`api_key_id`: the legacy client key id the
//! key importer keeps, or a global owner), name, version, description,
//! schema, handler, enabled flag, mode, source, tags and install count.
//! Timestamps become ISO 8601 (SQLite `datetime('now')` text is UTC); one
//! that does not parse is kept as stored. A schema that does not parse
//! refuses, as the legacy registry could not load it. Run history
//! (`skill_executions`) and the tool-call fence (`server_tool_executions`)
//! are archived by `legacy_archive`. An offered skill (enabled, not `off`)
//! whose handler is a legacy builtin not ported yet (`web_search`,
//! `web_fetch`) refuses; the file, HTTP and sandbox builtins run in
//! `skill_builtins`. The destination table must be empty.
use crate::control_plane::skill_registry;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct SkillImport {
    pub skills: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<SkillImport, &'static str> {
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

/// A legacy timestamp as ISO 8601 (no offset reads as UTC), else as stored.
fn iso_timestamp(text: &str) -> String {
    let trimmed = text.trim();
    let normalized = trimmed.replacen(' ', "T", 1);
    let ms = match chrono::DateTime::parse_from_rfc3339(&normalized) {
        Ok(at) => Some(at.timestamp_millis()),
        Err(_) => chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f")
            .ok()
            .map(|at| at.and_utc().timestamp_millis()),
    };
    ms.and_then(skill_registry::iso)
        .unwrap_or_else(|| text.to_owned())
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<SkillImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('skills')")
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot inspect legacy skills")?;
    let mut report = SkillImport::default();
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
        "SELECT id, api_key_id, name, version, description, schema, handler, enabled, created_at, updated_at, {}, {}, {}, {} FROM skills ORDER BY rowid",
        optional("mode", "'auto'"),
        optional("source_provider", "NULL"),
        optional("tags", "NULL"),
        optional("install_count", "0"),
    );
    let rows = sqlx::query(&sql)
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy skills")?;
    if rows.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start skill import")?;
    for statement in [
        skill_registry::CREATE,
        skill_registry::CREATE_KEY_INDEX,
        skill_registry::CREATE_EXECUTIONS,
        skill_registry::CREATE_EXECUTIONS_INDEX,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination skill table")?;
    }
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_skills")
        .fetch_one(&mut *target)
        .await
        .map_err(|_| "destination skill table unavailable")?;
    if existing != 0 {
        return Err("destination skill table is already in use");
    }
    let mut ids = HashSet::new();
    for row in &rows {
        let invalid = |_| "invalid legacy skill";
        let id: String = row.try_get("id").map_err(invalid)?;
        let api_key_id: String = row.try_get("api_key_id").map_err(invalid)?;
        let name: String = row.try_get("name").map_err(invalid)?;
        let version: String = row.try_get("version").map_err(invalid)?;
        let description: Option<String> = row.try_get("description").map_err(invalid)?;
        let schema: String = row.try_get("schema").map_err(invalid)?;
        let handler: String = row.try_get("handler").map_err(invalid)?;
        let enabled: i64 = row.try_get("enabled").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        let mode: String = row.try_get("mode").map_err(invalid)?;
        let source: Option<String> = row.try_get("source_provider").map_err(invalid)?;
        let tags: Option<String> = row.try_get("tags").map_err(invalid)?;
        let install_count: i64 = row.try_get("install_count").map_err(invalid)?;
        let schema = serde_json::from_str::<serde_json::Value>(&schema)
            .map_err(|_| "invalid legacy skill")?;
        if id.is_empty()
            || !valid_text(&id, 256)
            || id.chars().any(char::is_control)
            || !ids.insert(id.clone())
            || api_key_id.is_empty()
            || !valid_text(&api_key_id, 256)
            || name.is_empty()
            || !valid_text(&name, 4096)
            || !valid_text(&version, 256)
            || !valid_text(&handler, 1 << 24)
            || description
                .as_deref()
                .is_some_and(|text| !valid_text(text, 1 << 20))
            || [&created_at, &updated_at, &mode]
                .into_iter()
                .chain(source.as_ref())
                .any(|text| !valid_text(text, 4096))
            || tags
                .as_deref()
                .is_some_and(|text| !valid_text(text, 1 << 20))
        {
            return Err("invalid legacy skill");
        }
        // An offered skill naming a builtin that is not ported (the web
        // search and fetch builtins) would lose its behavior.
        if enabled == 1
            && crate::skills::stored_mode(&mode) != "off"
            && crate::skill_builtins::HANDLERS.contains(&handler.as_str())
            && !crate::skill_builtins::is_ported(&handler)
        {
            return Err("the legacy web_search and web_fetch skill handlers are not ported");
        }
        let skill = skill_registry::Skill {
            id,
            api_key_id,
            name,
            version,
            description: description.unwrap_or_default(),
            schema,
            handler,
            enabled: enabled == 1,
            mode: crate::skills::stored_mode(&mode),
            source_provider: crate::skills::stored_source(source.as_deref()),
            tags: skill_registry::parse_tags(tags.as_deref()),
            install_count: install_count.max(0),
            created_at: iso_timestamp(&created_at),
            updated_at: iso_timestamp(&updated_at),
        };
        sqlx::query("INSERT INTO redrouter_skills (id, api_key_id, name, version, description, schema, handler, enabled, mode, source_provider, tags, install_count, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&skill.id)
            .bind(&skill.api_key_id)
            .bind(&skill.name)
            .bind(&skill.version)
            .bind((!skill.description.is_empty()).then_some(skill.description.as_str()))
            .bind(skill.schema.to_string())
            .bind(&skill.handler)
            .bind(i64::from(skill.enabled))
            .bind(skill.mode)
            .bind(skill.source_provider)
            .bind(serde_json::Value::from(skill.tags.clone()).to_string())
            .bind(skill.install_count)
            .bind(&skill.created_at)
            .bind(&skill.updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination skill")?;
        report.skills += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit skill import")?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_timestamps_become_iso() {
        assert_eq!(
            iso_timestamp("2026-01-02 03:04:05"),
            "2026-01-02T03:04:05.000Z"
        );
        assert_eq!(
            iso_timestamp("2026-01-02T03:04:05.678Z"),
            "2026-01-02T03:04:05.678Z"
        );
        assert_eq!(iso_timestamp("someday"), "someday");
    }
}
