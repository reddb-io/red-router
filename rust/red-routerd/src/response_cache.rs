//! The pure rules of the legacy exact-match response cache: the cache
//! signature and generation contract (`open-sse/services/cache/generationContract.ts`,
//! `generateSignature` in `src/lib/semanticCache.ts`), the request cache
//! directives (`open-sse/services/cache/requestPolicy.ts`) and the
//! cacheability and truncation checks.
//!
//! A signature is the SHA-256 of the JavaScript `JSON.stringify` of a
//! canonical (sorted-key) value, so numbers are written as JavaScript writes
//! them. Content parts are serialized canonically too; the legacy kept their
//! insertion order, which only matters for entries the legacy store held, and
//! those are not migrated. Pinned to `response_cache_oracle.json`, generated
//! from the legacy modules.

use axum::http::HeaderMap;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Older entries cannot prove which generation parameters produced them.
pub(crate) const CACHE_SIGNATURE_VERSION: u64 = 2;

/// Parameters whose values decide whether a cached answer satisfies a
/// request (legacy `GENERATION_FIELDS`).
const GENERATION_FIELDS: [&str; 41] = [
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "functions",
    "function_call",
    "response_format",
    "reasoning",
    "reasoning_effort",
    "thinking",
    "output_config",
    "max_tokens",
    "max_completion_tokens",
    "max_output_tokens",
    "top_k",
    "seed",
    "stop",
    "stop_sequences",
    "frequency_penalty",
    "presence_penalty",
    "repetition_penalty",
    "logit_bias",
    "n",
    "best_of",
    "logprobs",
    "top_logprobs",
    "text",
    "verbosity",
    "modalities",
    "audio",
    "prediction",
    "instructions",
    "system",
    "options",
    "chat_template_kwargs",
    "generationConfig",
    "generation_config",
    "extra_body",
    "provider_options",
    "response_schema",
    "response_mime_type",
    "web_search_options",
];

const TRUNCATED_FINISH_REASONS: [&str; 3] = ["length", "max_tokens", "pause_turn"];
const NON_REUSABLE_STATUSES: [&str; 4] = ["incomplete", "failed", "cancelled", "canceled"];
const NON_REUSABLE_TYPES: [&str; 4] = [
    "response.incomplete",
    "response.failed",
    "response.cancelled",
    "response.canceled",
];

fn js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(js_whitespace)
}

/// JavaScript `Number.prototype.toString()` for a finite number.
fn js_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    if (1e-6..1e21).contains(&value.abs()) {
        return format!("{value}");
    }
    let text = format!("{value:e}");
    let (mantissa, exponent) = text.split_once('e').expect("exponent form");
    let exponent: i32 = exponent.parse().expect("exponent");
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{}", exponent.abs())
}

/// `JSON.stringify(canonicalCacheValue(value))`: object keys sorted by
/// UTF-16 code units, as `Array.prototype.sort` orders them.
fn canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Number(number) => match (number.as_i64(), number.as_u64()) {
            (Some(value), _) => out.push_str(&value.to_string()),
            (_, Some(value)) => out.push_str(&value.to_string()),
            _ => out.push_str(&js_number(number.as_f64().unwrap_or_default())),
        },
        Value::String(text) => out.push_str(&Value::from(text.as_str()).to_string()),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(object) => {
            // Sorted, then re-created by `Object.fromEntries`, which lists
            // array-index keys first in numeric order.
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort_by(
                |left, right| match (array_index(left), array_index(right)) {
                    (Some(left), Some(right)) => left.cmp(&right),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => left.encode_utf16().cmp(right.encode_utf16()),
                },
            );
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push(':');
                canonical_json(&object[key], out);
            }
            out.push('}');
        }
    }
}

