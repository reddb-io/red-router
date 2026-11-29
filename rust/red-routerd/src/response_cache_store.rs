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

    /// Legacy `getCachedResponse`: memory first, then SQLite (promoted to
    /// memory); a hit counts on the entry. A storage failure is a miss.
    pub(crate) async fn cached_response(&self, key: &str) -> Option<Entry> {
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
