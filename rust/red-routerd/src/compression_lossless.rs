//! The two engines of the legacy default compression combo, ported from
//! `open-sse/services/compression/lite.ts` and the exact pass of
//! `engines/session-dedup/index.ts` (the fuzzy pass, which is opt-in and
//! stores its matches in the CCR store, is not ported).
//!
//! Neither is strictly lossless: `lite` truncates long tool results of past
//! turns and drops a later system prompt sharing the first 200 characters of
//! an earlier one; `session-dedup` replaces a repeated multi-line block with
//! `[dedup:ref sha=…]`. String lengths, slices and the 200-character key
//! count UTF-16 code units, as the legacy code does. Pinned to
//! `lossless_compression_oracle.json`, generated from the legacy modules.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const DEFAULT_MAX_TOOL_LENGTH: f64 = 2000.0;
const MIN_MAX_TOOL_LENGTH: f64 = 256.0;
const MAX_MAX_TOOL_LENGTH: f64 = 1_000_000.0;
const TOOL_TRUNCATION_LOOKBACK: usize = 80;
const DEFAULT_MIN_BLOCK_CHARS: f64 = 80.0;
const MIN_BLOCK_LINES: usize = 3;
const MAX_SUFFIX_STARTS: usize = 2000;
const MAX_TOTAL_BLOCK_UNITS: usize = 8 * 1024 * 1024;

/// The options of legacy `applyLiteCompression`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LiteOptions {
    pub(crate) preserve_system_prompt: bool,
    /// `false` skips the tool result truncation (on unless refused).
    pub(crate) compress_tool_results: bool,
    pub(crate) max_tool_length: Option<f64>,
    /// Only an explicit `false` turns inline images into placeholders.
    pub(crate) supports_vision: Option<bool>,
}

