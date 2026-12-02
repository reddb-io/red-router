//! The CCR (content-compression-retrieve) engine, ported from the legacy
//! `open-sse/services/compression/engines/ccr/{index,ccrQuery,protocolInstruction}.ts`
//! and pinned to `ccr_oracle.json`.
//!
//! A stacked step replaces a large text block (a string message or a `text`
//! part of a non-system message, never a tool output) with a short preamble
//! and `[CCR retrieve hash=<24hex> chars=<N>]`, and keeps the verbatim block
//! in a principal-scoped store (the client key id; blocks of one key are
//! invisible to another). It only runs for a caller whose `tools[]` carries
//! `omniroute_ccr_retrieve` (exactly, or as a separator-bounded trailing
//! segment of a gateway-namespaced name), and teaches that caller the marker
//! once with the `[CCR protocol]` system note. Retrievals feed back: each one
//! raises the block's minimum size by the ramp factor, and three stop its
//! compression.
//!
//! The store is bounded like the legacy one: 5,000 entries, 2 MiB per block,
//! 16 MiB per principal and 64 MiB in all, a TTL of a day by default (60 s to
//! seven days), least-recently-used eviction (the storing principal's blocks
//! first) and per-principal lifecycle counters.
//!
//! The map is the hot cache over a durable SQLite tier (legacy
//! `src/lib/db/ccrBlocks.ts`, `redrouter_ccr_blocks`, imported from the
//! legacy `ccr_blocks` at cutover): a new block of at most 512 KiB is written
//! off the request path, an expired or deleted block is removed (a capacity
//! eviction keeps its row), and a retrieve that misses the map reads the row
//! back and re-admits it under the same budgets (serving it from the row when
//! it no longer fits). Writes, deletes and reads share one FIFO queue so a
//! read never overtakes a delete; at most 1,000 writes wait, past which new
//! blocks stay memory only. `COMPRESSION_CCR_DURABLE_STORE=false` keeps the
//! store memory only. Deliberate differences:
//! lengths count UTF-16 units as the legacy does, but a 200-unit preamble that
//! would split a surrogate pair stops before it; and the grep mode's
//! catastrophic-backtracking check approximates the legacy `safe-regex` (star
//! height at most one, at most 25 quantifiers; a pattern it cannot parse is left
//! to the compiler, which refuses it as an invalid pattern).

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use tokio::sync::{mpsc, oneshot};

