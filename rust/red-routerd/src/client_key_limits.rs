//! A client key's runtime limits: its active-session cap (legacy
//! `api_keys.max_sessions`, enforced by `src/sse/handlers/chat.ts` with the
//! session registry of `open-sse/services/sessionManager.ts`) and its
//! per-request throttle delay (legacy `throttle_delay_ms`, applied by
//! `enforceApiKeyPolicy` after the rate check).

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// The largest session cap a key may declare.
pub(crate) const MAX_KEY_SESSIONS: u32 = 10_000;
/// Legacy ceiling on a per-request throttle delay (`Math.min(.., 300_000)`).
pub(crate) const MAX_THROTTLE_DELAY_MS: u64 = 300_000;
/// Legacy `SESSION_TTL_MS`: a session idle this long no longer counts.
const SESSION_TTL_MS: u64 = 15 * 60 * 1_000;

/// The longest custom rate window a key may declare (a year).
pub(crate) const MAX_RATE_WINDOW_SECS: u64 = 31_536_000;
/// The most custom rate windows a key may declare.
pub(crate) const MAX_RATE_WINDOWS: usize = 16;
/// The largest request count a custom rate window may allow.
pub(crate) const MAX_RATE_WINDOW_LIMIT: u32 = 10_000_000;
/// The most key groups a key may belong to.
pub(crate) const MAX_KEY_GROUPS: usize = 64;
/// The longest key group id.
const MAX_KEY_GROUP_ID: usize = 128;
/// Legacy `MAX_TAGS`: the most tags a key carries.
const MAX_KEY_TAGS: usize = 20;
/// Legacy `MAX_TAG_LENGTH`, in UTF-16 code units.
const MAX_KEY_TAG_UNITS: usize = 32;
/// The longest creation timestamp a key keeps.
const MAX_CREATED_AT: usize = 64;

/// A legacy custom rate rule (`api_keys.rate_limits`, `{limit, window}`) on
/// a window other than the minute and the day, which are the key's
/// `max_requests_per_minute` and `max_requests_per_day`. Enforced as a
/// sliding window, which never admits more than the legacy fixed window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateWindow {
    pub window_secs: u64,
    pub limit: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyRuntimeLimits {
    /// Active sessions allowed at once; 0 is unlimited.
    #[serde(default)]
    pub max_sessions: u32,
    /// Delay before each admitted request; 0 is none.
    #[serde(default)]
    pub throttle_delay_ms: u64,
    /// Legacy `cache_default_mode: "bypass"`: the key is never served from
    /// nor stored into the response cache.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub response_cache_bypass: bool,
    /// Legacy `compression_enabled = 0`: prompt compression never runs for
    /// the key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compression_disabled: bool,
    /// Custom rate windows beyond the minute and the day.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rate_windows: Vec<RateWindow>,
    /// Legacy `daily_usage_limit_usd` (while `usage_limit_enabled`): spend
    /// in micro-USD allowed per 03:00 UTC day; none is no limit. See
    /// `spend_windows`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_spend_limit_microusd: Option<u64>,
    /// Legacy `weekly_usage_limit_usd`: spend in micro-USD allowed per
    /// weekly quota window; none is no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_spend_limit_microusd: Option<u64>,
    /// Legacy key groups (`key_groups`/`key_group_members`): the ids of
    /// the groups the key belongs to, in resolution order. Guardrail
    /// `by_group` assignments apply in this order, before `by_key`
    /// (legacy `resolveGuardrails`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// Legacy API key tags (the `api_key_tags` key-value namespace),
    /// normalized like `snapshotApiKeyTags`. Labels only; nothing on the
    /// request path reads them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// When the key was created (legacy `api_keys.created_at`, an ISO
    /// timestamp, kept verbatim on import); none for a native key created
    /// before the time was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

impl KeyRuntimeLimits {
    pub(crate) fn decode(raw: &str) -> Result<Self, &'static str> {
        let limits: Self = if raw.is_empty() {
            Self::default()
        } else {
            serde_json::from_str(raw).map_err(|_| "invalid client key runtime limits")?
        };
        limits.validate()?;
        Ok(limits)
    }

    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if self.max_sessions > MAX_KEY_SESSIONS
            || self.throttle_delay_ms > MAX_THROTTLE_DELAY_MS
            || self.rate_windows.len() > MAX_RATE_WINDOWS
            || self.rate_windows.iter().any(|window| {
                !(1..=MAX_RATE_WINDOW_SECS).contains(&window.window_secs)
                    || !(1..=MAX_RATE_WINDOW_LIMIT).contains(&window.limit)
            })
            || [
                self.daily_spend_limit_microusd,
                self.weekly_spend_limit_microusd,
            ]
            .into_iter()
            .flatten()
            .any(|limit| !(1..=crate::spend_windows::MAX_SPEND_LIMIT_MICROUSD).contains(&limit))
            || self.groups.len() > MAX_KEY_GROUPS
            || self.groups.iter().enumerate().any(|(index, group)| {
                !valid_group_id(group) || self.groups[..index].contains(group)
            })
            || normalize_tags(self.tags.iter().map(String::as_str)) != self.tags
            || self.created_at.as_deref().is_some_and(|created| {
                created.is_empty()
                    || created.len() > MAX_CREATED_AT
                    || created.chars().any(char::is_control)
            })
        {
            return Err("invalid client key runtime limits");
        }
        Ok(())
    }

    /// The daily and weekly spend limits.
    pub(crate) fn spend_limits(&self) -> crate::spend_windows::SpendLimits {
        crate::spend_windows::SpendLimits {
            daily_microusd: self.daily_spend_limit_microusd,
            weekly_microusd: self.weekly_spend_limit_microusd,
        }
    }

    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_owned())
    }
}

