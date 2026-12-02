//! Muse Spark through the Meta AI web session (legacy
//! `open-sse/executors/muse-spark-web.ts`, provider `muse-spark-web`, alias
//! `ms-web`).
//!
//! An account is a meta.ai browser session: its cookie (`ecto_1_sess`, a
//! whole cookie line, or a cookie-editor JSON array) and the `ecto1:` token
//! the web client sends as the WebSocket `Authorization`. A turn is three
//! upstream calls, as in the legacy executor: a GraphQL warmup that opens the
//! conversation, a GraphQL mode switch that sets its reasoning level, and the
//! prompt over the `gateway.meta.ai` WebSocket, whose binary frame is the
//! captured protobuf template with the conversation, message ids, timestamps
//! and prompt patched in (the legacy 32-bit varint decoding of the untouched
//! template fields is kept, so the frame is the legacy frame byte for byte).
//! The answer events (`full` snapshots and `patch` deltas) are folded into the
//! assistant text, which is answered as OpenAI chunks or one
//! `chat.completion` with the legacy estimated usage.
//!
//! The legacy continuation cache is kept: the conversation created for a
//! history is remembered for 30 minutes under the SHA-256 of the provider
//! account, the model and the history through the assistant answer, so the
//! next turn of that chat continues the same meta.ai conversation with only
//! its new user message.
//!
//! The stored credential is the legacy cookie value, with the `ecto1:` token
//! either inside it (the legacy fallback) or, for an account whose legacy
//! connection kept the token or extra cookies apart, as
//! `{"cookie":…,"authorization":…,"extraCookies":[…]}`; the normalized,
//! deduplicated cookies rotate round robin per account (legacy
//! `getRotatingApiKey`).
//!
//! Declared tools follow the legacy `webTools.ts` prompt protocol
//! (`web_tools.rs`): the contract and reminder ride in the folded prompt, and
//! a non-streamed answer's `<tool>` blocks become `tool_calls` (a streamed
//! answer passes as text, as in the legacy). The GraphQL and WebSocket calls
//! use the attempt's client, so an account assigned a registry proxy reaches
//! meta.ai through it.

use base64::Engine;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Legacy `META_AI_GRAPHQL_API`, the adopted account's upstream.
pub const GRAPHQL_URL: &str = "https://www.meta.ai/api/graphql";
const DEFAULT_COOKIE: &str = "ecto_1_sess";
const WARMUP_DOC_ID: &str = "e7f802582dbfed8e181b012e010993eb";
const MODE_SWITCH_DOC_ID: &str = "c32bbe999c48e64e855dc63177d5153f";
const WS_HOST: &str = "gateway.meta.ai";
const WS_PATH: &str = "/ws/clippy";
const INTRO_FRAME_TYPE: u8 = 0x0f;
const PROMPT_FRAME_TYPE: u8 = 0x0d;
const PROMPT_FRAME_FLAG: u8 = 0x80;
const ROOT_BRANCH_PATH: &str = "0";
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36";
const BASE62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const CACHE_MAX: usize = 5000;
const CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const WS_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_GRAPHQL_BODY: usize = 1024 * 1024;
const MAX_ANSWER_BYTES: usize = 16 * 1024 * 1024;

/// Legacy `META_WS_HOME_TEMPLATE_B64` (a new conversation).
const HOME_TEMPLATE: &str = "CrYGCsQDCiBLQURBQlJBX19IT01FX19VTklGSUVEX0lOUFVUX0JBUhIQMTUyMjc2Mzg1NTQ3MjU0MyInNWE1Yi04ZDRlLWYwNTQtOTllZi1iMmRlLWRiMDItMGQwNS01MmM3KigqJgokOGYxMjliMjUtYzNlMC00NzNiLWFlNzktNWViM2YyNGU1NjRjMAU6C0hVTUFOX0FHRU5UQiIKDzg2NzA1MTMxNDc2NzY5NhIPODY3MDUxMzE0NzY3Njk2UgVFQ1RPMVoRQWJyYSBXZWIgTWFpbiBLZXliCRoDCOgHIgIIAWoITWFjIE9TIFhyCnVzZXJfaW5wdXR6dU1vemlsbGEvNS4wIChNYWNpbnRvc2g7IEludGVsIE1hYyBPUyBYIDEwXzE1XzcpIEFwcGxlV2ViS2l0LzUzNy4zNiAoS0hUTUwsIGxpa2UgR2Vja28pIENocm9tZS8xNDYuMC4wLjAgU2FmYXJpLzUzNy4zNoIBC2Rlc2t0b3Bfd2VimgFHCkBlMmI4OGY5ODQ2Mzc5Y2JjMjY5NjBmYTNhZTFkMjIyMDFkZmIxOWRmNzg5MGFlNmEzYWM4YTI4ODcwYmFjNjgyFQAAAEASFAi4w6XTk4/yARC4w6XTk4/yARgCGgIgASIAKg4Ix6D+ldkzGJ6g/pXZMzIkZWU3YTM1ZWItZGY4Yy00NzkzLWExYzAtMTBhZTQxNGY1ZTZlOgBKBxIFZW4tVVNScgokNTYwN2Y0YzAtYjljZi00ZjZlLWJlYTYtZTc2N2E1OGJhMjhlGiRlMDliN2FhMC1jYzYwLTQyYTktYjk2OS00YzY1YjViZGZlNGIiJDhmMTI5YjI1LWMzZTAtNDczYi1hZTc5LTVlYjNmMjRlNTY0Y3oRIg9BbWVyaWNhL0NoaWNhZ2+CAQOwAQGSAQwKBnN0b2NrcxICCAGSAQ0KB3dlYXRoZXISAggBkgEkCh5tZXRhX2tub3dsZWRnZV9zZWFyY2hfY2Fyb3VzZWwSAggBkgEiChxtZXRhX2NhdGFsb2dfc2VhcmNoX2Nhcm91c2VsEgIIAZIBEwoNbWVkaWFfZ2FsbGVyeRICCAGiAQEDEpIBCmEKJGFiOWRkNzg5LWRlOGQtNDc5MS05ODE1LWI5YjBmMTU1MDdiNBI3CiQ4ZjEyOWIyNS1jM2UwLTQ3M2ItYWU3OS01ZWIzZjI0ZTU2NGMQyKD+ldkzGKbcxozB/KuyZygBEihIZWxsbyB0aGlzIGlzIGFub3RoZXIgdGVzdCBvZiB5b3VyIHBvd2VyIgMKATA=";
/// Legacy `META_WS_CHAT_TEMPLATE_B64` (a continued conversation).
const CHAT_TEMPLATE: &str = "CrIGCsADCiBLQURBQlJBX19DSEFUX19VTklGSUVEX0lOUFVUX0JBUhIQMTUyMjc2Mzg1NTQ3MjU0MyInNWE1Yi04ZDRlLWYwNTQtOTllZi1iMmRlLWRiMDItMGQwNS01MmM3KigqJgokYjA4Mzg1YTYtNWE1My00ZjE0LTk2NmUtMzQ3ZjI4MDg4NDU0MAU6C0hVTUFOX0FHRU5UQiIKDzg2NzA1MTMxNDc2NzY5NhIPODY3MDUxMzE0NzY3Njk2UgVFQ1RPMVoRQWJyYSBXZWIgTWFpbiBLZXliBRoDCOgHaghNYWMgT1MgWHIKdXNlcl9pbnB1dHp1TW96aWxsYS81LjAgKE1hY2ludG9zaDsgSW50ZWwgTWFjIE9TIFggMTBfMTVfNykgQXBwbGVXZWJLaXQvNTM3LjM2IChLSFRNTCwgbGlrZSBHZWNrbykgQ2hyb21lLzE0Ni4wLjAuMCBTYWZhcmkvNTM3LjM2ggELZGVza3RvcF93ZWKaAUcKQGUyYjg4Zjk4NDYzNzljYmMyNjk2MGZhM2FlMWQyMjIwMWRmYjE5ZGY3ODkwYWU2YTNhYzhhMjg4NzBiYWM2ODIVAAAAQBIUCLjDpdOTj/IBELjDpdOTj/IBGAIaAiABIgAqDgikgvuW2TMYoYL7ltkzMiRjNmI1ZDI2MS02NjI0LTQ5YWYtOTBjNy0wOWI0NWMwYTZiZWY6AEoHEgVlbi1VU1JyCiQxZDNjZGQzYy1jYTFhLTRlMDItODk1My1kZTBiYTM0NzI5ODkaJDcxODNhMzM0LTFiNWEtNGQyNi1iMjcxLWJjY2Y1NDY2NmJiZiIkYjA4Mzg1YTYtNWE1My00ZjE0LTk2NmUtMzQ3ZjI4MDg4NDU0ehEiD0FtZXJpY2EvQ2hpY2Fnb4IBA7ABAZIBDAoGc3RvY2tzEgIIAZIBDQoHd2VhdGhlchICCAGSASQKHm1ldGFfa25vd2xlZGdlX3NlYXJjaF9jYXJvdXNlbBICCAGSASIKHG1ldGFfY2F0YWxvZ19zZWFyY2hfY2Fyb3VzZWwSAggBkgETCg1tZWRpYV9nYWxsZXJ5EgIIAaIBAQMSlgEKfAokMTc4MDVmYjEtOTY3Zi00YmYyLTlmMjctOWRhYmRhMzYyMTJkEjcKJGIwODM4NWE2LTVhNTMtNGYxNC05NjZlLTM0N2YyODA4ODQ1NBCkgvuW2TMYxN23xoT2rbJnIhtlLjAwcHlKMUtxa3BHTmg5Sk9oWElNdnJRWlYSEWZvbGxvdyB1cCBwcm9iZSAyIgMKATI=";

