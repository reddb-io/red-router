//! The Qoder China account (legacy `open-sse/executors/qoder-cn.ts` with the
//! services `qoderCnEncoding.ts`, `qoderCnCosy.ts`, `qoderCnRequest.ts`,
//! `qoderCnModels.ts`, `qoderCnPat.ts`, `qoderCnAttachments.ts` and
//! `qoderCnSse.ts`).
//!
//! The CN gateway does not speak OpenAI: a chat request becomes one
//! `agent_chat_generation` payload built from the account's live
//! `model_config` (fetched from the signed `/model/list` catalog and cached for
//! an hour), Base64-encoded with Qoder's reordered alphabet (`Encode=1`) and
//! signed with COSY headers: the account identity AES-128-CBC encrypted under
//! a fresh key, that key wrapped with Qoder's public RSA key (PKCS#1 v1.5),
//! and an MD5 signature over the exact wire bytes. Inline images are uploaded
//! once per request through the signed image endpoint and sent as HTTPS URLs.
//! A personal access token (`pt-…`) is exchanged for a job token and its user
//! id (cached until shortly before it expires); a device or job token
//! (`dt-…`/`jt-…`) signs with the adopted account's user id. CN tokens have no
//! refresh grant: an expired login answers 401 and needs a new login.
//!
//! The answer is an SSE stream of envelopes (`{statusCodeValue, body}`) whose
//! bodies are OpenAI chunks: an error envelope in the first event becomes that
//! HTTP status, later ones an error frame, and the chunks are forwarded with
//! a terminal chunk carrying the late usage. A client that did not ask for a
//! stream gets the chunks folded into one `chat.completion`.
//!
//! Deliberate differences: signing is allowed for the CN gateway host or a
//! loopback upstream (the legacy allows only the gateway host); the stable
//! request record id hashes the messages with object keys sorted after `role`
//! and `content` (the legacy hashes the client's key order), so it is stable
//! per conversation without being the legacy's exact digest.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use base64::Engine;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};

/// Legacy `CHAT_URL` without its query, the adopted upstream of every CN
/// account (a provider upstream carries no query string).
pub(crate) const CHAT_URL: &str =
    "https://gateway.qoder.com.cn/algo/api/v2/service/pro/sse/agent_chat_generation";
/// The fixed query of legacy `CHAT_URL`, added to every chat request.
pub(crate) const CHAT_QUERY: &str = "FetchKeys=llm_model_result&AgentId=agent_common&Encode=1";
const GATEWAY_HOST: &str = "gateway.qoder.com.cn";
const CHAT_PATH: &str = "/algo/api/v2/service/pro/sse/agent_chat_generation";
const MODEL_LIST_PATH: &str = "/algo/api/v2/model/list";
const UPLOAD_PATH: &str = "/algo/api/v2/image/upload";
const PAT_EXCHANGE_URL: &str = "https://openapi.qoder.com.cn/api/v1/jobToken/exchange";
const PAT_USERINFO_URL: &str = "https://openapi.qoder.com.cn/api/v1/userinfo";
/// The modulus of Qoder IDE's public wrapping key (legacy
/// `QODER_RSA_PUBLIC_KEY`, exponent 65537).
const RSA_MODULUS_HEX: &str = "c0f22307e5cd362e296bb04470f6de8fbf935ce24e8fcf511a0e2701329769c4a76e499bb938036a52af1eaf818cf79a2600620e3ce87e371d2ca6d85803606a1b3fa5e874643c9ed2db7e85673ef7227fca56e2e7c08f0927609bb896a9f24be1782099a66016a5bfdc3f1ff756bfc9e88d7b5dc5be30bf45a0223a00ebcecf";
const STANDARD_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const QODER_ALPHABET: &[u8; 64] =
    b"_doRTgHZBKcGVjlvpC,@aFSx#DPuNJme&i*MzLOEn)sUrthbf%Y^w.(kIQyXqWA!";
const MAX_PLAINTEXT_BYTES: usize = 6 * 1024 * 1024;
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const CATALOG_TTL: Duration = Duration::from_secs(60 * 60);
const PAT_DEFAULT_TTL_MS: u64 = 23 * 60 * 60 * 1000;
const MAX_CACHE_ENTRIES: usize = 128;

/// A refusal of the CN request path: the HTTP status and public message the
/// legacy executor answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) status: u16,
    pub(crate) message: &'static str,
}

const fn failure(status: u16, message: &'static str) -> Failure {
    Failure { status, message }
}

/// The adopted CN login (`{"qoderCn": {…}}` session): the user id and the
/// machine id the COSY headers carry, and the connection email.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Account {
    pub(crate) user_id: Option<String>,
    pub(crate) machine_id: Option<String>,
    pub(crate) email: Option<String>,
}

impl Account {
    pub(crate) fn from_session(session: &serde_json::Value) -> Self {
        let account = &session["qoderCn"];
        let text = |key: &str| {
            account
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Self {
            user_id: text("userId"),
            machine_id: text("machineId"),
            email: text("email"),
        }
    }
}

// ── Encode=1 ──

/// Legacy `encodeQoderCnBody`: Base64, the last third moved first and the
/// first third last, then Qoder's substitution alphabet (`=` becomes `$`).
pub(crate) fn encode_body(plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
    if plaintext.len() > MAX_PLAINTEXT_BYTES {
        return Err("Qoder CN request body exceeds the size limit");
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(plaintext);
    let bytes = encoded.as_bytes();
    let third = bytes.len() / 3;
    let mut reordered = Vec::with_capacity(bytes.len());
    reordered.extend_from_slice(&bytes[bytes.len() - third..]);
    reordered.extend_from_slice(&bytes[third..bytes.len() - third]);
    reordered.extend_from_slice(&bytes[..third]);
    Ok(reordered
        .into_iter()
        .map(|byte| {
            if byte == b'=' {
                b'$'
            } else {
                STANDARD_ALPHABET
                    .iter()
                    .position(|candidate| *candidate == byte)
                    .map_or(0, |index| QODER_ALPHABET[index])
            }
        })
        .collect())
}

// ── COSY signing ──

/// The identity a COSY signature carries (legacy `QoderCnCosyCredential`).
struct Credential<'a> {
    auth_token: &'a str,
    user_id: &'a str,
    machine_id: Option<&'a str>,
    email: Option<&'a str>,
}

/// The random inputs of one signature, drawn in the legacy order.
struct Entropy {
    aes_key: [u8; 16],
    request_id: String,
    machine_id: String,
    x_request_id: String,
    timestamp: u64,
}

fn uuid() -> Result<String, Failure> {
    crate::request_uuid_v4().map_err(|()| failure(503, "Qoder CN request identity unavailable"))
}

fn unix_now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

impl Entropy {
    fn random(machine_id: Option<&str>) -> Result<Self, Failure> {
        let key_source = uuid()?;
        let mut aes_key = [0_u8; 16];
        aes_key.copy_from_slice(&key_source.as_bytes()[..16]);
        let request_id = uuid()?;
        let machine_id = match machine_id {
            Some(machine) => machine.to_owned(),
            None => uuid()?,
        };
        Ok(Self {
            aes_key,
            request_id,
            machine_id,
            x_request_id: uuid()?,
            timestamp: unix_now().as_secs(),
        })
    }
}

fn valid_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// Legacy `CnCredentialSchema`.
fn valid_credential(credential: &Credential<'_>) -> bool {
    let token = credential.auth_token;
    (1..=256).contains(&credential.user_id.len())
        && token.len() <= 16 * 1024
        && (token.starts_with("dt-") || token.starts_with("jt-"))
        && token.len() > 3
        && token.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        && credential.machine_id.is_none_or(valid_uuid)
        && credential.email.is_none_or(|email| email.len() <= 320)
}

/// The signature path and body limit of a signable CN endpoint: the CN
/// gateway (or a loopback upstream) and one of the three signed paths.
fn signing_target(url: &url::Url) -> Option<(&'static str, usize)> {
    let host_allowed = match url.host() {
        Some(url::Host::Domain(host)) => url.scheme() == "https" && host == GATEWAY_HOST,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if !host_allowed || !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    match url.path() {
        CHAT_PATH => Some(("/api/v2/service/pro/sse/agent_chat_generation", 8 << 20)),
        MODEL_LIST_PATH => Some(("/api/v2/model/list", 8 << 20)),
        UPLOAD_PATH => Some(("/api/v2/image/upload", 11 << 20)),
        _ => None,
    }
}

/// AES-128-CBC with PKCS#7 padding (legacy `createCipheriv("aes-128-cbc")`).
fn aes_cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockEncrypt, KeyInit};
    let cipher = aes::Aes128::new(aes::cipher::generic_array::GenericArray::from_slice(key));
    let pad = 16 - plaintext.len() % 16;
    let mut data = plaintext.to_vec();
    data.extend(std::iter::repeat_n(u8::try_from(pad).unwrap_or(16), pad));
    let mut previous = *iv;
    for block in data.chunks_mut(16) {
        for (byte, chained) in block.iter_mut().zip(previous.iter()) {
            *byte ^= chained;
        }
        let block = aes::Block::from_mut_slice(block);
        cipher.encrypt_block(block);
        previous.copy_from_slice(block);
    }
    data
}

