//! The prompt compression plan of a request, ported from the legacy
//! `planFromHeader`, `deriveDefaultPlanFromConfig`, `deriveDefaultPlan`,
//! `isCompressionExcluded` and `resolveCompressionHeader`, for the engines
//! ported so far (`lite`, `session-dedup`, `ccr`, `rtk`, `headroom`,
//! `relevance`, `caveman`, `aggressive`, `llmlingua` (its fallback without a
//! model) and `ultra`).
//!
//! Compression is the `compression` global setting, off unless enabled; on,
//! a plan still has to come from a per-request header
//! (`x-omniroute-compression`, or `x-red-router-token-saver`), a routing combo,
//! a large input, an explicit engines map or `defaultMode`, as in the legacy router, where enabling
//! alone runs nothing. The plan runs on the client body before translation
//! and reports the legacy stats (`compression_stats`) that the response
//! header annotation and `compression_analytics` read.

use crate::compression_aggressive::{AggressiveOptions, Fraction, Thresholds, ToolStrategies};
use crate::compression_caveman::{CavemanOptions, Intensity, LanguageOptions};
use crate::compression_rtk::{RtkIntensity, RtkOptions};
use crate::compression_ultra::UltraOptions;
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The engines ported so far, in the legacy catalog order (which is also
/// their stack order: session-dedup 3, ccr 4, lite 5, rtk 10,
/// codex-responses 12, headroom 15, relevance 18, caveman 20, aggressive 30,
/// llmlingua 35, ultra 40).
const ENGINES: [&str; 11] = [
    "session-dedup",
    "ccr",
    "lite",
    "rtk",
    "codex-responses",
    "headroom",
    "relevance",
    "caveman",
    "aggressive",
    "llmlingua",
    "ultra",
];
/// The seeded legacy default combo, `[session-dedup, lite]`.
const DEFAULT_COMBO_ID: &str = "default-caveman";
const DEFAULT_COMBO_NAME: &str = "standard savings";
const MAX_EXCLUSIONS: usize = 200;
const MAX_EXCLUSION_LENGTH: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DefaultMode {
    #[default]
    Off,
    Lite,
    /// Caveman alone (legacy `standard`).
    Standard,
    /// RTK alone.
    Rtk,
    /// Aggressive alone.
    Aggressive,
    /// Ultra alone.
    Ultra,
    /// The Responses tool output engine alone.
    #[serde(rename = "codex-responses")]
    CodexResponses,
    /// The legacy default combo.
    Stacked,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EngineToggle {
    pub(crate) enabled: bool,
    /// The intensity of the engine's stacked step: lite, full or ultra for
    /// caveman, minimal, standard or aggressive for rtk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) level: Option<String>,
}

/// Legacy `rtkConfig` (`DEFAULT_RTK_CONFIG` when unset), the stages the
/// daemon runs.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RtkSettings {
    /// Whether `engine:rtk` is offered without an explicit engines map (a
    /// stacked rtk step always runs, as in the legacy adapter).
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) intensity: RtkIntensity,
    #[serde(default = "enabled")]
    pub(crate) apply_to_tool_results: bool,
    #[serde(default)]
    pub(crate) apply_to_assistant_messages: bool,
    #[serde(default)]
    pub(crate) enabled_filters: Vec<String>,
    #[serde(default)]
    pub(crate) disabled_filters: Vec<String>,
    #[serde(default = "default_max_lines")]
    pub(crate) max_lines_per_result: u32,
    #[serde(default = "default_max_chars")]
    pub(crate) max_chars_per_result: u32,
    #[serde(default = "default_dedup_threshold")]
    pub(crate) deduplicate_threshold: u32,
}

impl Default for RtkSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: RtkIntensity::Minimal,
            apply_to_tool_results: true,
            apply_to_assistant_messages: false,
            enabled_filters: Vec::new(),
            disabled_filters: Vec::new(),
            max_lines_per_result: default_max_lines(),
            max_chars_per_result: default_max_chars(),
            deduplicate_threshold: default_dedup_threshold(),
        }
    }
}

fn default_max_lines() -> u32 {
    120
}

fn default_max_chars() -> u32 {
    12000
}

fn default_dedup_threshold() -> u32 {
    3
}

/// Legacy `aggressive` (`DEFAULT_AGGRESSIVE_CONFIG` when unset).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AggressiveSettings {
    /// Whether `engine:aggressive` is offered without an explicit engines
    /// map (legacy `aggressive.enabled`).
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) thresholds: Thresholds,
    #[serde(default)]
    pub(crate) tool_strategies: ToolStrategies,
    #[serde(default = "enabled")]
    pub(crate) summarizer_enabled: bool,
    #[serde(default = "default_max_tokens_per_message")]
    pub(crate) max_tokens_per_message: u32,
    #[serde(default = "default_min_savings")]
    pub(crate) min_savings_threshold: Fraction,
}

impl Default for AggressiveSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            thresholds: Thresholds::default(),
            tool_strategies: ToolStrategies::default(),
            summarizer_enabled: true,
            max_tokens_per_message: default_max_tokens_per_message(),
            min_savings_threshold: default_min_savings(),
        }
    }
}

fn default_max_tokens_per_message() -> u32 {
    2048
}

fn default_min_savings() -> Fraction {
    Fraction(0.05)
}

/// Legacy `ultra` (`DEFAULT_ULTRA_CONFIG` when unset).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UltraSettings {
    /// Whether `engine:ultra` is offered without an explicit engines map.
    #[serde(default)]
    pub(crate) enabled: bool,
    /// The fraction of words kept.
    #[serde(default = "default_compression_rate")]
    pub(crate) compression_rate: Fraction,
    /// Words scoring under this are prune candidates.
    #[serde(default = "default_min_score")]
    pub(crate) min_score_threshold: Fraction,
    /// With a model path, the legacy SLM tier's fallback when the model is
    /// unavailable (always, here): aggressive, else the heuristic.
    #[serde(default = "enabled")]
    pub(crate) slm_fallback_to_aggressive: bool,
    /// The legacy local SLM model; the daemon does not load it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model_path: Option<String>,
    /// Messages up to this many tokens are left alone (0: none are).
    #[serde(default)]
    pub(crate) max_tokens_per_message: u32,
}

impl Default for UltraSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            compression_rate: default_compression_rate(),
            min_score_threshold: default_min_score(),
            slm_fallback_to_aggressive: true,
            model_path: None,
            max_tokens_per_message: 0,
        }
    }
}

fn default_compression_rate() -> Fraction {
    Fraction(0.5)
}

fn default_min_score() -> Fraction {
    Fraction(0.3)
}

/// Legacy `headroom` (`DEFAULT_HEADROOM_CONFIG` when unset).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HeadroomSettings {
    /// The fewest objects an array needs to be compacted.
    #[serde(default = "default_min_rows")]
    pub(crate) min_rows: u32,
}

impl Default for HeadroomSettings {
    fn default() -> Self {
        Self {
            min_rows: default_min_rows(),
        }
    }
}

fn default_min_rows() -> u32 {
    crate::compression_headroom::DEFAULT_MIN_ROWS
}

/// Legacy `codexResponsesConfig` (`DEFAULT_CODEX_RESPONSES_CONFIG` when
/// unset). Selecting the engine enables it; `enabled` is kept for the
/// legacy round trip.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CodexResponsesSettings {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default = "default_min_bytes")]
    pub(crate) min_bytes: u32,
    #[serde(default = "default_max_output_bytes")]
    pub(crate) max_output_bytes: u32,
    #[serde(default = "default_max_candidate_bytes")]
    pub(crate) max_candidate_bytes: u32,
    #[serde(default = "default_codex_max_lines")]
    pub(crate) max_lines: u32,
    #[serde(default = "default_min_search_matches")]
    pub(crate) min_search_matches: u32,
    #[serde(default = "default_min_log_lines")]
    pub(crate) min_log_lines: u32,
    /// Tools whose outputs are never rewritten (beside the built-in read,
    /// glob, grep, write, edit and web tools).
    #[serde(default = "default_preserve_tool_names")]
    pub(crate) preserve_tool_names: Vec<String>,
}

impl Default for CodexResponsesSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            min_bytes: default_min_bytes(),
            max_output_bytes: default_max_output_bytes(),
            max_candidate_bytes: default_max_candidate_bytes(),
            max_lines: default_codex_max_lines(),
            min_search_matches: default_min_search_matches(),
            min_log_lines: default_min_log_lines(),
            preserve_tool_names: default_preserve_tool_names(),
        }
    }
}

fn default_min_bytes() -> u32 {
    512
}

fn default_max_output_bytes() -> u32 {
    2 * 1024 * 1024
}

fn default_max_candidate_bytes() -> u32 {
    512 * 1024
}

fn default_codex_max_lines() -> u32 {
    160
}

fn default_min_search_matches() -> u32 {
    8
}

fn default_min_log_lines() -> u32 {
    24
}

/// Legacy `DEFAULT_CODEX_RESPONSES_CONFIG.preserveToolNames`.
pub(crate) fn default_preserve_tool_names() -> Vec<String> {
    [
        "Read",
        "Glob",
        "Grep",
        "Write",
        "Edit",
        "WebSearch",
        "WebFetch",
        "read",
        "glob",
        "grep",
        "write",
        "edit",
        "web_search",
        "web_fetch",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Legacy `languageConfig`: which caveman rule pack runs.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LanguageSettings {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default = "default_language")]
    pub(crate) default_language: String,
    #[serde(default = "enabled")]
    pub(crate) auto_detect: bool,
    #[serde(default = "default_packs")]
    pub(crate) enabled_packs: Vec<String>,
}

impl Default for LanguageSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            default_language: default_language(),
            auto_detect: true,
            enabled_packs: default_packs(),
        }
    }
}

fn default_language() -> String {
    "en".to_owned()
}

fn default_packs() -> Vec<String> {
    vec!["en".to_owned()]
}

