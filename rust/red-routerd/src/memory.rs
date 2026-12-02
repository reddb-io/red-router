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
//! the `qdrant*` settings). The legacy `skillsEnabled` belongs to the
//! `skills` setting (`skills.rs`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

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
    /// Legacy `memoryEmbeddingProviderModel` under a remote or automatic
    /// `memoryEmbeddingSource`: the embeddings model, as a client key
    /// addresses it, that the semantic and hybrid tiers embed with. None
    /// keeps them on the keyword tier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) embedding_provider_model: Option<String>,
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_tokens: 2_000,
            retention_days: 30,
            strategy: Strategy::Hybrid,
            embedding_provider_model: None,
        }
    }
}

impl MemorySettings {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if self.max_tokens > MAX_TOKENS
            || !RETENTION_DAYS.contains(&self.retention_days)
            || self
                .embedding_provider_model
                .as_deref()
                .is_some_and(|model| {
                    model.is_empty()
                        || model.len() > 256
                        || model.trim() != model
                        || model.chars().any(char::is_control)
                })
        {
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
        // Legacy `resolveEmbeddingSource`: a remote or automatic source embeds
        // with the configured model (an unknown source normalizes to auto).
        embedding_provider_model: match rows.get("memoryEmbeddingSource").and_then(Value::as_str) {
            Some("static" | "transformers") => None,
            _ => rows
                .get("memoryEmbeddingProviderModel")
                .and_then(Value::as_str)
                .filter(|model| !model.is_empty())
                .map(str::to_owned),
        },
    }
}

/// The legacy settings rows `legacy_settings` reads.
pub(crate) const LEGACY_KEYS: [&str; 6] = [
    "memoryEnabled",
    "memoryMaxTokens",
    "memoryRetentionDays",
    "memoryStrategy",
    "memoryEmbeddingSource",
    "memoryEmbeddingProviderModel",
];

/// The cutover class of one legacy memory settings row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LegacySetting {
    AtDefault,
    Imported,
    Refused(&'static str),
}

const EMBEDDINGS_GAP: &str = "custom memory embedding endpoints are a declared gap";
const LOCAL_EMBEDDINGS_GAP: &str = "local memory embeddings are a declared gap";
const RERANK_GAP: &str = "legacy memory reranking is not ported";
const BACKENDS_GAP: &str = "pluggable memory backends (Obsidian, Notion, HTTP) are a declared gap";
const QDRANT_GAP: &str = "the Qdrant memory backend is a declared gap";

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
        "memoryEmbeddingSource" if matches!(value.as_str(), Some("static" | "transformers")) => {
            LegacySetting::Refused(LOCAL_EMBEDDINGS_GAP)
        }
        _ if LEGACY_KEYS.contains(&key) => {
            let mut rows = Map::new();
            rows.insert(key.to_owned(), value.clone());
            if legacy_settings(&rows) == MemorySettings::default() {
                LegacySetting::AtDefault
            } else {
                LegacySetting::Imported
            }
        }
        "memoryEmbeddingCustomBaseUrl" | "memoryEmbeddingCustomModelId" => refused_unless(
            value.as_str().is_none_or(|text| text.trim().is_empty()),
            EMBEDDINGS_GAP,
        ),
        "memoryTransformersEnabled" | "memoryStaticEnabled" => {
            refused_unless(value.as_bool() != Some(true), LOCAL_EMBEDDINGS_GAP)
        }
        "memoryRerankEnabled" => refused_unless(value.as_bool() != Some(true), RERANK_GAP),
        "memoryRerankProviderModel" => refused_unless(!configured_string(value), RERANK_GAP),
        // The native SQLite vectors serve the sqlite-vec store.
        "memoryVectorStore" => refused_unless(value.as_str() != Some("qdrant"), QDRANT_GAP),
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

// ---------------------------------------------------------------------------
// The request path (legacy `toMemoryRetrievalConfig`, `retrieval/scoring.ts`,
// `extraction.ts`, `injection.ts`, chatCore `memoryExtraction.ts` and
// `memorySkillsInjection.ts`).

/// JavaScript `\s`.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `\s` on one UTF-16 unit (a lone surrogate is not a space).
fn is_js_space_unit(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(is_js_space)
}

