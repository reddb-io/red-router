//! The memory store (legacy `src/lib/memory/store.ts` over the `memories`
//! table) and its management routes (legacy `src/app/api/memory/route.ts`,
//! `.../memory/[id]/route.ts` and `src/app/api/settings/memory/route.ts`),
//! on SQLite, PostgreSQL and remote RedDB.
//!
//! A memory belongs to a client key (`api_key_id`, the legacy key id the key
//! importer keeps). Writing a memory with the key's existing `key` updates
//! the newest such row (legacy `createMemory` upsert), merging its metadata.
//! Timestamps stay ISO 8601 text like the legacy rows. SQLite additionally
//! maintains a full-text index (`redrouter_memory_fts`, FTS5 over content and key).
//! Memories older than the legacy `memoryEntries` retention (180 days) are
//! deleted by the legacy cleanup schedule.
//!
//! Routes, under `/api` and `/api/admin`, instance admins only:
//! `GET|POST /memory`, `GET|PUT|DELETE /memory/{id}`, `GET|PUT
//! /settings/memory`. Deliberate differences: `page` pages the list (the
//! legacy route ignored it unless `offset` was given), `POST` answers the
//! new memory's id in `id` and the memory in `memory` (the legacy put the
//! whole memory in `id`), an upsert with an expiry stores it (the legacy
//! update could not bind a date) and the hit-rate counters of the legacy
//! in-process cache are always zero.
use super::*;
use crate::storage::Database;
use crate::usage_store::UsageRow;
use serde_json::{Map, Value};
use sqlx::AnyPool;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_memories (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, api_key_id TEXT NOT NULL, session_id TEXT, type TEXT NOT NULL, key TEXT, content TEXT NOT NULL, metadata TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, expires_at TEXT, access_count BIGINT NOT NULL DEFAULT 0, last_accessed_at TEXT)";
pub(crate) const CREATE_PORTABLE: &str = "CREATE TABLE IF NOT EXISTS redrouter_memories (id TEXT PRIMARY KEY, api_key_id TEXT NOT NULL, session_id TEXT, type TEXT NOT NULL, key TEXT, content TEXT NOT NULL, metadata TEXT, category TEXT, content_tokens BIGINT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, expires_at TEXT, access_count BIGINT NOT NULL DEFAULT 0, last_accessed_at TEXT)";
pub(crate) const CREATE_KEY_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_memories_key ON redrouter_memories (api_key_id, key)";
pub(crate) const CREATE_CREATED_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_memories_created ON redrouter_memories (api_key_id, created_at)";
/// External-content FTS5 index keyed by the stable `seq` rowid alias.
pub(crate) const CREATE_FTS: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS redrouter_memory_fts USING fts5(content, key, content='redrouter_memories', content_rowid='seq')";
pub(crate) const CREATE_FTS_INSERT: &str = "CREATE TRIGGER IF NOT EXISTS redrouter_memory_fts_ai AFTER INSERT ON redrouter_memories BEGIN INSERT INTO redrouter_memory_fts(rowid, content, key) VALUES (new.seq, new.content, new.key); END";
pub(crate) const CREATE_FTS_DELETE: &str = "CREATE TRIGGER IF NOT EXISTS redrouter_memory_fts_ad AFTER DELETE ON redrouter_memories BEGIN INSERT INTO redrouter_memory_fts(redrouter_memory_fts, rowid, content, key) VALUES ('delete', old.seq, old.content, old.key); END";
/// Legacy migration 178: only a content or key change reindexes (an access
/// bump does not).
pub(crate) const CREATE_FTS_UPDATE: &str = "CREATE TRIGGER IF NOT EXISTS redrouter_memory_fts_au AFTER UPDATE ON redrouter_memories WHEN old.content IS NOT new.content OR old.key IS NOT new.key BEGIN INSERT INTO redrouter_memory_fts(redrouter_memory_fts, rowid, content, key) VALUES ('delete', old.seq, old.content, old.key); INSERT INTO redrouter_memory_fts(rowid, content, key) VALUES (new.seq, new.content, new.key); END";

const SELECT: &str = "SELECT id, api_key_id, session_id, type, key, content, metadata, created_at, updated_at, expires_at, access_count, last_accessed_at FROM redrouter_memories";

/// One stored memory, its text columns as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Memory {
    pub(crate) id: String,
    pub(crate) api_key_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) memory_type: String,
    pub(crate) key: Option<String>,
    pub(crate) content: String,
    pub(crate) metadata: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) expires_at: Option<String>,
    pub(crate) access_count: i64,
    pub(crate) last_accessed_at: Option<String>,
}

/// Legacy `parseJSON`: an object (or array) when the text parses to one.
pub(crate) fn parse_metadata(raw: Option<&str>) -> Value {
    match raw.and_then(|text| serde_json::from_str::<Value>(text).ok()) {
        Some(value @ (Value::Object(_) | Value::Array(_))) => value,
        _ => Value::Object(Map::new()),
    }
}

/// JavaScript `new Date(text).getTime()` for the forms the store writes and
/// SQLite `datetime()` produces (no offset reads as UTC); `None` when invalid.
pub(crate) fn js_date_ms(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.len() == 10 {
        return chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
            .ok()?
            .and_hms_opt(0, 0, 0)
            .map(|at| at.and_utc().timestamp_millis());
    }
    let normalized = trimmed.replacen(' ', "T", 1);
    match chrono::DateTime::parse_from_rfc3339(&normalized) {
        Ok(at) => Some(at.timestamp_millis()),
        Err(_) => chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M"))
            .ok()
            .map(|at| at.and_utc().timestamp_millis()),
    }
}

/// JavaScript `Date.prototype.toISOString`.
pub(crate) fn iso(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|at| at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

fn now_iso() -> Result<String, &'static str> {
    iso(now_ms()).ok_or("cannot read the clock")
}

/// A stored timestamp as the legacy JSON shows it (an invalid one is null).
fn date_view(text: Option<&str>) -> Value {
    text.and_then(js_date_ms)
        .and_then(iso)
        .map_or(Value::Null, Value::String)
}

