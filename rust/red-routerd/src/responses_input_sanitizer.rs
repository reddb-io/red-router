//! Responses input sanitizer (legacy `open-sse/services/responsesInputSanitizer.ts`).
//!
//! Replayed Responses `input[]` items are made acceptable to a strict upstream:
//! item ids that are not strings or carry another item type's server prefix are
//! dropped, Chat-style `image_url` parts become `input_image` (or an
//! `output_text` placeholder on assistant turns), replayed `output[]` parts use
//! input part types, function names are reduced to `[a-zA-Z0-9_-]{1,128}`,
//! Codex `agent_message` items become user messages unless the upstream is the
//! native Codex backend, and internal `commentary` assistant frames are dropped
//! unless asked to keep them. The Codex entry point also drops Grok Build
//! reasoning items, whose encrypted content Codex cannot verify.
//!
//! `serde_json` sorts object keys, so the JSON an agent message context or a
//! non-text agent message body is rendered to lists nested object keys in
//! another order than `JSON.stringify` would.

use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

static GROK_BUILD_REASONING_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^rs_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("static pattern")
});
const GROK_BUILD_TOOL_REASONING_PREFIX: &str = "tco_";
const INTERNAL_ASSISTANT_PHASE: &str = "commentary";
const MAX_FUNCTION_NAME: usize = 128;

/// Legacy `SanitizeResponsesInputOptions`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Options {
    pub(crate) drop_internal_assistant_messages: bool,
    pub(crate) preserve_agent_messages: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            drop_internal_assistant_messages: true,
            preserve_agent_messages: false,
        }
    }
}

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

fn type_is(record: &Map<String, Value>, kind: &str) -> bool {
    record.get("type").and_then(Value::as_str) == Some(kind)
}

fn is_message_item(record: &Map<String, Value>) -> bool {
    type_is(record, "message")
        || (!js_truthy(record.get("type")) && record.get("role").is_some_and(Value::is_string))
}

/// Legacy `isInternalAssistantMessage`: a `commentary` assistant frame.
pub(crate) fn is_internal_assistant_message(record: &Map<String, Value>) -> bool {
    is_message_item(record)
        && record.get("role").and_then(Value::as_str) == Some("assistant")
        && record
            .get("phase")
            .and_then(Value::as_str)
            .is_some_and(|phase| phase.trim().to_lowercase() == INTERNAL_ASSISTANT_PHASE)
}

fn valid_function_name(name: &str) -> bool {
    (1..=MAX_FUNCTION_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Legacy `sanitizeFunctionName`: each UTF-16 unit outside `[a-zA-Z0-9_-]`
/// becomes `_`, then the name is cut at 128.
fn sanitize_function_name(name: &str) -> String {
    let mut sanitized = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            sanitized.push(character);
        } else {
            for _ in 0..character.len_utf16() {
                sanitized.push('_');
            }
        }
    }
    sanitized.truncate(MAX_FUNCTION_NAME);
    sanitized
}

/// Legacy `sanitizeInputItemId`.
fn sanitize_item_id(record: &mut Map<String, Value>) {
    let keep = match record.get("id") {
        None => return,
        Some(Value::String(id)) => {
            let expected = match record.get("type").and_then(Value::as_str) {
                Some("function_call") => Some("fc_"),
                Some("message") => Some("msg_"),
                Some("reasoning") => Some("rs_"),
                _ => None,
            };
            match expected {
                Some(prefix) => id.starts_with(prefix),
                None => ["fc_", "msg_", "rs_", "resp_"]
                    .iter()
                    .any(|prefix| id.starts_with(prefix)),
            }
        }
        Some(_) => false,
    };
    if !keep {
        record.remove("id");
    }
}

fn image_url_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(url)) => url.clone(),
        Some(Value::Object(image)) => image
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

fn image_placeholder(url: &str) -> Value {
    let text = if url.is_empty() {
        "[Image]".to_owned()
    } else {
        format!("[Image: {url}]")
    };
    json!({"type": "output_text", "text": text})
}

