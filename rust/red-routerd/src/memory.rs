//! Memory (legacy `src/lib/memory/`): durable facts a client key accumulates
//! across conversations, retrieved into its chat requests.
//!
//! This module holds the pure parts: the `memory` global setting (legacy
//! `memoryEnabled`, `memoryMaxTokens`, `memoryRetentionDays` and
//! `memoryStrategy`, normalized like `normalizeMemorySettings`) and the
//! cutover class of every legacy memory setting row. The store and its routes
//! live in `control_plane/memories.rs`.
//!
//! Declared gaps, refused at cutover with a named reason while configured:
//! the embedding sources and reranking (legacy `memoryEmbedding*`,
//! `memoryTransformersEnabled`, `memoryStaticEnabled`, `memoryRerank*`), the
//! vector stores and pluggable backends (`memoryVectorStore`,
//! `memoryPrimaryBackend`, `memoryFallbackBackends`, `memoryBackendConfigs`,
//! the `qdrant*` settings) and the skills switch (`skillsEnabled` off).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Legacy `MemoryType` values (the `memories.type` CHECK constraint).
pub(crate) const TYPES: [&str; 4] = ["factual", "episodic", "procedural", "semantic"];
/// Legacy `MemorySettingsExtendedSchema` bounds.
const MAX_TOKENS: u32 = 16_000;
const RETENTION_DAYS: std::ops::RangeInclusive<u32> = 1..=365;

/// Legacy `memoryStrategy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Strategy {
    /// The most recent memories, whatever the prompt.
    Recent,
    /// Query-driven: keyword matches first.
    Semantic,
    /// Query-driven: keyword matches and recent memories.
    #[default]
    Hybrid,
}

/// The `memory` global setting (legacy `DEFAULT_MEMORY_SETTINGS`: off, 2000
/// tokens, 30 days, hybrid).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(crate) struct MemorySettings {
    pub(crate) enabled: bool,
    pub(crate) max_tokens: u32,
    pub(crate) retention_days: u32,
    pub(crate) strategy: Strategy,
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_tokens: 2_000,
            retention_days: 30,
            strategy: Strategy::Hybrid,
        }
    }
}

impl MemorySettings {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if self.max_tokens > MAX_TOKENS || !RETENTION_DAYS.contains(&self.retention_days) {
            return Err("invalid memory settings");
        }
        Ok(())
    }
}

/// Validate a stored or submitted `memory` setting.
pub(crate) fn validate_setting(value: Value) -> Result<Value, &'static str> {
    let settings: MemorySettings =
        serde_json::from_value(value).map_err(|_| "invalid memory settings")?;
    settings.validate()?;
    serde_json::to_value(settings).map_err(|_| "invalid memory settings")
}

/// JavaScript `Math.round` of a finite number.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// Legacy `clampInteger`: a finite number, rounded and clamped; anything
/// else is the fallback.
fn clamp_integer(value: Option<&Value>, fallback: u32, min: u32, max: u32) -> u32 {
    match value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
    {
        Some(value) => js_round(value).clamp(f64::from(min), f64::from(max)) as u32,
        None => fallback,
    }
}

/// Legacy `normalizeMemorySettings` over the stored settings rows.
pub(crate) fn legacy_settings(rows: &Map<String, Value>) -> MemorySettings {
    let defaults = MemorySettings::default();
    MemorySettings {
        enabled: rows
            .get("memoryEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(defaults.enabled),
        max_tokens: clamp_integer(
            rows.get("memoryMaxTokens"),
            defaults.max_tokens,
            0,
            MAX_TOKENS,
        ),
        retention_days: clamp_integer(
            rows.get("memoryRetentionDays"),
            defaults.retention_days,
            *RETENTION_DAYS.start(),
            *RETENTION_DAYS.end(),
        ),
        strategy: match rows.get("memoryStrategy").and_then(Value::as_str) {
            Some("recent") => Strategy::Recent,
            Some("semantic") => Strategy::Semantic,
            Some("hybrid") => Strategy::Hybrid,
            _ => defaults.strategy,
        },
    }
}

/// The legacy settings rows `legacy_settings` reads.
pub(crate) const LEGACY_KEYS: [&str; 4] = [
    "memoryEnabled",
    "memoryMaxTokens",
    "memoryRetentionDays",
    "memoryStrategy",
];

/// The cutover class of one legacy memory settings row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LegacySetting {
    AtDefault,
    Imported,
    Refused(&'static str),
}

const EMBEDDINGS_GAP: &str = "legacy memory embeddings are not ported";
const LOCAL_EMBEDDINGS_GAP: &str = "local memory embeddings are a declared gap";
const RERANK_GAP: &str = "legacy memory reranking is not ported";
const VECTOR_STORE_GAP: &str = "legacy memory vector stores are not ported";
const BACKENDS_GAP: &str = "pluggable memory backends (Obsidian, Notion, HTTP) are a declared gap";
const QDRANT_GAP: &str = "the Qdrant memory backend is a declared gap";
const SKILLS_GAP: &str = "the legacy skills switch waits for the skills port";

/// Legacy `normalizeNullableString(value, null) !== null`.
fn configured_string(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.is_empty())
}