/// The pipeline of the seeded default compression combo
/// (`default-caveman`): lossless `[session-dedup, lite]` for newer
/// installs, `[rtk standard, caveman full]` for older ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum DefaultCombo {
    #[default]
    #[serde(rename = "lossless")]
    Lossless,
    #[serde(rename = "rtk-caveman")]
    RtkCaveman,
}

/// Legacy `cavemanConfig` (`DEFAULT_CAVEMAN_CONFIG` when unset).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CavemanSettings {
    /// Whether caveman runs as a stacked step (alone, as the `standard`
    /// mode, it always runs).
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default = "default_compress_roles")]
    pub(crate) compress_roles: Vec<String>,
    #[serde(default)]
    pub(crate) skip_rules: Vec<String>,
    #[serde(default = "default_min_message_length")]
    pub(crate) min_message_length: u32,
    /// JavaScript regular expressions whose matches are never compressed.
    #[serde(default = "crate::compression_caveman::default_preserve_patterns")]
    pub(crate) preserve_patterns: Vec<String>,
    #[serde(default)]
    pub(crate) intensity: Intensity,
}

impl Default for CavemanSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            compress_roles: default_compress_roles(),
            skip_rules: Vec::new(),
            min_message_length: default_min_message_length(),
            preserve_patterns: crate::compression_caveman::default_preserve_patterns(),
            intensity: Intensity::Lite,
        }
    }
}

fn default_compress_roles() -> Vec<String> {
    vec!["user".to_owned()]
}

fn default_min_message_length() -> u32 {
    50
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LiteSettings {
    #[serde(default = "enabled")]
    pub(crate) compress_tool_results: bool,
    #[serde(default)]
    pub(crate) max_tool_length: Option<u32>,
}

impl Default for LiteSettings {
    fn default() -> Self {
        Self {
            compress_tool_results: true,
            max_tool_length: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SessionDedupSettings {
    #[serde(default = "default_min_block_chars")]
    pub(crate) min_block_chars: u32,
}

impl Default for SessionDedupSettings {
    fn default() -> Self {
        Self {
            min_block_chars: default_min_block_chars(),
        }
    }
}

fn enabled() -> bool {
    true
}

fn default_min_block_chars() -> u32 {
    80
}

/// Legacy `ccr` (`normalizeCcrConfig` over `DEFAULT_CCR_CONFIG`): the
/// smallest block the CCR engine replaces and how steeply retrieved blocks
/// resist compression (1 disables the ramp).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CcrSettings {
    #[serde(default = "default_ccr_min_chars")]
    pub(crate) min_chars: u32,
    #[serde(default = "default_ccr_ramp_factor")]
    pub(crate) retrieval_ramp_factor: u32,
}

impl Default for CcrSettings {
    fn default() -> Self {
        Self {
            min_chars: default_ccr_min_chars(),
            retrieval_ramp_factor: default_ccr_ramp_factor(),
        }
    }
}

fn default_ccr_min_chars() -> u32 {
    crate::compression_ccr::DEFAULT_MIN_CHARS
}

fn default_ccr_ramp_factor() -> u32 {
    crate::compression_ccr::DEFAULT_RAMP_FACTOR
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProactiveConfig {
    pub(crate) threshold_ratio: Fraction,
}

impl Default for ProactiveConfig {
    fn default() -> Self {
        Self {
            threshold_ratio: Fraction(0.7),
        }
    }
}

fn auto_mode() -> DefaultMode {
    DefaultMode::Lite
}

/// The `compression` setting (legacy `key_value` namespace `compression`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CompressionSettings {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) default_mode: DefaultMode,
    #[serde(default)]
    pub(crate) combo_overrides: BTreeMap<String, DefaultMode>,
    #[serde(default)]
    pub(crate) auto_trigger_tokens: u64,
    #[serde(default = "auto_mode")]
    pub(crate) auto_trigger_mode: DefaultMode,
    #[serde(default)]
    pub(crate) proactive_config: ProactiveConfig,
    /// An explicit per-engine map (the legacy panel); unset, `defaultMode`
    /// decides.
    #[serde(default)]
    pub(crate) engines: Option<BTreeMap<String, EngineToggle>>,
    #[serde(default = "enabled")]
    pub(crate) preserve_system_prompt: bool,
    #[serde(default)]
    pub(crate) lite: LiteSettings,
    #[serde(default)]
    pub(crate) session_dedup: SessionDedupSettings,
    #[serde(default)]
    pub(crate) ccr: CcrSettings,
    #[serde(default)]
    pub(crate) caveman: CavemanSettings,
    #[serde(default)]
    pub(crate) rtk: RtkSettings,
    #[serde(default)]
    pub(crate) aggressive: AggressiveSettings,
    #[serde(default)]
    pub(crate) ultra: UltraSettings,
    #[serde(default)]
    pub(crate) codex_responses: CodexResponsesSettings,
    #[serde(default)]
    pub(crate) headroom: HeadroomSettings,
    #[serde(default)]
    pub(crate) language: LanguageSettings,
    #[serde(default)]
    pub(crate) default_combo: DefaultCombo,
    /// Model globs (`*` matches anything) compression never touches.
    #[serde(default)]
    pub(crate) exclusions: Vec<String>,
}

impl Default for CompressionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            default_mode: DefaultMode::Off,
            combo_overrides: BTreeMap::new(),
            auto_trigger_tokens: 0,
            auto_trigger_mode: auto_mode(),
            proactive_config: ProactiveConfig::default(),
            engines: None,
            preserve_system_prompt: true,
            lite: LiteSettings::default(),
            session_dedup: SessionDedupSettings::default(),
            ccr: CcrSettings::default(),
            caveman: CavemanSettings::default(),
            rtk: RtkSettings::default(),
            aggressive: AggressiveSettings::default(),
            ultra: UltraSettings::default(),
            codex_responses: CodexResponsesSettings::default(),
            headroom: HeadroomSettings::default(),
            language: LanguageSettings::default(),
            default_combo: DefaultCombo::Lossless,
            exclusions: Vec::new(),
        }
    }
}

