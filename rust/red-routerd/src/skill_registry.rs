//! The skill registry (legacy `src/lib/skills/registry.ts` and
//! `src/lib/db/skills.ts` over the `skills` table, `executor.ts` over
//! `skill_executions`) and its management routes (legacy
//! `src/app/api/skills/route.ts`, `.../skills/[id]/route.ts`,
//! `.../skills/install/route.ts`, `.../skills/marketplace/install/route.ts`
//! and `.../skills/executions/route.ts`), on the SQLite store like the
//! request log.
//!
//! A skill belongs to a client key (`api_key_id`, the legacy key id the key
//! importer keeps) or to everyone (`system`, `skillsmp`, `skillssh`). Its
//! `schema` holds the tool's input and output JSON schema, `handler` names
//! the handler that runs it, and `mode` decides when it is offered (`on`,
//! `auto`, `off`; `enabled` follows the mode like the legacy routes keep it).
//! Timestamps are ISO 8601 text.
//!
//! Routes, under `/api` and `/api/admin`, instance admins only:
//! `GET /skills?q&mode&source&page&limit`, `PUT|DELETE /skills/{id}`,
//! `POST /skills/install`, `POST /skills/marketplace/install` and
//! `GET /skills/executions?apiKeyId&page&limit`. The `skills` global setting
//! holds the switch and the marketplace provider.
//!
//! Deliberate differences: a request that fails validation (bad paging, a
//! marketplace install whose version is not semver or whose description is
//! over 500 characters) answers 400 with the field (the legacy threw and
//! answered 500 with the validation text), and invalid JSON answers 400.
//! Declared gaps: the skills.sh and SkillsMP marketplace search, the
//! skills.sh and GitHub collector installers (they fetch from the network)
//! and running a skill from the executions route.
use super::*;
use crate::storage::Database;
use crate::usage_store::UsageRow;
use serde_json::{Map, Value};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_skills (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, api_key_id TEXT NOT NULL, name TEXT NOT NULL, version TEXT NOT NULL, description TEXT, schema TEXT NOT NULL, handler TEXT NOT NULL, enabled BIGINT NOT NULL, mode TEXT NOT NULL, source_provider TEXT, tags TEXT NOT NULL, install_count BIGINT NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)";
pub(crate) const CREATE_PORTABLE: &str = "CREATE TABLE IF NOT EXISTS redrouter_skills (id TEXT PRIMARY KEY, api_key_id TEXT NOT NULL, name TEXT NOT NULL, version TEXT NOT NULL, description TEXT, schema TEXT NOT NULL, handler TEXT NOT NULL, enabled BIGINT NOT NULL, mode TEXT NOT NULL, source_provider TEXT, tags TEXT NOT NULL, install_count BIGINT NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)";
pub(crate) const CREATE_KEY_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_skills_key ON redrouter_skills (api_key_id, name)";
pub(crate) const CREATE_EXECUTIONS: &str = "CREATE TABLE IF NOT EXISTS redrouter_skill_executions (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, skill_id TEXT NOT NULL, api_key_id TEXT NOT NULL, session_id TEXT, input TEXT NOT NULL, output TEXT, status TEXT NOT NULL, error_message TEXT, duration_ms BIGINT, created_at TEXT NOT NULL)";
pub(crate) const CREATE_EXECUTIONS_PORTABLE: &str = "CREATE TABLE IF NOT EXISTS redrouter_skill_executions (id TEXT PRIMARY KEY, skill_id TEXT NOT NULL, api_key_id TEXT NOT NULL, session_id TEXT, input TEXT NOT NULL, output TEXT, status TEXT NOT NULL, error_message TEXT, duration_ms BIGINT, created_at TEXT NOT NULL)";
pub(crate) const CREATE_EXECUTIONS_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_skill_executions_key ON redrouter_skill_executions (api_key_id, created_at)";

const SELECT: &str = "SELECT id, api_key_id, name, version, description, schema, handler, enabled, mode, source_provider, tags, install_count, created_at, updated_at FROM redrouter_skills";

/// Legacy `GLOBAL_SKILL_OWNER_ID`.
pub(crate) const SYSTEM_OWNER: &str = "system";

/// One stored skill.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Skill {
    pub(crate) id: String,
    pub(crate) api_key_id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: String,
    pub(crate) schema: Value,
    pub(crate) handler: String,
    pub(crate) enabled: bool,
    pub(crate) mode: &'static str,
    pub(crate) source_provider: Option<&'static str>,
    pub(crate) tags: Vec<String>,
    pub(crate) install_count: i64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

impl Skill {
    /// The legacy `Skill` JSON.
    pub(crate) fn view(&self) -> Value {
        let mut view = serde_json::json!({
            "id": self.id,
            "apiKeyId": self.api_key_id,
            "name": self.name,
            "version": self.version,
            "description": self.description,
            "schema": self.schema,
            "handler": self.handler,
            "enabled": self.enabled,
            "mode": self.mode,
            "tags": self.tags,
            "installCount": self.install_count,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        });
        if let (Some(source), Some(view)) = (self.source_provider, view.as_object_mut()) {
            view.insert("sourceProvider".to_owned(), Value::from(source));
        }
        view
    }
}