/// `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `text.slice(-limit)` in UTF-16 units.
fn utf16_tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= limit {
        return text.to_owned();
    }
    String::from_utf16_lossy(&units[units.len() - limit..])
}

/// The retrieval order of one request (legacy `retrievalStrategy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Retrieval {
    /// The most recent memories.
    Exact,
    /// Full-text matches, else the most recent.
    Semantic,
    /// Full-text matches and the most recent.
    Hybrid,
}

/// Legacy `toMemoryRetrievalConfig` for the chat path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RetrievalPlan {
    pub(crate) retrieval: Retrieval,
    pub(crate) max_tokens: u32,
    pub(crate) retention_days: u32,
    /// The last user text; never set for the recency strategy.
    pub(crate) query: Option<String>,
}

impl RetrievalPlan {
    /// Legacy `Math.min(Math.max(maxTokens, 1), 8000)`.
    pub(crate) fn budget(&self) -> usize {
        self.max_tokens.clamp(1, 8_000) as usize
    }
}

/// `None` when memory is off or has no token budget.
pub(crate) fn retrieval_plan(settings: &MemorySettings, query: &str) -> Option<RetrievalPlan> {
    if !settings.enabled || settings.max_tokens == 0 {
        return None;
    }
    let query = js_trim(query);
    Some(RetrievalPlan {
        retrieval: match settings.strategy {
            Strategy::Recent => Retrieval::Exact,
            Strategy::Semantic => Retrieval::Semantic,
            Strategy::Hybrid => Retrieval::Hybrid,
        },
        max_tokens: settings.max_tokens,
        retention_days: settings.retention_days,
        query: (!query.is_empty() && settings.strategy != Strategy::Recent)
            .then(|| query.to_owned()),
    })
}

/// Legacy `estimateTokens`: a token per four UTF-16 units.
pub(crate) fn estimate_tokens(text: &str) -> usize {
    text.encode_utf16().count().div_ceil(4)
}

/// Legacy `getRelevanceScore` over the content, the key and the metadata
/// JSON: a full-phrase match scores 20, each token occurrence 3 (6 once in
/// the key).
pub(crate) fn relevance_score(content: &str, key: &str, metadata_json: &str, query: &str) -> u64 {
    let normalized = js_trim(query).to_lowercase();
    if normalized.is_empty() {
        return 0;
    }
    let key_lower = key.to_lowercase();
    let haystacks = [
        content.to_lowercase(),
        key_lower.clone(),
        metadata_json.to_lowercase(),
    ];
    let tokens: Vec<&str> = normalized
        .split(is_js_space)
        .filter(|token| !token.is_empty())
        .collect();
    let mut score = 0;
    for haystack in &haystacks {
        if haystack.contains(normalized.as_str()) {
            score += 20;
        }
        for token in &tokens {
            if *haystack == key_lower && haystack.contains(token) {
                score += 6;
                continue;
            }
            score += 3 * haystack.matches(token).count() as u64;
        }
    }
    score
}

