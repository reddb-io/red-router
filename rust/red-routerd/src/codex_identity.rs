//! Codex client fingerprint convergence (legacy
//! `open-sse/config/codexIdentity.ts`).
//!
//! A Codex OAuth account presents one stable client identity upstream: an
//! installation id, a session id and a thread id per client session, derived
//! from the account's persisted fingerprint seed (legacy
//! `codexFingerprintSeed`), else its workspace, else its connection id, plus a
//! fresh turn id per attempt. The identity rides the request headers
//! (`x-codex-installation-id`, `session-id`, `thread-id`,
//! `x-client-request-id`, `x-codex-window-id`, `x-codex-turn-metadata`) and the
//! body's `client_metadata`. The mode (legacy `codexFingerprintMode`) is
//! `session` by default; `full` reuses the session id as the thread, `device`
//! sends the installation id only, and `off` forwards the client's own
//! identity headers instead. Compaction requests carry no identity.

use axum::http::HeaderMap;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const INSTALLATION_SALT: &str = "omniroute-codex-installation";
const SESSION_SEED_PREFIX: &str = "omniroute:codex-session-id:v1:";
const THREAD_SEED_PREFIX: &str = "omniroute:codex-thread-id:v1:";
const INSTALLATION_SEED_PREFIX_V2: &str = "omniroute:codex-installation:v2:";
const SESSION_SEED_PREFIX_V2: &str = "omniroute:codex-session-id:v2:";
const THREAD_SEED_PREFIX_V2: &str = "omniroute:codex-thread-id:v2:";

/// Legacy `CODEX_IDENTITY_HEADER_NAMES`.
pub(crate) const IDENTITY_HEADERS: [&str; 8] = [
    "session-id",
    "session_id",
    "thread-id",
    "thread_id",
    "x-client-request-id",
    "x-codex-installation-id",
    "x-codex-window-id",
    "x-codex-turn-metadata",
];

/// Legacy `CodexFingerprintMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    Device,
    Session,
    Full,
}

#[cfg(test)]
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Device => "device",
            Self::Session => "session",
            Self::Full => "full",
        }
    }
}

/// Legacy `CodexClientIdentity`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClientIdentity {
    pub(crate) mode: Mode,
    pub(crate) installation_id: String,
    pub(crate) session_id: String,
    pub(crate) thread_id: String,
    pub(crate) turn_id: String,
    pub(crate) window_id: String,
    pub(crate) turn_started_at_unix_ms: u64,
}

fn non_empty<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Legacy `UUID_PATTERN` (versions 1 to 5, the RFC 4122 variant).
fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => (b'1'..=b'5').contains(byte),
            19 => matches!(byte.to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_hexdigit(),
        })
}

fn normalize_uuid(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| is_uuid(value))
}

/// Legacy `deriveStableUUIDv4`: an RFC 4122 v4 layout over SHA-256.
pub(crate) fn derive_stable_uuid_v4(seed: &str) -> String {
    let digest = Sha256::digest(seed.as_bytes());
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid_text(&bytes)
}

fn uuid_text(bytes: &[u8; 16]) -> String {
    format!(
        "{}-{}-{}-{}-{}",
        hex::encode(&bytes[0..4]),
        hex::encode(&bytes[4..6]),
        hex::encode(&bytes[6..8]),
        hex::encode(&bytes[8..10]),
        hex::encode(&bytes[10..16])
    )
}

/// Legacy `uuidFromLegacyInstallationValue` (the historical layout).
fn legacy_installation_uuid(value: &str) -> String {
    let hash = hex::encode(Sha256::digest(value.as_bytes()));
    format!(
        "{}-{}-4{}-a{}-{}",
        &hash[0..8],
        &hash[8..12],
        &hash[13..16],
        &hash[17..20],
        &hash[20..32]
    )
}

/// Legacy `accountSeed`.
fn account_seed<'a>(data: &'a Value, account_key: Option<&'a str>) -> &'a str {
    account_key
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .or_else(|| non_empty(data, "connectionId"))
        .or_else(|| non_empty(data, "workspaceId"))
        .or_else(|| non_empty(data, "accountId"))
        .or_else(|| non_empty(data, "email"))
        .unwrap_or("default")
}

fn seed(data: &Value) -> Option<&str> {
    normalize_uuid(data.get("codexFingerprintSeed"))
}

