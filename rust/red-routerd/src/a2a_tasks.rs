//! The A2A task store and routes (legacy `src/lib/a2a/taskManager.ts`,
//! `taskExecution.ts`, `src/lib/db/a2aTasks.ts`, `src/app/a2a/route.ts`, the
//! `/api/a2a/*` routes and the Agent Card routes).
//!
//! Tasks are durable: the legacy kept live tasks in process memory and
//! mirrored them to `a2a_tasks`/`a2a_task_events`; here the store is the
//! only copy, so a task stays readable by id after its five-minute lifetime
//! and across restarts. A task that is still `submitted` or `working` past
//! its lifetime fails (`Task expired` when read, `TTL expired` by the
//! minute sweep). Only on standalone SQLite does the first sweep fail the
//! tasks a previous process left unfinished (`Interrupted by a restart`). History
//! older than `OMNIROUTE_A2A_HISTORY_RETENTION_DAYS` (default 30) is purged
//! once a day.
//!
//! Callers present a client key: the JSON-RPC endpoint runs a task as that
//! key (its owner is the key id, the legacy hashed the raw key), and the
//! REST task routes show a key its own tasks and the ownerless ones. The
//! instance admin (admin key or dashboard session) sees every task and the
//! status. Smart routing runs through the ordinary chat path as the task's
//! key, so its policy, budget and usage apply. `tasks/cancel` also stops a
//! running skill.
//!
//! Hooks for the Conductor bridge and the orchestration canvas:
//! `ControlPlane::create_a2a_task`, `transition_a2a_task` and `a2a_task`
//! drive a task by id, and every transition is broadcast as an
//! `agent.task.updated` event (`GET /api/a2a/tasks/updates`, server-sent
//! events, instance admins). The Conductor bridge (`conductor_api`) mirrors
//! hub tasks as `conductor` tasks, which the lifetime and the restart sweep
//! leave alone, and serves the delegation of `POST /api/a2a/tasks`.
use super::*;
use crate::a2a::{self, Message, SkillResult};
use crate::usage_store::UsageRow;
use axum::body::{Body, Bytes};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tower::ServiceExt;

pub(crate) const CREATE_TASKS: &str = "CREATE TABLE IF NOT EXISTS redrouter_a2a_tasks (id TEXT PRIMARY KEY, state TEXT NOT NULL, skill_id TEXT NOT NULL, input_json TEXT NOT NULL, output_json TEXT, metadata_json TEXT, api_key_id TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, completed_at TEXT, expires_at TEXT NOT NULL)";
pub(crate) const CREATE_TASKS_CREATED_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_a2a_tasks_created ON redrouter_a2a_tasks (created_at)";
pub(crate) const CREATE_TASKS_STATE_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_a2a_tasks_state ON redrouter_a2a_tasks (state)";
pub(crate) const CREATE_EVENTS: &str = "CREATE TABLE IF NOT EXISTS redrouter_a2a_task_events (seq INTEGER PRIMARY KEY AUTOINCREMENT, task_id TEXT NOT NULL, event_type TEXT NOT NULL, data_json TEXT, created_at TEXT NOT NULL)";
pub(crate) const CREATE_EVENTS_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_a2a_task_events_task ON redrouter_a2a_task_events (task_id, seq)";

/// SQLite keeps its original AUTOINCREMENT sequence for existing imports.
/// The shared stores serialize events per task and assign their own sequence.
pub(crate) const PORTABLE_SCHEMA: &[&str] = &[
    CREATE_TASKS,
    CREATE_TASKS_CREATED_INDEX,
    CREATE_TASKS_STATE_INDEX,
    "CREATE TABLE IF NOT EXISTS redrouter_a2a_task_events (event_id TEXT PRIMARY KEY, seq BIGINT NOT NULL, task_id TEXT NOT NULL, event_type TEXT NOT NULL, data_json TEXT, created_at TEXT NOT NULL)",
    CREATE_EVENTS_INDEX,
    super::cloud_agents_api::CREATE_TASKS,
    super::cloud_agents_api::CREATE_TASKS_INDEX,
    super::cloud_agents_api::CREATE_CREDENTIALS,
    super::conductor_api::CREATE_STATE,
    super::plugins_api::CREATE,
];

const COLUMNS: &str = "id, state, skill_id, input_json, output_json, metadata_json, api_key_id, created_at, updated_at, completed_at, expires_at";
/// The owner of the environment client key.
const ENV_KEY_OWNER: &str = "env-key";
/// Legacy `AbortSignal.timeout(30000)` of the smart-routing fetch.
const SMART_ROUTING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Legacy `MEMORY_RECALL_TIMEOUT_MS`.
const MEMORY_RECALL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1_500);
const MEMORY_HITS_EVENT: &str = "memory_hits";
const DISABLED_MESSAGE: &str = "A2A endpoint is disabled. Enable it from the Endpoints page.";

/// Open `message/stream` responses (legacy `activeStreams`).
static ACTIVE_STREAMS: AtomicUsize = AtomicUsize::new(0);
/// The cancel signal of each running task, by task id.
type CancelSignals = HashMap<String, Arc<tokio::sync::Notify>>;
static RUNNING: LazyLock<Mutex<CancelSignals>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Legacy `agent.task.updated` events.
static UPDATES: LazyLock<tokio::sync::broadcast::Sender<Value>> =
    LazyLock::new(|| tokio::sync::broadcast::channel(256).0);

fn now_iso() -> String {
    memories::iso(memories::now_ms()).unwrap_or_default()
}

/// One stored task.
#[derive(Clone, Debug)]
pub(crate) struct Task {
    pub(crate) id: String,
    pub(crate) state: String,
    pub(crate) skill: String,
    pub(crate) input: Value,
    pub(crate) artifacts: Value,
    pub(crate) metadata: Value,
    pub(crate) owner: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) completed_at: Option<String>,
    pub(crate) expires_at: String,
}

fn parse_json(raw: Option<String>) -> Option<Value> {
    raw.and_then(|text| serde_json::from_str(&text).ok())
}

fn read_row(row: &UsageRow) -> Result<Task, &'static str> {
    let invalid = |_| "cannot read A2A task";
    let skill: String = row.get("skill_id").map_err(invalid)?;
    Ok(Task {
        id: row.get("id").map_err(invalid)?,
        state: row.get("state").map_err(invalid)?,
        input: parse_json(row.get("input_json").map_err(invalid)?)
            .unwrap_or_else(|| json!({"skill": skill, "messages": []})),
        skill,
        artifacts: parse_json(row.get("output_json").map_err(invalid)?)
            .filter(Value::is_array)
            .unwrap_or_else(|| json!([])),
        metadata: parse_json(row.get("metadata_json").map_err(invalid)?)
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({})),
        owner: row.get("api_key_id").map_err(invalid)?,
        created_at: row.get("created_at").map_err(invalid)?,
        updated_at: row.get("updated_at").map_err(invalid)?,
        completed_at: row.get("completed_at").map_err(invalid)?,
        expires_at: row.get("expires_at").map_err(invalid)?,
    })
}

/// A stored event: its type, data and time.
struct Event {
    event_type: String,
    data: Option<String>,
    created_at: String,
}