impl CompressionSettings {
    /// The stored form: known engines only, bounded limits and the legacy
    /// `normalizeCompressionExclusions` (trimmed, lowercased, unique).
    pub(crate) fn normalized(mut self) -> Result<Self, &'static str> {
        if !(0.1..=0.99).contains(&self.proactive_config.threshold_ratio.0) {
            return Err("compression thresholdRatio must be between 0.1 and 0.99");
        }
        if self.combo_overrides.keys().any(|id| id.trim().is_empty()) {
            return Err("compression combo name is required");
        }
        if self
            .engines
            .as_ref()
            .is_some_and(|engines| engines.keys().any(|id| !ENGINES.contains(&id.as_str())))
        {
            return Err("compression engine is not available");
        }
        let valid_level = |id: &str, level: &str| match id {
            "caveman" => Intensity::parse(level).is_some(),
            "rtk" => RtkIntensity::parse(level).is_some(),
            _ => false,
        };
        let language =
            |language: &String| crate::compression_caveman::LANGUAGES.contains(&language.as_str());
        if self.engines.as_ref().is_some_and(|engines| {
            engines.iter().any(|(id, engine)| {
                engine
                    .level
                    .as_deref()
                    .is_some_and(|level| !valid_level(id, level))
            })
        }) || !(2..=100).contains(&self.rtk.deduplicate_threshold)
            || [
                self.aggressive.thresholds.full_summary,
                self.aggressive.thresholds.moderate,
                self.aggressive.thresholds.light,
                self.aggressive.thresholds.verbatim,
            ]
            .iter()
            .any(|threshold| !(1..=100).contains(threshold))
            || !(256..=32_768).contains(&self.aggressive.max_tokens_per_message)
            || !(0.0..=1.0).contains(&self.aggressive.min_savings_threshold.0)
            || !(2..=10_000).contains(&self.headroom.min_rows)
            || self.codex_responses.min_bytes > 2_000_000
            || !(1..=10_000_000).contains(&self.codex_responses.max_output_bytes)
            || !(1..=2_000_000).contains(&self.codex_responses.max_candidate_bytes)
            || !(1..=10_000).contains(&self.codex_responses.max_lines)
            || !(2..=10_000).contains(&self.codex_responses.min_search_matches)
            || !(2..=10_000).contains(&self.codex_responses.min_log_lines)
            || self.codex_responses.preserve_tool_names.len() > 200
            || self
                .codex_responses
                .preserve_tool_names
                .iter()
                .any(|name| name.trim().is_empty() || name.len() > 200)
            || !(0.0..=1.0).contains(&self.ultra.compression_rate.0)
            || !(0.0..=1.0).contains(&self.ultra.min_score_threshold.0)
            || self.ultra.max_tokens_per_message > 32_768
            || self
                .ultra
                .model_path
                .as_ref()
                .is_some_and(|path| path.len() > 4096)
            || self.rtk.max_lines_per_result > 100_000
            || self.rtk.max_chars_per_result > 1_000_000
            || self.rtk.enabled_filters.len() > 200
            || self.rtk.disabled_filters.len() > 200
            || !language(&self.language.default_language)
            || self.language.enabled_packs.is_empty()
            || !self.language.enabled_packs.iter().all(language)
        {
            return Err("invalid compression settings");
        }
        if self
            .lite
            .max_tool_length
            .is_some_and(|length| !(256..=1_000_000).contains(&length))
            || !(1..=100_000).contains(&self.session_dedup.min_block_chars)
            || !(100..=1_000_000).contains(&self.ccr.min_chars)
            || !(1..=100).contains(&self.ccr.retrieval_ramp_factor)
            || self.caveman.min_message_length > 1_000_000
            || self
                .caveman
                .compress_roles
                .iter()
                .any(|role| !["user", "assistant", "system"].contains(&role.as_str()))
            || self.caveman.skip_rules.len() > 200
            || self.caveman.skip_rules.iter().any(|rule| rule.len() > 200)
            || self.caveman.preserve_patterns.len() > 50
            || self
                .caveman
                .preserve_patterns
                .iter()
                .any(|pattern| pattern.len() > 2000)
            || self.exclusions.len() > MAX_EXCLUSIONS
            || self
                .exclusions
                .iter()
                .any(|pattern| pattern.chars().count() > MAX_EXCLUSION_LENGTH)
        {
            return Err("invalid compression settings");
        }
        let mut exclusions: Vec<String> = Vec::new();
        for pattern in &self.exclusions {
            let pattern = pattern.trim().to_lowercase();
            if !pattern.is_empty() && !exclusions.contains(&pattern) {
                exclusions.push(pattern);
            }
        }
        self.exclusions = exclusions;
        self.ultra.model_path = self
            .ultra
            .model_path
            .take()
            .map(|path| path.trim().to_owned())
            .filter(|path| !path.is_empty());
        Ok(self)
    }

    /// The engines map the plan reads: the explicit one, or (legacy display
    /// backfill `deriveEnginesMap`) the default combo's engines, caveman
    /// when its settings or the `standard` default mode turn it on.
    fn engine_on(&self, id: &str) -> bool {
        match &self.engines {
            Some(engines) => engines.get(id).is_some_and(|engine| engine.enabled),
            None if id == "caveman" => {
                self.caveman.enabled || self.default_mode == DefaultMode::Standard
            }
            None if id == "rtk" => self.rtk.enabled || self.default_mode == DefaultMode::Rtk,
            None if id == "aggressive" => {
                self.aggressive.enabled || self.default_mode == DefaultMode::Aggressive
            }
            None if id == "ultra" => self.ultra.enabled || self.default_mode == DefaultMode::Ultra,
            // Structural: on when in the default combo, which never holds it.
            None if matches!(id, "headroom" | "relevance" | "llmlingua" | "ccr") => false,
            None if id == "codex-responses" => self.default_mode == DefaultMode::CodexResponses,
            None => ENGINES.contains(&id),
        }
    }

    /// The level of an engine in the explicit map.
    fn level(&self, id: &str) -> Option<&str> {
        self.engines
            .as_ref()
            .and_then(|engines| engines.get(id))
            .and_then(|engine| engine.level.as_deref())
    }

    /// The options of an rtk run (legacy `mergeRtkConfig`).
    fn rtk_options(&self, intensity: RtkIntensity) -> RtkOptions {
        RtkOptions {
            intensity,
            apply_to_tool_results: self.rtk.apply_to_tool_results,
            apply_to_assistant_messages: self.rtk.apply_to_assistant_messages,
            enabled_filters: self.rtk.enabled_filters.clone(),
            disabled_filters: self.rtk.disabled_filters.clone(),
            max_lines_per_result: self.rtk.max_lines_per_result as usize,
            max_chars_per_result: self.rtk.max_chars_per_result as usize,
            deduplicate_threshold: self.rtk.deduplicate_threshold as usize,
        }
    }

    /// The options of an aggressive run (legacy `compressAggressive`).
    fn aggressive_options(&self) -> AggressiveOptions {
        AggressiveOptions {
            thresholds: self.aggressive.thresholds,
            tool_strategies: self.aggressive.tool_strategies,
            summarizer_enabled: self.aggressive.summarizer_enabled,
            max_tokens_per_message: self.aggressive.max_tokens_per_message as usize,
            min_savings_threshold: self.aggressive.min_savings_threshold.0,
            preserve_system_prompt: self.preserve_system_prompt,
        }
    }

    /// The options of an ultra run (legacy `ultraCompressHeuristic`).
    fn ultra_options(&self) -> UltraOptions {
        UltraOptions {
            compression_rate: self.ultra.compression_rate.0,
            min_score_threshold: self.ultra.min_score_threshold.0,
            max_tokens_per_message: self.ultra.max_tokens_per_message as usize,
            preserve_system_prompt: self.preserve_system_prompt,
        }
    }

    /// The bounds of a codex-responses run.
    fn codex_responses_options(&self) -> crate::compression_codex_responses::CodexResponsesOptions {
        let settings = &self.codex_responses;
        crate::compression_codex_responses::CodexResponsesOptions {
            min_bytes: settings.min_bytes as usize,
            max_output_bytes: settings.max_output_bytes as usize,
            max_candidate_bytes: settings.max_candidate_bytes as usize,
            max_lines: settings.max_lines as usize,
            min_search_matches: settings.min_search_matches as usize,
            min_log_lines: settings.min_log_lines as usize,
        }
    }

    /// The caveman language: the default combo's (its `en` pack, the
    /// operator's auto-detection), else the operator's `languageConfig`
    /// when enabled, else English.
    fn language_options(&self, combo: bool) -> Option<LanguageOptions> {
        if combo {
            return Some(LanguageOptions {
                default: "en".to_owned(),
                auto_detect: self.language.auto_detect,
                packs: vec!["en".to_owned()],
            });
        }
        self.language.enabled.then(|| LanguageOptions {
            default: self.language.default_language.clone(),
            auto_detect: self.language.auto_detect,
            packs: self.language.enabled_packs.clone(),
        })
    }

    /// The options of a caveman run (legacy `cavemanEngine.apply` and the
    /// `standard` mode): the system role is never compressed while the
    /// system prompt is preserved.
    fn caveman_options(&self, enabled: bool, intensity: Intensity, combo: bool) -> CavemanOptions {
        CavemanOptions {
            enabled,
            compress_roles: self
                .caveman
                .compress_roles
                .iter()
                .filter(|role| !self.preserve_system_prompt || role.as_str() != "system")
                .cloned()
                .collect(),
            skip_rules: self.caveman.skip_rules.clone(),
            min_message_length: self.caveman.min_message_length as usize,
            preserve_patterns: self.caveman.preserve_patterns.clone(),
            intensity,
            language: self.language_options(combo),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Engine {
    SessionDedup,
    Ccr,
    Lite,
    /// RTK with its step level.
    Rtk(Option<RtkIntensity>),
    /// Caveman with its step level.
    Caveman(Option<Intensity>),
    Aggressive,
    Ultra,
    Headroom,
    Relevance,
    Llmlingua,
    CodexResponses,
}

/// A resolved plan (legacy `DerivedPlan` with its source).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) mode: &'static str,
    pub(crate) pipeline: Vec<Engine>,
    pub(crate) source: &'static str,
    /// The compression combo whose pipeline runs (legacy
    /// `compressionComboId`): the seeded default combo, unless the explicit
    /// engines map derives the pipeline.
    pub(crate) combo: Option<&'static str>,
}

impl Plan {
    fn off(source: &'static str) -> Self {
        Self {
            mode: "off",
            pipeline: Vec::new(),
            source,
            combo: None,
        }
    }

    fn stacked(pipeline: Vec<Engine>, source: &'static str) -> Self {
        Self {
            mode: "stacked",
            pipeline,
            source,
            combo: None,
        }
    }

    /// Legacy `formatCompressionMeta`: `<mode>; source=<source>`.
    pub(crate) fn meta(&self) -> String {
        format!("{}; source={}", self.mode, self.source)
    }
}

fn engine_of(settings: &CompressionSettings, id: &str) -> Option<Engine> {
    match id {
        "session-dedup" => Some(Engine::SessionDedup),
        "ccr" => Some(Engine::Ccr),
        "lite" => Some(Engine::Lite),
        "rtk" => Some(Engine::Rtk(
            settings.level(id).and_then(RtkIntensity::parse),
        )),
        "caveman" => Some(Engine::Caveman(
            settings.level(id).and_then(Intensity::parse),
        )),
        "aggressive" => Some(Engine::Aggressive),
        "ultra" => Some(Engine::Ultra),
        "headroom" => Some(Engine::Headroom),
        "relevance" => Some(Engine::Relevance),
        "llmlingua" => Some(Engine::Llmlingua),
        "codex-responses" => Some(Engine::CodexResponses),
        _ => None,
    }
}

fn single(mode: &'static str, source: &'static str) -> Plan {
    Plan {
        mode,
        pipeline: Vec::new(),
        source,
        combo: None,
    }
}

/// Legacy `deriveDefaultPlan` over the ported engines: none on is off, lite
/// or caveman alone is its own mode (`lite`, `standard`), anything else
/// stacks in catalog order.
fn derive(settings: &CompressionSettings, on: &[&str], source: &'static str) -> Plan {
    match on {
        [] => Plan::off(source),
        ["lite"] => single("lite", source),
        ["caveman"] => single("standard", source),
        ["rtk"] => single("rtk", source),
        ["aggressive"] => single("aggressive", source),
        ["ultra"] => single("ultra", source),
        ["codex-responses"] => single("codex-responses", source),
        _ => Plan::stacked(
            on.iter().filter_map(|id| engine_of(settings, id)).collect(),
            source,
        ),
    }
}

/// Legacy `deriveDefaultPlanFromConfig`.
fn default_plan(settings: &CompressionSettings, source: &'static str) -> Plan {
    match &settings.engines {
        Some(_) => derive(
            settings,
            &ENGINES
                .into_iter()
                .filter(|id| settings.engine_on(id))
                .collect::<Vec<_>>(),
            source,
        ),
        None => mode_plan(settings.default_mode, source),
    }
}

fn mode_plan(mode: DefaultMode, source: &'static str) -> Plan {
    match mode {
        DefaultMode::Off => Plan::off(source),
        DefaultMode::Lite => single("lite", source),
        DefaultMode::Standard => single("standard", source),
        DefaultMode::Rtk => single("rtk", source),
        DefaultMode::Aggressive => single("aggressive", source),
        DefaultMode::Ultra => single("ultra", source),
        DefaultMode::CodexResponses => single("codex-responses", source),
        DefaultMode::Stacked => Plan::stacked(vec![Engine::SessionDedup, Engine::Lite], source),
    }
}

/// Legacy `planFromHeader`: `off`, `default`, `engine:<id>` (when that
/// engine is on) or the default combo by id or name; `None` falls through.
fn header_plan(settings: &CompressionSettings, header: &str) -> Option<Plan> {
    let header = header.trim();
    if header.is_empty() {
        return None;
    }
    let lower = header.to_lowercase();
    match lower.as_str() {
        "off" => return Some(Plan::off("request-header")),
        "default" => return Some(default_plan(settings, "request-header")),
        _ => {}
    }
    if let Some(id) = lower.strip_prefix("engine:") {
        let id = id.trim();
        return (engine_of(settings, id).is_some() && settings.engine_on(id))
            .then(|| derive(settings, &[id], "request-header"));
    }
    (lower == DEFAULT_COMBO_NAME || header == DEFAULT_COMBO_ID)
        .then(|| Plan::stacked(vec![Engine::SessionDedup, Engine::Lite], "request-header"))
}

/// Legacy `resolveCompressionHeader`: an explicit `x-omniroute-compression`
/// wins; `x-red-router-token-saver: off` is `off` and `on` is `default`.
pub(crate) fn request_header(headers: &HeaderMap) -> Option<String> {
    let value = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    if let Some(value) = value("x-omniroute-compression") {
        return Some(value);
    }
    match value("x-red-router-token-saver")?.to_lowercase().as_str() {
        "off" => Some("off".to_owned()),
        "on" => Some("default".to_owned()),
        _ => None,
    }
}

/// `^pattern$` with `*` matching anything (legacy `compilePattern`).
fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for middle in &parts[1..parts.len() - 1] {
        match rest.find(middle) {
            Some(index) => rest = &rest[index + middle.len()..],
            None => return false,
        }
    }
    text.len() >= first.len() + last.len()
}

