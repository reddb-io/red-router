//! Context compaction, ported from the legacy `compressContext`
//! (`open-sse/services/contextManager.ts`) and the two passes `handleChatCore`
//! runs with it against each concrete target, independently of the prompt
//! compression engines:
//!
//! - the proactive pass, when the messages estimate is above 70% of the
//!   target's window less the tools (the legacy default `thresholdRatio`);
//! - the last-resort pass, when the whole request still does not fit the
//!   window, compacted to the window less the tools.
//!
//! Each pass runs the legacy layers until the messages fit: tool results
//! trimmed to 2000 characters, older inline images replaced by a placeholder
//! (the newest two kept, `CONTEXT_KEEP_LATEST_IMAGES`), thinking blocks
//! dropped from all but the last assistant message, then the oldest
//! messages dropped (system messages kept, tool calls and results kept
//! paired, a notice merged into the leading system message). The proactive
//! pass remembers where it cut each conversation, so later requests cut at
//! the same message while it fits and the provider's prompt cache survives.
//! A Responses body is mapped onto messages and rebuilt without the dropped
//! items (legacy `dropMissingMappedItems`).
//!
//! Like the legacy passes, compaction runs when prompt compression is on
//! and the model is not excluded, whatever the key's own opt-out, and never
//! on a native Codex Responses passthrough. Divergence: the legacy
//! operator-tunable `thresholdRatio` (`compression.proactiveConfig`) is not
//! ported; the default 0.7 applies.

use crate::output_token_budget::{estimate_final_input_tokens, estimate_tokens, image_block};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Legacy `getProactiveCompressionRatio` default.
const PROACTIVE_RATIO: f64 = 0.7;
/// Legacy `trimToolMessages` limit, in UTF-16 code units.
const TOOL_RESULT_MAX_CHARS: usize = 2000;
const TRUNCATED: &str = "\n... [truncated]";
/// Legacy `DEFAULT_KEEP_LATEST_IMAGES`.
const DEFAULT_KEEP_LATEST_IMAGES: usize = 2;
const IMAGE_REMOVED_PLACEHOLDER: &str = "[Earlier image removed to fit context window]";
const DROPPED_NOTICE: &str = "[Context compressed: earlier messages removed to fit context window]";
const PURIFY_ANCHOR_TTL: Duration = Duration::from_secs(30 * 60);
const PURIFY_ANCHOR_MAX: usize = 2000;
const PURIFY_REFIT_RATIO: f64 = 0.7;

/// The legacy `purifyAnchors`: per conversation, the digest of the first
/// message kept, its expiry and its insertion order.
type Anchors = HashMap<String, (String, Instant, u64)>;
static ANCHORS: LazyLock<Mutex<(Anchors, u64)>> = LazyLock::new(|| Mutex::new((HashMap::new(), 0)));

fn read_anchor(key: &str) -> Option<String> {
    let mut anchors = ANCHORS.lock().ok()?;
    let (digest, expires) = anchors.0.get(key).map(|entry| (entry.0.clone(), entry.1))?;
    if expires <= Instant::now() {
        anchors.0.remove(key);
        return None;
    }
    Some(digest)
}

fn write_anchor(key: &str, digest: Option<String>) {
    let Ok(mut anchors) = ANCHORS.lock() else {
        return;
    };
    anchors.0.remove(key);
    let Some(digest) = digest else {
        return;
    };
    if anchors.0.len() >= PURIFY_ANCHOR_MAX {
        if let Some(oldest) = anchors
            .0
            .iter()
            .min_by_key(|(_, entry)| entry.2)
            .map(|(key, _)| key.clone())
        {
            anchors.0.remove(&oldest);
        }
    }
    anchors.1 += 1;
    let order = anchors.1;
    anchors.0.insert(
        key.to_owned(),
        (digest, Instant::now() + PURIFY_ANCHOR_TTL, order),
    );
}

fn message_digest(message: &Value) -> String {
    crate::json_hash::json_sha256(message)
        .chars()
        .take(16)
        .collect()
}

fn role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

fn block_type(block: &Value) -> Option<&str> {
    block.get("type").and_then(Value::as_str)
}