/// Legacy `parseMemoryHits`: only well-formed hits.
fn memory_hits(raw: Option<&str>) -> Vec<Value> {
    let Some(Value::Array(hits)) = raw.and_then(|text| serde_json::from_str(text).ok()) else {
        return Vec::new();
    };
    hits.into_iter()
        .filter(|hit| {
            ["id", "key", "type", "snippet"]
                .iter()
                .all(|field| hit.get(field).is_some_and(Value::is_string))
        })
        .collect()
}

impl Task {
    fn visible_to(&self, owner: Option<&str>) -> bool {
        match (owner, self.owner.as_deref()) {
            (None, _) | (_, None) => true,
            (Some(caller), Some(task)) => caller == task,
        }
    }

    /// The legacy `A2ATask` JSON, its timeline from the stored state events
    /// (memory hits of an imported task join its metadata).
    fn view(&self, events: &[Event]) -> Value {
        let mut metadata = self.metadata.clone();
        if metadata.get("memoryHits").is_none() {
            let hits: Vec<Value> = events
                .iter()
                .filter(|event| event.event_type == MEMORY_HITS_EVENT)
                .flat_map(|event| memory_hits(event.data.as_deref()))
                .collect();
            if !hits.is_empty() {
                metadata["memoryHits"] = Value::Array(hits);
            }
        }
        let timeline: Vec<Value> = events
            .iter()
            .filter(|event| event.event_type != MEMORY_HITS_EVENT)
            .map(|event| {
                let state = event
                    .event_type
                    .strip_prefix("state:")
                    .unwrap_or(&self.state);
                let mut entry = json!({"timestamp": event.created_at, "state": state});
                if let Some(message) = parse_json(event.data.clone())
                    .as_ref()
                    .and_then(|data| data.get("message"))
                {
                    entry["message"] = message.clone();
                }
                entry
            })
            .collect();
        let mut view = json!({
            "id": self.id,
            "skill": self.skill,
            "state": self.state,
            "input": self.input,
            "artifacts": self.artifacts,
            "events": timeline,
            "metadata": metadata,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "expiresAt": self.expires_at,
        });
        if let Some(owner) = &self.owner {
            view["owner"] = Value::from(owner.as_str());
        }
        view
    }

    /// Mirrored Conductor tasks never expire: the hub owns their lifecycle.
    fn expired(&self, now_ms: i64) -> bool {
        self.skill != crate::conductor::SKILL
            && !a2a::is_terminal(&self.state)
            && memories::js_date_ms(&self.expires_at).is_some_and(|at| at < now_ms)
    }
}

fn broadcast(task_id: &str, state: &str) {
    broadcast_update("a2a", task_id, state);
}

/// An `agent.task.updated` event of `source` (`a2a`, `conductor`).
pub(crate) fn broadcast_update(source: &str, task_id: &str, state: &str) {
    let event = json!({
        "source": source,
        "taskId": task_id,
        "state": state,
        "timestamp": memories::now_ms(),
    });
    // The live dashboard `agents` channel carries the same event.
    crate::live_events::publish("agent.task.updated", event.clone());
    let _ = UPDATES.send(event);
}

/// Why a transition did not apply.
#[derive(Debug)]
pub(crate) enum TransitionError {
    NotFound,
    Invalid(String),
    Storage(&'static str),
}

impl TransitionError {
    fn message(&self, id: &str) -> String {
        match self {
            Self::NotFound => format!("Task {id} not found"),
            Self::Invalid(message) => message.clone(),
            Self::Storage(message) => (*message).to_owned(),
        }
    }
}

/// The task statistics of the status route (legacy `A2ATaskStats`).
pub(crate) struct Stats {
    counts: BTreeMap<String, i64>,
    total: i64,
    last_task_at: Option<String>,
}

/// The filters of the task lists.
#[derive(Default)]
pub(crate) struct Filter {
    state: Option<String>,
    skill: Option<String>,
    from: Option<String>,
    to: Option<String>,
    owner: Option<String>,
}

impl Filter {
    fn sql(&self) -> (String, Vec<String>) {
        let mut clauses = Vec::new();
        let mut params = Vec::new();
        for (clause, value) in [
            ("state =", &self.state),
            ("skill_id =", &self.skill),
            ("created_at >=", &self.from),
            ("created_at <=", &self.to),
        ] {
            if let Some(value) = value {
                clauses.push(format!("{clause} ${}", params.len() + 1));
                params.push(value.clone());
            }
        }
        if let Some(owner) = &self.owner {
            clauses.push(format!(
                "(api_key_id IS NULL OR api_key_id = ${})",
                params.len() + 1
            ));
            params.push(owner.clone());
        }
        let sql = if clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", clauses.join(" AND "))
        };
        (sql, params)
    }
}