/// A key group id: 1 to 128 characters, without surrounding whitespace or
/// control characters.
pub(crate) fn valid_group_id(group: &str) -> bool {
    !group.is_empty()
        && group.len() <= MAX_KEY_GROUP_ID
        && group.trim() == group
        && !group.chars().any(char::is_control)
}

/// Legacy `snapshotApiKeyTags`: each tag trimmed and cut to 32 UTF-16
/// units (never splitting a pair), empty and case-insensitively repeated
/// tags dropped, at most 20.
pub(crate) fn normalize_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut normalized: Vec<String> = Vec::new();
    for raw in tags {
        let trimmed = crate::cursor_proto::js_trim(raw);
        let mut used = 0;
        let end = trimmed
            .char_indices()
            .find(|(_, character)| {
                used += character.len_utf16();
                used > MAX_KEY_TAG_UNITS
            })
            .map_or(trimmed.len(), |(index, _)| index);
        let tag = &trimmed[..end];
        if tag.is_empty()
            || normalized
                .iter()
                .any(|seen| seen.to_lowercase() == tag.to_lowercase())
        {
            continue;
        }
        normalized.push(tag.to_owned());
        if normalized.len() >= MAX_KEY_TAGS {
            break;
        }
    }
    normalized
}

/// Legacy `extractExternalSessionId`, else `generateSessionId(body)`: the
/// client's session header (prefixed so it never collides with a
/// fingerprint), or a fingerprint of the model, system prompt, first user
/// message and tool names.
pub(crate) fn session_id(headers: &HeaderMap, body: &Value) -> Option<String> {
    let external = [
        "x-session-id",
        "x_session_id",
        "x-omniroute-session",
        "session-id",
    ]
    .iter()
    .find_map(|name| headers.get(*name))
    .and_then(|value| value.to_str().ok())
    .map(str::trim)
    .filter(|value| !value.is_empty());
    if let Some(value) = external {
        return Some(format!(
            "ext:{}",
            value.chars().take(64).collect::<String>()
        ));
    }
    let body = body.as_object()?;
    let mut parts = Vec::new();
    if let Some(model) = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    {
        parts.push(format!("model:{model}"));
    }
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let messages = body
        .get("messages")
        .or_else(|| body.get("input"))
        .and_then(Value::as_array);
    let system = body
        .get("system")
        .filter(|value| !value.is_null() && value.as_str() != Some(""))
        .map(text)
        .or_else(|| {
            messages?
                .iter()
                .find(|message| {
                    matches!(
                        message.get("role").and_then(Value::as_str),
                        Some("system" | "developer")
                    )
                })
                .and_then(|message| message.get("content"))
                .map(text)
        });
    if let Some(system) = system {
        parts.push(format!("sys:{}", hash_short(&system)));
    }
    let first_user = messages.and_then(|messages| {
        messages
            .iter()
            .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
            .and_then(|message| message.get("content"))
            .map(text)
    });
    if let Some(first_user) = first_user {
        parts.push(format!("user0:{}", hash_short(&first_user)));
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let mut names = tools
            .iter()
            .filter_map(|tool| {
                tool.get("name")
                    .or_else(|| {
                        tool.get("function")
                            .and_then(|function| function.get("name"))
                    })
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
            })
            .collect::<Vec<_>>();
        names.sort_unstable();
        if !names.is_empty() {
            parts.push(format!("tools:{}", hash_short(&names.join(","))));
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(hex::encode(Sha256::digest(parts.join("|").as_bytes()))[..16].to_owned())
}

fn hash_short(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))[..8].to_owned()
}

