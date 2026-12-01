//! The prompt compression plan of a request, ported from the legacy
//! `planFromHeader`, `deriveDefaultPlanFromConfig`, `deriveDefaultPlan`,
//! `isCompressionExcluded` and `resolveCompressionHeader`, for the engines
//! ported so far (`lite` and `session-dedup`).
//!
//! Compression is the `compression` global setting, off unless enabled; on,
//! a plan still has to come from a per-request header
//! (`x-omniroute-compression`, or `x-red-router-token-saver`), an explicit
//! engines map or `defaultMode`, as in the legacy router, where enabling
//! alone runs nothing. The plan runs on the client body before translation
//! and reports the legacy stats (`compression_stats`) that the response
//! header annotation and `compression_analytics` read.

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The engines ported so far, in the legacy catalog order (which is also
/// their stack order: session-dedup 3, lite 5).
const ENGINES: [&str; 2] = ["session-dedup", "lite"];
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
    /// The legacy default combo.
    Stacked,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EngineToggle {
    pub(crate) enabled: bool,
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

/// The `compression` setting (legacy `key_value` namespace `compression`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CompressionSettings {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) default_mode: DefaultMode,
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
    /// Model globs (`*` matches anything) compression never touches.
    #[serde(default)]
    pub(crate) exclusions: Vec<String>,
}

impl Default for CompressionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            default_mode: DefaultMode::Off,
            engines: None,
            preserve_system_prompt: true,
            lite: LiteSettings::default(),
            session_dedup: SessionDedupSettings::default(),
            exclusions: Vec::new(),
        }
    }
}

impl CompressionSettings {
    /// The stored form: known engines only, bounded limits and the legacy
    /// `normalizeCompressionExclusions` (trimmed, lowercased, unique).
    pub(crate) fn normalized(mut self) -> Result<Self, &'static str> {
        if self
            .engines
            .as_ref()
            .is_some_and(|engines| engines.keys().any(|id| !ENGINES.contains(&id.as_str())))
        {
            return Err("compression engine is not available");
        }
        if self
            .lite
            .max_tool_length
            .is_some_and(|length| !(256..=1_000_000).contains(&length))
            || !(1..=100_000).contains(&self.session_dedup.min_block_chars)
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
        Ok(self)
    }

    /// The engines map the plan reads: the explicit one, or (legacy display
    /// backfill) the default combo's engines.
    fn engine_on(&self, id: &str) -> bool {
        match &self.engines {
            Some(engines) => engines.get(id).is_some_and(|engine| engine.enabled),
            None => ENGINES.contains(&id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Engine {
    SessionDedup,
    Lite,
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

fn engine_of(id: &str) -> Option<Engine> {
    match id {
        "session-dedup" => Some(Engine::SessionDedup),
        "lite" => Some(Engine::Lite),
        _ => None,
    }
}

/// Legacy `deriveDefaultPlan` over the ported engines: none on is off, lite
/// alone is its own mode, anything else stacks in catalog order.
fn derive(on: &[&str], source: &'static str) -> Plan {
    match on {
        [] => Plan::off(source),
        ["lite"] => Plan {
            mode: "lite",
            pipeline: Vec::new(),
            source,
            combo: None,
        },
        _ => Plan::stacked(on.iter().filter_map(|id| engine_of(id)).collect(), source),
    }
}

/// Legacy `deriveDefaultPlanFromConfig`.
fn default_plan(settings: &CompressionSettings, source: &'static str) -> Plan {
    match &settings.engines {
        Some(_) => derive(
            &ENGINES
                .into_iter()
                .filter(|id| settings.engine_on(id))
                .collect::<Vec<_>>(),
            source,
        ),
        None => match settings.default_mode {
            DefaultMode::Off => Plan::off(source),
            DefaultMode::Lite => derive(&["lite"], source),
            DefaultMode::Stacked => Plan::stacked(vec![Engine::SessionDedup, Engine::Lite], source),
        },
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
        return (engine_of(id).is_some() && settings.engine_on(id))
            .then(|| derive(&[id], "request-header"));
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
        plan.pipeline = vec![Engine::SessionDedup, Engine::Lite];
        plan.combo = Some(DEFAULT_COMBO_ID);
    }
    plan
}

/// Legacy `resolveBasePlan` for the ported layers: the master switch, then a
/// recognized header, then the derived default.
pub(crate) fn resolve(settings: &CompressionSettings, header: Option<&str>) -> Plan {
    if !settings.enabled {
        return Plan::off("off");
    }
    if let Some(plan) = header.and_then(|header| header_plan(settings, header)) {
        return settle(settings, plan);
    }
    settle(settings, default_plan(settings, "default"))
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
    /// `lite`, or `stacked` for a pipeline.
    pub(crate) engine: &'static str,
    pub(crate) original_tokens: i64,
    pub(crate) compressed_tokens: i64,
    pub(crate) rules: Vec<String>,
    pub(crate) duration_ms: Option<f64>,
    pub(crate) breakdown: Vec<Step>,
    /// The stacked output grew, so the original body was kept.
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

/// Run the plan's engines on a `messages[]` body (legacy
/// `applyCompressionAsync`): `lite` alone, or the stacked loop with its
/// per-engine breakdown and the aggregate inflation guard, which keeps the
/// original body when the pipeline made it larger.
pub(crate) fn apply(settings: &CompressionSettings, plan: &Plan, body: &mut Value) -> Outcome {
    let estimate = crate::compression_stats::estimate_tokens;
    match plan.mode {
        "off" => Outcome {
            compressed: false,
            stats: None,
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
                            // Legacy `Math.round(performance.now() - start)`.
                            let millis = step_started.elapsed().as_secs_f64() * 1000.0;
                            (next, Some((millis + 0.5).floor() as i64))
                        }),
                    ),
                    Engine::Lite => (
                        "lite",
                        run_lite(settings, &current).map(|next| (next, None)),
                    ),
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
            let mut fallback_applied = false;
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
            serde_json::json!({"engines": {"caveman": {"enabled": true}}})
        )
        .unwrap()
        .normalized()
        .is_err());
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
}
