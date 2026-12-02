//! Offline import of the legacy A2A task history (`a2a_tasks` and
//! `a2a_task_events`, `src/lib/db/migrations/002_mcp_a2a_tables.sql`, written
//! by `src/lib/db/a2aTasks.ts`) into `redrouter_a2a_tasks` and
//! `redrouter_a2a_task_events`.
//!
//! A task keeps its id, state, skill, input, artifacts and owner
//! (`api_key_id`); its timestamps become ISO 8601 instants (the legacy event
//! rows carry SQLite `datetime('now')` text) and a missing expiry becomes
//! the last update. The legacy owner is a hash of the raw key, which no
//! native key id matches, so an imported keyed task is visible to the
//! instance admin only; ownerless tasks stay visible to every key. Tasks a
//! legacy process left unfinished fail at the first sweep of the native
//! daemon (`Interrupted by a restart`). The cost and routing columns the
//! legacy writer never filled are refused when populated. Events of a task
//! that no longer exists (a purge without cascade) are dropped and counted.
//! The destination tables must be empty.
//!
//! The Conductor bridge cursor (`key_value` namespace `conductor`, key
//! `last_event_id`, a JSON string, `src/lib/db/conductorBridge.ts`) imports
//! onto `redrouter_conductor_state` so the native bridge resumes the hub
//! feed where the legacy one stopped; any other key or value refuses.
//! Imported unfinished `conductor` tasks keep following the hub: the
//! restart sweep leaves mirrored tasks alone.
use crate::control_plane::{a2a_tasks, conductor_api, memories};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct A2aImport {
    pub tasks: usize,
    pub events: usize,
    pub orphan_events_dropped: usize,
    pub conductor_cursor: bool,
}

pub async fn import(source: &Path, destination: &Path) -> Result<A2aImport, &'static str> {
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
    let result = match copy(&mut input, &mut output).await {
        Ok(mut report) => import_conductor_cursor(&mut input, &mut output)
            .await
            .map(|imported| {
                report.conductor_cursor = imported;
                report
            }),
        Err(error) => Err(error),
    };
    let _ = input.close().await;
    let _ = output.close().await;
    result
}

/// The legacy Conductor cursor, `None` when there is none.
async fn legacy_conductor_cursor(
    input: &mut SqliteConnection,
) -> Result<Option<String>, &'static str> {
    if columns(input, "key_value").await?.is_empty() {
        return Ok(None);
    }
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT key, value FROM key_value WHERE namespace = 'conductor' ORDER BY key",
    )
    .fetch_all(&mut *input)
    .await
    .map_err(|_| "cannot read the legacy Conductor cursor")?;
    let mut cursor = None;
    for (key, value) in rows {
        if key != conductor_api::CURSOR {
            return Err("legacy Conductor settings have no native field");
        }
        let value = value
            .as_deref()
            .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|value| valid_text(value, 1024) && !value.chars().any(char::is_control))
            .ok_or("invalid legacy Conductor cursor")?;
        cursor = Some(value);
    }
    Ok(cursor)
}

async fn import_conductor_cursor(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<bool, &'static str> {
    let Some(cursor) = legacy_conductor_cursor(input).await? else {
        return Ok(false);
    };
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start Conductor cursor import")?;
    sqlx::query(conductor_api::CREATE_STATE)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot initialize destination Conductor state")?;
    let existing: Option<String> =
        sqlx::query_scalar("SELECT value FROM redrouter_conductor_state WHERE name = ?")
            .bind(conductor_api::CURSOR)
            .fetch_optional(&mut *target)
            .await
            .map_err(|_| "destination Conductor state unavailable")?;
    if existing.is_some() {
        return Err("destination Conductor cursor is already in use");
    }
    sqlx::query("INSERT INTO redrouter_conductor_state (name, value) VALUES (?, ?)")
        .bind(conductor_api::CURSOR)
        .bind(&cursor)
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot write destination Conductor cursor")?;
    target
        .commit()
        .await
        .map_err(|_| "cannot commit Conductor cursor import")?;
    Ok(true)
}

/// A legacy timestamp as an ISO 8601 instant.
fn instant(text: &str) -> Option<String> {
    memories::js_date_ms(text).and_then(memories::iso)
}

fn valid_text(value: &str, max: usize) -> bool {
    value.len() <= max && !value.contains('\0')
}