/// The raw RSA public operation with Qoder's key on one 128-byte block.
fn rsa_raw(block: &[u8]) -> Vec<u8> {
    let modulus_bytes = hex::decode(RSA_MODULUS_HEX).unwrap_or_default();
    let modulus = num_bigint::BigUint::from_bytes_be(&modulus_bytes);
    let encrypted = num_bigint::BigUint::from_bytes_be(block)
        .modpow(&num_bigint::BigUint::from(65_537_u32), &modulus)
        .to_bytes_be();
    let mut out = vec![0_u8; modulus_bytes.len().saturating_sub(encrypted.len())];
    out.extend_from_slice(&encrypted);
    out
}

/// Legacy `publicEncrypt(RSA_PKCS1_PADDING)` of the AES key, Base64.
fn rsa_wrap(message: &[u8]) -> Result<String, Failure> {
    let size = RSA_MODULUS_HEX.len() / 2;
    let unavailable = failure(503, "Qoder CN request identity unavailable");
    let padding = size
        .checked_sub(message.len() + 3)
        .ok_or(unavailable.clone())?;
    let mut block = vec![0_u8, 2];
    while block.len() < 2 + padding {
        let mut random = [0_u8; 64];
        getrandom::fill(&mut random).map_err(|_| unavailable.clone())?;
        block.extend(
            random
                .into_iter()
                .filter(|byte| *byte != 0)
                .take(2 + padding - block.len()),
        );
    }
    block.push(0);
    block.extend_from_slice(message);
    Ok(base64::engine::general_purpose::STANDARD.encode(rsa_raw(&block)))
}

fn md5_hex(bytes: &[u8]) -> String {
    hex::encode(md5::Md5::digest(bytes))
}

fn json_string(value: &str) -> String {
    serde_json::Value::String(value.to_owned()).to_string()
}

/// Legacy `buildQoderCnCosyHeaders` with its random inputs given.
fn cosy_headers_with(
    body: &[u8],
    url: &url::Url,
    credential: &Credential<'_>,
    entropy: &Entropy,
    wrapped_key: &str,
) -> Result<Vec<(&'static str, String)>, &'static str> {
    if !valid_credential(credential) {
        return Err("Qoder CN COSY credential is invalid");
    }
    let (sig_path, limit) = signing_target(url).ok_or("Qoder CN COSY signing target is invalid")?;
    if body.len() > limit {
        return Err("Qoder CN COSY signing target is invalid");
    }
    let user_info = format!(
        "{{\"uid\":{},\"security_oauth_token\":{},\"name\":\"\",\"aid\":\"\",\"email\":{}}}",
        json_string(credential.user_id),
        json_string(credential.auth_token),
        json_string(credential.email.unwrap_or("")),
    );
    let encrypted_info = base64::engine::general_purpose::STANDARD.encode(aes_cbc_encrypt(
        &entropy.aes_key,
        &entropy.aes_key,
        user_info.as_bytes(),
    ));
    let timestamp = entropy.timestamp.to_string();
    let payload = base64::engine::general_purpose::STANDARD.encode(format!(
        "{{\"version\":\"v1\",\"requestId\":{},\"info\":{},\"cosyVersion\":\"1.0.0\",\"ideVersion\":\"\"}}",
        json_string(&entropy.request_id),
        json_string(&encrypted_info),
    ));
    let mut signed = format!("{payload}\n{wrapped_key}\n{timestamp}\n").into_bytes();
    signed.extend_from_slice(body);
    signed.extend_from_slice(format!("\n{sig_path}").as_bytes());
    let signature = md5_hex(&signed);
    let machine = entropy.machine_id.clone();
    Ok(vec![
        (
            "authorization",
            format!("Bearer COSY.{payload}.{signature}"),
        ),
        ("cosy-key", wrapped_key.to_owned()),
        ("cosy-user", credential.user_id.to_owned()),
        ("cosy-date", timestamp),
        ("cosy-version", "1.0.0".to_owned()),
        ("cosy-machineid", machine.clone()),
        ("cosy-machinetoken", machine),
        ("cosy-machinetype", "5".to_owned()),
        ("cosy-machineos", "x86_64_windows".to_owned()),
        ("cosy-clienttype", "5".to_owned()),
        ("cosy-clientip", "127.0.0.1".to_owned()),
        ("cosy-bodyhash", md5_hex(body)),
        ("cosy-bodylength", body.len().to_string()),
        ("cosy-sigpath", sig_path.to_owned()),
        ("cosy-data-policy", "disagree".to_owned()),
        ("cosy-organization-id", String::new()),
        ("cosy-organization-tags", String::new()),
        ("login-version", "v2".to_owned()),
        ("x-request-id", entropy.x_request_id.clone()),
    ])
}

/// Sign the exact outbound bytes for a CN endpoint.
fn cosy_headers(
    body: &[u8],
    url: &url::Url,
    credential: &Credential<'_>,
) -> Result<HeaderMap, Failure> {
    let entropy = Entropy::random(credential.machine_id)?;
    let wrapped = rsa_wrap(&entropy.aes_key)?;
    let pairs = cosy_headers_with(body, url, credential, &entropy, &wrapped)
        .map_err(|_| failure(400, "Qoder CN chat request is unsupported or invalid"))?;
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        let value = HeaderValue::from_str(&value)
            .map_err(|_| failure(400, "Qoder CN chat request is unsupported or invalid"))?;
        headers.insert(HeaderName::from_static(name), value);
    }
    Ok(headers)
}

// ── The agent-chat request ──

/// The ids and clock of one request (legacy `randomUUID` and `Date.now`).
struct RequestIds {
    request_id: String,
    business_id: String,
    now_ms: u64,
}

fn number_value(value: f64) -> serde_json::Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        serde_json::Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value)
            .map_or(serde_json::Value::Null, serde_json::Value::Number)
    }
}

/// An HTTPS URL without credentials (legacy `new URL` checks).
fn https_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some_and(|host| !host.is_empty())
            && url.username().is_empty()
            && url.password().is_none()
    })
}

/// Legacy `normalizeContent`: text parts join into one string unless an
/// HTTPS image is present.
fn normalize_content(
    content: Option<&serde_json::Value>,
) -> Result<serde_json::Value, &'static str> {
    let parts = match content {
        None | Some(serde_json::Value::Null) => return Ok(serde_json::json!("")),
        Some(serde_json::Value::String(text)) => return Ok(serde_json::json!(text)),
        Some(serde_json::Value::Array(parts)) => parts,
        Some(_) => return Err("Qoder CN message content is invalid"),
    };
    let mut normalized = Vec::new();
    let mut has_image = false;
    for part in parts {
        if part.get("type").and_then(serde_json::Value::as_str) == Some("text") {
            if let Some(text) = part.get("text").and_then(serde_json::Value::as_str) {
                normalized.push(serde_json::json!({"type":"text","text":text}));
                continue;
            }
        }
        let url = match part.get("image_url") {
            Some(serde_json::Value::String(url)) => Some(url.as_str()),
            Some(serde_json::Value::Object(image)) => {
                image.get("url").and_then(serde_json::Value::as_str)
            }
            _ => None,
        };
        let Some(url) = url
            .filter(|_| part.get("type").and_then(serde_json::Value::as_str) == Some("image_url"))
        else {
            return Err("Qoder CN message contains an unsupported attachment");
        };
        if !https_url(url) {
            return Err("Qoder CN message contains an invalid image URL");
        }
        normalized.push(serde_json::json!({"type":"image_url","image_url":{"url":url}}));
        has_image = true;
    }
    if has_image {
        return Ok(serde_json::Value::Array(normalized));
    }
    Ok(serde_json::Value::String(
        normalized
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    ))
}

/// JSON text of a message with `role` and `content` first (the legacy
/// schema's key order), the other keys after them.
fn message_json(message: &serde_json::Value) -> String {
    let Some(object) = message.as_object() else {
        return message.to_string();
    };
    let mut fields = Vec::new();
    for key in ["role", "content"] {
        if let Some(value) = object.get(key) {
            fields.push(format!("{}:{value}", json_string(key)));
        }
    }
    for (key, value) in object {
        if key != "role" && key != "content" {
            fields.push(format!("{}:{value}", json_string(key)));
        }
    }
    format!("{{{}}}", fields.join(","))
}