/// Legacy `isCompressionExcluded` against the requested model: its whole id
/// and, for a `provider/model` id, the model after the provider.
pub(crate) fn excluded(settings: &CompressionSettings, model: &str) -> bool {
    let model = model.trim().to_lowercase();
    if model.is_empty() {
        return false;
    }
    let bare = model.split_once('/').map(|(_, bare)| bare);
    settings
        .exclusions
        .iter()
        .any(|pattern| glob(pattern, &model) || bare.is_some_and(|bare| glob(pattern, bare)))
}

/// Whether a stored (explicit) engines map derives a stacked pipeline of its
/// own (legacy `enginesMapDerivesStackedPipeline`).
fn explicit_stack(settings: &CompressionSettings) -> bool {
    settings.engines.is_some() && default_plan(settings, "default").mode == "stacked"
}

/// Legacy chatCore after `selectCompressionPlan`: a stacked plan runs the
/// seeded default combo (`[session-dedup, lite]`, tagged with its id)
/// unless the explicit engines map derives the pipeline, which then runs
/// as planned. So a header naming one engine of an install without an
/// explicit map still runs the whole default combo, as in the legacy router.
fn settle(settings: &CompressionSettings, mut plan: Plan) -> Plan {
    if plan.mode == "stacked" && !explicit_stack(settings) {
        plan.pipeline = match settings.default_combo {
            DefaultCombo::Lossless => vec![Engine::SessionDedup, Engine::Lite],
            DefaultCombo::RtkCaveman => vec![
                Engine::Rtk(Some(RtkIntensity::Standard)),
                Engine::Caveman(Some(Intensity::Full)),
            ],
        };
        plan.combo = Some(DEFAULT_COMBO_ID);
    }
    plan
}

pub(crate) fn resolve(settings: &CompressionSettings, header: Option<&str>) -> Plan {
    resolve_for_request(settings, header, None, || 0)
}

/// Legacy resolveBasePlan. Defer counting input until the auto-trigger can win.
pub(crate) fn resolve_for_request(
    settings: &CompressionSettings,
    header: Option<&str>,
    combo_id: Option<&str>,
    estimate_tokens: impl FnOnce() -> u64,
) -> Plan {
    if !settings.enabled {
        return Plan::off("off");
    }
    let plan = if let Some(plan) = header.and_then(|h| header_plan(settings, h)) {
        plan
    } else if let Some(&mode) = combo_id.and_then(|id| settings.combo_overrides.get(id)) {
        mode_plan(mode, "routing-override")
    } else if settings.auto_trigger_tokens > 0 && estimate_tokens() >= settings.auto_trigger_tokens
    {
        mode_plan(settings.auto_trigger_mode, "auto-trigger")
    } else {
        default_plan(settings, "default")
    };
    settle(settings, plan)
}

/// One engine of a stacked run (legacy `engineBreakdown` entry); an engine
/// that found nothing to do counts zero tokens.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Step {
    pub(crate) engine: &'static str,
    pub(crate) original_tokens: i64,
    pub(crate) compressed_tokens: i64,
    pub(crate) duration_ms: Option<i64>,
}

/// The legacy `CompressionStats` of a run, as far as analytics and the
/// response header read them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stats {
    /// `lite`, `standard` (caveman alone), or `stacked` for a pipeline.
    pub(crate) engine: &'static str,
    pub(crate) original_tokens: i64,
    pub(crate) compressed_tokens: i64,
    pub(crate) rules: Vec<String>,
    pub(crate) duration_ms: Option<f64>,
    pub(crate) breakdown: Vec<Step>,
    /// The stacked output grew, or caveman kept a text part whose preserved
    /// spans it changed.
    pub(crate) fallback_applied: bool,
}

/// What a plan did to the body (legacy `CompressionResult`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Outcome {
    pub(crate) compressed: bool,
    /// `None` when nothing ran or `lite` changed nothing.
    pub(crate) stats: Option<Stats>,
}

impl Outcome {
    /// The `X-OmniRoute-Compression` value: the plan, then (legacy
    /// `formatCompressionAnnotation`) the tokens and rules of a run that
    /// applied any rule.
    pub(crate) fn header(&self, plan: &Plan) -> String {
        let meta = plan.meta();
        let annotation = self.stats.as_ref().map(|stats| {
            crate::compression_stats::annotation(
                stats.original_tokens,
                stats.compressed_tokens,
                &stats.rules,
            )
        });
        match annotation {
            Some(annotation) if !annotation.is_empty() => format!("{meta}; {annotation}"),
            _ => meta,
        }
    }
}

fn run_lite(settings: &CompressionSettings, body: &Value) -> Option<Value> {
    let (next, techniques) = crate::compression_lossless::apply_lite(
        body,
        &crate::compression_lossless::LiteOptions {
            preserve_system_prompt: settings.preserve_system_prompt,
            compress_tool_results: settings.lite.compress_tool_results,
            max_tool_length: settings.lite.max_tool_length.map(f64::from),
            supports_vision: None,
        },
    );
    (!techniques.is_empty()).then_some(next)
}

/// An aggressive run on a `messages[]` body: the compressed body and
/// whether it saved anything (legacy `savingsPercent > 0`); `None` without
/// messages.
fn run_aggressive(settings: &CompressionSettings, body: &Value) -> Option<(Value, bool)> {
    let messages = body.get("messages").and_then(Value::as_array)?;
    if messages.is_empty() {
        return None;
    }
    let result = crate::compression_aggressive::compress(messages, &settings.aggressive_options());
    let mut next = body.clone();
    next["messages"] = Value::Array(result.messages);
    Some((next, result.savings_percent > 0.0))
}

/// An ultra run on a `messages[]` body: the compressed body and whether it
/// saved anything (legacy `savingsPercent > 0`); `None` without messages.
fn run_ultra(settings: &CompressionSettings, body: &Value) -> Option<(Value, bool)> {
    let messages = body.get("messages").and_then(Value::as_array)?;
    if messages.is_empty() {
        return None;
    }
    let result = crate::compression_ultra::compress(messages, &settings.ultra_options());
    let mut next = body.clone();
    next["messages"] = Value::Array(result.messages);
    Some((next, result.savings_percent > 0.0))
}

/// A headroom step on a `messages[]` body: the compacted body when an
/// array was compacted (legacy `headroomEngine.apply`).
fn run_headroom(settings: &CompressionSettings, body: &Value) -> Option<Value> {
    let messages = body.get("messages").and_then(Value::as_array)?;
    if messages.is_empty() {
        return None;
    }
    let crushed =
        crate::compression_headroom::crush_messages(messages, settings.headroom.min_rows)?;
    let mut next = body.clone();
    next["messages"] = Value::Array(crushed);
    Some(next)
}

/// A relevance step on a `messages[]` body (legacy `relevanceEngine.apply`,
/// which the stacked runner gives no settings): the body when a user message
/// lost a sentence.
fn run_relevance(body: &Value) -> Option<Value> {
    let messages = body.get("messages").and_then(Value::as_array)?;
    let kept = crate::compression_relevance::compress(
        messages,
        &crate::compression_relevance::RelevanceOptions::default(),
    )?;
    let mut next = body.clone();
    next["messages"] = Value::Array(kept);
    Some(next)
}

/// A CCR step (legacy `ccrEngine.apply` with the `ccr` detail settings):
/// the body with its large blocks behind retrieve markers, stored for the
/// client key, and the number of blocks replaced.
fn run_ccr(
    settings: &CompressionSettings,
    body: &Value,
    principal: Option<&str>,
) -> Option<(Value, usize)> {
    let options = crate::compression_ccr::EngineOptions {
        min_chars: f64::from(settings.ccr.min_chars),
        ramp_factor: f64::from(settings.ccr.retrieval_ramp_factor),
    };
    let now = crate::compression_ccr::now_ms();
    crate::compression_ccr::with_store(|store| store.apply(body, &options, principal, now))
}

fn run_session_dedup(settings: &CompressionSettings, body: &Value) -> Option<(Value, usize)> {
    let (next, count) = crate::compression_lossless::apply_session_dedup(
        body,
        crate::compression_lossless::DedupOptions {
            enabled: true,
            min_block_chars: f64::from(settings.session_dedup.min_block_chars),
        },
    );
    (count > 0).then_some((next, count))
}