/// A JavaScript `\s` code unit (`WhiteSpace` and `LineTerminator`).
fn js_space(unit: u16) -> bool {
    char::from_u32(u32::from(unit))
        .is_some_and(|c| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

fn js_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `content.replace(/\n{3,}/g, "\n\n").replace(/[ \t]+$/gm, "")`.
fn normalize_whitespace(content: &str) -> String {
    let mut collapsed = String::with_capacity(content.len());
    let mut newlines = 0;
    for c in content.chars() {
        if c == '\n' {
            newlines += 1;
            continue;
        }
        collapsed.push_str(if newlines >= 3 {
            "\n\n"
        } else {
            &"\n\n"[..newlines]
        });
        newlines = 0;
        collapsed.push(c);
    }
    collapsed.push_str(if newlines >= 3 {
        "\n\n"
    } else {
        &"\n\n"[..newlines]
    });
    let mut out = String::with_capacity(collapsed.len());
    let mut pending = String::new();
    for c in collapsed.chars() {
        if c == ' ' || c == '\t' {
            pending.push(c);
            continue;
        }
        if !js_line_terminator(c) {
            out.push_str(&pending);
        }
        pending.clear();
        out.push(c);
    }
    out
}

fn messages_of(body: &Value) -> Option<&Vec<Value>> {
    body.get("messages").and_then(Value::as_array)
}

fn with_messages(body: &Value, messages: Vec<Value>) -> Value {
    let mut body = body.clone();
    body["messages"] = Value::Array(messages);
    body
}

fn role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

fn string_content(message: &Value) -> Option<&str> {
    message.get("content").and_then(Value::as_str)
}

fn set_content(message: &Value, content: Value) -> Value {
    let mut message = message.clone();
    if let Some(object) = message.as_object_mut() {
        object.insert("content".to_owned(), content);
    }
    message
}

/// Legacy `collapseWhitespace`.
fn collapse_whitespace(body: &Value, options: &LiteOptions) -> (Value, bool) {
    let Some(messages) = messages_of(body) else {
        return (body.clone(), false);
    };
    let mut applied = false;
    let messages = messages
        .iter()
        .map(|message| {
            if options.preserve_system_prompt && role(message) == Some("system") {
                return message.clone();
            }
            let Some(content) = string_content(message) else {
                return message.clone();
            };
            let normalized = normalize_whitespace(content);
            if normalized != content {
                applied = true;
            }
            set_content(message, normalized.into())
        })
        .collect();
    (with_messages(body, messages), applied)
}

/// Legacy `dedupSystemPrompt`: a later system prompt whose trimmed first 200
/// code units match an earlier one is dropped.
fn dedup_system_prompt(body: &Value, options: &LiteOptions) -> (Value, bool) {
    let Some(messages) = messages_of(body) else {
        return (body.clone(), false);
    };
    if options.preserve_system_prompt {
        return (body.clone(), false);
    }
    let mut seen = HashSet::new();
    let mut applied = false;
    let kept = messages
        .iter()
        .filter(|message| {
            let (Some("system"), Some(content)) = (role(message), string_content(message)) else {
                return true;
            };
            let trimmed = content
                .trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
            let key: Vec<u16> = trimmed.encode_utf16().take(200).collect();
            if !seen.insert(key) {
                applied = true;
                return false;
            }
            true
        })
        .cloned()
        .collect();
    (with_messages(body, kept), applied)
}

/// Legacy `resolveLiteMaxToolLength` without the environment override.
fn max_tool_length(value: Option<f64>) -> usize {
    let usable = value
        .filter(|value| value.is_finite())
        .map(f64::floor)
        .filter(|value| (MIN_MAX_TOOL_LENGTH..=MAX_MAX_TOOL_LENGTH).contains(value));
    usable.unwrap_or(DEFAULT_MAX_TOOL_LENGTH) as usize
}

/// Legacy `backOffToWordBoundary` over UTF-16 code units.
fn word_boundary(units: &[u16], cut: usize) -> usize {
    let word = |index: Option<usize>| {
        index
            .and_then(|index| units.get(index))
            .is_some_and(|unit| !js_space(*unit))
    };
    if !word(cut.checked_sub(1)) || !word(Some(cut)) {
        return cut;
    }
    let start = cut.saturating_sub(TOOL_TRUNCATION_LOOKBACK);
    for index in (start + 1..=cut).rev() {
        if !word(Some(index - 1)) {
            return index - 1;
        }
    }
    let end = units.len().min(cut + TOOL_TRUNCATION_LOOKBACK);
    for index in cut..end {
        if !word(Some(index)) {
            return index;
        }
    }
    cut
}

/// Legacy `compressToolResults`: long tool results of past turns (before
/// the last assistant message) are cut at a word boundary.
fn compress_tool_results(body: &Value, options: &LiteOptions) -> (Value, bool) {
    let Some(messages) = messages_of(body) else {
        return (body.clone(), false);
    };
    let limit = max_tool_length(options.max_tool_length);
    let current_turn = messages
        .iter()
        .rposition(|message| role(message) == Some("assistant"))
        .map_or(messages.len(), |index| index + 1);
    let mut applied = false;
    let messages = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            if index >= current_turn || role(message) != Some("tool") {
                return message.clone();
            }
            let Some(content) = string_content(message) else {
                return message.clone();
            };
            let units: Vec<u16> = content.encode_utf16().collect();
            if units.len() <= limit {
                return message.clone();
            }
            applied = true;
            let cut = word_boundary(&units, limit);
            let kept = String::from_utf16_lossy(&units[..cut]) + "\n...[truncated]";
            set_content(message, kept.into())
        })
        .collect();
    (with_messages(body, messages), applied)
}

/// Legacy `removeRedundantContent`: a non-tool message repeating the string
/// content of the previous message of the same role is dropped.
fn remove_redundant_content(body: &Value, options: &LiteOptions) -> (Value, bool) {
    let Some(messages) = messages_of(body) else {
        return (body.clone(), false);
    };
    let mut applied = false;
    let mut kept = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        if options.preserve_system_prompt && role(message) == Some("system") {
            kept.push(message.clone());
            continue;
        }
        let content = match message.get("content") {
            Some(Value::String(text)) => Some(text.clone()),
            Some(other) => Some(other.to_string()),
            None => None,
        };
        let previous = index.checked_sub(1).map(|previous| &messages[previous]);
        if let (Some(previous), Some(content)) = (previous, content) {
            if role(message) != Some("tool")
                && role(previous) == role(message)
                && string_content(previous) == Some(content.as_str())
            {
                applied = true;
                continue;
            }
        }
        kept.push(message.clone());
    }
    (with_messages(body, kept), applied)
}