/// Active sessions per key, each with its last activity. A session counts
/// until it has been idle for the legacy TTL.
#[derive(Default)]
pub(crate) struct KeySessions {
    keys: Mutex<HashMap<String, HashMap<String, u64>>>,
}

impl KeySessions {
    /// Admit `session` for `key` under `max_sessions`, refreshing it. A known
    /// session is always admitted; a new one only while the key is below its
    /// cap (legacy `checkSessionLimit` + `registerKeySession`).
    pub(crate) fn admit(&self, key: &str, session: &str, max_sessions: u32, now_ms: u64) -> bool {
        let Ok(mut keys) = self.keys.lock() else {
            return false;
        };
        let sessions = keys.entry(key.to_owned()).or_default();
        sessions.retain(|_, last| now_ms.saturating_sub(*last) <= SESSION_TTL_MS);
        if let Some(last) = sessions.get_mut(session) {
            *last = now_ms;
            return true;
        }
        if sessions.len() >= max_sessions as usize {
            return false;
        }
        sessions.insert(session.to_owned(), now_ms);
        true
    }
}

/// The process-wide session registry, as the legacy in-memory one.
pub(crate) static KEY_SESSIONS: LazyLock<KeySessions> = LazyLock::new(KeySessions::default);

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use serde_json::json;

    #[test]
    fn runtime_limits_decode_validate_and_round_trip() {
        assert_eq!(
            KeyRuntimeLimits::decode("{}").unwrap(),
            KeyRuntimeLimits::default()
        );
        assert_eq!(
            KeyRuntimeLimits::decode("").unwrap(),
            KeyRuntimeLimits::default()
        );
        let limits = KeyRuntimeLimits {
            max_sessions: 3,
            throttle_delay_ms: 250,
            response_cache_bypass: true,
            compression_disabled: true,
            rate_windows: vec![RateWindow {
                window_secs: 3_600,
                limit: 100,
            }],
            daily_spend_limit_microusd: Some(5_000_000),
            weekly_spend_limit_microusd: Some(20_000_000),
            groups: vec!["team-b".to_owned(), "team-a".to_owned()],
            tags: vec!["prod".to_owned(), "Team".to_owned()],
            created_at: Some("2026-01-02T03:04:05.678Z".to_owned()),
        };
        assert_eq!(KeyRuntimeLimits::decode(&limits.encode()).unwrap(), limits);
        assert!(KeyRuntimeLimits::decode(r#"{"groups":["a","a"]}"#).is_err());
        assert!(KeyRuntimeLimits::decode(r#"{"groups":[""]}"#).is_err());
        assert!(KeyRuntimeLimits::decode(r#"{"groups":[" a"]}"#).is_err());
        assert!(
            KeyRuntimeLimits::decode(r#"{"rate_windows":[{"window_secs":0,"limit":1}]}"#).is_err()
        );
        assert!(KeyRuntimeLimits::decode(r#"{"throttle_delay_ms":300001}"#).is_err());
        assert!(KeyRuntimeLimits::decode(r#"{"daily_spend_limit_microusd":0}"#).is_err());
        assert!(
            KeyRuntimeLimits::decode(r#"{"weekly_spend_limit_microusd":1000000000001}"#).is_err()
        );
        assert_eq!(
            KeyRuntimeLimits::decode(r#"{"weekly_spend_limit_microusd":7}"#)
                .unwrap()
                .spend_limits(),
            crate::spend_windows::SpendLimits {
                daily_microusd: None,
                weekly_microusd: Some(7),
            }
        );
        assert!(KeyRuntimeLimits::decode(r#"{"max_sessions":10001}"#).is_err());
        assert!(KeyRuntimeLimits::decode(r#"{"other":1}"#).is_err());
        assert!(KeyRuntimeLimits::decode(r#"{"tags":["a","A"]}"#).is_err());
        assert!(KeyRuntimeLimits::decode(r#"{"tags":[" a"]}"#).is_err());
        assert!(KeyRuntimeLimits::decode(r#"{"created_at":""}"#).is_err());
    }

    #[test]
    fn tags_normalize_like_the_legacy_snapshot() {
        let long = "x".repeat(40);
        assert_eq!(
            normalize_tags([" a ", "A", "", "  ", "b", long.as_str()]),
            vec!["a".to_owned(), "b".to_owned(), "x".repeat(32)]
        );
        // A pair straddling unit 32 is dropped whole.
        let emoji = format!("{}\u{1F600}", "y".repeat(31));
        assert_eq!(normalize_tags([emoji.as_str()]), vec!["y".repeat(31)]);
        let many: Vec<String> = (0..30).map(|index| format!("t{index}")).collect();
        assert_eq!(normalize_tags(many.iter().map(String::as_str)).len(), 20);
    }

    #[test]
    fn session_ids_prefer_the_client_header_then_a_body_fingerprint() {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", HeaderValue::from_static("  abc  "));
        assert_eq!(session_id(&headers, &json!({})).as_deref(), Some("ext:abc"));

        let body = json!({
            "model":"m",
            "messages":[
                {"role":"system","content":"be brief"},
                {"role":"user","content":"hello"},
                {"role":"assistant","content":"hi"},
                {"role":"user","content":"later"}
            ],
            "tools":[{"function":{"name":"b"}},{"name":"a"}]
        });
        let empty = HeaderMap::new();
        let id = session_id(&empty, &body).unwrap();
        assert_eq!(id.len(), 16);
        // Later turns of the same conversation keep the same session.
        let mut later = body.clone();
        later["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"user","content":"more"}));
        assert_eq!(session_id(&empty, &later).unwrap(), id);
        let mut other = body.clone();
        other["messages"][1]["content"] = json!("different");
        assert_ne!(session_id(&empty, &other).unwrap(), id);
        assert_eq!(session_id(&empty, &json!({})), None);
    }

    #[test]
    fn a_key_admits_new_sessions_only_below_its_cap_until_they_idle_out() {
        let sessions = KeySessions::default();
        assert!(sessions.admit("k", "a", 2, 0));
        assert!(sessions.admit("k", "b", 2, 10));
        assert!(!sessions.admit("k", "c", 2, 20));
        // A known session is always admitted and refreshed.
        assert!(sessions.admit("k", "a", 2, 30));
        // Other keys are independent.
        assert!(sessions.admit("other", "c", 1, 30));
        // "b" idles out; "a" was refreshed at 30.
        assert!(sessions.admit("k", "c", 2, 10 + SESSION_TTL_MS + 1));
        assert!(!sessions.admit("k", "d", 2, 10 + SESSION_TTL_MS + 2));
    }
}