/// Legacy `MODEL_MAP`: the conversation mode of a model (unknown models use
/// `muse-spark`).
fn model_mode(model: &str) -> &'static str {
    match model {
        "muse-spark-thinking" | "muse-spark-contemplating" => "think_hard",
        _ => "think_fast",
    }
}

// ─── History ────────────────────────────────────────────────────────────────

/// Legacy `ParsedHistory`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct History {
    /// The whole history folded into one prompt (a new conversation).
    folded: String,
    /// The last user message alone (a continued conversation).
    latest_user: String,
    last_assistant: Option<usize>,
    /// Role and text of every non-empty message.
    normalized: Vec<(String, String)>,
}

/// Legacy `extractMessageText`.
fn message_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.trim().to_owned(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                let kind = part.get("type").and_then(Value::as_str)?;
                if !matches!(kind, "text" | "input_text") {
                    return None;
                }
                part.get("text").and_then(Value::as_str)
            })
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned(),
        _ => String::new(),
    }
}

/// JavaScript `String(message.role || "user")`.
fn message_role(role: Option<&Value>) -> String {
    let role = match role {
        None | Some(Value::Null) | Some(Value::Bool(false)) => "user".to_owned(),
        Some(Value::String(role)) if role.is_empty() => "user".to_owned(),
        Some(Value::String(role)) => role.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(true)) => "true".to_owned(),
        Some(Value::Array(_)) => String::new(),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    };
    if role == "developer" {
        "system".to_owned()
    } else {
        role
    }
}