impl Memory {
    /// The legacy `Memory` JSON.
    pub(crate) fn view(&self) -> Value {
        serde_json::json!({
            "id": self.id,
            "apiKeyId": self.api_key_id,
            "sessionId": self.session_id.clone().unwrap_or_default(),
            "type": self.memory_type,
            "key": self.key.clone().unwrap_or_default(),
            "content": self.content,
            "metadata": parse_metadata(self.metadata.as_deref()),
            "createdAt": date_view(Some(self.created_at.as_str())),
            "updatedAt": date_view(Some(self.updated_at.as_str())),
            "expiresAt": date_view(self.expires_at.as_deref()),
            "accessCount": self.access_count,
            "lastAccessedAt": date_view(self.last_accessed_at.as_deref()),
        })
    }
}

/// The SQLite FTS and vector callers still pass their SQL pool. Admin
/// routes use the same CRUD implementation on the configured database.
pub(crate) trait MemoryStore: Sync {
    fn memory_session(
        &self,
    ) -> impl std::future::Future<Output = Result<UsageSession, &'static str>> + Send;
    fn sqlite_pool(&self) -> Option<&AnyPool>;
}

impl MemoryStore for Database {
    async fn memory_session(&self) -> Result<UsageSession, &'static str> {
        UsageSession::read(self).await
    }

    fn sqlite_pool(&self) -> Option<&AnyPool> {
        self.sql_pool().and_then(MemoryStore::sqlite_pool)
    }
}

impl MemoryStore for AnyPool {
    async fn memory_session(&self) -> Result<UsageSession, &'static str> {
        UsageSession::read(&Database::Sql(self.clone())).await
    }

    fn sqlite_pool(&self) -> Option<&AnyPool> {
        (self.connect_options().database_url.scheme() == "sqlite").then_some(self)
    }
}

// Keep portable predicates and token accounting independent of SQLite's
// json_extract and LENGTH semantics. Write both projections with the row.
fn category(metadata: Option<&str>) -> Option<String> {
    parse_metadata(metadata)
        .get("category")?
        .as_str()
        .map(str::to_owned)
}

fn content_tokens(content: &str) -> i64 {
    content.chars().count().div_ceil(4) as i64
}

fn read_row(row: &UsageRow) -> Result<Memory, &'static str> {
    let invalid = |_| "cannot read memory";
    Ok(Memory {
        id: row.get("id").map_err(invalid)?,
        api_key_id: row.get("api_key_id").map_err(invalid)?,
        session_id: row.get("session_id").map_err(invalid)?,
        memory_type: row.get("type").map_err(invalid)?,
        key: row.get("key").map_err(invalid)?,
        content: row.get("content").map_err(invalid)?,
        metadata: row.get("metadata").map_err(invalid)?,
        created_at: row.get("created_at").map_err(invalid)?,
        updated_at: row.get("updated_at").map_err(invalid)?,
        expires_at: row.get("expires_at").map_err(invalid)?,
        access_count: row.get("access_count").map_err(invalid)?,
        last_accessed_at: row.get("last_accessed_at").map_err(invalid)?,
    })
}

/// A memory to write (legacy `createMemory` input).
#[derive(Clone, Debug)]
pub(crate) struct NewMemory {
    pub(crate) api_key_id: String,
    pub(crate) session_id: String,
    pub(crate) memory_type: String,
    pub(crate) key: String,
    pub(crate) content: String,
    pub(crate) metadata: Map<String, Value>,
    pub(crate) expires_at: Option<String>,
}

/// Legacy `createMemory`: update the key's newest memory with the same
/// `key`, else insert a new one.
pub(crate) async fn create(
    pool: &impl MemoryStore,
    input: NewMemory,
) -> Result<Memory, &'static str> {
    let now = now_iso()?;
    let existing = if input.key.is_empty() {
        None
    } else {
        UsageQuery::dashboard(format!(
            "{SELECT} WHERE api_key_id = $1 AND key = $2 ORDER BY created_at DESC LIMIT 1"
        ))
        .bind(&input.api_key_id)
        .bind(&input.key)
        .fetch_optional(&mut pool.memory_session().await?)
        .await
        .map_err(|_| "cannot read memory")?
        .as_ref()
        .map(read_row)
        .transpose()?
    };
    if let Some(existing) = existing {
        let mut metadata = match parse_metadata(existing.metadata.as_deref()) {
            Value::Object(metadata) => metadata,
            _ => Map::new(),
        };
        metadata.extend(input.metadata);
        let metadata = Value::Object(metadata).to_string();
        let mut session = pool.memory_session().await?;
        let mut query = UsageQuery::dashboard("UPDATE redrouter_memories SET content = $1, metadata = $2, updated_at = $3, session_id = $4, type = $5, expires_at = $6")
            .bind(&input.content)
            .bind(&metadata)
            .bind(&now)
            .bind(&input.session_id)
            .bind(&input.memory_type)
            .bind(input.expires_at.as_deref());
        if session.dialect() != UsageDialect::Sqlite {
            query
                .push(", category = ")
                .push_bind(category(Some(&metadata)));
            query
                .push(", content_tokens = ")
                .push_bind(content_tokens(&input.content));
        }
        query.push(" WHERE id = ").push_bind(&existing.id);
        query
            .execute(&mut session)
            .await
            .map_err(|_| "cannot write memory")?;
        return Ok(Memory {
            session_id: Some(input.session_id),
            memory_type: input.memory_type,
            key: Some(input.key),
            content: input.content,
            metadata: Some(metadata),
            updated_at: now,
            expires_at: input.expires_at,
            ..existing
        });
    }
    let memory = Memory {
        id: random_uuid_v4()?,
        api_key_id: input.api_key_id,
        session_id: Some(input.session_id),
        memory_type: input.memory_type,
        key: Some(input.key),
        content: input.content,
        metadata: Some(Value::Object(input.metadata).to_string()),
        created_at: now.clone(),
        updated_at: now,
        expires_at: input.expires_at,
        access_count: 0,
        last_accessed_at: None,
    };
    insert(pool, &memory).await?;
    Ok(memory)
}