pub(crate) const MAX_ENTRIES: usize = 5_000;
pub(crate) const MAX_BLOCK_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_PRINCIPAL_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_GLOBAL_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const DEFAULT_TTL_SECONDS: i64 = 24 * 60 * 60;
pub(crate) const MAX_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;
pub(crate) const MAX_MCP_FULL_BYTES: usize = 256 * 1024;
/// Legacy `DEFAULT_CCR_CONFIG.minChars`.
pub(crate) const DEFAULT_MIN_CHARS: u32 = 600;
/// Legacy `DEFAULT_CCR_CONFIG.retrievalRampFactor`.
pub(crate) const DEFAULT_RAMP_FACTOR: u32 = 2;
const RETRIEVAL_THRESHOLD: u64 = 3;
const MARKER_PREAMBLE_UNITS: usize = 200;
const MAX_RANGE_LINES: f64 = 10_000.0;
const MAX_GREP_MATCHES: usize = 1_000;
const MAX_PATTERN_UNITS: usize = 512;
const SAFE_REGEX_REPETITIONS: usize = 25;
const ANON: &str = "__anon__";
const TOOL_NAME: &str = "omniroute_ccr_retrieve";
const TOOL_NAME_SEPARATORS: [&str; 4] = ["__", ".", "/", ":"];
const SENTINEL: &str = "[CCR protocol]";
pub(crate) const PROTOCOL_INSTRUCTION: &str = "[CCR protocol] This conversation uses content-compression-retrieve (CCR). When you see a marker like `[CCR retrieve hash=<24hex> chars=N]` in a message, it means the full original text (N characters) was stored and replaced with this marker to save space \u{2014} call the `omniroute_ccr_retrieve` tool with that hash to get the original text back verbatim. Copy the hash EXACTLY as written \u{2014} all 24 hexadecimal characters, never truncated, abbreviated, or reformatted \u{2014} a single wrong character will make the retrieval fail. If you instead see a marker like `[dedup:ref sha=...]`, it means that content already appeared earlier in this conversation \u{2014} look back in the message history for it; do NOT call omniroute_ccr_retrieve for a dedup reference.";

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, units)` over UTF-16 units, never splitting a pair.
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, character) in text.char_indices() {
        used += character.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

fn js_space(character: char) -> bool {
    (character.is_whitespace() && character != '\u{85}') || character == '\u{feff}'
}

/// The 24-hex content hash (SHA-256 prefix) the marker carries.
pub(crate) fn hash_content(text: &str) -> String {
    let mut hex = hex::encode(Sha256::digest(text.as_bytes()));
    hex.truncate(24);
    hex
}

/// The current time in Unix milliseconds.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// A map that keeps insertion order, moved to the back on use (the legacy
/// `Map` delete-then-set idiom).
struct Ordered<V> {
    next: u64,
    entries: HashMap<String, (u64, V)>,
    order: BTreeMap<u64, String>,
}

impl<V> Default for Ordered<V> {
    fn default() -> Self {
        Self {
            next: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }
}

impl<V> Ordered<V> {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.entries.get(key).map(|(_, value)| value)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.entries.get_mut(key).map(|(_, value)| value)
    }

    /// Insert at the back, replacing (and moving) an existing value.
    fn insert(&mut self, key: String, value: V) {
        self.remove(&key);
        let sequence = self.next;
        self.next += 1;
        self.order.insert(sequence, key.clone());
        self.entries.insert(key, (sequence, value));
    }

    fn remove(&mut self, key: &str) -> Option<V> {
        let (sequence, value) = self.entries.remove(key)?;
        self.order.remove(&sequence);
        Some(value)
    }

    fn move_back(&mut self, key: &str) {
        if let Some(value) = self.remove(key) {
            self.insert(key.to_owned(), value);
        }
    }

    fn first_key(&self) -> Option<String> {
        self.order.values().next().cloned()
    }

    fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.order
            .values()
            .filter_map(|key| self.entries.get(key).map(|(_, value)| (key, value)))
    }
}

#[derive(Clone, Debug)]
struct Entry {
    hash: String,
    principal: String,
    content: String,
    bytes: usize,
    chars: usize,
    lines: usize,
    content_type: String,
    source: &'static str,
    created_at: i64,
    last_accessed_at: i64,
    expires_at: i64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Lifecycle {
    expired: u64,
    capacity: u64,
    rejected: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Eviction {
    Expired,
    Capacity,
}

/// What a store call did (legacy `StoreCcrBlockResult`). The hash, metadata
/// and reason are what the MCP store tool answers.
#[derive(Debug, PartialEq)]
pub(crate) enum Stored {
    Stored { hash: String, metadata: Value },
    Rejected { reason: &'static str },
}

impl Stored {
    #[cfg(test)]
    fn to_value(&self, text: &str) -> Value {
        match self {
            Self::Stored { hash, metadata } => {
                json!({"stored": true, "hash": hash, "metadata": metadata})
            }
            Self::Rejected { reason } => {
                json!({"stored": false, "hash": hash_content(text), "reason": reason})
            }
        }
    }
}

/// How a block is stored (legacy `StoreCcrBlockOptions`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StoreOptions<'a> {
    pub(crate) content_type: Option<&'a str>,
    /// `compression` (the engine) or `mcp` (the store tool).
    pub(crate) source: Option<&'static str>,
    pub(crate) ttl_seconds: Option<f64>,
}

/// The principal-scoped, bounded block store.
#[derive(Default)]
pub(crate) struct Store {
    entries: Ordered<Entry>,
    retrievals: Ordered<u64>,
    principal_bytes: HashMap<String, usize>,
    total_bytes: usize,
    lifecycle: HashMap<String, Lifecycle>,
}

/// The process-wide store (the legacy module-level map).
static STORE: LazyLock<Mutex<Store>> = LazyLock::new(|| Mutex::new(Store::default()));

/// Run `work` on the process-wide store.
pub(crate) fn with_store<R>(work: impl FnOnce(&mut Store) -> R) -> R {
    let mut store = STORE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    work(&mut store)
}

fn store_key(hash: &str, principal: Option<&str>) -> String {
    format!("{} {hash}", principal.unwrap_or(ANON))
}

fn normalize_ttl(value: Option<f64>) -> i64 {
    match value {
        Some(value) if value.is_finite() => {
            value.floor().clamp(60.0, MAX_TTL_SECONDS as f64) as i64
        }
        _ => DEFAULT_TTL_SECONDS,
    }
}

impl Store {
    fn metadata(&self, entry: &Entry) -> Value {
        json!({
            "hash": entry.hash,
            "bytes": entry.bytes,
            "chars": entry.chars,
            "lines": entry.lines,
            "contentType": entry.content_type,
            "source": entry.source,
            "createdAt": entry.created_at,
            "lastAccessedAt": entry.last_accessed_at,
            "expiresAt": entry.expires_at,
            "retrievalCount": self
                .retrievals
                .get(&store_key(&entry.hash, Some(&entry.principal)))
                .copied()
                .unwrap_or(0),
        })
    }

    fn principal_bytes(&self, principal: &str) -> usize {
        self.principal_bytes.get(principal).copied().unwrap_or(0)
    }

    fn remove_entry(&mut self, key: &str, reason: Option<Eviction>) -> bool {
        let Some(entry) = self.entries.remove(key) else {
            return false;
        };
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        let remaining = self
            .principal_bytes(&entry.principal)
            .saturating_sub(entry.bytes);
        if remaining == 0 {
            self.principal_bytes.remove(&entry.principal);
        } else {
            self.principal_bytes
                .insert(entry.principal.clone(), remaining);
        }
        let counters = self.lifecycle.entry(entry.principal.clone()).or_default();
        match reason {
            Some(Eviction::Expired) => {
                counters.expired += 1;
                // Expiry finishes a block; a capacity eviction keeps its row.
                forget_durable(&entry.principal, &entry.hash);
            }
            Some(Eviction::Capacity) => counters.capacity += 1,
            None => {}
        }
        true
    }

    fn purge_expired(&mut self, now: i64) {
        let expired: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.expires_at <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            self.remove_entry(&key, Some(Eviction::Expired));
        }
    }

    fn active(&mut self, key: &str, now: i64) -> bool {
        match self.entries.get(key) {
            None => false,
            Some(entry) if entry.expires_at <= now => {
                self.remove_entry(key, Some(Eviction::Expired));
                false
            }
            Some(_) => true,
        }
    }

    fn evict_oldest(&mut self, owner: Option<&str>) -> bool {
        let key = self
            .entries
            .iter()
            .find(|(_, entry)| owner.is_none_or(|owner| entry.principal == owner))
            .map(|(key, _)| key.clone());
        key.is_some_and(|key| self.remove_entry(&key, Some(Eviction::Capacity)))
    }

    fn fits_principal(&mut self, owner: &str, bytes: usize) -> bool {
        while self.principal_bytes(owner) + bytes > MAX_PRINCIPAL_BYTES
            && self.evict_oldest(Some(owner))
        {}
        self.principal_bytes(owner) + bytes <= MAX_PRINCIPAL_BYTES
    }

    /// Legacy `enforceGlobalBudget`: the storing principal's own blocks go
    /// first, then anyone's.
    fn fits_global(&mut self, owner: &str, bytes: usize) -> bool {
        while self.entries.len() >= MAX_ENTRIES || self.total_bytes + bytes > MAX_GLOBAL_BYTES {
            if self.evict_oldest(Some(owner)) || self.evict_oldest(None) {
                continue;
            }
            break;
        }
        self.total_bytes + bytes <= MAX_GLOBAL_BYTES
    }

    fn reject(&mut self, owner: &str, reason: &'static str) -> Stored {
        self.lifecycle.entry(owner.to_owned()).or_default().rejected += 1;
        Stored::Rejected { reason }
    }

    /// Legacy `tryStoreBlock`.
    pub(crate) fn try_store(
        &mut self,
        text: &str,
        principal: Option<&str>,
        options: StoreOptions<'_>,
        now: i64,
    ) -> Stored {
        let hash = hash_content(text);
        let owner = principal.unwrap_or(ANON);
        let key = store_key(&hash, principal);
        self.purge_expired(now);
        let ttl = normalize_ttl(options.ttl_seconds);
        if let Some(existing) = self.entries.get_mut(&key) {
            existing.last_accessed_at = now;
            existing.expires_at = now + ttl * 1000;
            self.entries.move_back(&key);
            let metadata = self.entries.get(&key).map(|entry| self.metadata(entry));
            return Stored::Stored {
                hash,
                metadata: metadata.unwrap_or(Value::Null),
            };
        }
        let bytes = text.len();
        if bytes > MAX_BLOCK_BYTES {
            return self.reject(owner, "block_too_large");
        }
        if !self.fits_principal(owner, bytes) {
            return self.reject(owner, "principal_budget_exceeded");
        }
        if !self.fits_global(owner, bytes) {
            return self.reject(owner, "global_budget_exceeded");
        }
        let content_type = options
            .content_type
            .map(|value| utf16_prefix(crate::cursor_proto::js_trim(value), 128))
            .filter(|value| !value.is_empty())
            .unwrap_or("text/plain");
        let entry = Entry {
            hash: hash.clone(),
            principal: owner.to_owned(),
            content: text.to_owned(),
            bytes,
            chars: utf16_len(text),
            lines: if text.is_empty() {
                0
            } else {
                text.split('\n').count()
            },
            content_type: content_type.to_owned(),
            source: options.source.unwrap_or("compression"),
            created_at: now,
            last_accessed_at: now,
            expires_at: now + ttl * 1000,
        };
        let metadata = self.metadata(&entry);
        if bytes <= MAX_DURABLE_BLOCK_BYTES {
            defer_durable(DurableOp::Persist(Box::new(entry.clone())), true);
        }
        self.entries.insert(key, entry);
        self.total_bytes += bytes;
        self.principal_bytes
            .insert(owner.to_owned(), self.principal_bytes(owner) + bytes);
        Stored::Stored { hash, metadata }
    }

    /// Legacy `rehydrateEntry`: a block read back from the durable tier
    /// joins the map when it still fits the budgets.
    fn readmit(&mut self, entry: Entry) {
        let key = store_key(&entry.hash, Some(&entry.principal));
        if self.entries.get(&key).is_some() {
            return;
        }
        let owner = entry.principal.clone();
        if self.fits_principal(&owner, entry.bytes) && self.fits_global(&owner, entry.bytes) {
            self.total_bytes += entry.bytes;
            self.principal_bytes
                .insert(owner.clone(), self.principal_bytes(&owner) + entry.bytes);
            self.entries.insert(key, entry);
        }
    }

    /// Legacy `retrieveBlock`: the verbatim block of this principal.
    pub(crate) fn retrieve(
        &mut self,
        hash: &str,
        principal: Option<&str>,
        now: i64,
    ) -> Option<String> {
        let key = store_key(hash, principal);
        if !self.active(&key, now) {
            return None;
        }
        let entry = self.entries.get_mut(&key)?;
        entry.last_accessed_at = now;
        let content = entry.content.clone();
        self.entries.move_back(&key);
        Some(content)
    }

    /// Legacy `recordRetrieval`.
    pub(crate) fn record_retrieval(&mut self, hash: &str, principal: Option<&str>) {
        let key = store_key(hash, principal);
        let count = self.retrievals.get(&key).copied().unwrap_or(0) + 1;
        if self.retrievals.get(&key).is_none() && self.retrievals.len() >= MAX_ENTRIES {
            if let Some(oldest) = self.retrievals.first_key() {
                self.retrievals.remove(&oldest);
            }
        }
        self.retrievals.insert(key, count);
    }

    /// Legacy `effectiveMinChars`: each retrieval below the threshold raises
    /// the minimum linearly; at the threshold the block is never compressed.
    fn effective_min_chars(
        &self,
        base: f64,
        hash: &str,
        principal: Option<&str>,
        ramp: f64,
    ) -> f64 {
        let count = self
            .retrievals
            .get(&store_key(hash, principal))
            .copied()
            .unwrap_or(0);
        if count >= RETRIEVAL_THRESHOLD {
            return f64::INFINITY;
        }
        if count == 0 || ramp <= 1.0 {
            return base;
        }
        (base * (1.0 + (ramp - 1.0) * count as f64) + 0.5).floor()
    }

    /// Legacy `inspectCcrBlock`.
    // Served by the MCP CCR tools.
    pub(crate) fn inspect(
        &mut self,
        hash: &str,
        principal: Option<&str>,
        now: i64,
    ) -> Option<Value> {
        let key = store_key(hash, principal);
        if !self.active(&key, now) {
            return None;
        }
        self.entries.get(&key).map(|entry| self.metadata(entry))
    }

    /// Legacy `listCcrBlocks`: newest first, `limit` 1 to 100 (25).
    // Served by the MCP CCR tools.
    pub(crate) fn list(
        &mut self,
        principal: Option<&str>,
        offset: Option<f64>,
        limit: Option<f64>,
        now: i64,
    ) -> Value {
        self.purge_expired(now);
        let owner = principal.unwrap_or(ANON);
        let offset = offset.unwrap_or(0.0).floor().max(0.0) as usize;
        let limit = limit.unwrap_or(25.0).floor().clamp(1.0, 100.0) as usize;
        let mut all: Vec<Value> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.principal == owner)
            .map(|(_, entry)| self.metadata(entry))
            .collect();
        all.reverse();
        let total = all.len();
        json!({
            "entries": all.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),
            "total": total,
            "offset": offset,
            "limit": limit,
            "hasMore": offset + limit < total,
        })
    }

    /// Legacy `deleteCcrBlock`.
    // Served by the MCP CCR tools.
    pub(crate) fn delete(&mut self, hash: &str, principal: Option<&str>) -> bool {
        let removed = self.remove_entry(&store_key(hash, principal), None);
        // An explicit delete reaches the durable tier too, or the next
        // retrieve would bring the block back.
        forget_durable(principal.unwrap_or(ANON), hash);
        removed
    }

    /// Legacy `getCcrStoreStats`.
    // Served by the MCP CCR tools.
    pub(crate) fn stats(&mut self, principal: Option<&str>, now: i64) -> Value {
        self.purge_expired(now);
        let owner = principal.unwrap_or(ANON);
        let (entries, bytes) = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.principal == owner)
            .fold((0usize, 0usize), |(count, bytes), (_, entry)| {
                (count + 1, bytes + entry.bytes)
            });
        let lifecycle = self.lifecycle.get(owner).copied().unwrap_or_default();
        json!({
            "storage": "memory",
            "entries": entries,
            "bytes": bytes,
            "limits": {
                "maxEntries": MAX_ENTRIES,
                "maxBlockBytes": MAX_BLOCK_BYTES,
                "maxPrincipalBytes": MAX_PRINCIPAL_BYTES,
                "maxGlobalBytes": MAX_GLOBAL_BYTES,
                "defaultTtlSeconds": DEFAULT_TTL_SECONDS,
                "maxTtlSeconds": MAX_TTL_SECONDS,
                "maxMcpFullBytes": MAX_MCP_FULL_BYTES,
            },
            "lifecycle": {
                "expiredEvictions": lifecycle.expired,
                "capacityEvictions": lifecycle.capacity,
                "rejectedStores": lifecycle.rejected,
            },
        })
    }

    /// Legacy `handleCcrRetrieve`: the block (or the query over it) for its
    /// owner; a found block counts a retrieval whatever the query returns.
    // Served by the MCP CCR tools.
    pub(crate) fn handle_retrieve(
        &mut self,
        args: &Value,
        principal: Option<&str>,
        now: i64,
    ) -> Result<String, String> {
        let Some(hash) = args
            .get("hash")
            .and_then(Value::as_str)
            .filter(|hash| !hash.is_empty())
        else {
            return Err("hash parameter is required and must be a string".to_owned());
        };
        let Some(block) = self.retrieve(hash, principal, now) else {
            return Err(format!(
                "CCR block not found for hash={hash}. The block may have expired or the hash is invalid."
            ));
        };
        self.record_retrieval(hash, principal);
        match args.get("mode").and_then(Value::as_str) {
            None | Some("") | Some("full") => Ok(block),
            Some(_) => query_block(&block, args),
        }
    }
}

/// `[CCR retrieve hash=<hash> chars=<N>]`.
// ---------------------------------------------------------------------------
// The durable tier (legacy `src/lib/db/ccrBlocks.ts`)
// ---------------------------------------------------------------------------

pub(crate) const CREATE_BLOCKS: &str = "CREATE TABLE IF NOT EXISTS redrouter_ccr_blocks (principal_id TEXT NOT NULL, hash TEXT NOT NULL, content TEXT NOT NULL, bytes INTEGER NOT NULL, chars INTEGER NOT NULL, lines INTEGER NOT NULL, content_type TEXT NOT NULL DEFAULT 'text/plain', source TEXT NOT NULL DEFAULT 'compression', created_at INTEGER NOT NULL, last_accessed_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, PRIMARY KEY (principal_id, hash))";
pub(crate) const CREATE_BLOCKS_EXPIRY_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_ccr_blocks_expires ON redrouter_ccr_blocks (expires_at)";
/// Legacy `MAX_DURABLE_BLOCK_BYTES`: larger blocks stay memory only.
pub(crate) const MAX_DURABLE_BLOCK_BYTES: usize = 512 * 1024;
/// Legacy `MAX_PENDING_DURABLE_WRITES`.
const MAX_PENDING_DURABLE_WRITES: usize = 1_000;
/// Legacy `PRUNE_EVERY_N_WRITES`.
const PRUNE_EVERY_N_WRITES: u32 = 200;
/// The legacy switch that keeps the store memory only.
const DURABLE_SWITCH: &str = "COMPRESSION_CCR_DURABLE_STORE";

/// One queued durable operation (legacy `deferDurable`).
enum DurableOp {
    Persist(Box<Entry>),
    Delete {
        principal: String,
        hash: String,
    },
    Touch {
        principal: String,
        hash: String,
        at: i64,
    },
    Load {
        principal: String,
        hash: String,
        now: i64,
        reply: oneshot::Sender<Option<Entry>>,
    },
}

static DURABLE: Mutex<Option<mpsc::UnboundedSender<DurableOp>>> = Mutex::new(None);
static PENDING_DURABLE: AtomicUsize = AtomicUsize::new(0);
static DURABLE_WARNED: AtomicBool = AtomicBool::new(false);

fn durable_sender() -> Option<mpsc::UnboundedSender<DurableOp>> {
    DURABLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Queue a durable operation; a droppable write is dropped under backpressure
/// (the block stays in the map, and the client stores it again).
fn defer_durable(op: DurableOp, droppable: bool) {
    let Some(sender) = durable_sender() else {
        return;
    };
    if droppable && PENDING_DURABLE.load(Ordering::Relaxed) >= MAX_PENDING_DURABLE_WRITES {
        return;
    }
    PENDING_DURABLE.fetch_add(1, Ordering::Relaxed);
    if sender.send(op).is_err() {
        PENDING_DURABLE.fetch_sub(1, Ordering::Relaxed);
    }
}

fn forget_durable(principal: &str, hash: &str) {
    defer_durable(
        DurableOp::Delete {
            principal: principal.to_owned(),
            hash: hash.to_owned(),
        },
        false,
    );
}

fn warn_durable(operation: &str) {
    if !DURABLE_WARNED.swap(true, Ordering::Relaxed) {
        eprintln!("Rust CCR durable {operation} failed");
    }
}

/// Back the store with SQLite (legacy `durableTierEnabled`); the latest
/// database attached wins.
pub(crate) fn attach_durable(pool: sqlx::AnyPool) {
    if std::env::var(DURABLE_SWITCH).is_ok_and(|value| value == "false") {
        return;
    }
    let (sender, receiver) = mpsc::unbounded_channel();
    *DURABLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sender);
    tokio::spawn(run_durable(pool, receiver));
}

async fn run_durable(pool: sqlx::AnyPool, mut receiver: mpsc::UnboundedReceiver<DurableOp>) {
    let mut writes = 0;
    while let Some(op) = receiver.recv().await {
        PENDING_DURABLE.fetch_sub(1, Ordering::Relaxed);
        match op {
            DurableOp::Persist(entry) => {
                if persist(&pool, &entry).await.is_err() {
                    warn_durable("persist");
                }
                writes += 1;
                if writes >= PRUNE_EVERY_N_WRITES {
                    writes = 0;
                    if sqlx::query("DELETE FROM redrouter_ccr_blocks WHERE expires_at <= $1")
                        .bind(now_ms())
                        .execute(&pool)
                        .await
                        .is_err()
                    {
                        warn_durable("prune");
                    }
                }
            }
            DurableOp::Delete { principal, hash } => {
                if delete_row(&pool, &principal, &hash).await.is_err() {
                    warn_durable("delete");
                }
            }
            DurableOp::Touch {
                principal,
                hash,
                at,
            } => {
                if sqlx::query("UPDATE redrouter_ccr_blocks SET last_accessed_at = $1 WHERE principal_id = $2 AND hash = $3")
                    .bind(at)
                    .bind(&principal)
                    .bind(&hash)
                    .execute(&pool)
                    .await
                    .is_err()
                {
                    warn_durable("touch");
                }
            }
            DurableOp::Load {
                principal,
                hash,
                now,
                reply,
            } => {
                let loaded = load(&pool, &principal, &hash, now).await;
                if loaded.is_err() {
                    warn_durable("load");
                }
                let _ = reply.send(loaded.ok().flatten());
            }
        }
    }
}

async fn persist(pool: &sqlx::AnyPool, entry: &Entry) -> Result<(), sqlx::Error> {
    let number = |value: usize| i64::try_from(value).unwrap_or(i64::MAX);
    sqlx::query("INSERT OR REPLACE INTO redrouter_ccr_blocks (principal_id, hash, content, bytes, chars, lines, content_type, source, created_at, last_accessed_at, expires_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)")
        .bind(&entry.principal)
        .bind(&entry.hash)
        .bind(&entry.content)
        .bind(number(entry.bytes))
        .bind(number(entry.chars))
        .bind(number(entry.lines))
        .bind(&entry.content_type)
        .bind(entry.source)
        .bind(entry.created_at)
        .bind(entry.last_accessed_at)
        .bind(entry.expires_at)
        .execute(pool)
        .await
        .map(|_| ())
}

async fn delete_row(pool: &sqlx::AnyPool, principal: &str, hash: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM redrouter_ccr_blocks WHERE principal_id = $1 AND hash = $2")
        .bind(principal)
        .bind(hash)
        .execute(pool)
        .await
        .map(|_| ())
}

/// Legacy `loadCcrBlock`: an expired row is deleted and reads as a miss.
async fn load(
    pool: &sqlx::AnyPool,
    principal: &str,
    hash: &str,
    now: i64,
) -> Result<Option<Entry>, sqlx::Error> {
    use sqlx::Row;
    let Some(row) = sqlx::query("SELECT content, bytes, chars, lines, content_type, source, created_at, expires_at FROM redrouter_ccr_blocks WHERE principal_id = $1 AND hash = $2")
        .bind(principal)
        .bind(hash)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let expires_at: i64 = row.try_get("expires_at")?;
    if expires_at <= now {
        delete_row(pool, principal, hash).await?;
        return Ok(None);
    }
    let size = |column: &str| -> Result<usize, sqlx::Error> {
        Ok(usize::try_from(row.try_get::<i64, _>(column)?).unwrap_or(0))
    };
    let source: String = row.try_get("source")?;
    Ok(Some(Entry {
        hash: hash.to_owned(),
        principal: principal.to_owned(),
        content: row.try_get("content")?,
        bytes: size("bytes")?,
        chars: size("chars")?,
        lines: size("lines")?,
        content_type: row.try_get("content_type")?,
        source: if source == "mcp" {
            "mcp"
        } else {
            "compression"
        },
        created_at: row.try_get("created_at")?,
        last_accessed_at: now,
        expires_at,
    }))
}

/// Read a block the map no longer holds back from the durable tier, behind
/// every queued write, and re-admit it.
async fn rehydrate(hash: &str, principal: Option<&str>, now: i64) -> Option<String> {
    let sender = durable_sender()?;
    let owner = principal.unwrap_or(ANON).to_owned();
    let (reply, answer) = oneshot::channel();
    PENDING_DURABLE.fetch_add(1, Ordering::Relaxed);
    let op = DurableOp::Load {
        principal: owner.clone(),
        hash: hash.to_owned(),
        now,
        reply,
    };
    if sender.send(op).is_err() {
        PENDING_DURABLE.fetch_sub(1, Ordering::Relaxed);
        return None;
    }
    let entry = answer.await.ok()??;
    let content = entry.content.clone();
    with_store(|store| store.readmit(entry));
    defer_durable(
        DurableOp::Touch {
            principal: owner,
            hash: hash.to_owned(),
            at: now,
        },
        false,
    );
    Some(content)
}

/// Legacy `retrieveBlock` with its durable fallback.
pub(crate) async fn retrieve_durable(
    hash: &str,
    principal: Option<&str>,
    now: i64,
) -> Option<String> {
    if let Some(block) = with_store(|store| store.retrieve(hash, principal, now)) {
        return Some(block);
    }
    rehydrate(hash, principal, now).await
}

pub(crate) fn marker(hash: &str, chars: usize) -> String {
    format!("[CCR retrieve hash={hash} chars={chars}]")
}

/// Legacy `queryBlock`: `head`/`tail` (`n`), `lines` (1-indexed `start` and
/// `end`), `grep` (`pattern`, `unique`) or `stats` over a block.
pub(crate) fn query_block(text: &str, query: &Value) -> Result<String, String> {
    let mode = query.get("mode").and_then(Value::as_str).unwrap_or("full");
    if mode == "full" {
        return Ok(text.to_owned());
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let number = |name: &str| query.get(name).and_then(Value::as_f64);
    let count = |name: &str| {
        number(name)
            .filter(|n| n.is_finite() && *n >= 1.0)
            .map(|n| n.floor().min(MAX_RANGE_LINES) as usize)
    };
    match mode {
        "head" => {
            let n = count("n").ok_or("head requires a positive 'n'")?;
            Ok(lines[..n.min(lines.len())].join("\n"))
        }
        "tail" => {
            let n = count("n").ok_or("tail requires a positive 'n'")?;
            Ok(lines[lines.len().saturating_sub(n)..].join("\n"))
        }
        "lines" => {
            let (Some(start), Some(end)) = (number("start"), number("end")) else {
                return Err("lines requires positive 'start' and 'end' (1-indexed)".to_owned());
            };
            if start < 1.0 || end < 1.0 {
                return Err("lines requires positive 'start' and 'end' (1-indexed)".to_owned());
            }
            if start > end {
                return Err("lines: 'start' must be <= 'end'".to_owned());
            }
            let from = ((start - 1.0).trunc() as usize).min(lines.len());
            let to = (end.min(lines.len() as f64).trunc() as usize).min(lines.len());
            Ok(if from < to {
                lines[from..to].join("\n")
            } else {
                String::new()
            })
        }
        "grep" => {
            let pattern = query
                .get("pattern")
                .and_then(Value::as_str)
                .filter(|pattern| !pattern.is_empty())
                .ok_or("grep requires a 'pattern'")?;
            if utf16_len(pattern) > MAX_PATTERN_UNITS {
                return Err(format!("pattern exceeds {MAX_PATTERN_UNITS} chars"));
            }
            if !safe_regex(pattern) {
                return Err("pattern rejected: potentially catastrophic backtracking".to_owned());
            }
            let regex = regress::Regex::new(pattern).map_err(|_| "invalid regex pattern")?;
            let mut matched: Vec<&str> = Vec::new();
            let mut truncated = false;
            for line in &lines {
                if regex.find(line).is_some() {
                    matched.push(line);
                    if matched.len() >= MAX_GREP_MATCHES {
                        truncated = true;
                        break;
                    }
                }
            }
            if query.get("unique").and_then(Value::as_bool) == Some(true) {
                let mut seen = std::collections::HashSet::new();
                matched.retain(|line| seen.insert(*line));
            }
            let body = matched.join("\n");
            Ok(if truncated {
                format!("{body}\n\u{2026}[truncated at {MAX_GREP_MATCHES} matches]")
            } else {
                body
            })
        }
        "stats" => Ok(format!(
            "{{\"lines\":{},\"chars\":{},\"bytes\":{}}}",
            lines.len(),
            utf16_len(text),
            text.len()
        )),
        other => Err(format!("unknown mode: {other}")),
    }
}

/// An approximation of the legacy `safe-regex` check: no quantifier applies
/// to something already quantified (star height at most one) and there are at
/// most 25 quantifiers. A pattern this scan cannot follow passes, so the
/// compiler refuses it as invalid.
fn safe_regex(pattern: &str) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    // The deepest quantifier nesting inside each open group.
    let mut groups: Vec<u32> = vec![0];
    // The star height of the last atom; none where a quantifier is invalid.
    let mut last: Option<u32> = None;
    let mut repetitions = 0;
    let mut index = 0;
    while index < chars.len() {
        let character = chars[index];
        let quantified = match character {
            '\\' => {
                if index + 1 >= chars.len() {
                    return true;
                }
                index += 2;
                last = Some(0);
                continue;
            }
            '[' => {
                let mut cursor = index + 1;
                if chars.get(cursor) == Some(&'^') {
                    cursor += 1;
                }
                loop {
                    match chars.get(cursor) {
                        None => return true,
                        Some('\\') => cursor += 2,
                        Some(']') => break,
                        Some(_) => cursor += 1,
                    }
                }
                index = cursor + 1;
                last = Some(0);
                continue;
            }
            '(' => {
                groups.push(0);
                index += 1;
                if chars.get(index) == Some(&'?') {
                    index += 1;
                    match chars.get(index) {
                        Some(':' | '=' | '!') => index += 1,
                        Some('<') => {
                            index += 1;
                            if matches!(chars.get(index), Some('=' | '!')) {
                                index += 1;
                            } else {
                                while chars.get(index).is_some_and(|c| *c != '>') {
                                    index += 1;
                                }
                                if index >= chars.len() {
                                    return true;
                                }
                                index += 1;
                            }
                        }
                        _ => return true,
                    }
                }
                last = None;
                continue;
            }
            ')' => {
                if groups.len() < 2 {
                    return true;
                }
                let inner = groups.pop().unwrap_or(0);
                if let Some(parent) = groups.last_mut() {
                    *parent = (*parent).max(inner);
                }
                index += 1;
                last = Some(inner);
                continue;
            }
            '*' | '+' | '?' => {
                index += 1;
                true
            }
            '{' => {
                let mut cursor = index + 1;
                let digits_start = cursor;
                while chars.get(cursor).is_some_and(char::is_ascii_digit) {
                    cursor += 1;
                }
                let mut valid = cursor > digits_start;
                if valid && chars.get(cursor) == Some(&',') {
                    cursor += 1;
                    while chars.get(cursor).is_some_and(char::is_ascii_digit) {
                        cursor += 1;
                    }
                }
                valid = valid && chars.get(cursor) == Some(&'}');
                if valid {
                    index = cursor + 1;
                    true
                } else {
                    index += 1;
                    last = Some(0);
                    continue;
                }
            }
            '|' | '^' | '$' => {
                index += 1;
                last = None;
                continue;
            }
            _ => {
                index += 1;
                last = Some(0);
                continue;
            }
        };
        if quantified {
            let Some(height) = last else {
                return true;
            };
            let height = height + 1;
            repetitions += 1;
            if height > 1 || repetitions > SAFE_REGEX_REPETITIONS {
                return false;
            }
            if let Some(group) = groups.last_mut() {
                *group = (*group).max(height);
            }
            // A lazy marker belongs to the quantifier.
            if chars.get(index) == Some(&'?') {
                index += 1;
            }
            last = None;
        }
    }
    true
}

/// Legacy `callerSupportsCcrRetrieve`: a tool named `omniroute_ccr_retrieve`,
/// flat or nested under `function`, or a separator-bounded trailing segment.
pub(crate) fn caller_can_retrieve(body: &Value) -> bool {
    let matches = |name: Option<&str>| {
        name.is_some_and(|name| {
            name == TOOL_NAME
                || TOOL_NAME_SEPARATORS
                    .iter()
                    .any(|separator| name.ends_with(&format!("{separator}{TOOL_NAME}")))
        })
    };
    body.get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|tool| {
                matches(tool.get("name").and_then(Value::as_str))
                    || matches(
                        tool.get("function")
                            .and_then(|function| function.get("name"))
                            .and_then(Value::as_str),
                    )
            })
        })
}

fn carries_sentinel(message: &Value) -> bool {
    match message.get("content") {
        Some(Value::String(text)) => text.contains(SENTINEL),
        Some(Value::Array(parts)) => parts.iter().any(|part| {
            part.get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains(SENTINEL))
        }),
        _ => false,
    }
}

/// The engine's settings (legacy `ccr` detail config, `normalizeCcrConfig`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EngineOptions {
    pub(crate) min_chars: f64,
    pub(crate) ramp_factor: f64,
}

impl Store {
    fn replace(
        &mut self,
        text: &str,
        options: &EngineOptions,
        principal: Option<&str>,
        now: i64,
    ) -> Option<String> {
        let units = utf16_len(text);
        if (units as f64) < options.min_chars {
            return None;
        }
        let hash = hash_content(text);
        if (units as f64)
            < self.effective_min_chars(options.min_chars, &hash, principal, options.ramp_factor)
        {
            return None;
        }
        let preamble = utf16_prefix(text, MARKER_PREAMBLE_UNITS).trim_end_matches(js_space);
        let replacement = format!("{preamble}\u{2026} {}", marker(&hash, units));
        if utf16_len(&replacement) >= units {
            return None;
        }
        let options = StoreOptions {
            source: Some("compression"),
            ..StoreOptions::default()
        };
        match self.try_store(text, principal, options, now) {
            Stored::Stored { .. } => Some(replacement),
            Stored::Rejected { .. } => None,
        }
    }

    /// Legacy `ccrEngine.apply`: the body with its large blocks replaced and
    /// the protocol note, and the number of blocks replaced; none when the
    /// caller cannot retrieve or nothing was replaced.
    pub(crate) fn apply(
        &mut self,
        body: &Value,
        options: &EngineOptions,
        principal: Option<&str>,
        now: i64,
    ) -> Option<(Value, usize)> {
        if !caller_can_retrieve(body) {
            return None;
        }
        let messages = body.get("messages").and_then(Value::as_array)?;
        let mut replaced = 0;
        let mut next: Vec<Value> = Vec::with_capacity(messages.len() + 1);
        for message in messages {
            let role = message.get("role").and_then(Value::as_str);
            let tool_output = role == Some("tool")
                || (role == Some("user")
                    && message
                        .get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|parts| {
                            !parts.is_empty()
                                && parts.iter().all(|part| {
                                    part.get("type").and_then(Value::as_str) == Some("tool_result")
                                })
                        }));
            if role == Some("system") || tool_output {
                next.push(message.clone());
                continue;
            }
            let mut message = message.clone();
            match message.get_mut("content") {
                Some(Value::String(text)) => {
                    if let Some(replacement) = self.replace(text, options, principal, now) {
                        *text = replacement;
                        replaced += 1;
                    }
                }
                Some(Value::Array(parts)) => {
                    for part in parts.iter_mut() {
                        if part.get("type").and_then(Value::as_str) != Some("text") {
                            continue;
                        }
                        let Some(Value::String(text)) = part.get_mut("text") else {
                            continue;
                        };
                        if let Some(replacement) = self.replace(text, options, principal, now) {
                            *text = replacement;
                            replaced += 1;
                        }
                    }
                }
                _ => {}
            }
            next.push(message);
        }
        if replaced == 0 {
            return None;
        }
        if !next.iter().any(carries_sentinel) {
            next.insert(
                0,
                json!({"role": "system", "content": PROTOCOL_INSTRUCTION}),
            );
        }
        let mut body = body.clone();
        body["messages"] = Value::Array(next);
        Some((body, replaced))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal(op: &Value) -> Option<&str> {
        op.get("principal").and_then(Value::as_str)
    }

    #[test]
    fn scenarios_match_the_legacy_engine() {
        let oracle: Value = serde_json::from_str(include_str!("ccr_oracle.json")).unwrap();
        let now = oracle["now"].as_i64().unwrap();
        for scenario in oracle["scenarios"].as_array().unwrap() {
            let name = scenario["name"].as_str().unwrap();
            let mut store = Store::default();
            let ops = scenario["ops"].as_array().unwrap();
            let results = scenario["results"].as_array().unwrap();
            for (index, (op, expected)) in ops.iter().zip(results).enumerate() {
                let at = op.get("now").and_then(Value::as_i64).unwrap_or(now);
                let actual = match op["op"].as_str().unwrap() {
                    "apply" => {
                        let config = op.get("config").cloned().unwrap_or(json!({}));
                        if config.get("enabled") == Some(&Value::Bool(false)) {
                            json!({"body": op["body"], "compressed": false, "rules": null})
                        } else {
                            let options = EngineOptions {
                                min_chars: config["minChars"]
                                    .as_f64()
                                    .unwrap_or(f64::from(DEFAULT_MIN_CHARS)),
                                ramp_factor: config["retrievalRampFactor"]
                                    .as_f64()
                                    .unwrap_or(f64::from(DEFAULT_RAMP_FACTOR)),
                            };
                            match store.apply(&op["body"], &options, principal(op), at) {
                                Some((body, count)) => json!({
                                    "body": body,
                                    "compressed": true,
                                    "rules": [format!("ccr-replaced-{count}-blocks")]
                                }),
                                None => {
                                    json!({"body": op["body"], "compressed": false, "rules": null})
                                }
                            }
                        }
                    }
                    "store" => {
                        let text = match op.get("textRepeat") {
                            Some(spec) => spec[0]
                                .as_str()
                                .unwrap()
                                .repeat(spec[1].as_u64().unwrap() as usize),
                            None => op["text"].as_str().unwrap().to_owned(),
                        };
                        let options = op.get("options").cloned().unwrap_or(json!({}));
                        store
                            .try_store(
                                &text,
                                principal(op),
                                StoreOptions {
                                    content_type: options["contentType"].as_str(),
                                    source: match options["source"].as_str() {
                                        Some("mcp") => Some("mcp"),
                                        _ => None,
                                    },
                                    ttl_seconds: options["ttlSeconds"].as_f64(),
                                },
                                options["now"].as_i64().unwrap_or(now),
                            )
                            .to_value(&text)
                    }
                    "retrieve" => match store.handle_retrieve(&op["args"], principal(op), at) {
                        Ok(content) => json!({"content": content}),
                        Err(error) => json!({"error": error}),
                    },
                    "inspect" => store
                        .inspect(op["hash"].as_str().unwrap(), principal(op), at)
                        .unwrap_or(Value::Null),
                    "list" => {
                        let options = op.get("options").cloned().unwrap_or(json!({}));
                        store.list(
                            principal(op),
                            options["offset"].as_f64(),
                            options["limit"].as_f64(),
                            at,
                        )
                    }
                    "delete" => json!(store.delete(op["hash"].as_str().unwrap(), principal(op))),
                    "stats" => store.stats(principal(op), at),
                    other => panic!("{other}"),
                };
                assert_eq!(&actual, expected, "{name} op {index}");
            }
        }
    }

    #[test]
    fn the_safe_regex_check_follows_star_height_and_repetitions() {
        for safe in [
            "(beep|boop)*",
            "\\blocation\\s*:[^:\\n]+\\b(Oakland|San Francisco)\\b",
            "line 1\\d",
            "a{2,3}b?",
            "[(*]+x",
            "(?:ab)+?",
            "x{",
            // Unparsable: left to the compiler.
            "(",
            "a)",
            "*a",
        ] {
            assert!(safe_regex(safe), "{safe}");
        }
        let many = "a?".repeat(26);
        for unsafe_pattern in [
            "(a+)+",
            "(x+x+)+y",
            "(a|aa)*?b*(c+)*",
            "(?:a?)+",
            many.as_str(),
        ] {
            assert!(!safe_regex(unsafe_pattern), "{unsafe_pattern}");
        }
    }

    #[test]
    fn the_store_evicts_the_storing_principal_first_and_counts_capacity() {
        let mut store = Store::default();
        for index in 0..MAX_ENTRIES {
            store.try_store(
                &format!("q{index}"),
                Some("quiet"),
                StoreOptions::default(),
                0,
            );
        }
        // A new principal into a full store evicts the oldest block.
        store.try_store("busy-0", Some("busy"), StoreOptions::default(), 1);
        assert_eq!(store.entries.len(), MAX_ENTRIES);
        assert!(store
            .retrieve(&hash_content("q0"), Some("quiet"), 2)
            .is_none());
        // The busy principal then pays for its own pressure.
        store.try_store("busy-1", Some("busy"), StoreOptions::default(), 3);
        assert!(store
            .retrieve(&hash_content("busy-0"), Some("busy"), 4)
            .is_none());
        assert!(store
            .retrieve(&hash_content("q1"), Some("quiet"), 4)
            .is_some());
        assert_eq!(store.lifecycle["busy"].capacity, 1);
        assert_eq!(store.lifecycle["quiet"].capacity, 1);
    }

    #[tokio::test]
    async fn the_durable_tier_persists_loads_and_forgets_blocks() {
        let directory = tempfile::TempDir::new().unwrap();
        let file = url::Url::from_file_path(directory.path().join("ccr.sqlite")).unwrap();
        let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
        let database = crate::storage::Database::connect(crate::storage::Backend::Sqlite, &url)
            .await
            .unwrap();
        let pool = database.sql_pool().unwrap().clone();
        let mut store = Store::default();
        let text = "durable block\nline two";
        let Stored::Stored { hash, .. } = store.try_store(
            text,
            Some("durable-key"),
            StoreOptions {
                source: Some("mcp"),
                ..StoreOptions::default()
            },
            1_000,
        ) else {
            panic!("the block is stored");
        };
        let entry = store
            .entries
            .get(&store_key(&hash, Some("durable-key")))
            .unwrap()
            .clone();
        persist(&pool, &entry).await.unwrap();
        let loaded = load(&pool, "durable-key", &hash, 2_000)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.content, text);
        assert_eq!((loaded.source, loaded.lines, loaded.chars), ("mcp", 2, 22));
        assert_eq!(loaded.last_accessed_at, 2_000);
        // Another principal never reads the block.
        assert!(load(&pool, "other-key", &hash, 2_000)
            .await
            .unwrap()
            .is_none());
        // A fresh store (after a restart) takes the block back.
        let mut restarted = Store::default();
        restarted.readmit(loaded);
        assert_eq!(
            restarted
                .retrieve(&hash, Some("durable-key"), 3_000)
                .as_deref(),
            Some(text)
        );
        assert_eq!(restarted.total_bytes, text.len());
        // An expired row reads as a miss and is deleted.
        assert!(load(&pool, "durable-key", &hash, entry.expires_at)
            .await
            .unwrap()
            .is_none());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_ccr_blocks")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 0);
    }
}
