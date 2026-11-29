//! The exact-match response cache store (legacy `getCachedResponse` and
//! `setCachedResponse` of `src/lib/semanticCache.ts` over the
//! `src/lib/cacheLayer.ts` LRU): an in-memory LRU of at most 50 entries and
//! 2 MB in front of a SQLite table, each entry living an hour.
//!
//! The cache is the `response_cache` global setting. It is off for a native
//! install; the legacy router has it on by default, and the cutover carries
//! the legacy value. Without the SQLite store the memory tier alone serves.
use super::*;
use std::collections::{HashMap, VecDeque};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_response_cache (signature TEXT PRIMARY KEY, model TEXT NOT NULL, response_json TEXT NOT NULL, tokens_saved BIGINT NOT NULL, hit_count BIGINT NOT NULL DEFAULT 0, created_at_unix_ms BIGINT NOT NULL, expires_at_unix_ms BIGINT NOT NULL)";
pub(crate) const CREATE_EXPIRY_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_response_cache_expiry ON redrouter_response_cache (expires_at_unix_ms)";
/// Legacy `cache_metrics`: the `hits`, `misses` and `tokens_saved` counters.
pub(crate) const CREATE_METRICS: &str = "CREATE TABLE IF NOT EXISTS redrouter_response_cache_metrics (metric TEXT PRIMARY KEY, value BIGINT NOT NULL)";

/// Legacy `SEMANTIC_CACHE_MAX_SIZE`, `SEMANTIC_CACHE_MAX_BYTES` and the
/// `setCachedResponse` TTL.
const MEMORY_ENTRIES: usize = 50;
const MEMORY_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const TTL_MS: i64 = 3_600_000;
/// A larger answer is not cached.
pub(crate) const MAX_RESPONSE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) body: axum::body::Bytes,
    pub(crate) tokens_saved: i64,
    expires_at_unix_ms: i64,
}

#[derive(Default)]
struct Lru {
    entries: HashMap<String, Entry>,
    /// Least recently used first.
    order: VecDeque<String>,
    bytes: usize,
}

impl Lru {
    fn size(key: &str, entry: &Entry) -> usize {
        key.len() + entry.body.len()
    }

    fn remove(&mut self, key: &str) -> Option<Entry> {
        let entry = self.entries.remove(key)?;
        self.bytes -= Self::size(key, &entry);
        self.order.retain(|candidate| candidate != key);
        Some(entry)
    }

    fn get(&mut self, key: &str, now: i64) -> Option<Entry> {
        let entry = self.entries.get(key)?.clone();
        if entry.expires_at_unix_ms <= now {
            self.remove(key);
            return None;
        }
        self.order.retain(|candidate| candidate != key);
        self.order.push_back(key.to_owned());
        Some(entry)
    }

    /// Legacy `LRUCache.set`: an entry over the byte limit is refused before
    /// anything is evicted.
    fn insert(&mut self, key: String, entry: Entry) {
        let size = Self::size(&key, &entry);
        if size > MEMORY_BYTES {
            return;
        }
        self.remove(&key);
        while (self.entries.len() >= MEMORY_ENTRIES || self.bytes + size > MEMORY_BYTES)
            && !self.order.is_empty()
        {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(evicted) = self.entries.remove(&oldest) {
                    self.bytes -= Self::size(&oldest, &evicted);
                }
            }
        }
        self.bytes += size;
        self.order.push_back(key.clone());
        self.entries.insert(key, entry);
    }
}

/// The memory tier of one control plane.
#[derive(Default)]
pub(crate) struct Memory(std::sync::Mutex<Lru>);

impl Memory {
    fn get(&self, key: &str, now: i64) -> Option<Entry> {
        self.0.lock().ok()?.get(key, now)
    }

    fn insert(&self, key: String, entry: Entry) {
        if let Ok(mut lru) = self.0.lock() {
            lru.insert(key, entry);
        }
    }

    fn remove(&self, key: &str) {
        if let Ok(mut lru) = self.0.lock() {
            lru.remove(key);
        }
    }

    fn clear(&self) {
        if let Ok(mut lru) = self.0.lock() {
            *lru = Lru::default();
        }
    }

    fn len(&self) -> usize {
        self.0.lock().map_or(0, |lru| lru.entries.len())
    }
}