impl ControlPlane {
    pub(super) async fn agent_session(&self) -> Result<UsageSession, &'static str> {
        UsageSession::read(&self.0.database)
            .await
            .map_err(|_| "Agent storage unavailable")
    }

    /// Whether the A2A endpoints run tasks (legacy `a2aEnabled`).
    pub(crate) async fn a2a_enabled(&self) -> bool {
        self.0.global_settings.read().await.a2a_enabled()
    }

    // Called inside the same task-scoped transaction as the state change.
    async fn write_a2a_event(
        db: &mut UsageSession,
        task_id: &str,
        event_type: &str,
        data: Option<String>,
    ) -> Result<(), &'static str> {
        let insert = if db.dialect() == UsageDialect::Sqlite {
            UsageQuery::dashboard("INSERT INTO redrouter_a2a_task_events (task_id,event_type,data_json,created_at) VALUES ($1,$2,$3,$4)")
        } else {
            let previous = UsageQuery::dashboard("SELECT seq FROM redrouter_a2a_task_events WHERE task_id = $1 ORDER BY seq DESC LIMIT 1")
                .bind(task_id).fetch_optional(db).await?
                .map(|row| row.get::<i64>("seq")).transpose()?.unwrap_or(0);
            let seq = previous
                .checked_add(1)
                .ok_or("A2A event sequence exhausted")?;
            UsageQuery::dashboard("INSERT INTO redrouter_a2a_task_events (event_id, seq, task_id, event_type, data_json, created_at) VALUES ($1,$2,$3,$4,$5,$6)")
                .bind(format!("{task_id}:{seq}")).bind(seq)
        };
        insert
            .bind(task_id)
            .bind(event_type)
            .bind(data)
            .bind(now_iso())
            .execute(db)
            .await
            .map(|_| ())
            .map_err(|_| "cannot write A2A task event")
    }

    async fn append_a2a_event(
        &self,
        task_id: &str,
        event_type: &str,
        data: Option<String>,
    ) -> Result<(), &'static str> {
        let scope = format!("a2a:{task_id}");
        usage_transaction!(&self.0.database, &scope, async |db| {
            Self::write_a2a_event(db, task_id, event_type, data).await
        })
        .await
    }

    async fn a2a_events(&self, task_id: &str) -> Result<Vec<Event>, &'static str> {
        let rows = UsageQuery::dashboard("SELECT event_type, data_json, created_at FROM redrouter_a2a_task_events WHERE task_id = $1 ORDER BY seq")
            .bind(task_id)
            .fetch_all(&mut self.agent_session().await?)
            .await
            .map_err(|_| "cannot read A2A task events")?;
        rows.iter()
            .map(|row| {
                let invalid = |_| "cannot read A2A task events";
                Ok(Event {
                    event_type: row.get("event_type").map_err(invalid)?,
                    data: row.get("data_json").map_err(invalid)?,
                    created_at: row.get("created_at").map_err(invalid)?,
                })
            })
            .collect()
    }

    /// Legacy `createTask`: a `submitted` task owned by `owner`.
    pub(crate) async fn create_a2a_task(
        &self,
        skill: &str,
        messages: &[Message],
        metadata: Option<&Value>,
        owner: Option<&str>,
    ) -> Result<Task, &'static str> {
        let now = memories::now_ms();
        let created_at = memories::iso(now).ok_or("cannot read the clock")?;
        let mut input = json!({"skill": skill, "messages": messages});
        if let Some(metadata) = metadata {
            input["metadata"] = metadata.clone();
        }
        let task = Task {
            id: random_uuid_v4()?,
            state: "submitted".to_owned(),
            skill: skill.to_owned(),
            input,
            artifacts: json!([]),
            // A copy: the runtime bag never leaks back into `input`.
            metadata: metadata
                .filter(|metadata| metadata.is_object())
                .cloned()
                .unwrap_or_else(|| json!({})),
            owner: owner.map(str::to_owned),
            created_at: created_at.clone(),
            updated_at: created_at,
            completed_at: None,
            expires_at: memories::iso(now + a2a::TASK_TTL_MS).ok_or("cannot read the clock")?,
        };
        let scope = format!("a2a:{}", task.id);
        usage_transaction!(&self.0.database, &scope, async |db| {
            UsageQuery::dashboard(format!(
                "INSERT INTO redrouter_a2a_tasks ({COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"
            ))
            .bind(&task.id)
            .bind(&task.state)
            .bind(&task.skill)
            .bind(task.input.to_string())
            .bind(None::<String>)
            .bind(task.metadata.to_string())
            .bind(task.owner.as_deref())
            .bind(&task.created_at)
            .bind(&task.updated_at)
            .bind(None::<String>)
            .bind(&task.expires_at)
            .execute(db)
            .await
            .map_err(|_| "cannot write A2A task")?;
            Self::write_a2a_event(db, &task.id, "state:submitted", None).await
        }).await?;
        broadcast(&task.id, "submitted");
        Ok(task)
    }

    /// A stored task by id, whoever owns it.
    pub(crate) async fn a2a_task(&self, id: &str) -> Result<Option<Task>, &'static str> {
        UsageQuery::dashboard(format!(
            "SELECT {COLUMNS} FROM redrouter_a2a_tasks WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&mut self.agent_session().await?)
        .await
        .map_err(|_| "cannot read A2A task")?
        .as_ref()
        .map(read_row)
        .transpose()
    }

    /// The mirror of a Conductor hub task (legacy `ensureMirrored` index):
    /// the newest `conductor` task whose metadata (or, for an imported
    /// legacy task, input metadata) carries the hub id.
    pub(crate) async fn conductor_mirror_task(
        &self,
        conductor_id: &str,
    ) -> Result<Option<Task>, &'static str> {
        let mut db = self.agent_session().await?;
        if db.dialect() == UsageDialect::Sqlite {
            // Preserve the existing JSON1 fast path for standalone imports.
            return UsageQuery::dashboard(format!(
                "SELECT {COLUMNS} FROM redrouter_a2a_tasks WHERE skill_id = 'conductor' AND COALESCE(CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.conductor.task_id') END, CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.metadata.conductor.task_id') END) = $1 ORDER BY created_at DESC, id DESC LIMIT 1"
            ))
            .bind(conductor_id)
            .fetch_optional(&mut db)
            .await
            .map_err(|_| "cannot read A2A task")?
            .as_ref()
            .map(read_row)
            .transpose();
        }
        // Metadata is stored as text to remain readable after cutover, even
        // if an older row contains malformed JSON. Walk bounded pages of
        // Conductor tasks until the newest matching hub id is found.
        let mut offset = 0_i64;
        loop {
            let rows = UsageQuery::dashboard(format!("SELECT {COLUMNS} FROM redrouter_a2a_tasks WHERE skill_id = 'conductor' ORDER BY created_at DESC, id DESC LIMIT 128 OFFSET {offset}"))
                .fetch_all(&mut db).await.map_err(|_| "cannot read A2A task")?;
            for row in &rows {
                let task = read_row(row)?;
                if task
                    .metadata
                    .pointer("/conductor/task_id")
                    .filter(|id| !id.is_null())
                    .or_else(|| task.input.pointer("/metadata/conductor/task_id"))
                    .and_then(Value::as_str)
                    == Some(conductor_id)
                {
                    return Ok(Some(task));
                }
            }
            if rows.len() < 128 {
                return Ok(None);
            }
            offset += 128;
        }
    }

    /// Legacy `updateTask`: move a task along the state machine, appending
    /// artifacts and recording the event.
    pub(crate) async fn transition_a2a_task(
        &self,
        id: &str,
        to: &str,
        artifacts: Option<&Value>,
        message: Option<&str>,
    ) -> Result<Task, TransitionError> {
        let Some(mut task) = self.a2a_task(id).await.map_err(TransitionError::Storage)? else {
            return Err(TransitionError::NotFound);
        };
        if !a2a::can_transition(&task.state, to) {
            return Err(TransitionError::Invalid(format!(
                "Invalid transition: {} → {to}",
                task.state
            )));
        }
        let from = std::mem::replace(&mut task.state, to.to_owned());
        if let (Some(Value::Array(added)), Value::Array(stored)) = (artifacts, &mut task.artifacts)
        {
            stored.extend(added.iter().cloned());
        }
        task.updated_at = now_iso();
        task.completed_at = a2a::is_terminal(to).then(|| task.updated_at.clone());
        let output = task
            .artifacts
            .as_array()
            .is_some_and(|stored| !stored.is_empty())
            .then(|| task.artifacts.to_string());
        // The state guard makes concurrent transitions race safely.
        let data = message.map(|message| json!({"message": message}).to_string());
        let scope = format!("a2a:{id}");
        let updated = usage_transaction!(&self.0.database, &scope, async |db| {
            let affected = UsageQuery::dashboard("UPDATE redrouter_a2a_tasks SET state = $1, output_json = $2, updated_at = $3, completed_at = $4 WHERE id = $5 AND state = $6")
                .bind(&task.state).bind(output).bind(&task.updated_at)
                .bind(task.completed_at.as_deref()).bind(id).bind(&from)
                .execute(db).await.map_err(|_| "cannot write A2A task")?;
            if affected == 0 { return Ok(false); }
            Self::write_a2a_event(db, id, &format!("state:{to}"), data).await?;
            Ok(true)
        }).await.map_err(TransitionError::Storage)?;
        if !updated {
            let current = self
                .a2a_task(id)
                .await
                .map_err(TransitionError::Storage)?
                .map_or(from, |task| task.state);
            return Err(TransitionError::Invalid(format!(
                "Invalid transition: {current} → {to}"
            )));
        }
        broadcast(id, to);
        Ok(task)
    }

    pub(crate) async fn store_a2a_metadata(&self, task: &Task) -> Result<(), &'static str> {
        UsageQuery::dashboard("UPDATE redrouter_a2a_tasks SET metadata_json = $1 WHERE id = $2")
            .bind(task.metadata.to_string())
            .bind(&task.id)
            .execute(&mut self.agent_session().await?)
            .await
            .map(|_| ())
            .map_err(|_| "cannot write A2A task")
    }

    /// Legacy `getTask`: a task the caller may see; an unfinished task past
    /// its lifetime fails first.
    async fn visible_a2a_task(
        &self,
        id: &str,
        owner: Option<&str>,
    ) -> Result<Option<Task>, &'static str> {
        let Some(task) = self.a2a_task(id).await? else {
            return Ok(None);
        };
        if !task.visible_to(owner) {
            return Ok(None);
        }
        if task.expired(memories::now_ms()) {
            match self
                .transition_a2a_task(id, "failed", None, Some("Task expired"))
                .await
            {
                Ok(task) => return Ok(Some(task)),
                Err(TransitionError::Storage(error)) => return Err(error),
                Err(_) => return self.a2a_task(id).await,
            }
        }
        Ok(Some(task))
    }

    async fn a2a_task_view(&self, task: &Task) -> Result<Value, &'static str> {
        Ok(task.view(&self.a2a_events(&task.id).await?))
    }

    async fn list_a2a_tasks(
        &self,
        filter: &Filter,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<Task>, i64), &'static str> {
        let mut db = self.agent_session().await?;
        let (clause, params) = filter.sql();
        let mut count = UsageQuery::dashboard(format!(
            "SELECT COUNT(*) AS total FROM redrouter_a2a_tasks{clause}"
        ));
        let mut page = UsageQuery::dashboard(format!("SELECT {COLUMNS} FROM redrouter_a2a_tasks{clause} ORDER BY created_at DESC, id DESC LIMIT {limit} OFFSET {offset}"));
        for param in params {
            count = count.bind(&param);
            page = page.bind(param);
        }
        let total = count
            .fetch_one(&mut db)
            .await
            .map_err(|_| "cannot read A2A tasks")?
            .get::<i64>("total")?;
        let rows = page
            .fetch_all(&mut db)
            .await
            .map_err(|_| "cannot read A2A tasks")?;
        let tasks = rows.iter().map(read_row).collect::<Result<Vec<_>, _>>()?;
        Ok((tasks, total))
    }

    async fn a2a_stats(&self) -> Result<Stats, &'static str> {
        let mut db = self.agent_session().await?;
        let mut counts: BTreeMap<String, i64> = a2a::STATES
            .iter()
            .map(|state| ((*state).to_owned(), 0))
            .collect();
        let rows = UsageQuery::dashboard(
            "SELECT state, COUNT(*) AS task_count FROM redrouter_a2a_tasks GROUP BY state",
        )
        .fetch_all(&mut db)
        .await
        .map_err(|_| "cannot read A2A tasks")?;
        let mut total = 0;
        for row in rows {
            let state: String = row.get("state").map_err(|_| "cannot read A2A tasks")?;
            // RedWire can return the expression name for a grouped count
            // even though the SELECT names its result column task_count.
            let count: i64 = row
                .get("task_count")
                .or_else(|error| match db.dialect() {
                    UsageDialect::Red => row.get("COUNT(*)"),
                    _ => Err(error),
                })
                .map_err(|_| "cannot read A2A tasks")?;
            total += count;
            *counts.entry(state).or_default() += count;
        }
        let last_task_at = UsageQuery::dashboard(
            "SELECT updated_at FROM redrouter_a2a_tasks ORDER BY updated_at DESC LIMIT 1",
        )
        .fetch_optional(&mut db)
        .await
        .map_err(|_| "cannot read A2A tasks")?
        .map(|row| row.get::<String>("updated_at"))
        .transpose()?;
        Ok(Stats {
            counts,
            total,
            last_task_at,
        })
    }

    /// Fail every unfinished task that matches `clause` (one bind: a time).
    async fn fail_unfinished(&self, clause: &str, bound: &str, message: &str) {
        let Ok(mut db) = self.agent_session().await else {
            return;
        };
        let Ok(rows) = UsageQuery::dashboard(format!(
            "SELECT id FROM redrouter_a2a_tasks WHERE state IN ('submitted', 'working') AND skill_id <> 'conductor' AND {clause}"
        )).bind(bound).fetch_all(&mut db).await else { return; };
        drop(db);
        for row in rows {
            let Ok(id) = row.get::<String>("id") else {
                continue;
            };
            let _ = self
                .transition_a2a_task(&id, "failed", None, Some(message))
                .await;
        }
    }

    /// Legacy `purgeA2AHistory`: drop tasks created before the retention
    /// window, events first.
    async fn purge_a2a_history(&self, retention_days: i64) -> Result<u64, &'static str> {
        let cutoff = memories::iso(memories::now_ms() - retention_days * 86_400_000)
            .ok_or("cannot read the clock")?;
        usage_transaction!(&self.0.database, "a2a:retention", async |db| {
            UsageQuery::dashboard("DELETE FROM redrouter_a2a_task_events WHERE task_id IN (SELECT id FROM redrouter_a2a_tasks WHERE created_at < $1)")
                .bind(&cutoff).execute(db).await.map_err(|_| "cannot purge A2A history")?;
            UsageQuery::dashboard("DELETE FROM redrouter_a2a_tasks WHERE created_at < $1")
                .bind(&cutoff).execute(db).await.map_err(|_| "cannot purge A2A history")
        }).await
    }

    /// The A2A sweep (legacy `cleanupExpired`): first the tasks a previous
    /// process left unfinished, then each minute the expired ones, and the
    /// history purge once a day.
    pub fn spawn_a2a_task_sweep(&self) {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let started = now_iso();
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            let mut last_purge: Option<std::time::Instant> = None;
            let mut first = true;
            loop {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let plane = ControlPlane(inner);
                // A replica joining a shared store must not fail the other
                // replicas' active tasks. Their TTL still applies.
                if first
                    && matches!(
                        UsageDialect::of(&plane.0.database),
                        Ok(UsageDialect::Sqlite)
                    )
                {
                    plane
                        .fail_unfinished("created_at < $1", &started, "Interrupted by a restart")
                        .await;
                }
                first = false;
                plane
                    .fail_unfinished("expires_at < $1", &now_iso(), "TTL expired")
                    .await;
                if last_purge.is_none_or(|at| at.elapsed() > std::time::Duration::from_secs(86_400))
                {
                    last_purge = Some(std::time::Instant::now());
                    let days = a2a::history_retention_days(
                        std::env::var("OMNIROUTE_A2A_HISTORY_RETENTION_DAYS")
                            .ok()
                            .as_deref(),
                    );
                    if let Err(error) = plane.purge_a2a_history(days).await {
                        eprintln!("A2A task history purge failed: {error}");
                    }
                }
                drop(plane);
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            }
        });
    }
}