/// Legacy `sanitizeFts5Query`: every word quoted, operators dropped.
pub(crate) fn sanitize_fts5_query(query: &str) -> String {
    let cleaned: String = query
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric()
                || c == '_'
                || is_js_space(c)
                || ('\u{c0}'..='\u{24f}').contains(&c)
                || ('\u{1e00}'..='\u{1eff}').contains(&c)
            {
                c
            } else {
                ' '
            }
        })
        .collect();
    cleaned
        .split(is_js_space)
        .filter(|token| !token.is_empty())
        .map(|token| format!("\"{token}\""))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One fact found in a conversation (legacy `ExtractedFact`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fact {
    pub(crate) key: String,
    pub(crate) content: String,
    pub(crate) memory_type: &'static str,
    pub(crate) category: &'static str,
}

/// Legacy `PREFERENCE_PATTERNS`, `DECISION_PATTERNS` and `PATTERN_PATTERNS`
/// (flags `gi`) with their category and memory type.
const FACT_PATTERNS: [(&str, &str, &[&str]); 3] = [
    (
        "preference",
        "factual",
        &[
            r"\bI\s+(?:really\s+)?prefer\s+([^.,\n]+)",
            r"\bI\s+(?:really\s+)?like\s+([^.,\n]+)",
            r"\bmy\s+(?:favorite|favourite)\s+(?:is|are)\s+([^.,\n]+)",
            r"\bI\s+(?:don'?t|do\s+not)\s+like\s+([^.,\n]+)",
            r"\bI\s+(?:hate|dislike|avoid)\s+([^.,\n]+)",
            r"\bI\s+enjoy\s+([^.,\n]+)",
            r"\bI\s+love\s+([^.,\n]+)",
        ],
    ),
    (
        "decision",
        "episodic",
        &[
            r"\bI'?(?:ll|will)\s+use\s+([^.,\n]+)",
            r"\bI\s+chose\s+([^.,\n]+)",
            r"\bI\s+(?:have\s+)?decided\s+(?:to\s+)?([^.,\n]+)",
            r"\bI'?m\s+going\s+(?:to\s+)?(?:use|with|adopt)\s+([^.,\n]+)",
            r"\bI\s+selected\s+([^.,\n]+)",
            r"\bI\s+picked\s+([^.,\n]+)",
            r"\bI\s+went\s+with\s+([^.,\n]+)",
        ],
    ),
    (
        "pattern",
        "factual",
        &[
            r"\bI\s+usually\s+([^.,\n]+)",
            r"\bI\s+always\s+([^.,\n]+)",
            r"\bI\s+never\s+([^.,\n]+)",
            r"\bI\s+typically\s+([^.,\n]+)",
            r"\bI\s+tend\s+to\s+([^.,\n]+)",
            r"\bI\s+(?:often|frequently|regularly)\s+([^.,\n]+)",
        ],
    ),
];
const MAX_FACT_LENGTH: usize = 500;
const MIN_FACT_LENGTH: usize = 3;
const MAX_EXTRACTION_TEXT_LENGTH: usize = 64 * 1024;
const BOUNDARY_LOOKBACK: usize = 80;

type CompiledPatterns = Vec<(&'static str, &'static str, Vec<regress::Regex>)>;

fn fact_patterns() -> &'static CompiledPatterns {
    static COMPILED: std::sync::OnceLock<CompiledPatterns> = std::sync::OnceLock::new();
    COMPILED.get_or_init(|| {
        FACT_PATTERNS
            .iter()
            .map(|(category, memory_type, sources)| {
                let compiled = sources
                    .iter()
                    .map(|source| {
                        regress::Regex::with_flags(source, "i").expect("legacy fact pattern")
                    })
                    .collect();
                (*category, *memory_type, compiled)
            })
            .collect()
    })
}

/// Legacy `isWordChar` on a UTF-16 unit (`undefined` is not one).
fn is_word_unit(unit: Option<&u16>) -> bool {
    unit.is_some_and(|unit| !is_js_space_unit(*unit))
}

/// Legacy `backOffToBoundary`.
fn back_off_to_boundary(units: &[u16], cut: usize) -> usize {
    if !is_word_unit(cut.checked_sub(1).and_then(|index| units.get(index)))
        || !is_word_unit(units.get(cut))
    {
        return cut;
    }
    let start = cut.saturating_sub(BOUNDARY_LOOKBACK);
    for index in (start + 1..=cut).rev() {
        if matches!(units[index - 1], 0x2e | 0x21 | 0x3f) {
            return index;
        }
    }
    for index in (start + 1..=cut).rev() {
        if is_js_space_unit(units[index - 1]) {
            return index - 1;
        }
    }
    cut
}

/// Legacy `sanitizeMatch`: trimmed, spaces collapsed, at most 500 units cut
/// at a clean boundary.
fn sanitize_match(raw: &str) -> String {
    let mut collapsed = String::with_capacity(raw.len());
    let mut space = false;
    for c in js_trim(raw).chars() {
        if is_js_space(c) {
            if !space {
                collapsed.push(' ');
            }
            space = true;
        } else {
            collapsed.push(c);
            space = false;
        }
    }
    let units: Vec<u16> = collapsed.encode_utf16().collect();
    if units.len() <= MAX_FACT_LENGTH {
        return collapsed;
    }
    String::from_utf16_lossy(&units[..back_off_to_boundary(&units, MAX_FACT_LENGTH)])
}

