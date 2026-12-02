//! The modality bridges' shared result cache, ported from the legacy
//! `src/lib/guardrails/modalityBridge/bridgeCache.ts`.
//!
//! A description, transcript or video analysis is kept under the SHA-256 of
//! the legacy `JSON.stringify` payload of its content reference, prompt,
//! model and options, for the configured TTL, in least recently used order,
//! bounded by an entry count and optionally by bytes. Like the legacy module
//! there is one process-wide cache, rebuilt (empty) whenever its TTL or
//! bounds change. Failures are never cached: callers only store answers.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex};

/// Legacy `BridgeCacheKeyOptions`, in the legacy payload order after the
/// fixed `analysisMode`, `contentRef`, `kind`, `model` and `prompt` members.
const OPTION_ORDER: [&str; 15] = [
    "dedupCandidateFrameCount",
    "dedupPolicyVersion",
    "dedupThreshold",
    "policyVersion",
    "extractorVersion",
    "strategy",
    "frameCount",
    "maxVideos",
    "contactSheet",
    "transcript",
    "audioTranscript",
    "focusStartSeconds",
    "focusEndSeconds",
    "focusHintFingerprint",
    "version",
];

/// One cache key's inputs (legacy `bridgeCacheKey` arguments).
#[derive(Clone, Debug, Default)]
pub(crate) struct CacheKey {
    analysis_mode: Option<String>,
    kind: Option<String>,
    options: BTreeMap<&'static str, Value>,
}

impl CacheKey {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[allow(dead_code)] // The video bridge keys by analysis mode.
    pub(crate) fn analysis_mode(mut self, mode: &str) -> Self {
        self.analysis_mode = Some(mode.to_owned());
        self
    }

    #[allow(dead_code)] // The audio and video bridges key by kind.
    pub(crate) fn kind(mut self, kind: &str) -> Self {
        self.kind = Some(kind.to_owned());
        self
    }

    /// An option member; `Value::Null` is kept (the legacy `null`), an
    /// unknown name is ignored.
    #[allow(dead_code)] // The audio and video bridges' options.
    pub(crate) fn option(mut self, name: &'static str, value: Value) -> Self {
        if let Some(name) = OPTION_ORDER.iter().copied().find(|known| *known == name) {
            self.options.insert(name, value);
        }
        self
    }

    /// Legacy `bridgeCacheKey`.
    pub(crate) fn digest(&self, content_ref: &str, prompt: &str, model: &str) -> String {
        let mut members: Vec<(&str, Value)> = Vec::new();
        if let Some(mode) = &self.analysis_mode {
            members.push(("analysisMode", Value::String(mode.clone())));
        }
        members.push(("contentRef", Value::String(content_ref.to_owned())));
        members.push((
            "kind",
            Value::String(
                self.kind
                    .clone()
                    .unwrap_or_else(|| "media-frame".to_owned()),
            ),
        ));
        members.push(("model", Value::String(model.to_owned())));
        members.push(("prompt", Value::String(prompt.to_owned())));
        for name in OPTION_ORDER {
            if let Some(value) = self.options.get(name) {
                members.push((name, value.clone()));
            }
        }
        let mut text = String::from("{");
        for (index, (name, value)) in members.iter().enumerate() {
            if index > 0 {
                text.push(',');
            }
            text.push_str(&Value::String((*name).to_owned()).to_string());
            text.push(':');
            text.push_str(&js_json(value));
        }
        text.push('}');
        hex(&Sha256::digest(text.as_bytes()))
    }
}