#[cfg(test)]
pub(crate) fn apply_body(settings: &CompressionSettings, plan: &Plan, body: &mut Value) -> Outcome {
    apply_body_for(settings, plan, body, None)
}

/// Run the plan on a client body for a client key (the CCR store's
/// principal): a `messages[]` body directly, a Responses `input` through
/// the legacy body adaptation (the stats count the adapted body, and a
/// compressed result goes back into the items).
pub(crate) fn apply_body_for(
    settings: &CompressionSettings,
    plan: &Plan,
    body: &mut Value,
    principal: Option<&str>,
) -> Outcome {
    if plan.mode == "off" {
        return Outcome {
            compressed: false,
            stats: None,
        };
    }
    match crate::compression_body::adapt_with(body, &settings.codex_responses.preserve_tool_names) {
        Some(adapted) => {
            let mut messages = adapted.body.clone();
            let outcome = apply_for(settings, plan, &mut messages, principal);
            if outcome.compressed {
                *body = adapted.restore(&messages);
            }
            outcome
        }
        None => apply_for(settings, plan, body, principal),
    }
}

/// Whether a client body is one compression reads: `messages[]`, or a
/// Responses `input` with compressible items.
pub(crate) fn compressible(body: &Value) -> bool {
    body.get("messages").is_some_and(Value::is_array)
        || crate::compression_body::adapt(body).is_some()
}

/// Legacy `Math.round(milliseconds)` of an elapsed time.
fn rounded_millis(started: std::time::Instant) -> i64 {
    (started.elapsed().as_secs_f64() * 1000.0 + 0.5).floor() as i64
}

/// Run the plan's engines on a `messages[]` body (legacy
/// `applyCompressionAsync`): `lite` or caveman alone, or the stacked loop
/// with its per-engine breakdown and the aggregate inflation guard, which
/// keeps the original body when the pipeline made it larger.
#[cfg(test)]
pub(crate) fn apply(settings: &CompressionSettings, plan: &Plan, body: &mut Value) -> Outcome {
    apply_for(settings, plan, body, None)
}