/// A JavaScript array index key: a canonical decimal below 2^32 - 1.
fn array_index(key: &str) -> Option<u32> {
    let value: u32 = key.parse().ok()?;
    (value != u32::MAX && value.to_string() == key).then_some(value)
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

/// Legacy `outputContractOf`: the generation parameters of a body, with the
/// legacy `toolChoice`, `responseFormat` and `text_format` aliases; `None`
/// when it has none.
pub(crate) fn output_contract_of(body: &Value) -> Option<Map<String, Value>> {
    let input = body.as_object()?;
    let mut contract = Map::new();
    for field in GENERATION_FIELDS {
        if let Some(value) = present(input.get(field)) {
            contract.insert(field.to_owned(), value.clone());
        }
    }
    if let Some(value) = present(contract.get("tool_choice")).cloned() {
        contract.insert("toolChoice".to_owned(), value);
    }
    if let Some(value) = present(contract.get("response_format")).cloned() {
        contract.insert("responseFormat".to_owned(), value);
    }
    if let Some(format) = input
        .get("text")
        .and_then(Value::as_object)
        .and_then(|text| present(text.get("format")))
    {
        contract.insert("text_format".to_owned(), format.clone());
    }
    (!contract.is_empty()).then_some(contract)
}

/// Legacy `normalizeGenerationContract`: the aliases folded back into their
/// request fields.
pub(crate) fn normalize_generation_contract(
    value: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut normalized = value.cloned().unwrap_or_default();
    if let Some(value) = value {
        if let Some(choice) = present(value.get("toolChoice")) {
            normalized.insert("tool_choice".to_owned(), choice.clone());
        }
        if let Some(format) = present(value.get("responseFormat")) {
            normalized.insert("response_format".to_owned(), format.clone());
        }
        if let Some(format) = present(value.get("text_format")) {
            let mut text = normalized
                .get("text")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            text.insert("format".to_owned(), format.clone());
            normalized.insert("text".to_owned(), Value::Object(text));
        }
    }
    for alias in ["text_format", "toolChoice", "responseFormat"] {
        normalized.remove(alias);
    }
    normalized
}

/// Legacy `normalizeConversation` of `messages[]` or Responses `input[]`.
fn normalize_conversation(conversation: Option<&Value>) -> Value {
    match conversation {
        Some(Value::String(text)) => {
            serde_json::json!([{"role": "user", "content": text}])
        }
        Some(Value::Array(items)) => Value::Array(
            items
                .iter()
                .map(|item| {
                    let role = item
                        .get("role")
                        .and_then(Value::as_str)
                        .filter(|role| !js_trim(role).is_empty())
                        .unwrap_or("user");
                    let mut message = Map::new();
                    message.insert("role".to_owned(), role.into());
                    // `stringifyForSignature`; a missing content stays out.
                    if let Some(content) = item.as_object().and_then(|item| item.get("content")) {
                        let text = match content {
                            Value::String(text) => text.clone(),
                            other => {
                                let mut text = String::new();
                                canonical_json(other, &mut text);
                                text
                            }
                        };
                        message.insert("content".to_owned(), text.into());
                    }
                    Value::Object(message)
                })
                .collect(),
        ),
        _ => Value::Array(Vec::new()),
    }
}

/// Legacy `generateSignature(model, body.messages ?? body.input,
/// body.temperature, body.top_p, apiKeyId, outputContractOf(body))`: a
/// missing temperature reads as 0 and a missing `top_p` as 1, as the legacy
/// default parameters do; the key id is a plaintext prefix.
pub(crate) fn signature(model: &str, body: &Value, api_key_id: Option<&str>) -> String {
    let conversation = present(body.get("messages")).or_else(|| body.get("input"));
    let contract = output_contract_of(body);
    let mut canonical = Map::new();
    canonical.insert("version".to_owned(), CACHE_SIGNATURE_VERSION.into());
    canonical.insert("model".to_owned(), model.into());
    canonical.insert("messages".to_owned(), normalize_conversation(conversation));
    canonical.insert(
        "temperature".to_owned(),
        body.get("temperature").cloned().unwrap_or(Value::from(0)),
    );
    canonical.insert(
        "top_p".to_owned(),
        body.get("top_p").cloned().unwrap_or(Value::from(1)),
    );
    canonical.insert(
        "contract".to_owned(),
        Value::Object(normalize_generation_contract(contract.as_ref())),
    );
    let mut text = String::new();
    canonical_json(&Value::Object(canonical), &mut text);
    let digest = sha256_hex(&text);
    match api_key_id.filter(|id| !id.is_empty()) {
        Some(id) => format!("{id}.{digest}"),
        None => digest,
    }
}

/// Legacy `generationContractHash`, which partitions fuzzy candidates.
pub(crate) fn generation_contract_hash(body: &Value) -> String {
    let contract = output_contract_of(body);
    let canonical = serde_json::json!({
        "version": CACHE_SIGNATURE_VERSION,
        "temperature": body.get("temperature").cloned().unwrap_or(Value::Null),
        "top_p": body.get("top_p").cloned().unwrap_or(Value::Null),
        "contract": Value::Object(normalize_generation_contract(contract.as_ref())),
    });
    let mut text = String::new();
    canonical_json(&canonical, &mut text);
    sha256_hex(&text)
}

/// The Fetch `Headers.get` of a name: every value joined with `, `.
fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<&str> = headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

fn has_directive(value: Option<&str>, name: &str) -> bool {
    value
        .unwrap_or("")
        .to_lowercase()
        .split(',')
        .any(|item| js_trim(item).split('=').next() == Some(name))
}

/// Legacy `responseCacheBypassed`: the client asked for a fresh answer.
pub(crate) fn response_cache_bypassed(headers: &HeaderMap) -> bool {
    let control = header(headers, "cache-control");
    header(headers, "x-omniroute-no-cache").is_some_and(|value| value.to_lowercase() == "true")
        || has_directive(control.as_deref(), "no-cache")
        || has_directive(control.as_deref(), "no-store")
        || has_directive(header(headers, "pragma").as_deref(), "no-cache")
}

/// Legacy `responseCacheWriteDisabled`.
pub(crate) fn response_cache_write_disabled(headers: &HeaderMap) -> bool {
    response_cache_bypassed(headers)
        || header(headers, "x-omniroute-cache-no-store")
            .is_some_and(|value| value.to_lowercase() == "true")
}

/// Legacy `canUseLegacyResponseCache`: no caller namespace and no fuzzy-only
/// lookup.
pub(crate) fn can_use_exact_cache(headers: &HeaderMap) -> bool {
    header(headers, "x-omniroute-cache-key").is_none_or(|value| value.is_empty())
        && header(headers, "x-omniroute-cache-type")
            .is_none_or(|value| value.to_lowercase() != "semantic")
}

/// An explicit numeric `temperature: 0`; an omitted temperature is not
/// cached, since the provider default may not be deterministic.
fn deterministic(body: &Value) -> bool {
    body.get("temperature").and_then(Value::as_f64) == Some(0.0)
}

/// Legacy `isCacheableForRead`.
pub(crate) fn cacheable_for_read(body: &Value, headers: &HeaderMap) -> bool {
    !response_cache_bypassed(headers) && deterministic(body)
}

/// Legacy `isCacheableForWrite`.
pub(crate) fn cacheable_for_write(body: &Value, headers: &HeaderMap) -> bool {
    !response_cache_write_disabled(headers) && deterministic(body)
}

fn string_in(value: Option<&Value>, set: &[&str]) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|value| set.contains(&value))
}