/// JavaScript `String.prototype.slice(start, end)` over UTF-16 units.
fn js_slice(units: &[u16], start: i64, end: i64) -> String {
    let len = units.len() as i64;
    let clamp = |value: i64| {
        if value < 0 {
            (len + value).max(0)
        } else {
            value.min(len)
        }
    };
    let (start, end) = (clamp(start), clamp(end));
    if start >= end {
        return String::new();
    }
    String::from_utf16_lossy(&units[start as usize..end as usize])
}

/// Legacy `replaceImageUrls`: with an explicit no-vision model, an inline
/// `data:image/…` part becomes `[image: <format>]`.
fn replace_image_urls(body: &Value, options: &LiteOptions) -> (Value, bool) {
    let Some(messages) = messages_of(body) else {
        return (body.clone(), false);
    };
    if options.supports_vision != Some(false) {
        return (body.clone(), false);
    }
    let mut applied = false;
    let messages = messages
        .iter()
        .map(|message| {
            let Some(parts) = message.get("content").and_then(Value::as_array) else {
                return message.clone();
            };
            let parts = parts
                .iter()
                .map(|part| {
                    let url = part
                        .get("image_url")
                        .filter(|value| value.is_object())
                        .and_then(|image| image.get("url"))
                        .filter(|url| match url {
                            Value::Null | Value::Bool(false) => false,
                            Value::String(text) => !text.is_empty(),
                            Value::Number(number) => number.as_f64() != Some(0.0),
                            _ => true,
                        });
                    let (Some("image_url"), Some(url)) =
                        (part.get("type").and_then(Value::as_str), url)
                    else {
                        return part.clone();
                    };
                    let url = match url {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    if !url.starts_with("data:image/") {
                        return part.clone();
                    }
                    applied = true;
                    let units: Vec<u16> = url.encode_utf16().collect();
                    let find = |needle: u16| {
                        units
                            .iter()
                            .position(|unit| *unit == needle)
                            .map_or(-1, |index| index as i64)
                    };
                    let format = js_slice(&units, find(u16::from(b'/')) + 1, find(u16::from(b';')));
                    let format = if format.is_empty() {
                        "unknown".to_owned()
                    } else {
                        format
                    };
                    serde_json::json!({"type": "text", "text": format!("[image: {format}]")})
                })
                .collect();
            set_content(message, Value::Array(parts))
        })
        .collect();
    (with_messages(body, messages), applied)
}

/// Legacy `applyLiteCompression`: the body and the techniques applied.
pub(crate) fn apply_lite(body: &Value, options: &LiteOptions) -> (Value, Vec<&'static str>) {
    let mut techniques = Vec::new();
    let mut current = body.clone();
    let mut step = |name: &'static str, run: fn(&Value, &LiteOptions) -> (Value, bool)| {
        let (next, applied) = run(&current, options);
        current = next;
        if applied {
            techniques.push(name);
        }
    };
    step("whitespace", collapse_whitespace);
    step("system-dedup", dedup_system_prompt);
    if options.compress_tool_results {
        step("tool-compress", compress_tool_results);
    }
    step("redundant-remove", remove_redundant_content);
    step("image-placeholder", replace_image_urls);
    if techniques.is_empty() {
        return (body.clone(), techniques);
    }
    (current, techniques)
}

fn hash_block(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))[..24].to_owned()
}

/// Legacy `findSuffixBlocks`: each suffix of the lines that spans at least
/// three lines and `min_block_chars` code units, within the scan budget.
fn suffix_blocks(text: &str, min_block_chars: f64) -> Vec<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut seen = HashSet::new();
    let mut blocks = Vec::new();
    let mut total = 0;
    for start in 0..lines.len().min(MAX_SUFFIX_STARTS) {
        let block = lines[start..].join("\n");
        let units = utf16_len(&block);
        if lines.len() - start >= MIN_BLOCK_LINES
            && units as f64 >= min_block_chars
            && seen.insert(block.clone())
        {
            blocks.push(block);
            total += units;
            if total >= MAX_TOTAL_BLOCK_UNITS {
                break;
            }
        }
    }
    blocks
}