/// [`apply`] for a client key, the principal of the CCR store.
pub(crate) fn apply_for(
    settings: &CompressionSettings,
    plan: &Plan,
    body: &mut Value,
    principal: Option<&str>,
) -> Outcome {
    let estimate = crate::compression_stats::estimate_tokens;
    match plan.mode {
        "off" => Outcome {
            compressed: false,
            stats: None,
        },
        "standard" => {
            // Selecting the mode is the enable signal.
            let started = std::time::Instant::now();
            let result = crate::compression_caveman::compress(
                body,
                &settings.caveman_options(true, settings.caveman.intensity, false),
            );
            let millis = started.elapsed().as_secs_f64() * 1000.0;
            if result.compressed {
                *body = result.body;
            }
            Outcome {
                compressed: result.compressed,
                stats: Some(Stats {
                    engine: "standard",
                    original_tokens: result.original_tokens,
                    compressed_tokens: result.compressed_tokens,
                    rules: result.rules,
                    duration_ms: Some((millis * 100.0 + 0.5).floor() / 100.0),
                    breakdown: Vec::new(),
                    fallback_applied: result.fallback_applied,
                }),
            }
        }
        "rtk" => {
            let started = std::time::Instant::now();
            match crate::compression_rtk::compress(
                body,
                &settings.rtk_options(settings.rtk.intensity),
            ) {
                Some(result) => {
                    let millis = started.elapsed().as_secs_f64() * 1000.0;
                    if result.compressed {
                        *body = result.body;
                    }
                    Outcome {
                        compressed: result.compressed,
                        stats: Some(Stats {
                            engine: "rtk",
                            original_tokens: result.original_tokens,
                            compressed_tokens: result.compressed_tokens,
                            rules: result.rules,
                            duration_ms: Some((millis * 100.0 + 0.5).floor() / 100.0),
                            breakdown: Vec::new(),
                            fallback_applied: false,
                        }),
                    }
                }
                None => Outcome {
                    compressed: false,
                    stats: None,
                },
            }
        }
        // Legacy `applyCompression` codex-responses mode: the engine on the
        // adapted body, its stats from exact o200k body counts.
        "codex-responses" => {
            match crate::compression_codex_responses::apply(
                body,
                &settings.codex_responses_options(),
            ) {
                Some(result) => {
                    if result.compressed {
                        *body = result.body;
                    }
                    Outcome {
                        compressed: result.compressed,
                        stats: Some(Stats {
                            engine: "codex-responses",
                            original_tokens: result.original_tokens,
                            compressed_tokens: result.compressed_tokens,
                            rules: Vec::new(),
                            duration_ms: None,
                            breakdown: Vec::new(),
                            fallback_applied: false,
                        }),
                    }
                }
                None => Outcome {
                    compressed: false,
                    stats: None,
                },
            }
        }
        // Legacy `applyUltraAsync`: a configured model is the SLM tier, which
        // the daemon does not run, so the legacy fallback for an unavailable
        // model applies (aggressive, or the heuristic).
        "ultra"
            if settings.ultra.model_path.is_some() && settings.ultra.slm_fallback_to_aggressive =>
        {
            apply_for(
                settings,
                &single("aggressive", plan.source),
                body,
                principal,
            )
        }
        "ultra" => match run_ultra(settings, body) {
            Some((next, compressed)) => {
                let stats = Stats {
                    engine: "ultra",
                    original_tokens: estimate(body),
                    compressed_tokens: estimate(&next),
                    rules: Vec::new(),
                    duration_ms: None,
                    breakdown: Vec::new(),
                    fallback_applied: false,
                };
                if compressed {
                    *body = next;
                }
                Outcome {
                    compressed,
                    stats: Some(stats),
                }
            }
            None => Outcome {
                compressed: false,
                stats: None,
            },
        },
        "aggressive" => match run_aggressive(settings, body) {
            Some((next, compressed)) => {
                let stats = Stats {
                    engine: "aggressive",
                    original_tokens: estimate(body),
                    compressed_tokens: estimate(&next),
                    rules: Vec::new(),
                    duration_ms: None,
                    breakdown: Vec::new(),
                    fallback_applied: false,
                };
                if compressed {
                    *body = next;
                }
                Outcome {
                    compressed,
                    stats: Some(stats),
                }
            }
            None => Outcome {
                compressed: false,
                stats: None,
            },
        },
        "lite" => match run_lite(settings, body) {
            Some(next) => {
                let stats = Stats {
                    engine: "lite",
                    original_tokens: estimate(body),
                    compressed_tokens: estimate(&next),
                    rules: Vec::new(),
                    duration_ms: None,
                    breakdown: Vec::new(),
                    fallback_applied: false,
                };
                *body = next;
                Outcome {
                    compressed: true,
                    stats: Some(stats),
                }
            }
            None => Outcome {
                compressed: false,
                stats: None,
            },
        },
        _ => {
            let started = std::time::Instant::now();
            let mut current = body.clone();
            let mut compressed = false;
            let mut rules: Vec<String> = Vec::new();
            let mut breakdown = Vec::new();
            let mut fallback_applied = false;
            for engine in &plan.pipeline {
                let step_started = std::time::Instant::now();
                let (name, ran) = match engine {
                    Engine::SessionDedup => (
                        "session-dedup",
                        run_session_dedup(settings, &current).map(|(next, count)| {
                            let rule = format!("deduplicated-{count}-blocks");
                            if !rules.contains(&rule) {
                                rules.push(rule);
                            }
                            (next, Some(rounded_millis(step_started)))
                        }),
                    ),
                    Engine::Ccr => (
                        "ccr",
                        run_ccr(settings, &current, principal).map(|(next, count)| {
                            let rule = format!("ccr-replaced-{count}-blocks");
                            if !rules.contains(&rule) {
                                rules.push(rule);
                            }
                            (next, Some(rounded_millis(step_started)))
                        }),
                    ),
                    Engine::Lite => (
                        "lite",
                        run_lite(settings, &current).map(|next| (next, None)),
                    ),
                    Engine::Rtk(level) => {
                        // Legacy `rtkEngine.apply`: a stacked step always
                        // runs; it reports stats only when a message changed.
                        match crate::compression_rtk::compress(
                            &current,
                            &settings.rtk_options(level.unwrap_or(settings.rtk.intensity)),
                        ) {
                            Some(result) => {
                                for rule in &result.rules {
                                    if !rules.contains(rule) {
                                        rules.push(rule.clone());
                                    }
                                }
                                breakdown.push(Step {
                                    engine: "rtk",
                                    original_tokens: result.original_tokens,
                                    compressed_tokens: result.compressed_tokens,
                                    duration_ms: Some(rounded_millis(step_started)),
                                });
                                if result.compressed {
                                    current = result.body;
                                    compressed = true;
                                }
                            }
                            None => breakdown.push(Step {
                                engine: "rtk",
                                original_tokens: 0,
                                compressed_tokens: 0,
                                duration_ms: None,
                            }),
                        }
                        continue;
                    }
                    Engine::Ultra => {
                        // Legacy `ultraEngine.apply`: the heuristic, stats
                        // whenever there are messages.
                        match run_ultra(settings, &current) {
                            Some((next, advanced)) => {
                                breakdown.push(Step {
                                    engine: "ultra",
                                    original_tokens: estimate(&current),
                                    compressed_tokens: estimate(&next),
                                    duration_ms: None,
                                });
                                if advanced {
                                    current = next;
                                    compressed = true;
                                }
                            }
                            None => breakdown.push(Step {
                                engine: "ultra",
                                original_tokens: 0,
                                compressed_tokens: 0,
                                duration_ms: None,
                            }),
                        }
                        continue;
                    }
                    Engine::CodexResponses => {
                        // Legacy `codexResponsesEngine.apply` as a selected
                        // stacked step (which enables it).
                        match crate::compression_codex_responses::apply(
                            &current,
                            &settings.codex_responses_options(),
                        ) {
                            Some(result) => {
                                breakdown.push(Step {
                                    engine: "codex-responses",
                                    original_tokens: result.original_tokens,
                                    compressed_tokens: result.compressed_tokens,
                                    duration_ms: None,
                                });
                                if result.compressed {
                                    current = result.body;
                                    compressed = true;
                                }
                            }
                            None => breakdown.push(Step {
                                engine: "codex-responses",
                                original_tokens: 0,
                                compressed_tokens: 0,
                                duration_ms: None,
                            }),
                        }
                        continue;
                    }
                    Engine::Llmlingua => {
                        // Legacy `llmlinguaEngine.applyAsync` without its local
                        // ONNX model: the worker backend fails open to the
                        // original text, so nothing is compressed and the
                        // step leaves an empty breakdown entry.
                        breakdown.push(Step {
                            engine: "llmlingua",
                            original_tokens: 0,
                            compressed_tokens: 0,
                            duration_ms: None,
                        });
                        continue;
                    }
                    Engine::Relevance => {
                        match run_relevance(&current) {
                            Some(next) => {
                                breakdown.push(Step {
                                    engine: "relevance",
                                    original_tokens: estimate(&current),
                                    compressed_tokens: estimate(&next),
                                    duration_ms: None,
                                });
                                current = next;
                                compressed = true;
                            }
                            None => breakdown.push(Step {
                                engine: "relevance",
                                original_tokens: 0,
                                compressed_tokens: 0,
                                duration_ms: None,
                            }),
                        }
                        continue;
                    }
                    Engine::Headroom => {
                        // Legacy `headroomEngine.apply`: stats (with its
                        // rule) only when an array was compacted.
                        match run_headroom(settings, &current) {
                            Some(next) => {
                                let rule = crate::compression_headroom::RULE.to_owned();
                                if !rules.contains(&rule) {
                                    rules.push(rule);
                                }
                                breakdown.push(Step {
                                    engine: "headroom",
                                    original_tokens: estimate(&current),
                                    compressed_tokens: estimate(&next),
                                    duration_ms: Some(rounded_millis(step_started)),
                                });
                                current = next;
                                compressed = true;
                            }
                            None => breakdown.push(Step {
                                engine: "headroom",
                                original_tokens: 0,
                                compressed_tokens: 0,
                                duration_ms: None,
                            }),
                        }
                        continue;
                    }
                    Engine::Aggressive => {
                        // Legacy `aggressiveEngine.apply`: stats whenever
                        // there are messages; it advances when it saved any.
                        match run_aggressive(settings, &current) {
                            Some((next, advanced)) => {
                                breakdown.push(Step {
                                    engine: "aggressive",
                                    original_tokens: estimate(&current),
                                    compressed_tokens: estimate(&next),
                                    duration_ms: None,
                                });
                                if advanced {
                                    current = next;
                                    compressed = true;
                                }
                            }
                            None => breakdown.push(Step {
                                engine: "aggressive",
                                original_tokens: 0,
                                compressed_tokens: 0,
                                duration_ms: None,
                            }),
                        }
                        continue;
                    }
                    Engine::Caveman(level) => {
                        // Legacy `cavemanEngine.apply`: its stats always
                        // count, even when the step does not advance.
                        let result = crate::compression_caveman::compress(
                            &current,
                            &settings.caveman_options(
                                settings.caveman.enabled,
                                level.unwrap_or(settings.caveman.intensity),
                                plan.combo.is_some(),
                            ),
                        );
                        for rule in &result.rules {
                            if !rules.contains(rule) {
                                rules.push(rule.clone());
                            }
                        }
                        fallback_applied |= result.fallback_applied;
                        breakdown.push(Step {
                            engine: "caveman",
                            original_tokens: result.original_tokens,
                            compressed_tokens: result.compressed_tokens,
                            duration_ms: Some(rounded_millis(step_started)),
                        });
                        if result.compressed {
                            current = result.body;
                            compressed = true;
                        }
                        continue;
                    }
                };
                match ran {
                    Some((next, duration_ms)) => {
                        breakdown.push(Step {
                            engine: name,
                            original_tokens: estimate(&current),
                            compressed_tokens: estimate(&next),
                            duration_ms,
                        });
                        current = next;
                        compressed = true;
                    }
                    None => breakdown.push(Step {
                        engine: name,
                        original_tokens: 0,
                        compressed_tokens: 0,
                        duration_ms: None,
                    }),
                }
            }
            let original_tokens = estimate(body);
            let mut compressed_tokens = estimate(&current);
            if compressed && original_tokens > 0 && compressed_tokens > original_tokens {
                // Legacy `applyStackedInflationGuard`.
                fallback_applied = true;
                compressed = false;
                compressed_tokens = original_tokens;
            } else if compressed {
                *body = current;
            }
            // Legacy `Math.round(elapsed * 100) / 100`.
            let millis = started.elapsed().as_secs_f64() * 1000.0;
            Outcome {
                compressed,
                stats: Some(Stats {
                    engine: "stacked",
                    original_tokens,
                    compressed_tokens,
                    rules,
                    duration_ms: Some((millis * 100.0 + 0.5).floor() / 100.0),
                    breakdown,
                    fallback_applied,
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn trigger_priority_and_bounds_match_legacy_request_planning() {
        let mut config: CompressionSettings = serde_json::from_value(serde_json::json!({
            "enabled":true, "defaultMode":"rtk", "autoTriggerTokens":40,
            "comboOverrides":{"team":"off","stack":"stacked"}
        }))
        .unwrap();
        let skip = || panic!("higher priority plan must skip counting");
        assert_eq!(
            resolve_for_request(&config, None, None, || 39).meta(),
            "rtk; source=default"
        );
        assert_eq!(
            resolve_for_request(&config, None, None, || 40).meta(),
            "lite; source=auto-trigger"
        );
        assert_eq!(
            resolve_for_request(&config, None, Some("team"), skip).meta(),
            "off; source=routing-override"
        );
        assert_eq!(
            resolve_for_request(&config, None, Some("stack"), skip).combo,
            Some(DEFAULT_COMBO_ID)
        );
        assert_eq!(
            resolve_for_request(&config, Some("engine:lite"), Some("team"), skip).meta(),
            "lite; source=request-header"
        );
        config.enabled = false;
        assert_eq!(
            resolve_for_request(&config, Some("engine:lite"), Some("team"), skip).meta(),
            "off; source=off"
        );
        for (value, valid) in [(0.09, false), (0.1, true), (0.99, true), (1.0, false)] {
            config.proactive_config.threshold_ratio = Fraction(value);
            assert_eq!(config.clone().normalized().is_ok(), valid);
        }
    }

    use super::*;

    fn settings(value: Value) -> CompressionSettings {
        serde_json::from_value::<CompressionSettings>(value)
            .unwrap()
            .normalized()
            .unwrap()
    }

    #[test]
    fn plans_resolve_like_the_legacy_layers() {
        let enabled_only = settings(serde_json::json!({"enabled": true}));
        // Enabling alone runs nothing.
        assert_eq!(resolve(&enabled_only, None).meta(), "off; source=default");
        assert_eq!(
            resolve(&CompressionSettings::default(), Some("default")).meta(),
            "off; source=off"
        );
        // A header asks for the default combo's engines (the backfilled map).
        assert_eq!(
            resolve(&enabled_only, Some("engine:lite")).meta(),
            "lite; source=request-header"
        );
        assert_eq!(
            resolve(&enabled_only, Some("Standard Savings")).pipeline,
            vec![Engine::SessionDedup, Engine::Lite]
        );
        assert_eq!(
            resolve(&enabled_only, Some("bogus")).meta(),
            "off; source=default"
        );
        let stacked = settings(serde_json::json!({"enabled": true, "defaultMode": "stacked"}));
        assert_eq!(resolve(&stacked, None).meta(), "stacked; source=default");
        assert_eq!(
            resolve(&stacked, Some("off")).meta(),
            "off; source=request-header"
        );
        let lite = settings(serde_json::json!({"enabled": true, "defaultMode": "lite"}));
        assert_eq!(resolve(&lite, None).meta(), "lite; source=default");
        // An explicit engines map overrides defaultMode.
        let panel = settings(serde_json::json!({
            "enabled": true, "defaultMode": "lite",
            "engines": {"session-dedup": {"enabled": true}, "lite": {"enabled": false}}
        }));
        assert_eq!(resolve(&panel, None).pipeline, vec![Engine::SessionDedup]);
        assert_eq!(
            resolve(&panel, Some("engine:lite")).meta(),
            "stacked; source=default"
        );
        assert!(serde_json::from_value::<CompressionSettings>(
            serde_json::json!({"engines": {"omniglyph": {"enabled": true}}})
        )
        .unwrap()
        .normalized()
        .is_err());
    }

    #[test]
    fn ccr_stacks_after_session_dedup_and_stores_for_the_client_key() {
        let ccr = settings(serde_json::json!({
            "enabled": true,
            "engines": {"session-dedup": {"enabled": true}, "ccr": {"enabled": true}}
        }));
        let plan = resolve(&ccr, None);
        assert_eq!(plan.pipeline, vec![Engine::SessionDedup, Engine::Ccr]);
        let text = (0..100)
            .map(|index| format!("plan test line {index} of one long block"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        let mut body = serde_json::json!({
            "tools": [{"name": "omniroute_ccr_retrieve"}],
            "messages": [{"role": "user", "content": text}]
        });
        let outcome = apply_body_for(&ccr, &plan, &mut body, Some("plan-test-key"));
        assert!(outcome.compressed);
        assert_eq!(
            outcome.stats.unwrap().rules,
            vec!["ccr-replaced-1-blocks".to_owned()]
        );
        assert_eq!(body["messages"][0]["role"], "system");
        assert!(body["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("[CCR retrieve hash="));
        let hash = crate::compression_ccr::hash_content(&text);
        let now = crate::compression_ccr::now_ms();
        let stored = crate::compression_ccr::with_store(|store| {
            (
                store.retrieve(&hash, Some("plan-test-key"), now),
                store.retrieve(&hash, Some("another-key"), now),
            )
        });
        assert_eq!(stored, (Some(text), None));
        // Without the retrieve tool nothing is replaced.
        let mut plain =
            serde_json::json!({"messages": [{"role": "user", "content": "x".repeat(900)}]});
        assert!(!apply_body_for(&ccr, &plan, &mut plain, Some("plan-test-key")).compressed);
    }

    #[test]
    fn headers_and_exclusions_read_like_the_legacy_helpers() {
        let mut headers = HeaderMap::new();
        assert_eq!(request_header(&headers), None);
        headers.insert("x-red-router-token-saver", "ON".parse().unwrap());
        assert_eq!(request_header(&headers).as_deref(), Some("default"));
        headers.insert("x-omniroute-compression", " engine:lite ".parse().unwrap());
        assert_eq!(request_header(&headers).as_deref(), Some("engine:lite"));
        let rules = settings(
            serde_json::json!({"exclusions": [" GPT-4* ", "gpt-4*", "*mini", "claude-sonnet-4"]}),
        );
        assert_eq!(rules.exclusions, ["gpt-4*", "*mini", "claude-sonnet-4"]);
        assert!(excluded(&rules, "gpt-4o"));
        assert!(excluded(&rules, "openai/gpt-4o"));
        assert!(excluded(&rules, "o4-mini"));
        assert!(excluded(&rules, "anthropic/claude-sonnet-4"));
        assert!(!excluded(&rules, "claude-sonnet-4-5"));
        assert!(glob("a*b*c", "axxbyyc") && !glob("a*b*c", "ac") && glob("*", ""));
    }

    #[test]
    fn stacked_plans_run_the_default_combo_unless_the_engines_map_derives_them() {
        let enabled_only = settings(serde_json::json!({"enabled": true}));
        // Without an explicit map, one engine still runs the default combo.
        let plan = resolve(&enabled_only, Some("engine:session-dedup"));
        assert_eq!(plan.pipeline, vec![Engine::SessionDedup, Engine::Lite]);
        assert_eq!(plan.combo, Some(DEFAULT_COMBO_ID));
        let panel = settings(serde_json::json!({
            "enabled": true, "engines": {"session-dedup": {"enabled": true}}
        }));
        assert_eq!(resolve(&panel, None).pipeline, vec![Engine::SessionDedup]);
        assert_eq!(resolve(&panel, None).combo, None);
        let combo = resolve(&panel, Some("standard savings"));
        assert_eq!(combo.pipeline, vec![Engine::SessionDedup, Engine::Lite]);
        assert_eq!(combo.combo, None);
        assert_eq!(resolve(&panel, Some("engine:lite")).combo, None);
    }

    #[test]
    fn stacked_runs_report_their_tokens_rules_and_breakdown() {
        let block = "line one of a shared block\nline two of a shared block\nline three of a shared block\nline four";
        let mut body = serde_json::json!({"model": "m", "messages": [
            {"role": "user", "content": block},
            {"role": "user", "content": block},
            {"role": "assistant", "content": "ok"},
            {"role": "user", "content": "next"}
        ]});
        let stacked = settings(serde_json::json!({"enabled": true, "defaultMode": "stacked"}));
        let plan = resolve(&stacked, None);
        assert_eq!(plan.combo, Some(DEFAULT_COMBO_ID));
        let outcome = apply(&stacked, &plan, &mut body);
        assert!(outcome.compressed);
        let stats = outcome.stats.clone().unwrap();
        assert_eq!(stats.engine, "stacked");
        assert_eq!(stats.rules, ["deduplicated-1-blocks"]);
        assert_eq!(
            stats
                .breakdown
                .iter()
                .map(|step| step.engine)
                .collect::<Vec<_>>(),
            ["session-dedup", "lite"]
        );
        assert!(stats.compressed_tokens < stats.original_tokens);
        assert!(!stats.fallback_applied);
        assert!(body["messages"][1]["content"]
            .as_str()
            .unwrap()
            .starts_with("[dedup:ref sha="));
        assert_eq!(
            outcome.header(&plan),
            format!(
                "stacked; source=default; tokens={}->{}; rules: deduplicated-1-blocksx1",
                stats.original_tokens, stats.compressed_tokens
            )
        );
        // Nothing to do: a stats row without savings and no annotation.
        let mut plain =
            serde_json::json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
        let outcome = apply(&stacked, &plan, &mut plain);
        assert!(!outcome.compressed);
        let stats = outcome.stats.clone().unwrap();
        assert_eq!(stats.original_tokens, stats.compressed_tokens);
        assert_eq!(outcome.header(&plan), "stacked; source=default");
        // Lite alone reports nothing when it changes nothing.
        let lite = settings(serde_json::json!({"enabled": true, "defaultMode": "lite"}));
        let outcome = apply(&lite, &resolve(&lite, None), &mut plain);
        assert_eq!(outcome.stats, None);
    }

    #[test]
    fn caveman_is_its_own_mode_alone_and_a_stacked_step_with_others() {
        let standard = settings(serde_json::json!({"enabled": true, "defaultMode": "standard"}));
        assert_eq!(resolve(&standard, None).meta(), "standard; source=default");
        // The backfilled map: caveman follows its settings or the standard mode.
        let enabled_only = settings(serde_json::json!({"enabled": true}));
        assert_eq!(
            resolve(&enabled_only, Some("engine:caveman")).meta(),
            "off; source=default"
        );
        let caveman_on =
            settings(serde_json::json!({"enabled": true, "caveman": {"enabled": true}}));
        assert_eq!(
            resolve(&caveman_on, Some("engine:caveman")).meta(),
            "standard; source=request-header"
        );
        let panel = settings(serde_json::json!({
            "enabled": true,
            "engines": {"lite": {"enabled": true}, "caveman": {"enabled": true, "level": "ultra"}}
        }));
        let plan = resolve(&panel, None);
        assert_eq!(
            plan.pipeline,
            vec![Engine::Lite, Engine::Caveman(Some(Intensity::Ultra))]
        );
        assert_eq!(plan.combo, None);
        assert!(serde_json::from_value::<CompressionSettings>(
            serde_json::json!({"engines": {"caveman": {"enabled": true, "level": "max"}}})
        )
        .unwrap()
        .normalized()
        .is_err());
        assert!(serde_json::from_value::<CompressionSettings>(
            serde_json::json!({"caveman": {"compressRoles": ["tool"]}})
        )
        .unwrap()
        .normalized()
        .is_err());
    }

    #[test]
    fn caveman_runs_alone_and_as_an_enabled_stacked_step() {
        let text = "Sure! I would be happy to help. Could you please basically explain in detail how the cache works? Thank you so much!";
        let compressed = "Help. Explain how the cache works? So much!";
        let body =
            || serde_json::json!({"model": "m", "messages": [{"role": "user", "content": text}]});
        let standard = settings(serde_json::json!({"enabled": true, "defaultMode": "standard"}));
        let plan = resolve(&standard, None);
        let mut alone = body();
        let outcome = apply(&standard, &plan, &mut alone);
        assert!(outcome.compressed);
        assert_eq!(alone["messages"][0]["content"], compressed);
        assert_eq!(
            outcome.header(&plan),
            "standard; source=default; tokens=29->11; rules: filler_adverbsx1, pleasantriesx1, polite_framingx1, verbose_instructionsx1"
        );
        // In a stack, caveman runs only when its settings enable it.
        let stack = |enabled: bool| {
            settings(serde_json::json!({
                "enabled": true,
                "engines": {"lite": {"enabled": true}, "caveman": {"enabled": true}},
                "caveman": {"enabled": enabled}
            }))
        };
        let off = stack(false);
        let mut stacked = body();
        let outcome = apply(&off, &resolve(&off, None), &mut stacked);
        assert!(!outcome.compressed);
        assert_eq!(stacked, body());
        assert_eq!(
            outcome
                .stats
                .unwrap()
                .breakdown
                .iter()
                .map(|step| step.engine)
                .collect::<Vec<_>>(),
            ["lite", "caveman"]
        );
        let on = stack(true);
        let outcome = apply(&on, &resolve(&on, None), &mut stacked);
        assert!(outcome.compressed);
        assert_eq!(stacked["messages"][0]["content"], compressed);
    }

    #[test]
    fn responses_input_runs_through_the_body_adaptation() {
        let lite = settings(serde_json::json!({"enabled": true, "defaultMode": "lite"}));
        let plan = resolve(&lite, None);
        let mut body = serde_json::json!({"model": "m", "input": [
            {"type": "message", "role": "user", "content": "first line



second line   "},
            {"type": "function_call", "call_id": "c1", "name": "shell", "arguments": "{}"}
        ]});
        assert!(compressible(&body));
        let outcome = apply_body(&lite, &plan, &mut body);
        assert!(outcome.compressed);
        assert_eq!(
            body["input"][0]["content"],
            "first line

second line"
        );
        assert_eq!(body["input"][1]["type"], "function_call");
        assert!(body.get("messages").is_none());
        let mut text = serde_json::json!({"model": "m", "input": "a  
b"});
        assert!(apply_body(&lite, &plan, &mut text).compressed);
        assert_eq!(
            text["input"],
            "a
b"
        );
        // Nothing compressible: the body is left alone.
        let gemini = serde_json::json!({"model": "m", "contents": [{"parts": [{"text": "x"}]}]});
        assert!(!compressible(&gemini));
        // The internal index key is not counted in the estimate.
        let marked = serde_json::json!({"a": 1, "\u{0}compressionInputIndex": 3});
        assert_eq!(
            crate::compression_stats::estimate_tokens(&marked),
            crate::compression_stats::estimate_tokens(&serde_json::json!({"a": 1}))
        );
    }

    #[test]
    fn rtk_runs_alone_and_in_the_rtk_caveman_default_combo() {
        let log: String = (0..300)
            .map(|index| {
                format!(
                    "2026-11-30T10:{:02}:00Z INFO request {} ok
",
                    index % 60,
                    index % 5
                )
            })
            .collect::<String>()
            + "2026-11-30T11:00:00Z ERROR database unreachable";
        let prose = "Sure! I would be happy to help. Could you please basically explain in detail how the cache works? Thank you so much!";
        let body = || {
            serde_json::json!({"model": "m", "messages": [
                {"role": "user", "content": prose},
                {"role": "tool", "content": log}
            ]})
        };
        let rtk = settings(serde_json::json!({"enabled": true, "defaultMode": "rtk"}));
        let plan = resolve(&rtk, None);
        assert_eq!(plan.meta(), "rtk; source=default");
        let mut alone = body();
        let outcome = apply(&rtk, &plan, &mut alone);
        assert!(outcome.compressed);
        assert_eq!(outcome.stats.as_ref().unwrap().engine, "rtk");
        assert!(outcome.header(&plan).contains("rules: docker-logs:"));
        assert!(alone["messages"][1]["content"]
            .as_str()
            .unwrap()
            .ends_with("ERROR database unreachable"));
        assert_eq!(alone["messages"][0]["content"], prose);
        // The older seeded default combo: rtk standard, then caveman full.
        let combo = settings(serde_json::json!({
            "enabled": true, "defaultMode": "stacked", "defaultCombo": "rtk-caveman",
            "caveman": {"enabled": true}
        }));
        let plan = resolve(&combo, None);
        assert_eq!(
            plan.pipeline,
            vec![
                Engine::Rtk(Some(RtkIntensity::Standard)),
                Engine::Caveman(Some(Intensity::Full))
            ]
        );
        assert_eq!(plan.combo, Some(DEFAULT_COMBO_ID));
        let mut stacked = body();
        let outcome = apply(&combo, &plan, &mut stacked);
        assert!(outcome.compressed);
        assert_eq!(
            outcome
                .stats
                .unwrap()
                .breakdown
                .iter()
                .map(|step| step.engine)
                .collect::<Vec<_>>(),
            ["rtk", "caveman"]
        );
        assert_ne!(stacked["messages"][0]["content"], prose);
        assert_ne!(stacked["messages"][1]["content"], log.as_str());
        assert!(serde_json::from_value::<CompressionSettings>(
            serde_json::json!({"rtk": {"deduplicateThreshold": 1}})
        )
        .unwrap()
        .normalized()
        .is_err());
    }

    #[test]
    fn ultra_runs_alone_as_a_stacked_step_and_falls_back_without_its_model() {
        let prose = "The quick brown fox is very really quite fast and it was also there in the garden, but we never said that you must not go. ".repeat(4);
        let body = || {
            serde_json::json!({"model": "m", "messages": [
                {"role": "system", "content": "You are the assistant of the user."},
                {"role": "user", "content": prose}
            ]})
        };
        let ultra = settings(serde_json::json!({"enabled": true, "defaultMode": "ultra"}));
        let plan = resolve(&ultra, None);
        assert_eq!(plan.meta(), "ultra; source=default");
        let mut alone = body();
        let outcome = apply(&ultra, &plan, &mut alone);
        assert!(outcome.compressed);
        assert_eq!(outcome.stats.as_ref().unwrap().engine, "ultra");
        let pruned = alone["messages"][1]["content"].as_str().unwrap();
        assert!(
            pruned.contains("never") && pruned.contains("must not"),
            "{pruned}"
        );
        assert!(pruned.len() < prose.len(), "{pruned}");
        assert_eq!(
            alone["messages"][0]["content"],
            "You are the assistant of the user."
        );
        let panel = settings(serde_json::json!({
            "enabled": true,
            "engines": {"lite": {"enabled": true}, "ultra": {"enabled": true}}
        }));
        let plan = resolve(&panel, None);
        assert_eq!(plan.pipeline, vec![Engine::Lite, Engine::Ultra]);
        let mut stacked = body();
        assert!(apply(&panel, &plan, &mut stacked).compressed);
        let modelled = settings(serde_json::json!({
            "enabled": true,
            "defaultMode": "ultra",
            "ultra": {"modelPath": " /models/slm.onnx "}
        }));
        assert_eq!(
            modelled.ultra.model_path.as_deref(),
            Some("/models/slm.onnx")
        );
        let mut fallback = body();
        let outcome = apply(&modelled, &resolve(&modelled, None), &mut fallback);
        assert_eq!(
            outcome.stats.as_ref().map(|stats| stats.engine),
            Some("aggressive")
        );
        assert!(serde_json::from_value::<CompressionSettings>(
            serde_json::json!({"ultra": {"compressionRate": 1.5}})
        )
        .unwrap()
        .normalized()
        .is_err());
    }

    #[test]
    fn llmlingua_without_its_model_leaves_the_body_alone() {
        let panel = settings(serde_json::json!({
            "enabled": true,
            "engines": {"lite": {"enabled": true}, "llmlingua": {"enabled": true}}
        }));
        let plan = resolve(&panel, None);
        assert_eq!(plan.pipeline, vec![Engine::Lite, Engine::Llmlingua]);
        let body = serde_json::json!({"model": "m", "messages": [
            {"role": "user", "content": "plain words"}
        ]});
        let mut untouched = body.clone();
        let outcome = apply(&panel, &plan, &mut untouched);
        assert!(!outcome.compressed);
        assert_eq!(untouched, body);
    }

    #[test]
    fn relevance_keeps_the_sentences_about_the_query() {
        let text = "The cache keeps answers. Weather is sunny today. Lunch was good. Cache entries expire.";
        let body = serde_json::json!({"model": "m", "messages": [
            {"role": "user", "content": text},
            {"role": "assistant", "content": text},
            {"role": "user", "content": "How do cache entries expire?"}
        ]});
        let panel = settings(serde_json::json!({
            "enabled": true,
            "engines": {"relevance": {"enabled": true}}
        }));
        let plan = resolve(&panel, None);
        assert_eq!(plan.pipeline, vec![Engine::Relevance]);
        let mut kept = body.clone();
        assert!(apply(&panel, &plan, &mut kept).compressed);
        let first = kept["messages"][0]["content"].as_str().unwrap();
        assert!(
            first.contains("Cache entries expire.") && !first.contains("Lunch"),
            "{first}"
        );
        assert_eq!(kept["messages"][1]["content"], text);
    }

    #[test]
    fn headroom_compacts_json_arrays_as_a_stacked_step() {
        let rows: Vec<Value> = (0..12)
            .map(|index| serde_json::json!({"id": index, "city": "Lisbon", "ok": true}))
            .collect();
        let table = serde_json::to_string(&rows).unwrap();
        let body = || {
            serde_json::json!({"model": "m", "messages": [
                {"role": "system", "content": table},
                {"role": "user", "content": table}
            ]})
        };
        let alone = settings(serde_json::json!({
            "enabled": true,
            "engines": {"headroom": {"enabled": true}}
        }));
        let plan = resolve(&alone, None);
        assert_eq!(plan.mode, "stacked");
        assert_eq!(plan.pipeline, vec![Engine::Headroom]);
        let mut compacted = body();
        let outcome = apply(&alone, &plan, &mut compacted);
        assert!(outcome.compressed);
        let stats = outcome.stats.unwrap();
        assert_eq!(stats.rules, vec!["tabular-compaction".to_owned()]);
        assert_eq!(compacted["messages"][0]["content"], table.as_str());
        assert!(compacted["messages"][1]["content"]
            .as_str()
            .unwrap()
            .starts_with("```"));
        let strict = settings(serde_json::json!({
            "enabled": true,
            "engines": {"headroom": {"enabled": true}},
            "headroom": {"minRows": 20}
        }));
        let mut untouched = body();
        assert!(!apply(&strict, &resolve(&strict, None), &mut untouched).compressed);
        assert!(serde_json::from_value::<CompressionSettings>(
            serde_json::json!({"headroom": {"minRows": 1}})
        )
        .unwrap()
        .normalized()
        .is_err());
    }

    #[test]
    fn aggressive_runs_alone_and_as_a_stacked_step() {
        let grep: String = (0..45)
            .map(|index| {
                format!(
                    "src/mod{}.ts:{}:  const x = {};
",
                    index % 7,
                    index + 1,
                    index
                )
            })
            .collect();
        let body = || {
            serde_json::json!({"model": "m", "messages": [
                {"role": "user", "content": "fix: the build"},
                {"role": "assistant", "content": "Working on it."},
                {"role": "tool", "content": grep},
                {"role": "user", "content": "thanks"}
            ]})
        };
        let aggressive =
            settings(serde_json::json!({"enabled": true, "defaultMode": "aggressive"}));
        let plan = resolve(&aggressive, None);
        assert_eq!(plan.meta(), "aggressive; source=default");
        let mut alone = body();
        let outcome = apply(&aggressive, &plan, &mut alone);
        assert!(outcome.compressed);
        assert_eq!(outcome.stats.as_ref().unwrap().engine, "aggressive");
        assert!(alone["messages"][2]["content"].as_str().unwrap().contains(
            "
Files: "
        ));
        assert_eq!(alone["messages"][3]["content"], "thanks");
        let panel = settings(serde_json::json!({
            "enabled": true,
            "engines": {"lite": {"enabled": true}, "aggressive": {"enabled": true}}
        }));
        let plan = resolve(&panel, None);
        assert_eq!(plan.pipeline, vec![Engine::Lite, Engine::Aggressive]);
        let mut stacked = body();
        assert!(apply(&panel, &plan, &mut stacked).compressed);
        assert!(serde_json::from_value::<CompressionSettings>(
            serde_json::json!({"aggressive": {"maxTokensPerMessage": 10}})
        )
        .unwrap()
        .normalized()
        .is_err());
    }
}