/// Legacy `getCodexFingerprintMode` for an OAuth account (`session` unless
/// the account names another mode).
pub(crate) fn mode(data: &Value) -> Mode {
    let raw = non_empty(data, "codexFingerprintMode")
        .or_else(|| non_empty(data, "codex_fingerprint_mode"))
        .unwrap_or("")
        .to_ascii_lowercase();
    match raw.as_str() {
        "off" => Mode::Off,
        "device" => Mode::Device,
        "full" => Mode::Full,
        _ => Mode::Session,
    }
}

/// Legacy `getCodexInstallationId`.
pub(crate) fn installation_id(data: &Value, account_key: Option<&str>) -> String {
    if let Some(explicit) = normalize_uuid(data.get("codexInstallationId")) {
        return explicit.to_owned();
    }
    if let Some(seed) = seed(data) {
        return derive_stable_uuid_v4(&format!("{INSTALLATION_SEED_PREFIX_V2}{seed}"));
    }
    if let Some(stable) = non_empty(data, "workspaceId")
        .or_else(|| non_empty(data, "accountId"))
        .or_else(|| non_empty(data, "email"))
    {
        return legacy_installation_uuid(&format!("{INSTALLATION_SALT}:{stable}"));
    }
    derive_stable_uuid_v4(&format!(
        "{INSTALLATION_SALT}:{}",
        account_seed(data, account_key)
    ))
}

/// Legacy `getCodexConvergedSessionId`.
pub(crate) fn converged_session_id(data: &Value, account_key: Option<&str>) -> String {
    match seed(data) {
        Some(seed) => derive_stable_uuid_v4(&format!("{SESSION_SEED_PREFIX_V2}{seed}")),
        None => derive_stable_uuid_v4(&format!(
            "{SESSION_SEED_PREFIX}{}",
            account_seed(data, account_key)
        )),
    }
}

/// Legacy `getCodexConvergedThreadId`: empty without a client session.
pub(crate) fn converged_thread_id(
    client_session: Option<&str>,
    data: &Value,
    account_key: Option<&str>,
) -> String {
    let Some(session) = client_session.filter(|session| !session.trim().is_empty()) else {
        return String::new();
    };
    match seed(data) {
        Some(seed) => derive_stable_uuid_v4(&format!("{THREAD_SEED_PREFIX_V2}{seed}:{session}")),
        None => derive_stable_uuid_v4(&format!(
            "{THREAD_SEED_PREFIX}{}:{session}",
            account_seed(data, account_key)
        )),
    }
}

/// Legacy `getCodexClientSessionId`: the client's `session-id`, else
/// `session_id` header.
pub(crate) fn client_session_id(headers: &HeaderMap) -> Option<String> {
    ["session-id", "session_id"].into_iter().find_map(|name| {
        let value = headers.get(name)?.to_str().ok()?;
        let value = Value::String(value.to_owned());
        crate::codex_request::normalize_session_id(Some(&value)).map(str::to_owned)
    })
}

/// Legacy `createCodexClientIdentity` with the turn id and clock supplied.
pub(crate) fn create(
    client_session: Option<&str>,
    data: &Value,
    account_key: Option<&str>,
    turn_id: String,
    now_ms: u64,
) -> Option<ClientIdentity> {
    let mode = mode(data);
    if mode == Mode::Off {
        return None;
    }
    let installation_id = installation_id(data, account_key);
    if mode == Mode::Device {
        return Some(ClientIdentity {
            mode,
            installation_id,
            session_id: String::new(),
            thread_id: String::new(),
            turn_id: String::new(),
            window_id: String::new(),
            turn_started_at_unix_ms: now_ms,
        });
    }
    let session_id = converged_session_id(data, account_key);
    let thread_id = if mode == Mode::Full {
        session_id.clone()
    } else {
        let thread = converged_thread_id(client_session, data, account_key);
        if thread.is_empty() {
            session_id.clone()
        } else {
            thread
        }
    };
    Some(ClientIdentity {
        mode,
        installation_id,
        window_id: format!("{thread_id}:0"),
        session_id,
        thread_id,
        turn_id,
        turn_started_at_unix_ms: now_ms,
    })
}

fn random_uuid_v4() -> Option<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Some(uuid_text(&bytes))
}