/// Legacy `capExtractionText`: the last 64 Ki units, not starting mid-word.
fn cap_extraction_text(text: &str) -> String {
    if text.len() <= MAX_EXTRACTION_TEXT_LENGTH {
        return text.to_owned();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= MAX_EXTRACTION_TEXT_LENGTH {
        return text.to_owned();
    }
    let cut = units.len() - MAX_EXTRACTION_TEXT_LENGTH;
    let start = if !is_word_unit(units.get(cut - 1)) || !is_word_unit(units.get(cut)) {
        cut
    } else {
        let end = (cut + BOUNDARY_LOOKBACK).min(units.len());
        (cut..end)
            .find(|index| is_js_space_unit(units[*index]))
            .unwrap_or(cut)
    };
    String::from_utf16_lossy(&units[start..])
}

/// Legacy `factKey`: the category and a 40-character slug.
fn fact_key(category: &str, content: &str) -> String {
    let mut slug = String::new();
    let mut run = false;
    for c in content.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
            run = false;
        } else if !run {
            slug.push('_');
            run = true;
        }
    }
    slug.truncate(40);
    format!("{category}:{}", slug.trim_end_matches('_'))
}

/// Legacy `extractFactsFromText`: preferences, decisions and habits stated
/// in the first person, deduplicated by key.
pub(crate) fn extract_facts(text: &str) -> Vec<Fact> {
    let text = cap_extraction_text(text);
    let mut seen = std::collections::HashSet::new();
    let mut facts = Vec::new();
    for (category, memory_type, patterns) in fact_patterns() {
        for pattern in patterns {
            for found in pattern.find_iter(&text) {
                let Some(range) = found.group(1) else {
                    continue;
                };
                let content = sanitize_match(&text[range]);
                if content.encode_utf16().count() < MIN_FACT_LENGTH {
                    continue;
                }
                let key = fact_key(category, &content);
                if !seen.insert(key.clone()) {
                    continue;
                }
                facts.push(Fact {
                    key,
                    content,
                    memory_type,
                    category,
                });
            }
        }
    }
    facts
}

/// Providers that reject a system message (legacy
/// `PROVIDERS_WITHOUT_SYSTEM_MESSAGE`).
const NO_SYSTEM_PROVIDERS: [&str; 8] = [
    "o1",
    "o1-mini",
    "o1-preview",
    "glm",
    "glmt",
    "glm-cn",
    "zai",
    "qianfan",
];

/// Legacy `formatMemoryContext`; `None` when every memory is blank.
pub(crate) fn memory_context<'a>(contents: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let joined = contents
        .into_iter()
        .map(js_trim)
        .filter(|content| !content.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (!joined.is_empty()).then(|| format!("Memory context: {joined}"))
}

/// Legacy `shouldInjectMemory`: a non-empty `messages` array.
pub(crate) fn should_inject(body: &Value) -> bool {
    body.get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| !messages.is_empty())
}

fn array_has_cache_control(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(has_cache_control))
}

/// Legacy `hasCacheControl` (`cachingAware.ts`): a prompt-caching breakpoint
/// anywhere the request carries one.
pub(crate) fn has_cache_control(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(has_cache_control),
        Value::Object(map) => {
            map.get("cache_control")
                .is_some_and(|control| !control.is_null())
                || ["system", "tools", "messages", "input", "contents"]
                    .iter()
                    .any(|field| array_has_cache_control(map.get(*field)))
                || map
                    .get("request")
                    .filter(|request| request.is_object())
                    .is_some_and(|request| array_has_cache_control(request.get("contents")))
                || map
                    .get("content")
                    .filter(|content| content.is_object() || content.is_array())
                    .is_some_and(has_cache_control)
        }
        _ => false,
    }
}

fn role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

/// JavaScript template interpolation of a prior system content.
fn js_template(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
        Some(other) => other.to_string(),
    }
}

/// Legacy `injectSystemFirst`: merged into a leading system message or the
/// top-level `system`, else a new leading system message. A leading system
/// message with content parts gets the memory as a first text part (the
/// legacy interpolates the array into `[object Object]`).
fn inject_system_first(request: &mut Map<String, Value>, mut messages: Vec<Value>, text: &str) {
    if let Some(first) = messages
        .first_mut()
        .filter(|first| role(first) == Some("system"))
    {
        let content = match first.get("content") {
            Some(Value::Array(_)) => None,
            other => Some(Value::String(format!("{text}\n{}", js_template(other)))),
        };
        match (content, first.as_object_mut()) {
            (Some(content), Some(first)) => {
                first.insert("content".to_owned(), content);
            }
            (None, Some(first)) => {
                if let Some(Value::Array(parts)) = first.get_mut("content") {
                    parts.insert(0, serde_json::json!({"type": "text", "text": text}));
                }
            }
            _ => {}
        }
        request.insert("messages".to_owned(), Value::Array(messages));
        return;
    }
    match request.get_mut("system") {
        Some(Value::String(system)) => *system = format!("{text}\n{system}"),
        Some(Value::Array(blocks)) => {
            blocks.insert(0, serde_json::json!({"type": "text", "text": text}));
        }
        _ => {
            messages.insert(0, serde_json::json!({"role": "system", "content": text}));
            request.insert("messages".to_owned(), Value::Array(messages));
        }
    }
}