async fn insert(pool: &impl MemoryStore, memory: &Memory) -> Result<(), &'static str> {
    let mut session = pool.memory_session().await?;
    let portable = session.dialect() != UsageDialect::Sqlite;
    let mut query = UsageQuery::dashboard(if portable {
        "INSERT INTO redrouter_memories (id, api_key_id, session_id, type, key, content, metadata, created_at, updated_at, expires_at, access_count, last_accessed_at, category, content_tokens) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)"
    } else {
        "INSERT INTO redrouter_memories (id, api_key_id, session_id, type, key, content, metadata, created_at, updated_at, expires_at, access_count, last_accessed_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
    })
        .bind(&memory.id)
        .bind(&memory.api_key_id)
        .bind(memory.session_id.as_deref())
        .bind(&memory.memory_type)
        .bind(memory.key.as_deref())
        .bind(&memory.content)
        .bind(memory.metadata.as_deref())
        .bind(&memory.created_at)
        .bind(&memory.updated_at)
        .bind(memory.expires_at.as_deref())
        .bind(memory.access_count)
        .bind(memory.last_accessed_at.as_deref());
    if portable {
        query = query
            .bind(category(memory.metadata.as_deref()))
            .bind(content_tokens(&memory.content));
    }
    query
        .execute(&mut session)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write memory")
}

pub(crate) async fn get(pool: &impl MemoryStore, id: &str) -> Result<Option<Memory>, &'static str> {
    UsageQuery::dashboard(format!("{SELECT} WHERE id = $1"))
        .bind(id)
        .fetch_optional(&mut pool.memory_session().await?)
        .await
        .map_err(|_| "cannot read memory")?
        .as_ref()
        .map(read_row)
        .transpose()
}

/// Legacy `MemoryUpdatePutSchema`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemoryPatch {
    #[serde(rename = "type")]
    memory_type: Option<String>,
    key: Option<String>,
    content: Option<String>,
    metadata: Option<Map<String, Value>>,
}

impl MemoryPatch {
    fn invalid_field(&self) -> Option<&'static str> {
        if self
            .memory_type
            .as_deref()
            .is_some_and(|kind| !crate::memory::TYPES.contains(&kind))
        {
            return Some("type");
        }
        if self.key.as_deref().is_some_and(str::is_empty) {
            return Some("key");
        }
        if self.content.as_deref().is_some_and(str::is_empty) {
            return Some("content");
        }
        None
    }
}

/// Legacy `updateMemory`; `false` when no memory has the id.
pub(crate) async fn update(
    pool: &impl MemoryStore,
    id: &str,
    patch: MemoryPatch,
) -> Result<bool, &'static str> {
    let mut session = pool.memory_session().await?;
    let portable = session.dialect() != UsageDialect::Sqlite;
    let mut query =
        UsageQuery::dashboard("UPDATE redrouter_memories SET updated_at = $1").bind(now_iso()?);
    if let Some(kind) = patch.memory_type {
        query.push(", type = ").push_bind(kind);
    }
    if let Some(key) = patch.key {
        query.push(", key = ").push_bind(key);
    }
    if let Some(content) = patch.content {
        if portable {
            query
                .push(", content_tokens = ")
                .push_bind(content_tokens(&content));
        }
        query.push(", content = ").push_bind(content);
    }
    if let Some(metadata) = patch.metadata {
        let metadata = Value::Object(metadata).to_string();
        if portable {
            query
                .push(", category = ")
                .push_bind(category(Some(&metadata)));
        }
        query.push(", metadata = ").push_bind(metadata);
    }
    query.push(" WHERE id = ").push_bind(id);
    query
        .execute(&mut session)
        .await
        .map(|count| count > 0)
        .map_err(|_| "cannot write memory")
}

pub(crate) async fn delete(pool: &impl MemoryStore, id: &str) -> Result<bool, &'static str> {
    UsageQuery::dashboard("DELETE FROM redrouter_memories WHERE id = $1")
        .bind(id)
        .execute(&mut pool.memory_session().await?)
        .await
        .map(|count| count > 0)
        .map_err(|_| "cannot delete memory")
}

/// Legacy `listMemories` filters.
#[derive(Clone, Debug, Default)]
pub(crate) struct ListFilter {
    pub(crate) api_key_id: Option<String>,
    pub(crate) memory_type: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) category: Option<String>,
    pub(crate) query: Option<String>,
}

/// One page of memories, the total and the per-type counts.
#[derive(Debug)]
pub(crate) struct Listing {
    pub(crate) data: Vec<Memory>,
    pub(crate) total: i64,
    pub(crate) by_type: BTreeMap<String, i64>,
}

/// Legacy `listMemories`: newest first.
pub(crate) async fn list(
    pool: &impl MemoryStore,
    filter: &ListFilter,
    limit: i64,
    offset: i64,
) -> Result<Listing, &'static str> {
    let mut session = pool.memory_session().await?;
    let mut clauses = Vec::new();
    let mut params: Vec<String> = Vec::new();
    if let Some(key) = &filter.api_key_id {
        clauses.push("api_key_id = ?");
        params.push(key.clone());
    }
    if let Some(kind) = &filter.memory_type {
        clauses.push("type = ?");
        params.push(kind.clone());
    }
    if let Some(session) = &filter.session_id {
        clauses.push("session_id = ?");
        params.push(session.clone());
    }
    if let Some(category) = filter
        .category
        .as_deref()
        .map(str::trim)
        .filter(|category| !category.is_empty())
    {
        clauses.push(if session.dialect() == UsageDialect::Sqlite {
            "json_extract(CASE WHEN json_valid(metadata) THEN metadata ELSE '{}' END, '$.category') = ?"
        } else {
            "category = ?"
        });
        params.push(category.to_owned());
    }
    if let Some(query) = filter
        .query
        .as_deref()
        .map(str::trim)
        .filter(|query| !query.is_empty())
    {
        let like = format!("%{}%", query.to_lowercase());
        clauses.push("(LOWER(content) LIKE ? OR LOWER(key) LIKE ?)");
        params.push(like.clone());
        params.push(like);
    }
    let filter_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    let filtered = |base: &str| {
        let mut query = UsageQuery::dashboard(base);
        let mut sections = filter_sql.split('?');
        query.push(sections.next().unwrap_or_default());
        for (param, tail) in params.iter().zip(sections) {
            query.push_bind(param).push(tail);
        }
        query
    };
    let mut summary = filtered("SELECT type, COUNT(*) AS entries FROM redrouter_memories");
    summary.push(" GROUP BY type");
    let mut total = 0_i64;
    let mut by_type = BTreeMap::new();
    for row in summary
        .fetch_all(&mut session)
        .await
        .map_err(|_| "cannot read memories")?
    {
        let kind: String = row.get("type")?;
        // RedDB can return the aggregate expression as its column name.
        let count: i64 = row.get("entries").or_else(|_| row.get("COUNT(*)"))?;
        total = total.saturating_add(count);
        by_type.insert(kind, count);
    }
    let mut page = filtered(SELECT);
    page.push(" ORDER BY created_at DESC, id ASC LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);
    let rows = page
        .fetch_all(&mut session)
        .await
        .map_err(|_| "cannot read memories")?;
    let data = rows.iter().map(read_row).collect::<Result<Vec<_>, _>>()?;
    Ok(Listing {
        data,
        total,
        by_type,
    })
}