/// Legacy `sanitizeContentPart`.
fn sanitize_content_part(part: Value, role: &str) -> Value {
    let Value::Object(record) = &part else {
        return part;
    };
    if type_is(record, "image_url") {
        let url = image_url_text(record.get("image_url"));
        if role != "assistant" {
            let mut next = Map::new();
            next.insert("type".to_owned(), json!("input_image"));
            next.insert("image_url".to_owned(), json!(url));
            if let Some(detail) = record
                .get("image_url")
                .and_then(Value::as_object)
                .and_then(|image| image.get("detail"))
            {
                next.insert("detail".to_owned(), detail.clone());
            }
            return Value::Object(next);
        }
        return image_placeholder(&url);
    }
    if role == "assistant" && type_is(record, "input_image") {
        return image_placeholder(&image_url_text(record.get("image_url")));
    }
    part
}

/// Legacy `sanitizeMessageContent`.
fn sanitize_message_content(record: &mut Map<String, Value>) {
    let role = record
        .get("role")
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .unwrap_or_default();
    if let Some(Value::Array(content)) = record.get_mut("content") {
        for part in content.iter_mut() {
            *part = sanitize_content_part(std::mem::take(part), &role);
        }
    }
}

/// Legacy `sanitizeNestedOutputPart`.
fn sanitize_nested_output_part(part: Value) -> Value {
    let mut record = match part {
        Value::Object(record) => record,
        other => return other,
    };
    if type_is(&record, "output_text") || type_is(&record, "refusal") {
        record.insert("type".to_owned(), json!("input_text"));
        if !record.get("text").is_some_and(Value::is_string) {
            let refusal = match record.get("refusal") {
                Some(Value::String(refusal)) => refusal.clone(),
                _ => String::new(),
            };
            record.insert("text".to_owned(), Value::String(refusal));
        }
        for key in ["annotations", "logprobs", "obfuscation", "refusal"] {
            record.remove(key);
        }
        return Value::Object(record);
    }
    sanitize_content_part(Value::Object(record), "user")
}

fn input_text(text: impl Into<String>) -> Value {
    json!({"type": "input_text", "text": text.into()})
}

/// Legacy `agentMessageContextText`: `JSON.stringify({author, recipient})`,
/// absent fields omitted.
fn agent_message_context_text(record: &Map<String, Value>) -> String {
    let fields = ["author", "recipient"]
        .iter()
        .filter_map(|key| {
            record
                .get(*key)
                .map(|value| format!("{}:{value}", Value::String((*key).to_owned())))
        })
        .collect::<Vec<_>>();
    format!("[Agent message context] {{{}}}", fields.join(","))
}

/// Legacy `agentMessageContentPart` for a non-string part.
fn agent_message_content_part(part: Value) -> Value {
    let Value::Object(record) = &part else {
        return input_text("");
    };
    if type_is(record, "encrypted_content") {
        return input_text("[Agent message encrypted content omitted]");
    }
    if type_is(record, "output_text") || type_is(record, "text") {
        return input_text(
            record
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
    }
    if type_is(record, "image_url") || type_is(record, "input_image") {
        return sanitize_content_part(part, "user");
    }
    part
}

/// Legacy `convertAgentMessageItem`: a user message led by the author and
/// recipient context.
fn convert_agent_message(record: Map<String, Value>) -> Map<String, Value> {
    let mut content = vec![input_text(agent_message_context_text(&record))];
    match record.get("content") {
        Some(Value::String(text)) => content.push(input_text(text.clone())),
        Some(Value::Array(parts)) => {
            content.extend(parts.iter().cloned().map(|part| match part {
                Value::String(text) => input_text(text),
                other => agent_message_content_part(other),
            }));
        }
        None | Some(Value::Null) => content.push(input_text("\"\"")),
        Some(other) => content.push(input_text(other.to_string())),
    }
    let mut message = Map::new();
    message.insert("type".to_owned(), json!("message"));
    message.insert("role".to_owned(), json!("user"));
    message.insert("content".to_owned(), Value::Array(content));
    message
}

/// Legacy `sanitizeInputItem`.
fn sanitize_input_item(item: Value, options: Options) -> Value {
    let mut record = match item {
        Value::Object(record) => record,
        other => return other,
    };
    let agent_message = type_is(&record, "agent_message")
        || record.get("role").and_then(Value::as_str) == Some("agent_message");
    if !options.preserve_agent_messages && agent_message {
        record = convert_agent_message(record);
    }
    sanitize_item_id(&mut record);
    if is_message_item(&record) {
        sanitize_message_content(&mut record);
    }
    if let Some(Value::Array(output)) = record.get_mut("output") {
        for part in output.iter_mut() {
            *part = sanitize_nested_output_part(std::mem::take(part));
        }
    }
    if type_is(&record, "function_call") || type_is(&record, "function_call_output") {
        if let Some(name) = record
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !valid_function_name(name))
        {
            let name = sanitize_function_name(name);
            record.insert("name".to_owned(), Value::String(name));
        }
    }
    Value::Object(record)
}