fn messages_json(messages: &[serde_json::Value]) -> String {
    format!(
        "[{}]",
        messages
            .iter()
            .map(message_json)
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// Legacy `stableHash`: the first 16 hex digits of a SHA-256 over the prefix
/// and NUL-separated parts.
fn stable_hash(prefix: &str, parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    hash.update(prefix.as_bytes());
    for part in parts {
        hash.update(b"\0");
        hash.update(part.as_bytes());
    }
    hex::encode(hash.finalize())[..16].to_owned()
}

/// Legacy `tierTokenCount`: a positive number, or `32K`/`1M`-style text.
fn tier_token_count(value: Option<&serde_json::Value>) -> f64 {
    match value {
        Some(serde_json::Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(0.0),
        Some(serde_json::Value::String(text)) => {
            let text = text.trim().to_uppercase();
            let (digits, multiplier) = if let Some(rest) = text.strip_suffix('K') {
                (rest.trim_end(), 1_000.0)
            } else if let Some(rest) = text.strip_suffix('M') {
                (rest.trim_end(), 1_000_000.0)
            } else {
                (text.as_str(), 1.0)
            };
            let valid = !digits.is_empty()
                && digits.split('.').count() <= 2
                && !digits.starts_with('.')
                && !digits.ends_with('.')
                && digits
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.');
            if !valid {
                return 0.0;
            }
            let count = digits.parse::<f64>().unwrap_or(0.0) * multiplier;
            if count.is_finite() && count > 0.0 {
                count.floor()
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

fn first_present<'a>(
    object: &'a serde_json::Value,
    keys: &[&str],
) -> Option<&'a serde_json::Value> {
    keys.iter()
        .filter_map(|key| object.get(*key))
        .find(|value| !value.is_null())
}

/// Legacy `contextTier`: the smallest larger context tier that fits the
/// prompt estimate, when the current window does not.
fn context_tier(config: &serde_json::Value, prompt: &str) -> Option<f64> {
    let tiers = config.get("context_config")?.as_array()?;
    let current = tier_token_count(config.get("max_input_tokens"));
    let mut tiers: Vec<f64> = tiers
        .iter()
        .filter(|item| item.is_object())
        .map(|item| {
            tier_token_count(first_present(
                item,
                &["tokenCount", "token_count", "max_input_tokens"],
            ))
        })
        .filter(|value| *value > current)
        .collect();
    tiers.sort_by(f64::total_cmp);
    let largest = *tiers.last()?;
    let cjk = prompt
        .chars()
        .filter(|ch| {
            matches!(u32::from(*ch), 0x1100..=0x11ff | 0x2e80..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff | 0xff00..=0xffef)
        })
        .count() as f64;
    let length = prompt.encode_utf16().count() as f64;
    let estimate = (cjk + (length - cjk) / 4.0).ceil();
    let required = (estimate * 1.15).ceil();
    if required <= current {
        return None;
    }
    Some(
        tiers
            .into_iter()
            .find(|value| *value >= required)
            .unwrap_or(largest),
    )
}

fn positive_integer(value: Option<&serde_json::Value>) -> Result<Option<f64>, &'static str> {
    match value {
        None => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|number| *number > 0.0 && number.fract() == 0.0)
            .map(Some)
            .ok_or("Qoder CN chat request or model config is invalid"),
    }
}

/// JavaScript `Number(value)` of a model limit.
fn js_number(value: Option<&serde_json::Value>) -> f64 {
    match value {
        Some(serde_json::Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(serde_json::Value::String(text)) if text.trim().is_empty() => 0.0,
        Some(serde_json::Value::String(text)) => text.trim().parse().unwrap_or(f64::NAN),
        Some(serde_json::Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(serde_json::Value::Null) => 0.0,
        _ => f64::NAN,
    }
}

/// Legacy `buildQoderCnRequest`: the agent-chat payload of an OpenAI chat
/// request and the account's live model config.
fn build_request(
    model_key: &str,
    body: &serde_json::Value,
    config: &serde_json::Value,
    user_id: &str,
    ids: &RequestIds,
) -> Result<serde_json::Value, &'static str> {
    let invalid = "Qoder CN chat request or model config is invalid";
    let object = body.as_object().ok_or(invalid)?;
    let messages = object
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .filter(|messages| (1..=512).contains(&messages.len()))
        .ok_or(invalid)?;
    let tools = match object.get("tools") {
        None => Vec::new(),
        Some(serde_json::Value::Array(tools)) if tools.len() <= 128 => tools.clone(),
        Some(_) => return Err(invalid),
    };
    let max_tokens = positive_integer(object.get("max_tokens"))?;
    let max_completion_tokens = positive_integer(object.get("max_completion_tokens"))?;
    if model_key.is_empty()
        || user_id.is_empty()
        || config.get("key").and_then(serde_json::Value::as_str) != Some(model_key)
    {
        return Err(invalid);
    }
    for message in messages {
        let role = message.get("role").and_then(serde_json::Value::as_str);
        let content_ok = matches!(
            message.get("content"),
            None | Some(
                serde_json::Value::Null
                    | serde_json::Value::String(_)
                    | serde_json::Value::Array(_)
            )
        );
        if !message.is_object()
            || !matches!(
                role,
                Some("system" | "developer" | "user" | "assistant" | "tool")
            )
            || !content_ok
        {
            return Err(invalid);
        }
    }
    let mut system_parts = Vec::new();
    let mut chat = Vec::new();
    for message in messages {
        let content = normalize_content(message.get("content"))?;
        if message["role"] == "system" {
            let text = content
                .as_str()
                .ok_or("Qoder CN system images are unsupported")?;
            if !text.is_empty() {
                system_parts.push(text.to_owned());
            }
        } else {
            let mut message = message.clone();
            message["content"] = content;
            chat.push(message);
        }
    }
    if chat.is_empty() {
        return Err("Qoder CN chat requires a non-system message");
    }
    let system = system_parts.join("\n\n");
    let output_limit = match js_number(config.get("max_output_tokens")) {
        value if value.is_nan() || value == 0.0 => 32_768.0,
        value => value,
    };
    let max_tokens = output_limit
        .min(max_tokens.unwrap_or(output_limit))
        .min(max_completion_tokens.unwrap_or(output_limit));
    let last_user_text = chat
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .map(|message| match &message["content"] {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        })
        .unwrap_or_default();
    let tools_json = serde_json::Value::Array(tools.clone()).to_string();
    let chat_json = messages_json(&chat);
    let max_tokens_value = number_value(max_tokens);
    let record_id = stable_hash(
        "qoder-cn-record",
        &[
            model_key,
            chat_json.as_str(),
            tools_json.as_str(),
            max_tokens_value.to_string().as_str(),
        ],
    );
    let session_id = stable_hash("qoder-cn-session", &[user_id, model_key]);
    let prompt = format!(
        "{{\"system\":{},\"messages\":{chat_json},\"tools\":{tools_json}}}",
        json_string(&system)
    );
    let tier = context_tier(config, &prompt).map(number_value);
    let mut effective = config.clone();
    if let Some(tier) = tier.as_ref() {
        effective["max_input_tokens"] = tier.clone();
    }
    let mut parameters = serde_json::json!({"max_tokens": max_tokens_value});
    let mut extra = serde_json::json!({
        "context": [],
        "modelConfig": {"key": model_key, "is_reasoning": config.get("is_reasoning") == Some(&serde_json::Value::Bool(true))},
        "originalContent": last_user_text,
    });
    if let Some(tier) = tier {
        parameters["context_length"] = tier.clone();
        extra["ideModelConfigOverride"] = serde_json::json!({"max_input_tokens": tier});
    }
    let name: String = last_user_text.chars().take(30).collect();
    Ok(serde_json::json!({
        "request_id": ids.request_id,
        "request_set_id": record_id,
        "chat_record_id": record_id,
        "session_id": session_id,
        "stream": true,
        "chat_task": "FREE_INPUT",
        "is_reply": true,
        "is_retry": false,
        "source": 1,
        "version": "3",
        "session_type": "qodercli",
        "agent_id": "agent_common",
        "task_id": "common",
        "code_language": "",
        "chat_prompt": "",
        "image_urls": null,
        "aliyun_user_type": "",
        "system": system,
        "messages": chat,
        "tools": tools,
        "parameters": parameters,
        "chat_context": {
            "chatPrompt": "",
            "imageUrls": null,
            "extra": extra,
            "features": [],
            "text": last_user_text,
        },
        "model_config": effective,
        "business": {
            "product": "cli",
            "version": "1.0.0",
            "type": "agent",
            "stage": "start",
            "id": ids.business_id,
            "name": name,
            "begin_at": ids.now_ms,
        },
    }))
}

// ── The envelope stream ──

enum Event {
    Ignore,
    Done,
    Error(u16, String),
    Chunk(serde_json::Map<String, serde_json::Value>),
}

fn error_frame(status: u16, message: &str) -> serde_json::Value {
    let (kind, code) = crate::public_error::error_info(status);
    serde_json::json!({"error":{"message":message,"type":kind,"code":code}})
}

/// Legacy `quotaBlock`: a pricing link or a quota error code.
fn quota_block(body: Option<&serde_json::Value>) -> bool {
    if let Some(serde_json::Value::String(text)) = body {
        if text.contains("pricingUrl") {
            return true;
        }
    }
    let parsed = match body {
        Some(serde_json::Value::String(text)) => {
            match serde_json::from_str::<serde_json::Value>(text) {
                Ok(value) => value,
                Err(_) => return false,
            }
        }
        Some(value) => value.clone(),
        None => return false,
    };
    let Some(data) = parsed.as_object() else {
        return false;
    };
    let code = match data.get("code") {
        Some(serde_json::Value::String(code)) => code.clone(),
        Some(serde_json::Value::Number(code)) => code.to_string(),
        _ => String::new(),
    };
    data.contains_key("pricingUrl") || matches!(code.as_str(), "110" | "112" | "10605")
}

/// Legacy `parseLine` of `qoderCnSse.ts`.
fn parse_line(line: &[u8]) -> Event {
    if line.len() > MAX_LINE_BYTES {
        return Event::Error(502, "Qoder CN SSE line exceeds limit".to_owned());
    }
    let Ok(line) = std::str::from_utf8(line) else {
        return Event::Error(502, "Qoder CN SSE stream failed".to_owned());
    };
    let Some(data) = line.trim().strip_prefix("data:") else {
        return Event::Ignore;
    };
    let data = data.trim();
    if data == "[DONE]" {
        return Event::Done;
    }
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(data) else {
        return Event::Error(502, "Qoder CN sent malformed SSE JSON".to_owned());
    };
    let Some(envelope) = raw.as_object() else {
        return Event::Error(502, "Qoder CN sent an invalid SSE envelope".to_owned());
    };
    let status = match envelope.get("statusCodeValue") {
        None => 200.0,
        Some(serde_json::Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(serde_json::Value::String(text)) if text.trim().is_empty() => 0.0,
        Some(serde_json::Value::String(text)) => text.trim().parse().unwrap_or(f64::NAN),
        Some(_) => return Event::Error(502, "Qoder CN sent an invalid SSE envelope".to_owned()),
    };
    if status != 200.0 {
        let valid = status.fract() == 0.0 && (400.0..=599.0).contains(&status);
        if quota_block(envelope.get("body")) {
            return Event::Error(403, "Qoder CN quota is unavailable".to_owned());
        }
        if valid {
            return Event::Error(
                status as u16,
                format!("Qoder CN upstream status {}", status as u16),
            );
        }
        return Event::Error(502, "Qoder CN sent an invalid upstream status".to_owned());
    }
    let inner = match envelope.get("body") {
        Some(serde_json::Value::String(body)) if body == "[DONE]" => return Event::Done,
        None | Some(serde_json::Value::Null) => return Event::Ignore,
        Some(serde_json::Value::String(body)) if body.is_empty() => return Event::Ignore,
        Some(serde_json::Value::String(body)) => {
            match serde_json::from_str::<serde_json::Value>(body) {
                Ok(value) => value,
                Err(_) => return Event::Error(502, "Qoder CN sent malformed chat data".to_owned()),
            }
        }
        Some(value) => value.clone(),
    };
    let serde_json::Value::Object(chunk) = inner else {
        return Event::Error(502, "Qoder CN sent invalid chat data".to_owned());
    };
    if chunk.contains_key("error") {
        return Event::Error(502, "Qoder CN sent a chat error".to_owned());
    }
    Event::Chunk(chunk)
}

/// A non-negative finite usage count (legacy `number`).
fn usage_number(value: Option<&serde_json::Value>) -> Option<f64> {
    let parsed = match value? {
        serde_json::Value::Number(number) => number.as_f64()?,
        serde_json::Value::String(text) if text.trim().is_empty() => 0.0,
        serde_json::Value::String(text) => text.trim().parse().ok()?,
        _ => return None,
    };
    (parsed.is_finite() && parsed >= 0.0).then_some(parsed)
}

/// Legacy `canonicalizeQoderCnUsage`.
fn canonical_usage(raw: Option<&serde_json::Value>) -> Option<serde_json::Value> {
    let usage = raw.filter(|value| value.is_object())?;
    let prompt = usage_number(first_present(usage, &["prompt_tokens", "input_tokens"]));
    let completion = usage_number(first_present(
        usage,
        &["completion_tokens", "output_tokens"],
    ));
    if prompt.is_none() && completion.is_none() {
        return None;
    }
    let prompt = prompt.unwrap_or(0.0);
    let completion = completion.unwrap_or(0.0);
    let mut result = serde_json::json!({
        "prompt_tokens": number_value(prompt),
        "completion_tokens": number_value(completion),
        "total_tokens": number_value(usage_number(usage.get("total_tokens").filter(|value| !value.is_null())).unwrap_or(prompt + completion)),
    });
    let details = usage
        .get("prompt_tokens_details")
        .filter(|value| value.is_object());
    let cached = usage_number(
        details
            .and_then(|details| first_present(details, &["cached_tokens"]))
            .or_else(|| {
                first_present(
                    usage,
                    &[
                        "cached_tokens",
                        "prompt_cache_hit_tokens",
                        "cache_read_input_tokens",
                    ],
                )
            }),
    );
    let creation = usage_number(
        details
            .and_then(|details| first_present(details, &["cache_creation_tokens"]))
            .or_else(|| first_present(usage, &["cache_creation_input_tokens"])),
    );
    if cached.is_some() || creation.is_some() {
        let mut prompt_details = serde_json::Map::new();
        if let Some(cached) = cached {
            prompt_details.insert("cached_tokens".to_owned(), number_value(cached));
            result["cached_tokens"] = number_value(cached);
        }
        if let Some(creation) = creation {
            prompt_details.insert("cache_creation_tokens".to_owned(), number_value(creation));
        }
        result["prompt_tokens_details"] = serde_json::Value::Object(prompt_details);
    }
    let completion_details = usage
        .get("completion_tokens_details")
        .filter(|value| value.is_object());
    let reasoning = usage_number(first_present(usage, &["reasoning_tokens"]).or_else(|| {
        completion_details.and_then(|details| first_present(details, &["reasoning_tokens"]))
    }));
    if let Some(reasoning) = reasoning {
        result["reasoning_tokens"] = number_value(reasoning);
        result["completion_tokens_details"] =
            serde_json::json!({"reasoning_tokens": number_value(reasoning)});
    }
    Some(result)
}

/// Legacy `wrapQoderCnSse` after its first frame: envelope lines in,
/// OpenAI SSE frames out.
struct Translator {
    buffer: Vec<u8>,
    total: usize,
    complete: bool,
    finish: Option<String>,
    usage: Option<serde_json::Value>,
    id: String,
    created: serde_json::Value,
    model: String,
}

impl Translator {
    fn new(model: &str, now: Duration) -> Self {
        Self {
            buffer: Vec::new(),
            total: 0,
            complete: false,
            finish: None,
            usage: None,
            id: format!("qoder-cn-{}", now.as_millis()),
            created: serde_json::Value::from(now.as_secs()),
            model: model.to_owned(),
        }
    }

    fn emit(out: &mut Vec<u8>, value: &serde_json::Value) {
        out.extend_from_slice(format!("data: {value}\n\n").as_bytes());
    }

    fn terminal(&mut self, out: &mut Vec<u8>) {
        let mut chunk = serde_json::json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{"index": 0, "delta": {}, "finish_reason": self.finish.as_deref().unwrap_or("stop")}],
        });
        if let Some(usage) = self.usage.as_ref() {
            chunk["usage"] = usage.clone();
        }
        Self::emit(out, &chunk);
        out.extend_from_slice(b"data: [DONE]\n\n");
        self.complete = true;
    }

    fn fail(&mut self, out: &mut Vec<u8>) {
        if self.complete {
            return;
        }
        Self::emit(out, &error_frame(502, "Qoder CN SSE stream failed"));
        out.extend_from_slice(b"data: [DONE]\n\n");
        self.complete = true;
    }

    fn handle(&mut self, line: &[u8], out: &mut Vec<u8>) {
        match parse_line(line) {
            Event::Ignore => {}
            Event::Done => self.terminal(out),
            Event::Error(status, message) => {
                Self::emit(out, &error_frame(status, &message));
                out.extend_from_slice(b"data: [DONE]\n\n");
                self.complete = true;
            }
            Event::Chunk(chunk) => self.chunk(chunk, out),
        }
    }

    fn chunk(&mut self, chunk: serde_json::Map<String, serde_json::Value>, out: &mut Vec<u8>) {
        if let Some(id) = chunk
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
        {
            self.id = id.to_owned();
        }
        if let Some(created) = chunk.get("created").filter(|value| value.is_number()) {
            self.created = created.clone();
        }
        if let Some(model) = chunk
            .get("model")
            .and_then(serde_json::Value::as_str)
            .filter(|model| !model.is_empty())
        {
            self.model = model.to_owned();
        }
        if let Some(usage) = canonical_usage(chunk.get("usage")) {
            self.usage = Some(usage);
        }
        let choice = chunk
            .get("choices")
            .and_then(serde_json::Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(serde_json::Value::as_object)
            .cloned();
        let delta = choice
            .as_ref()
            .and_then(|choice| choice.get("delta"))
            .and_then(serde_json::Value::as_object)
            .cloned();
        let reason = choice
            .as_ref()
            .and_then(|choice| choice.get("finish_reason"))
            .filter(|value| !value.is_null())
            .or_else(|| {
                delta
                    .as_ref()
                    .and_then(|delta| delta.get("finish_reason"))
                    .filter(|value| !value.is_null())
            })
            .or_else(|| chunk.get("finish_reason"));
        if let Some(reason) = reason
            .and_then(serde_json::Value::as_str)
            .filter(|reason| !reason.is_empty())
        {
            self.finish = Some(reason.to_owned());
        }
        if let (Some(mut choice), Some(mut delta)) = (choice, delta) {
            if delta.keys().any(|key| key != "finish_reason") {
                delta.remove("finish_reason");
                choice.insert("delta".to_owned(), serde_json::Value::Object(delta));
                choice.insert("finish_reason".to_owned(), serde_json::Value::Null);
                let mut forward = chunk.clone();
                forward.insert(
                    "model".to_owned(),
                    serde_json::Value::String(self.model.clone()),
                );
                forward.insert("choices".to_owned(), serde_json::json!([choice]));
                forward.remove("usage");
                Self::emit(out, &serde_json::Value::Object(forward));
            }
        }
        if self.finish.is_some() && self.usage.is_some() {
            self.terminal(out);
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if self.complete {
            return out;
        }
        self.total = self.total.saturating_add(chunk.len());
        self.buffer.extend_from_slice(chunk);
        while !self.complete {
            let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') else {
                break;
            };
            let line: Vec<u8> = self.buffer.drain(..=newline).collect();
            self.handle(&line[..line.len() - 1], &mut out);
        }
        if !self.complete && (self.buffer.len() > MAX_LINE_BYTES || self.total > MAX_STREAM_BYTES) {
            self.fail(&mut out);
        }
        out
    }

    fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.complete && !self.buffer.iter().all(u8::is_ascii_whitespace) {
            let line = std::mem::take(&mut self.buffer);
            self.handle(&line, &mut out);
        }
        if !self.complete {
            if self.finish.is_some() {
                self.terminal(&mut out);
            } else {
                self.fail(&mut out);
            }
        }
        out
    }
}

fn json_response(status: u16, body: &serde_json::Value) -> reqwest::Response {
    let mut response = axum::http::Response::new(reqwest::Body::from(body.to_string()));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    reqwest::Response::from(response)
}

/// The first non-ignored event among the complete lines of `head` (and its
/// trailing partial line when the stream ended): `Some(Ok(()))` for a chunk or
/// the end, `Some(Err(…))` for an error.
fn first_event(head: &[u8], drained: bool) -> Option<Result<(), (u16, String)>> {
    let mut lines: Vec<&[u8]> = head.split(|byte| *byte == b'\n').collect();
    if !drained {
        lines.pop();
    }
    for line in lines {
        match parse_line(line) {
            Event::Ignore => continue,
            Event::Error(status, message) => return Some(Err((status, message))),
            Event::Done | Event::Chunk(_) => return Some(Ok(())),
        }
    }
    None
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// Legacy `collectCompletion`: the translated stream folded into one
/// `chat.completion`, or the error status it ended with.
fn fold(sse: &[u8], model: &str, fallback_id: &str, now: Duration) -> (u16, serde_json::Value) {
    let invalid = |message: &str| (502, error_frame(502, message));
    let text = String::from_utf8_lossy(sse);
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut finish: Option<String> = None;
    let mut id = fallback_id.to_owned();
    let mut created = serde_json::Value::from(now.as_secs());
    let mut usage: Option<serde_json::Value> = None;
    let mut done = false;
    let mut tools: std::collections::BTreeMap<u64, serde_json::Value> =
        std::collections::BTreeMap::new();
    for line in text.split('\n') {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" {
            done = true;
            break;
        }
        let Ok(serde_json::Value::Object(chunk)) = serde_json::from_str::<serde_json::Value>(data)
        else {
            return invalid("Qoder CN returned invalid completion data");
        };
        if let Some(error) = chunk.get("error").filter(|value| truthy(value)) {
            let status = error
                .get("status")
                .and_then(serde_json::Value::as_u64)
                .filter(|status| (400..=599).contains(status))
                .and_then(|status| u16::try_from(status).ok())
                .unwrap_or(502);
            return (
                status,
                error_frame(status, "Qoder CN streaming completion failed"),
            );
        }
        if let Some(value) = chunk.get("id").and_then(serde_json::Value::as_str) {
            id = value.to_owned();
        }
        if let Some(value) = chunk.get("created").filter(|value| value.is_number()) {
            created = value.clone();
        }
        if let Some(value) = chunk.get("usage").filter(|value| value.is_object()) {
            usage = Some(value.clone());
        }
        let choice = chunk
            .get("choices")
            .and_then(serde_json::Value::as_array)
            .and_then(|choices| choices.first())
            .filter(|choice| choice.is_object());
        let delta = choice
            .and_then(|choice| choice.get("delta"))
            .filter(|delta| delta.is_object());
        if let Some(text) = delta
            .and_then(|delta| delta.get("content"))
            .and_then(serde_json::Value::as_str)
        {
            content.push_str(text);
        }
        if let Some(text) = delta
            .and_then(|delta| delta.get("reasoning_content"))
            .and_then(serde_json::Value::as_str)
        {
            reasoning.push_str(text);
        }
        if let Some(reason) = choice
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(serde_json::Value::as_str)
        {
            finish = Some(reason.to_owned());
        }
        if let Some(calls) = delta
            .and_then(|delta| delta.get("tool_calls"))
            .and_then(serde_json::Value::as_array)
        {
            for call in calls {
                let Some(index) = call
                    .get("index")
                    .and_then(serde_json::Value::as_u64)
                    .filter(|index| *index <= 127)
                else {
                    return invalid("Qoder CN returned an invalid tool call");
                };
                let entry = tools.entry(index).or_insert_with(
                    || serde_json::json!({"type":"function","function":{"name":"","arguments":""}}),
                );
                if let Some(value) = call.get("id").and_then(serde_json::Value::as_str) {
                    entry["id"] = serde_json::json!(value);
                }
                if let Some(function) = call.get("function").filter(|value| value.is_object()) {
                    for key in ["name", "arguments"] {
                        if let Some(part) = function.get(key).and_then(serde_json::Value::as_str) {
                            let joined =
                                format!("{}{part}", entry["function"][key].as_str().unwrap_or(""));
                            entry["function"][key] = serde_json::Value::String(joined);
                        }
                    }
                }
            }
        }
    }
    let Some(finish) = finish.filter(|_| done) else {
        return invalid("Qoder CN completion ended without a finish");
    };
    let mut message = serde_json::json!({
        "role": "assistant",
        "content": if content.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(content) },
    });
    if !reasoning.is_empty() {
        message["reasoning_content"] = serde_json::Value::String(reasoning);
    }
    if !tools.is_empty() {
        let calls: Vec<serde_json::Value> = tools.into_values().collect();
        if calls.iter().any(|call| {
            call.get("id")
                .and_then(serde_json::Value::as_str)
                .is_none_or(str::is_empty)
                || call["function"]["name"].as_str().is_none_or(str::is_empty)
        }) {
            return invalid("Qoder CN returned an incomplete tool call");
        }
        message["tool_calls"] = serde_json::Value::Array(calls);
    }
    let mut completion = serde_json::json!({
        "id": id,
        "object": "chat.completion",
        "created": created,
        "model": model,
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
    });
    if let Some(usage) = usage {
        completion["usage"] = usage;
    }
    (200, completion)
}

/// The OpenAI answer of a successful CN response: the envelope stream
/// translated (`fold` false) or folded into one completion.
pub(crate) async fn translate_response(
    response: reqwest::Response,
    model: &str,
    fold_completion: bool,
) -> reqwest::Response {
    let now = unix_now();
    let mut upstream = response.bytes_stream();
    let mut head: Vec<u8> = Vec::new();
    let mut drained = false;
    let first_failed = || json_response(502, &error_frame(502, "Qoder CN first SSE frame failed"));
    loop {
        match first_event(&head, false) {
            Some(Err((status, message))) => {
                return json_response(status, &error_frame(status, &message))
            }
            Some(Ok(())) => break,
            None => {}
        }
        if head.len() > MAX_LINE_BYTES {
            return first_failed();
        }
        match upstream.next().await {
            Some(Ok(chunk)) => head.extend_from_slice(&chunk),
            Some(Err(_)) => return first_failed(),
            None => {
                drained = true;
                match first_event(&head, true) {
                    Some(Err((status, message))) => {
                        return json_response(status, &error_frame(status, &message))
                    }
                    Some(Ok(())) => break,
                    None => return first_failed(),
                }
            }
        }
    }
    let mut translator = Translator::new(model, now);
    let mut first = translator.push(&head);
    if drained {
        first.extend(translator.finish());
    }
    if fold_completion {
        let mut collected = first;
        while !translator.complete {
            match upstream.next().await {
                Some(Ok(chunk)) => collected.extend(translator.push(&chunk)),
                Some(Err(_)) => {
                    let mut out = Vec::new();
                    translator.fail(&mut out);
                    collected.extend(out);
                }
                None => collected.extend(translator.finish()),
            }
        }
        let fallback_id = match crate::request_uuid_v4() {
            Ok(uuid) => format!("chatcmpl-qoder-cn-{uuid}"),
            Err(()) => format!("chatcmpl-qoder-cn-{}", now.as_millis()),
        };
        let (status, body) = fold(&collected, model, &fallback_id, now);
        return json_response(status, &body);
    }
    type Item = Result<bytes::Bytes, std::io::Error>;
    let initial = futures_util::stream::iter([Ok::<_, std::io::Error>(bytes::Bytes::from(first))]);
    let rest = futures_util::stream::unfold(Some((translator, upstream)), |current| async move {
        let (mut translator, mut upstream) = current?;
        loop {
            if translator.complete {
                return None;
            }
            let out = match upstream.next().await {
                Some(Ok(chunk)) => translator.push(&chunk),
                Some(Err(_)) => {
                    let mut out = Vec::new();
                    translator.fail(&mut out);
                    out
                }
                None => translator.finish(),
            };
            if !out.is_empty() {
                let item: Item = Ok(bytes::Bytes::from(out));
                return Some((item, Some((translator, upstream))));
            }
        }
    });
    let mut translated = axum::http::Response::new(reqwest::Body::wrap_stream(initial.chain(rest)));
    let headers = translated.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    reqwest::Response::from(translated)
}

// ── Catalog, PAT exchange and attachments ──

type Catalog = Arc<HashMap<String, serde_json::Value>>;
type CatalogCache = HashMap<String, (Instant, Catalog)>;
static CATALOGS: LazyLock<Mutex<CatalogCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));
type PatCache = HashMap<String, (Instant, (String, String))>;
static PATS: LazyLock<Mutex<PatCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn sha256_hex(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            hash.update(b"\0");
        }
        hash.update(part.as_bytes());
    }
    hex::encode(hash.finalize())
}