/// Legacy `getMemoryTokensUsed`: about four characters per token.
pub(crate) async fn tokens_used(
    pool: &impl MemoryStore,
    api_key_id: Option<&str>,
) -> Result<i64, &'static str> {
    let mut session = pool.memory_session().await?;
    let sum = match session.dialect() {
        UsageDialect::Sqlite => "COALESCE(SUM((LENGTH(content) + 3) / 4), 0)".to_owned(),
        dialect => dialect.sum("content_tokens"),
    };
    let mut query = UsageQuery::dashboard(format!("SELECT {sum} AS used FROM redrouter_memories"));
    if let Some(key) = api_key_id {
        query.push(" WHERE api_key_id = ").push_bind(key);
    }
    match query
        .fetch_optional(&mut session)
        .await
        .map_err(|_| "cannot read memories")?
    {
        Some(row) => row.sum("used").or_else(|_| row.sum("SUM(content_tokens)")),
        None => Ok(0),
    }
}

const RETRIEVAL_LIMIT: i64 = 100;

/// The rows a retrieval considers: the key's memories that have not
/// expired and are inside the retention window.
async fn recent_rows(
    pool: &impl MemoryStore,
    api_key_id: &str,
    cutoff: Option<&str>,
) -> Result<Vec<Memory>, &'static str> {
    let mut session = pool.memory_session().await?;
    let mut query =
        UsageQuery::dashboard(format!("{SELECT} WHERE api_key_id = $1")).bind(api_key_id);
    if session.dialect() == UsageDialect::Sqlite {
        // SQLite may contain legacy rows written with a space or timezone offset.
        query.push(" AND (expires_at IS NULL OR datetime(expires_at) > datetime('now'))");
        if let Some(cutoff) = cutoff {
            query
                .push(" AND datetime(created_at) >= datetime(")
                .push_bind(cutoff)
                .push(")");
        }
    } else {
        // All portable writes normalize these columns to UTC ISO 8601.
        query
            .push(" AND (expires_at IS NULL OR expires_at > ")
            .push_bind(now_iso()?)
            .push(")");
        if let Some(cutoff) = cutoff {
            query.push(" AND created_at >= ").push_bind(cutoff);
        }
    }
    query.push(&format!(
        " ORDER BY created_at DESC LIMIT {RETRIEVAL_LIMIT}"
    ));
    let rows = query
        .fetch_all(&mut session)
        .await
        .map_err(|_| "cannot read memories")?;
    rows.iter().map(read_row).collect()
}

/// Legacy `buildFtsRows`: full-text matches by rank; none on any error.
async fn fts_rows(
    pool: &AnyPool,
    api_key_id: &str,
    query: &str,
    cutoff: Option<&str>,
) -> Vec<Memory> {
    let matched = crate::memory::sanitize_fts5_query(query);
    if matched.is_empty() {
        return Vec::new();
    }
    let retention = if cutoff.is_some() {
        " AND datetime(m.created_at) >= datetime(?)"
    } else {
        ""
    };
    let sql = format!(
        "SELECT m.id, m.api_key_id, m.session_id, m.type, m.key, m.content, m.metadata, m.created_at, m.updated_at, m.expires_at, m.access_count, m.last_accessed_at FROM redrouter_memories m JOIN redrouter_memory_fts f ON m.seq = f.rowid WHERE f.redrouter_memory_fts MATCH ? AND m.api_key_id = ? AND (m.expires_at IS NULL OR datetime(m.expires_at) > datetime('now')){retention} ORDER BY f.rank LIMIT {RETRIEVAL_LIMIT}"
    );
    let mut statement = sqlx::query(&sql).bind(matched).bind(api_key_id);
    if let Some(cutoff) = cutoff {
        statement = statement.bind(cutoff);
    }
    match statement.fetch_all(pool).await {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|row| read_row(&UsageRow::Sql(row)).ok())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Legacy `retrieveMemories` without an embedding source (the keyword
/// tier): candidates by strategy, ranked by relevance to the query (only
/// matching ones when there is a query), then newest first, within the
/// token budget (the first memory always fits).
pub(crate) async fn retrieve(
    pool: &impl MemoryStore,
    api_key_id: &str,
    plan: &crate::memory::RetrievalPlan,
) -> Result<Vec<Memory>, &'static str> {
    use crate::memory::Retrieval;
    let cutoff = if plan.retention_days > 0 {
        iso(now_ms() - i64::from(plan.retention_days) * 24 * 60 * 60 * 1_000)
    } else {
        None
    };
    let cutoff = cutoff.as_deref();
    let query = plan.query.as_deref();
    let rows = match (plan.retrieval, query, pool.sqlite_pool()) {
        (Retrieval::Semantic, Some(query), Some(sqlite)) => {
            let matched = fts_rows(sqlite, api_key_id, query, cutoff).await;
            if matched.is_empty() {
                recent_rows(pool, api_key_id, cutoff).await?
            } else {
                matched
            }
        }
        (Retrieval::Hybrid, Some(query), Some(sqlite)) => {
            let mut rows = fts_rows(sqlite, api_key_id, query, cutoff).await;
            let mut seen: std::collections::HashSet<String> =
                rows.iter().map(|memory| memory.id.clone()).collect();
            for memory in recent_rows(pool, api_key_id, cutoff).await? {
                if seen.insert(memory.id.clone()) {
                    rows.push(memory);
                }
            }
            rows
        }
        _ => recent_rows(pool, api_key_id, cutoff).await?,
    };
    let mut ranked: Vec<(u64, i64, Memory)> = rows
        .into_iter()
        .map(|memory| {
            let score = query.map_or(0, |query| {
                crate::memory::relevance_score(
                    &memory.content,
                    memory.key.as_deref().unwrap_or(""),
                    &parse_metadata(memory.metadata.as_deref()).to_string(),
                    query,
                )
            });
            let created = js_date_ms(&memory.created_at).unwrap_or(0);
            (score, created, memory)
        })
        .filter(|(score, _, _)| query.is_none() || *score > 0)
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let budget = plan.budget();
    let mut used = 0;
    let mut selected = Vec::new();
    for (_, _, memory) in ranked {
        let tokens = crate::memory::estimate_tokens(&memory.content);
        if used + tokens > budget {
            if selected.is_empty() {
                selected.push(memory);
            }
            break;
        }
        used += tokens;
        selected.push(memory);
    }
    Ok(selected)
}

/// Legacy `fetchMemoriesByIds`: the memories with these ids, in this order.
pub(crate) async fn by_ids(pool: &AnyPool, ids: &[String]) -> Result<Vec<Memory>, &'static str> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; ids.len()].join(", ");
    let sql = format!("{SELECT} WHERE id IN ({placeholders})");
    let mut query = sqlx::query(&sql);
    for id in ids {
        query = query.bind(id);
    }
    let rows = query
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read memories")?;
    let mut found: HashMap<String, Memory> = HashMap::with_capacity(rows.len());
    for row in rows {
        let memory = read_row(&UsageRow::Sql(row))?;
        found.insert(memory.id.clone(), memory);
    }
    Ok(ids.iter().filter_map(|id| found.remove(id)).collect())
}