/// Legacy `parseOpenAIMessages`.
fn parse_history(messages: &[Value]) -> History {
    let normalized = messages
        .iter()
        .filter_map(|message| {
            let content = message_text(message.get("content").unwrap_or(&Value::Null));
            (!content.is_empty()).then(|| (message_role(message.get("role")), content))
        })
        .collect::<Vec<_>>();
    let last_user = normalized.iter().rposition(|(role, _)| role == "user");
    let last_assistant = normalized.iter().rposition(|(role, _)| role == "assistant");
    let folded = normalized
        .iter()
        .enumerate()
        .map(|(index, (role, content))| {
            if Some(index) == last_user {
                content.clone()
            } else {
                format!("{role}: {content}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_owned();
    let latest_user = last_user.map_or_else(String::new, |index| normalized[index].1.clone());
    History {
        folded,
        latest_user,
        last_assistant,
        normalized,
    }
}

// ─── Credentials ────────────────────────────────────────────────────────────

/// Legacy `stripCookieInputPrefix`.
fn strip_cookie_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    let without_bearer = match trimmed.get(..6) {
        Some(prefix)
            if prefix.eq_ignore_ascii_case("bearer")
                && trimmed[6..].starts_with(|c: char| c.is_whitespace()) =>
        {
            trimmed[6..].trim_start()
        }
        _ => trimmed,
    };
    match without_bearer.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("cookie:") => without_bearer[7..].trim(),
        _ => without_bearer.trim(),
    }
}

/// Legacy `normalizeSessionCookieHeader(apiKey, "ecto_1_sess")`: a cookie
/// JSON array becomes `name=value` pairs, a line with `=` passes, a bare value
/// is the session cookie. An invalid cookie JSON entry is an error.
fn cookie_header(raw: &str) -> Result<String, String> {
    let stripped = strip_cookie_prefix(raw);
    if stripped.is_empty() {
        return Ok(String::new());
    }
    if stripped.starts_with('[') {
        if let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(stripped) {
            let mut parts = Vec::with_capacity(entries.len());
            for (index, entry) in entries.iter().enumerate() {
                let Some(record) = entry.as_object() else {
                    return Err(format!(
                        "Invalid cookie JSON at index {index}: expected an object"
                    ));
                };
                let Some(name) = record
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                else {
                    return Err(format!(
                        "Invalid cookie JSON at index {index}: missing required field 'name'"
                    ));
                };
                let Some(value) = record.get("value").and_then(Value::as_str) else {
                    return Err(format!(
                        "Invalid cookie JSON at index {index}: missing required field 'value'"
                    ));
                };
                parts.push(format!("{name}={value}"));
            }
            return Ok(parts.join("; "));
        }
    }
    if stripped.contains('=') {
        Ok(stripped.to_owned())
    } else {
        Ok(format!("{DEFAULT_COOKIE}={stripped}"))
    }
}

/// The account's cookie value and its WebSocket `ecto1:` token.
#[derive(Debug, PartialEq)]
struct Credentials {
    cookie: String,
    authorization: String,
    /// Legacy `extraApiKeys`: more cookies of the account, rotated.
    extra: Vec<String>,
}

/// The legacy `/ecto1:[^\s;]+/i` token inside a pasted cookie value.
fn embedded_token(raw: &str) -> String {
    static TOKEN: OnceLock<Option<regex::Regex>> = OnceLock::new();
    TOKEN
        .get_or_init(|| regex::Regex::new(r"(?i)ecto1:[^\s;]+").ok())
        .as_ref()
        .and_then(|pattern| pattern.find(raw))
        .map_or_else(String::new, |found| found.as_str().trim().to_owned())
}

/// The stored credential: the legacy cookie value, or the adopted
/// `{"cookie","authorization"}` pair when the token was kept apart.
fn credentials(stored: &str) -> Credentials {
    if let Ok(Value::Object(pair)) = serde_json::from_str::<Value>(stored) {
        if let Some(cookie) = pair.get("cookie").and_then(Value::as_str) {
            let authorization = pair
                .get("authorization")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .map_or_else(|| embedded_token(cookie), str::to_owned);
            let extra = pair
                .get("extraCookies")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .collect();
            return Credentials {
                cookie: cookie.to_owned(),
                authorization,
                extra,
            };
        }
    }
    Credentials {
        cookie: stored.to_owned(),
        authorization: embedded_token(stored),
        extra: Vec::new(),
    }
}

/// Legacy `selectMetaAiCookieHeader`: the account's normalized,
/// deduplicated cookies, rotated round robin per account (legacy
/// `getRotatingApiKey`).
fn select_cookie(account: &Credentials, provider_id: &str) -> Result<String, String> {
    let mut pool: Vec<String> = Vec::new();
    for raw in std::iter::once(&account.cookie).chain(&account.extra) {
        let header = cookie_header(raw)?;
        if !header.is_empty() && !pool.contains(&header) {
            pool.push(header);
        }
    }
    if pool.len() <= 1 || provider_id.is_empty() {
        return Ok(pool.into_iter().next().unwrap_or_default());
    }
    static ROTATION: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    let index = ROTATION
        .get_or_init(Mutex::default)
        .lock()
        .map(|mut rotation| {
            let next = rotation.entry(provider_id.to_owned()).or_insert(0);
            let current = *next;
            *next = next.wrapping_add(1);
            current
        })
        .unwrap_or(0);
    let length = pool.len();
    Ok(pool.swap_remove(index % length))
}

/// The credential the adoption stores for a legacy connection: its cookie
/// value, with the `authorization` and extra cookies its provider data kept
/// apart.
pub fn adopted_credential(cookie: &str, authorization: Option<&str>, extra: &[String]) -> String {
    let token = authorization
        .map(str::trim)
        .filter(|token| !token.is_empty());
    let extra = extra
        .iter()
        .filter(|value| !value.trim().is_empty())
        .collect::<Vec<_>>();
    if token.is_none() && extra.is_empty() {
        return cookie.to_owned();
    }
    let mut pair = json!({"cookie": cookie});
    if let Some(token) = token {
        pair["authorization"] = json!(token);
    }
    if !extra.is_empty() {
        pair["extraCookies"] = json!(extra);
    }
    pair.to_string()
}

// ─── Identifiers ────────────────────────────────────────────────────────────

/// Legacy `encodeBase62`.
fn encode_base62(mut value: u128, pad: usize) -> String {
    let mut digits = Vec::new();
    while value > 0 {
        digits.push(BASE62[(value % 62) as usize]);
        value /= 62;
    }
    while digits.len() < pad {
        digits.push(b'0');
    }
    digits.reverse();
    String::from_utf8(digits).unwrap_or_default()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn random_bytes<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes)
}

fn uuid_v4() -> Option<String> {
    let mut value = random_bytes::<16>()?;
    value[6] = (value[6] & 0x0f) | 0x40;
    value[8] = (value[8] & 0x3f) | 0x80;
    let value = hex::encode(value);
    Some(format!(
        "{}-{}-{}-{}-{}",
        &value[0..8],
        &value[8..12],
        &value[12..16],
        &value[16..20],
        &value[20..32]
    ))
}

/// Legacy `generateMetaConversationId`: `c.` and the base62 of a 44-bit
/// millisecond clock over 64 random bits.
fn conversation_id() -> Option<String> {
    let timestamp = u128::from(now_ms()) & ((1_u128 << 44) - 1);
    let random = u128::from(u64::from_be_bytes(random_bytes::<8>()?));
    Some(format!(
        "c.{}",
        encode_base62((timestamp << 64) | random, 19)
    ))
}

// ─── Protobuf template ──────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum FieldValue {
    Number(u64),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone)]
struct Field {
    number: u32,
    wire: u8,
    value: FieldValue,
}