/// Legacy `collectMemoryHits`: the key's memories matching the last user
/// message, recorded for observability only (never injected). Off with
/// `OMNIROUTE_A2A_MEMORY_HITS=0`; any failure or a slow recall records none.
async fn collect_memory_hits(control: &ControlPlane, task: &Task) -> Vec<Value> {
    if std::env::var("OMNIROUTE_A2A_MEMORY_HITS").as_deref() == Ok("0") {
        return Vec::new();
    }
    let (Some(owner), Some(messages)) = (
        task.owner.as_deref(),
        task.input.get("messages").and_then(Value::as_array),
    ) else {
        return Vec::new();
    };
    let Some(query) = messages
        .iter()
        .rev()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|message| message.get("content").and_then(Value::as_str))
        .filter(|query| !query.trim().is_empty())
    else {
        return Vec::new();
    };
    let recall = async {
        let pool = control.memory_database().ok()?;
        let filter = memories::ListFilter {
            api_key_id: Some(owner.to_owned()),
            query: Some(query.to_owned()),
            ..memories::ListFilter::default()
        };
        memories::list(pool, &filter, 5, 0).await.ok()
    };
    let Ok(Some(listing)) = tokio::time::timeout(MEMORY_RECALL_TIMEOUT, recall).await else {
        return Vec::new();
    };
    listing
        .data
        .iter()
        .map(|memory| {
            json!({
                "id": memory.id,
                "key": memory.key.clone().unwrap_or_default(),
                "type": memory.memory_type,
                "snippet": memory.content.chars().take(200).collect::<String>(),
            })
        })
        .collect()
}