/// The keyword rows of legacy `retrievePreview` for a key, or every key
/// without one: full-text matches by rank when `full_text` (the semantic
/// and hybrid strategies) and there are any, else the newest active ones.
pub(crate) async fn preview_rows(
    pool: &AnyPool,
    api_key_id: Option<&str>,
    query: &str,
    full_text: bool,
    limit: usize,
) -> Result<Vec<Memory>, &'static str> {
    if full_text {
        let matched = crate::memory::sanitize_fts5_query(query);
        if !matched.is_empty() {
            let scope = if api_key_id.is_some() {
                " AND m.api_key_id = ?"
            } else {
                ""
            };
            let sql = format!(
                "SELECT m.id, m.api_key_id, m.session_id, m.type, m.key, m.content, m.metadata, m.created_at, m.updated_at, m.expires_at, m.access_count, m.last_accessed_at FROM redrouter_memories m JOIN redrouter_memory_fts f ON m.seq = f.rowid WHERE f.redrouter_memory_fts MATCH ?{scope} ORDER BY f.rank LIMIT ?"
            );
            let mut statement = sqlx::query(&sql).bind(matched);
            if let Some(key) = api_key_id {
                statement = statement.bind(key);
            }
            let rows: Vec<Memory> = match statement.bind(limit as i64).fetch_all(pool).await {
                Ok(rows) => rows
                    .into_iter()
                    .filter_map(|row| read_row(&UsageRow::Sql(row)).ok())
                    .collect(),
                Err(_) => Vec::new(),
            };
            if !rows.is_empty() {
                return Ok(rows);
            }
        }
    }
    let scope = if api_key_id.is_some() {
        "api_key_id = ? AND "
    } else {
        ""
    };
    let sql = format!(
        "{SELECT} WHERE {scope}(expires_at IS NULL OR datetime(expires_at) > datetime('now')) ORDER BY created_at DESC LIMIT ?"
    );
    let mut statement = sqlx::query(&sql);
    if let Some(key) = api_key_id {
        statement = statement.bind(key);
    }
    let rows = statement
        .bind(limit as i64)
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read memories")?;
    rows.into_iter()
        .map(|row| read_row(&UsageRow::Sql(row)))
        .collect()
}

/// Legacy `recordMemoryAccess`: count an injection and re-base the decay
/// clock (best effort).
pub(crate) async fn record_access(
    pool: &impl MemoryStore,
    api_key_id: &str,
    ids: &[String],
) -> Result<(), &'static str> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut db = pool.memory_session().await?;
    let accessed = now_iso()?;
    if db.dialect() == UsageDialect::Red {
        // Bound IN lists do not reliably match the primary key in RedWire.
        // Keep the owner predicate on every write, including after retrieval.
        for id in ids {
            UsageQuery::dashboard("UPDATE redrouter_memories SET access_count = access_count + 1, last_accessed_at = $1 WHERE id = $2 AND api_key_id = $3")
                .bind(&accessed)
                .bind(id)
                .bind(api_key_id)
                .execute(&mut db)
                .await
                .map_err(|_| "cannot record memory access")?;
        }
        return Ok(());
    }
    let mut query = UsageQuery::dashboard("UPDATE redrouter_memories SET access_count = access_count + 1, last_accessed_at = $1 WHERE api_key_id = $2 AND id IN (")
        .bind(accessed)
        .bind(api_key_id);
    for (index, id) in ids.iter().enumerate() {
        if index > 0 {
            query.push(", ");
        }
        query.push_bind(id);
    }
    query.push(")");
    query
        .execute(&mut db)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write memory")
}

/// Legacy `extractFacts`: store the facts a text states for the key.
pub(crate) async fn store_facts(
    pool: &impl MemoryStore,
    api_key_id: &str,
    session_id: &str,
    text: &str,
) -> Result<usize, &'static str> {
    let facts = crate::memory::extract_facts(text);
    for fact in &facts {
        let mut metadata = Map::new();
        metadata.insert("category".to_owned(), Value::from(fact.category));
        metadata.insert("extractedAt".to_owned(), Value::String(now_iso()?));
        metadata.insert("source".to_owned(), Value::from("llm_response"));
        create(
            pool,
            NewMemory {
                api_key_id: api_key_id.to_owned(),
                session_id: session_id.to_owned(),
                memory_type: fact.memory_type.to_owned(),
                key: fact.key.clone(),
                content: fact.content.clone(),
                metadata,
                expires_at: None,
            },
        )
        .await?;
    }
    Ok(facts.len())
}

/// What one chat request does with memory.
#[derive(Debug, Default)]
pub(crate) struct RequestMemory {
    /// The memory text and whether the request carries `cache_control`.
    pub(crate) injection: Option<(String, bool)>,
    /// The user text facts are extracted from once the answer succeeds.
    pub(crate) request_text: String,
}

/// Extraction of a successful answer (legacy `runMemoryExtractionGate`).
pub(crate) struct ExtractionWrite {
    pub(crate) control: ControlPlane,
    pub(crate) api_key_id: String,
    pub(crate) session_id: String,
    pub(crate) request_text: String,
}

