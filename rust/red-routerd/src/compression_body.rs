//! The Responses body adaptation of prompt compression, ported from the
//! legacy `adaptBodyForCompression` (`open-sse/services/compression/
//! bodyAdapter.ts`, its default restore): a body without `messages[]` whose
//! `input` is a string or an item array is mapped onto chat messages (a
//! `message` item keeps its role, a tool output item becomes a `tool`
//! message), the engines run on those, and the rewritten text goes back into
//! the original items, which keep their positions even when an engine drops a
//! message.
//!
//! Each mapped message carries its input index under [`INDEX`], a key the
//! token estimate skips like the legacy symbol key. Divergences: the Kiro
//! envelope (`conversationState`) is not adapted, and an object tool output
//! is serialized with sorted keys where the legacy kept its key order (the
//! request body is parsed without key order; a JSON string output keeps it).

use serde_json::Value;

/// The input index of a mapped message (legacy `COMPRESSION_INPUT_INDEX`).
pub(crate) const INDEX: &str = "\u{0}compressionInputIndex";
/// A tool output's item type and whether the codex-responses engine may
/// rewrite it (legacy `CODEX_RESPONSE_ITEM_META`).
pub(crate) const META: &str = "\u{0}codexResponseItemMeta";
/// Legacy `DEFAULT_CODEX_PROTECTED_TOOL_NAMES`.
const PROTECTED_TOOLS: [&str; 9] = [
    "read",
    "glob",
    "grep",
    "write",
    "edit",
    "websearch",
    "webfetch",
    "web_search",
    "web_fetch",
];

const TOOL_OUTPUTS: [&str; 4] = [
    "function_call_output",
    "custom_tool_call_output",
    "local_shell_call_output",
    "apply_patch_call_output",
];

/// A body mapped onto messages, with what its restore needs.
pub(crate) struct Adapted {
    pub(crate) body: Value,
    input: Vec<Value>,
    mapped: Vec<usize>,
    string_input: Option<String>,
}

fn record(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    value.as_object()
}

/// Legacy `customToolOutputToChatContent`.
fn custom_output(raw: &Value) -> Value {
    match raw {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(parsed)) if parsed.get("output").is_some_and(Value::is_string) => {
                parsed["output"].clone()
            }
            _ => raw.clone(),
        },
        Value::Object(object) if object.get("output").is_some_and(Value::is_string) => {
            object["output"].clone()
        }
        _ => raw.clone(),
    }
}

/// Legacy `responsesItemToMessage`.
fn item_message(item: &serde_json::Map<String, Value>) -> Option<Value> {
    let kind = item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("message");
    let present = |key: &str| item.get(key).filter(|value| !value.is_null());
    if TOOL_OUTPUTS.contains(&kind) {
        let raw = present("output")
            .or_else(|| present("content"))
            .cloned()
            .unwrap_or(Value::Null);
        let content = if kind == "custom_tool_call_output" {
            custom_output(&raw)
        } else if raw.is_object() {
            Value::from(raw.to_string())
        } else {
            raw
        };
        let mut message = serde_json::json!({"role": "tool", "content": content});
        message[META] = serde_json::json!({"type": kind, "eligible": false});
        return Some(message);
    }
    if kind != "message" {
        return None;
    }
    let role = item
        .get("role")
        .and_then(Value::as_str)
        .filter(|role| !role.is_empty())
        .unwrap_or("user");
    let content = match item.get("content") {
        Some(content) => content.clone(),
        None => item.get("output").cloned().unwrap_or(Value::Null),
    };
    Some(serde_json::json!({"role": role, "content": content}))
}

fn inline_image_url(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|url| {
        url.strip_prefix("data:image/").is_some_and(|rest| {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-')))
                .unwrap_or(rest.len());
            end > 0 && rest[end..].starts_with(";base64,")
        })
    })
}

