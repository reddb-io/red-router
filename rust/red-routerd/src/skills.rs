//! Skills (legacy `src/lib/skills/`): tool definitions an operator registers
//! for client keys, offered to the model on their chat requests and run by
//! the gateway when the model calls them.
//!
//! This module holds the pure parts: the `skills` global setting (legacy
//! `skillsEnabled`, normalized like `normalizeMemorySettings`, and
//! `skillsProvider`, normalized like `normalizeSkillsProvider`), the cutover
//! class of every legacy skills settings row, the skill modes and the
//! dashboard search match (legacy `matchesSearch`). The store and its routes
//! live in `control_plane/skill_registry.rs`.
//!
//! Declared gap, refused at cutover while configured: the SkillsMP
//! marketplace search key (`skillsmpApiKey`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Legacy `SkillsProvider`: the marketplace the dashboard installs from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Provider {
    Skillsmp,
    /// Legacy `DEFAULT_SKILLS_PROVIDER`.
    #[default]
    Skillssh,
}

impl Provider {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Skillsmp => "skillsmp",
            Self::Skillssh => "skillssh",
        }
    }

    /// Legacy `POPULAR_BY_PROVIDER`.
    pub(crate) fn popular_defaults(self) -> [&'static str; 5] {
        match self {
            Self::Skillsmp => [
                "web-search",
                "file-reader",
                "sql-assistant",
                "devops-helper",
                "docs-assistant",
            ],
            Self::Skillssh => ["git", "terminal", "postgres", "kubernetes", "playwright"],
        }
    }
}

/// The `skills` global setting (legacy defaults: skills on, skills.sh).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(crate) struct SkillsSettings {
    /// Legacy `skillsEnabled`: registered skills are offered and run.
    pub(crate) enabled: bool,
    /// Legacy `skillsProvider`.
    pub(crate) provider: Provider,
    /// The legacy `SERVER_OWNED_TOOL_LOOP_ENABLED` feature flag override;
    /// unset reads the environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) server_tool_loop: Option<bool>,
}

impl Default for SkillsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: Provider::Skillssh,
            server_tool_loop: None,
        }
    }
}

/// The legacy feature flag the `skills` setting carries.
pub(crate) const TOOL_LOOP_FLAG: &str = "SERVER_OWNED_TOOL_LOOP_ENABLED";

/// Legacy `isFeatureFlagEnabled`: `true`, `1` or `yes`.
fn flag_on(value: &str) -> bool {
    matches!(value, "true" | "1" | "yes")
}

impl SkillsSettings {
    /// Legacy `isServerOwnedToolLoopEnabled`: the stored override, else the
    /// environment, else off.
    pub(crate) fn server_tool_loop_enabled(&self) -> bool {
        self.server_tool_loop
            .unwrap_or_else(|| std::env::var(TOOL_LOOP_FLAG).is_ok_and(|value| flag_on(&value)))
    }
}

/// Validate a stored or submitted `skills` setting.
pub(crate) fn validate_setting(value: Value) -> Result<Value, &'static str> {
    let settings: SkillsSettings =
        serde_json::from_value(value).map_err(|_| "invalid skills settings")?;
    serde_json::to_value(settings).map_err(|_| "invalid skills settings")
}

/// The legacy settings rows `legacy_settings` reads.
pub(crate) const LEGACY_KEYS: [&str; 2] = ["skillsEnabled", "skillsProvider"];

/// Legacy `toBoolean(skillsEnabled, true)` and `normalizeSkillsProvider`
/// over the stored settings rows.
pub(crate) fn legacy_settings(
    rows: &Map<String, Value>,
    flags: &[(String, String)],
) -> SkillsSettings {
    SkillsSettings {
        server_tool_loop: flags
            .iter()
            .find(|(key, _)| key == TOOL_LOOP_FLAG)
            .map(|(_, value)| flag_on(value)),
        enabled: rows
            .get("skillsEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        provider: match rows.get("skillsProvider").and_then(Value::as_str) {
            Some("skillsmp") => Provider::Skillsmp,
            _ => Provider::Skillssh,
        },
    }
}

/// The cutover class of one legacy skills settings row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LegacySetting {
    AtDefault,
    Imported,
    Refused(&'static str),
}

const MARKETPLACE_SEARCH_GAP: &str = "the SkillsMP marketplace search is a declared gap";

/// Classify a legacy settings row the skills feature owns; `None` for any
/// other key. A row that normalizes to the legacy default is at default.
pub(crate) fn classify_legacy_setting(key: &str, value: &Value) -> Option<LegacySetting> {
    Some(match key {
        _ if LEGACY_KEYS.contains(&key) => {
            let mut rows = Map::new();
            rows.insert(key.to_owned(), value.clone());
            if legacy_settings(&rows, &[]) == SkillsSettings::default() {
                LegacySetting::AtDefault
            } else {
                LegacySetting::Imported
            }
        }
        // Only the dashboard's marketplace search sends it.
        "skillsmpApiKey" => {
            if value.as_str().is_none_or(str::is_empty) {
                LegacySetting::AtDefault
            } else {
                LegacySetting::Refused(MARKETPLACE_SEARCH_GAP)
            }
        }
        _ => return None,
    })
}