/// Legacy tag parsing: the strings of a JSON array, else none.
pub(crate) fn parse_tags(raw: Option<&str>) -> Vec<String> {
    match raw.and_then(|text| serde_json::from_str::<Value>(text).ok()) {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| match item {
                Value::String(tag) => Some(tag),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn read_row(row: &UsageRow) -> Result<Skill, &'static str> {
    let invalid = |_| "cannot read skill";
    let schema: String = row.get("schema").map_err(invalid)?;
    let mode: String = row.get("mode").map_err(invalid)?;
    let source: Option<String> = row.get("source_provider").map_err(invalid)?;
    let tags: Option<String> = row.get("tags").map_err(invalid)?;
    let description: Option<String> = row.get("description").map_err(invalid)?;
    let enabled: i64 = row.get("enabled").map_err(invalid)?;
    Ok(Skill {
        id: row.get("id").map_err(invalid)?,
        api_key_id: row.get("api_key_id").map_err(invalid)?,
        name: row.get("name").map_err(invalid)?,
        version: row.get("version").map_err(invalid)?,
        description: description.unwrap_or_default(),
        schema: serde_json::from_str(&schema).map_err(|_| "cannot read skill")?,
        handler: row.get("handler").map_err(invalid)?,
        enabled: enabled == 1,
        mode: crate::skills::stored_mode(&mode),
        source_provider: crate::skills::stored_source(source.as_deref()),
        tags: parse_tags(tags.as_deref()),
        install_count: row.get("install_count").map_err(invalid)?,
        created_at: row.get("created_at").map_err(invalid)?,
        updated_at: row.get("updated_at").map_err(invalid)?,
    })
}

/// JavaScript `Date.prototype.toISOString`.
pub(crate) fn iso(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|at| at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

fn now_iso() -> Result<String, &'static str> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .ok_or("cannot read the clock")?;
    iso(ms).ok_or("cannot read the clock")
}

/// A skill to register (legacy `register` input).
#[derive(Clone, Debug)]
pub(crate) struct NewSkill {
    pub(crate) api_key_id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: String,
    pub(crate) schema: Value,
    pub(crate) handler: String,
    pub(crate) mode: &'static str,
    pub(crate) source_provider: Option<&'static str>,
    pub(crate) tags: Vec<String>,
    pub(crate) install_count: i64,
}

/// Legacy `register`: a new row, whatever skills already share the name.
pub(crate) async fn register(pool: &Database, input: NewSkill) -> Result<Skill, &'static str> {
    let now = now_iso()?;
    let skill = Skill {
        id: random_uuid_v4().map_err(|_| "cannot generate a skill id")?,
        api_key_id: input.api_key_id,
        name: input.name,
        version: input.version,
        description: input.description,
        schema: input.schema,
        handler: input.handler,
        enabled: input.mode != "off",
        mode: input.mode,
        source_provider: input.source_provider,
        tags: input.tags,
        install_count: input.install_count.max(0),
        created_at: now.clone(),
        updated_at: now,
    };
    insert(pool, &skill).await?;
    Ok(skill)
}

/// Write one skill row as it is.
pub(crate) async fn insert(pool: &Database, skill: &Skill) -> Result<(), &'static str> {
    UsageQuery::dashboard("INSERT INTO redrouter_skills (id, api_key_id, name, version, description, schema, handler, enabled, mode, source_provider, tags, install_count, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)")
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
        .bind(Value::from(skill.tags.clone()).to_string())
        .bind(skill.install_count)
        .bind(&skill.created_at)
        .bind(&skill.updated_at)
        .execute(&mut UsageSession::read(pool).await?)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write skill")
}

/// Every skill, in registration order (legacy `list()` without a key).
pub(crate) async fn list_all(pool: &Database) -> Result<Vec<Skill>, &'static str> {
    let order = if UsageDialect::of(pool)? == UsageDialect::Sqlite {
        "seq"
    } else {
        "created_at, id"
    };
    let rows = UsageQuery::dashboard(format!("{SELECT} ORDER BY {order}"))
        .fetch_all(&mut UsageSession::read(pool).await?)
        .await
        .map_err(|_| "cannot read skills")?;
    rows.iter().map(read_row).collect()
}

/// Legacy `updateSkill` with the enabled and mode columns kept in step;
/// `false` when no skill has the id.
pub(crate) async fn set_mode(pool: &Database, id: &str, mode: &str) -> Result<bool, &'static str> {
    UsageQuery::dashboard(
        "UPDATE redrouter_skills SET enabled = $1, mode = $2, updated_at = $3 WHERE id = $4",
    )
    .bind(i64::from(mode != "off"))
    .bind(mode)
    .bind(now_iso()?)
    .bind(id)
    .execute(&mut UsageSession::read(pool).await?)
    .await
    .map(|result| result > 0)
    .map_err(|_| "cannot write skill")
}

/// Legacy `unregisterById`.
pub(crate) async fn delete(pool: &Database, id: &str) -> Result<bool, &'static str> {
    UsageQuery::dashboard("DELETE FROM redrouter_skills WHERE id = $1")
        .bind(id)
        .execute(&mut UsageSession::read(pool).await?)
        .await
        .map(|result| result > 0)
        .map_err(|_| "cannot delete skill")
}

/// One skill run (legacy `SkillExecution`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Execution {
    pub(crate) id: String,
    pub(crate) skill_id: String,
    pub(crate) api_key_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) input: String,
    pub(crate) output: Option<String>,
    pub(crate) status: String,
    pub(crate) error_message: Option<String>,
    pub(crate) duration_ms: Option<i64>,
    pub(crate) created_at: String,
}

impl Execution {
    /// The legacy `SkillExecution` JSON.
    fn view(&self) -> Value {
        let parse = |text: &str| serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
        serde_json::json!({
            "id": self.id,
            "skillId": self.skill_id,
            "apiKeyId": self.api_key_id,
            "sessionId": self.session_id.clone().unwrap_or_default(),
            "input": parse(&self.input),
            "output": self.output.as_deref().map_or(Value::Null, parse),
            "status": self.status,
            "errorMessage": self.error_message,
            "durationMs": self.duration_ms,
            "createdAt": self.created_at,
        })
    }
}