/// Legacy `sanitizeResponsesInputItems`.
pub(crate) fn sanitize_items(items: Vec<Value>, options: Options) -> Vec<Value> {
    items
        .into_iter()
        .filter(|item| {
            !(options.drop_internal_assistant_messages
                && item.as_object().is_some_and(is_internal_assistant_message))
        })
        .map(|item| sanitize_input_item(item, options))
        .collect()
}

/// Legacy `isGrokBuildReasoningItem`.
fn is_grok_build_reasoning(item: &Value) -> bool {
    let Some(record) = item
        .as_object()
        .filter(|record| type_is(record, "reasoning"))
    else {
        return false;
    };
    let id = record.get("id").and_then(Value::as_str).unwrap_or_default();
    let blob = record
        .get("encrypted_content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    GROK_BUILD_REASONING_ID.is_match(id)
        || id.starts_with(GROK_BUILD_TOOL_REASONING_PREFIX)
        || blob.starts_with(GROK_BUILD_TOOL_REASONING_PREFIX)
}

/// Legacy `sanitizeCodexResponsesInput`: Grok Build reasoning is dropped first;
/// the native Codex passthrough keeps commentary frames and agent messages.
pub(crate) fn sanitize_codex_input(body: &mut Map<String, Value>, native_passthrough: bool) {
    let Some(Value::Array(input)) = body.get_mut("input") else {
        return;
    };
    let items = std::mem::take(input)
        .into_iter()
        .filter(|item| !is_grok_build_reasoning(item))
        .collect();
    *input = sanitize_items(
        items,
        Options {
            drop_internal_assistant_messages: !native_passthrough,
            preserve_agent_messages: native_passthrough,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outputs of the legacy sanitizer for the same inputs
    /// (`responses_input_sanitizer_oracle.json`, generated with Node): the
    /// Codex entry point for a native passthrough and a translated request, and
    /// the shared sanitizer with its defaults.
    #[test]
    fn sanitized_inputs_match_the_legacy_sanitizer() {
        let oracle: Value =
            serde_json::from_str(include_str!("responses_input_sanitizer_oracle.json")).unwrap();
        for case in oracle.as_array().unwrap() {
            let input = case["input"].clone();
            for (native, expected) in [(true, &case["native"]), (false, &case["translated"])] {
                let mut body = json!({"input": input.clone()});
                sanitize_codex_input(body.as_object_mut().unwrap(), native);
                assert_eq!(&body["input"], expected, "native={native} {input}");
            }
            let items = input.as_array().cloned().unwrap_or_default();
            assert_eq!(
                Value::Array(sanitize_items(items, Options::default())),
                case["shared"],
                "{input}"
            );
        }
    }

    #[test]
    fn function_names_follow_the_legacy_rules() {
        assert!(valid_function_name("get_weather-2"));
        assert!(!valid_function_name(""));
        assert!(!valid_function_name(&"a".repeat(129)));
        assert_eq!(sanitize_function_name("my.tool name"), "my_tool_name");
        // An astral character is two UTF-16 units, so two underscores.
        assert_eq!(sanitize_function_name("a\u{1F600}b"), "a__b");
        assert_eq!(sanitize_function_name(&"x".repeat(200)).len(), 128);
    }
}