fn remember<V>(
    cache: &Mutex<HashMap<String, (Instant, V)>>,
    key: String,
    expires: Instant,
    value: V,
) {
    if let Ok(mut cache) = cache.lock() {
        let now = Instant::now();
        cache.retain(|_, (expiry, _)| *expiry > now);
        if cache.len() >= MAX_CACHE_ENTRIES {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, (expiry, _))| *expiry)
                .map(|(key, _)| key.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(key, (expires, value));
    }
}

async fn read_bounded(response: reqwest::Response, limit: usize) -> Result<Vec<u8>, ()> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ())?;
        if body.len() + chunk.len() > limit {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn endpoint(upstream: &url::Url, path: &str) -> url::Url {
    let mut url = upstream.clone();
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    url
}

/// Legacy `ModelConfigSchema` of one catalog entry.
fn valid_model_config(config: &serde_json::Value) -> bool {
    let Some(object) = config.as_object() else {
        return false;
    };
    let optional =
        |key: &str, check: fn(&serde_json::Value) -> bool| object.get(key).is_none_or(check);
    object
        .get("key")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| (1..=128).contains(&key.len()))
        && optional("display_name", |value| {
            value.as_str().is_some_and(|name| name.len() <= 256)
        })
        && optional("enable", serde_json::Value::is_boolean)
        && optional("max_input_tokens", |value| {
            value.as_f64().is_some_and(|count| count >= 0.0)
        })
        && optional("max_output_tokens", |value| {
            value.as_f64().is_some_and(|count| count >= 0.0)
        })
        && optional("is_vl", serde_json::Value::is_boolean)
        && optional("is_reasoning", serde_json::Value::is_boolean)
}

