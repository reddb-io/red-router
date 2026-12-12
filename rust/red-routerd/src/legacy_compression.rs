//! Cutover of the legacy prompt compression settings (`key_value` namespace
//! `compression`, read by `getCompressionSettings` in
//! `src/lib/db/compression.ts`) onto the native `compression` global setting
//! (`compression_plan::CompressionSettings`).
//!
//! The rows the native plan honors are imported: `enabled`, `defaultMode`
//! (`off`, `lite`, `standard`, `rtk`, `aggressive`, `ultra`, `codex-responses`
//! or `stacked`), a
//! stored `engines` map of the ported engines (`session-dedup`, `ccr`, `lite`, `rtk`,
//! `codex-responses`, `headroom`, `relevance`, `caveman`, `aggressive`,
//! `llmlingua` and `ultra`,
//! with the rtk and caveman levels),
//! `preserveSystemPrompt` with its mode, `lite`, `sessionDedup`, `ccr`,
//! `cavemanConfig`, `rtkConfig`, `aggressive`, `ultra`, `headroom`,
//! `autoTriggerMode`, `autoTriggerTokens`, `comboOverrides`, `proactiveConfig`,
//! `codexResponsesConfig`, `languageConfig` and
//! `exclusions`, and the pipeline of the seeded default combo (lossless, or
//! RTK + Caveman on older installs). Settings of engines that are not ported
//! (`omniglyph`, …) only act when such an engine runs, which the
//! import refuses, so any value passes. Everything else must
//! be at its default: a mode or an enabled engine that is not ported, an
//! active combo, output styles, the context
//! budget, context editing, the live zone, fuzzy dedup, the rtk stages that
//! are not ported (renderers, grouping, code blocks, raw-output retention)
//! and the cache-aware system prompt preservation (`whenNoCache`) refuse the
//! cutover.
//! Rows the legacy loader skips (a NULL or unparseable value) are skipped.

use crate::compression_aggressive::{Fraction, Thresholds, ToolStrategies};
use crate::compression_caveman::{Intensity, LANGUAGES};
use crate::compression_plan::{
    AggressiveSettings, CavemanSettings, CcrSettings, CodexResponsesSettings, CompressionSettings,
    DefaultCombo, DefaultMode, EngineToggle, HeadroomSettings, LanguageSettings, LiteSettings,
    RtkSettings, SessionDedupSettings, UltraSettings,
};
use crate::compression_rtk::RtkIntensity;
use serde_json::Value;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use std::collections::BTreeMap;
use std::path::Path;

/// Legacy `COMPRESSION_MODES`.
const MODES: [&str; 9] = [
    "off",
    "lite",
    "standard",
    "aggressive",
    "ultra",
    "rtk",
    "codex-responses",
    "stacked",
    "omniglyph",
];
/// Legacy `ENGINE_IDS` (the engine catalog).
const ENGINE_IDS: [&str; 12] = [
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
    "omniglyph",
];
/// Legacy `STACKED_PIPELINE_ENGINE_IDS`.
const PIPELINE_ENGINES: [&str; 12] = [
    "lite",
    "caveman",
    "aggressive",
    "ultra",
    "rtk",
    "codex-responses",
    "headroom",
    "session-dedup",
    "ccr",
    "llmlingua",
    "relevance",
    "omniglyph",
];
/// Settings of engines and features the import never runs.
const INERT: [&str; 5] = [
    "omniglyph",
    "ultraEngine",
    "ultraSlmPrewarm",
    "mcpAccessibility",
    "mcpDescriptionCompressionEnabled",
];
const LOSSLESS_COMBO: &str = r#"[{"engine":"session-dedup"},{"engine":"lite"}]"#;
const RTK_CAVEMAN_COMBO: &str =
    r#"[{"engine":"rtk","intensity":"standard"},{"engine":"caveman","intensity":"full"}]"#;

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