/// Legacy `listExecutions` and `countExecutions`: newest first.
async fn list_executions(
    pool: &Database,
    api_key_id: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Execution>, i64), &'static str> {
    let filter = if api_key_id.is_some() {
        " WHERE api_key_id = $1"
    } else {
        ""
    };
    let count_sql = format!("SELECT COUNT(*) AS total FROM redrouter_skill_executions{filter}");
    let mut count = UsageQuery::dashboard(count_sql);
    if let Some(key) = api_key_id {
        count = count.bind(key);
    }
    let total = count
        .fetch_one(&mut UsageSession::read(pool).await?)
        .await
        .map_err(|_| "cannot read skill executions")?
        .get("total")?;
    let order = if UsageDialect::of(pool)? == UsageDialect::Sqlite {
        "seq"
    } else {
        "id"
    };
    let pagination = if api_key_id.is_some() {
        "LIMIT $2 OFFSET $3"
    } else {
        "LIMIT $1 OFFSET $2"
    };
    let page_sql = format!("SELECT id, skill_id, api_key_id, session_id, input, output, status, error_message, duration_ms, created_at FROM redrouter_skill_executions{filter} ORDER BY created_at DESC, {order} DESC {pagination}");
    let mut page = UsageQuery::dashboard(page_sql);
    if let Some(key) = api_key_id {
        page = page.bind(key);
    }
    let rows = page
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut UsageSession::read(pool).await?)
        .await
        .map_err(|_| "cannot read skill executions")?;
    let invalid = |_| "cannot read skill executions";
    let executions = rows
        .iter()
        .map(|row| {
            Ok(Execution {
                id: row.get("id").map_err(invalid)?,
                skill_id: row.get("skill_id").map_err(invalid)?,
                api_key_id: row.get("api_key_id").map_err(invalid)?,
                session_id: row.get("session_id").map_err(invalid)?,
                input: row.get("input").map_err(invalid)?,
                output: row.get("output").map_err(invalid)?,
                status: row.get("status").map_err(invalid)?,
                error_message: row.get("error_message").map_err(invalid)?,
                duration_ms: row.get("duration_ms").map_err(invalid)?,
                created_at: row.get("created_at").map_err(invalid)?,
            })
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    Ok((executions, total))
}

impl ControlPlane {
    pub(crate) async fn skill_pool(&self) -> Result<&Database, &'static str> {
        let db = self.0.database.as_ref();
        UsageDialect::of(db).map_err(|_| "skill storage unavailable")?;
        Ok(db)
    }

    /// The `skills` setting.
    pub(crate) async fn skills_settings(&self) -> crate::skills::SkillsSettings {
        *self.0.global_settings.read().await.skills()
    }
}

/// The owners whose skills every client key sees (legacy
/// `GLOBAL_SKILL_OWNER_IDS`).
pub(crate) const GLOBAL_OWNERS: [&str; 3] = ["system", "skillsmp", "skillssh"];

/// Legacy `compareVersions`: major, minor, patch as numbers.
fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let parts = |version: &str| -> Vec<Option<f64>> {
        version
            .split('.')
            .map(|part| part.parse::<f64>().ok())
            .chain(std::iter::repeat(None))
            .take(3)
            .collect()
    };
    for (a, b) in parts(left).into_iter().zip(parts(right)) {
        // A NaN difference compares as equal, like the legacy subtraction.
        if let (Some(a), Some(b)) = (a, b) {
            if let Some(order) = a.partial_cmp(&b).filter(|order| order.is_ne()) {
                return order;
            }
        }
    }
    std::cmp::Ordering::Equal
}

/// Legacy `getSkill` over the skills a key sees: by id, by `name@version`,
/// else the newest version of the name.
pub(crate) fn find_skill<'a>(skills: &[&'a Skill], identifier: &str) -> Option<&'a Skill> {
    if let Some(skill) = skills.iter().copied().find(|skill| skill.id == identifier) {
        return Some(skill);
    }
    let mut parts = identifier.split('@');
    let name = parts.next().unwrap_or_default();
    if identifier.contains('@') {
        let version = parts.next().unwrap_or_default();
        return skills
            .iter()
            .find(|skill| skill.name == name && skill.version == version)
            .copied();
    }
    let mut versions: Vec<&Skill> = skills
        .iter()
        .copied()
        .filter(|skill| skill.name == identifier)
        .collect();
    versions.sort_by(|a, b| compare_versions(&b.version, &a.version));
    versions.first().copied()
}

use crate::skill_builtins::safe_error;

/// The legacy executor timeout of one handler run.
const HANDLER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// What a handler run left: the projected output, the error and the
/// status (legacy `runHandler`).
struct HandlerRun {
    output: Option<Value>,
    error: Option<String>,
    status: &'static str,
}

/// Legacy `runHandler` for a builtin handler: `None` when the handler is
/// not a ported builtin.
async fn run_builtin(
    handler: &str,
    api_key_id: &str,
    caller: Option<crate::skill_builtins::Caller<'_>>,
    input: &Value,
) -> Option<HandlerRun> {
    if !crate::skill_builtins::is_ported(handler) {
        return None;
    }
    let context = crate::skill_builtins::Context::for_key(api_key_id, caller);
    let run = tokio::time::timeout(
        HANDLER_TIMEOUT,
        crate::skill_builtins::run(handler, input, &context),
    )
    .await;
    Some(match run {
        Err(_) => HandlerRun {
            output: None,
            error: Some(safe_error("Skill execution timed out")),
            status: "error",
        },
        Ok(None) => return None,
        Ok(Some(Err(error))) => HandlerRun {
            output: None,
            error: Some(safe_error(&error)),
            status: "error",
        },
        Ok(Some(Ok(result))) => {
            let failure = result
                .as_object()
                .filter(|fields| crate::skill_builtins::is_failure_output(fields));
            HandlerRun {
                output: Some(crate::skill_builtins::project_for_boundary(&result)),
                error: failure.map(crate::skill_builtins::failure_message),
                status: if failure.is_some() {
                    "error"
                } else {
                    "success"
                },
            }
        }
    })
}

/// Legacy `skillExecutor.execute` of one call: a disabled skill refuses
/// without history; otherwise the run is recorded in
/// `redrouter_skill_executions`. A builtin handler (`skill_builtins`) runs
/// within the legacy 30 s; any other handler fails with the legacy
/// `Handler not found` error. The answer is the run's projected output,
/// else its error.
async fn execute(
    pool: &Database,
    skill: &Skill,
    identifier: &str,
    (api_key_id, session_id): (&str, &str),
    caller: Option<crate::skill_builtins::Caller<'_>>,
    input: &Value,
) -> Value {
    if !skill.enabled {
        return serde_json::json!({"error": safe_error(&format!("Skill is disabled: {identifier}"))});
    }
    let run = match record_run(pool, skill, (api_key_id, session_id), caller, input).await {
        Ok(run) => run,
        Err(error) => return serde_json::json!({ "error": error }),
    };
    // Legacy interception: the output, else the error, at the boundary.
    let answer = run.output.unwrap_or_else(|| {
        serde_json::json!({
            "error": run.error.as_deref().map_or_else(
                || "Skill execution returned no output".to_owned(),
                safe_error,
            )
        })
    });
    crate::skill_builtins::project_for_boundary(&answer)
}