/// Legacy `isTruncatedCompletion`: an answer cut short by the output limit,
/// paused for continuation, or an incomplete, failed or cancelled Responses
/// status, which must not be reused.
pub(crate) fn is_truncated_completion(response: &Value) -> bool {
    let Some(record) = response.as_object() else {
        return false;
    };
    let nested = record.get("response");
    if string_in(record.get("status"), &NON_REUSABLE_STATUSES)
        || string_in(
            nested.and_then(|nested| nested.get("status")),
            &NON_REUSABLE_STATUSES,
        )
        || string_in(record.get("type"), &NON_REUSABLE_TYPES)
    {
        return true;
    }
    if let Some(choices) = record.get("choices").and_then(Value::as_array) {
        if choices
            .iter()
            .any(|choice| string_in(choice.get("finish_reason"), &TRUNCATED_FINISH_REASONS))
        {
            return true;
        }
    }
    string_in(record.get("stop_reason"), &TRUNCATED_FINISH_REASONS)
}

/// Legacy `isTruncatedStreamBody`: an assembled body, or SSE text scanned
/// frame by frame (an unparseable frame is not known to be truncated).
pub(crate) fn is_truncated_stream_body(body: &Value) -> bool {
    match body {
        Value::String(text) => text.split('\n').any(|line| {
            let line = js_trim(line);
            let Some(payload) = line.strip_prefix("data:") else {
                return false;
            };
            let payload = js_trim(payload);
            if payload.is_empty() || payload == "[DONE]" {
                return false;
            }
            serde_json::from_str::<Value>(payload)
                .is_ok_and(|frame| is_truncated_completion(&frame))
        }),
        Value::Object(_) | Value::Array(_) => is_truncated_completion(body),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("response_cache_oracle.json")).unwrap()
    }

    fn headers(pairs: &Value) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for pair in pairs.as_array().unwrap() {
            // An HTTP parser trims the value, as the Fetch `Headers` does.
            let name: axum::http::HeaderName = pair[0].as_str().unwrap().parse().unwrap();
            let value = HeaderValue::from_str(pair[1].as_str().unwrap().trim()).unwrap();
            headers.append(name, value);
        }
        headers
    }

    #[test]
    fn signatures_and_contracts_match_the_legacy_cache() {
        let oracle = oracle();
        for (number, case) in oracle["signatureCases"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let body = &case["body"];
            assert_eq!(
                output_contract_of(body)
                    .map(Value::Object)
                    .unwrap_or(Value::Null),
                case["contract"],
                "case {number}"
            );
            assert_eq!(
                Value::Object(normalize_generation_contract(
                    output_contract_of(body).as_ref()
                )),
                case["normalized"],
                "case {number}"
            );
            assert_eq!(
                signature(
                    case["model"].as_str().unwrap(),
                    body,
                    case["apiKeyId"].as_str()
                ),
                case["signature"],
                "case {number}: {body}"
            );
            assert_eq!(
                generation_contract_hash(body),
                case["contractHash"],
                "case {number}"
            );
            assert_eq!(
                cacheable_for_read(body, &HeaderMap::new()),
                case["read"],
                "case {number}"
            );
            assert_eq!(
                cacheable_for_write(body, &HeaderMap::new()),
                case["write"],
                "case {number}"
            );
        }
    }

    #[test]
    fn request_directives_match_the_legacy_policy() {
        let oracle = oracle();
        let deterministic = serde_json::json!({"temperature": 0});
        for case in oracle["headerCases"].as_array().unwrap() {
            let headers = headers(&case["pairs"]);
            assert_eq!(
                response_cache_bypassed(&headers),
                case["bypassed"],
                "{}",
                case["pairs"]
            );
            assert_eq!(
                response_cache_write_disabled(&headers),
                case["writeDisabled"],
                "{}",
                case["pairs"]
            );
            assert_eq!(
                can_use_exact_cache(&headers),
                case["legacy"],
                "{}",
                case["pairs"]
            );
            assert_eq!(cacheable_for_read(&deterministic, &headers), case["read"]);
            assert_eq!(cacheable_for_write(&deterministic, &headers), case["write"]);
        }
    }

    #[test]
    fn truncated_answers_are_recognized_like_the_legacy_cache() {
        let oracle = oracle();
        for case in oracle["truncationCases"].as_array().unwrap() {
            assert_eq!(
                is_truncated_completion(&case["response"]),
                case["truncated"],
                "{}",
                case["response"]
            );
            assert_eq!(
                is_truncated_stream_body(&case["response"]),
                case["stream"],
                "{}",
                case["response"]
            );
        }
        for case in oracle["streamCases"].as_array().unwrap() {
            assert_eq!(
                is_truncated_stream_body(&case["body"]),
                case["truncated"],
                "{:?}",
                case["body"]
            );
        }
    }

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        let mut text = String::new();
        canonical_json(
            &serde_json::json!({"b": 1.0, "a": [0.000001, 1e21, -0.0, 0.5, 1.5e-7]}),
            &mut text,
        );
        assert_eq!(text, r#"{"a":[0.000001,1e+21,0,0.5,1.5e-7],"b":1}"#);
        let mut text = String::new();
        canonical_json(
            &serde_json::json!({"b": 1, "10": 1, "9": 1, "01": 1}),
            &mut text,
        );
        assert_eq!(text, r#"{"9":1,"10":1,"01":1,"b":1}"#);
    }
}