/// The skills the native gateway runs: every legacy built-in skill.
pub(crate) fn served_skill(id: &str) -> bool {
    a2a::SKILLS.iter().any(|skill| skill.id == id)
}

/// Legacy `executeSmartRouting`: one chat completion through the proxy as
/// the task's key.
async fn smart_routing(state: &ProxyState, task: &Task) -> Result<SkillResult, String> {
    let messages: Vec<Message> = task
        .input
        .get("messages")
        .cloned()
        .and_then(|messages| serde_json::from_value(messages).ok())
        .unwrap_or_default();
    let metadata = task
        .input
        .get("metadata")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let model = a2a::smart_routing_model(&metadata);
    let body = a2a::smart_routing_body(&messages, &model);
    let owner: Arc<str> = Arc::from(task.owner.as_deref().unwrap_or(ENV_KEY_OWNER));
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .map_err(|error| error.to_string())?;
    // The in-process principal batches use: no HTTP client can set it.
    request
        .extensions_mut()
        .insert(batches_api::BatchPrincipal(owner));
    let started = std::time::Instant::now();
    let response = match tokio::time::timeout(
        SMART_ROUTING_TIMEOUT,
        crate::router(state.clone()).oneshot(request),
    )
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(never)) => match never {},
        Err(_) => return Err("The operation was aborted due to timeout".to_owned()),
    };
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024)
        .await
        .map_err(|error| error.to_string())?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&bytes);
        return Err(format!("API [{}]: {text}", status.as_u16()));
    }
    let raw: Value = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    Ok(a2a::smart_routing_result(
        &raw,
        &model,
        metadata.get("budget"),
        started.elapsed().as_millis(),
        &now_iso(),
    ))
}

async fn run_skill(
    state: &ProxyState,
    control: &ControlPlane,
    task: &Task,
) -> Result<SkillResult, String> {
    if task.skill == "smart-routing" {
        return smart_routing(state, task).await;
    }
    let messages: Vec<Message> = task
        .input
        .get("messages")
        .cloned()
        .and_then(|messages| serde_json::from_value(messages).ok())
        .unwrap_or_default();
    let metadata = task
        .input
        .get("metadata")
        .cloned()
        .unwrap_or_else(|| json!({}));
    a2a_reports::run(
        state,
        control,
        &task.skill,
        task.owner.as_deref().unwrap_or(ENV_KEY_OWNER),
        &messages,
        &metadata,
    )
    .await
}

struct RunningGuard(String);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if let Ok(mut running) = RUNNING.lock() {
            running.remove(&self.0);
        }
    }
}

/// Legacy `executeA2ATaskWithState` for a `working` task: record the memory
/// hits, run the skill (until it ends or the task is cancelled) and store
/// the outcome.
async fn execute(
    state: ProxyState,
    control: ControlPlane,
    mut task: Task,
) -> Result<SkillResult, String> {
    let cancel = Arc::new(tokio::sync::Notify::new());
    if let Ok(mut running) = RUNNING.lock() {
        running.insert(task.id.clone(), cancel.clone());
    }
    let _guard = RunningGuard(task.id.clone());
    let hits = collect_memory_hits(&control, &task).await;
    if !hits.is_empty() {
        task.metadata["memoryHits"] = Value::Array(hits.clone());
        let _ = control.store_a2a_metadata(&task).await;
        let _ = control
            .append_a2a_event(
                &task.id,
                MEMORY_HITS_EVENT,
                Some(Value::Array(hits).to_string()),
            )
            .await;
    }
    let outcome = tokio::select! {
        result = run_skill(&state, &control, &task) => result,
        () = cancel.notified() => Err("Task cancelled".to_owned()),
    };
    match outcome {
        Ok(result) => match control
            .transition_a2a_task(&task.id, "completed", Some(&result.artifacts), None)
            .await
        {
            Ok(_) => Ok(result),
            Err(error) => Err(error.message(&task.id)),
        },
        Err(message) => {
            // The task may already be terminal (cancelled): keep the error.
            let _ = control
                .transition_a2a_task(
                    &task.id,
                    "failed",
                    Some(&json!([{"type": "error", "content": message}])),
                    Some(&message),
                )
                .await;
            Err(message)
        }
    }
}

/// Legacy `cancelTask` for a caller.
async fn cancel_task(
    control: &ControlPlane,
    id: &str,
    owner: Option<&str>,
) -> Result<Task, String> {
    let visible = control
        .a2a_task(id)
        .await
        .map_err(str::to_owned)?
        .filter(|task| task.visible_to(owner));
    if visible.is_none() {
        return Err(format!("Task {id} not found"));
    }
    let task = control
        .transition_a2a_task(id, "cancelled", None, Some("Cancelled by client"))
        .await
        .map_err(|error| error.message(id))?;
    if let Some(signal) = RUNNING
        .lock()
        .ok()
        .and_then(|running| running.get(id).cloned())
    {
        signal.notify_one();
    }
    Ok(task)
}

/// The client key a request presents: its owner id.
async fn key_owner(
    state: &ProxyState,
    control: &ControlPlane,
    headers: &HeaderMap,
) -> Option<String> {
    let policies = control.client_policies().await.ok()?;
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let policy = clients.authenticate(headers, ProviderProtocol::OpenAi)?;
    Some(match policy.identity() {
        Some(identity) => identity.id.to_string(),
        None => ENV_KEY_OWNER.to_owned(),
    })
}

fn rpc_response(id: &Value, code: i64, message: &str) -> Response {
    let status = StatusCode::from_u16(a2a::json_rpc_status(code)).unwrap_or(StatusCode::OK);
    (status, Json(a2a::json_rpc_error(id, code, message))).into_response()
}

fn rpc_result(id: &Value, result: Value) -> Response {
    Json(a2a::json_rpc_result(id, result)).into_response()
}

/// A JSON value as JavaScript template literals print it.
fn js_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

fn task_id_param(params: &Value) -> Option<&Value> {
    ["taskId", "id"]
        .into_iter()
        .filter_map(|key| params.get(key))
        .find(|value| a2a::js_truthy(Some(*value)))
}

fn sse_body(receiver: tokio::sync::mpsc::Receiver<Bytes>) -> Body {
    Body::from_stream(futures_util::stream::unfold(
        receiver,
        |mut receiver| async move {
            receiver
                .recv()
                .await
                .map(|chunk| (Ok::<_, std::convert::Infallible>(chunk), receiver))
        },
    ))
}

