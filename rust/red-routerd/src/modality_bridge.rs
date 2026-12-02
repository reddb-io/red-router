//! Modality bridge settings and statistics (legacy
//! `src/shared/constants/modalityBridgeDefaults.ts`,
//! `visionBridgeDefaults.ts`, the `modalityBridge*` and `visionBridge*` rows
//! of `src/shared/validation/settingsSchemas.ts` and
//! `src/lib/guardrails/modalityBridge/bridgeStats.ts`).
//!
//! The `modality_bridge` global setting keeps the operator's legacy rows by
//! their legacy names, each validated like the legacy settings schema; the
//! runtime settings are resolved from them exactly as the legacy resolvers do
//! (the new `modalityBridge*` keys win over the `visionBridge*` aliases, then
//! the legacy defaults).

use serde::Serialize;
use serde_json::{Map, Value};
use std::sync::{LazyLock, Mutex};

/// Legacy `VIDEO_BRIDGE_TIMEOUT_MIN_MS` / `VIDEO_BRIDGE_TIMEOUT_MAX_MS`.
pub(crate) const VIDEO_TIMEOUT_MIN_MS: f64 = 1_000.0;
pub(crate) const VIDEO_TIMEOUT_MAX_MS: f64 = 120_000.0;

/// Legacy `VISION_BRIDGE_DEFAULTS`.
const VISION_DEFAULT_MODEL: &str = "openai/gpt-4o-mini";
const VISION_DEFAULT_PROMPT: &str =
    "Describe this image concisely in 2-3 sentences. Focus on the most relevant visual details.";

enum Rule {
    Boolean,
    Text(usize),
    Choice(&'static [&'static str]),
    Integer(i64, i64),
    /// `0`, or an integer in the range (`modalityBridgeVisionMaxChars`).
    ZeroOr(i64, i64),
}

/// The legacy settings rows this feature owns, with their schema.
static KEYS: [(&str, Rule); 29] = [
    ("visionBridgeEnabled", Rule::Boolean),
    ("visionBridgeModel", Rule::Text(200)),
    ("visionBridgePrompt", Rule::Text(5000)),
    ("visionBridgeTimeout", Rule::Integer(1_000, 300_000)),
    ("visionBridgeMaxImages", Rule::Integer(1, 20)),
    ("visionBridgeRerouteTextOnly", Rule::Boolean),
    ("modalityBridgeVisionEnabled", Rule::Boolean),
    (
        "modalityBridgeVisionMode",
        Rule::Choice(&["auto", "describe", "reroute"]),
    ),
    ("modalityBridgeVisionModel", Rule::Text(200)),
    ("modalityBridgeVisionTaskAware", Rule::Boolean),
    ("modalityBridgeVisionPrompt", Rule::Text(5000)),
    ("modalityBridgeVisionTimeout", Rule::Integer(1_000, 300_000)),
    ("modalityBridgeVisionMaxImages", Rule::Integer(1, 20)),
    ("modalityBridgeVisionMaxChars", Rule::ZeroOr(100, 50_000)),
    ("modalityBridgeAudioEnabled", Rule::Boolean),
    ("modalityBridgeAudioModel", Rule::Text(200)),
    ("modalityBridgeAudioTimeout", Rule::Integer(1_000, 300_000)),
    ("modalityBridgeAudioMaxClips", Rule::Integer(1, 10)),
    ("modalityBridgeVideoEnabled", Rule::Boolean),
    (
        "modalityBridgeVideoAnalysisMode",
        Rule::Choice(&["full", "focused"]),
    ),
    ("modalityBridgeVideoModel", Rule::Text(200)),
    ("modalityBridgeVideoFrameCount", Rule::Integer(1, 16)),
    (
        "modalityBridgeVideoSamplingPolicy",
        Rule::Choice(&["uniform", "scene_aware", "segment_aware"]),
    ),
    ("modalityBridgeVideoMaxVideos", Rule::Integer(1, 4)),
    ("modalityBridgeVideoTimeout", Rule::Integer(1_000, 120_000)),
    (
        "modalityBridgeVideoAudioTranscriptionEnabled",
        Rule::Boolean,
    ),
    ("modalityBridgeCacheEnabled", Rule::Boolean),
    ("modalityBridgeCacheTtlMinutes", Rule::Integer(1, 1_440)),
    ("modalityBridgeCacheMaxEntries", Rule::Integer(10, 5_000)),
];