/// One recorded skill run (legacy `SkillExecution` of `execute`).
pub(crate) struct Run {
    pub(crate) id: String,
    pub(crate) skill_id: String,
    pub(crate) status: &'static str,
    pub(crate) output: Option<Value>,
    pub(crate) error: Option<String>,
    pub(crate) duration_ms: i64,
}

/// Legacy `skillExecutor.execute` past its enabled check: the run is
/// recorded in `redrouter_skill_executions`; a handler that is not a ported
/// builtin is the legacy `Handler not found` error (recorded, then thrown).
pub(crate) async fn record_run(
    pool: &Database,
    skill: &Skill,
    (api_key_id, session_id): (&str, &str),
    caller: Option<crate::skill_builtins::Caller<'_>>,
    input: &Value,
) -> Result<Run, String> {
    let started = std::time::Instant::now();
    let (Ok(id), Ok(created_at)) = (random_uuid_v4(), now_iso()) else {
        return Err("Skill execution failed".to_owned());
    };
    let recorded = UsageQuery::dashboard("INSERT INTO redrouter_skill_executions (id, skill_id, api_key_id, session_id, input, status, created_at) VALUES ($1, $2, $3, $4, $5, 'running', $6)")
        .bind(&id)
        .bind(&skill.id)
        .bind(api_key_id)
        .bind((!session_id.is_empty()).then_some(session_id))
        .bind(input.to_string())
        .bind(&created_at)
        .execute(&mut UsageSession::read(pool).await?)
        .await;
    if recorded.is_err() {
        return Err("Skill execution failed".to_owned());
    }
    let Some(run) = run_builtin(&skill.handler, api_key_id, caller, input).await else {
        let error = safe_error(&format!("Handler not found: {}", skill.handler));
        let duration = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let _ = UsageQuery::dashboard("UPDATE redrouter_skill_executions SET status = 'error', error_message = $1, duration_ms = $2 WHERE id = $3")
            .bind(&error)
            .bind(duration)
            .bind(&id)
            .execute(&mut UsageSession::read(pool).await?)
            .await;
        return Err(error);
    };
    let duration = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    UsageQuery::dashboard("UPDATE redrouter_skill_executions SET output = $1, status = $2, error_message = $3, duration_ms = $4 WHERE id = $5")
        .bind(run.output.as_ref().map(Value::to_string))
        .bind(run.status)
        .bind(run.error.as_deref())
        .bind(duration)
        .bind(&id)
        .execute(&mut UsageSession::read(pool).await?)
        .await.map_err(|_| "Skill execution failed".to_owned())?;
    Ok(Run {
        id,
        skill_id: skill.id.clone(),
        status: run.status,
        output: run.output,
        error: run.error,
        duration_ms: duration,
    })
}

/// Legacy `setEnabledById`: switches the owner's skill only (mode `on` or
/// `off`, enabled in step); `false` when the owner has no skill with the id.
pub(crate) async fn set_owned_enabled(
    pool: &Database,
    id: &str,
    api_key_id: &str,
    enabled: bool,
) -> Result<bool, &'static str> {
    UsageQuery::dashboard("UPDATE redrouter_skills SET enabled = $1, mode = $2, updated_at = $3 WHERE id = $4 AND api_key_id = $5")
        .bind(i64::from(enabled))
        .bind(if enabled { "on" } else { "off" })
        .bind(now_iso()?)
        .bind(id)
        .bind(api_key_id)
        .execute(&mut UsageSession::read(pool).await?)
        .await
        .map(|result| result > 0)
        .map_err(|_| "cannot write skill")
}

/// Legacy `listExecutions(apiKeyId, limit)` of the MCP tool: newest first.
pub(crate) async fn recent_executions(
    pool: &Database,
    api_key_id: Option<&str>,
    limit: i64,
) -> Result<Vec<Execution>, &'static str> {
    list_executions(pool, api_key_id, limit, 0)
        .await
        .map(|(executions, _)| executions)
}

impl ControlPlane {
    /// The skills a client key sees when skills are on (legacy
    /// `memorySettings.skillsEnabled` and `skillRegistry.list(apiKeyId)`);
    /// `None` when skills are off or the store is unavailable.
    pub(crate) async fn offered_skills(&self, api_key_id: &str) -> Option<Vec<Skill>> {
        if !self.skills_settings().await.enabled {
            return None;
        }
        let pool = self.skill_pool().await.ok()?;
        let skills = list_all(pool).await.ok()?;
        Some(
            crate::skill_injection::scoped(&skills, api_key_id)
                .into_iter()
                .cloned()
                .collect(),
        )
    }

    /// Runs one server-side tool call: a memory tool or a skill the key
    /// sees; the answer is the projected result, else its error.
    async fn run_server_tool(
        &self,
        tool: &ServerTool<'_>,
        input: &Value,
        (api_key_id, session_id): (&str, &str),
        identity: Option<&crate::policy::ClientIdentity>,
        state: Option<&ProxyState>,
    ) -> Value {
        match tool {
            ServerTool::Memory(name) => {
                let result = match self.memory_database() {
                    Ok(pool) => {
                        let settings = self.memory_settings().await;
                        let context = crate::memory_tools::Context {
                            state,
                            pool,
                            settings: &settings,
                            api_key_id,
                            session_id,
                        };
                        crate::memory_tools::run(name, input, &context).await
                    }
                    Err(error) => Err(error.to_owned()),
                };
                match result {
                    Ok(value) => crate::skill_builtins::project_for_boundary(&value),
                    Err(error) => serde_json::json!({ "error": safe_error(&error) }),
                }
            }
            ServerTool::Skill(skill, identifier) => match self.skill_pool().await {
                Ok(pool) => {
                    let caller = identity.map(|identity| (self, identity));
                    execute(
                        pool,
                        skill,
                        identifier,
                        (api_key_id, session_id),
                        caller,
                        input,
                    )
                    .await
                }
                Err(_) => serde_json::json!({ "error": "Skill execution failed" }),
            },
        }
    }