async fn columns(input: &mut SqliteConnection, table: &str) -> Result<Vec<String>, &'static str> {
    sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot inspect legacy A2A tables")
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<A2aImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = A2aImport::default();
    let task_columns = columns(input, "a2a_tasks").await?;
    if task_columns.is_empty() {
        return Ok(report);
    }
    let optional = |name: &str| {
        if task_columns.iter().any(|column| column == name) {
            name.to_owned()
        } else {
            format!("NULL AS {name}")
        }
    };
    let unwritten = [
        "cost_estimated",
        "cost_actual",
        "routing_explanation",
        "resilience_trace",
        "policy_verdict",
    ];
    let populated = unwritten
        .iter()
        .filter(|column| task_columns.iter().any(|name| name == *column))
        .map(|column| format!("{column} IS NOT NULL"))
        .collect::<Vec<_>>();
    if !populated.is_empty() {
        let count: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM a2a_tasks WHERE {}",
            populated.join(" OR ")
        ))
        .fetch_one(&mut *input)
        .await
        .map_err(|_| "cannot read legacy A2A tasks")?;
        if count > 0 {
            return Err("legacy A2A task cost and routing columns have no native field");
        }
    }
    let sql = format!(
        "SELECT id, state, skill_id, input_json, output_json, api_key_id, created_at, updated_at, completed_at, {} FROM a2a_tasks ORDER BY rowid",
        optional("expires_at")
    );
    let tasks = sqlx::query(&sql)
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy A2A tasks")?;
    let events = if columns(input, "a2a_task_events").await?.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            "SELECT task_id, event_type, data_json, created_at FROM a2a_task_events ORDER BY id",
        )
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy A2A task events")?
    };
    if tasks.is_empty() && events.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start A2A task import")?;
    for statement in [
        a2a_tasks::CREATE_TASKS,
        a2a_tasks::CREATE_TASKS_CREATED_INDEX,
        a2a_tasks::CREATE_TASKS_STATE_INDEX,
        a2a_tasks::CREATE_EVENTS,
        a2a_tasks::CREATE_EVENTS_INDEX,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination A2A tables")?;
    }
    let existing: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM redrouter_a2a_tasks) + (SELECT COUNT(*) FROM redrouter_a2a_task_events)",
    )
    .fetch_one(&mut *target)
    .await
    .map_err(|_| "destination A2A tables unavailable")?;
    if existing != 0 {
        return Err("destination A2A tables are already in use");
    }
    let mut ids = HashSet::new();
    for row in &tasks {
        let invalid = |_| "invalid legacy A2A task";
        let id: String = row.try_get("id").map_err(invalid)?;
        let state: String = row.try_get("state").map_err(invalid)?;
        let skill: Option<String> = row.try_get("skill_id").map_err(invalid)?;
        let input_json: Option<String> = row.try_get("input_json").map_err(invalid)?;
        let output_json: Option<String> = row.try_get("output_json").map_err(invalid)?;
        let owner: Option<String> = row.try_get("api_key_id").map_err(invalid)?;
        let created_at: Option<String> = row.try_get("created_at").map_err(invalid)?;
        let updated_at: Option<String> = row.try_get("updated_at").map_err(invalid)?;
        let completed_at: Option<String> = row.try_get("completed_at").map_err(invalid)?;
        let expires_at: Option<String> = row.try_get("expires_at").map_err(invalid)?;
        let skill = skill.unwrap_or_default();
        if id.is_empty()
            || !valid_text(&id, 256)
            || id.chars().any(char::is_control)
            || !ids.insert(id.clone())
            || !crate::a2a::STATES.contains(&state.as_str())
            || !valid_text(&skill, 256)
            || owner
                .as_deref()
                .is_some_and(|owner| !valid_text(owner, 256))
            || [&input_json, &output_json]
                .into_iter()
                .flatten()
                .any(|text| !valid_text(text, 1 << 24))
        {
            return Err("invalid legacy A2A task");
        }
        let created = created_at
            .as_deref()
            .and_then(instant)
            .ok_or("invalid legacy A2A task")?;
        let updated = match updated_at.as_deref() {
            Some(text) => instant(text).ok_or("invalid legacy A2A task")?,
            None => created.clone(),
        };
        let completed = match completed_at.as_deref() {
            Some(text) => Some(instant(text).ok_or("invalid legacy A2A task")?),
            None => None,
        };
        let expires = match expires_at.as_deref() {
            Some(text) => instant(text).ok_or("invalid legacy A2A task")?,
            None => updated.clone(),
        };
        let input_json = input_json
            .filter(|text| serde_json::from_str::<serde_json::Value>(text).is_ok())
            .unwrap_or_else(|| serde_json::json!({"skill": skill, "messages": []}).to_string());
        let output_json = output_json.filter(|text| {
            serde_json::from_str::<serde_json::Value>(text).is_ok_and(|value| value.is_array())
        });
        sqlx::query("INSERT INTO redrouter_a2a_tasks (id, state, skill_id, input_json, output_json, metadata_json, api_key_id, created_at, updated_at, completed_at, expires_at) VALUES (?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&state)
            .bind(&skill)
            .bind(&input_json)
            .bind(&output_json)
            .bind(&owner)
            .bind(&created)
            .bind(&updated)
            .bind(&completed)
            .bind(&expires)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination A2A task")?;
        report.tasks += 1;
    }
    for row in &events {
        let invalid = |_| "invalid legacy A2A task event";
        let task_id: String = row.try_get("task_id").map_err(invalid)?;
        let event_type: String = row.try_get("event_type").map_err(invalid)?;
        let data: Option<String> = row.try_get("data_json").map_err(invalid)?;
        let created_at: Option<String> = row.try_get("created_at").map_err(invalid)?;
        if !ids.contains(&task_id) {
            report.orphan_events_dropped += 1;
            continue;
        }
        if !valid_text(&event_type, 256)
            || data
                .as_deref()
                .is_some_and(|data| !valid_text(data, 1 << 24))
        {
            return Err("invalid legacy A2A task event");
        }
        let created = created_at
            .as_deref()
            .and_then(instant)
            .ok_or("invalid legacy A2A task event")?;
        sqlx::query("INSERT INTO redrouter_a2a_task_events (task_id, event_type, data_json, created_at) VALUES (?, ?, ?, ?)")
            .bind(&task_id)
            .bind(&event_type)
            .bind(&data)
            .bind(&created)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination A2A task event")?;
        report.events += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit A2A task import")?;
    Ok(report)
}
