//! Legacy `toJsonErrorPayload` and `extractErrorMessage`
//! (`src/shared/utils/upstreamError.ts`): an upstream error body normalized to
//! an `{error: ...}` JSON payload, which the legacy embeddings handler answers
//! instead of the raw provider body.
//!
//! `serde_json` sorts object keys, so a nested object the legacy code
//! stringifies into a message (an `errors` entry without a message) may list
//! its keys in another order than `JSON.stringify` would.

use serde_json::{json, Map, Value};

const UPSTREAM_ERROR: &str = "upstream_error";

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `record.field || "upstream_error"`.
fn or_upstream_error(record: &Map<String, Value>, field: &str) -> Value {
    record
        .get(field)
        .filter(|value| js_truthy(value))
        .cloned()
        .unwrap_or_else(|| json!(UPSTREAM_ERROR))
}

fn trimmed_string<'a>(record: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    record
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Legacy `extractErrorMessage` over an object; arrays carry none of its fields.
fn extract_error_message(value: &Value) -> Option<String> {
    value.as_object().and_then(extract_record_message)
}

fn extract_record_message(record: &Map<String, Value>) -> Option<String> {
    if let Some(message) = trimmed_string(record, "message") {
        return Some(message.to_owned());
    }
    if let Some(detail) = trimmed_string(record, "detail") {
        return Some(detail.to_owned());
    }
    if let Some(errors) = record.get("errors").and_then(Value::as_array) {
        let messages = errors
            .iter()
            .map(|entry| match entry {
                Value::String(text) => text.trim().to_owned(),
                Value::Object(_) | Value::Array(_) => {
                    extract_error_message(entry).unwrap_or_else(|| entry.to_string())
                }
                _ => String::new(),
            })
            .filter(|message| !message.is_empty())
            .collect::<Vec<_>>();
        if !messages.is_empty() {
            return Some(messages.join(", "));
        }
    }
    trimmed_string(record, "name").map(str::to_owned)
}

fn fallback(message: &str) -> Value {
    json!({"error": {"message": message, "type": UPSTREAM_ERROR, "code": UPSTREAM_ERROR}})
}

fn from_value(raw: Value, fallback_message: &str) -> Value {
    match raw {
        Value::String(text) => from_text(&text, fallback_message),
        Value::Array(_) => json!({ "error": raw }),
        Value::Object(record) => from_record(record),
        _ => fallback(fallback_message),
    }
}

fn from_record(record: Map<String, Value>) -> Value {
    match record.get("error") {
        Some(Value::String(message)) => {
            return json!({"error": {"message": message, "type": UPSTREAM_ERROR, "code": UPSTREAM_ERROR}});
        }
        Some(error @ (Value::Object(_) | Value::Array(_))) => {
            let nested = extract_error_message(error);
            if let (Value::Object(error_record), Some(message)) = (error, nested) {
                if !error_record.contains_key("message") {
                    let mut spread = error_record.clone();
                    let kind = or_upstream_error(error_record, "type");
                    let code = or_upstream_error(error_record, "code");
                    spread.insert("message".to_owned(), json!(message));
                    spread.insert("type".to_owned(), kind);
                    spread.insert("code".to_owned(), code);
                    return json!({ "error": spread });
                }
            }
            return Value::Object(record);
        }
        _ => {}
    }
    if !record.contains_key("message") {
        if let Some(message) = extract_record_message(&record) {
            let kind = or_upstream_error(&record, "type");
            let code = or_upstream_error(&record, "code");
            return json!({"error": {
                "message": message,
                "type": kind,
                "code": code,
                "details": record,
            }});
        }
    }
    json!({ "error": record })
}

/// Legacy `toJsonErrorPayload` over a raw body: blank text is the fallback, JSON
/// is normalized, and other text becomes the message.
pub(crate) fn from_text(text: &str, fallback_message: &str) -> Value {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return fallback(fallback_message);
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(parsed) => from_value(parsed, fallback_message),
        Err(_) => {
            json!({"error": {"message": trimmed, "type": UPSTREAM_ERROR, "code": UPSTREAM_ERROR}})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outputs of the legacy function for the same bodies
    /// (`upstream_error_payload_oracle.json`, generated with Node).
    #[test]
    fn payloads_match_the_legacy_to_json_error_payload() {
        let oracle: Value =
            serde_json::from_str(include_str!("upstream_error_payload_oracle.json")).unwrap();
        for case in oracle.as_array().unwrap() {
            assert_eq!(
                from_text(case[0].as_str().unwrap(), "Embedding provider error"),
                case[1],
                "{case}"
            );
        }
    }
}