/// Legacy `hasCompressibleContent`: text, or an inline image the engines
/// may prune.
fn compressible(message: &Value) -> bool {
    match &message["content"] {
        Value::String(text) => !text.is_empty(),
        Value::Array(parts) => parts.iter().any(|part| {
            let Some(part) = record(part) else {
                return false;
            };
            if part
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty())
            {
                return true;
            }
            match part.get("type").and_then(Value::as_str) {
                Some("input_image") if inline_image_url(part.get("image_url")) => return true,
                Some("image_url") => {
                    let url = part.get("image_url");
                    return inline_image_url(url)
                        || inline_image_url(url.and_then(|url| url.get("url")));
                }
                Some("image") => {
                    return inline_image_url(part.get("image"))
                        || part.get("source").is_some_and(|source| {
                            source.get("type").and_then(Value::as_str) == Some("base64")
                                && source.get("data").is_some_and(Value::is_string)
                        });
                }
                _ => {}
            }
            part.get("inlineData")
                .filter(|data| !data.is_null())
                .or_else(|| part.get("inline_data"))
                .is_some_and(|data| data.get("data").is_some_and(Value::is_string))
        }),
        _ => false,
    }
}

/// Legacy `adaptBodyForCompression` for a Responses body; `None` when the
/// body is left as it is (it has `messages[]`, no usable `input`, or no
/// item with compressible content).
pub(crate) fn adapt(body: &Value) -> Option<Adapted> {
    adapt_with(body, &[])
}

/// Legacy `markCodexResponseEligibility`: shell and patch outputs are
/// eligible, a function output when its call is known and its tool is not
/// protected (by name, the operator's `preserveToolNames`, or a headless
/// retrieval).
fn mark_eligible(messages: &mut [Value], input: &[Value], preserve: &[String]) {
    let protected = |name: &str| {
        let name = name.trim().to_lowercase();
        PROTECTED_TOOLS.contains(&name.as_str())
            || preserve
                .iter()
                .any(|preserved| preserved.trim().to_lowercase() == name)
    };
    let mut calls: Vec<(&str, bool)> = Vec::new();
    for item in input {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            continue;
        }
        let Some(id) = item
            .get("call_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
        let skipped = protected(name)
            || name == "headless_retrieval"
            || name.ends_with("__headless_retrieval");
        match calls.iter_mut().find(|(known, _)| *known == id) {
            Some(call) => call.1 |= skipped,
            None => calls.push((id, skipped)),
        }
    }
    for message in messages {
        let Some(kind) = message[META]["type"].as_str().map(str::to_owned) else {
            continue;
        };
        let eligible = match kind.as_str() {
            "local_shell_call_output" | "apply_patch_call_output" => true,
            "function_call_output" => message[INDEX]
                .as_u64()
                .and_then(|index| input.get(index as usize))
                .and_then(|item| item.get("call_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .and_then(|id| calls.iter().find(|(known, _)| *known == id))
                .is_some_and(|(_, skipped)| !skipped),
            _ => continue,
        };
        message[META]["eligible"] = Value::Bool(eligible);
    }
}

/// [`adapt`] with the operator's `codexResponsesConfig.preserveToolNames`.
pub(crate) fn adapt_with(body: &Value, preserve: &[String]) -> Option<Adapted> {
    let object = record(body)?;
    if object.get("messages").is_some_and(Value::is_array)
        || object
            .get("conversationState")
            .is_some_and(Value::is_object)
    {
        return None;
    }
    let (input, string_input) = match object.get("input") {
        Some(Value::Array(items)) => (items.clone(), None),
        Some(Value::String(text)) => (
            vec![serde_json::json!({"type": "message", "role": "user", "content": text})],
            Some(text.clone()),
        ),
        _ => return None,
    };
    let mut mapped = Vec::new();
    let mut messages = Vec::new();
    for (index, item) in input.iter().enumerate() {
        let Some(mut message) = record(item).and_then(item_message) else {
            continue;
        };
        if !compressible(&message) {
            continue;
        }
        message[INDEX] = Value::from(index);
        mapped.push(index);
        messages.push(message);
    }
    if messages.is_empty() {
        return None;
    }
    mark_eligible(&mut messages, &input, preserve);
    let mut adapted = object.clone();
    adapted.remove("input");
    adapted.insert("messages".to_owned(), Value::Array(messages));
    Some(Adapted {
        body: Value::Object(adapted),
        input,
        mapped,
        string_input,
    })
}

/// Legacy `fromChatContent`: a string written back into a part array goes
/// into its first text part and blanks the others.
fn from_chat_content(next: &Value, original: Option<&Value>) -> Value {
    if let (Some(Value::Array(parts)), Value::String(text)) = (original, next) {
        let mut replaced = false;
        let mapped: Vec<Value> = parts
            .iter()
            .map(|part| {
                if !part.get("text").is_some_and(Value::is_string) || !part.is_object() {
                    return part.clone();
                }
                let mut part = part.clone();
                part["text"] = Value::from(if replaced { "" } else { text.as_str() });
                replaced = true;
                part
            })
            .collect();
        return if replaced {
            Value::Array(mapped)
        } else {
            Value::Array(parts.clone())
        };
    }
    next.clone()
}

/// A JSON object with its keys in their written order (`serde_json` sorts
/// them).
struct Ordered(Vec<(String, Value)>);

struct OrderedEntries;

impl<'de> serde::de::Visitor<'de> for OrderedEntries {
    type Value = Ordered;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry::<String, Value>()? {
            entries.push(entry);
        }
        Ok(Ordered(entries))
    }
}

impl<'de> serde::Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(OrderedEntries)
    }
}