/// How a stored legacy value fares against the legacy schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Valid,
    /// A value of another JSON type or outside an enumeration: every legacy
    /// resolver skips it, so it reads as the default.
    Inert,
    /// The right type outside the schema bounds.
    OutOfRange,
}

fn rule(key: &str) -> Option<&'static Rule> {
    KEYS.iter()
        .find(|(name, _)| *name == key)
        .map(|(_, rule)| rule)
}

fn check(rule: &Rule, value: &Value) -> Check {
    let integer = |min: i64, max: i64, zero: bool| match value.as_f64() {
        None => Check::Inert,
        Some(number) if !number.is_finite() => Check::Inert,
        Some(number)
            if number.fract() == 0.0
                && ((zero && number == 0.0) || (min as f64..=max as f64).contains(&number)) =>
        {
            Check::Valid
        }
        Some(_) => Check::OutOfRange,
    };
    match rule {
        Rule::Boolean => {
            if value.is_boolean() {
                Check::Valid
            } else {
                Check::Inert
            }
        }
        Rule::Text(max) => match value.as_str() {
            None => Check::Inert,
            Some(text) if text.encode_utf16().count() <= *max => Check::Valid,
            Some(_) => Check::OutOfRange,
        },
        Rule::Choice(choices) => match value.as_str() {
            Some(text) if choices.contains(&text) => Check::Valid,
            _ => Check::Inert,
        },
        Rule::Integer(min, max) => integer(*min, *max, false),
        Rule::ZeroOr(min, max) => integer(*min, *max, true),
    }
}

/// The `modality_bridge` global setting: the operator's legacy rows by name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct ModalityBridgeSettings(Map<String, Value>);

/// Validate a stored or submitted `modality_bridge` setting: an object of
/// owned keys, each value valid under the legacy schema.
pub(crate) fn validate_setting(value: Value) -> Result<Value, &'static str> {
    let Value::Object(rows) = &value else {
        return Err("invalid modality bridge settings");
    };
    for (key, row) in rows {
        match rule(key) {
            Some(rule) if check(rule, row) == Check::Valid => {}
            _ => return Err("invalid modality bridge settings"),
        }
    }
    Ok(value)
}

/// Legacy `VisionBridgeMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum VisionMode {
    Auto,
    Describe,
    Reroute,
}

/// Legacy `VideoAnalysisMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum VideoAnalysisMode {
    Full,
    Focused,
}

/// Legacy `VisionBridgeRuntimeSettings`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VisionSettings {
    pub(crate) enabled: bool,
    pub(crate) mode: VisionMode,
    pub(crate) model: String,
    pub(crate) task_aware: bool,
    pub(crate) prompt: String,
    pub(crate) timeout_ms: f64,
    pub(crate) max_images: f64,
    pub(crate) max_chars: f64,
    pub(crate) cache_enabled: bool,
    pub(crate) cache_ttl_minutes: f64,
    pub(crate) cache_max_entries: f64,
}

/// Legacy `AudioBridgeRuntimeSettings`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AudioSettings {
    pub(crate) enabled: bool,
    pub(crate) model: String,
    pub(crate) timeout_ms: f64,
    pub(crate) max_clips: f64,
    pub(crate) cache_enabled: bool,
    pub(crate) cache_ttl_minutes: f64,
    pub(crate) cache_max_entries: f64,
}

/// Legacy `VideoBridgeRuntimeSettings`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VideoSettings {
    pub(crate) enabled: bool,
    pub(crate) model: String,
    pub(crate) analysis_mode: VideoAnalysisMode,
    pub(crate) frame_count: f64,
    pub(crate) sampling_policy: crate::video_bridge_runtime::SamplingPolicy,
    pub(crate) max_videos: f64,
    pub(crate) timeout_ms: f64,
    pub(crate) cache_enabled: bool,
    pub(crate) cache_ttl_minutes: f64,
    pub(crate) cache_max_entries: f64,
}

impl ModalityBridgeSettings {
    /// Legacy `pickBoolean`.
    fn boolean(&self, keys: &[&str]) -> Option<bool> {
        keys.iter()
            .find_map(|key| self.0.get(*key).and_then(Value::as_bool))
    }

    /// Legacy `pickNumber`.
    fn number(&self, keys: &[&str]) -> Option<f64> {
        keys.iter().find_map(|key| {
            self.0
                .get(*key)
                .and_then(Value::as_f64)
                .filter(|number| number.is_finite())
        })
    }