/// Classify a legacy settings row the memory feature owns; `None` for any
/// other key. A row that normalizes to the legacy default is at default.
pub(crate) fn classify_legacy_setting(key: &str, value: &Value) -> Option<LegacySetting> {
    let refused_unless = |at_default: bool, reason| {
        if at_default {
            LegacySetting::AtDefault
        } else {
            LegacySetting::Refused(reason)
        }
    };
    Some(match key {
        _ if LEGACY_KEYS.contains(&key) => {
            let mut rows = Map::new();
            rows.insert(key.to_owned(), value.clone());
            if legacy_settings(&rows) == MemorySettings::default() {
                LegacySetting::AtDefault
            } else {
                LegacySetting::Imported
            }
        }
        "skillsEnabled" => refused_unless(value.as_bool() != Some(false), SKILLS_GAP),
        "memoryEmbeddingSource" => refused_unless(
            !matches!(value.as_str(), Some("remote" | "static" | "transformers")),
            EMBEDDINGS_GAP,
        ),
        "memoryEmbeddingProviderModel" => refused_unless(!configured_string(value), EMBEDDINGS_GAP),
        "memoryEmbeddingCustomBaseUrl" | "memoryEmbeddingCustomModelId" => refused_unless(
            value.as_str().is_none_or(|text| text.trim().is_empty()),
            EMBEDDINGS_GAP,
        ),
        "memoryTransformersEnabled" | "memoryStaticEnabled" => {
            refused_unless(value.as_bool() != Some(true), LOCAL_EMBEDDINGS_GAP)
        }
        "memoryRerankEnabled" => refused_unless(value.as_bool() != Some(true), RERANK_GAP),
        "memoryRerankProviderModel" => refused_unless(!configured_string(value), RERANK_GAP),
        "memoryVectorStore" => refused_unless(
            !matches!(value.as_str(), Some("sqlite-vec" | "qdrant")),
            VECTOR_STORE_GAP,
        ),
        "memoryPrimaryBackend" => refused_unless(
            value.as_str().is_none_or(|backend| backend == "sqlite"),
            BACKENDS_GAP,
        ),
        "memoryFallbackBackends" => refused_unless(
            value
                .as_array()
                .is_none_or(|backends| !backends.iter().any(Value::is_string)),
            BACKENDS_GAP,
        ),
        "memoryBackendConfigs" => refused_unless(
            match value {
                Value::Object(configs) => configs.is_empty(),
                Value::Array(_) => false,
                _ => true,
            },
            BACKENDS_GAP,
        ),
        "qdrantEnabled" => refused_unless(value.as_bool() != Some(true), QDRANT_GAP),
        _ if key.starts_with("qdrant") => LegacySetting::Refused(QDRANT_GAP),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("memory_oracle.json")).unwrap()
    }

    #[test]
    fn settings_normalize_like_the_legacy_resolver() {
        let oracle = oracle();
        for case in oracle["settings"].as_array().unwrap() {
            let rows = case[0].as_object().unwrap();
            let expected = &case[1];
            let settings = legacy_settings(rows);
            assert_eq!(
                Value::Bool(settings.enabled),
                expected["enabled"],
                "{rows:?}"
            );
            assert_eq!(
                Value::from(settings.max_tokens),
                expected["maxTokens"],
                "{rows:?}"
            );
            assert_eq!(
                Value::from(settings.retention_days),
                expected["retentionDays"],
                "{rows:?}"
            );
            assert_eq!(
                serde_json::to_value(settings.strategy).unwrap(),
                expected["strategy"],
                "{rows:?}"
            );
            assert!(settings.validate().is_ok());
        }
    }

    #[test]
    fn the_setting_validates_its_bounds() {
        assert_eq!(
            validate_setting(serde_json::json!({})).unwrap(),
            serde_json::json!({"enabled": false, "maxTokens": 2000, "retentionDays": 30, "strategy": "hybrid"})
        );
        assert!(validate_setting(serde_json::json!({"maxTokens": 16001})).is_err());
        assert!(validate_setting(serde_json::json!({"retentionDays": 0})).is_err());
        assert!(validate_setting(serde_json::json!({"strategy": "exact"})).is_err());
        assert!(validate_setting(serde_json::json!({"skillsEnabled": true})).is_err());
    }

    #[test]
    fn legacy_rows_are_classified_with_named_reasons() {
        use serde_json::json;
        assert_eq!(
            classify_legacy_setting("memoryEnabled", &json!(false)),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("memoryEnabled", &json!(true)),
            Some(LegacySetting::Imported)
        );
        assert_eq!(
            classify_legacy_setting("memoryMaxTokens", &json!("300")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("memoryStrategy", &json!("recent")),
            Some(LegacySetting::Imported)
        );
        assert_eq!(
            classify_legacy_setting("skillsEnabled", &json!(true)),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("skillsEnabled", &json!(false)),
            Some(LegacySetting::Refused(SKILLS_GAP))
        );
        assert_eq!(
            classify_legacy_setting("memoryEmbeddingSource", &json!("auto")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("memoryEmbeddingSource", &json!("remote")),
            Some(LegacySetting::Refused(EMBEDDINGS_GAP))
        );
        assert_eq!(
            classify_legacy_setting("memoryEmbeddingCustomBaseUrl", &json!("  ")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("memoryStaticEnabled", &json!(true)),
            Some(LegacySetting::Refused(LOCAL_EMBEDDINGS_GAP))
        );
        assert_eq!(
            classify_legacy_setting("memoryVectorStore", &json!("qdrant")),
            Some(LegacySetting::Refused(VECTOR_STORE_GAP))
        );
        assert_eq!(
            classify_legacy_setting("memoryFallbackBackends", &json!([1])),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("memoryBackendConfigs", &json!({"notion": {}})),
            Some(LegacySetting::Refused(BACKENDS_GAP))
        );
        assert_eq!(
            classify_legacy_setting("qdrantEnabled", &json!(false)),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("qdrantHost", &json!("localhost")),
            Some(LegacySetting::Refused(QDRANT_GAP))
        );
        assert_eq!(classify_legacy_setting("debugMode", &json!(true)), None);
    }
}