/// Legacy `fetchCatalog`: the account's signed `/model/list` chat models.
async fn fetch_catalog(
    client: &reqwest::Client,
    upstream: &url::Url,
    credential: &Credential<'_>,
) -> Result<Catalog, ()> {
    let url = endpoint(upstream, MODEL_LIST_PATH);
    let headers = cosy_headers(b"", &url, credential).map_err(|_| ())?;
    let response = client
        .get(url)
        .headers(headers)
        .header(axum::http::header::ACCEPT, "application/json")
        .header(axum::http::header::ACCEPT_ENCODING, "identity")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| ())?;
    if !response.status().is_success() {
        return Err(());
    }
    let body = read_bounded(response, 2 * 1024 * 1024).await?;
    let value: serde_json::Value = serde_json::from_slice(&body).map_err(|_| ())?;
    let chat = value
        .get("chat")
        .and_then(serde_json::Value::as_array)
        .filter(|chat| chat.len() <= 256 && !chat.is_empty())
        .ok_or(())?;
    let mut catalog = HashMap::new();
    for config in chat {
        if !valid_model_config(config) {
            return Err(());
        }
        let key = config["key"].as_str().unwrap_or_default().to_owned();
        if catalog.insert(key, config.clone()).is_some() {
            return Err(());
        }
    }
    Ok(Arc::new(catalog))
}