/// Tokens a hit saves (legacy `prompt_tokens + completion_tokens` of the
/// cached usage; the Claude `input_tokens` and `output_tokens` spellings too).
pub(crate) fn tokens_saved(response: &serde_json::Value) -> i64 {
    let usage = &response["usage"];
    let field = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| usage.get(*name).and_then(serde_json::Value::as_i64))
            .unwrap_or(0)
            .max(0)
    };
    field(&["prompt_tokens", "input_tokens"])
        .saturating_add(field(&["completion_tokens", "output_tokens"]))
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

impl ControlPlane {
    /// The `response_cache` global setting.
    pub(crate) async fn response_cache_enabled(&self) -> bool {
        self.0.global_settings.read().await.response_cache_enabled()
    }

    /// Legacy `getCachedResponse` with its `cache_metrics` counting: a hit
    /// adds to `hits` and `tokens_saved`, a miss to `misses`.
    pub(crate) async fn cached_response(&self, key: &str) -> Option<Entry> {
        let found = self.lookup_response(key).await;
        if let Some(pool) = self.0.database.sql_pool() {
            let counts = match &found {
                Some(entry) => vec![("hits", 1), ("tokens_saved", entry.tokens_saved)],
                None => vec![("misses", 1)],
            };
            for (metric, amount) in counts {
                let _ = sqlx::query("INSERT INTO redrouter_response_cache_metrics (metric, value) VALUES ($1, $2) ON CONFLICT (metric) DO UPDATE SET value = redrouter_response_cache_metrics.value + $2")
                    .bind(metric)
                    .bind(amount)
                    .execute(pool)
                    .await;
            }
        }
        found
    }

    /// Memory first, then SQLite (promoted to memory); a hit counts on the
    /// entry. A storage failure is a miss.
    async fn lookup_response(&self, key: &str) -> Option<Entry> {
        let now = now_unix_ms();
        let pool = self.0.database.sql_pool();
        let entry = match self.0.response_cache.get(key, now) {
            Some(entry) => entry,
            None => {
                let row = sqlx::query("SELECT response_json, tokens_saved, expires_at_unix_ms FROM redrouter_response_cache WHERE signature = $1 AND expires_at_unix_ms > $2")
                    .bind(key)
                    .bind(now)
                    .fetch_optional(pool?)
                    .await
                    .ok()??;
                let entry = Entry {
                    body: axum::body::Bytes::from(row.try_get::<String, _>("response_json").ok()?),
                    tokens_saved: row.try_get("tokens_saved").ok()?,
                    expires_at_unix_ms: row.try_get("expires_at_unix_ms").ok()?,
                };
                self.0.response_cache.insert(key.to_owned(), entry.clone());
                entry
            }
        };
        if let Some(pool) = pool {
            let _ = sqlx::query(
                "UPDATE redrouter_response_cache SET hit_count = hit_count + 1 WHERE signature = $1",
            )
            .bind(key)
            .execute(pool)
            .await;
        }
        Some(entry)
    }

    /// Legacy `setCachedResponse`: both tiers, an hour each.
    pub(crate) async fn store_response(
        &self,
        key: &str,
        model: &str,
        body: axum::body::Bytes,
        tokens_saved: i64,
    ) {
        let now = now_unix_ms();
        let Ok(text) = std::str::from_utf8(&body) else {
            return;
        };
        let entry = Entry {
            body: body.clone(),
            tokens_saved,
            expires_at_unix_ms: now.saturating_add(TTL_MS),
        };
        if let Some(pool) = self.0.database.sql_pool() {
            let _ = sqlx::query("INSERT INTO redrouter_response_cache (signature, model, response_json, tokens_saved, hit_count, created_at_unix_ms, expires_at_unix_ms) VALUES ($1, $2, $3, $4, 0, $5, $6) ON CONFLICT (signature) DO UPDATE SET model = $2, response_json = $3, tokens_saved = $4, hit_count = 0, created_at_unix_ms = $5, expires_at_unix_ms = $6")
                .bind(key)
                .bind(model)
                .bind(text)
                .bind(tokens_saved)
                .bind(now)
                .bind(entry.expires_at_unix_ms)
                .execute(pool)
                .await;
        }
        self.0.response_cache.insert(key.to_owned(), entry);
    }

    async fn metric(&self, pool: &sqlx::AnyPool, metric: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(
            "SELECT value FROM redrouter_response_cache_metrics WHERE metric = $1",
        )
        .bind(metric)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(0)
    }