fn sse_response(body: Body) -> Response {
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

struct StreamGuard;

impl Drop for StreamGuard {
    fn drop(&mut self) {
        ACTIVE_STREAMS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Legacy `createA2AStream`: heartbeats every 15 seconds while the skill
/// runs, a chunk per artifact, then the completion (or failure) event.
fn stream_task(state: ProxyState, control: ControlPlane, task: Task) -> Response {
    let (sender, receiver) = tokio::sync::mpsc::channel::<Bytes>(16);
    ACTIVE_STREAMS.fetch_add(1, Ordering::SeqCst);
    tokio::spawn(async move {
        let _guard = StreamGuard;
        let id = task.id.clone();
        let run = execute(state, control, task);
        tokio::pin!(run);
        let mut beat = tokio::time::interval(std::time::Duration::from_secs(15));
        beat.tick().await;
        let outcome = loop {
            tokio::select! {
                outcome = &mut run => break outcome,
                _ = beat.tick() => {
                    let _ = sender.send(Bytes::from(a2a::heartbeat(&now_iso()))).await;
                }
            }
        };
        match outcome {
            Ok(result) => {
                for artifact in result.artifacts.as_array().into_iter().flatten() {
                    let content = artifact.get("content").map(js_text).unwrap_or_default();
                    let _ = sender
                        .send(Bytes::from(a2a::chunk_frame(&id, &content)))
                        .await;
                }
                let _ = sender
                    .send(Bytes::from(a2a::completion_frame(&id, &result.metadata)))
                    .await;
            }
            Err(message) => {
                let _ = sender
                    .send(Bytes::from(a2a::failure_frame(&id, &message)))
                    .await;
            }
        }
    });
    sse_response(sse_body(receiver))
}

/// `POST /a2a`: the A2A JSON-RPC 2.0 endpoint (legacy `src/app/a2a/route.ts`).
pub async fn json_rpc(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let unauthorized = "Unauthorized: missing or invalid API key";
    let Some(control) = state.control_plane.clone() else {
        return rpc_response(&Value::Null, -32600, unauthorized);
    };
    let Some(owner) = key_owner(&state, &control, &headers).await else {
        return rpc_response(&Value::Null, -32600, unauthorized);
    };
    let Ok(call) = serde_json::from_slice::<Value>(&body) else {
        return rpc_response(&Value::Null, -32700, "Parse error: invalid JSON");
    };
    let id = call.get("id").cloned().unwrap_or(Value::Null);
    let method = call.get("method");
    if call.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || !a2a::js_truthy(method) {
        let id = if a2a::js_truthy(Some(&id)) {
            id
        } else {
            Value::Null
        };
        return rpc_response(&id, -32600, "Invalid request: missing jsonrpc or method");
    }
    if !control.a2a_enabled().await {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(a2a::json_rpc_error(&id, -32000, DISABLED_MESSAGE)),
        )
            .into_response();
    }
    let method_name = method.map(js_text).unwrap_or_default();
    let (normalized, v1) = a2a::normalize_method(&method_name);
    let params = call.get("params").cloned().unwrap_or(Value::Null);
    match normalized {
        "message/send" | "message/stream" => {
            let skill = params
                .get("skill")
                .filter(|skill| a2a::js_truthy(Some(*skill)))
                .map_or_else(|| "smart-routing".to_owned(), js_text);
            let Some(messages) = a2a::request_messages(&params) else {
                return rpc_response(
                    &id,
                    -32602,
                    "Invalid params: provide `messages[]` or `message.content`",
                );
            };
            if !served_skill(&skill) {
                return rpc_response(&id, -32601, &format!("Unknown skill: {skill}"));
            }
            let task = match control
                .create_a2a_task(
                    &skill,
                    &messages,
                    params.get("metadata"),
                    Some(owner.as_str()),
                )
                .await
            {
                Ok(task) => task,
                Err(error) => return rpc_response(&id, -32603, error),
            };
            let task = match control
                .transition_a2a_task(&task.id, "working", None, None)
                .await
            {
                Ok(task) => task,
                Err(error) => return rpc_response(&id, -32603, &error.message(&task.id)),
            };
            if normalized == "message/stream" {
                return stream_task(state.clone(), control, task);
            }
            let task_id = task.id.clone();
            match execute(state.clone(), control, task).await {
                Ok(result) if v1 => rpc_result(
                    &id,
                    json!({
                        "task": a2a::v1_task(
                            &task_id,
                            "completed",
                            &result.artifacts,
                            params.pointer("/message/contextId"),
                        )
                    }),
                ),
                Ok(result) => rpc_result(
                    &id,
                    json!({
                        "task": {"id": task_id, "state": "completed"},
                        "artifacts": result.artifacts,
                        "metadata": result.metadata,
                    }),
                ),
                Err(message) => {
                    rpc_response(&id, -32603, &format!("Skill execution failed: {message}"))
                }
            }
        }
        "tasks/get" => {
            let Some(task_id) = task_id_param(&params).map(js_text) else {
                return rpc_response(&id, -32602, "Invalid params: taskId required");
            };
            match control
                .visible_a2a_task(&task_id, Some(owner.as_str()))
                .await
            {
                Ok(Some(task)) => match control.a2a_task_view(&task).await {
                    Ok(view) => rpc_result(&id, json!({"task": view})),
                    Err(error) => rpc_response(&id, -32603, error),
                },
                Ok(None) => rpc_response(&id, -32601, &format!("Task not found: {task_id}")),
                Err(error) => rpc_response(&id, -32603, error),
            }
        }
        "tasks/cancel" => {
            let Some(task_id) = task_id_param(&params).map(js_text) else {
                return rpc_response(&id, -32602, "Invalid params: taskId required");
            };
            match cancel_task(&control, &task_id, Some(owner.as_str())).await {
                Ok(task) => rpc_result(&id, json!({"task": {"id": task.id, "state": task.state}})),
                Err(message) => rpc_response(&id, -32603, &message),
            }
        }
        _ => rpc_response(&id, -32601, &format!("Method not found: {method_name}")),
    }
}

/// `OPTIONS /a2a`.
pub async fn json_rpc_options() -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    headers.insert(header::ALLOW, HeaderValue::from_static("POST, OPTIONS"));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, Authorization"),
    );
    response
}

/// Legacy `getBaseUrl`: `OMNIROUTE_BASE_URL`, else the request origin, else
/// the default local gateway.
fn base_url(headers: &HeaderMap) -> String {
    if let Ok(configured) = std::env::var("OMNIROUTE_BASE_URL") {
        if !configured.is_empty() {
            return configured;
        }
    }
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|host| {
            !host.is_empty()
                && host.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
                })
        });
    let scheme = match headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
    {
        Some("https") => "https",
        _ => "http",
    };
    match host {
        Some(host) => format!("{scheme}://{host}"),
        None => {
            let port = std::env::var("PORT")
                .or_else(|_| std::env::var("DASHBOARD_PORT"))
                .unwrap_or_else(|_| "20128".to_owned());
            format!("http://localhost:{port}")
        }
    }
}

fn card_response(card: Value) -> Response {
    let mut response = Json(card).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600"),
    );
    response
}