fn encode_varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Legacy `decodeVarint`, with its JavaScript 32-bit shift semantics: a value
/// past 32 bits wraps exactly as the legacy parser reads it.
fn decode_varint(data: &[u8], mut offset: usize) -> Option<(u32, usize)> {
    let mut shift = 0_u32;
    let mut value = 0_u32;
    loop {
        let byte = *data.get(offset)?;
        offset += 1;
        value |= u32::from(byte & 0x7f).wrapping_shl(shift % 32);
        if byte & 0x80 == 0 {
            return Some((value, offset));
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// Legacy `parseProtoFields`.
fn parse_fields(data: &[u8]) -> Option<Vec<Field>> {
    let mut fields = Vec::new();
    let mut offset = 0;
    while offset < data.len() {
        let (tag, next) = decode_varint(data, offset)?;
        offset = next;
        let number = tag >> 3;
        let wire = (tag & 0x07) as u8;
        let value = match wire {
            0 => {
                let (value, next) = decode_varint(data, offset)?;
                offset = next;
                FieldValue::Number(u64::from(value))
            }
            1 => {
                let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
                offset += 8;
                FieldValue::Number(u64::from_le_bytes(bytes))
            }
            2 => {
                let (length, next) = decode_varint(data, offset)?;
                offset = next;
                let end = offset.checked_add(length as usize)?.min(data.len());
                let bytes = data.get(offset..end)?.to_vec();
                offset += length as usize;
                FieldValue::Bytes(bytes)
            }
            5 => {
                let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
                offset += 4;
                FieldValue::Number(u64::from(u32::from_le_bytes(bytes)))
            }
            _ => return None,
        };
        fields.push(Field {
            number,
            wire,
            value,
        });
    }
    Some(fields)
}

/// Legacy `serializeProtoFields`.
fn serialize_fields(fields: &[Field]) -> Vec<u8> {
    let mut out = Vec::new();
    for field in fields {
        encode_varint(
            u64::from((field.number << 3) | u32::from(field.wire)),
            &mut out,
        );
        match (field.wire, &field.value) {
            (0, FieldValue::Number(value)) => encode_varint(*value, &mut out),
            (1, FieldValue::Number(value)) => out.extend_from_slice(&value.to_le_bytes()),
            (5, FieldValue::Number(value)) => out.extend_from_slice(&(*value as u32).to_le_bytes()),
            (2, value) => {
                let raw = match value {
                    FieldValue::Bytes(bytes) => bytes.clone(),
                    FieldValue::Number(number) => number.to_string().into_bytes(),
                };
                encode_varint(raw.len() as u64, &mut out);
                out.extend_from_slice(&raw);
            }
            // A varint field given bytes (not produced by the mutations).
            (_, FieldValue::Bytes(_)) => encode_varint(0, &mut out),
            _ => {}
        }
    }
    out
}

/// Legacy `traverseAndMutate` with a mutator that edits the target's parsed
/// fields (every legacy mutator parses, edits and re-serializes it).
fn mutate(fields: &mut [Field], path: &[u32], edit: &mut dyn FnMut(&mut [Field])) -> bool {
    let Some((&number, rest)) = path.split_first() else {
        return false;
    };
    let Some(field) = fields.iter_mut().find(|field| field.number == number) else {
        return false;
    };
    let FieldValue::Bytes(bytes) = &field.value else {
        return false;
    };
    let Some(mut nested) = parse_fields(bytes) else {
        return false;
    };
    if rest.is_empty() {
        edit(&mut nested);
    } else if !mutate(&mut nested, rest, edit) {
        return false;
    }
    field.value = FieldValue::Bytes(serialize_fields(&nested));
    true
}

fn set(fields: &mut [Field], number: u32, value: FieldValue) {
    if let Some(field) = fields.iter_mut().find(|field| field.number == number) {
        field.value = value;
    }
}

/// The per-frame identifiers of a prompt frame.
struct FrameIds<'a> {
    request_id: &'a str,
    user_message_id: &'a str,
    submitted_ms: u64,
    unique_message_id: u64,
}

fn u24_header(kind: u8, sub_session: u16, length: usize) -> [u8; 6] {
    let [low, high] = sub_session.to_le_bytes();
    [
        kind,
        low,
        high,
        (length & 0xff) as u8,
        ((length >> 8) & 0xff) as u8,
        ((length >> 16) & 0xff) as u8,
    ]
}

/// Legacy `buildWsIntroFrame`.
fn intro_frame(conversation_id: &str) -> Vec<u8> {
    let payload = format!(
        "{{\"x-dgw-app-x-ecto-conversation-id\":{},\"x-dgw-app-client-payload-type\":\"PROTO_INSIDE_JSON\"}}",
        Value::String(conversation_id.to_owned())
    );
    let mut frame = u24_header(INTRO_FRAME_TYPE, 0, payload.len()).to_vec();
    frame.extend_from_slice(payload.as_bytes());
    frame
}

/// Legacy `buildWsPromptFrame`.
fn prompt_frame(
    prompt: &str,
    conversation_id: &str,
    template: &str,
    ids: &FrameIds<'_>,
) -> Option<Vec<u8>> {
    let engine = base64::engine::general_purpose::STANDARD;
    let raw = engine.decode(template).ok()?;
    let mut fields = parse_fields(&raw)?;
    let text = |value: &str| FieldValue::Bytes(value.as_bytes().to_vec());
    mutate(&mut fields, &[1, 1], &mut |nested: &mut [Field]| {
        set(nested, 5, text(conversation_id))
    });
    mutate(&mut fields, &[2, 1], &mut |nested: &mut [Field]| {
        set(nested, 1, text(ids.user_message_id))
    });
    mutate(&mut fields, &[2, 1, 2], &mut |nested: &mut [Field]| {
        set(nested, 1, text(conversation_id));
        set(nested, 2, FieldValue::Number(ids.submitted_ms));
        set(nested, 3, FieldValue::Number(ids.unique_message_id));
    });
    mutate(&mut fields, &[2], &mut |nested: &mut [Field]| {
        set(nested, 2, text(prompt))
    });
    mutate(&mut fields, &[1, 5], &mut |nested: &mut [Field]| {
        set(nested, 1, FieldValue::Number(ids.submitted_ms + 1));
        set(nested, 3, FieldValue::Number(ids.submitted_ms));
    });
    mutate(&mut fields, &[1], &mut |nested: &mut [Field]| {
        set(nested, 6, text(ids.request_id))
    });
    mutate(&mut fields, &[1, 10], &mut |nested: &mut [Field]| {
        set(nested, 4, text(conversation_id))
    });
    let payload = engine.encode(serialize_fields(&fields));
    let inner = format!(
        "{{\"req-id\":{},\"payload\":{}}}",
        Value::String(ids.request_id.to_owned()),
        Value::String(payload)
    );
    let mut body = vec![0, PROMPT_FRAME_FLAG];
    body.extend_from_slice(inner.as_bytes());
    let mut frame = u24_header(PROMPT_FRAME_TYPE, 0, body.len()).to_vec();
    frame.extend_from_slice(&body);
    Some(frame)
}

/// Legacy `buildWsUrl` query (`URLSearchParams` encoding).
fn ws_query(authorization: &str, request_id: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("x-dgw-appid", "1522763855472543")
        .append_pair("x-dgw-appversion", "1.0.0")
        .append_pair("x-dgw-authtype", "15:0")
        .append_pair("x-dgw-version", "5")
        .append_pair("x-dgw-uuid", "0")
        .append_pair("x-dgw-tier", "prod")
        .append_pair("Authorization", authorization)
        .append_pair("x-dgw-app-origin", "meta.ai")
        .append_pair("x-dgw-app-clippy-request-id", request_id)
        .append_pair("x-dgw-app-clippy-async", "true")
        .finish()
}

/// The WebSocket endpoint beside the account's GraphQL endpoint: the meta.ai
/// gateway for meta.ai, the same origin otherwise (a test double).
fn socket_url(graphql: &url::Url, authorization: &str, request_id: &str) -> Option<url::Url> {
    let mut socket = graphql.clone();
    if matches!(graphql.host_str(), Some("www.meta.ai" | "meta.ai")) {
        socket.set_host(Some(WS_HOST)).ok()?;
    }
    socket.set_path(WS_PATH);
    socket.set_query(Some(&ws_query(authorization, request_id)));
    socket.set_fragment(None);
    Some(socket)
}

// ─── Answer events ──────────────────────────────────────────────────────────

/// Legacy `parseWsResponseEvents`: every balanced top-level JSON object of a
/// frame that parses.
fn parse_events(payload: &str) -> Vec<Value> {
    let bytes = payload.as_bytes();
    let mut events = Vec::new();
    let mut start = None;
    let mut depth = 0_usize;
    let mut in_string = false;
    let mut escape = false;
    for (index, &byte) in bytes.iter().enumerate() {
        let Some(begin) = start else {
            if byte == b'{' {
                start = Some(index);
                depth = 1;
                in_string = false;
                escape = false;
            }
            continue;
        };
        if in_string {
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    if let Ok(value) = serde_json::from_slice(&bytes[begin..=index]) {
                        events.push(value);
                    }
                    start = None;
                }
            }
            _ => {}
        }
    }
    events
}

const TEXT_PATH: &str = "/sections/0/view_model/primitive/text";

/// The assistant text folded from the answer events (legacy `wsChat`
/// `onmessage`).
#[derive(Debug, Default, PartialEq)]
struct Answer {
    text: String,
    deltas: Vec<String>,
}