/// Legacy `normalizeCavemanConfig` over `DEFAULT_CAVEMAN_CONFIG`.
fn caveman(value: &Value) -> CavemanSettings {
    let defaults = CavemanSettings::default();
    CavemanSettings {
        enabled: value.get("enabled").is_some_and(truthy),
        compress_roles: value.get("compressRoles").and_then(Value::as_array).map_or(
            defaults.compress_roles,
            |roles| {
                roles
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|role| ["user", "assistant", "system"].contains(role))
                    .map(str::to_owned)
                    .collect()
            },
        ),
        skip_rules: strings(value.get("skipRules")).unwrap_or(defaults.skip_rules),
        min_message_length: value
            .get("minMessageLength")
            .and_then(floor_number)
            .map_or(defaults.min_message_length, |length| {
                length.clamp(0.0, f64::from(u32::MAX)) as u32
            }),
        preserve_patterns: strings(value.get("preservePatterns"))
            .unwrap_or(defaults.preserve_patterns),
        intensity: value
            .get("intensity")
            .and_then(Value::as_str)
            .and_then(Intensity::parse)
            .unwrap_or(defaults.intensity),
    }
}

fn bounded(value: Option<&Value>, default: u32, min: f64, max: f64) -> u32 {
    value
        .and_then(floor_number)
        .map_or(default, |number| number.clamp(min, max) as u32)
}

/// Legacy `normalizeRtkConfig`; the stages the daemon does not run refuse.
fn rtk(value: &Value) -> Result<RtkSettings, &'static str> {
    let on = |key: &str| value.get(key) == Some(&Value::Bool(true));
    if on("applyToCodeBlocks") {
        return Err("rtk code-block stripping");
    }
    if on("enableRenderers") {
        return Err("rtk renderers");
    }
    if on("enableGrouping") {
        return Err("rtk line grouping");
    }
    if value
        .get("rawOutputRetention")
        .and_then(Value::as_str)
        .is_some_and(|retention| retention == "failures" || retention == "always")
    {
        return Err("rtk raw-output retention");
    }
    let defaults = RtkSettings::default();
    let flag =
        |key: &str, default: bool| value.get(key).and_then(Value::as_bool).unwrap_or(default);
    Ok(RtkSettings {
        enabled: flag("enabled", false),
        intensity: value
            .get("intensity")
            .and_then(Value::as_str)
            .and_then(RtkIntensity::parse)
            .unwrap_or_default(),
        apply_to_tool_results: flag("applyToToolResults", true),
        apply_to_assistant_messages: flag("applyToAssistantMessages", false),
        enabled_filters: strings(value.get("enabledFilters")).unwrap_or_default(),
        disabled_filters: strings(value.get("disabledFilters")).unwrap_or_default(),
        max_lines_per_result: bounded(
            value.get("maxLinesPerResult"),
            defaults.max_lines_per_result,
            0.0,
            100_000.0,
        ),
        max_chars_per_result: bounded(
            value.get("maxCharsPerResult"),
            defaults.max_chars_per_result,
            0.0,
            1_000_000.0,
        ),
        deduplicate_threshold: bounded(
            value.get("deduplicateThreshold"),
            defaults.deduplicate_threshold,
            2.0,
            100.0,
        ),
    })
}

/// Legacy `normalizeLanguageConfig`; packs without a rule set can never be
/// selected and are dropped.
fn language(value: &Value) -> Result<LanguageSettings, &'static str> {
    let default_language = value
        .get("defaultLanguage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|language| !language.is_empty())
        .unwrap_or("en")
        .to_owned();
    let enabled = value
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if enabled && !LANGUAGES.contains(&default_language.as_str()) {
        return Err("a caveman default language without a rule pack");
    }
    let mut packs: Vec<String> = Vec::new();
    for pack in strings(value.get("enabledPacks")).unwrap_or_else(|| vec!["en".to_owned()]) {
        let pack = pack.trim().to_owned();
        if LANGUAGES.contains(&pack.as_str()) && !packs.contains(&pack) {
            packs.push(pack);
        }
    }
    if packs.is_empty() {
        packs.push(if LANGUAGES.contains(&default_language.as_str()) {
            default_language.clone()
        } else {
            "en".to_owned()
        });
    }
    Ok(LanguageSettings {
        enabled,
        default_language: if LANGUAGES.contains(&default_language.as_str()) {
            default_language
        } else {
            "en".to_owned()
        },
        auto_detect: value
            .get("autoDetect")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        enabled_packs: packs,
    })
}