    /// Legacy `getCacheStats`.
    async fn response_cache_stats(&self) -> serde_json::Value {
        let (mut entries, mut hits, mut misses, mut saved) = (0, 0, 0, 0);
        if let Some(pool) = self.0.database.sql_pool() {
            entries = sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM redrouter_response_cache WHERE expires_at_unix_ms > $1",
            )
            .bind(now_unix_ms())
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            hits = self.metric(pool, "hits").await;
            misses = self.metric(pool, "misses").await;
            saved = self.metric(pool, "tokens_saved").await;
        }
        let total = hits + misses;
        let rate = if total > 0 {
            format!("{:.1}", hits as f64 * 100.0 / total as f64)
        } else {
            "0.0".to_owned()
        };
        serde_json::json!({
            "memoryEntries": self.0.response_cache.len(),
            "dbEntries": entries,
            "hits": hits,
            "misses": misses,
            "hitRate": rate,
            "tokensSaved": saved,
        })
    }

    /// Legacy `invalidateByModel`, `invalidateBySignature`,
    /// `invalidateStale` and `clearCache` (which also resets the
    /// counters). The memory tier is cleared except for a single signature.
    async fn invalidate_responses(&self, scope: Invalidation<'_>) -> Result<u64, &'static str> {
        let unavailable = |_| "response cache storage unavailable";
        if let Invalidation::Signature(signature) = scope {
            self.0.response_cache.remove(signature);
        } else {
            self.0.response_cache.clear();
        }
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(0);
        };
        let removed = match scope {
            Invalidation::Model(model) => {
                sqlx::query("DELETE FROM redrouter_response_cache WHERE model = $1")
                    .bind(model)
                    .execute(pool)
                    .await
            }
            Invalidation::Signature(signature) => {
                sqlx::query("DELETE FROM redrouter_response_cache WHERE signature = $1")
                    .bind(signature)
                    .execute(pool)
                    .await
            }
            Invalidation::OlderThan(cutoff) => {
                sqlx::query("DELETE FROM redrouter_response_cache WHERE created_at_unix_ms < $1")
                    .bind(cutoff)
                    .execute(pool)
                    .await
            }
            Invalidation::All => {
                sqlx::query("DELETE FROM redrouter_response_cache")
                    .execute(pool)
                    .await
            }
        }
        .map_err(unavailable)?
        .rows_affected();
        if matches!(scope, Invalidation::All) {
            sqlx::query("UPDATE redrouter_response_cache_metrics SET value = 0")
                .execute(pool)
                .await
                .map_err(unavailable)?;
        }
        Ok(removed)
    }
}