impl Answer {
    fn apply(&mut self, events: &[Value]) {
        for event in events {
            match event.get("type").and_then(Value::as_str) {
                Some("full") => {
                    let sections = event
                        .pointer("/response/sections")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    for section in sections {
                        let text = section
                            .pointer("/view_model/primitive/text")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if text.is_empty() || text == self.text {
                            continue;
                        }
                        let delta = if self.text.is_empty() {
                            text.to_owned()
                        } else {
                            // `text.slice(accumulated.length) || text`, in
                            // UTF-16 units as the legacy slices.
                            let skip = self.text.encode_utf16().count();
                            let units = text.encode_utf16().skip(skip).collect::<Vec<_>>();
                            let rest = String::from_utf16_lossy(&units);
                            if rest.is_empty() {
                                text.to_owned()
                            } else {
                                rest
                            }
                        };
                        if !delta.is_empty() {
                            self.deltas.push(delta);
                        }
                        self.text = text.to_owned();
                    }
                }
                Some("patch") => {
                    let operations = event
                        .get("operations")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    for operation in operations {
                        if operation.get("op").and_then(Value::as_str) == Some("delta")
                            && operation.get("path").and_then(Value::as_str) == Some(TEXT_PATH)
                        {
                            if let Some(value) = operation.get("value").and_then(Value::as_str) {
                                self.deltas.push(value.to_owned());
                                self.text.push_str(value);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

// ─── Continuation cache ─────────────────────────────────────────────────────

struct Cached {
    conversation_id: String,
    branch_path: String,
    expires: Instant,
    order: u64,
}

#[derive(Default)]
struct Conversations {
    entries: HashMap<String, Cached>,
    /// Insertion order (the legacy `Map` order), for the oldest eviction.
    order: BTreeMap<u64, String>,
    next: u64,
}

impl Conversations {
    fn lookup(&mut self, key: &str, now: Instant) -> Option<(String, String)> {
        let entry = self.entries.get(key)?;
        if now > entry.expires {
            self.remove(key);
            return None;
        }
        Some((entry.conversation_id.clone(), entry.branch_path.clone()))
    }

    fn remove(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.order.remove(&entry.order);
        }
    }

    fn remember(&mut self, key: String, conversation_id: &str, branch_path: &str, now: Instant) {
        if self.entries.len() >= CACHE_MAX && !self.entries.contains_key(&key) {
            if let Some((_, oldest)) = self.order.pop_first() {
                self.entries.remove(&oldest);
            }
        }
        // A `Map.set` of a present key keeps its place in the order.
        let order = match self.entries.get(&key) {
            Some(entry) => entry.order,
            None => {
                self.next += 1;
                self.order.insert(self.next, key.clone());
                self.next
            }
        };
        self.entries.insert(
            key,
            Cached {
                conversation_id: conversation_id.to_owned(),
                branch_path: branch_path.to_owned(),
                expires: now + CACHE_TTL,
                order,
            },
        );
    }
}

fn conversations() -> &'static Mutex<Conversations> {
    static CACHE: OnceLock<Mutex<Conversations>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// Legacy `makeConversationCacheKey`.
fn cache_key(connection: &str, model: &str, prefix: &[(String, String)]) -> String {
    use sha2::Digest;
    let history = prefix
        .iter()
        .map(|(role, content)| format!("{role}\u{1e}{content}"))
        .collect::<Vec<_>>()
        .join("\u{1f}");
    hex::encode(sha2::Sha256::digest(format!(
        "{connection}\u{1f}{model}\u{1f}{history}"
    )))
}

/// Legacy `getContinuationCacheKey`.
fn continuation_key(history: &History, connection: &str, model: &str) -> Option<String> {
    let last = history.last_assistant?;
    if connection.is_empty() || history.latest_user.is_empty() {
        return None;
    }
    Some(cache_key(connection, model, &history.normalized[..=last]))
}

// ─── Answers ────────────────────────────────────────────────────────────────

/// Legacy `estimateTokens` (UTF-16 length / 4, at least one).
fn estimate_tokens(text: &str) -> u64 {
    (text.encode_utf16().count() as u64).div_ceil(4).max(1)
}

fn error_body(message: &str, code: &str) -> String {
    json!({"error":{"message":message,"type":"upstream_error","code":code}}).to_string()
}

fn json_response(status: u16, body: String) -> reqwest::Response {
    let mut response = axum::http::Response::new(reqwest::Body::from(body));
    *response.status_mut() =
        axum::http::StatusCode::from_u16(status).unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    reqwest::Response::from(response)
}

fn failure(status: u16, message: &str, code: &str) -> reqwest::Response {
    json_response(status, error_body(message, code))
}

fn usage(content: &str) -> Value {
    let tokens = estimate_tokens(content);
    json!({"prompt_tokens":tokens,"completion_tokens":tokens,"total_tokens":tokens * 2})
}

/// Legacy `buildStreamingResponse`, with the estimated usage chunk the legacy
/// stream handler appends.
fn stream_body(deltas: &[String], content: &str, model: &str, id: &str, created: u64) -> String {
    let chunk = |delta: Value, finish: Value| {
        format!(
            "data: {}\n\n",
            json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "system_fingerprint": null,
                "choices": [{"index":0,"delta":delta,"finish_reason":finish,"logprobs":null}]
            })
        )
    };
    let mut out = chunk(json!({"role":"assistant"}), Value::Null);
    for delta in deltas.iter().filter(|delta| !delta.is_empty()) {
        out.push_str(&chunk(json!({"content": delta}), Value::Null));
    }
    out.push_str(&chunk(json!({}), json!("stop")));
    let mut estimated = usage(content);
    estimated["estimated"] = json!(true);
    out.push_str(&format!(
        "data: {}\n\n",
        json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "choices": [],
            "usage": estimated
        })
    ));
    out.push_str("data: [DONE]\n\n");
    out
}

/// Legacy `buildNonStreamingResponse`.
fn completion_body(content: &str, model: &str, id: &str, created: u64) -> Value {
    json!({
        "id": id,
        "object": "chat.completion",
        "created": created,
        "model": model,
        "system_fingerprint": null,
        "choices": [{
            "index": 0,
            "message": {"role":"assistant","content":content},
            "finish_reason": "stop",
            "logprobs": null
        }],
        "usage": usage(content)
    })
}

// ─── Turn ───────────────────────────────────────────────────────────────────

/// A prepared Muse Spark turn.
pub(crate) struct Turn {
    history: History,
    model: String,
    stream: bool,
    /// The declared tools and their nonce (legacy `webTools.ts`).
    tools: Value,
    nonce: String,
}

/// The turn of an OpenAI chat request (legacy `execute` request checks).
pub(crate) fn prepare(payload: &[u8], model: &str) -> Result<Turn, &'static str> {
    let body: Value = serde_json::from_slice(payload).map_err(|_| "Invalid request body")?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty())
        .ok_or("Missing or empty messages array")?;
    let tools = body.get("tools").cloned().unwrap_or(Value::Null);
    let nonce = if tools.as_array().is_some_and(|tools| !tools.is_empty()) {
        crate::web_tools::nonce().ok_or("Random source unavailable")?
    } else {
        String::new()
    };
    let (_, effective) = crate::web_tools::prepare_messages(&tools, messages, &nonce);
    let history = parse_history(&effective);
    if history.folded.is_empty() {
        return Err("Empty query after processing messages");
    }
    Ok(Turn {
        history,
        model: model.to_owned(),
        stream: body.get("stream").and_then(Value::as_bool) == Some(true),
        tools,
        nonce,
    })
}

/// Legacy `graphqlPost`: an HTTP failure or a GraphQL `errors` answer.
async fn graphql(
    client: &reqwest::Client,
    url: &url::Url,
    cookie: &str,
    document: &str,
    variables: Value,
    label: &str,
    timeout: Duration,
) -> Result<(), String> {
    let request = client
        .post(url.clone())
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(
            axum::http::header::ACCEPT,
            "multipart/mixed, application/json",
        )
        .header(axum::http::header::COOKIE, cookie)
        .header(axum::http::header::USER_AGENT, USER_AGENT)
        .header(axum::http::header::ORIGIN, "https://meta.ai")
        .body(json!({"doc_id": document, "variables": variables}).to_string());
    let call = async {
        let response = request.send().await.map_err(|_| None::<String>)?;
        let status = response.status();
        if !status.is_success() {
            return Err(Some(format!("{label} failed: HTTP {}", status.as_u16())));
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
            let chunk = chunk.map_err(|_| None::<String>)?;
            if body.len() + chunk.len() > MAX_GRAPHQL_BODY {
                break;
            }
            body.extend_from_slice(&chunk);
        }
        Ok::<Vec<u8>, Option<String>>(body)
    };
    let body = match tokio::time::timeout(timeout, call).await {
        Ok(Ok(body)) => body,
        Ok(Err(Some(message))) => return Err(message),
        Ok(Err(None)) | Err(_) => return Err(format!("{label} fetch failed: fetch failed")),
    };
    if let Ok(value) = serde_json::from_slice::<Value>(&body) {
        if let Some(first) = value
            .get("errors")
            .and_then(Value::as_array)
            .and_then(|errors| errors.first())
        {
            let message = first
                .get("message")
                .and_then(Value::as_str)
                .filter(|message| !message.is_empty())
                .unwrap_or("Unknown GraphQL error");
            return Err(format!("{label} failed: {message}"));
        }
    }
    Ok(())
}

/// Legacy `wsChat`: the intro and prompt frames, then the answer events until
/// the gateway closes the socket (30 s at most).
async fn socket_chat(
    client: &reqwest::Client,
    url: url::Url,
    cookie: &str,
    frames: [Vec<u8>; 2],
) -> Result<Answer, String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        handshake::{client::generate_key, derive_accept_key},
        protocol::Role,
        Message,
    };
    let key = generate_key();
    let upgrade = client
        .get(url)
        .header(axum::http::header::COOKIE, cookie)
        .header(axum::http::header::USER_AGENT, USER_AGENT)
        .header(axum::http::header::ORIGIN, "https://meta.ai")
        .header(axum::http::header::CONNECTION, "Upgrade")
        .header(axum::http::header::UPGRADE, "websocket")
        .header(axum::http::header::SEC_WEBSOCKET_VERSION, "13")
        .header(axum::http::header::SEC_WEBSOCKET_KEY, &key);
    let connection_error = || "Meta AI WebSocket connection error".to_owned();
    let chat = async {
        let response = upgrade.send().await.map_err(|_| connection_error())?;
        let accepted = response
            .headers()
            .get(axum::http::header::SEC_WEBSOCKET_ACCEPT)
            .and_then(|value| value.to_str().ok())
            == Some(derive_accept_key(key.as_bytes()).as_str());
        if response.status() != axum::http::StatusCode::SWITCHING_PROTOCOLS || !accepted {
            return Err(connection_error());
        }
        let upgraded = response.upgrade().await.map_err(|_| connection_error())?;
        let mut socket =
            tokio_tungstenite::WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await;
        for frame in frames {
            socket
                .send(Message::binary(frame))
                .await
                .map_err(|_| connection_error())?;
        }
        let mut answer = Answer::default();
        let mut received = 0_usize;
        loop {
            let raw = match socket.next().await {
                Some(Ok(Message::Text(text))) => text.as_str().to_owned(),
                Some(Ok(Message::Binary(bytes))) => String::from_utf8_lossy(&bytes).into_owned(),
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                Some(Ok(Message::Close(_))) | None => return Ok(answer),
                Some(Err(_)) => return Err(connection_error()),
            };
            received += raw.len();
            if received > MAX_ANSWER_BYTES {
                return Err(connection_error());
            }
            answer.apply(&parse_events(&raw));
        }
    };
    tokio::time::timeout(WS_TIMEOUT, chat)
        .await
        .unwrap_or_else(|_| Err("Meta AI WS timed out (readyState=1)".to_owned()))
}