impl ExtractionWrite {
    /// Store the facts of the request and the answer text, request first,
    /// off the request path.
    pub(crate) fn finish(self, answer_text: String) {
        tokio::spawn(async move {
            let Ok(pool) = self.control.memory_database() else {
                return;
            };
            for text in [&self.request_text, &answer_text] {
                if text.is_empty() {
                    continue;
                }
                if let Err(error) =
                    store_facts(pool, &self.api_key_id, &self.session_id, text).await
                {
                    eprintln!("Rust memory extraction failed: {error}");
                    return;
                }
            }
        });
    }
}

impl ControlPlane {
    /// Legacy `injectMemoryAndSkills` for one chat request of a client key:
    /// `None` when memory is off (nothing is retrieved or extracted). A
    /// retrieval failure skips the injection, never the request.
    pub(crate) async fn request_memory(
        &self,
        state: &ProxyState,
        api_key_id: &str,
        body: &Value,
    ) -> Option<RequestMemory> {
        let settings = self.memory_settings().await;
        if !settings.enabled || settings.max_tokens == 0 {
            return None;
        }
        let mut request = RequestMemory {
            injection: None,
            request_text: crate::memory::request_text(body),
        };
        if !crate::memory::should_inject(body) {
            return Some(request);
        }
        let Some(plan) =
            crate::memory::retrieval_plan(&settings, &crate::memory::last_user_query(body))
        else {
            return Some(request);
        };
        let Ok(pool) = self.memory_database() else {
            return Some(request);
        };
        // Only use embeddings when there is an actual local vector index.
        let vectors = if let Some(sqlite) = pool.sqlite_pool() {
            super::memory_vectors::retrieve(
                state,
                sqlite,
                api_key_id,
                &plan,
                settings.embedding_provider_model.as_deref(),
            )
            .await
        } else {
            None
        };
        let found = match vectors {
            Some(memories) => Ok(memories),
            None => retrieve(pool, api_key_id, &plan).await,
        };
        let memories = match found {
            Ok(memories) => memories,
            Err(error) => {
                eprintln!("Rust memory retrieval skipped: {error}");
                return Some(request);
            }
        };
        if memories.is_empty() {
            return Some(request);
        }
        let ids: Vec<String> = memories.iter().map(|memory| memory.id.clone()).collect();
        let control = self.clone();
        let api_key_id = api_key_id.to_owned();
        tokio::spawn(async move {
            if let Ok(pool) = control.memory_database() {
                if let Err(error) = record_access(pool, &api_key_id, &ids).await {
                    eprintln!("Rust memory access update failed: {error}");
                }
            }
        });
        request.injection =
            crate::memory::memory_context(memories.iter().map(|memory| memory.content.as_str()))
                .map(|text| (text, crate::memory::has_cache_control(body)));
        Some(request)
    }
}

impl ControlPlane {
    pub(crate) fn memory_database(&self) -> Result<&Database, &'static str> {
        let database = self.0.database.as_ref();
        UsageDialect::of(database).map_err(|_| "memory storage unavailable")?;
        Ok(database)
    }

    /// The FTS5 and vector index paths require SQLite extensions.
    pub(crate) async fn memory_pool(&self) -> Result<&AnyPool, &'static str> {
        if self.0.native_usage.read().await.is_none() {
            return Err("memory storage unavailable");
        }
        self.memory_database()?
            .sqlite_pool()
            .ok_or("memory storage unavailable")
    }

    /// The `memory` setting the request path runs with.
    pub(crate) async fn memory_settings(&self) -> crate::memory::MemorySettings {
        self.0.global_settings.read().await.memory().clone()
    }
}

/// Legacy `memoryEntries` retention default (days); the cutover refuses a
/// changed legacy value.
const ENTRY_RETENTION_DAYS: i64 = 180;
/// Legacy `startCleanupScheduler`: 30 s after startup, then every 6 hours.
const CLEANUP_DELAY: Duration = Duration::from_secs(30);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Legacy `cleanupMemoryEntries`: delete the memories created before the
/// retention cutoff (the legacy text comparison), then compact the
/// full-text index after a deletion.
pub(crate) async fn delete_old_entries(
    pool: &impl MemoryStore,
    now: i64,
) -> Result<u64, &'static str> {
    let cutoff =
        iso(now - ENTRY_RETENTION_DAYS * 24 * 60 * 60 * 1_000).ok_or("cannot read the clock")?;
    let deleted = UsageQuery::dashboard("DELETE FROM redrouter_memories WHERE created_at < $1")
        .bind(cutoff)
        .execute(&mut pool.memory_session().await?)
        .await
        .map_err(|_| "cannot delete memory")?;
    if let Some(pool) = pool.sqlite_pool().filter(|_| deleted > 0) {
        // Best effort, like the legacy compaction.
        let _ = sqlx::query(
            "INSERT INTO redrouter_memory_fts(redrouter_memory_fts) VALUES('optimize')",
        )
        .execute(pool)
        .await;
    }
    Ok(deleted)
}

impl ControlPlane {
    /// The legacy cleanup scheduler's memory pass (`autoCleanupEnabled` is
    /// on by default).
    pub(crate) fn spawn_memory_cleanup(&self) {
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::time::sleep(CLEANUP_DELAY).await;
            let mut ticker = tokio::time::interval(CLEANUP_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let plane = ControlPlane(inner);
                let Ok(pool) = plane.memory_database() else {
                    continue;
                };
                if let Err(error) = delete_old_entries(pool, now_ms()).await {
                    eprintln!("Rust memory cleanup failed: {error}");
                }
            }
        });
    }
}

fn memory_error(error: &'static str) -> Response {
    let message = if error == "memory storage unavailable" {
        "Memories require the SQLite store"
    } else {
        "Memory storage unavailable"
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

macro_rules! memory_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = &$state.control_plane else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        let Some(actor) = control.authorized_admin_actor(&$headers).await else {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        };
        (control, actor)
    }};
}

#[derive(Default, Deserialize)]
pub struct ListQuery {
    pub page: Option<String>,
    pub limit: Option<String>,
    pub offset: Option<String>,
    pub q: Option<String>,
    #[serde(rename = "apiKeyId")]
    pub api_key_id: Option<String>,
    #[serde(rename = "type")]
    pub memory_type: Option<String>,
    #[serde(rename = "sessionId")]
    pub session_id: Option<String>,
    pub category: Option<String>,
}

/// Legacy `z.coerce.number().int().min(min).max(max)` with a default.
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