/// A card with the Conductor fleet skills appended (legacy RF2).
async fn with_fleet_skills(state: &ProxyState, mut card: Value) -> Response {
    if let Some(control) = &state.control_plane {
        let fleet = control.conductor_fleet_skills().await;
        if let Some(skills) = card["skills"].as_array_mut() {
            skills.extend(fleet);
        }
    }
    card_response(card)
}

/// `GET /.well-known/agent.json` (A2A 0.3).
pub async fn agent_card(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let card = a2a::agent_card(
        &base_url(&headers),
        env!("CARGO_PKG_VERSION"),
        &served_skill,
    );
    with_fleet_skills(&state, card).await
}

/// `GET /.well-known/agent-card.json` (A2A 1.0).
pub async fn agent_card_v1(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let card = a2a::agent_card_v1(
        &base_url(&headers),
        env!("CARGO_PKG_VERSION"),
        &served_skill,
    );
    with_fleet_skills(&state, card).await
}

fn storage_error(_error: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": "A2A task storage unavailable"})),
    )
        .into_response()
}

/// The REST caller: `None` owner for the instance admin (every task), the
/// key id for a client key (its own and the ownerless tasks).
async fn rest_caller(
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<(ControlPlane, Option<String>), (StatusCode, &'static str)> {
    let Some(control) = state.control_plane.clone() else {
        return Err((StatusCode::NOT_FOUND, "Management API is disabled"));
    };
    if control.authorized_admin_actor(headers).await.is_some() {
        return Ok((control, None));
    }
    match key_owner(state, &control, headers).await {
        Some(owner) => Ok((control, Some(owner))),
        None => Err((StatusCode::UNAUTHORIZED, "Authentication required")),
    }
}

macro_rules! a2a_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = $state.control_plane.clone() else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        let Some(actor) = control.authorized_admin_actor(&$headers).await else {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        };
        (control, actor)
    }};
}

/// `GET /api/a2a/status` (instance admins).
pub async fn status(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = a2a_admin!(state, headers);
    let enabled = control.a2a_enabled().await;
    let stats = match control.a2a_stats().await {
        Ok(stats) => stats,
        Err(error) => return storage_error(error),
    };
    let card = enabled.then(|| {
        a2a::agent_card(
            &base_url(&headers),
            env!("CARGO_PKG_VERSION"),
            &served_skill,
        )
    });
    let agent = card.as_ref().map_or(Value::Null, |card| {
        json!({
            "name": card["name"],
            "description": card["description"],
            "version": card["version"],
            "url": card["url"],
        })
    });
    Json(json!({
        "status": if enabled { "ok" } else { "disabled" },
        "online": enabled,
        "enabled": enabled,
        "tasks": {
            "counts": stats.counts,
            "total": stats.total,
            "activeStreams": ACTIVE_STREAMS.load(Ordering::SeqCst),
            "lastTaskAt": stats.last_task_at,
        },
        "agent": agent,
        "capabilities": card.as_ref().map_or(Value::Null, |card| card["capabilities"].clone()),
        "skills": card.as_ref().map_or(json!([]), |card| card["skills"].clone()),
    }))
    .into_response()
}

#[derive(Default, Deserialize)]
pub struct ListQuery {
    pub state: Option<String>,
    pub skill: Option<String>,
    pub limit: Option<String>,
    pub offset: Option<String>,
}

/// JavaScript `Number.parseInt(raw, 10)` with a fallback.
fn parse_int(raw: Option<&str>, fallback: i64) -> i64 {
    let Some(raw) = raw else {
        return fallback;
    };
    let trimmed = raw.trim_start();
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    match digits.parse::<i64>() {
        Ok(value) if negative => -value,
        Ok(value) => value,
        Err(_) => fallback,
    }
}

/// `GET /api/a2a/tasks`: newest first (the legacy listed only the tasks
/// still in process memory).
pub async fn list_tasks(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Response {
    let (control, owner) = match rest_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err((status, message)) => return api_error(status, message),
    };
    let limit = parse_int(query.limit.as_deref(), 50).clamp(1, 200);
    let offset = parse_int(query.offset.as_deref(), 0).max(0);
    let filter = Filter {
        state: query
            .state
            .filter(|state| a2a::STATES.contains(&state.as_str())),
        skill: query.skill.filter(|skill| !skill.is_empty()),
        owner,
        ..Filter::default()
    };
    let (tasks, total) = match control.list_a2a_tasks(&filter, limit, offset).await {
        Ok(listing) => listing,
        Err(error) => return storage_error(error),
    };
    let mut views = Vec::with_capacity(tasks.len());
    for task in &tasks {
        match control.a2a_task_view(task).await {
            Ok(view) => views.push(view),
            Err(error) => return storage_error(error),
        }
    }
    Json(json!({"tasks": views, "total": total, "limit": limit, "offset": offset})).into_response()
}

/// `POST /api/a2a/tasks`: the legacy delegation to the Conductor fleet
/// (`conductor` or `conductor-cli-<profile>` skills on a git repo).
pub async fn delegate_task(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let control = match rest_caller(&state, &headers).await {
        Ok((control, _)) => control,
        Err((status, message)) => return api_error(status, message),
    };
    if !control.a2a_enabled().await {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": DISABLED_MESSAGE})),
        )
            .into_response();
    }
    conductor_api::delegate(&control, &body).await
}

#[derive(Default, Deserialize)]
pub struct HistoryQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    pub skill: Option<String>,
    pub state: Option<String>,
    pub limit: Option<String>,
    pub offset: Option<String>,
}

fn history_error(message: &str) -> Response {
    let body = crate::public_error::build_error_body(
        400,
        &format!("Invalid history query: {message}"),
        None,
        &crate::public_error::Classification::default(),
    );
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

/// Zod `z.string().datetime()`: an ISO 8601 UTC instant.
fn valid_datetime(raw: &str) -> bool {
    raw.ends_with('Z') && raw.len() >= 20 && chrono::DateTime::parse_from_rfc3339(raw).is_ok()
}

/// Zod `z.coerce.number().int()` bounds.
fn coerce_count(raw: Option<&str>, default: i64, min: i64) -> Result<i64, &'static str> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    let trimmed = raw.trim();
    let value: f64 = if trimmed.is_empty() {
        0.0
    } else {
        trimmed
            .parse()
            .map_err(|_| "Expected number, received nan")?
    };
    if value.fract() != 0.0 {
        return Err("Expected integer, received float");
    }
    if value < min as f64 {
        return Err(if min > 0 {
            "Number must be greater than 0"
        } else {
            "Number must be greater than or equal to 0"
        });
    }
    Ok(value.min(i64::MAX as f64) as i64)
}

