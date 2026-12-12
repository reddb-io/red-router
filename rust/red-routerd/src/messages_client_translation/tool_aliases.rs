//! The default executor's normalizeOpenAIToolNames (toolCallHelper.ts).
//! Only the NVIDIA registry entry sets toolNameMaxLength, at 64.
//! Derive names from the request, never from client-supplied alias metadata.

use super::{js_trim, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

fn nvidia(provider: Option<&str>) -> bool {
    provider.is_some_and(|name| name.eq_ignore_ascii_case("nvidia"))
}

fn alias(name: &str) -> Option<String> {
    if name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    // The legacy regular expression without /u replaces each UTF-16 unit.
    let prefix: String = name
        .encode_utf16()
        .take(51)
        .map(|unit| match char::from_u32(u32::from(unit)) {
            Some(ch) if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') => ch,
            _ => '_',
        })
        .collect();
    let digest = Sha256::digest(name.as_bytes());
    Some(format!("{prefix}_{}", hex::encode(&digest[..6])))
}

fn rewrite(name: Option<&mut Value>) {
    if let Some(Value::String(name)) = name {
        if let Some(wire) = alias(name) {
            *name = wire;
        }
    }
}

pub(crate) fn normalize_tool_names(chat: &mut Value, provider: Option<&str>) {
    if !nvidia(provider) {
        return;
    }
    if let Some(tools) = chat.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools {
            rewrite(tool.pointer_mut("/function/name"));
        }
    }
    rewrite(chat.pointer_mut("/tool_choice/function/name"));
    if let Some(messages) = chat.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
                for call in calls {
                    rewrite(call.pointer_mut("/function/name"));
                }
            }
            if message["role"] == "tool" {
                rewrite(message.get_mut("name"));
            }
        }
    }
}

pub(crate) fn request_tool_names(body: &Value, provider: Option<&str>) -> Vec<(String, String)> {
    let mut names = Vec::new();
    let limited = nvidia(provider);
    for tool in body["tools"].as_array().into_iter().flatten() {
        if let Some(name) = tool["name"].as_str() {
            names.push(js_trim(name));
        }
    }
    if limited {
        if let Some(name) = body.pointer("/tool_choice/name").and_then(Value::as_str) {
            names.push(name);
        }
        for message in body["messages"].as_array().into_iter().flatten() {
            for item in message["content"].as_array().into_iter().flatten() {
                if item["type"] == "tool_use" {
                    if let Some(name) = item["name"].as_str() {
                        names.push(name);
                    }
                }
            }
        }
    }
    // A tool may occur hundreds of times in the history. Keep the declaration
    // order for case-insensitive lookup and hash each distinct name once.
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .map(|name| {
            let wire = if limited { alias(name) } else { None };
            (wire.unwrap_or_else(|| name.to_owned()), name.to_owned())
        })
        .collect()
}