/// JavaScript `Math.max(0, Number.parseInt(raw, 10) || 0)`.
fn parse_offset(raw: &str) -> i64 {
    let trimmed = raw.trim_start();
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    digits
        .parse::<i64>()
        .map(|value| (sign * value).max(0))
        .unwrap_or(0)
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

/// `GET /api/memory`.
pub async fn list_memories(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Response {
    let (control, _) = memory_admin!(state, headers);
    let (Some(page), Some(limit)) = (
        coerce_int(query.page.as_deref(), 1, i64::from(u32::MAX)),
        coerce_int(query.limit.as_deref(), 50, 200),
    ) else {
        return invalid_request("page", "Invalid pagination");
    };
    let offset = query
        .offset
        .as_deref()
        .filter(|raw| !raw.trim().is_empty())
        .map(parse_offset);
    let filter = ListFilter {
        api_key_id: non_empty(query.api_key_id),
        memory_type: non_empty(query.memory_type),
        session_id: non_empty(query.session_id),
        category: query.category,
        query: non_empty(query.q),
    };
    let pool = control.0.database.as_ref();
    let start = offset.unwrap_or((page - 1).saturating_mul(limit));
    let listing = match list(pool, &filter, limit, start).await {
        Ok(listing) => listing,
        Err(error) => return memory_error(error),
    };
    let used = match tokens_used(pool, filter.api_key_id.as_deref()).await {
        Ok(used) => used,
        Err(error) => return memory_error(error),
    };
    let page = match offset {
        Some(offset) => offset / limit + 1,
        None => page,
    };
    let total_pages = (listing.total.max(0) as u64).div_ceil(limit as u64);
    let data: Vec<Value> = listing.data.iter().map(Memory::view).collect();
    no_store(
        Json(serde_json::json!({
            "data": data,
            "total": listing.total,
            "page": page,
            "limit": limit,
            "totalPages": total_pages,
            "stats": {
                "total": listing.total,
                "byType": listing.by_type,
                "tokensUsed": used,
                "hitRate": 0,
                "cacheStats": {"hits": 0, "misses": 0},
            },
        }))
        .into_response(),
    )
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

/// A failed field and its message.
type FieldError = (&'static str, &'static str);

/// Legacy `createMemorySchema`.
fn new_memory(body: &Value) -> Result<NewMemory, FieldError> {
    let Some(body) = body.as_object() else {
        return Err(("", "Expected object"));
    };
    let text = |field: &'static str, required: bool| -> Result<Option<String>, FieldError> {
        match body.get(field) {
            None if !required => Ok(None),
            Some(Value::String(text)) if !required || !text.is_empty() => Ok(Some(text.clone())),
            _ => Err((field, "Invalid input")),
        }
    };
    let content = text("content", true)?.unwrap_or_default();
    let key = text("key", true)?.unwrap_or_default();
    let memory_type = text("type", false)?.unwrap_or_else(|| "factual".to_owned());
    if !crate::memory::TYPES.contains(&memory_type.as_str()) {
        return Err(("type", "Invalid enum value"));
    }
    let metadata = match body.get("metadata") {
        None => Map::new(),
        Some(Value::Object(metadata)) => metadata.clone(),
        Some(_) => return Err(("metadata", "Expected object")),
    };
    // `z.coerce.date().nullable()`: null, a date string or epoch milliseconds.
    let expires_at = match body.get("expiresAt") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(
            js_date_ms(text)
                .and_then(iso)
                .ok_or(("expiresAt", "Invalid date"))?,
        ),
        Some(Value::Number(ms)) => Some(
            ms.as_f64()
                .filter(|ms| ms.is_finite() && ms.fract() == 0.0)
                .and_then(|ms| iso(ms as i64))
                .ok_or(("expiresAt", "Invalid date"))?,
        ),
        Some(_) => return Err(("expiresAt", "Invalid date")),
    };
    Ok(NewMemory {
        api_key_id: text("apiKeyId", false)?.unwrap_or_default(),
        session_id: text("sessionId", false)?.unwrap_or_default(),
        memory_type,
        key,
        content,
        metadata,
        expires_at,
    })
}

/// `POST /api/memory`.
pub async fn create_memory(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, _) = memory_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return invalid_json();
    };
    let input = match new_memory(&body) {
        Ok(input) => input,
        Err((field, message)) => return invalid_request(field, message),
    };
    let pool = control.0.database.as_ref();
    match create(pool, input).await {
        Ok(memory) => no_store(
            Json(serde_json::json!({"success": true, "id": memory.id, "memory": memory.view()}))
                .into_response(),
        ),
        Err(error) => memory_error(error),
    }
}

/// `GET /api/memory/{id}`.
pub async fn get_memory(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = memory_admin!(state, headers);
    let pool = control.0.database.as_ref();
    match get(pool, &id).await {
        Ok(Some(memory)) => {
            no_store(Json(serde_json::json!({"memory": memory.view()})).into_response())
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "Not found"})),
        )
            .into_response(),
        Err(error) => memory_error(error),
    }
}

/// `PUT /api/memory/{id}`.
pub async fn update_memory(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, _) = memory_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return invalid_json();
    };
    let patch: MemoryPatch = match serde_json::from_value(body) {
        Ok(patch) => patch,
        Err(_) => return invalid_request("", "Invalid input"),
    };
    if let Some(field) = patch.invalid_field() {
        return invalid_request(field, "Invalid input");
    }
    let pool = control.0.database.as_ref();
    match update(pool, &id, patch).await {
        Ok(true) => Json(serde_json::json!({"success": true})).into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": {"message": "Memory not found"}})),
        )
            .into_response(),
        Err(error) => memory_error(error),
    }
}

/// `DELETE /api/memory/{id}`.
pub async fn delete_memory(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = memory_admin!(state, headers);
    let pool = control.0.database.as_ref();
    match delete(pool, &id).await {
        Ok(true) => Json(serde_json::json!({"success": true})).into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "Memory not found"})),
        )
            .into_response(),
        Err(error) => memory_error(error),
    }
}

/// `GET /api/settings/memory`.
pub async fn get_memory_settings(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = memory_admin!(state, headers);
    Json(control.memory_settings().await).into_response()
}