fn marker(block: &str) -> String {
    format!("[dedup:ref sha={}]", hash_block(block))
}

/// Legacy `dedupeWithinMessage`: repeats of a block inside the only message
/// after its first occurrence.
fn dedupe_within(text: &str, min_block_chars: f64) -> Option<String> {
    let mut blocks = suffix_blocks(text, min_block_chars);
    if blocks.len() < 2 {
        return None;
    }
    // Every suffix block is distinct, so the legacy frequency order is the
    // length order (longest first, stable).
    blocks.sort_by_key(|block| std::cmp::Reverse(utf16_len(block)));
    let mut result = text.to_owned();
    let mut changed = false;
    for block in &blocks {
        if result.matches(block.as_str()).count() < 2 {
            continue;
        }
        let first = result.find(block.as_str()).expect("counted twice") + block.len();
        let tail = result[first..].replace(block.as_str(), &marker(block));
        result = format!("{}{tail}", &result[..first]);
        changed = true;
    }
    changed.then_some(result)
}

struct Text {
    /// Legacy composite key: the message index, or `i * 100000 + p + 1` for a
    /// text part.
    key: u64,
    message: usize,
    text: String,
}

/// Legacy `dedupMessageTexts`.
fn dedup_texts(texts: &[Text], min_block_chars: f64, current_turn: usize) -> HashMap<u64, String> {
    let mut deduped = HashMap::new();
    if let [only] = texts {
        if let Some(text) = dedupe_within(&only.text, min_block_chars) {
            deduped.insert(only.key, text);
        }
        return deduped;
    }
    let mut first_seen: HashMap<String, (u64, String)> = HashMap::new();
    for entry in texts {
        for block in suffix_blocks(&entry.text, min_block_chars) {
            first_seen
                .entry(hash_block(&block))
                .or_insert((entry.key, block));
        }
    }
    for entry in texts {
        if entry.message >= current_turn {
            continue;
        }
        let mut duplicates: Vec<String> = suffix_blocks(&entry.text, min_block_chars)
            .into_iter()
            .filter(|block| {
                first_seen
                    .get(&hash_block(block))
                    .is_some_and(|(owner, first)| *owner < entry.key && first == block)
            })
            .collect();
        duplicates.sort_by_key(|block| std::cmp::Reverse(utf16_len(block)));
        for block in &duplicates {
            if let Some(index) = entry.text.find(block.as_str()) {
                let text = format!(
                    "{}{}{}",
                    &entry.text[..index],
                    marker(block),
                    &entry.text[index + block.len()..]
                );
                deduped.insert(entry.key, text);
                break;
            }
        }
    }
    deduped
}

/// The step config of a session-dedup run (legacy `stepConfig`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct DedupOptions {
    pub(crate) enabled: bool,
    pub(crate) min_block_chars: f64,
}

impl Default for DedupOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            min_block_chars: DEFAULT_MIN_BLOCK_CHARS,
        }
    }
}

impl DedupOptions {
    /// `enabled === false` turns it off; any number is the block size.
    #[cfg(test)]
    pub(crate) fn from_step_config(config: &serde_json::Map<String, Value>) -> Self {
        Self {
            enabled: config.get("enabled") != Some(&Value::Bool(false)),
            min_block_chars: config
                .get("minBlockChars")
                .and_then(Value::as_f64)
                .unwrap_or(DEFAULT_MIN_BLOCK_CHARS),
        }
    }
}