/// Legacy `getQoderCnModelConfig`: the exact upstream block of a model, the
/// catalog refetched once when the cached one lacks it.
async fn model_config(
    client: &reqwest::Client,
    upstream: &url::Url,
    credential: &Credential<'_>,
    model_key: &str,
) -> Result<serde_json::Value, ()> {
    let key = sha256_hex(&["qoder-cn", credential.user_id, credential.auth_token]);
    let cached = CATALOGS.lock().ok().and_then(|cache| {
        cache
            .get(&key)
            .filter(|(expiry, _)| *expiry > Instant::now())
            .map(|(_, catalog)| catalog.clone())
    });
    if let Some(config) = cached.as_ref().and_then(|catalog| catalog.get(model_key)) {
        return Ok(config.clone());
    }
    let catalog = fetch_catalog(client, upstream, credential).await?;
    remember(
        &CATALOGS,
        key,
        Instant::now() + CATALOG_TTL,
        catalog.clone(),
    );
    catalog.get(model_key).cloned().ok_or(())
}

/// Legacy `exchangePat`: the job token and user id of a CN personal access
/// token, cached until shortly before the job token expires.
async fn exchange_pat(client: &reqwest::Client, pat: &str) -> Result<(String, String), ()> {
    if !pat.starts_with("pt-")
        || pat.len() > 16 * 1024
        || !pat.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
    {
        return Err(());
    }
    let key = sha256_hex(&[pat]);
    if let Some((token, user)) = PATS.lock().ok().and_then(|cache| {
        cache
            .get(&key)
            .filter(|(expiry, _)| *expiry > Instant::now())
            .map(|(_, pair)| pair.clone())
    }) {
        return Ok((token, user));
    }
    let response = client
        .post(PAT_EXCHANGE_URL)
        .header(axum::http::header::ACCEPT, "application/json")
        .header(axum::http::header::USER_AGENT, "qodercli/1.0.0")
        .header("cosy-version", "1.0.0")
        .header("cosy-clienttype", "5")
        .json(&serde_json::json!({"personal_token": pat}))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| ())?;
    if !response.status().is_success() {
        return Err(());
    }
    let exchanged: serde_json::Value =
        serde_json::from_slice(&read_bounded(response, 64 * 1024).await?).map_err(|_| ())?;
    let token = exchanged
        .get("token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| token.starts_with("jt-") && token.len() <= 16 * 1024)
        .ok_or(())?
        .to_owned();
    let expires_in = match exchanged.get("expires_in") {
        None => None,
        Some(value) => Some(
            value
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0)
                .ok_or(())?,
        ),
    };
    let profile = client
        .get(PAT_USERINFO_URL)
        .header(axum::http::header::ACCEPT, "application/json")
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(axum::http::header::USER_AGENT, "qodercli/1.0.0")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| ())?;
    if !profile.status().is_success() {
        return Err(());
    }
    let profile: serde_json::Value =
        serde_json::from_slice(&read_bounded(profile, 64 * 1024).await?).map_err(|_| ())?;
    let user = ["id", "userId", "user_id"]
        .iter()
        .filter_map(|key| profile.get(*key).and_then(serde_json::Value::as_str))
        .find(|user| (1..=256).contains(&user.len()))
        .ok_or(())?
        .to_owned();
    let ttl_ms = expires_in.map_or(PAT_DEFAULT_TTL_MS, |seconds| {
        ((seconds * 1000.0) as u64).min(PAT_DEFAULT_TTL_MS)
    });
    let cache_ttl = ttl_ms - (5 * 60 * 1000).min(ttl_ms / 10);
    remember(
        &PATS,
        key,
        Instant::now() + Duration::from_millis(cache_ttl),
        (token.clone(), user.clone()),
    );
    Ok((token, user))
}