    /// Legacy `pickString`.
    fn text(&self, keys: &[&str]) -> Option<&str> {
        keys.iter()
            .find_map(|key| self.0.get(*key).and_then(Value::as_str))
    }

    fn cache(&self) -> (bool, f64, f64) {
        (
            self.boolean(&["modalityBridgeCacheEnabled"])
                .unwrap_or(true),
            self.number(&["modalityBridgeCacheTtlMinutes"])
                .unwrap_or(60.0),
            self.number(&["modalityBridgeCacheMaxEntries"])
                .unwrap_or(200.0),
        )
    }

    /// Legacy `resolveVisionBridgeRuntimeSettings`.
    pub(crate) fn vision(&self) -> VisionSettings {
        let (cache_enabled, cache_ttl_minutes, cache_max_entries) = self.cache();
        VisionSettings {
            enabled: self
                .boolean(&["modalityBridgeVisionEnabled", "visionBridgeEnabled"])
                .unwrap_or(true),
            mode: match self.text(&["modalityBridgeVisionMode"]) {
                Some("describe") => VisionMode::Describe,
                Some("reroute") => VisionMode::Reroute,
                _ => VisionMode::Auto,
            },
            model: self
                .text(&["modalityBridgeVisionModel", "visionBridgeModel"])
                .unwrap_or(VISION_DEFAULT_MODEL)
                .to_owned(),
            task_aware: self
                .boolean(&["modalityBridgeVisionTaskAware"])
                .unwrap_or(true),
            prompt: self
                .text(&["modalityBridgeVisionPrompt", "visionBridgePrompt"])
                .unwrap_or(VISION_DEFAULT_PROMPT)
                .to_owned(),
            timeout_ms: self
                .number(&["modalityBridgeVisionTimeout", "visionBridgeTimeout"])
                .unwrap_or(30_000.0),
            max_images: self
                .number(&["modalityBridgeVisionMaxImages", "visionBridgeMaxImages"])
                .unwrap_or(10.0),
            max_chars: self
                .number(&["modalityBridgeVisionMaxChars"])
                .unwrap_or(0.0),
            cache_enabled,
            cache_ttl_minutes,
            cache_max_entries,
        }
    }

    /// Legacy `resolveAudioBridgeRuntimeSettings`.
    pub(crate) fn audio(&self) -> AudioSettings {
        let (cache_enabled, cache_ttl_minutes, cache_max_entries) = self.cache();
        AudioSettings {
            enabled: self
                .boolean(&["modalityBridgeAudioEnabled"])
                .unwrap_or(true),
            model: self
                .text(&["modalityBridgeAudioModel"])
                .unwrap_or("")
                .to_owned(),
            timeout_ms: self
                .number(&["modalityBridgeAudioTimeout"])
                .unwrap_or(60_000.0),
            max_clips: self.number(&["modalityBridgeAudioMaxClips"]).unwrap_or(3.0),
            cache_enabled,
            cache_ttl_minutes,
            cache_max_entries,
        }
    }

    /// Legacy `settings.visionBridgeRerouteTextOnly === true`: every
    /// text-only route is rerouted to a seeing model.
    pub(crate) fn vision_reroute_text_only(&self) -> bool {
        self.0.get("visionBridgeRerouteTextOnly") == Some(&Value::Bool(true))
    }