/// Legacy `restoreCustomToolOutput`.
fn restore_custom_output(next: &Value, original: Option<&Value>) -> Value {
    if let Some(Value::String(text)) = original {
        if let Ok(Ordered(entries)) = serde_json::from_str::<Ordered>(text) {
            if entries
                .iter()
                .any(|(key, value)| key == "output" && value.is_string())
            {
                // `JSON.stringify({ ...parsed, output })`, keys in their order.
                let fields: Vec<String> = entries
                    .iter()
                    .map(|(key, value)| {
                        let value = if key == "output" { next } else { value };
                        format!("{}:{value}", Value::from(key.as_str()))
                    })
                    .collect();
                return Value::from(format!("{{{}}}", fields.join(",")));
            }
        }
    }
    if let Some(Value::Object(object)) = original {
        if object.get("output").is_some_and(Value::is_string) {
            let mut object = object.clone();
            object.insert("output".to_owned(), next.clone());
            return Value::Object(object);
        }
    }
    from_chat_content(next, original)
}

/// Legacy `messageToResponsesItem`.
fn restore_item(message: &Value, item: &Value) -> Value {
    let mut restored = item.clone();
    let kind = item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("message");
    let content = &message["content"];
    if TOOL_OUTPUTS.contains(&kind) {
        let field = if item.get("output").is_some_and(|output| !output.is_null()) {
            "output"
        } else {
            "content"
        };
        let original = item.get(field);
        restored[field] = if kind == "custom_tool_call_output" {
            restore_custom_output(content, original)
        } else {
            from_chat_content(content, original)
        };
    } else {
        restored["content"] = from_chat_content(content, item.get("content"));
    }
    restored
}

const TOOL_CALLS: [&str; 4] = [
    "function_call",
    "custom_tool_call",
    "local_shell_call",
    "apply_patch_call",
];