/// JavaScript `text.slice(0, max) + suffix` when `text.length > max`.
fn truncate_utf16(text: &str) -> Option<String> {
    if text.encode_utf16().count() <= TOOL_RESULT_MAX_CHARS {
        return None;
    }
    let mut units = 0;
    let mut end = 0;
    for (index, c) in text.char_indices() {
        if units + c.len_utf16() > TOOL_RESULT_MAX_CHARS {
            break;
        }
        units += c.len_utf16();
        end = index + c.len_utf8();
    }
    Some(format!("{}{TRUNCATED}", &text[..end]))
}

/// Legacy `trimToolMessages`.
fn trim_tool_messages(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .map(|message| {
            let mut message = message.clone();
            match role(&message) {
                Some("tool") => {
                    if let Some(text) = message
                        .get("content")
                        .and_then(Value::as_str)
                        .and_then(truncate_utf16)
                    {
                        message["content"] = Value::from(text);
                    }
                }
                Some("user") => {
                    if let Some(Value::Array(blocks)) = message.get_mut("content") {
                        for block in blocks.iter_mut() {
                            if block_type(block) != Some("tool_result") {
                                continue;
                            }
                            if let Some(text) = block
                                .get("content")
                                .and_then(Value::as_str)
                                .and_then(truncate_utf16)
                            {
                                block["content"] = Value::from(text);
                            }
                        }
                    }
                }
                _ => {}
            }
            message
        })
        .collect()
}

/// Legacy `replaceImageBlockWithPlaceholder`.
fn image_placeholder(block: &Map<String, Value>) -> Value {
    let truthy = |value: Option<&Value>| {
        !matches!(value, None | Some(Value::Null) | Some(Value::Bool(false)))
    };
    if block.get("type").and_then(Value::as_str) == Some("input_image") {
        json!({"type": "input_text", "text": IMAGE_REMOVED_PLACEHOLDER})
    } else if truthy(block.get("inlineData")) || truthy(block.get("inline_data")) {
        json!({"text": IMAGE_REMOVED_PLACEHOLDER})
    } else {
        json!({"type": "text", "text": IMAGE_REMOVED_PLACEHOLDER})
    }
}

fn keep_latest_images() -> usize {
    std::env::var("CONTEXT_KEEP_LATEST_IMAGES")
        .ok()
        .and_then(|value| {
            let digits: String = value
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse().ok()
        })
        .unwrap_or(DEFAULT_KEEP_LATEST_IMAGES)
}

fn messages_tokens(messages: &[Value]) -> u64 {
    estimate_tokens(Some(&Value::Array(messages.to_vec())))
}

/// Legacy `pruneOlderInlineImages`: the oldest inline images become
/// placeholders, the newest `keep_latest` stay, stopping once the messages
/// fit `target`.
fn prune_older_images(messages: &[Value], keep_latest: usize, target: u64) -> (Vec<Value>, usize) {
    let mut locations = Vec::new();
    for (message_index, message) in messages.iter().enumerate() {
        if let Some(Value::Array(parts)) = message.get("content") {
            for (part_index, part) in parts.iter().enumerate() {
                if part.as_object().is_some_and(image_block) {
                    locations.push((message_index, part_index));
                }
            }
        }
    }
    if locations.len() <= keep_latest {
        return (messages.to_vec(), 0);
    }
    let mut next = messages.to_vec();
    let mut pruned = 0;
    for (message_index, part_index) in &locations[..locations.len() - keep_latest] {
        if messages_tokens(&next) <= target {
            break;
        }
        let part = &mut next[*message_index]["content"][*part_index];
        if let Some(placeholder) = part.as_object().map(image_placeholder) {
            *part = placeholder;
            pruned += 1;
        }
    }
    (next, pruned)
}

/// Legacy `compressThinking`.
fn compress_thinking(messages: &[Value]) -> Vec<Value> {
    let last_assistant = messages
        .iter()
        .rposition(|message| role(message) == Some("assistant"));
    messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            if role(message) != Some("assistant") || Some(index) == last_assistant {
                return message.clone();
            }
            let Some(Value::Array(blocks)) = message.get("content") else {
                return message.clone();
            };
            let filtered: Vec<Value> = blocks
                .iter()
                .filter(|block| block_type(block) != Some("thinking"))
                .cloned()
                .collect();
            let mut message = message.clone();
            message["content"] = if filtered.is_empty() {
                Value::from("[thinking compressed]")
            } else {
                Value::Array(filtered)
            };
            message
        })
        .collect()
}