/// Legacy skill modes: `on` is always offered, `auto` when the request
/// matches it, `off` never.
pub(crate) const MODES: [&str; 3] = ["on", "off", "auto"];

/// Legacy `loadFromDatabase` mode: `off` and `auto` as stored, anything
/// else `on`.
pub(crate) fn stored_mode(raw: &str) -> &'static str {
    match raw {
        "off" => "off",
        "auto" => "auto",
        _ => "on",
    }
}

/// Legacy `loadFromDatabase` source: the two marketplaces as stored, any
/// other value `local`, none absent.
pub(crate) fn stored_source(raw: Option<&str>) -> Option<&'static str> {
    match raw? {
        "skillsmp" => Some("skillsmp"),
        "skillssh" => Some("skillssh"),
        "" => None,
        _ => Some("local"),
    }
}

/// Legacy `SkillCreateInputSchema` version (`^\d+\.\d+\.\d+$`).
pub(crate) fn valid_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// JavaScript string length (UTF-16 code units).
pub(crate) fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The base letter of a precomposed Latin letter with diacritics, for the
/// accent stripping of `normalize("NFD")` over Latin-1 and Latin
/// Extended-A.
fn strip_accent(ch: char) -> char {
    match ch {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

/// Legacy `normalizeForSearch`: Turkish-aware lower case (`I` and `İ` both
/// fold to `i`), the Turkish letters folded, accents and combining marks
/// removed, trimmed.
pub(crate) fn normalize_for_search(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            'I' | 'İ' | 'ı' => out.push('i'),
            '\u{0300}'..='\u{036f}' => {}
            _ => {
                for lower in ch.to_lowercase() {
                    if !('\u{0300}'..='\u{036f}').contains(&lower) {
                        out.push(strip_accent(lower));
                    }
                }
            }
        }
    }
    out.trim().to_owned()
}

/// Legacy `matchesSearch`: an empty query matches everything.
pub(crate) fn matches_search(text: &str, query: &str) -> bool {
    let query = normalize_for_search(query);
    query.is_empty() || normalize_for_search(text).contains(&query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_setting_defaults_to_skills_on_with_skills_sh() {
        assert_eq!(
            validate_setting(json!({})).unwrap(),
            json!({"enabled": true, "provider": "skillssh"})
        );
        assert!(validate_setting(json!({"provider": "github"})).is_err());
        assert!(validate_setting(json!({"memory": true})).is_err());
    }

    #[test]
    fn legacy_rows_are_classified() {
        assert_eq!(
            classify_legacy_setting("skillsEnabled", &json!(true)),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("skillsEnabled", &json!("false")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("skillsEnabled", &json!(false)),
            Some(LegacySetting::Imported)
        );
        assert_eq!(
            classify_legacy_setting("skillsProvider", &json!("skillsmp")),
            Some(LegacySetting::Imported)
        );
        assert_eq!(
            classify_legacy_setting("skillsProvider", &json!("other")),
            Some(LegacySetting::AtDefault)
        );
        assert_eq!(
            classify_legacy_setting("skillsmpApiKey", &json!("")),
            Some(LegacySetting::AtDefault)
        );
        assert!(matches!(
            classify_legacy_setting("skillsmpApiKey", &json!("sk-1")),
            Some(LegacySetting::Refused(_))
        ));
        assert_eq!(classify_legacy_setting("memoryEnabled", &json!(true)), None);
    }

    #[test]
    fn search_folds_case_turkish_letters_and_accents() {
        assert!(matches_search("Web Search", "web s"));
        assert!(matches_search("İstanbul Şehir", "istanbul sehir"));
        assert!(matches_search("Crème brûlée", "creme brulee"));
        assert!(matches_search("anything", "  "));
        assert!(!matches_search("git", "terminal"));
    }

    #[test]
    fn versions_modes_and_sources_follow_the_legacy_registry() {
        assert!(valid_version("1.0.0"));
        assert!(valid_version("10.20.30"));
        assert!(!valid_version("1.0"));
        assert!(!valid_version("1.0.0-beta"));
        assert_eq!(stored_mode("auto"), "auto");
        assert_eq!(stored_mode("weird"), "on");
        assert_eq!(stored_source(Some("skillssh")), Some("skillssh"));
        assert_eq!(stored_source(Some("github")), Some("local"));
        assert_eq!(stored_source(None), None);
    }
}