/// `GET /api/a2a/tasks/history`: the stored tasks without their bodies
/// (legacy `listA2ATaskHistory`).
pub async fn task_history(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let (control, owner) = match rest_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err((status, message)) => return api_error(status, message),
    };
    for value in [&query.from, &query.to].into_iter().flatten() {
        if !valid_datetime(value) {
            return history_error("Invalid datetime");
        }
    }
    if query.skill.as_deref() == Some("") {
        return history_error("String must contain at least 1 character(s)");
    }
    if let Some(state) = &query.state {
        if !a2a::STATES.contains(&state.as_str()) {
            return history_error(&format!(
                "Invalid enum value. Expected 'submitted' | 'working' | 'completed' | 'failed' | 'cancelled', received '{state}'"
            ));
        }
    }
    let limit = match coerce_count(query.limit.as_deref(), 100, 1) {
        Ok(limit) => limit.min(500),
        Err(message) => return history_error(message),
    };
    let offset = match coerce_count(query.offset.as_deref(), 0, 0) {
        Ok(offset) => offset,
        Err(message) => return history_error(message),
    };
    let filter = Filter {
        state: query.state,
        skill: query.skill,
        from: query.from,
        to: query.to,
        owner,
    };
    let (tasks, total) = match control.list_a2a_tasks(&filter, limit, offset).await {
        Ok(listing) => listing,
        Err(error) => return storage_error(error),
    };
    let items: Vec<Value> = tasks
        .iter()
        .map(|task| {
            json!({
                "id": task.id,
                "state": task.state,
                "skill": task.skill,
                "createdAt": task.created_at,
                "updatedAt": task.updated_at,
                "completedAt": task.completed_at,
            })
        })
        .collect();
    Json(json!({"tasks": items, "total": total, "limit": limit, "offset": offset})).into_response()
}

/// `GET /api/a2a/tasks/{id}`: another key's task answers like a missing one.
pub async fn get_task(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (control, owner) = match rest_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err((status, message)) => return api_error(status, message),
    };
    match control.visible_a2a_task(&id, owner.as_deref()).await {
        Ok(Some(task)) => match control.a2a_task_view(&task).await {
            Ok(view) => Json(json!({"task": view})).into_response(),
            Err(error) => storage_error(error),
        },
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("Task not found: {id}")})),
        )
            .into_response(),
        Err(error) => storage_error(error),
    }
}

/// `POST /api/a2a/tasks/{id}/cancel`.
pub async fn cancel(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (control, owner) = match rest_caller(&state, &headers).await {
        Ok(caller) => caller,
        Err((status, message)) => return api_error(status, message),
    };
    match cancel_task(&control, &id, owner.as_deref()).await {
        Ok(task) => Json(json!({"task": {"id": task.id, "state": task.state}})).into_response(),
        Err(message) => {
            let status = if message.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            (status, Json(json!({"error": message}))).into_response()
        }
    }
}

/// `GET /api/a2a/tasks/updates`: the `agent.task.updated` events as
/// server-sent events (instance admins).
pub async fn task_updates(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let _ = a2a_admin!(state, headers);
    let receiver = UPDATES.subscribe();
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    let frame =
                        Bytes::from(format!("event: agent.task.updated\ndata: {event}\n\n"));
                    return Some((Ok::<_, std::convert::Infallible>(frame), receiver));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    sse_response(Body::from_stream(stream))
}

/// The `a2a_enabled` setting as the settings route shows it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    enabled: bool,
}

/// `GET /api/settings/a2a`.
pub async fn get_settings(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = a2a_admin!(state, headers);
    Json(json!({"enabled": control.a2a_enabled().await})).into_response()
}

/// `PUT /api/settings/a2a`: turn the A2A endpoints on or off.
pub async fn put_settings(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = a2a_admin!(state, headers);
    let Ok(patch) = serde_json::from_slice::<SettingsPatch>(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "Expected {\"enabled\": boolean}");
    };
    match control
        .configure_global_setting_as(
            crate::global_settings::A2A_ENABLED,
            Value::Bool(patch.enabled),
            &actor,
        )
        .await
    {
        Ok(_) => Json(json!({"enabled": patch.enabled})).into_response(),
        Err(_) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Settings storage unavailable",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_and_counts_follow_the_legacy_queries() {
        let (sql, params) = Filter {
            state: Some("working".into()),
            owner: Some("k1".into()),
            ..Filter::default()
        }
        .sql();
        assert_eq!(
            sql,
            " WHERE state = $1 AND (api_key_id IS NULL OR api_key_id = $2)"
        );
        assert_eq!(params, vec!["working".to_owned(), "k1".to_owned()]);
        let (sql, params) = Filter {
            state: Some("working".into()),
            skill: Some("smart-routing".into()),
            from: Some("2026-01-01T00:00:00Z".into()),
            to: Some("2026-01-02T00:00:00Z".into()),
            owner: Some("owner'with-quote".into()),
        }
        .sql();
        assert_eq!(
            sql,
            " WHERE state = $1 AND skill_id = $2 AND created_at >= $3 AND created_at <= $4 AND (api_key_id IS NULL OR api_key_id = $5)"
        );
        assert_eq!(params.len(), 5);
        assert_eq!(params[4], "owner'with-quote");
        assert_eq!(Filter::default().sql().0, "");
        assert_eq!(parse_int(Some(" 12abc"), 50), 12);
        assert_eq!(parse_int(Some("x"), 50), 50);
        assert_eq!(parse_int(None, 7), 7);
        assert_eq!(
            coerce_count(Some("2.5"), 1, 1),
            Err("Expected integer, received float")
        );
        assert_eq!(
            coerce_count(Some("0"), 1, 1),
            Err("Number must be greater than 0")
        );
        assert_eq!(coerce_count(None, 100, 1), Ok(100));
        assert!(valid_datetime("2026-01-02T03:04:05.678Z"));
        assert!(!valid_datetime("2026-01-02T03:04:05+01:00"));
        assert!(!valid_datetime("2026-01-02"));
    }

    #[test]
    fn task_views_rebuild_the_legacy_task() {
        let task = Task {
            id: "t1".into(),
            state: "completed".into(),
            skill: "smart-routing".into(),
            input: json!({"skill": "smart-routing", "messages": []}),
            artifacts: json!([{"type": "text", "content": "hi"}]),
            metadata: json!({}),
            owner: None,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            updated_at: "2026-01-01T00:00:01.000Z".into(),
            completed_at: Some("2026-01-01T00:00:01.000Z".into()),
            expires_at: "2026-01-01T00:05:00.000Z".into(),
        };
        let events = [
            Event {
                event_type: "state:submitted".into(),
                data: None,
                created_at: "a".into(),
            },
            Event {
                event_type: MEMORY_HITS_EVENT.into(),
                data: Some(
                    r#"[{"id":"m","key":"k","type":"factual","snippet":"s"},{"id":1}]"#.into(),
                ),
                created_at: "b".into(),
            },
            Event {
                event_type: "state:failed".into(),
                data: Some(r#"{"message":"TTL expired"}"#.into()),
                created_at: "c".into(),
            },
        ];
        let view = task.view(&events);
        assert_eq!(
            view["events"],
            json!([
                {"timestamp": "a", "state": "submitted"},
                {"timestamp": "c", "state": "failed", "message": "TTL expired"}
            ])
        );
        assert_eq!(view["metadata"]["memoryHits"].as_array().unwrap().len(), 1);
        assert!(view.get("owner").is_none());
        assert!(task.visible_to(Some("anyone")));
        let owned = Task {
            owner: Some("k1".into()),
            state: "working".into(),
            ..task
        };
        assert!(owned.visible_to(Some("k1")) && owned.visible_to(None));
        assert!(!owned.visible_to(Some("k2")));
        assert!(owned.expired(memories::js_date_ms("2026-01-01T00:06:00.000Z").unwrap()));
        assert!(!owned.expired(memories::js_date_ms("2026-01-01T00:04:00.000Z").unwrap()));
    }
}