/// A JavaScript-truthy id (`!tc.id` is false).
fn id_of<'a>(value: &'a Value, field: &str) -> Option<&'a Value> {
    value.get(field).filter(|id| match id {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        _ => true,
    })
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn has_content_or_calls(message: &Value) -> bool {
    let content = match message.get("content") {
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(blocks)) => !blocks.is_empty(),
        _ => false,
    };
    content
        || message
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
}

/// Legacy `fixToolPairs`: tool calls without a result (except in the last
/// message) and results without a call are removed, with the messages they
/// leave empty.
pub(crate) fn fix_tool_pairs(messages: &[Value]) -> Vec<Value> {
    let mut results = HashSet::new();
    for message in messages {
        if role(message) == Some("tool") {
            if let Some(id) = id_of(message, "tool_call_id") {
                results.insert(id_key(id));
            }
        }
        if role(message) == Some("user") {
            if let Some(Value::Array(blocks)) = message.get("content") {
                for block in blocks {
                    if block_type(block) == Some("tool_result") {
                        if let Some(id) = id_of(block, "tool_use_id") {
                            results.insert(id_key(id));
                        }
                    }
                }
            }
        }
    }
    let last = messages.len().saturating_sub(1);
    let filtered: Vec<Value> = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            if role(message) != Some("assistant") || index == last {
                return message.clone();
            }
            let mut message = message.clone();
            if let Some(Value::Array(calls)) = message.get_mut("tool_calls") {
                calls.retain(|call| {
                    id_of(call, "id").is_none_or(|id| results.contains(&id_key(id)))
                });
            }
            if let Some(Value::Array(blocks)) = message.get_mut("content") {
                blocks.retain(|block| {
                    block_type(block) != Some("tool_use")
                        || id_of(block, "id").is_none_or(|id| results.contains(&id_key(id)))
                });
            }
            message
        })
        .collect();
    let mut calls = HashSet::new();
    for message in filtered
        .iter()
        .filter(|message| role(message) == Some("assistant"))
    {
        if let Some(Value::Array(tool_calls)) = message.get("tool_calls") {
            for call in tool_calls {
                if let Some(id) = id_of(call, "id") {
                    calls.insert(id_key(id));
                }
            }
        }
        if let Some(Value::Array(blocks)) = message.get("content") {
            for block in blocks {
                if block_type(block) == Some("tool_use") {
                    if let Some(id) = id_of(block, "id") {
                        calls.insert(id_key(id));
                    }
                }
            }
        }
    }
    filtered
        .into_iter()
        .filter_map(|mut message| {
            if role(&message) == Some("tool") {
                if let Some(id) = id_of(&message, "tool_call_id") {
                    if !calls.contains(&id_key(id)) {
                        return None;
                    }
                }
            }
            if role(&message) == Some("user") {
                if let Some(Value::Array(blocks)) = message.get_mut("content") {
                    let before = blocks.len();
                    blocks.retain(|block| {
                        block_type(block) != Some("tool_result")
                            || id_of(block, "tool_use_id")
                                .is_none_or(|id| calls.contains(&id_key(id)))
                    });
                    if blocks.len() != before && blocks.is_empty() {
                        return None;
                    }
                }
            }
            if role(&message) == Some("assistant") && !has_content_or_calls(&message) {
                return None;
            }
            Some(message)
        })
        .collect()
}

/// Legacy `fixToolAdjacency`: an assistant tool call must be answered by
/// the next message.
pub(crate) fn fix_tool_adjacency(messages: &[Value]) -> Vec<Value> {
    if messages.len() <= 1 {
        return messages.to_vec();
    }
    let mut result = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        let Some(next) = messages.get(index + 1) else {
            result.push(message.clone());
            continue;
        };
        if role(message) != Some("assistant") {
            result.push(message.clone());
            continue;
        }
        let mut answered = HashSet::new();
        if role(next) == Some("tool") {
            if let Some(id) = id_of(next, "tool_call_id") {
                answered.insert(id_key(id));
            }
        }
        if role(next) == Some("user") {
            if let Some(Value::Array(blocks)) = next.get("content") {
                for block in blocks {
                    if block_type(block) == Some("tool_result") {
                        if let Some(id) = id_of(block, "tool_use_id") {
                            answered.insert(id_key(id));
                        }
                    }
                }
            }
        }
        let mut updated = message.clone();
        let mut modified = false;
        if let Some(Value::Array(blocks)) = updated.get_mut("content") {
            let before = blocks.len();
            blocks.retain(|block| {
                block_type(block) != Some("tool_use")
                    || id_of(block, "id").is_none_or(|id| answered.contains(&id_key(id)))
            });
            modified |= blocks.len() != before;
        }
        if let Some(Value::Array(calls)) = updated.get_mut("tool_calls") {
            let before = calls.len();
            calls.retain(|call| id_of(call, "id").is_none_or(|id| answered.contains(&id_key(id))));
            modified |= calls.len() != before;
        }
        if !modified {
            result.push(message.clone());
        } else if has_content_or_calls(&updated) {
            result.push(updated);
        }
    }
    result
}