    /// The operator's explicit vision model (legacy `rawConfiguredModel`):
    /// the first non-blank `modalityBridgeVisionModel` or
    /// `visionBridgeModel`, trimmed. Unlike [`Self::vision`] it has no
    /// default, so a reroute picks the best seeing model when it is unset.
    pub(crate) fn configured_vision_model(&self) -> Option<String> {
        ["modalityBridgeVisionModel", "visionBridgeModel"]
            .iter()
            .find_map(|key| {
                let trimmed = crate::vision_bridge::js_trim(self.0.get(*key)?.as_str()?);
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
    }

    /// Legacy `resolveVideoAudioTranscriptionRuntimeSettings` (the operator
    /// half of the dual opt-in).
    pub(crate) fn video_audio_transcription(&self) -> bool {
        self.boolean(&["modalityBridgeVideoAudioTranscriptionEnabled"])
            .unwrap_or(false)
    }

    /// Legacy `resolveVideoBridgeRuntimeSettings`.
    pub(crate) fn video(&self) -> VideoSettings {
        use crate::video_bridge_runtime::SamplingPolicy;
        let (cache_enabled, cache_ttl_minutes, cache_max_entries) = self.cache();
        VideoSettings {
            enabled: self
                .boolean(&["modalityBridgeVideoEnabled"])
                .unwrap_or(false),
            model: self
                .text(&["modalityBridgeVideoModel"])
                .unwrap_or("")
                .to_owned(),
            analysis_mode: match self.text(&["modalityBridgeVideoAnalysisMode"]) {
                Some("focused") => VideoAnalysisMode::Focused,
                _ => VideoAnalysisMode::Full,
            },
            frame_count: self
                .number(&["modalityBridgeVideoFrameCount"])
                .unwrap_or(8.0),
            sampling_policy: match self.text(&["modalityBridgeVideoSamplingPolicy"]) {
                Some("scene_aware") => SamplingPolicy::SceneAware,
                Some("segment_aware") => SamplingPolicy::SegmentAware,
                _ => SamplingPolicy::Uniform,
            },
            max_videos: self
                .number(&["modalityBridgeVideoMaxVideos"])
                .unwrap_or(1.0),
            timeout_ms: self
                .number(&["modalityBridgeVideoTimeout"])
                .unwrap_or(120_000.0)
                .clamp(VIDEO_TIMEOUT_MIN_MS, VIDEO_TIMEOUT_MAX_MS),
            cache_enabled,
            cache_ttl_minutes,
            cache_max_entries,
        }
    }
}

/// The cutover class of one legacy settings row this feature owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LegacySetting {
    AtDefault,
    Imported,
    Refused(&'static str),
}

/// Classify a legacy settings row; `None` for a key this feature does not
/// own. A value every legacy resolver skips (another JSON type, an unknown
/// choice) reads as the default.
pub(crate) fn classify_legacy_setting(key: &str, value: &Value) -> Option<LegacySetting> {
    // The capacity adapter's fallback pools (legacy `capacityAdapter`) are
    // off unless one is enabled.
    if key == "capacityAdapter" {
        let enabled = value.as_object().is_some_and(|pools| {
            pools
                .values()
                .any(|pool| pool.get("enabled") == Some(&Value::Bool(true)))
        });
        return Some(if enabled {
            LegacySetting::Refused("the modality capacity adapter is not ported")
        } else {
            LegacySetting::AtDefault
        });
    }
    Some(match check(rule(key)?, value) {
        Check::Valid => LegacySetting::Imported,
        Check::Inert => LegacySetting::AtDefault,
        Check::OutOfRange => {
            LegacySetting::Refused("a modality bridge setting is outside the legacy bounds")
        }
    })
}

/// The `modality_bridge` setting of the legacy rows: every valid owned row,
/// by its legacy name.
pub(crate) fn legacy_settings(rows: &[(String, Value)]) -> ModalityBridgeSettings {
    ModalityBridgeSettings(
        rows.iter()
            .filter(|(key, value)| rule(key).is_some_and(|rule| check(rule, value) == Check::Valid))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

/// Legacy `BridgeModality`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Modality {
    Vision,
    Audio,
    Video,
}

/// Legacy `BridgeModalityStats`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModalityStats {
    pub(crate) attempts: u64,
    pub(crate) average_latency_ms: f64,
    pub(crate) bridged: u64,
    pub(crate) cache_hits: u64,
    pub(crate) result_cache_bytes: u64,
    pub(crate) result_cache_hits: u64,
    pub(crate) result_cache_latency_ms: f64,
    pub(crate) result_singleflight_coalesced: u64,
    pub(crate) failures: u64,
    pub(crate) fusion_runs: u64,
    pub(crate) fusion_partials: u64,
    pub(crate) last_used_at: Option<String>,
    pub(crate) latency_samples: u64,
    pub(crate) successes: u64,
    pub(crate) total_latency_ms: f64,
}

/// The legacy `getBridgeStats` answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct BridgeStats {
    pub(crate) vision: ModalityStats,
    pub(crate) audio: ModalityStats,
    pub(crate) video: ModalityStats,
}

/// The options of legacy `recordBridgeUse`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BridgeUse {
    pub(crate) cache_hit: bool,
    pub(crate) cache_hits: Option<f64>,
    pub(crate) failure: bool,
    pub(crate) fusion_run: bool,
    pub(crate) fusion_partial: bool,
    pub(crate) latency_ms: Option<f64>,
    pub(crate) result_cache_bytes: Option<f64>,
    pub(crate) result_cache_hit: bool,
    pub(crate) result_cache_latency_ms: Option<f64>,
    pub(crate) result_singleflight_coalesced: bool,
}