/// Legacy `resolveCodexFingerprintIdentity` for one upstream attempt: none
/// for compaction or the `off` mode, else a fresh turn.
pub(crate) fn for_attempt(
    client_headers: &HeaderMap,
    data: &Value,
    account_key: Option<&str>,
    compact: bool,
) -> Option<ClientIdentity> {
    if compact || mode(data) == Mode::Off {
        return None;
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    create(
        client_session_id(client_headers).as_deref(),
        data,
        account_key,
        random_uuid_v4()?,
        now_ms,
    )
}

/// Legacy `resolveCodexOriginalIdentityHeaders`: the client's own identity
/// headers, forwarded only in the `off` mode (never for compaction).
pub(crate) fn original_headers(
    client_headers: &HeaderMap,
    data: &Value,
    compact: bool,
) -> Vec<(&'static str, String)> {
    if compact || mode(data) != Mode::Off {
        return Vec::new();
    }
    IDENTITY_HEADERS
        .into_iter()
        .filter_map(|name| {
            let value = client_headers.get(name)?.to_str().ok()?.trim();
            (!value.is_empty()).then(|| (name, value.to_owned()))
        })
        .collect()
}

/// A JSON object serialized in insertion order (legacy `JSON.stringify` of an
/// object literal).
fn ordered_json(pairs: &[(String, Value)]) -> String {
    let fields = pairs
        .iter()
        .map(|(key, value)| format!("{}:{value}", Value::String(key.clone())))
        .collect::<Vec<_>>();
    format!("{{{}}}", fields.join(","))
}

fn set_ordered(pairs: &mut Vec<(String, Value)>, key: &str, value: Value) {
    match pairs.iter_mut().find(|(existing, _)| existing == key) {
        Some((_, slot)) => *slot = value,
        None => pairs.push((key.to_owned(), value)),
    }
}

/// Legacy `mergeTurnMetadata`.
fn merge_turn_metadata(
    raw: Option<&Value>,
    identity: &ClientIdentity,
    include_session_fields: bool,
) -> String {
    let existing = raw
        .and_then(Value::as_str)
        .filter(|raw| !raw.trim().is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|parsed| match parsed {
            Value::Object(object) => Some(object),
            _ => None,
        });
    let had_existing = existing.is_some();
    let mut pairs = existing
        .map(|object| object.into_iter().collect::<Vec<_>>())
        .unwrap_or_default();
    if !had_existing && include_session_fields {
        set_ordered(&mut pairs, "thread_source", Value::from("user"));
        set_ordered(&mut pairs, "sandbox", Value::from("none"));
    }
    set_ordered(
        &mut pairs,
        "installation_id",
        Value::from(identity.installation_id.as_str()),
    );
    if include_session_fields {
        set_ordered(
            &mut pairs,
            "session_id",
            Value::from(identity.session_id.as_str()),
        );
        set_ordered(
            &mut pairs,
            "thread_id",
            Value::from(thread_or_session(identity)),
        );
        set_ordered(
            &mut pairs,
            "turn_id",
            Value::from(identity.turn_id.as_str()),
        );
        set_ordered(
            &mut pairs,
            "window_id",
            Value::from(identity.window_id.as_str()),
        );
        set_ordered(
            &mut pairs,
            "turn_started_at_unix_ms",
            Value::from(identity.turn_started_at_unix_ms),
        );
    }
    ordered_json(&pairs)
}

fn thread_or_session(identity: &ClientIdentity) -> &str {
    if identity.thread_id.is_empty() {
        &identity.session_id
    } else {
        &identity.thread_id
    }
}

/// An ordered header list with the legacy record's assignment semantics.
fn set_header(headers: &mut Vec<(&'static str, String)>, name: &'static str, value: String) {
    match headers.iter_mut().find(|(existing, _)| *existing == name) {
        Some((_, slot)) => *slot = value,
        None => headers.push((name, value)),
    }
}

/// Legacy `applyCodexClientIdentityHeaders` over the identity headers built
/// so far (the forwarded originals, in the `off` mode only).
pub(crate) fn apply_headers(headers: &mut Vec<(&'static str, String)>, identity: &ClientIdentity) {
    set_header(
        headers,
        "x-codex-installation-id",
        identity.installation_id.clone(),
    );
    let existing_metadata = headers
        .iter()
        .find(|(name, _)| *name == "x-codex-turn-metadata")
        .map(|(_, value)| Value::String(value.clone()));
    if identity.mode == Mode::Device {
        if existing_metadata.is_some() {
            let merged = merge_turn_metadata(existing_metadata.as_ref(), identity, false);
            set_header(headers, "x-codex-turn-metadata", merged);
        }
        return;
    }
    let thread = thread_or_session(identity).to_owned();
    set_header(headers, "session-id", identity.session_id.clone());
    set_header(headers, "session_id", identity.session_id.clone());
    set_header(headers, "thread-id", thread.clone());
    set_header(headers, "x-client-request-id", thread);
    set_header(headers, "x-codex-window-id", identity.window_id.clone());
    let merged = merge_turn_metadata(existing_metadata.as_ref(), identity, true);
    set_header(headers, "x-codex-turn-metadata", merged);
}

/// Legacy `applyCodexClientMetadata`: the identity in the body's
/// `client_metadata` (not for compaction, which drops the field).
pub(crate) fn apply_client_metadata(body: &mut Map<String, Value>, identity: &ClientIdentity) {
    let mut metadata = match body.get("client_metadata") {
        Some(Value::Object(existing)) => existing.clone(),
        _ => Map::new(),
    };
    metadata.insert(
        "x-codex-installation-id".to_owned(),
        Value::from(identity.installation_id.as_str()),
    );
    if identity.mode != Mode::Device {
        metadata.insert(
            "session_id".to_owned(),
            Value::from(identity.session_id.as_str()),
        );
        metadata.insert(
            "thread_id".to_owned(),
            Value::from(thread_or_session(identity)),
        );
        metadata.insert("turn_id".to_owned(), Value::from(identity.turn_id.as_str()));
        metadata.insert(
            "x-codex-window-id".to_owned(),
            Value::from(identity.window_id.as_str()),
        );
    }
    if metadata.contains_key("x-codex-turn-metadata") {
        let merged = merge_turn_metadata(
            metadata.get("x-codex-turn-metadata"),
            identity,
            identity.mode != Mode::Device,
        );
        metadata.insert("x-codex-turn-metadata".to_owned(), Value::String(merged));
    }
    body.insert("client_metadata".to_owned(), Value::Object(metadata));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use serde_json::json;

    fn header_map(value: &Value) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in value.as_object().unwrap() {
            headers.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
            );
        }
        headers
    }

    fn identity_value(identity: &ClientIdentity) -> Value {
        json!({
            "mode": identity.mode.name(),
            "installationId": identity.installation_id,
            "sessionId": identity.session_id,
            "threadId": identity.thread_id,
            "turnId": identity.turn_id,
            "windowId": identity.window_id,
            "turnStartedAtUnixMs": identity.turn_started_at_unix_ms,
        })
    }

    fn fixed(mode: Mode) -> ClientIdentity {
        let thread = if mode == Mode::Full {
            "22222222-2222-4222-8222-222222222222"
        } else {
            "33333333-3333-4333-8333-333333333333"
        };
        ClientIdentity {
            mode,
            installation_id: "11111111-1111-4111-8111-111111111111".to_owned(),
            session_id: "22222222-2222-4222-8222-222222222222".to_owned(),
            thread_id: thread.to_owned(),
            turn_id: "44444444-4444-4444-8444-444444444444".to_owned(),
            window_id: "33333333-3333-4333-8333-333333333333:0".to_owned(),
            turn_started_at_unix_ms: 1_700_000_000_000,
        }
    }

    fn parse_mode(name: &str) -> Mode {
        match name {
            "device" => Mode::Device,
            "full" => Mode::Full,
            "off" => Mode::Off,
            _ => Mode::Session,
        }
    }

    /// A metadata string compared by value (key order aside).
    fn normalized(value: &Value) -> Value {
        match value {
            Value::Object(object) => Value::Object(
                object
                    .iter()
                    .map(|(key, value)| {
                        let value = match (key.as_str(), value) {
                            ("x-codex-turn-metadata", Value::String(text)) => {
                                serde_json::from_str(text).unwrap_or_else(|_| value.clone())
                            }
                            _ => normalized(value),
                        };
                        (key.clone(), value)
                    })
                    .collect(),
            ),
            _ => value.clone(),
        }
    }

    /// Outputs of the legacy identity helpers for the same inputs
    /// (`codex_identity_oracle.json`, evaluated with Node from the legacy
    /// sources; random turn ids and clocks masked).
    #[test]
    fn identities_match_the_legacy_codex_identity() {
        let oracle: Value =
            serde_json::from_str(include_str!("codex_identity_oracle.json")).unwrap();
        for case in oracle["uuids"].as_array().unwrap() {
            assert_eq!(
                derive_stable_uuid_v4(case[0].as_str().unwrap()),
                case[1].as_str().unwrap()
            );
        }
        for case in oracle["derivations"].as_array().unwrap() {
            let data = &case["data"];
            let key = case["accountKey"].as_str();
            let session = case["session"].as_str();
            assert_eq!(mode(data).name(), case["mode"], "{case}");
            assert_eq!(installation_id(data, key), case["installationId"], "{case}");
            assert_eq!(converged_session_id(data, key), case["sessionId"], "{case}");
            assert_eq!(
                converged_thread_id(session, data, key),
                case["threadId"],
                "{case}"
            );
            let created = create(session, data, key, "<uuid>".to_owned(), 0);
            let expected = &case["identity"];
            match created {
                None => assert!(expected.is_null(), "{case}"),
                Some(identity) => {
                    let mut value = identity_value(&identity);
                    if identity.mode == Mode::Device {
                        value["turnId"] = json!("");
                    }
                    assert_eq!(&value, expected, "{case}");
                }
            }
        }
        for case in oracle["headerCases"].as_array().unwrap() {
            let mut headers = case["initial"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, value)| {
                    let name = IDENTITY_HEADERS
                        .into_iter()
                        .find(|known| known == name)
                        .unwrap();
                    (name, value.as_str().unwrap().to_owned())
                })
                .collect::<Vec<_>>();
            apply_headers(
                &mut headers,
                &fixed(parse_mode(case["mode"].as_str().unwrap())),
            );
            let actual = Value::Object(
                headers
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), Value::String(value)))
                    .collect(),
            );
            assert_eq!(normalized(&actual), normalized(&case["headers"]), "{case}");
        }
        for case in oracle["metadataCases"].as_array().unwrap() {
            let mut body = case["body"].as_object().unwrap().clone();
            apply_client_metadata(
                &mut body,
                &fixed(parse_mode(case["mode"].as_str().unwrap())),
            );
            assert_eq!(
                normalized(&Value::Object(body)),
                normalized(&case["result"]),
                "{case}"
            );
        }
        for case in oracle["originalCases"].as_array().unwrap() {
            let credentials = &case[0];
            let oauth = credentials.get("accessToken").is_some();
            let compact = credentials
                .get("requestEndpointPath")
                .and_then(Value::as_str)
                .is_some_and(|path| path.ends_with("/responses/compact"));
            let forwarded = if oauth {
                original_headers(
                    &header_map(&case[1]),
                    &credentials["providerSpecificData"],
                    compact,
                )
            } else {
                // A native Codex account is always OAuth.
                Vec::new()
            };
            let actual = if forwarded.is_empty() {
                Value::Null
            } else {
                Value::Object(
                    forwarded
                        .into_iter()
                        .map(|(name, value)| (name.to_owned(), Value::String(value)))
                        .collect(),
                )
            };
            assert_eq!(actual, case[2], "{case}");
        }
        for case in oracle["clientSessions"].as_array().unwrap() {
            assert_eq!(
                client_session_id(&header_map(&case[0])).map(Value::String),
                Some(case[1].clone()).filter(|value| !value.is_null()),
                "{case}"
            );
        }
    }

    #[test]
    fn fresh_turn_metadata_keeps_the_legacy_field_order() {
        let mut headers = Vec::new();
        apply_headers(&mut headers, &fixed(Mode::Session));
        let metadata = headers
            .iter()
            .find(|(name, _)| *name == "x-codex-turn-metadata")
            .unwrap();
        assert_eq!(
            metadata.1,
            "{\"thread_source\":\"user\",\"sandbox\":\"none\",\
             \"installation_id\":\"11111111-1111-4111-8111-111111111111\",\
             \"session_id\":\"22222222-2222-4222-8222-222222222222\",\
             \"thread_id\":\"33333333-3333-4333-8333-333333333333\",\
             \"turn_id\":\"44444444-4444-4444-8444-444444444444\",\
             \"window_id\":\"33333333-3333-4333-8333-333333333333:0\",\
             \"turn_started_at_unix_ms\":1700000000000}"
        );
        let identity = for_attempt(&HeaderMap::new(), &json!({}), Some("conn"), false).unwrap();
        assert!(is_uuid(&identity.turn_id), "{}", identity.turn_id);
        assert_eq!(identity.thread_id, identity.session_id);
        assert!(for_attempt(&HeaderMap::new(), &json!({}), Some("conn"), true).is_none());
        assert!(for_attempt(
            &HeaderMap::new(),
            &json!({"codexFingerprintMode": "off"}),
            None,
            false
        )
        .is_none());
    }
}