/// Legacy `sessionDedupEngine.apply` (exact pass): the body with repeated
/// blocks of past turns replaced, and how many texts changed.
pub(crate) fn apply_session_dedup(body: &Value, options: DedupOptions) -> (Value, usize) {
    if !options.enabled {
        return (body.clone(), 0);
    }
    let Some(messages) = messages_of(body).filter(|messages| !messages.is_empty()) else {
        return (body.clone(), 0);
    };
    let mut texts = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if role(message) == Some("system") {
            continue;
        }
        match message.get("content") {
            Some(Value::String(text)) => texts.push(Text {
                key: index as u64,
                message: index,
                text: text.clone(),
            }),
            Some(Value::Array(parts)) => {
                for (part_index, part) in parts.iter().enumerate() {
                    if let (Some("text"), Some(text)) = (
                        part.get("type").and_then(Value::as_str),
                        part.get("text").and_then(Value::as_str),
                    ) {
                        texts.push(Text {
                            key: index as u64 * 100_000 + part_index as u64 + 1,
                            message: index,
                            text: text.to_owned(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    if texts.is_empty() {
        return (body.clone(), 0);
    }
    let current_turn = messages
        .iter()
        .rposition(|message| role(message) == Some("assistant"))
        .map_or(0, |index| index + 1);
    let deduped = dedup_texts(&texts, options.min_block_chars, current_turn);
    if deduped.is_empty() {
        return (body.clone(), 0);
    }
    let messages = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            if role(message) == Some("system") {
                return message.clone();
            }
            match message.get("content") {
                Some(Value::String(_)) => match deduped.get(&(index as u64)) {
                    Some(text) => set_content(message, text.clone().into()),
                    None => message.clone(),
                },
                Some(Value::Array(parts)) => {
                    let parts = parts
                        .iter()
                        .enumerate()
                        .map(|(part_index, part)| {
                            let key = index as u64 * 100_000 + part_index as u64 + 1;
                            match (part.get("type").and_then(Value::as_str), deduped.get(&key)) {
                                (Some("text"), Some(text))
                                    if part.get("text").is_some_and(Value::is_string) =>
                                {
                                    let mut part = part.clone();
                                    part["text"] = text.clone().into();
                                    part
                                }
                                _ => part.clone(),
                            }
                        })
                        .collect();
                    set_content(message, Value::Array(parts))
                }
                _ => message.clone(),
            }
        })
        .collect();
    let count = deduped.len();
    (with_messages(body, messages), count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("lossless_compression_oracle.json")).unwrap()
    }

    fn lite_options(value: &Value) -> LiteOptions {
        LiteOptions {
            preserve_system_prompt: value["preserveSystemPrompt"] == true,
            compress_tool_results: value["compressToolResults"] != false,
            max_tool_length: value["maxToolLength"].as_f64(),
            supports_vision: value["supportsVision"].as_bool(),
        }
    }

    #[test]
    fn lite_compresses_like_the_legacy_engine() {
        let oracle = oracle();
        for (number, case) in oracle["liteCases"].as_array().unwrap().iter().enumerate() {
            let (body, techniques) = apply_lite(&case["body"], &lite_options(&case["options"]));
            let expected = if case["compressed"] == true {
                &case["out"]
            } else {
                &case["body"]
            };
            assert_eq!(body, *expected, "case {number}");
            assert_eq!(Value::from(techniques), case["techniques"], "case {number}");
        }
    }

    #[test]
    fn session_dedup_replaces_repeated_blocks_like_the_legacy_engine() {
        let oracle = oracle();
        for (number, case) in oracle["dedupCases"].as_array().unwrap().iter().enumerate() {
            let options = DedupOptions::from_step_config(case["stepConfig"].as_object().unwrap());
            let (body, count) = apply_session_dedup(&case["body"], options);
            let expected = if case["compressed"] == true {
                &case["out"]
            } else {
                &case["body"]
            };
            assert_eq!(body, *expected, "case {number}");
            assert_eq!(count > 0, case["compressed"] == true, "case {number}");
        }
    }

    #[test]
    fn whitespace_normalizes_like_the_legacy_regexes() {
        assert_eq!(normalize_whitespace("a\n\n\n\nb"), "a\n\nb");
        assert_eq!(normalize_whitespace("a  \nb\t\t"), "a\nb");
        assert_eq!(normalize_whitespace("a \r\nb \u{2028}c"), "a\r\nb\u{2028}c");
        assert_eq!(normalize_whitespace("a \u{a0}\n"), "a \u{a0}\n");
    }
}