/// `JSON.stringify` of a scalar option (numbers without a forced fraction).
fn js_json(value: &Value) -> String {
    match value {
        Value::Number(number) => match number.as_f64() {
            Some(number) if number.is_finite() => crate::a2a::js_number(number),
            _ => "null".to_owned(),
        },
        other => other.to_string(),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Legacy `BridgeCacheEntry`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CacheEntry {
    pub(crate) value: String,
    pub(crate) producer_model: Option<String>,
    pub(crate) metadata: Option<Value>,
}

struct Stored {
    bytes: usize,
    entry: CacheEntry,
    expires_at: f64,
    order: u64,
}

/// Legacy `BridgeCache`.
pub(crate) struct BridgeCache {
    entries: HashMap<String, Stored>,
    order: BTreeMap<u64, String>,
    next: u64,
    total_bytes: usize,
    ttl_ms: f64,
    max_entries: f64,
    max_bytes: f64,
}

impl BridgeCache {
    pub(crate) fn new(ttl_ms: f64, max_entries: f64, max_bytes: f64) -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            next: 0,
            total_bytes: 0,
            ttl_ms,
            max_entries,
            max_bytes,
        }
    }

    /// Legacy `getEntry`: an expired entry is dropped, a live one becomes
    /// the most recently used.
    pub(crate) fn get_entry(&mut self, key: &str, now: f64) -> Option<CacheEntry> {
        let expired = self.entries.get(key)?.expires_at <= now;
        if expired {
            self.delete(key);
            return None;
        }
        let order = self.next;
        self.next += 1;
        let stored = self.entries.get_mut(key)?;
        self.order.remove(&stored.order);
        stored.order = order;
        self.order.insert(order, key.to_owned());
        Some(stored.entry.clone())
    }

    /// Legacy `setEntry`.
    pub(crate) fn set_entry(&mut self, key: &str, entry: CacheEntry, now: f64) {
        // `JSON.stringify` drops undefined members: an absent metadata or
        // producer model adds nothing.
        let mut metadata = serde_json::Map::new();
        if let Some(value) = &entry.metadata {
            metadata.insert("metadata".to_owned(), value.clone());
        }
        if let Some(model) = &entry.producer_model {
            metadata.insert("producerModel".to_owned(), Value::String(model.clone()));
        }
        let metadata_bytes = Value::Object(metadata).to_string().len();
        let bytes = entry.value.len() + metadata_bytes + key.len();
        let max_bytes = self.max_bytes.max(0.0);
        let max_entries = self.max_entries.floor().max(0.0);
        self.delete(key);
        if bytes as f64 > max_bytes || max_entries == 0.0 {
            return;
        }
        let order = self.next;
        self.next += 1;
        self.order.insert(order, key.to_owned());
        self.entries.insert(
            key.to_owned(),
            Stored {
                bytes,
                entry,
                expires_at: now + self.ttl_ms,
                order,
            },
        );
        self.total_bytes += bytes;
        while self.entries.len() as f64 > max_entries || self.total_bytes as f64 > max_bytes {
            let Some(oldest) = self.order.values().next().cloned() else {
                break;
            };
            self.delete(&oldest);
        }
    }

    pub(crate) fn delete(&mut self, key: &str) {
        if let Some(stored) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(stored.bytes);
            self.order.remove(&stored.order);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

struct Shared {
    cache: BridgeCache,
    ttl_ms: f64,
    max_entries: f64,
    max_bytes: f64,
}

static SHARED: LazyLock<Mutex<Option<Shared>>> = LazyLock::new(|| Mutex::new(None));

/// Legacy `getSharedBridgeCache`, applied to `use_cache`: the process-wide
/// cache, rebuilt when its TTL or bounds changed.
pub(crate) fn with_shared<T>(
    ttl_ms: f64,
    max_entries: f64,
    max_bytes: f64,
    use_cache: impl FnOnce(&mut BridgeCache) -> T,
) -> T {
    let mut shared = SHARED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let stale = shared.as_ref().is_none_or(|current| {
        current.ttl_ms != ttl_ms
            || current.max_entries != max_entries
            || current.max_bytes != max_bytes
    });
    if stale {
        *shared = None;
    }
    let current = shared.get_or_insert_with(|| Shared {
        cache: BridgeCache::new(ttl_ms, max_entries, max_bytes),
        ttl_ms,
        max_entries,
        max_bytes,
    });
    use_cache(&mut current.cache)
}

/// The current time in milliseconds (`Date.now`).
pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(value: &str) -> CacheEntry {
        CacheEntry {
            value: value.to_owned(),
            producer_model: None,
            metadata: None,
        }
    }

    #[test]
    fn entries_expire_and_the_least_recently_used_is_evicted() {
        let mut cache = BridgeCache::new(1_000.0, 2.0, f64::INFINITY);
        cache.set_entry("a", entry("1"), 0.0);
        cache.set_entry("b", entry("2"), 0.0);
        assert_eq!(cache.get_entry("a", 10.0).unwrap().value, "1");
        cache.set_entry("c", entry("3"), 10.0);
        assert!(cache.get_entry("b", 10.0).is_none());
        assert_eq!(cache.len(), 2);
        assert!(cache.get_entry("a", 1_000.0).is_none());
        assert_eq!(cache.get_entry("c", 1_009.0).unwrap().value, "3");
    }

    #[test]
    fn a_byte_bound_refuses_oversized_entries_and_evicts_by_size() {
        // "k1" + "12345" + "{}" = 9 bytes.
        let mut cache = BridgeCache::new(1_000.0, 10.0, 18.0);
        cache.set_entry("k1", entry("12345"), 0.0);
        cache.set_entry("k2", entry("12345"), 0.0);
        assert_eq!(cache.len(), 2);
        cache.set_entry("k3", entry("12345"), 0.0);
        assert!(cache.get_entry("k1", 0.0).is_none());
        cache.set_entry("big", entry(&"x".repeat(32)), 0.0);
        assert!(cache.get_entry("big", 0.0).is_none());
        let mut closed = BridgeCache::new(1_000.0, 0.0, f64::INFINITY);
        closed.set_entry("a", entry("1"), 0.0);
        assert_eq!(closed.len(), 0);
    }
}