/// Legacy `isClaudeFamilyProvider`.
fn claude_family(provider: Option<&str>) -> bool {
    provider.is_some_and(|provider| {
        let normalized = provider.trim().to_lowercase();
        normalized == "claude"
            || normalized == "anthropic"
            || provider.starts_with("anthropic-compatible-")
    })
}

/// Legacy `endsWithServerToolResult`.
fn ends_with_server_tool_result(message: Option<&Value>) -> bool {
    message
        .filter(|message| role(message) == Some("assistant"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_array)
        .and_then(|content| content.last())
        .and_then(|block| block.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.ends_with("_tool_result"))
}

/// Legacy `injectMemory` into a client-format request for one target
/// provider; `cache_safe` (the request carries `cache_control`) anchors the
/// memory just before the last user turn so the cached prefix stays intact.
pub(crate) fn inject(body: &mut Value, text: &str, provider: Option<&str>, cache_safe: bool) {
    let Some(request) = body.as_object_mut() else {
        return;
    };
    let mut messages: Vec<Value> = request
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cache_safe_index = if cache_safe {
        messages
            .iter()
            .rposition(|message| role(message) == Some("user"))
    } else {
        None
    };
    let supports_system = provider.is_none_or(|provider| {
        !NO_SYSTEM_PROVIDERS.contains(&provider.trim().to_lowercase().as_str())
    });
    if supports_system
        && provider.is_some_and(crate::strict_system_hoist::system_message_must_be_first)
    {
        return inject_system_first(request, messages, text);
    }
    if let Some(index) = cache_safe_index {
        if supports_system
            && claude_family(provider)
            && !ends_with_server_tool_result(
                index.checked_sub(1).and_then(|before| messages.get(before)),
            )
        {
            return inject_system_first(request, messages, text);
        }
    }
    if supports_system {
        match request.get_mut("system") {
            Some(Value::String(system)) => {
                *system = format!("{text}\n{system}");
                return;
            }
            Some(Value::Array(blocks)) => {
                blocks.insert(0, serde_json::json!({"type": "text", "text": text}));
                return;
            }
            _ => {}
        }
    }
    let message = serde_json::json!({
        "role": if supports_system { "system" } else { "user" },
        "content": text,
    });
    messages.insert(cache_safe_index.unwrap_or(0), message);
    request.insert("messages".to_owned(), Value::Array(messages));
}

/// Legacy `MEMORY_EXTRACTION_TEXT_LIMIT` tail cap.
fn cap_tail(text: &str) -> String {
    utf16_tail(text, MAX_EXTRACTION_TEXT_LENGTH)
}

fn joined_texts<'a>(texts: impl Iterator<Item = &'a str>) -> String {
    texts
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn message_text(content: Option<&Value>) -> Option<String> {
    match content {
        Some(Value::String(text)) if !js_trim(text).is_empty() => Some(cap_tail(js_trim(text))),
        Some(Value::Array(parts)) => {
            let text = joined_texts(
                parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(Value::as_str)),
            );
            (!text.is_empty()).then(|| cap_tail(&text))
        }
        _ => None,
    }
}

/// Legacy `extractMemoryTextFromRequestBody`: the last user text of a chat
/// or Responses request.
pub(crate) fn request_text(body: &Value) -> String {
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages.iter().rev() {
            if role(message) != Some("user") {
                continue;
            }
            if let Some(text) = message_text(message.get("content")) {
                return text;
            }
        }
    }
    if let Some(input) = body.get("input").and_then(Value::as_array) {
        for item in input.iter().rev() {
            let field = |name: &str| {
                item.get(name)
                    .and_then(Value::as_str)
                    .map(|value| js_trim(value).to_lowercase())
                    .unwrap_or_default()
            };
            let (role, kind) = (field("role"), field("type"));
            if (!role.is_empty() && role != "user") || (!kind.is_empty() && kind != "message") {
                continue;
            }
            if let Some(text) = message_text(item.get("content")) {
                return text;
            }
        }
    }
    String::new()
}