/// Legacy `normalizeUltraConfig`.
fn ultra(value: &Value) -> UltraSettings {
    let defaults = UltraSettings::default();
    let fraction = |key: &str, default: Fraction| {
        Fraction(
            value
                .get(key)
                .and_then(Value::as_f64)
                .filter(|number| number.is_finite())
                .map_or(default.0, |number| number.clamp(0.0, 1.0)),
        )
    };
    UltraSettings {
        enabled: value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(defaults.enabled),
        compression_rate: fraction("compressionRate", defaults.compression_rate),
        min_score_threshold: fraction("minScoreThreshold", defaults.min_score_threshold),
        slm_fallback_to_aggressive: value
            .get("slmFallbackToAggressive")
            .and_then(Value::as_bool)
            .unwrap_or(defaults.slm_fallback_to_aggressive),
        model_path: value
            .get("modelPath")
            .and_then(Value::as_str)
            .map(|path| path.trim().to_owned())
            .filter(|path| !path.is_empty()),
        max_tokens_per_message: bounded(
            value.get("maxTokensPerMessage"),
            defaults.max_tokens_per_message,
            0.0,
            32_768.0,
        ),
    }
}

/// Legacy `normalizeCodexResponsesConfig`.
fn codex_responses(value: &Value) -> CodexResponsesSettings {
    let defaults = CodexResponsesSettings::default();
    let bounded =
        |key: &str, default: u32, min: f64, max: f64| bounded(value.get(key), default, min, max);
    CodexResponsesSettings {
        enabled: value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(defaults.enabled),
        min_bytes: bounded("minBytes", defaults.min_bytes, 0.0, 2_000_000.0),
        max_output_bytes: bounded(
            "maxOutputBytes",
            defaults.max_output_bytes,
            1.0,
            10_000_000.0,
        ),
        max_candidate_bytes: bounded(
            "maxCandidateBytes",
            defaults.max_candidate_bytes,
            1.0,
            2_000_000.0,
        ),
        max_lines: bounded("maxLines", defaults.max_lines, 1.0, 10_000.0),
        min_search_matches: bounded(
            "minSearchMatches",
            defaults.min_search_matches,
            2.0,
            10_000.0,
        ),
        min_log_lines: bounded("minLogLines", defaults.min_log_lines, 2.0, 10_000.0),
        preserve_tool_names: match value.get("preserveToolNames") {
            Some(Value::Array(names)) => names
                .iter()
                .filter_map(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .take(200)
                .map(|name| name.chars().take(200).collect())
                .collect(),
            _ => defaults.preserve_tool_names,
        },
    }
}

/// Legacy `normalizeHeadroomConfig`.
fn headroom(value: &Value) -> HeadroomSettings {
    HeadroomSettings {
        min_rows: bounded(
            value.get("minRows"),
            HeadroomSettings::default().min_rows,
            2.0,
            10_000.0,
        ),
    }
}

/// Legacy `normalizeAggressiveConfig` (which drops any `enabled` flag).
fn aggressive(value: &Value) -> AggressiveSettings {
    let defaults = AggressiveSettings::default();
    let thresholds = value.get("thresholds");
    let threshold = |key: &str, default: u32| {
        bounded(
            thresholds.and_then(|thresholds| thresholds.get(key)),
            default,
            1.0,
            100.0,
        )
    };
    let strategies = value.get("toolStrategies");
    let strategy = |key: &str| {
        strategies
            .and_then(|strategies| strategies.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    };
    AggressiveSettings {
        enabled: false,
        thresholds: Thresholds {
            full_summary: threshold("fullSummary", defaults.thresholds.full_summary),
            moderate: threshold("moderate", defaults.thresholds.moderate),
            light: threshold("light", defaults.thresholds.light),
            verbatim: threshold("verbatim", defaults.thresholds.verbatim),
        },
        tool_strategies: ToolStrategies {
            file_content: strategy("fileContent"),
            grep_search: strategy("grepSearch"),
            shell_output: strategy("shellOutput"),
            json: strategy("json"),
            error_message: strategy("errorMessage"),
        },
        summarizer_enabled: value
            .get("summarizerEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        max_tokens_per_message: bounded(
            value.get("maxTokensPerMessage"),
            defaults.max_tokens_per_message,
            256.0,
            32_768.0,
        ),
        min_savings_threshold: Fraction(
            value
                .get("minSavingsThreshold")
                .and_then(Value::as_f64)
                .filter(|number| number.is_finite())
                .map_or(defaults.min_savings_threshold.0, |number| {
                    number.clamp(0.0, 1.0)
                }),
        ),
    }
}

fn floor_number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .map(f64::floor)
}

/// Legacy `normalizeStackedPipeline` is the built-in `[rtk standard, caveman
/// full]` (what chatCore replaces with the default combo).
fn builtin_pipeline(value: &Value) -> bool {
    let steps: Vec<&Value> = value
        .as_array()
        .map(|steps| {
            steps
                .iter()
                .filter(|step| {
                    step.get("engine")
                        .and_then(Value::as_str)
                        .is_some_and(|engine| PIPELINE_ENGINES.contains(&engine))
                })
                .collect()
        })
        .unwrap_or_default();
    if steps.is_empty() {
        return true;
    }
    let step = |step: &Value, engine: &str, intensity: &str| {
        step.get("engine").and_then(Value::as_str) == Some(engine)
            && step
                .get("intensity")
                .is_none_or(|value| !value.is_string() || value == intensity)
            && !step
                .get("config")
                .is_some_and(|config| config.is_object() || config.is_array())
    };
    steps.len() == 2 && step(steps[0], "rtk", "standard") && step(steps[1], "caveman", "full")
}

/// The native setting for the stored rows, `None` at the native default.
fn convert(
    rows: &[(String, Option<String>)],
    combo: Option<&str>,
) -> Result<Option<Value>, String> {
    let mut settings = CompressionSettings::default();
    let mut preserve_mode: Option<String> = None;
    let mut engines: Option<BTreeMap<String, EngineToggle>> = None;
    for (key, raw) in rows {
        let Some(value) = raw
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        else {
            continue;
        };
        let refused = |what: &str| Err(format!("{what} ({key}) is not ported"));
        match key.as_str() {
            "enabled" => settings.enabled = value == Value::Bool(true),
            "defaultMode" | "autoTriggerMode" => {
                if let Some(mode) = value.as_str().filter(|mode| MODES.contains(mode)) {
                    let Ok(parsed) = serde_json::from_value::<DefaultMode>(value.clone()) else {
                        return refused(&format!("compression mode {mode}"));
                    };
                    if key == "defaultMode" {
                        settings.default_mode = parsed;
                    } else {
                        settings.auto_trigger_mode = parsed;
                    }
                }
            }
            "cacheMinutes" => {}
            "autoTriggerTokens" => {
                settings.auto_trigger_tokens = floor_number(&value).unwrap_or(0.0).max(0.0) as u64;
            }
            "proactiveConfig" => {
                // Legacy getProactiveCompressionRatio accepts numeric strings as well.
                let raw = &value["thresholdRatio"];
                let ratio = raw
                    .as_f64()
                    .or_else(|| raw.as_str()?.trim().parse::<f64>().ok())
                    .filter(|ratio| (0.1..=0.99).contains(ratio))
                    .unwrap_or(0.7);
                settings.proactive_config.threshold_ratio = Fraction(ratio);
            }
            "preserveSystemPrompt" => settings.preserve_system_prompt = value != Value::Bool(false),
            "preserveSystemPromptMode" => {
                if let Some(mode) = value
                    .as_str()
                    .filter(|mode| ["always", "whenNoCache", "never"].contains(mode))
                {
                    preserve_mode = Some(mode.to_owned());
                }
            }
            "comboOverrides" => {
                settings.combo_overrides.clear();
                if let Some(overrides) = value.as_object() {
                    for (id, raw) in overrides {
                        if id.trim().is_empty()
                            || !raw.as_str().is_some_and(|mode| MODES.contains(&mode))
                        {
                            continue;
                        }
                        let Ok(mode) = serde_json::from_value::<DefaultMode>(raw.clone()) else {
                            return refused("unsupported per-combo compression mode");
                        };
                        settings.combo_overrides.insert(id.clone(), mode);
                    }
                }
            }
            "compressionComboId" | "activeComboId" => {
                if value.as_str().is_some_and(|id| !id.trim().is_empty()) {
                    return refused("a selected compression combo");
                }
            }
            "stackedPipeline" => {
                if !builtin_pipeline(&value) {
                    return refused("a custom stacked pipeline");
                }
            }
            "cavemanConfig" => settings.caveman = caveman(&value),
            "aggressive" | "aggressiveConfig" => settings.aggressive = aggressive(&value),
            "ultra" | "ultraConfig" => settings.ultra = ultra(&value),
            "headroom" | "headroomConfig" => settings.headroom = headroom(&value),
            "codexResponsesConfig" => settings.codex_responses = codex_responses(&value),
            "rtkConfig" => match rtk(&value) {
                Ok(rtk) => settings.rtk = rtk,
                Err(what) => return refused(what),
            },
            "languageConfig" => match language(&value) {
                Ok(language) => settings.language = language,
                Err(what) => return refused(what),
            },
            "cavemanOutputMode" => {
                if value.get("enabled") == Some(&Value::Bool(true)) {
                    return refused("the caveman output mode");
                }
            }
            "outputStyles" => {
                let styles = value.as_array().is_some_and(|styles| {
                    styles.iter().any(|style| {
                        style
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| !id.trim().is_empty())
                            && style
                                .get("level")
                                .and_then(Value::as_str)
                                .is_some_and(|level| ["lite", "full", "ultra"].contains(&level))
                    })
                });
                if styles {
                    return refused("output styles");
                }
            }
            "contextBudget" => {
                if value
                    .get("mode")
                    .and_then(Value::as_str)
                    .is_some_and(|mode| ["floor", "replace-autotrigger"].contains(&mode))
                {
                    return refused("the adaptive context budget");
                }
            }
            "contextEditing" => {
                if value.get("enabled") == Some(&Value::Bool(true)) {
                    return refused("context editing");
                }
            }
            "liveZone" => {
                if value.get("enabled") == Some(&Value::Bool(true)) {
                    return refused("the live zone");
                }
            }
            "lite" => {
                settings.lite = LiteSettings {
                    compress_tool_results: value.get("compressToolResults")
                        != Some(&Value::Bool(false)),
                    max_tool_length: value
                        .get("maxToolLength")
                        .and_then(floor_number)
                        .filter(|length| (256.0..=1_000_000.0).contains(length))
                        .map(|length| length as u32),
                };
            }
            "sessionDedup" => {
                if value.get("fuzzy") == Some(&Value::Bool(true)) {
                    return refused("fuzzy session dedup");
                }
                settings.session_dedup = SessionDedupSettings {
                    min_block_chars: value
                        .get("minBlockChars")
                        .and_then(floor_number)
                        .map_or(80, |chars| chars.clamp(1.0, 100_000.0) as u32),
                };
            }
            "ccr" => {
                // Legacy `normalizeCcrConfig` (`boundedInt`).
                let bounded = |key: &str, fallback: u32, min: f64, max: f64| {
                    value
                        .get(key)
                        .and_then(floor_number)
                        .map_or(fallback, |number| number.clamp(min, max) as u32)
                };
                settings.ccr = CcrSettings {
                    min_chars: bounded(
                        "minChars",
                        crate::compression_ccr::DEFAULT_MIN_CHARS,
                        100.0,
                        1_000_000.0,
                    ),
                    retrieval_ramp_factor: bounded(
                        "retrievalRampFactor",
                        crate::compression_ccr::DEFAULT_RAMP_FACTOR,
                        1.0,
                        100.0,
                    ),
                };
            }
            "engines" => {
                // Legacy `parseStoredEnginesMap`: well-formed toggles of
                // catalog engines; none at all is no stored map.
                let mut map = BTreeMap::new();
                let mut any = false;
                for id in ENGINE_IDS {
                    let toggle = value.get(id);
                    let Some(enabled) = toggle
                        .and_then(|toggle| toggle.get("enabled"))
                        .and_then(Value::as_bool)
                    else {
                        continue;
                    };
                    any = true;
                    let level = toggle
                        .and_then(|toggle| toggle.get("level"))
                        .and_then(Value::as_str);
                    match id {
                        "session-dedup" | "ccr" | "lite" | "aggressive" | "ultra" | "headroom"
                        | "relevance" | "llmlingua" | "codex-responses" => {
                            map.insert(
                                id.to_owned(),
                                EngineToggle {
                                    enabled,
                                    level: None,
                                },
                            );
                        }
                        "caveman" | "rtk" => {
                            let valid = level.is_none_or(|level| match id {
                                "caveman" => Intensity::parse(level).is_some(),
                                _ => RtkIntensity::parse(level).is_some(),
                            });
                            if !valid {
                                return refused(&format!(
                                    "{id} level {}",
                                    level.unwrap_or_default()
                                ));
                            }
                            map.insert(
                                id.to_owned(),
                                EngineToggle {
                                    enabled,
                                    level: level.map(str::to_owned),
                                },
                            );
                        }
                        _ if enabled => return refused(&format!("compression engine {id}")),
                        _ => {}
                    }
                }
                engines = any.then_some(map);
            }
            "exclusions" => {
                let mut exclusions: Vec<String> = Vec::new();
                for pattern in value.as_array().into_iter().flatten() {
                    let Some(pattern) = pattern.as_str() else {
                        continue;
                    };
                    let pattern = pattern.trim().to_lowercase();
                    if !pattern.is_empty() && !exclusions.contains(&pattern) {
                        exclusions.push(pattern);
                    }
                    if exclusions.len() >= 200 {
                        break;
                    }
                }
                settings.exclusions = exclusions;
            }
            key if INERT.contains(&key) => {}
            _ => return Err(format!("setting {key} has no native counterpart")),
        }
    }
    settings.engines = engines;
    // Legacy `normalizePreserveSystemPromptMode`.
    let mode = preserve_mode.unwrap_or_else(|| {
        if settings.preserve_system_prompt {
            "always".to_owned()
        } else {
            "whenNoCache".to_owned()
        }
    });
    match mode.as_str() {
        "always" => settings.preserve_system_prompt = true,
        "never" => settings.preserve_system_prompt = false,
        _ => {
            return Err(
                "the cache-aware system prompt preservation (whenNoCache) is not ported".to_owned(),
            )
        }
    }
    let mut settings = settings
        .normalized()
        .map_err(|error| format!("{error} (exclusions or limits out of range)"))?;
    // Without a default combo row the legacy stacked default runs the
    // built-in pipeline, which is the RTK + Caveman one.
    settings.default_combo = match combo {
        Some(LOSSLESS_COMBO) => DefaultCombo::Lossless,
        Some(RTK_CAVEMAN_COMBO) | None => DefaultCombo::RtkCaveman,
        Some(_) => return Err("a customized default compression combo is not ported".to_owned()),
    };
    if settings == CompressionSettings::default() {
        return Ok(None);
    }
    serde_json::to_value(&settings)
        .map(Some)
        .map_err(|_| "invalid compression settings".to_owned())
}