impl Adapted {
    /// The legacy compaction restore (`dropMissingMappedItems`): a mapped
    /// item whose message the compaction dropped is removed, and so is a
    /// tool call whose mapped output went with it.
    pub(crate) fn restore_compacted(&self, compressed: &Value) -> Value {
        let mut survivors: std::collections::HashMap<usize, &Value> =
            std::collections::HashMap::new();
        if let Some(Value::Array(messages)) = compressed.get("messages") {
            for message in messages {
                if let Some(index) = message.get(INDEX).and_then(Value::as_u64) {
                    survivors.insert(index as usize, message);
                }
            }
        }
        let call_id = |item: &Value| {
            item.get("call_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let kind = |item: &Value| item.get("type").and_then(Value::as_str).map(str::to_owned);
        let mut next = Vec::new();
        let mut surviving_outputs = std::collections::HashSet::new();
        for (index, item) in self.input.iter().enumerate() {
            if !self.mapped.contains(&index) {
                next.push(item.clone());
                continue;
            }
            let Some(message) = survivors.get(&index) else {
                continue;
            };
            let restored = restore_item(message, item);
            if let (Some(kind), Some(id)) = (kind(&restored), call_id(&restored)) {
                if TOOL_OUTPUTS.contains(&kind.as_str()) {
                    surviving_outputs.insert(format!("{kind}:{id}"));
                }
            }
            next.push(restored);
        }
        let mapped_outputs: Vec<(String, String)> = self
            .mapped
            .iter()
            .filter_map(|index| {
                let original = &self.input[*index];
                let kind = kind(original)?;
                if !TOOL_OUTPUTS.contains(&kind.as_str()) {
                    return None;
                }
                Some((kind, call_id(original)?))
            })
            .collect();
        next.retain(|item| {
            let (Some(kind), Some(id)) = (kind(item), call_id(item)) else {
                return true;
            };
            if !TOOL_CALLS.contains(&kind.as_str()) || id.is_empty() {
                return true;
            }
            if !mapped_outputs.iter().any(|(_, output)| *output == id) {
                return true;
            }
            let output = if kind == "custom_tool_call" {
                "custom_tool_call_output"
            } else {
                "function_call_output"
            };
            surviving_outputs.contains(&format!("{output}:{id}"))
        });
        let mut body = compressed.clone();
        if let Some(object) = body.as_object_mut() {
            object.remove("messages");
            let input = match &self.string_input {
                Some(original) => next
                    .first()
                    .and_then(Value::as_object)
                    .map(|first| {
                        first
                            .get("content")
                            .filter(|content| !content.is_null())
                            .cloned()
                            .unwrap_or_else(|| Value::from(original.as_str()))
                    })
                    .unwrap_or_else(|| Value::from(original.as_str())),
                None => Value::Array(next),
            };
            object.insert("input".to_owned(), input);
        }
        body
    }

    /// The legacy default restore: each surviving message goes back into
    /// its item; a dropped message leaves its item as it was.
    pub(crate) fn restore(&self, compressed: &Value) -> Value {
        let mut input = self.input.clone();
        if let Some(Value::Array(messages)) = compressed.get("messages") {
            for message in messages {
                let Some(index) = message.get(INDEX).and_then(Value::as_u64) else {
                    continue;
                };
                let index = index as usize;
                if self.mapped.contains(&index) {
                    input[index] = restore_item(message, &self.input[index]);
                }
            }
        }
        let mut body = compressed.clone();
        if let Some(object) = body.as_object_mut() {
            object.remove("messages");
            let input = match &self.string_input {
                Some(original) => input[0]
                    .get("content")
                    .filter(|content| !content.is_null())
                    .cloned()
                    .unwrap_or_else(|| Value::from(original.as_str())),
                None => Value::Array(input),
            };
            object.insert("input".to_owned(), input);
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(messages: &Value) -> Value {
        let mut messages = messages.clone();
        for message in messages.as_array_mut().unwrap() {
            message.as_object_mut().unwrap().remove(INDEX);
            message.as_object_mut().unwrap().remove(META);
        }
        messages
    }

    /// The oracle's engine: upper-cases text and drops "drop me".
    fn engine(body: &Value, joined: bool) -> Value {
        let mut body = body.clone();
        let messages: Vec<Value> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["content"] != "drop me")
            .map(|message| {
                let mut message = message.clone();
                message["content"] = if joined {
                    Value::from("joined")
                } else {
                    match &message["content"] {
                        Value::String(text) => Value::from(text.to_uppercase()),
                        Value::Array(parts) => Value::Array(
                            parts
                                .iter()
                                .map(|part| match part.get("text").and_then(Value::as_str) {
                                    Some(text) => {
                                        let mut part = part.clone();
                                        part["text"] = Value::from(text.to_uppercase());
                                        part
                                    }
                                    None => part.clone(),
                                })
                                .collect(),
                        ),
                        other => other.clone(),
                    }
                };
                message
            })
            .collect();
        body["messages"] = Value::Array(messages);
        body
    }

    #[test]
    fn responses_bodies_adapt_and_restore_like_the_legacy_adapter() {
        let oracle: Value =
            serde_json::from_str(include_str!("compression_body_oracle.json")).unwrap();
        for (number, case) in oracle["cases"].as_array().unwrap().iter().enumerate() {
            let adapted = adapt(&case["body"]);
            assert_eq!(adapted.is_some(), case["adapted"] == true, "case {number}");
            let Some(adapted) = adapted else {
                continue;
            };
            assert_eq!(
                strip(&adapted.body["messages"]),
                case["messages"],
                "case {number}"
            );
            assert!(adapted.body.get("input").is_none(), "case {number}");
            let compressed = engine(&adapted.body, case["joined"] == true);
            assert_eq!(
                adapted.restore(&compressed),
                case["restored"],
                "case {number}"
            );
        }
    }
}