/// Legacy `extractMemoryTextFromResponse` over a complete answer.
pub(crate) fn response_text(response: &Value) -> String {
    let first_choice = match response.get("choices") {
        Some(Value::Array(choices)) => choices.first(),
        Some(Value::Object(choices)) => choices.get("0"),
        _ => None,
    };
    if let Some(Value::String(text)) = first_choice
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
    {
        return cap_tail(js_trim(text));
    }
    if let Some(Value::Array(parts)) = response.get("content") {
        let text = joined_texts(
            parts
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str)),
        );
        if !text.is_empty() {
            return cap_tail(&text);
        }
    }
    if let Some(Value::String(text)) = response.get("output_text") {
        return cap_tail(js_trim(text));
    }
    String::new()
}

/// The answer text of a streamed chat, Messages or Responses answer, as the
/// legacy assembled stream body gives it to `extractMemoryTextFromResponse`.
pub(crate) fn stream_response_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let (mut chat, mut chat_seen) = (String::new(), false);
    let mut blocks: BTreeMap<u64, String> = BTreeMap::new();
    let (mut output, mut output_seen) = (String::new(), false);
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<Value>(data.trim()) else {
            continue;
        };
        if let Some(delta) = event
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            chat.push_str(delta);
            chat_seen = true;
            continue;
        }
        match event.get("type").and_then(Value::as_str) {
            Some("content_block_delta")
                if event.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta") =>
            {
                if let Some(delta) = event.pointer("/delta/text").and_then(Value::as_str) {
                    let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                    blocks.entry(index).or_default().push_str(delta);
                }
            }
            Some("response.output_text.delta") => {
                if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                    output.push_str(delta);
                    output_seen = true;
                }
            }
            _ => {}
        }
    }
    if chat_seen {
        return cap_tail(js_trim(&chat));
    }
    let joined = joined_texts(blocks.values().map(String::as_str));
    if !joined.is_empty() {
        return cap_tail(&joined);
    }
    if output_seen {
        return cap_tail(js_trim(&output));
    }
    String::new()
}

/// Legacy `NON_USER_TYPES` of the last-user-query picker.
const NON_USER_TYPES: [&str; 9] = [
    "function_call",
    "function_call_output",
    "tool_call",
    "tool_call_output",
    "reasoning",
    "computer_call",
    "computer_call_output",
    "web_search_call",
    "file_search_call",
];

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// JavaScript `item[first] ?? item[second]`.
fn either<'a>(item: &'a Value, first: &str, second: &str) -> Option<&'a Value> {
    match item.get(first) {
        None | Some(Value::Null) => item.get(second),
        some => some,
    }
}

fn pick_query(items: &[Value]) -> String {
    for item in items.iter().rev() {
        if !js_truthy(item) {
            continue;
        }
        match item.get("role") {
            Some(role) if role.as_str() != Some("user") => continue,
            None if item
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| NON_USER_TYPES.contains(&kind)) =>
            {
                continue
            }
            _ => {}
        }
        match either(item, "content", "text") {
            Some(Value::String(text)) if !js_trim(text).is_empty() => return text.clone(),
            Some(Value::Array(parts)) => {
                let mut texts = Vec::new();
                for part in parts {
                    match part {
                        Value::String(text) => texts.push(text.as_str()),
                        Value::Object(map) => {
                            let kind = map.get("type").and_then(Value::as_str).unwrap_or("");
                            if !kind.is_empty()
                                && !matches!(kind, "text" | "input_text" | "output_text")
                            {
                                continue;
                            }
                            if let Some(Value::String(text)) = either(part, "text", "input_text") {
                                texts.push(text);
                            }
                        }
                        _ => {}
                    }
                }
                if !texts.is_empty() {
                    return js_trim(&texts.join(" ")).to_owned();
                }
            }
            _ => {}
        }
    }
    String::new()
}