/// Legacy `stripTrailingAssistantOrphanToolUse`.
pub(crate) fn strip_trailing_orphan_tool_use(messages: Vec<Value>) -> Vec<Value> {
    let Some(last) = messages.last() else {
        return messages;
    };
    if role(last) != Some("assistant") {
        return messages;
    }
    let mut updated = last.clone();
    let mut modified = false;
    if let Some(Value::Array(calls)) = updated.get_mut("tool_calls") {
        modified |= !calls.is_empty();
        calls.clear();
    }
    if let Some(Value::Array(blocks)) = updated.get_mut("content") {
        let before = blocks.len();
        blocks.retain(|block| block_type(block) != Some("tool_use"));
        modified |= blocks.len() != before;
    }
    if !modified {
        return messages;
    }
    let mut result = messages;
    result.pop();
    if has_content_or_calls(&updated) {
        result.push(updated);
    }
    result
}

fn repaired(messages: Vec<Value>) -> Vec<Value> {
    let messages = fix_tool_pairs(&messages);
    let messages = fix_tool_adjacency(&messages);
    let messages = fix_tool_pairs(&messages);
    strip_trailing_orphan_tool_use(messages)
}

fn last_n(messages: &[Value], keep: usize) -> &[Value] {
    // JavaScript `slice(-keep)`: `slice(-0)` is the whole array.
    if keep == 0 {
        messages
    } else {
        &messages[messages.len().saturating_sub(keep)..]
    }
}

/// Legacy `buildPurified`.
fn build_purified(system: &[Value], rest: &[Value], keep: usize) -> Vec<Value> {
    let mut result = repaired(system.iter().chain(last_n(rest, keep)).cloned().collect());
    if keep < rest.len() {
        let leading = result
            .first()
            .filter(|first| matches!(role(first), Some("system" | "developer")))
            .cloned();
        match leading {
            Some(mut first) => {
                first["content"] = match first.get("content") {
                    Some(Value::String(text)) if !text.is_empty() => {
                        Value::from(format!("{DROPPED_NOTICE}\n{text}"))
                    }
                    Some(Value::Array(blocks)) => {
                        let mut content = vec![json!({"type": "text", "text": DROPPED_NOTICE})];
                        content.extend(blocks.iter().cloned());
                        Value::Array(content)
                    }
                    _ => Value::from(DROPPED_NOTICE),
                };
                result[0] = first;
            }
            None => result.insert(0, json!({"role": "system", "content": DROPPED_NOTICE})),
        }
    }
    result
}

/// Legacy `purifyHistory`.
fn purify_history(messages: &[Value], target: u64, anchor: Option<&str>) -> Vec<Value> {
    let (system, rest): (Vec<Value>, Vec<Value>) = messages
        .iter()
        .cloned()
        .partition(|message| matches!(role(message), Some("system" | "developer")));
    if let Some(digest) = anchor.and_then(read_anchor) {
        if let Some(index) = rest
            .iter()
            .position(|message| message_digest(message) == digest)
        {
            let reused = build_purified(&system, &rest, rest.len() - index);
            if messages_tokens(&reused) <= target {
                return reused;
            }
        }
    }
    let search_target = if anchor.is_some() {
        (target as f64 * PURIFY_REFIT_RATIO).floor() as u64
    } else {
        target
    };
    let mut keep = rest.len();
    while keep > 2 {
        let candidate = repaired(system.iter().chain(last_n(&rest, keep)).cloned().collect());
        if messages_tokens(&candidate) <= search_target {
            break;
        }
        keep = ((keep as f64 * 0.7).floor() as usize).max(2);
    }
    if let Some(anchor) = anchor {
        write_anchor(
            anchor,
            (keep < rest.len()).then(|| message_digest(&rest[rest.len() - keep])),
        );
    }
    build_purified(&system, &rest, keep)
}