    /// Legacy `handleToolCallExecution`: the answer's calls of the memory
    /// tools (with memory on) and of the skills the key sees (with skills
    /// on) run server-side and their results join the answer; other tool
    /// calls are left to the client. `true` when the answer changed.
    pub(crate) async fn run_skill_calls(
        &self,
        answer: &mut Value,
        provider: crate::skill_injection::ToolProvider,
        (api_key_id, session_id): (&str, &str),
        memory_tools: bool,
        identity: Option<&crate::policy::ClientIdentity>,
        state: Option<&ProxyState>,
    ) -> bool {
        let skills = self.offered_skills(api_key_id).await.unwrap_or_default();
        let visible: Vec<&Skill> = skills.iter().collect();
        let calls: Vec<(crate::skill_injection::ToolCall, ServerTool<'_>)> =
            crate::skill_injection::tool_calls(answer, provider)
                .into_iter()
                .filter(|call| !call.name.is_empty())
                .filter_map(|call| {
                    if let Some(tool) =
                        crate::memory_tools::tool_for(&call.name).filter(|_| memory_tools)
                    {
                        return Some((call, ServerTool::Memory(tool)));
                    }
                    let identifier = crate::skill_injection::called_skill(&call.name);
                    let skill = find_skill(&visible, &identifier)?;
                    Some((call, ServerTool::Skill(skill, identifier)))
                })
                .collect();
        if calls.is_empty() {
            return false;
        }
        let mut results = Vec::with_capacity(calls.len());
        for (call, tool) in &calls {
            results.push(
                self.run_server_tool(
                    tool,
                    &call.arguments,
                    (api_key_id, session_id),
                    identity,
                    state,
                )
                .await,
            );
        }
        let calls: Vec<crate::skill_injection::ToolCall> =
            calls.into_iter().map(|(call, _)| call).collect();
        crate::skill_injection::apply_results(answer, provider, &calls, &results);
        true
    }
}

/// The legacy fence lease of one server-owned call.
const FENCE_LEASE_MS: u64 = 120_000;

/// Legacy `skillExecutor.executeClaimed`: the skill runs without a history
/// row (the fence keeps it); a failed run is an error.
async fn run_claimed(
    skill: &Skill,
    identifier: &str,
    api_key_id: &str,
    caller: Option<crate::skill_builtins::Caller<'_>>,
    input: &Value,
) -> Result<Value, String> {
    if !skill.enabled {
        return Err(format!("Skill is disabled: {identifier}"));
    }
    let Some(run) = run_builtin(&skill.handler, api_key_id, caller, input).await else {
        return Err(format!("Handler not found: {}", skill.handler));
    };
    if run.status != "success" {
        return Err(format!(
            "Skill execution failed: {}",
            run.error.as_deref().unwrap_or("unknown error")
        ));
    }
    Ok(run.output.unwrap_or(Value::Null))
}

/// What the server-owned tool loop may run for one request (legacy
/// `ExecutionContext`).
pub(crate) struct LoopTools {
    pub(crate) api_key_id: String,
    pub(crate) session_id: String,
    pub(crate) request_identity: String,
    /// The calling client key (the web builtins' accounts and usage).
    pub(crate) identity: Option<crate::policy::ClientIdentity>,
    /// The memory tools are on (memory on).
    pub(crate) memory_tools: bool,
    /// The skills the key sees, when skill execution is on.
    pub(crate) skills: Vec<Skill>,
}

impl ControlPlane {
    /// Runs one server-owned call's handler: its projected result or the
    /// error it throws.
    async fn run_loop_call(
        &self,
        state: &ProxyState,
        tools: &LoopTools,
        call: &crate::tool_loop::ToolCall,
    ) -> Result<Value, String> {
        if let Some(tool) = crate::memory_tools::tool_for(&call.name).filter(|_| tools.memory_tools)
        {
            let pool = self.memory_database()?;
            let settings = self.memory_settings().await;
            let context = crate::memory_tools::Context {
                state: Some(state),
                pool,
                settings: &settings,
                api_key_id: &tools.api_key_id,
                session_id: &tools.session_id,
            };
            let value = crate::memory_tools::run(tool, &call.arguments, &context).await?;
            return Ok(crate::skill_builtins::project_for_boundary(&value));
        }
        let visible: Vec<&Skill> = tools.skills.iter().collect();
        let identifier = crate::skill_injection::called_skill(&call.name);
        let Some(skill) = find_skill(&visible, &identifier) else {
            return Err(format!("No handler for tool: {}", call.name));
        };
        let caller = tools.identity.as_ref().map(|identity| (self, identity));
        let value = run_claimed(
            skill,
            &identifier,
            &tools.api_key_id,
            caller,
            &call.arguments,
        )
        .await?;
        Ok(crate::skill_builtins::project_for_boundary(&value))
    }