/// Legacy `decodeImageDataUri`: a canonical Base64 image of a supported type.
fn decode_image(data_uri: &str) -> Result<(Vec<u8>, String, &'static str), ()> {
    let rest = data_uri
        .get(..5)
        .filter(|prefix| prefix.eq_ignore_ascii_case("data:"))
        .and_then(|_| data_uri.get(5..))
        .ok_or(())?;
    let lower = rest.to_ascii_lowercase();
    let at = lower.find(";base64,").ok_or(())?;
    let media = lower[..at].to_owned();
    let data = rest.get(at + 8..).ok_or(())?;
    let subtype = media.strip_prefix("image/").ok_or(())?;
    if subtype.is_empty()
        || !subtype.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'+' | b'-')
        })
    {
        return Err(());
    }
    let body = data.trim_end_matches('=');
    if data.len() - body.len() > 2
        || body.is_empty()
        || !body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
    {
        return Err(());
    }
    let extension = match media.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => return Err(()),
    };
    if data.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 + 4 {
        return Err(());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| ())?;
    if bytes.is_empty()
        || bytes.len() > MAX_IMAGE_BYTES
        || base64::engine::general_purpose::STANDARD.encode(&bytes) != data
    {
        return Err(());
    }
    Ok((bytes, media, extension))
}

/// Legacy `readUploadResult`: the HTTPS URL of the uploaded image.
fn upload_url(value: &serde_json::Value) -> Option<String> {
    let outer = value.as_object()?;
    let mut result = outer
        .get("result")
        .filter(|value| value.is_object())
        .unwrap_or(value)
        .clone();
    if let Some(serde_json::Value::String(body)) = outer.get("body") {
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(body) {
            if parsed.is_object() {
                result = parsed;
            }
        }
    }
    let candidates = [
        result.get("imageUrls"),
        result.get("image_urls"),
        result.get("imageUrl"),
        result.get("image_url"),
        result.get("url"),
        result.get("ossUrl"),
        result.get("oss_url"),
        outer.get("imageUrls"),
        outer.get("image_urls"),
        outer.get("imageUrl"),
        outer.get("image_url"),
        outer.get("url"),
    ];
    for candidate in candidates.into_iter().flatten() {
        let value = match candidate {
            serde_json::Value::Array(values) => values.first(),
            other => Some(other),
        };
        if let Some(serde_json::Value::String(url)) = value {
            return (url.len() <= 8192 && https_url(url)).then(|| url.clone());
        }
    }
    None
}

/// Legacy `uploadImage`: one signed multipart PUT of an inline image.
async fn upload_image(
    client: &reqwest::Client,
    upstream: &url::Url,
    credential: &Credential<'_>,
    data_uri: &str,
) -> Result<String, Failure> {
    let input = failure(400, "Qoder CN attachment preparation failed");
    let upstream_failure = failure(502, "Qoder CN attachment preparation failed");
    let (bytes, media, extension) = decode_image(data_uri).map_err(|()| input)?;
    let boundary = format!("----OmniRouteQoder{}", uuid()?.replace('-', ""));
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"image.{extension}\"\r\nContent-Type: {media}\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let mut url = endpoint(upstream, UPLOAD_PATH);
    url.set_query(Some(&format!("request_id={}", uuid()?)));
    let headers = cosy_headers(&body, &url, credential).map_err(|_| upstream_failure.clone())?;
    let response = client
        .put(url)
        .headers(headers)
        .header(axum::http::header::ACCEPT, "application/json")
        .header(
            axum::http::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header(axum::http::header::ACCEPT_ENCODING, "identity")
        .header("ai-client-timestamp", unix_now().as_secs().to_string())
        .body(body)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|_| upstream_failure.clone())?;
    if !response.status().is_success() {
        return Err(upstream_failure);
    }
    let body = read_bounded(response, 64 * 1024)
        .await
        .map_err(|()| upstream_failure.clone())?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| upstream_failure.clone())?;
    upload_url(&value).ok_or(upstream_failure)
}

/// Legacy `rewriteQoderCnAttachments`: inline images uploaded once per
/// request, HTTPS images kept, every other attachment refused.
async fn rewrite_attachments(
    client: &reqwest::Client,
    upstream: &url::Url,
    credential: &Credential<'_>,
    body: &mut serde_json::Value,
) -> Result<(), Failure> {
    let input = failure(400, "Qoder CN attachment preparation failed");
    let Some(messages) = body
        .get_mut("messages")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return Ok(());
    };
    let mut uploaded: HashMap<String, String> = HashMap::new();
    for message in messages.iter_mut() {
        let Some(parts) = message
            .get_mut("content")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        for part in parts.iter_mut() {
            if !part.is_object() {
                return Err(input);
            }
            let kind = part.get("type").and_then(serde_json::Value::as_str);
            if kind == Some("text") {
                continue;
            }
            let source = match kind {
                Some("image_url") => match part.get("image_url") {
                    Some(serde_json::Value::String(url)) => Some(url.clone()),
                    Some(image) => image
                        .get("url")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    None => None,
                },
                Some("image") => {
                    let image = part.get("source");
                    match image
                        .and_then(|image| image.get("type"))
                        .and_then(serde_json::Value::as_str)
                    {
                        Some("base64") => image
                            .and_then(|image| image.get("data"))
                            .and_then(serde_json::Value::as_str)
                            .map(|data| {
                                let media = image
                                    .and_then(|image| image.get("media_type"))
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or("image/png");
                                format!("data:{media};base64,{data}")
                            }),
                        Some("url") => image
                            .and_then(|image| image.get("url"))
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                        _ => None,
                    }
                }
                _ => None,
            };
            let source = source.ok_or(input.clone())?;
            let url = if source.starts_with("data:") {
                let key = sha256_hex(&[source.as_str()]);
                match uploaded.get(&key) {
                    Some(url) => url.clone(),
                    None => {
                        let url = upload_image(client, upstream, credential, &source).await?;
                        uploaded.insert(key, url.clone());
                        url
                    }
                }
            } else if source.len() <= 8192 && https_url(&source) {
                source
            } else {
                return Err(input);
            };
            *part = serde_json::json!({"type":"image_url","image_url":{"url":url}});
        }
    }
    Ok(())
}

// ── The request path ──

/// A CN chat request ready to send: the encoded body, its signed headers and
/// the model label of the answer.
pub(crate) struct Prepared {
    pub(crate) body: Vec<u8>,
    pub(crate) headers: HeaderMap,
    pub(crate) model: String,
    pub(crate) fold: bool,
}