/// `PUT /api/settings/memory`: a partial update of the `memory` setting.
pub async fn put_memory_settings(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor) = memory_admin!(state, headers);
    let Ok(Value::Object(patch)) = serde_json::from_slice::<Value>(&body) else {
        return invalid_json();
    };
    let Ok(Value::Object(mut merged)) = serde_json::to_value(control.memory_settings().await)
    else {
        return memory_error("cannot read memory settings");
    };
    merged.extend(patch);
    match control
        .configure_global_setting_as(
            crate::global_settings::MEMORY,
            Value::Object(merged),
            &actor,
        )
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) if is_runtime_error(error) => memory_error(error),
        Err(_) => invalid_request("", "Invalid memory settings"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> AnyPool {
        let database =
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap();
        database.sql_pool().unwrap().clone()
    }

    fn input(key: &str, content: &str) -> NewMemory {
        NewMemory {
            api_key_id: "k1".into(),
            session_id: "s1".into(),
            memory_type: "factual".into(),
            key: key.into(),
            content: content.into(),
            metadata: Map::new(),
            expires_at: None,
        }
    }

    #[test]
    fn dates_read_like_javascript() {
        assert_eq!(
            js_date_ms("2026-01-02T03:04:05.678Z"),
            Some(1_767_323_045_678)
        );
        assert_eq!(js_date_ms("2026-01-02 03:04:05"), Some(1_767_323_045_000));
        assert_eq!(js_date_ms("2026-01-02"), Some(1_767_312_000_000));
        assert_eq!(js_date_ms("never"), None);
        assert_eq!(
            iso(1_767_323_045_678).as_deref(),
            Some("2026-01-02T03:04:05.678Z")
        );
        assert_eq!(parse_offset(" 12abc"), 12);
        assert_eq!(parse_offset("-3"), 0);
        assert_eq!(parse_offset("x"), 0);
        assert_eq!(coerce_int(None, 50, 200), Some(50));
        assert_eq!(coerce_int(Some("201"), 50, 200), None);
        assert_eq!(coerce_int(Some("2"), 50, 200), Some(2));
    }

    #[tokio::test]
    async fn memories_upsert_by_key_and_list_newest_first() {
        let pool = pool().await;
        let mut first = input("preference:tea", "tea");
        first
            .metadata
            .insert("category".into(), "preference".into());
        let created = create(&pool, first).await.unwrap();
        let mut again = input("preference:tea", "green tea");
        again
            .metadata
            .insert("source".into(), "llm_response".into());
        again.session_id = "s2".into();
        let updated = create(&pool, again).await.unwrap();
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.created_at, created.created_at);
        assert_eq!(updated.session_id.as_deref(), Some("s2"));
        assert_eq!(
            parse_metadata(updated.metadata.as_deref()),
            serde_json::json!({"category": "preference", "source": "llm_response"})
        );
        let other = create(&pool, input("pattern:code", "code daily"))
            .await
            .unwrap();
        assert_ne!(other.id, created.id);
        let listing = list(&pool, &ListFilter::default(), 50, 0).await.unwrap();
        assert_eq!(listing.total, 2);
        assert_eq!(listing.by_type.get("factual"), Some(&2));
        let filtered = list(
            &pool,
            &ListFilter {
                category: Some(" preference ".into()),
                query: Some("GREEN".into()),
                ..ListFilter::default()
            },
            50,
            0,
        )
        .await
        .unwrap();
        assert_eq!(filtered.total, 1);
        assert_eq!(filtered.data[0].content, "green tea");
        assert_eq!(tokens_used(&pool, Some("k1")).await.unwrap(), 3 + 3);
        assert!(update(
            &pool,
            &other.id,
            MemoryPatch {
                content: Some("code nightly".into()),
                ..MemoryPatch::default()
            }
        )
        .await
        .unwrap());
        assert_eq!(
            get(&pool, &other.id).await.unwrap().unwrap().content,
            "code nightly"
        );
        // The full-text index follows inserts, updates and deletes.
        let matched: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM redrouter_memory_fts WHERE redrouter_memory_fts MATCH '\"nightly\"'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(matched, 1);
        assert!(delete(&pool, &other.id).await.unwrap());
        assert!(!delete(&pool, &other.id).await.unwrap());
        let matched: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM redrouter_memory_fts WHERE redrouter_memory_fts MATCH '\"nightly\"'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(matched, 0);
        let view = get(&pool, &created.id).await.unwrap().unwrap().view();
        assert_eq!(view["key"], "preference:tea");
        assert_eq!(view["expiresAt"], Value::Null);
        assert_eq!(view["accessCount"], 0);
    }

    #[test]
    fn create_input_follows_the_legacy_schema() {
        let parsed = new_memory(&serde_json::json!({
            "content": "c", "key": "k", "expiresAt": "2026-01-02", "extra": 1
        }))
        .unwrap();
        assert_eq!(parsed.memory_type, "factual");
        assert_eq!(parsed.api_key_id, "");
        assert_eq!(
            parsed.expires_at.as_deref(),
            Some("2026-01-02T00:00:00.000Z")
        );
        assert!(new_memory(&serde_json::json!({"content": "", "key": "k"})).is_err());
        assert!(new_memory(&serde_json::json!({"content": "c", "key": "k", "type": "x"})).is_err());
        assert!(
            new_memory(&serde_json::json!({"content": "c", "key": "k", "expiresAt": "nope"}))
                .is_err()
        );
        let patch: MemoryPatch = serde_json::from_value(serde_json::json!({"key": ""})).unwrap();
        assert_eq!(patch.invalid_field(), Some("key"));
        assert!(serde_json::from_value::<MemoryPatch>(serde_json::json!({"x": 1})).is_err());
    }

    #[tokio::test]
    async fn entries_past_the_legacy_retention_are_deleted() {
        let pool = pool().await;
        let now = now_ms();
        let day = 24 * 60 * 60 * 1_000;
        for (id, age_days) in [("old", 181), ("kept", 179)] {
            let at = iso(now - age_days * day).unwrap();
            insert(
                &pool,
                &Memory {
                    id: id.into(),
                    api_key_id: "k1".into(),
                    session_id: None,
                    memory_type: "factual".into(),
                    key: Some(format!("k:{id}")),
                    content: format!("{id} memory"),
                    metadata: None,
                    created_at: at.clone(),
                    updated_at: at,
                    expires_at: None,
                    access_count: 0,
                    last_accessed_at: None,
                },
            )
            .await
            .unwrap();
        }
        assert_eq!(delete_old_entries(&pool, now).await.unwrap(), 1);
        assert!(get(&pool, "old").await.unwrap().is_none());
        assert!(get(&pool, "kept").await.unwrap().is_some());
        assert_eq!(delete_old_entries(&pool, now).await.unwrap(), 0);
    }
}