    /// Legacy `executeServerOwned` with the execution fence: each call runs
    /// once per request identity; a retry replays its result.
    pub(crate) async fn run_loop_calls(
        &self,
        state: &ProxyState,
        tools: &LoopTools,
        calls: &[crate::tool_loop::ToolCall],
    ) -> Result<Vec<crate::tool_loop::Executed>, crate::tool_loop::ExecutionError> {
        use crate::tool_fence::{Claim, Finished};
        use crate::tool_loop::{Executed, ExecutionError};
        // The execution fence has its own SQL-only tables. A backend
        // without a fence must not run a tool without replay protection.
        let pool = self.0.database.sql_pool().ok_or(ExecutionError::Unknown)?;
        let replay = |call: &crate::tool_loop::ToolCall, finished: Finished| {
            if finished.success {
                Ok(Executed {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    result: crate::skill_builtins::project_for_boundary(&finished.output),
                    replayed: true,
                })
            } else {
                Err(ExecutionError::Failed(finished.error))
            }
        };
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            let digest = crate::tool_loop::canonical_sha256(&call.arguments);
            let fence = crate::tool_fence::Call {
                api_key_id: &tools.api_key_id,
                request_identity: &tools.request_identity,
                tool_call_id: &call.id,
                tool_name: &call.name,
                input_digest: &digest,
            };
            let claim = crate::tool_fence::claim(pool, &fence, FENCE_LEASE_MS)
                .await
                .map_err(|_| ExecutionError::Unknown)?;
            match claim {
                Claim::Claimed(id) => {
                    let started = std::time::Instant::now();
                    let result = self.run_loop_call(state, tools, call).await;
                    let duration = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let _ = crate::tool_fence::finalize(
                        pool,
                        &id,
                        result.as_ref().map_err(String::as_str),
                        duration,
                    )
                    .await;
                    match result {
                        Ok(value) => results.push(Executed {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            result: value,
                            replayed: false,
                        }),
                        Err(error) => return Err(ExecutionError::Failed(Some(safe_error(&error)))),
                    }
                }
                Claim::Replay(finished) => results.push(replay(call, finished)?),
                Claim::InProgress(id) => match crate::tool_fence::wait(pool, &id).await {
                    Ok(Some(finished)) => results.push(replay(call, finished)?),
                    Ok(None) => return Err(ExecutionError::InProgress),
                    Err(_) => return Err(ExecutionError::Unknown),
                },
                Claim::Unknown => return Err(ExecutionError::Unknown),
                Claim::IdentityConflict => return Err(ExecutionError::IdentityConflict),
            }
        }
        Ok(results)
    }
}

/// What a server-side tool call runs: a memory tool, or a skill with the
/// identifier the call named.
enum ServerTool<'a> {
    Memory(&'static str),
    Skill(&'a Skill, String),
}

fn storage_error(error: &'static str) -> Response {
    let message = if error == "skill storage unavailable" {
        "Skills require the SQLite store"
    } else {
        "Skill storage unavailable"
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({"error": {"message": message}})),
    )
        .into_response()
}

/// The legacy `validateBody` failure.
fn invalid_request(field: &str, message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({
            "message": "Invalid request",
            "details": [{"field": field, "message": message}],
        })),
    )
        .into_response()
}

fn invalid_json() -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({"error": {"message": "Invalid JSON body", "details": []}})),
    )
        .into_response()
}

fn plain_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({"error": message}))).into_response()
}

macro_rules! skills_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = &$state.control_plane else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        if control.authorized_admin_actor(&$headers).await.is_none() {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        }
        let pool = match control.skill_pool().await {
            Ok(pool) => pool,
            Err(error) => return storage_error(error),
        };
        (control, pool)
    }};
}

/// Legacy `z.coerce.number().int().min(1).max(max)` with a default.
fn coerce_int(raw: Option<&str>, default: i64, max: i64) -> Option<i64> {
    let Some(raw) = raw else {
        return Some(default);
    };
    let trimmed = raw.trim();
    let value: f64 = if trimmed.is_empty() {
        0.0
    } else {
        trimmed.parse().ok()?
    };
    (value.fract() == 0.0 && (1.0..=max as f64).contains(&value)).then_some(value as i64)
}

/// Legacy `parsePaginationParams`: `(page, limit)`.
fn pagination(page: Option<&str>, limit: Option<&str>) -> Result<(i64, i64), FieldError> {
    let page = coerce_int(page, 1, i64::from(u32::MAX)).ok_or(("page", "Invalid pagination"))?;
    let limit = coerce_int(limit, 50, 200).ok_or(("limit", "Invalid pagination"))?;
    Ok((page, limit))
}

fn total_pages(total: usize, limit: i64) -> u64 {
    (total as u64).div_ceil(limit.max(1) as u64)
}

#[derive(Default, Deserialize)]
pub struct ListQuery {
    pub q: Option<String>,
    pub mode: Option<String>,
    pub source: Option<String>,
    pub page: Option<String>,
    pub limit: Option<String>,
}

/// Legacy `GET /api/skills` filters over the registry.
fn filter_skills(
    skills: Vec<Skill>,
    query: &str,
    mode: Option<&str>,
    source: Option<&str>,
) -> Vec<Skill> {
    let query = query.trim();
    skills
        .into_iter()
        .filter(|skill| {
            query.is_empty()
                || crate::skills::matches_search(&skill.name, query)
                || crate::skills::matches_search(&skill.description, query)
                || crate::skills::matches_search(&skill.tags.join(" "), query)
        })
        .filter(|skill| {
            mode.filter(|mode| crate::skills::MODES.contains(mode))
                .is_none_or(|mode| skill.mode == mode)
        })
        .filter(|skill| {
            source
                .filter(|source| matches!(*source, "skillsmp" | "skillssh" | "local"))
                .is_none_or(|source| skill.source_provider.unwrap_or("local") == source)
        })
        .collect()
}