/// Legacy `QoderCnExecutor.execute` up to the chat POST.
pub(crate) async fn prepare(
    client: &reqwest::Client,
    upstream: &url::Url,
    authorization: &str,
    account: &Account,
    payload: &[u8],
    model: &str,
) -> Result<Prepared, Failure> {
    let token = authorization
        .strip_prefix("Bearer ")
        .unwrap_or(authorization)
        .trim();
    if token.is_empty() {
        return Err(failure(401, "Qoder CN credentials are required"));
    }
    let model_key = model.strip_prefix("qoder-cn/").unwrap_or(model);
    if model_key.is_empty() || model_key.contains('/') || model_key.len() > 128 {
        return Err(failure(400, "Qoder CN model is invalid"));
    }
    let mut body: serde_json::Value = serde_json::from_slice(payload)
        .map_err(|_| failure(400, "Qoder CN chat request is unsupported or invalid"))?;
    let fold = body.get("stream").and_then(serde_json::Value::as_bool) != Some(true);
    let (auth_token, user_id) = if token.starts_with("pt-") {
        exchange_pat(client, token)
            .await
            .map_err(|()| failure(401, "Qoder CN PAT exchange failed"))?
    } else {
        let user = account
            .user_id
            .clone()
            .ok_or(failure(401, "Qoder CN account requires re-login"))?;
        (token.to_owned(), user)
    };
    let credential = Credential {
        auth_token: &auth_token,
        user_id: &user_id,
        machine_id: account.machine_id.as_deref(),
        email: account.email.as_deref(),
    };
    let config = model_config(client, upstream, &credential, model_key)
        .await
        .map_err(|()| failure(502, "Qoder CN model catalog is unavailable"))?;
    rewrite_attachments(client, upstream, &credential, &mut body).await?;
    let unsupported = failure(400, "Qoder CN chat request is unsupported or invalid");
    let ids = RequestIds {
        request_id: uuid()?,
        business_id: uuid()?,
        now_ms: u64::try_from(unix_now().as_millis()).unwrap_or(u64::MAX),
    };
    let request = build_request(model_key, &body, &config, &user_id, &ids)
        .map_err(|_| unsupported.clone())?;
    let plaintext = serde_json::to_vec(&request).map_err(|_| unsupported.clone())?;
    let encoded = encode_body(&plaintext).map_err(|_| unsupported.clone())?;
    let mut headers = cosy_headers(&encoded, upstream, &credential)?;
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        axum::http::header::ACCEPT,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    headers.insert(
        axum::http::header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    headers.insert(
        HeaderName::from_static("x-model-key"),
        HeaderValue::from_str(model_key).map_err(|_| unsupported.clone())?,
    );
    let source = config
        .get("source")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("system");
    headers.insert(
        HeaderName::from_static("x-model-source"),
        HeaderValue::from_str(source).map_err(|_| unsupported)?,
    );
    Ok(Prepared {
        body: encoded,
        headers,
        model: format!("qoder-cn/{model_key}"),
        fold,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> serde_json::Value {
        serde_json::from_str(include_str!("qoder_oracle.json")).unwrap()
    }

    /// The pinned uuid of the oracle's n-th `randomUUID` call.
    fn pinned_uuid(counter: u64) -> String {
        format!("00000000-0000-4000-8000-{counter:012x}")
    }

    #[test]
    fn encoding_matches_the_legacy_transform() {
        for case in oracle()["encode"].as_array().unwrap() {
            let plain = case["plain"].as_str().unwrap();
            let encoded = encode_body(plain.as_bytes()).unwrap();
            assert_eq!(
                String::from_utf8(encoded).unwrap(),
                case["encoded"].as_str().unwrap(),
                "{plain}"
            );
        }
    }

    #[test]
    fn rsa_operation_matches_node_public_encrypt() {
        let oracle = oracle();
        let block = hex::decode(oracle["rsaRaw"]["block"].as_str().unwrap()).unwrap();
        assert_eq!(
            hex::encode(rsa_raw(&block)),
            oracle["rsaRaw"]["encrypted"].as_str().unwrap()
        );
        let wrapped = base64::engine::general_purpose::STANDARD
            .decode(rsa_wrap(b"0123456789abcdef").unwrap())
            .unwrap();
        assert_eq!(wrapped.len(), 128);
    }

    #[test]
    fn cosy_headers_match_the_legacy_signature() {
        for case in oracle()["signing"].as_array().unwrap() {
            let expected = case["headers"].as_object().unwrap();
            let credential = &case["credential"];
            let machine = credential["machineId"].as_str();
            let mut counter = 0;
            let mut next = || {
                counter += 1;
                pinned_uuid(counter)
            };
            let key_source = next();
            let mut aes_key = [0_u8; 16];
            aes_key.copy_from_slice(&key_source.as_bytes()[..16]);
            let request_id = next();
            let machine_id = machine.map_or_else(&mut next, str::to_owned);
            let entropy = Entropy {
                aes_key,
                request_id,
                machine_id,
                x_request_id: next(),
                timestamp: expected["Cosy-Date"].as_str().unwrap().parse().unwrap(),
            };
            let url = url::Url::parse(case["url"].as_str().unwrap()).unwrap();
            let headers = cosy_headers_with(
                case["body"].as_str().unwrap().as_bytes(),
                &url,
                &Credential {
                    auth_token: credential["authToken"].as_str().unwrap(),
                    user_id: credential["userId"].as_str().unwrap(),
                    machine_id: machine,
                    email: credential["email"].as_str(),
                },
                &entropy,
                expected["Cosy-Key"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(headers.len(), expected.len());
            for (name, value) in headers {
                let legacy = expected
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.as_str().unwrap())
                    .unwrap();
                assert_eq!(value, legacy, "{name}");
            }
        }
        let foreign = url::Url::parse("https://gateway.qoder.com/algo/api/v2/model/list").unwrap();
        assert!(signing_target(&foreign).is_none());
        let loopback = url::Url::parse("http://127.0.0.1:9/algo/api/v2/model/list").unwrap();
        assert!(signing_target(&loopback).is_some());
    }

    #[test]
    fn agent_chat_requests_match_the_legacy_builder() {
        let oracle = oracle();
        for (index, case) in oracle["requests"].as_array().unwrap().iter().enumerate() {
            let expected = &case["payload"];
            let ids = RequestIds {
                request_id: pinned_uuid(1),
                business_id: pinned_uuid(2),
                now_ms: expected["business"]["begin_at"].as_u64().unwrap(),
            };
            let mut payload =
                build_request("qmodel", &case["body"], &case["config"], "user-1", &ids).unwrap();
            let mut expected = expected.clone();
            // The record id hashes message keys in a fixed order; requests
            // whose messages carry only role and content hash identically.
            let has_extras = case["body"]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message.as_object().unwrap().len() > 2)
                || case["body"].get("tools").is_some();
            if has_extras {
                for key in ["request_set_id", "chat_record_id"] {
                    payload[key] = serde_json::Value::Null;
                    expected[key] = serde_json::Value::Null;
                }
            }
            assert_eq!(payload, expected, "request {index}");
        }
        for case in oracle["requestErrors"].as_array().unwrap() {
            let ids = RequestIds {
                request_id: String::new(),
                business_id: String::new(),
                now_ms: 0,
            };
            let config = &oracle["requests"][1]["config"];
            let result = build_request("qmodel", &case["body"], config, "user-1", &ids);
            assert_eq!(result.err(), case["error"].as_str(), "{}", case["body"]);
        }
    }

    fn translate(input: &str, fold_completion: bool) -> (u16, String) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let response = reqwest::Response::from(axum::http::Response::new(reqwest::Body::from(
                input.to_owned(),
            )));
            let translated = translate_response(response, "qoder-cn/qmodel", fold_completion).await;
            let status = translated.status().as_u16();
            (status, translated.text().await.unwrap())
        })
    }

    fn frames(text: &str) -> Vec<serde_json::Value> {
        text.split("\n\n")
            .filter_map(|frame| frame.strip_prefix("data: "))
            .map(|data| {
                if data == "[DONE]" {
                    serde_json::json!("[DONE]")
                } else {
                    serde_json::from_str(data).unwrap()
                }
            })
            .collect()
    }

    #[test]
    fn envelope_stream_matches_the_legacy_translation() {
        for (name, case) in oracle()["translated"].as_object().unwrap() {
            let Some(input) = case["input"].as_str() else {
                continue;
            };
            let (status, output) = translate(input, false);
            assert_eq!(
                u64::from(status),
                case["status"].as_u64().unwrap(),
                "{name}"
            );
            let expected = case["output"].as_str().unwrap();
            if status == 200 {
                assert_eq!(frames(&output), frames(expected), "{name}");
            } else {
                let actual: serde_json::Value = serde_json::from_str(&output).unwrap();
                assert_eq!(
                    actual,
                    serde_json::from_str::<serde_json::Value>(expected).unwrap(),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn folded_completions_match_the_legacy_collector() {
        let oracle = oracle();
        for name in ["folded", "foldedTools", "foldedNoFinish"] {
            let case = &oracle["executions"][name];
            let input = oracle["translated"][match name {
                "folded" => "text",
                "foldedTools" => "reasoningAndTools",
                _ => "noFinish",
            }]["input"]
                .as_str()
                .unwrap();
            let (status, output) = translate(input, true);
            assert_eq!(
                u64::from(status),
                case["status"].as_u64().unwrap(),
                "{name}"
            );
            let actual: serde_json::Value = serde_json::from_str(&output).unwrap();
            let expected: serde_json::Value =
                serde_json::from_str(case["output"].as_str().unwrap()).unwrap();
            assert_eq!(actual, expected, "{name}");
        }
        let expected_headers = oracle["executions"]["folded"]["headers"]
            .as_object()
            .unwrap();
        assert_eq!(expected_headers["X-Model-Source"], "system");
        assert_eq!(expected_headers["Accept-Encoding"], "identity");
    }

    #[test]
    fn attachments_and_sessions_follow_the_legacy_rules() {
        assert!(decode_image("data:image/png;base64,iVBORw0KGgo=").is_ok());
        assert!(decode_image("data:image/svg+xml;base64,PHN2Zz4=").is_err());
        assert!(decode_image("data:image/png;base64,iVBORw0KGgo").is_err());
        assert_eq!(
            upload_url(
                &serde_json::json!({"body":"{\"imageUrls\":[\"https://cdn.example.com/a.png\"]}"})
            ),
            Some("https://cdn.example.com/a.png".to_owned())
        );
        assert_eq!(
            upload_url(&serde_json::json!({"url":"http://cdn.example.com/a.png"})),
            None
        );
        let account = Account::from_session(
            &serde_json::json!({"qoderCn":{"userId":"u","machineId":"","email":"e@example.com"}}),
        );
        assert_eq!(account.user_id.as_deref(), Some("u"));
        assert_eq!(account.machine_id, None);
        assert_eq!(account.email.as_deref(), Some("e@example.com"));
    }
}