/// Runs one turn for the account (`provider_id`) whose stored credential is
/// the bearer of `authorization`, against its GraphQL endpoint `graphql_url`.
pub(crate) async fn execute(
    client: &reqwest::Client,
    graphql_url: &url::Url,
    provider_id: &str,
    authorization: &str,
    turn: Turn,
    header_timeout: Duration,
) -> Result<reqwest::Response, bool> {
    let stored = authorization
        .strip_prefix("Bearer ")
        .unwrap_or(authorization);
    let account = credentials(stored);
    if account.authorization.is_empty() {
        return Ok(failure(
            400,
            "Missing Authorization for Meta AI WebSocket \u{2014} paste the ecto1:... WS auth token from meta.ai DevTools (Network \u{2192} WS \u{2192} clippy request Authorization param), alongside your ecto_1_sess cookie.",
            "missing_authorization",
        ));
    }
    let cookie = match select_cookie(&account, provider_id) {
        Ok(cookie) => cookie,
        Err(message) => return Ok(failure(400, &message, "invalid_request")),
    };
    let Turn {
        history,
        model,
        stream,
        tools,
        nonce,
    } = turn;
    let key = continuation_key(&history, provider_id, &model);
    let cached = key.as_deref().and_then(|key| {
        conversations()
            .lock()
            .ok()
            .and_then(|mut cache| cache.lookup(key, Instant::now()))
    });
    let evict = || {
        if let (Some(key), true) = (key.as_deref(), cached.is_some()) {
            if let Ok(mut cache) = conversations().lock() {
                cache.remove(key);
            }
        }
    };
    let (conversation, branch_path, prompt, template) = match &cached {
        Some((conversation, branch)) => (
            conversation.clone(),
            branch.clone(),
            history.latest_user.as_str(),
            CHAT_TEMPLATE,
        ),
        None => {
            let Some(conversation) = conversation_id() else {
                return Err(false);
            };
            (
                conversation,
                ROOT_BRANCH_PATH.to_owned(),
                history.folded.as_str(),
                HOME_TEMPLATE,
            )
        }
    };
    if let Err(message) = graphql(
        client,
        graphql_url,
        &cookie,
        WARMUP_DOC_ID,
        json!({"conversationId": conversation}),
        "Warmup",
        header_timeout,
    )
    .await
    {
        evict();
        return Ok(failure(502, &message, "meta_ai_warmup_failed"));
    }
    if let Err(message) = graphql(
        client,
        graphql_url,
        &cookie,
        MODE_SWITCH_DOC_ID,
        json!({"input": {"conversationId": conversation, "mode": model_mode(&model)}}),
        "Mode switch",
        header_timeout,
    )
    .await
    {
        evict();
        return Ok(failure(502, &message, "meta_ai_mode_switch_failed"));
    }
    let (Some(request_id), Some(user_message_id), Some(random)) =
        (uuid_v4(), uuid_v4(), random_bytes::<2>())
    else {
        return Err(false);
    };
    let submitted_ms = now_ms();
    // `Number(\`${submittedMs}${4 random digits}\`)`: a JavaScript double.
    let unique_message_id = format!("{submitted_ms}{:04}", u16::from_be_bytes(random) % 10_000)
        .parse::<f64>()
        .map_or(0, |value| value as u64);
    let ids = FrameIds {
        request_id: &request_id,
        user_message_id: &user_message_id,
        submitted_ms,
        unique_message_id,
    };
    let (Some(prompt_frame), Some(socket)) = (
        prompt_frame(prompt, &conversation, template, &ids),
        socket_url(graphql_url, &account.authorization, &request_id),
    ) else {
        return Err(false);
    };
    let answer = match socket_chat(
        client,
        socket,
        &cookie,
        [intro_frame(&conversation), prompt_frame],
    )
    .await
    {
        Ok(answer) => answer,
        Err(error) => {
            evict();
            let lower = error.to_lowercase();
            if lower.contains("auth") || lower.contains("401") {
                let message = format!("{error} \u{2014} your meta.ai ecto_1_sess cookie may be missing or expired; re-paste the ecto_1_sess value from DevTools.");
                return Ok(failure(401, &message, "meta_ai_ws_error"));
            }
            return Ok(failure(502, &error, "meta_ai_ws_error"));
        }
    };
    if answer.text.is_empty() && answer.deltas.is_empty() {
        evict();
        return Ok(failure(
            502,
            "Meta AI returned no assistant content",
            "meta_ai_empty_response",
        ));
    }
    if !answer.text.is_empty() && !provider_id.is_empty() {
        let mut prefix = history.normalized.clone();
        prefix.push(("assistant".to_owned(), answer.text.clone()));
        if let Ok(mut cache) = conversations().lock() {
            cache.remember(
                cache_key(provider_id, &model, &prefix),
                &conversation,
                &branch_path,
                Instant::now(),
            );
        }
    }
    let Some(id) = uuid_v4() else {
        return Err(false);
    };
    let id = format!("chatcmpl-meta-{}", &id[..12]);
    let created = now_ms() / 1000;
    if !stream {
        let mut body = completion_body(&answer.text, &model, &id, created);
        // Legacy buildToolAwareResult on the collected answer.
        if tools.as_array().is_some_and(|tools| !tools.is_empty()) {
            let seed = format!("muse-{}", now_ms());
            match crate::web_tools::parse_tool_calls(&answer.text, &seed, &tools, &nonce) {
                (_, Some(calls)) => {
                    body["choices"][0]["message"] =
                        json!({"role":"assistant","content":null,"tool_calls":calls});
                    body["choices"][0]["finish_reason"] = json!("tool_calls");
                }
                (content, None) => body["choices"][0]["message"]["content"] = json!(content),
            }
        }
        return Ok(json_response(200, body.to_string()));
    }
    let deltas = if answer.deltas.is_empty() {
        vec![answer.text.clone()]
    } else {
        answer.deltas
    };
    let mut response = axum::http::Response::new(reqwest::Body::from(stream_body(
        &deltas,
        &answer.text,
        &model,
        &id,
        created,
    )));
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    Ok(reqwest::Response::from(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("muse_spark_web_oracle.json")).unwrap()
    }

    fn prompt_text(value: &Value) -> String {
        match value {
            Value::String(text) => text.clone(),
            other => other["repeat"]
                .as_str()
                .unwrap()
                .repeat(other["count"].as_u64().unwrap() as usize),
        }
    }

    #[test]
    fn histories_fold_as_the_legacy_does() {
        for case in oracle()["parsed"].as_array().unwrap() {
            let parsed = parse_history(case["messages"].as_array().unwrap());
            let expected = &case["parsed"];
            assert_eq!(parsed.folded, expected["foldedPrompt"], "{case}");
            assert_eq!(parsed.latest_user, expected["latestUserContent"], "{case}");
            assert_eq!(
                parsed.last_assistant.map_or(-1, |index| index as i64),
                expected["lastAssistantIndex"].as_i64().unwrap(),
                "{case}"
            );
            let normalized = parsed
                .normalized
                .iter()
                .map(|(role, content)| json!({"role":role,"content":content}))
                .collect::<Vec<_>>();
            assert_eq!(Value::Array(normalized), expected["normalized"], "{case}");
        }
    }

    #[test]
    fn cookies_normalize_as_the_legacy_does() {
        for case in oracle()["cookieHeaders"].as_array().unwrap() {
            assert_eq!(
                cookie_header(case["input"].as_str().unwrap()).unwrap(),
                case["header"],
                "{case}"
            );
        }
        assert_eq!(
            cookie_header(r#"[{"value":"x"}]"#).unwrap_err(),
            "Invalid cookie JSON at index 0: missing required field 'name'"
        );
    }

    #[test]
    fn frames_match_the_legacy_bytes() {
        let oracle = oracle();
        let engine = base64::engine::general_purpose::STANDARD;
        for case in oracle["frames"].as_array().unwrap() {
            let template = if case["template"] == "home" {
                HOME_TEMPLATE
            } else {
                CHAT_TEMPLATE
            };
            let ids = FrameIds {
                request_id: "11111111-2222-4333-8444-555555555555",
                user_message_id: "66666666-7777-4888-9999-000000000000",
                submitted_ms: case["submittedMs"].as_u64().unwrap(),
                unique_message_id: case["uniqueMessageId"].as_u64().unwrap(),
            };
            let frame = prompt_frame(
                &prompt_text(&case["prompt"]),
                case["conversationId"].as_str().unwrap(),
                template,
                &ids,
            )
            .unwrap();
            assert_eq!(engine.encode(frame), case["frame"], "{}", case["template"]);
        }
        for case in oracle["intro"].as_array().unwrap() {
            let frame = intro_frame(case["conversationId"].as_str().unwrap());
            assert_eq!(engine.encode(frame), case["frame"]);
        }
        for case in oracle["urls"].as_array().unwrap() {
            let query = ws_query(
                case["authorization"].as_str().unwrap(),
                case["requestId"].as_str().unwrap(),
            );
            assert_eq!(
                format!("wss://{WS_HOST}{WS_PATH}?{query}"),
                case["url"].as_str().unwrap()
            );
        }
        let meta = url::Url::parse(GRAPHQL_URL).unwrap();
        let socket = socket_url(&meta, "ecto1:t", "r").unwrap();
        assert_eq!(socket.host_str(), Some("gateway.meta.ai"));
        assert_eq!(socket.path(), "/ws/clippy");
        let local = url::Url::parse("http://127.0.0.1:9/api/graphql").unwrap();
        assert_eq!(
            socket_url(&local, "ecto1:t", "r").unwrap().authority(),
            "127.0.0.1:9"
        );
    }

    #[test]
    fn events_keys_and_ids_match_the_legacy() {
        let oracle = oracle();
        for case in oracle["events"].as_array().unwrap() {
            assert_eq!(
                Value::Array(parse_events(case["payload"].as_str().unwrap())),
                case["events"],
                "{case}"
            );
        }
        for case in oracle["keys"].as_array().unwrap() {
            let prefix = case["prefix"]
                .as_array()
                .unwrap()
                .iter()
                .map(|message| {
                    (
                        message["role"].as_str().unwrap().to_owned(),
                        message["content"].as_str().unwrap().to_owned(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                cache_key(
                    case["connectionId"].as_str().unwrap(),
                    case["model"].as_str().unwrap(),
                    &prefix
                ),
                case["key"]
            );
        }
        for case in oracle["base62"].as_array().unwrap() {
            let value = case["value"].as_str().unwrap().parse::<u128>().unwrap();
            assert_eq!(encode_base62(value, 19), case["encoded"]);
        }
        for case in oracle["tokens"].as_array().unwrap() {
            assert_eq!(
                estimate_tokens(case["text"].as_str().unwrap()),
                case["tokens"].as_u64().unwrap()
            );
        }
        let id = conversation_id().unwrap();
        assert!(id.starts_with("c.") && id.len() == 21, "{id}");
    }

    #[test]
    fn answers_fold_full_snapshots_and_patches() {
        let mut answer = Answer::default();
        answer.apply(&parse_events(
            r#"{"type":"full","response":{"sections":[{"view_model":{"primitive":{"text":"Hel"}}}]}}"#,
        ));
        answer.apply(&parse_events(
            r#"{"type":"full","response":{"sections":[{"view_model":{"primitive":{"text":"Hello"}}}]}}{"type":"patch","operations":[{"op":"delta","path":"/sections/0/view_model/primitive/text","value":" world"},{"op":"replace","path":"/x","value":"no"}]}"#,
        ));
        answer.apply(&parse_events(
            r#"{"type":"full","response":{"sections":[{"view_model":{"primitive":{"text":"Hello world"}}}]}}"#,
        ));
        assert_eq!(
            answer,
            Answer {
                text: "Hello world".to_owned(),
                deltas: vec!["Hel".to_owned(), "lo".to_owned(), " world".to_owned()],
            }
        );
        // A snapshot that is not an extension restarts the text.
        let mut answer = Answer {
            text: "abc".to_owned(),
            deltas: Vec::new(),
        };
        answer.apply(&[json!({"type":"full","response":{"sections":[{"view_model":{"primitive":{"text":"xy"}}}]}})]);
        assert_eq!(answer.deltas, vec!["xy".to_owned()]);
    }

    #[test]
    fn credentials_keep_the_token_apart_or_inside_the_cookie() {
        assert_eq!(
            credentials("ecto_1_sess=abc; ecto1:tok123; other=1"),
            Credentials {
                cookie: "ecto_1_sess=abc; ecto1:tok123; other=1".to_owned(),
                authorization: "ecto1:tok123".to_owned(),
                extra: Vec::new(),
            }
        );
        let extra = vec![
            "two".to_owned(),
            " ".to_owned(),
            "ecto_1_sess=one".to_owned(),
        ];
        let adopted = adopted_credential("one", Some(" ECTO1:apart "), &extra);
        let account = credentials(&adopted);
        assert_eq!(
            account,
            Credentials {
                cookie: "one".to_owned(),
                authorization: "ECTO1:apart".to_owned(),
                extra: vec!["two".to_owned(), "ecto_1_sess=one".to_owned()],
            }
        );
        // The normalized pool is deduplicated and rotates per account.
        let rotated = (0..3)
            .map(|_| select_cookie(&account, "rotation-account").unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            rotated,
            ["ecto_1_sess=one", "ecto_1_sess=two", "ecto_1_sess=one"]
        );
        assert_eq!(select_cookie(&account, "").unwrap(), "ecto_1_sess=one");
        assert_eq!(adopted_credential("abc", Some("  "), &[]), "abc");
        assert_eq!(
            credentials(&adopted_credential(
                "abc ecto1:inside",
                None,
                &["x".to_owned()]
            ))
            .authorization,
            "ecto1:inside"
        );
        assert_eq!(credentials("abc").authorization, "");
        assert_eq!(model_mode("muse-spark-contemplating"), "think_hard");
        assert_eq!(model_mode("other"), "think_fast");
    }

    #[test]
    fn the_continuation_cache_evicts_the_oldest_and_expires() {
        let mut cache = Conversations::default();
        let now = Instant::now();
        for index in 0..CACHE_MAX {
            cache.remember(format!("k{index}"), "c", "0", now);
        }
        cache.remember("k0".to_owned(), "c0", "0", now);
        cache.remember("new".to_owned(), "c", "0", now);
        assert!(cache.lookup("k0", now).is_none(), "k0 kept its place");
        assert_eq!(
            cache.lookup("k1", now),
            Some(("c".to_owned(), "0".to_owned()))
        );
        assert!(cache
            .lookup("new", now + CACHE_TTL + Duration::from_secs(1))
            .is_none());
        assert!(
            cache.lookup("new", now).is_none(),
            "expired entries are removed"
        );
    }

    #[test]
    fn turns_refuse_what_the_port_does_not_serve() {
        assert_eq!(
            prepare(br#"{"messages":[]}"#, "muse-spark").err(),
            Some("Missing or empty messages array")
        );
        assert_eq!(
            prepare(
                br#"{"messages":[{"role":"user","content":"  "}]}"#,
                "muse-spark"
            )
            .err(),
            Some("Empty query after processing messages")
        );
        // Declared tools ride in the folded prompt with their nonce.
        let turn = prepare(
            br#"{"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"lookup"}}]}"#,
            "muse-spark",
        )
        .unwrap();
        assert_eq!(turn.nonce.len(), 8);
        assert!(turn.history.folded.contains("- lookup"));
        assert!(turn
            .history
            .folded
            .contains(&format!("\"_nonce\": \"{}\"", turn.nonce)));
        assert!(turn
            .history
            .latest_user
            .starts_with("hi\n\n[Client protocol reminder"));
        let turn = prepare(
            br#"{"stream":true,"messages":[{"role":"user","content":"hi"}],"tools":[]}"#,
            "muse-spark",
        )
        .unwrap();
        assert!(turn.stream);
        let body = completion_body("abcde", "muse-spark", "id", 1);
        assert_eq!(
            body["usage"],
            json!({"prompt_tokens":2,"completion_tokens":2,"total_tokens":4})
        );
        let streamed = stream_body(&["Hi".to_owned()], "Hi", "muse-spark", "id", 1);
        assert!(streamed.contains("\"usage\":{\"completion_tokens\":1,\"estimated\":true,\"prompt_tokens\":1,\"total_tokens\":2}"), "{streamed}");
        assert!(streamed.ends_with("data: [DONE]\n\n"));
    }
}