/// The retrieval query of `injectMemoryAndSkills`: the last user text of
/// `messages`, else of a Responses `input`.
pub(crate) fn last_user_query(body: &Value) -> String {
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        let query = pick_query(messages);
        if !query.is_empty() {
            return query;
        }
    }
    body.get("input")
        .and_then(Value::as_array)
        .map(|input| pick_query(input))
        .unwrap_or_default()
}

/// Legacy `isNoMemoryRequested`: `x-omniroute-no-memory` is true, 1 or yes.
pub(crate) fn no_memory_requested(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get("x-omniroute-no-memory")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| matches!(js_trim(value).to_lowercase().as_str(), "true" | "1" | "yes"))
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
        assert!(validate_setting(serde_json::json!({"embeddingProviderModel": " x"})).is_err());
        assert_eq!(
            validate_setting(serde_json::json!({"embeddingProviderModel": "memory-embed"}))
                .unwrap()["embeddingProviderModel"],
            "memory-embed"
        );
        let mut rows = Map::new();
        rows.insert(
            "memoryEmbeddingProviderModel".into(),
            serde_json::json!("openai/te3"),
        );
        assert_eq!(
            legacy_settings(&rows).embedding_provider_model.as_deref(),
            Some("openai/te3")
        );
        rows.insert("memoryEmbeddingSource".into(), serde_json::json!("static"));
        assert_eq!(legacy_settings(&rows).embedding_provider_model, None);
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
            classify_legacy_setting("skillsEnabled", &json!(false)),
            None
        );
        assert_eq!(
            classify_legacy_setting("memoryEmbeddingSource", &json!("auto")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("memoryEmbeddingSource", &json!("remote")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("memoryEmbeddingSource", &json!("transformers")),
            Some(LegacySetting::Refused(LOCAL_EMBEDDINGS_GAP))
        );
        assert_eq!(
            classify_legacy_setting(
                "memoryEmbeddingProviderModel",
                &json!("openai/text-embedding-3-small")
            ),
            Some(LegacySetting::Imported)
        );
        assert_eq!(
            classify_legacy_setting("memoryEmbeddingProviderModel", &json!("")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("memoryEmbeddingCustomModelId", &json!("bge")),
            Some(LegacySetting::Refused(EMBEDDINGS_GAP))
        );
        assert_eq!(
            classify_legacy_setting("memoryVectorStore", &json!("sqlite-vec")),
            Some(LegacySetting::AtDefault)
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
            Some(LegacySetting::Refused(QDRANT_GAP))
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

    fn fact_values(facts: &[Fact]) -> Value {
        Value::Array(
            facts
                .iter()
                .map(|fact| {
                    serde_json::json!({
                        "key": fact.key,
                        "content": fact.content,
                        "type": fact.memory_type,
                        "category": fact.category,
                    })
                })
                .collect(),
        )
    }

    #[test]
    fn fact_patterns_are_the_legacy_ones() {
        let oracle = oracle();
        let legacy: Vec<Vec<(String, String)>> =
            serde_json::from_value(oracle["patterns"].clone()).unwrap();
        for ((_, _, sources), legacy) in FACT_PATTERNS.iter().zip(&legacy) {
            let ours: Vec<(String, String)> = sources
                .iter()
                .map(|source| ((*source).to_owned(), "gi".to_owned()))
                .collect();
            assert_eq!(&ours, legacy);
        }
    }

    #[test]
    fn facts_are_extracted_like_the_legacy_extractor() {
        let oracle = oracle();
        for case in oracle["facts"].as_array().unwrap() {
            let text = case[0].as_str().unwrap();
            assert_eq!(fact_values(&extract_facts(text)), case[1], "{text:?}");
        }
        let capped = oracle["capped"].as_array().unwrap();
        let inputs = [
            format!(
                "I prefer the beginning. {}I like the end",
                "z ".repeat(40_000)
            ),
            format!(
                "I prefer the beginning. {} I like the end",
                "y".repeat(70_000)
            ),
        ];
        for (input, case) in inputs.iter().zip(capped) {
            assert_eq!(Value::from(input.encode_utf16().count()), case[0]);
            assert_eq!(fact_values(&extract_facts(input)), case[1]);
        }
    }

    #[test]
    fn retrieval_plans_follow_the_legacy_config() {
        let oracle = oracle();
        for case in oracle["plans"].as_array().unwrap() {
            let settings = legacy_settings(case[0].as_object().unwrap());
            let query = case[1].as_str().unwrap_or("");
            let expected = &case[2];
            match retrieval_plan(&settings, query) {
                None => assert_eq!(expected["enabled"], false, "{case}"),
                Some(plan) => {
                    assert_eq!(expected["enabled"], true, "{case}");
                    assert_eq!(Value::from(plan.max_tokens), expected["maxTokens"]);
                    assert_eq!(Value::from(plan.retention_days), expected["retentionDays"]);
                    let strategy = match plan.retrieval {
                        Retrieval::Exact => "exact",
                        Retrieval::Semantic => "semantic",
                        Retrieval::Hybrid => "hybrid",
                    };
                    assert_eq!(expected["retrievalStrategy"], strategy, "{case}");
                    assert_eq!(
                        plan.query.map_or(Value::Null, Value::String),
                        expected.get("query").cloned().unwrap_or(Value::Null),
                        "{case}"
                    );
                }
            }
        }
    }

    #[test]
    fn scores_and_token_estimates_match_the_legacy_scoring() {
        let oracle = oracle();
        for case in oracle["scores"].as_array().unwrap() {
            let memory = &case[0];
            let score = relevance_score(
                memory["content"].as_str().unwrap(),
                memory["key"].as_str().unwrap(),
                &memory["metadata"].to_string(),
                case[1].as_str().unwrap(),
            );
            assert_eq!(Value::from(score), case[2], "{case}");
        }
        for case in oracle["tokens"].as_array().unwrap() {
            let text = match &case[0] {
                Value::String(text) => text.clone(),
                other => "x".repeat(other["repeat"].as_u64().unwrap() as usize),
            };
            assert_eq!(Value::from(estimate_tokens(&text)), case[1]);
        }
        assert_eq!(
            sanitize_fts5_query("hello, wörld! a-b"),
            "\"hello\" \"wörld\" \"a\" \"b\""
        );
        assert_eq!(sanitize_fts5_query(" ** "), "");
    }

    #[test]
    fn memories_are_injected_like_the_legacy_injector() {
        let oracle = oracle();
        for case in oracle["injections"].as_array().unwrap() {
            let mut body = case[0].clone();
            let contents: Vec<&str> = case[1]
                .as_array()
                .unwrap()
                .iter()
                .map(|content| content.as_str().unwrap())
                .collect();
            if let Some(text) = memory_context(contents) {
                inject(
                    &mut body,
                    &text,
                    case[2].as_str(),
                    case[3].as_bool().unwrap(),
                );
            }
            assert_eq!(body, case[4], "{case}");
        }
        for case in oracle["should_inject"].as_array().unwrap() {
            let expected = case[1].as_bool().unwrap() && should_inject(&case[0]);
            assert_eq!(Value::Bool(expected), case[2], "{case}");
        }
        for case in oracle["cache_bodies"].as_array().unwrap() {
            assert_eq!(Value::Bool(has_cache_control(&case[0])), case[1], "{case}");
        }
    }

    #[test]
    fn conversation_texts_are_read_like_the_legacy_extractors() {
        let oracle = oracle();
        for case in oracle["request_texts"].as_array().unwrap() {
            assert_eq!(request_text(&case[0]), case[1], "{case}");
            assert_eq!(last_user_query(&case[0]), case[2], "{case}");
        }
        for case in oracle["queries"].as_array().unwrap() {
            assert_eq!(last_user_query(&case[0]), case[1], "{case}");
        }
        for case in oracle["responses"].as_array().unwrap() {
            assert_eq!(response_text(&case[0]), case[1], "{case}");
        }
        let chat = b"data: {\"choices\":[{\"delta\":{\"content\":\" I prefer\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\" tea \"}}]}\n\ndata: [DONE]\n\n";
        assert_eq!(stream_response_text(chat), "I prefer tea");
        let messages = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"a \"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"b\"}}\n\n";
        assert_eq!(stream_response_text(messages), "a\nb");
        let responses = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"out\"}\n\n";
        assert_eq!(stream_response_text(responses), "out");
        let mut headers = axum::http::HeaderMap::new();
        assert!(!no_memory_requested(&headers));
        headers.insert("x-omniroute-no-memory", " YES ".parse().unwrap());
        assert!(no_memory_requested(&headers));
    }
}