static STATS: LazyLock<Mutex<BridgeStats>> = LazyLock::new(Mutex::default);

impl BridgeStats {
    fn slot(&mut self, modality: Modality) -> &mut ModalityStats {
        match modality {
            Modality::Vision => &mut self.vision,
            Modality::Audio => &mut self.audio,
            Modality::Video => &mut self.video,
        }
    }

    /// Legacy `recordBridgeUse`.
    fn record(&mut self, modality: Modality, usage: BridgeUse, now: String) {
        let stats = self.slot(modality);
        stats.attempts += 1;
        if usage.failure {
            stats.failures += 1;
        } else {
            stats.bridged += 1;
            stats.successes += 1;
        }
        stats.cache_hits += match usage.cache_hits.filter(|hits| hits.is_finite()) {
            Some(hits) => hits.floor().max(0.0) as u64,
            None => u64::from(usage.cache_hit),
        };
        stats.fusion_runs += u64::from(usage.fusion_run);
        stats.fusion_partials += u64::from(usage.fusion_partial);
        if usage.result_cache_hit {
            stats.result_cache_hits += 1;
            if let Some(bytes) = usage
                .result_cache_bytes
                .filter(|bytes| bytes.is_finite() && *bytes > 0.0)
            {
                stats.result_cache_bytes += (bytes + 0.5).floor() as u64;
            }
            if let Some(latency) = usage
                .result_cache_latency_ms
                .filter(|latency| latency.is_finite())
            {
                stats.result_cache_latency_ms += latency.max(0.0);
            }
        }
        stats.result_singleflight_coalesced += u64::from(usage.result_singleflight_coalesced);
        if let Some(latency) = usage.latency_ms.filter(|latency| latency.is_finite()) {
            stats.total_latency_ms += latency.max(0.0);
            stats.latency_samples += 1;
        }
        stats.average_latency_ms = if stats.latency_samples > 0 {
            stats.total_latency_ms / stats.latency_samples as f64
        } else {
            0.0
        };
        stats.last_used_at = Some(now);
    }
}

/// Legacy `recordBridgeUse`: counters live in process memory and reset on
/// restart, as in the legacy router.
pub(crate) fn record_bridge_use(modality: Modality, usage: BridgeUse) {
    let now = crate::control_plane::memories::iso(crate::control_plane::memories::now_ms())
        .unwrap_or_default();
    if let Ok(mut stats) = STATS.lock() {
        stats.record(modality, usage, now);
    }
}