async fn read(
    db: &mut SqliteConnection,
) -> Result<(Vec<(String, Option<String>)>, Option<String>), &'static str> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT key, value FROM key_value WHERE namespace = 'compression' ORDER BY key",
    )
    .fetch_all(&mut *db)
    .await
    .map_err(|_| "cannot read legacy compression settings")?;
    let has_combos: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'compression_combos'",
    )
    .fetch_one(&mut *db)
    .await
    .map_err(|_| "cannot inspect legacy compression combos")?;
    let combo = if has_combos == 1 {
        sqlx::query_scalar(
            "SELECT pipeline FROM compression_combos WHERE is_default = 1 ORDER BY id LIMIT 1",
        )
        .fetch_optional(&mut *db)
        .await
        .map_err(|_| "cannot read legacy compression combos")?
    } else {
        None
    };
    Ok((rows, combo))
}

/// Why the cutover cannot carry the stored compression settings, if any.
pub(crate) async fn refusal(db: &mut SqliteConnection) -> Result<Option<String>, &'static str> {
    let (rows, combo) = read(db).await?;
    Ok(convert(&rows, combo.as_deref()).err().map(|reason| {
        format!("legacy prompt compression settings (key_value namespace compression) cannot be imported: {reason}")
    }))
}

/// The native `compression` setting for a legacy store, `None` when it is at
/// the native default.
pub(crate) async fn import_value(source: &Path) -> Result<Option<Value>, &'static str> {
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(source).read_only(true),
    )
    .await
    .map_err(|_| "cannot open legacy database")?;
    let has_table: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'key_value'",
    )
    .fetch_one(&mut db)
    .await
    .map_err(|_| "cannot inspect legacy schema")?;
    let result = if has_table == 1 {
        read(&mut db).await.and_then(|(rows, combo)| {
            convert(&rows, combo.as_deref())
                .map_err(|_| "legacy compression settings require migration; nothing imported")
        })
    } else {
        Ok(None)
    };
    let _ = db.close().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(pairs: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), Some((*value).to_owned())))
            .collect()
    }

    const SEED: &[(&str, &str)] = &[
        ("enabled", "false"),
        ("defaultMode", "\"off\""),
        ("autoTriggerTokens", "0"),
        ("cacheMinutes", "5"),
        ("preserveSystemPrompt", "true"),
        ("comboOverrides", "{}"),
        ("cavemanConfig", "{\"enabled\":true,\"compressRoles\":[\"user\"],\"skipRules\":[],\"minMessageLength\":50,\"preservePatterns\":[]}"),
        ("mcpAccessibility", "{\"enabled\":true,\"maxTextChars\":50000}"),
        ("activeComboId", "null"),
    ];
    const RTK_COMBO: &str =
        r#"[{"engine":"rtk","intensity":"standard"},{"engine":"caveman","intensity":"full"}]"#;

    #[test]
    fn import_auto_trigger_and_proactive_config() {
        for (raw, expected) in [(r#""0.9""#, 0.9), ("1", 0.7), ("null", 0.7)] {
            let ratio = format!(r#"{{"thresholdRatio":{raw}}}"#);
            let configured = rows(&[
                ("autoTriggerTokens", "4000.9"),
                ("autoTriggerMode", r#""standard""#),
                (
                    "comboOverrides",
                    r#"{"my-combo":"lite","other":"bogus","bypass":"off"}"#,
                ),
                ("proactiveConfig", &ratio),
            ]);
            let saved = convert(&configured, Some(LOSSLESS_COMBO)).unwrap().unwrap();
            assert_eq!(saved["autoTriggerTokens"], 4000);
            assert_eq!(saved["autoTriggerMode"], "standard");
            assert_eq!(
                saved["comboOverrides"],
                serde_json::json!({"my-combo":"lite","bypass":"off"})
            );
            assert_eq!(saved["proactiveConfig"]["thresholdRatio"], expected);
        }
    }

    #[test]
    fn the_seed_and_ported_settings_import() {
        // The seeded caveman config (on, no preserve patterns) is carried.
        let seeded = convert(&rows(SEED), Some(RTK_COMBO)).unwrap().unwrap();
        assert_eq!(seeded["enabled"], false);
        assert_eq!(
            seeded["caveman"],
            serde_json::json!({
                "enabled": true, "compressRoles": ["user"], "skipRules": [],
                "minMessageLength": 50, "preservePatterns": [], "intensity": "lite"
            })
        );
        let mut configured = rows(SEED);
        configured.extend(rows(&[
            ("enabled", "true"),
            ("defaultMode", "\"lite\""),
            ("lite", r#"{"compressToolResults":false,"maxToolLength":4096.7}"#),
            ("sessionDedup", r#"{"minBlockChars":120,"fuzzy":false}"#),
            ("exclusions", r#"[" GPT-4* ","gpt-4*",7,"o4-mini"]"#),
            ("engines", r#"{"session-dedup":{"enabled":true},"lite":{"enabled":false,"level":"x"},"caveman":{"enabled":true,"level":"full"},"rtk":{"enabled":false}}"#),
            ("preserveSystemPromptMode", "\"never\""),
            ("rtkConfig", r#"{"enabled":true}"#),
        ]));
        // A later row wins, as the legacy loader applies them in order.
        let value = convert(&configured, Some(RTK_COMBO)).unwrap().unwrap();
        assert_eq!(value["enabled"], true);
        assert_eq!(value["defaultMode"], "lite");
        assert_eq!(
            value["engines"],
            serde_json::json!({
                "caveman": {"enabled": true, "level": "full"},
                "lite": {"enabled": false},
                "rtk": {"enabled": false},
                "session-dedup": {"enabled": true}
            })
        );
        assert_eq!(value["preserveSystemPrompt"], false);
        assert_eq!(
            value["lite"],
            serde_json::json!({"compressToolResults": false, "maxToolLength": 4096})
        );
        assert_eq!(
            value["sessionDedup"],
            serde_json::json!({"minBlockChars": 120})
        );
        assert_eq!(value["rtk"]["enabled"], true);
        assert_eq!(value["rtk"]["intensity"], "minimal");
        assert_eq!(
            value["exclusions"],
            serde_json::json!(["gpt-4*", "o4-mini"])
        );
        assert_eq!(value["defaultCombo"], "rtk-caveman");
        // The default combo follows the store; without a row the legacy
        // stacked default runs the built-in RTK + Caveman pipeline.
        let stacked = rows(&[("enabled", "true"), ("defaultMode", "\"stacked\"")]);
        let combo = |pipeline: Option<&str>| {
            convert(&stacked, pipeline).unwrap().unwrap()["defaultCombo"].clone()
        };
        assert_eq!(combo(Some(RTK_COMBO)), "rtk-caveman");
        assert_eq!(combo(None), "rtk-caveman");
        assert_eq!(combo(Some(LOSSLESS_COMBO)), "lossless");
        assert!(convert(&stacked, Some("[]")).is_err());
        // rtk settings and languages.
        let tuned = convert(
            &rows(&[
                ("rtkConfig", r#"{"intensity":"aggressive","maxLinesPerResult":40.9,"deduplicateThreshold":1,"disabledFilters":["generic-output"],"customFiltersEnabled":true}"#),
                ("languageConfig", r#"{"enabled":true,"defaultLanguage":"de","autoDetect":false,"enabledPacks":["de"," xx ","de"]}"#),
            ]),
            Some(LOSSLESS_COMBO),
        )
        .unwrap()
        .unwrap();
        assert_eq!(tuned["rtk"]["intensity"], "aggressive");
        assert_eq!(tuned["rtk"]["maxLinesPerResult"], 40);
        assert_eq!(tuned["rtk"]["deduplicateThreshold"], 2);
        assert_eq!(
            tuned["rtk"]["disabledFilters"],
            serde_json::json!(["generic-output"])
        );
        assert_eq!(
            tuned["language"],
            serde_json::json!({"enabled": true, "defaultLanguage": "de", "autoDetect": false, "enabledPacks": ["de"]})
        );
        // Skipped rows, as the legacy loader skips them.
        let skipped = vec![
            ("enabled".to_owned(), None),
            ("defaultMode".to_owned(), Some("not json".to_owned())),
        ];
        assert_eq!(convert(&skipped, Some(LOSSLESS_COMBO)), Ok(None));
    }

    #[test]
    fn behavior_without_a_native_counterpart_refuses() {
        for (key, value) in [
            ("defaultMode", "\"omniglyph\""),
            (
                "languageConfig",
                r#"{"enabled":true,"defaultLanguage":"xx"}"#,
            ),
            ("engines", r#"{"caveman":{"enabled":true,"level":"max"}}"#),
            ("engines", r#"{"rtk":{"enabled":true,"level":"ultra"}}"#),
            ("rtkConfig", r#"{"applyToCodeBlocks":true}"#),
            ("rtkConfig", r#"{"enableRenderers":true}"#),
            ("rtkConfig", r#"{"enableGrouping":true}"#),
            ("rtkConfig", r#"{"rawOutputRetention":"failures"}"#),
            ("autoTriggerMode", r#""omniglyph""#),
            ("comboOverrides", r#"{"my-combo":"omniglyph"}"#),
            ("activeComboId", "\"default-caveman\""),
            ("stackedPipeline", r#"[{"engine":"session-dedup"}]"#),
            ("cavemanOutputMode", r#"{"enabled":true}"#),
            ("outputStyles", r#"[{"id":"terse","level":"full"}]"#),
            ("contextBudget", r#"{"mode":"floor"}"#),
            ("contextEditing", r#"{"enabled":true}"#),
            ("liveZone", r#"{"enabled":true}"#),
            ("sessionDedup", r#"{"fuzzy":true}"#),
            ("engines", r#"{"omniglyph":{"enabled":true}}"#),
            ("preserveSystemPrompt", "false"),
            ("preserveSystemPromptMode", "\"whenNoCache\""),
            ("futureKey", "1"),
        ] {
            let error = convert(&rows(&[(key, value)]), Some(LOSSLESS_COMBO)).unwrap_err();
            assert!(
                error.contains(key) || error.contains("whenNoCache"),
                "{key}: {error}"
            );
        }
        // Defaults of those keys pass.
        for (key, value) in [
            (
                "stackedPipeline",
                r#"[{"engine":"rtk","intensity":"standard"},{"engine":"caveman"}]"#,
            ),
            ("comboOverrides", r#"{"x":"bogus"}"#),
            ("preserveSystemPromptMode", "\"always\""),
            ("engines", "{}"),
        ] {
            assert_eq!(
                convert(&rows(&[(key, value)]), Some(LOSSLESS_COMBO)),
                Ok(None),
                "{key}"
            );
        }
    }

    #[test]
    fn the_ccr_engine_and_its_detail_settings_import() {
        let value = convert(
            &rows(&[
                ("engines", r#"{"ccr":{"enabled":true}}"#),
                ("ccr", r#"{"minChars":50.7,"retrievalRampFactor":3.9}"#),
            ]),
            Some(LOSSLESS_COMBO),
        )
        .unwrap()
        .unwrap();
        assert_eq!(value["engines"]["ccr"]["enabled"], true);
        assert_eq!(
            value["ccr"],
            serde_json::json!({"minChars": 100, "retrievalRampFactor": 3})
        );
    }
}