#[derive(Clone, Copy)]
enum Invalidation<'a> {
    Model(&'a str),
    Signature(&'a str),
    OlderThan(i64),
    All,
}

fn cache_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

#[derive(Default, Deserialize)]
pub struct InvalidationQuery {
    pub model: Option<String>,
    pub signature: Option<String>,
    #[serde(rename = "staleMs")]
    pub stale_ms: Option<String>,
}

#[derive(Default, Deserialize)]
pub struct EntriesQuery {
    pub page: Option<String>,
    pub limit: Option<String>,
    pub search: Option<String>,
    pub model: Option<String>,
    #[serde(rename = "sortBy")]
    pub sort_by: Option<String>,
    #[serde(rename = "sortOrder")]
    pub sort_order: Option<String>,
    pub signature: Option<String>,
}

/// JavaScript `parseInt(value, 10)`: leading whitespace, an optional sign,
/// then the leading digits; `None` (NaN) without any.
fn parse_int(value: &str) -> Option<i64> {
    let rest = value.trim_start();
    let (negative, digits) = match rest.as_bytes().first() {
        Some(b'-') => (true, &rest[1..]),
        Some(b'+') => (false, &rest[1..]),
        _ => (false, rest),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    let number: i64 = digits[..end].parse().ok()?;
    Some(if negative { -number } else { number })
}

/// `GET /api/cache`: the response cache counters and setting (legacy also
/// reported the provider prompt cache, a trend and the idempotency layer,
/// which are not part of this cache).
pub async fn get_response_cache(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return cache_error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    Json(serde_json::json!({
        "semanticCache": control.response_cache_stats().await,
        "config": {"semanticCacheEnabled": control.response_cache_enabled().await},
    }))
    .into_response()
}

/// `DELETE /api/cache`: by model, by signature, older than `staleMs`, or
/// everything (with the counters); one scope per request.
pub async fn delete_response_cache(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<InvalidationQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return cache_error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    fn given(value: &Option<String>) -> Option<&str> {
        value.as_deref().filter(|value| !value.is_empty())
    }
    let (model, signature, stale) = (
        given(&query.model),
        given(&query.signature),
        given(&query.stale_ms),
    );
    if [model, signature, stale]
        .iter()
        .filter(|value| value.is_some())
        .count()
        > 1
    {
        return cache_error(
            StatusCode::BAD_REQUEST,
            "Only one invalidation parameter (model, signature, or staleMs) may be provided per request.",
        );
    }
    let unavailable = || {
        cache_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Response cache storage unavailable",
        )
    };
    if let Some(model) = model {
        return match control.invalidate_responses(Invalidation::Model(model)).await {
            Ok(removed) => Json(serde_json::json!({"ok": true, "invalidated": removed, "scope": "model", "model": model})).into_response(),
            Err(_) => unavailable(),
        };
    }
    if let Some(signature) = signature {
        return match control.invalidate_responses(Invalidation::Signature(signature)).await {
            Ok(removed) => Json(serde_json::json!({"ok": true, "invalidated": u64::from(removed > 0), "scope": "signature"})).into_response(),
            Err(_) => unavailable(),
        };
    }
    if let Some(stale) = stale {
        let Some(max_age) = parse_int(stale).filter(|age| *age > 0) else {
            return cache_error(
                StatusCode::BAD_REQUEST,
                "staleMs must be a positive integer (milliseconds).",
            );
        };
        let cutoff = now_unix_ms().saturating_sub(max_age);
        return match control.invalidate_responses(Invalidation::OlderThan(cutoff)).await {
            Ok(removed) => Json(serde_json::json!({"ok": true, "invalidated": removed, "scope": "stale", "maxAgeMs": max_age})).into_response(),
            Err(_) => unavailable(),
        };
    }
    match control.invalidate_responses(Invalidation::All).await {
        Ok(cleared) => Json(
            serde_json::json!({"ok": true, "cleared": cleared, "vectorCleared": 0, "scope": "all"}),
        )
        .into_response(),
        Err(_) => unavailable(),
    }
}

/// `GET /api/cache/entries`: a page of stored answers (never their body),
/// filtered by a signature or model substring and a model, sorted by one of
/// the legacy columns.
pub async fn list_response_cache_entries(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<EntriesQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return cache_error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let page = query
        .page
        .as_deref()
        .and_then(parse_int)
        .unwrap_or(1)
        .max(1);
    let limit = query
        .limit
        .as_deref()
        .and_then(parse_int)
        .unwrap_or(20)
        .clamp(1, 100);
    let column = match query.sort_by.as_deref().unwrap_or("created_at") {
        "expires_at" => "expires_at_unix_ms",
        "hit_count" => "hit_count",
        "tokens_saved" => "tokens_saved",
        "model" => "model",
        _ => "created_at_unix_ms",
    };
    let order = if query.sort_order.as_deref() == Some("asc") {
        "ASC"
    } else {
        "DESC"
    };
    let Some(pool) = control.0.database.sql_pool() else {
        return Json(serde_json::json!({"entries": [], "pagination": {"page": page, "limit": limit, "total": 0, "totalPages": 0}})).into_response();
    };
    let search = query.search.as_deref().filter(|search| !search.is_empty());
    let model = query.model.as_deref().filter(|model| !model.is_empty());
    let mut conditions = Vec::new();
    if search.is_some() {
        conditions.push("(instr(signature, $1) > 0 OR instr(model, $1) > 0)");
    }
    if model.is_some() {
        conditions.push(if search.is_some() {
            "model = $2"
        } else {
            "model = $1"
        });
    }
    let filter = if conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions.join(" AND "))
    };
    let bound = usize::from(search.is_some()) + usize::from(model.is_some());
    let count_sql = format!("SELECT COUNT(*) FROM redrouter_response_cache{filter}");
    let list_sql = format!(
        "SELECT signature, model, hit_count, tokens_saved, created_at_unix_ms, expires_at_unix_ms FROM redrouter_response_cache{filter} ORDER BY {column} {order}, signature ASC LIMIT ${} OFFSET ${}",
        bound + 1,
        bound + 2
    );
    let mut count = sqlx::query_scalar::<_, i64>(&count_sql);
    let mut list = sqlx::query(&list_sql);
    for value in [search, model].into_iter().flatten() {
        count = count.bind(value);
        list = list.bind(value);
    }
    let failed = || {
        cache_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Response cache storage unavailable",
        )
    };
    let Ok(total) = count.fetch_one(pool).await else {
        return failed();
    };
    let Ok(rows) = list
        .bind(limit)
        .bind((page - 1).saturating_mul(limit))
        .fetch_all(pool)
        .await
    else {
        return failed();
    };
    let iso = super::webhooks::iso_timestamp;
    let mut entries = Vec::with_capacity(rows.len());
    for row in &rows {
        let read = || -> Option<serde_json::Value> {
            let signature: String = row.try_get("signature").ok()?;
            Some(serde_json::json!({
                "id": signature,
                "signature": signature,
                "model": row.try_get::<String, _>("model").ok()?,
                "hit_count": row.try_get::<i64, _>("hit_count").ok()?,
                "tokens_saved": row.try_get::<i64, _>("tokens_saved").ok()?,
                "created_at": iso(row.try_get("created_at_unix_ms").ok()?),
                "expires_at": iso(row.try_get("expires_at_unix_ms").ok()?),
            }))
        };
        match read() {
            Some(entry) => entries.push(entry),
            None => return failed(),
        }
    }
    let pages = u64::try_from(total)
        .unwrap_or(0)
        .div_ceil(limit.unsigned_abs());
    Json(serde_json::json!({
        "entries": entries,
        "pagination": {"page": page, "limit": limit, "total": total, "totalPages": pages},
    }))
    .into_response()
}