/// Legacy `getBridgeStats`.
pub(crate) fn bridge_stats() -> BridgeStats {
    STATS.lock().map(|stats| stats.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(rows: Value) -> ModalityBridgeSettings {
        let rows: Vec<(String, Value)> = rows
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        legacy_settings(&rows)
    }

    #[test]
    fn defaults_follow_the_legacy_resolvers() {
        let empty = ModalityBridgeSettings::default();
        assert_eq!(
            json!(empty.vision()),
            json!({
                "enabled": true, "mode": "auto", "model": "openai/gpt-4o-mini",
                "taskAware": true, "prompt": VISION_DEFAULT_PROMPT, "timeoutMs": 30000.0,
                "maxImages": 10.0, "maxChars": 0.0, "cacheEnabled": true,
                "cacheTtlMinutes": 60.0, "cacheMaxEntries": 200.0,
            })
        );
        assert_eq!(
            json!(empty.audio()),
            json!({
                "enabled": true, "model": "", "timeoutMs": 60000.0, "maxClips": 3.0,
                "cacheEnabled": true, "cacheTtlMinutes": 60.0, "cacheMaxEntries": 200.0,
            })
        );
        assert_eq!(
            json!(empty.video()),
            json!({
                "enabled": false, "model": "", "analysisMode": "full", "frameCount": 8.0,
                "samplingPolicy": "uniform", "maxVideos": 1.0, "timeoutMs": 120000.0,
                "cacheEnabled": true, "cacheTtlMinutes": 60.0, "cacheMaxEntries": 200.0,
            })
        );
        assert!(!empty.video_audio_transcription());
    }

    #[test]
    fn new_keys_win_over_the_vision_aliases() {
        let resolved = settings(json!({
            "visionBridgeEnabled": false,
            "visionBridgeModel": "legacy/model",
            "visionBridgeTimeout": 5000,
            "modalityBridgeVisionModel": "new/model",
            "modalityBridgeVisionMode": "reroute",
            "modalityBridgeVideoSamplingPolicy": "segment_aware",
            "modalityBridgeVideoTimeout": 1000,
            "modalityBridgeVideoAnalysisMode": "focused",
        }));
        let vision = resolved.vision();
        assert!(!vision.enabled);
        assert_eq!(vision.model, "new/model");
        assert_eq!(vision.mode, VisionMode::Reroute);
        assert_eq!(vision.timeout_ms, 5000.0);
        let video = resolved.video();
        assert_eq!(
            video.sampling_policy,
            crate::video_bridge_runtime::SamplingPolicy::SegmentAware
        );
        assert_eq!(video.analysis_mode, VideoAnalysisMode::Focused);
        assert_eq!(video.timeout_ms, 1000.0);
    }

    #[test]
    fn legacy_rows_are_classified_against_the_schema() {
        let class = |key: &str, value: Value| classify_legacy_setting(key, &value);
        assert_eq!(class("memoryEnabled", json!(true)), None);
        assert_eq!(
            class("modalityBridgeVideoEnabled", json!(true)),
            Some(LegacySetting::Imported)
        );
        // Values every legacy resolver skips read as the default.
        assert_eq!(
            class("modalityBridgeVideoEnabled", json!("yes")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            class("modalityBridgeVisionMode", json!("fancy")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            class("modalityBridgeVisionMaxChars", json!(0)),
            Some(LegacySetting::Imported)
        );
        for (key, value) in [
            ("modalityBridgeVisionMaxChars", json!(50)),
            ("modalityBridgeVideoFrameCount", json!(17)),
            ("modalityBridgeVideoFrameCount", json!(2.5)),
            ("visionBridgeModel", json!("m".repeat(201))),
        ] {
            assert!(
                matches!(class(key, value), Some(LegacySetting::Refused(_))),
                "{key}"
            );
        }
        assert!(matches!(
            class("capacityAdapter", json!({"vision": {"enabled": true}})),
            Some(LegacySetting::Refused(_))
        ));
        assert_eq!(
            class("capacityAdapter", json!({"vision": {"enabled": false}})),
            Some(LegacySetting::AtDefault)
        );
        let imported = settings(json!({
            "modalityBridgeVideoEnabled": true,
            "modalityBridgeAudioEnabled": "no",
            "capacityAdapter": {},
        }));
        assert_eq!(
            serde_json::to_value(&imported).unwrap(),
            json!({"modalityBridgeVideoEnabled": true})
        );
        assert!(validate_setting(json!({"modalityBridgeVideoEnabled": true})).is_ok());
        assert!(validate_setting(json!({"modalityBridgeVideoEnabled": "yes"})).is_err());
        assert!(validate_setting(json!({"unknown": true})).is_err());
        assert!(validate_setting(json!([])).is_err());
    }

    #[test]
    fn bridge_uses_are_counted_like_the_legacy_stats() {
        let mut stats = BridgeStats::default();
        stats.record(
            Modality::Video,
            BridgeUse {
                cache_hits: Some(2.7),
                latency_ms: Some(100.0),
                result_cache_hit: true,
                result_cache_bytes: Some(10.5),
                result_cache_latency_ms: Some(-3.0),
                fusion_run: true,
                ..BridgeUse::default()
            },
            "2026-01-01T00:00:00.000Z".to_owned(),
        );
        stats.record(
            Modality::Video,
            BridgeUse {
                failure: true,
                cache_hit: true,
                latency_ms: Some(300.0),
                ..BridgeUse::default()
            },
            "2026-01-01T00:00:01.000Z".to_owned(),
        );
        let video = &stats.video;
        assert_eq!((video.attempts, video.bridged, video.failures), (2, 1, 1));
        assert_eq!(video.cache_hits, 3);
        assert_eq!(video.result_cache_bytes, 11);
        assert_eq!(video.result_cache_latency_ms, 0.0);
        assert_eq!(video.average_latency_ms, 200.0);
        assert_eq!(video.fusion_runs, 1);
        assert_eq!(
            video.last_used_at.as_deref(),
            Some("2026-01-01T00:00:01.000Z")
        );
        assert_eq!(stats.vision, ModalityStats::default());
        let serialized = serde_json::to_value(&stats).unwrap();
        assert_eq!(serialized["audio"]["lastUsedAt"], Value::Null);
        assert_eq!(serialized["video"]["resultSingleflightCoalesced"], 0);
    }
}