/// Legacy `compressContext` with no reserve (as both passes call it): the
/// body with its `messages` compacted to `target` tokens, or `None` when
/// it has no messages or already fits.
pub(crate) fn compress_context(body: &Value, target: u64, anchor: Option<&str>) -> Option<Value> {
    let messages = body.get("messages")?.as_array()?;
    if messages_tokens(messages) <= target {
        return None;
    }
    let with = |messages: Vec<Value>| {
        let mut body = body.clone();
        body["messages"] = Value::Array(messages);
        Some(body)
    };
    let messages = trim_tool_messages(messages);
    if messages_tokens(&messages) <= target {
        return with(messages);
    }
    let (pruned, count) = prune_older_images(&messages, keep_latest_images(), target);
    let messages = if count > 0 { pruned } else { messages };
    if count > 0 && messages_tokens(&messages) <= target {
        return with(messages);
    }
    let messages = compress_thinking(&messages);
    if messages_tokens(&messages) <= target {
        return with(messages);
    }
    with(purify_history(&messages, target, anchor))
}

/// `compress_context` over a body's chat messages, a Responses body mapped
/// onto messages and rebuilt without the dropped items.
fn compress_adapted(body: &Value, target: u64, anchor: Option<&str>) -> Option<Value> {
    match crate::compression_body::adapt(body) {
        Some(adapted) => compress_context(&adapted.body, target, anchor)
            .map(|compressed| adapted.restore_compacted(&compressed)),
        None => compress_context(body, target, anchor),
    }
}

/// The legacy `allMessages` of the proactive check: the (adapted) messages,
/// the Gemini contents or an envelope's contents.
fn all_messages_tokens(body: &Value) -> u64 {
    let adapted = crate::compression_body::adapt(body).map(|adapted| adapted.body);
    let truthy = |value: Option<&Value>| {
        !matches!(value, None | Some(Value::Null) | Some(Value::Bool(false)))
            && value.and_then(Value::as_str) != Some("")
    };
    let empty = Value::Array(Vec::new());
    let messages = [
        adapted.as_ref().unwrap_or(body).get("messages"),
        body.get("contents"),
        body.get("request")
            .and_then(|request| request.get("contents")),
    ]
    .into_iter()
    .find(|candidate| truthy(*candidate))
    .flatten()
    .unwrap_or(&empty);
    estimate_tokens(Some(messages))
}

/// The proactive and last-resort passes against a target's `context_limit`:
/// the compacted body, or `None` when neither changed it.
pub(crate) fn compact_for_target(
    body: &Value,
    context_limit: u64,
    anchor: Option<&str>,
) -> Option<Value> {
    let tools = body
        .get("tools")
        .filter(|tools| tools.is_array())
        .map_or(0, |tools| estimate_tokens(Some(tools)));
    let limit = context_limit.max(1);
    let threshold = ((limit.saturating_sub(tools)) as f64 * PROACTIVE_RATIO)
        .floor()
        .max(1.0) as u64;
    let mut compacted = None;
    if all_messages_tokens(body) > threshold {
        compacted = compress_adapted(body, threshold, anchor);
    }
    let current = compacted.as_ref().unwrap_or(body);
    if estimate_final_input_tokens(current) >= context_limit {
        let target = context_limit.saturating_sub(tools).saturating_sub(1).max(1);
        if let Some(last_resort) = compress_adapted(current, target, None) {
            compacted = Some(last_resort);
        }
    }
    compacted
}