/// `GET /api/skills`.
pub async fn list_skills(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Response {
    let (control, pool) = skills_admin!(state, headers);
    let (page, limit) = match pagination(query.page.as_deref(), query.limit.as_deref()) {
        Ok(paging) => paging,
        Err((field, message)) => return invalid_request(field, message),
    };
    let skills = match list_all(pool).await {
        Ok(skills) => skills,
        Err(error) => return storage_error(error),
    };
    let skills = filter_skills(
        skills,
        query.q.as_deref().unwrap_or_default(),
        query.mode.as_deref(),
        query.source.as_deref(),
    );
    let total = skills.len();
    let start = usize::try_from((page - 1).saturating_mul(limit)).unwrap_or(usize::MAX);
    let data: Vec<Value> = skills
        .iter()
        .skip(start)
        .take(limit as usize)
        .map(Skill::view)
        .collect();
    let provider = control.skills_settings().await.provider;
    Json(serde_json::json!({
        "data": data,
        "skills": data,
        "total": total,
        "page": page,
        "limit": limit,
        "totalPages": total_pages(total, limit),
        "provider": provider.as_str(),
        "popularDefaults": provider.popular_defaults(),
    }))
    .into_response()
}

/// Legacy `updateSkillSchema` applied like the route: `enabled` alone sets
/// the mode to `on` or `off`, `mode` sets `enabled` to `mode != off`.
fn update_mode(body: &Value) -> Result<(Option<bool>, Option<&str>), FieldError> {
    let Some(body) = body.as_object() else {
        return Err(("", "Expected object"));
    };
    let enabled = match body.get("enabled") {
        None => None,
        Some(Value::Bool(enabled)) => Some(*enabled),
        Some(_) => return Err(("enabled", "Expected boolean")),
    };
    let mode = match body.get("mode") {
        None => None,
        Some(Value::String(mode)) if crate::skills::MODES.contains(&mode.as_str()) => {
            Some(mode.as_str())
        }
        Some(_) => return Err(("mode", "Invalid enum value")),
    };
    Ok((enabled, mode))
}

/// `PUT /api/skills/{id}`.
pub async fn update_skill(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (_, pool) = skills_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return invalid_json();
    };
    let (enabled, mode) = match update_mode(&body) {
        Ok(update) => update,
        Err((field, message)) => return invalid_request(field, message),
    };
    let stored = match (enabled, mode) {
        (_, Some(mode)) => mode,
        (Some(true), None) => "on",
        (Some(false), None) => "off",
        (None, None) => {
            return plain_error(StatusCode::BAD_REQUEST, "No update payload provided");
        }
    };
    // The legacy route answers success whether or not the id exists.
    if let Err(error) = set_mode(pool, &id, stored).await {
        return storage_error(error);
    }
    let mut answer = Map::new();
    answer.insert("success".to_owned(), Value::Bool(true));
    if let Some(enabled) = enabled {
        answer.insert("enabled".to_owned(), Value::Bool(enabled));
    }
    if let Some(mode) = mode {
        answer.insert("mode".to_owned(), Value::from(mode));
    }
    Json(Value::Object(answer)).into_response()
}

/// `DELETE /api/skills/{id}`.
pub async fn delete_skill(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (_, pool) = skills_admin!(state, headers);
    match delete(pool, &id).await {
        Ok(true) => Json(serde_json::json!({"success": true})).into_response(),
        Ok(false) => plain_error(StatusCode::NOT_FOUND, "Skill not found"),
        Err(error) => storage_error(error),
    }
}

/// A failed field and its message.
type FieldError = (&'static str, &'static str);

/// A string field of at least `min` and at most `max` UTF-16 units.
fn text_field(
    body: &Map<String, Value>,
    field: &'static str,
    min: usize,
    max: usize,
) -> Result<Option<String>, FieldError> {
    match body.get(field) {
        None => Ok(None),
        Some(Value::String(text)) => {
            let length = crate::skills::js_len(text);
            if length < min {
                Err((field, "String must contain at least 1 character(s)"))
            } else if length > max {
                Err((field, "String is too long"))
            } else {
                Ok(Some(text.clone()))
            }
        }
        Some(_) => Err((field, "Expected string")),
    }
}

fn required(value: Option<String>, field: &'static str) -> Result<String, FieldError> {
    value.ok_or((field, "Required"))
}

/// A version field (semver, default `1.0.0`).
fn version_field(body: &Map<String, Value>) -> Result<String, FieldError> {
    let version = text_field(body, "version", 0, usize::MAX)?.unwrap_or_else(|| "1.0.0".into());
    if crate::skills::valid_version(&version) {
        Ok(version)
    } else {
        Err(("version", "Version must be semver (e.g. 1.0.0)"))
    }
}

/// Legacy `installManifestSchema` then `SkillCreateInputSchema`.
fn install_manifest(body: &Value) -> Result<NewSkill, FieldError> {
    let Some(body) = body.as_object() else {
        return Err(("", "Expected object"));
    };
    let name = required(text_field(body, "name", 1, 100)?, "name")?;
    let version = version_field(body)?;
    let description = required(text_field(body, "description", 0, 500)?, "description")?;
    let Some(Value::Object(schema)) = body.get("schema") else {
        return Err(("schema", "Expected object"));
    };
    let mut normalized = Map::new();
    for part in ["input", "output"] {
        match schema.get(part) {
            None => {
                normalized.insert(part.to_owned(), Value::Object(Map::new()));
            }
            Some(Value::Object(record)) => {
                normalized.insert(part.to_owned(), Value::Object(record.clone()));
            }
            Some(_) => {
                return Err((
                    if part == "input" {
                        "schema.input"
                    } else {
                        "schema.output"
                    },
                    "Expected object",
                ))
            }
        }
    }
    let handler = required(text_field(body, "handlerCode", 1, 50_000)?, "handlerCode")?;
    let api_key_id =
        text_field(body, "apiKeyId", 1, usize::MAX)?.unwrap_or_else(|| SYSTEM_OWNER.to_owned());
    Ok(NewSkill {
        api_key_id,
        name,
        version,
        description,
        schema: Value::Object(normalized),
        handler,
        mode: "on",
        source_provider: None,
        tags: Vec::new(),
        install_count: 0,
    })
}

/// `POST /api/skills/install`.
pub async fn install_skill(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (_, pool) = skills_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return invalid_json();
    };
    let input = match install_manifest(&body) {
        Ok(input) => input,
        Err((field, message)) => return invalid_request(field, message),
    };
    match register(pool, input).await {
        Ok(skill) => Json(serde_json::json!({"success": true, "id": skill.id})).into_response(),
        Err(error) => storage_error(error),
    }
}

/// Legacy `marketplaceInstallSchema` then `SkillCreateInputSchema`.
fn marketplace_manifest(body: &Value) -> Result<NewSkill, FieldError> {
    let Some(body) = body.as_object() else {
        return Err(("", "Expected object"));
    };
    let name = required(text_field(body, "name", 1, 64)?, "name")?;
    let description = required(text_field(body, "description", 1, 1024)?, "description")?;
    let content = required(
        text_field(body, "skillMdContent", 1, usize::MAX)?,
        "skillMdContent",
    )?;
    text_field(body, "sourceUrl", 0, usize::MAX)?;
    let version = version_field(body)?;
    if crate::skills::js_len(&description) > 500 {
        return Err(("description", "String is too long"));
    }
    Ok(NewSkill {
        api_key_id: SYSTEM_OWNER.to_owned(),
        name,
        version,
        description,
        schema: serde_json::json!({"input": {"content": "string"}, "output": {"result": "string"}}),
        handler: format!("// Installed from SkillsMP\n// SKILL.md content:\n{content}"),
        mode: "auto",
        source_provider: Some("skillsmp"),
        tags: vec!["popular".to_owned(), "marketplace".to_owned()],
        install_count: 1,
    })
}