/// `DELETE /api/cache/entries`: one entry by signature, or a model's.
pub async fn delete_response_cache_entries(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<EntriesQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return cache_error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let scope = match (
        query.signature.as_deref().filter(|value| !value.is_empty()),
        query.model.as_deref().filter(|value| !value.is_empty()),
    ) {
        (Some(signature), _) => Invalidation::Signature(signature),
        (None, Some(model)) => Invalidation::Model(model),
        (None, None) => {
            return cache_error(
                StatusCode::BAD_REQUEST,
                "Provide signature or model parameter",
            )
        }
    };
    match control.invalidate_responses(scope).await {
        Ok(deleted) => Json(serde_json::json!({"ok": true, "deleted": deleted})).into_response(),
        Err(_) => cache_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Response cache storage unavailable",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(bytes: usize, expires_at_unix_ms: i64) -> Entry {
        Entry {
            body: axum::body::Bytes::from(vec![b'x'; bytes]),
            tokens_saved: 0,
            expires_at_unix_ms,
        }
    }

    #[test]
    fn the_memory_tier_evicts_the_least_recently_used_and_expires_entries() {
        let mut lru = Lru::default();
        for index in 0..MEMORY_ENTRIES {
            lru.insert(format!("key-{index}"), entry(10, 1_000));
        }
        // Touch the oldest, so the second oldest is evicted next.
        assert!(lru.get("key-0", 0).is_some());
        lru.insert("newest".to_owned(), entry(10, 1_000));
        assert_eq!(lru.entries.len(), MEMORY_ENTRIES);
        assert!(lru.entries.contains_key("key-0"));
        assert!(!lru.entries.contains_key("key-1"));
        // Expired entries are gone on read.
        assert!(lru.get("key-2", 1_000).is_none());
        assert!(!lru.entries.contains_key("key-2"));
        // An entry over the byte limit is refused without evicting others.
        let before = lru.entries.len();
        lru.insert("huge".to_owned(), entry(MEMORY_BYTES + 1, 1_000));
        assert_eq!(lru.entries.len(), before);
        // The byte limit evicts as much as it takes.
        lru.insert("big".to_owned(), entry(MEMORY_BYTES - 100, 1_000));
        assert!(lru.bytes <= MEMORY_BYTES);
        assert!(lru.entries.contains_key("big"));
    }

    #[test]
    fn integers_parse_like_javascript_parse_int() {
        assert_eq!(parse_int("20"), Some(20));
        assert_eq!(parse_int("  7px"), Some(7));
        assert_eq!(parse_int("-3"), Some(-3));
        assert_eq!(parse_int("abc"), None);
        assert_eq!(parse_int(""), None);
    }

    #[test]
    fn saved_tokens_read_both_usage_spellings() {
        assert_eq!(
            tokens_saved(&serde_json::json!({"usage":{"prompt_tokens":3,"completion_tokens":4}})),
            7
        );
        assert_eq!(
            tokens_saved(&serde_json::json!({"usage":{"input_tokens":5,"output_tokens":1}})),
            6
        );
        assert_eq!(tokens_saved(&serde_json::json!({"choices":[]})), 0);
    }
}
