//! The prompt compression plan of a request, ported from the legacy
//! `planFromHeader`, `deriveDefaultPlanFromConfig`, `deriveDefaultPlan`,
//! `isCompressionExcluded` and `resolveCompressionHeader`, for the engines
//! ported so far (`lite` and `session-dedup`).
//!
//! Compression is the `compression` global setting, off unless enabled; on,
//! a plan still has to come from a per-request header
//! (`x-omniroute-compression`, or `x-red-router-token-saver`), an explicit
//! engines map or `defaultMode`, as in the legacy router, where enabling
//! alone runs nothing. The plan runs on the client body before translation.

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
}

impl Plan {
    fn off(source: &'static str) -> Self {
        Self {
            mode: "off",
            pipeline: Vec::new(),
            source,
        }
    }

    fn stacked(pipeline: Vec<Engine>, source: &'static str) -> Self {
        Self {
            mode: "stacked",
            pipeline,
            source,
        }
    }

    /// Legacy `formatCompressionMeta`: `<mode>; source=<source>`.
    pub(crate) fn meta(&self) -> String {
        format!("{}; source={}", self.mode, self.source)
    }

    fn engines(&self) -> Vec<Engine> {
        match self.mode {
            "lite" => vec![Engine::Lite],
            _ => self.pipeline.clone(),
        }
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

/// Legacy `resolveBasePlan` for the ported layers: the master switch, then a
/// recognized header, then the derived default.
pub(crate) fn resolve(settings: &CompressionSettings, header: Option<&str>) -> Plan {
    if !settings.enabled {
        return Plan::off("off");
    }
    if let Some(plan) = header.and_then(|header| header_plan(settings, header)) {
        return plan;
    }
    default_plan(settings, "default")
}

/// Run the plan's engines on a `messages[]` body; whether it changed.
pub(crate) fn apply(settings: &CompressionSettings, plan: &Plan, body: &mut Value) -> bool {
    let mut changed = false;
    for engine in plan.engines() {
        let (next, applied) = match engine {
            Engine::Lite => {
                let (next, techniques) = crate::compression_lossless::apply_lite(
                    body,
                    &crate::compression_lossless::LiteOptions {
                        preserve_system_prompt: settings.preserve_system_prompt,
                        compress_tool_results: settings.lite.compress_tool_results,
                        max_tool_length: settings.lite.max_tool_length.map(f64::from),
                        supports_vision: None,
                    },
                );
                (next, !techniques.is_empty())
            }
            Engine::SessionDedup => {
                let (next, count) = crate::compression_lossless::apply_session_dedup(
                    body,
                    crate::compression_lossless::DedupOptions {
                        enabled: true,
                        min_block_chars: f64::from(settings.session_dedup.min_block_chars),
                    },
                );
                (next, count > 0)
            }
        };
        if applied {
            *body = next;
            changed = true;
        }
    }
    changed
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
}