/// `POST /api/skills/marketplace/install`.
pub async fn install_marketplace_skill(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, pool) = skills_admin!(state, headers);
    if control.skills_settings().await.provider != crate::skills::Provider::Skillsmp {
        return plain_error(
            StatusCode::CONFLICT,
            "Active skills provider is not SkillsMP. Switch provider in Settings → Memory & Skills.",
        );
    }
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return invalid_json();
    };
    let input = match marketplace_manifest(&body) {
        Ok(input) => input,
        Err((field, message)) => return invalid_request(field, message),
    };
    match register(pool, input).await {
        Ok(skill) => Json(serde_json::json!({"success": true, "id": skill.id})).into_response(),
        Err(error) => storage_error(error),
    }
}

#[derive(Default, Deserialize)]
pub struct ExecutionQuery {
    #[serde(rename = "apiKeyId")]
    pub api_key_id: Option<String>,
    pub page: Option<String>,
    pub limit: Option<String>,
}

/// `GET /api/skills/executions`.
pub async fn list_skill_executions(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<ExecutionQuery>,
) -> Response {
    let (_, pool) = skills_admin!(state, headers);
    let (page, limit) = match pagination(query.page.as_deref(), query.limit.as_deref()) {
        Ok(paging) => paging,
        Err((field, message)) => return invalid_request(field, message),
    };
    let key = query.api_key_id.as_deref().filter(|key| !key.is_empty());
    let offset = (page - 1).saturating_mul(limit);
    match list_executions(pool, key, limit, offset).await {
        Ok((executions, total)) => {
            let data: Vec<Value> = executions.iter().map(Execution::view).collect();
            Json(serde_json::json!({
                "data": data,
                "total": total,
                "page": page,
                "limit": limit,
                "totalPages": total_pages(usize::try_from(total).unwrap_or(0), limit),
            }))
            .into_response()
        }
        Err(error) => storage_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn skill(name: &str, mode: &'static str, source: Option<&'static str>) -> Skill {
        Skill {
            id: name.to_owned(),
            api_key_id: SYSTEM_OWNER.to_owned(),
            name: name.to_owned(),
            version: "1.0.0".to_owned(),
            description: format!("{name} helper"),
            schema: json!({"input": {}, "output": {}}),
            handler: "file_read".to_owned(),
            enabled: mode != "off",
            mode,
            source_provider: source,
            tags: vec!["devops".to_owned()],
            install_count: 0,
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
        }
    }

    #[test]
    fn listing_filters_by_text_mode_and_source() {
        let skills = vec![
            skill("git", "on", Some("skillssh")),
            skill("terminal", "auto", None),
            skill("postgres", "off", Some("local")),
        ];
        let names = |found: Vec<Skill>| found.into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(
            names(filter_skills(skills.clone(), "TERM", None, None)),
            ["terminal"]
        );
        assert_eq!(
            names(filter_skills(skills.clone(), "devops", None, None)).len(),
            3
        );
        assert_eq!(
            names(filter_skills(skills.clone(), "", Some("off"), None)),
            ["postgres"]
        );
        assert_eq!(
            names(filter_skills(skills.clone(), "", None, Some("local"))),
            ["terminal", "postgres"]
        );
        // Unknown filters are ignored, like the legacy route.
        assert_eq!(
            names(filter_skills(skills, "", Some("maybe"), Some("github"))).len(),
            3
        );
    }

    #[test]
    fn the_view_omits_an_absent_source_and_parses_tags() {
        let view = skill("git", "on", None).view();
        assert!(view.get("sourceProvider").is_none());
        assert_eq!(view["apiKeyId"], "system");
        assert_eq!(parse_tags(Some(r#"["a", 1, "b"]"#)), ["a", "b"]);
        assert!(parse_tags(Some("not json")).is_empty());
    }

    #[test]
    fn manifests_follow_the_legacy_schemas() {
        let manifest = install_manifest(&json!({
            "name": "lint",
            "description": "Lints code",
            "schema": {"input": {"path": {"type": "string"}}},
            "handlerCode": "file_read",
        }))
        .unwrap();
        assert_eq!(manifest.version, "1.0.0");
        assert_eq!(manifest.api_key_id, "system");
        assert_eq!(manifest.mode, "on");
        assert_eq!(
            manifest.schema,
            json!({"input": {"path": {"type": "string"}}, "output": {}})
        );
        assert_eq!(
            install_manifest(&json!({"name": "x", "description": "", "schema": {}, "handlerCode": "h", "version": "1"}))
                .err()
                .map(|(field, _)| field),
            Some("version")
        );
        assert_eq!(
            install_manifest(&json!({"name": "x", "schema": {}, "handlerCode": "h"}))
                .err()
                .map(|(field, _)| field),
            Some("description")
        );
        let market = marketplace_manifest(&json!({
            "name": "docs",
            "description": "Docs helper",
            "skillMdContent": "# Docs",
        }))
        .unwrap();
        assert_eq!(market.mode, "auto");
        assert_eq!(market.install_count, 1);
        assert_eq!(market.source_provider, Some("skillsmp"));
        assert_eq!(
            market.handler,
            "// Installed from SkillsMP\n// SKILL.md content:\n# Docs"
        );
    }

    #[test]
    fn updates_keep_mode_and_enabled_in_step() {
        assert_eq!(
            update_mode(&json!({"enabled": false})).ok(),
            Some((Some(false), None))
        );
        assert_eq!(
            update_mode(&json!({"mode": "auto", "enabled": false})).ok(),
            Some((Some(false), Some("auto")))
        );
        assert!(update_mode(&json!({"mode": "sometimes"})).is_err());
        assert!(update_mode(&json!([])).is_err());
    }
}