/// The conversation a compaction anchor belongs to (legacy
/// `conversationKeyOf`): the key, the provider and model, and the first
/// user turn.
pub(crate) fn conversation_key(key: &str, provider: &str, model: &str, body: &Value) -> String {
    let first = ["messages", "input", "contents"]
        .iter()
        .find_map(|field| body.get(*field).and_then(Value::as_array))
        .and_then(|items| {
            items.iter().find(|item| {
                matches!(role(item), Some("user") | None)
                    || item.get("type").and_then(Value::as_str) == Some("message")
            })
        })
        .cloned()
        .unwrap_or(Value::Null);
    crate::json_hash::json_sha256(&json!([key, provider, model, message_digest(&first)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(role: &str, content: &str) -> Value {
        json!({"role": role, "content": content})
    }

    #[test]
    fn tool_results_are_trimmed_first() {
        let long = "x".repeat(10_000);
        let body = json!({"messages": [
            text("user", "run"),
            {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "f", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": long},
        ]});
        let compacted = compress_context(&body, 1000, None).unwrap();
        let content = compacted["messages"][2]["content"].as_str().unwrap();
        assert_eq!(content.len(), 2000 + TRUNCATED.len());
        assert!(content.ends_with("... [truncated]"));
        assert!(compress_context(&compacted, 1000, None).is_none());
    }

    #[test]
    fn purification_keeps_system_messages_and_merges_the_notice() {
        let mut messages = vec![text("system", "rules")];
        for turn in 0..20 {
            messages.push(text(
                "user",
                &format!("question {turn} {}", "q".repeat(400)),
            ));
            messages.push(text(
                "assistant",
                &format!("answer {turn} {}", "a".repeat(400)),
            ));
        }
        messages.push(text("user", "last"));
        let body = json!({"messages": messages});
        let compacted = compress_context(&body, 600, None).unwrap();
        let kept = compacted["messages"].as_array().unwrap();
        assert_eq!(kept[0]["role"], "system");
        assert_eq!(kept[0]["content"], format!("{DROPPED_NOTICE}\nrules"));
        assert_eq!(kept.last().unwrap()["content"], "last");
        assert!(kept.len() < 42);
        assert!(messages_tokens(kept) <= 600 || kept.len() <= 3);
    }

    #[test]
    fn tool_pairs_stay_paired_after_a_cut() {
        let messages = vec![
            json!({"role": "tool", "tool_call_id": "gone", "content": "orphan"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t1"}, {"type": "text", "text": "x"}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "ok"}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t2"}]}),
        ];
        let fixed = repaired(messages);
        assert_eq!(fixed.len(), 2);
        assert_eq!(fixed[0]["content"][0]["id"], "t1");
        assert_eq!(fixed[1]["content"][0]["tool_use_id"], "t1");
    }

    #[test]
    fn older_images_become_placeholders_and_thinking_is_dropped() {
        let image =
            json!({"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}});
        let messages = vec![
            json!({"role": "user", "content": [image.clone()]}),
            json!({"role": "assistant", "content": [{"type": "thinking", "thinking": "hmm"}]}),
            json!({"role": "user", "content": [image.clone()]}),
            json!({"role": "user", "content": [image.clone()]}),
            json!({"role": "assistant", "content": [{"type": "thinking", "thinking": "last"}]}),
        ];
        let (pruned, count) = prune_older_images(&messages, 2, 0);
        assert_eq!(count, 1);
        assert_eq!(
            pruned[0]["content"][0],
            json!({"type": "text", "text": IMAGE_REMOVED_PLACEHOLDER})
        );
        let thinking = compress_thinking(&messages);
        assert_eq!(thinking[1]["content"], "[thinking compressed]");
        assert_eq!(thinking[4], messages[4]);
    }

    #[test]
    fn the_passes_follow_the_proactive_threshold_and_the_window() {
        let mut messages = Vec::new();
        for turn in 0..10 {
            messages.push(text("user", &format!("{turn} {}", "u".repeat(400))));
            messages.push(text("assistant", &format!("{turn} {}", "a".repeat(400))));
        }
        let body = json!({"messages": messages});
        // About 2000 tokens: inside 70% of a 10000 window, above 70% of 2000.
        assert!(compact_for_target(&body, 10_000, None).is_none());
        let compacted = compact_for_target(&body, 2_000, Some("conversation")).unwrap();
        assert!(estimate_final_input_tokens(&compacted) < 2_000);
        // The anchored cut is reused while it fits.
        let again = compact_for_target(&body, 2_000, Some("conversation")).unwrap();
        assert_eq!(again, compacted);
    }

    #[test]
    fn responses_inputs_lose_the_dropped_items() {
        let mut input = Vec::new();
        for turn in 0..10 {
            input.push(json!({"type": "message", "role": "user", "content": format!("{turn} {}", "u".repeat(400))}));
            input.push(json!({"type": "message", "role": "assistant", "content": format!("{turn} {}", "a".repeat(400))}));
        }
        let body = json!({"model": "gpt-5", "input": input});
        let compacted = compact_for_target(&body, 2_000, None).unwrap();
        let kept = compacted["input"].as_array().unwrap();
        assert!(kept.len() < 20);
        assert!(compacted.get("messages").is_none());
        assert_eq!(
            kept.last().unwrap()["content"],
            format!("9 {}", "a".repeat(400))
        );
    }
}
