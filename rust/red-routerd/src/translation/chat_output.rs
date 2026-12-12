//! Client stage of the Claude → OpenAI Chat translation. Neither a native
//! Messages answer nor the internal Chat pivot for another wire format should
//! be sanitized as an OpenAI client response. Usage is owned by the ledger.

use crate::reasoning_placeholder::strip_internal_reasoning_placeholder;
use crate::responses_client_stream::should_parse_textual_reasoning_tags;
use crate::responses_client_translation::{
    strip_internal_tool_envelope, strip_obfuscation_zero_width,
};
use axum::http::HeaderMap;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

#[derive(Clone, Copy, Default)]
pub(crate) struct Options {
    pub(crate) marker: bool,
    strip_reasoning: bool,
}

impl Options {
    /// Legacy resolveSuppressThinkClose and isStripReasoningRequested. The two
    /// headers have different truth tables and apply to different transports.
    pub(crate) fn read(headers: &HeaderMap) -> Self {
        let enabled = |key: &str, values: &[&str]| {
            headers
                .get(key)
                .and_then(|h| h.to_str().ok())
                .is_some_and(|v| {
                    values
                        .iter()
                        .any(|item| v.trim().eq_ignore_ascii_case(item))
                })
        };
        Self {
            marker: enabled("x-omniroute-thinking-marker", &["on", "true", "1", "keep"]),
            strip_reasoning: enabled("x-omniroute-strip-reasoning", &["true", "1", "yes"]),
        }
    }

    pub(crate) fn custom_output(self, stream: bool) -> bool {
        if stream {
            self.marker
        } else {
            self.strip_reasoning
        }
    }

    /// translateNonStreamingResponse first checks the actual upstream model.
    /// sanitizeOpenAIResponse additionally checks the selected route, but
    /// only if no native reasoning was returned. Do not touch usage here.
    pub(crate) fn sanitize(self, answer: &mut Value, provider: &str, model: &str) {
        let inline =
            should_parse_textual_reasoning_tags("", answer["model"].as_str().unwrap_or(""));
        let Some(obj) = answer
            .pointer_mut("/choices/0/message")
            .and_then(Value::as_object_mut)
        else {
            return;
        };
        let mut text = take_string(obj, "content");
        let mut reasoning = take_string(obj, "reasoning_content");
        if inline {
            text = extract(&text, &mut reasoning);
        }
        text = strip_internal_reasoning_placeholder(&strip_internal_tool_envelope(&text));
        if reasoning.is_empty() && should_parse_textual_reasoning_tags(provider, model) {
            text = extract(&text, &mut reasoning);
        }
        obj.insert("content".into(), collapse(text).into());
        if !self.strip_reasoning {
            let cleaned = strip_internal_reasoning_placeholder(&reasoning);
            if !cleaned.is_empty() {
                obj.insert("reasoning_content".into(), cleaned.into());
            }
        }
        clean_arguments(obj);
    }
}

fn take_string(obj: &mut Map<String, Value>, field: &str) -> String {
    match obj.remove(field) {
        Some(Value::String(text)) => text,
        _ => String::new(),
    }
}

fn clean_arguments(obj: &mut Map<String, Value>) {
    if let Some(Value::Array(calls)) = obj.get_mut("tool_calls") {
        for call in calls {
            if let Some(Value::String(args)) = call.pointer_mut("/function/arguments") {
                *args = strip_obfuscation_zero_width(args);
            }
        }
    }
}

fn collapse(text: String) -> String {
    static EXCESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());
    if text.contains("\n\n\n") {
        EXCESS.replace_all(&text, "\n\n").into_owned()
    } else {
        text
    }
}

/// sanitizeStreamingChunk, restricted to deltas we actually construct. No
/// trimming between chunks, no JSON-only strip header, no synthetic usage.
pub(crate) fn sanitize_delta(delta: &mut Value) -> bool {
    let Some(obj) = delta.as_object_mut() else {
        return false;
    };
    if let Some(Value::String(text)) = obj.get_mut("content") {
        *text = collapse(strip_obfuscation_zero_width(text));
        return !text.is_empty();
    }
    if let Some(Value::String(text)) = obj.get_mut("reasoning_content") {
        *text = strip_obfuscation_zero_width(&strip_internal_reasoning_placeholder(text));
        return !text.is_empty();
    }
    clean_arguments(obj);
    true
}

// Legacy responseSanitizer/reasoning.ts. Build four alternatives so each
// opening tag must have the same closing name, without regex backreferences.
const NAMES: &str = "think|thinking|thought|internal_thought";
static COMPLETE: LazyLock<Regex> = LazyLock::new(|| {
    let tags = NAMES
        .split('|')
        .map(|tag| format!(r"<{tag}(?-u:\b)[^>]*>(.*?)</{tag}>"))
        .collect::<Vec<_>>();
    Regex::new(&format!("(?is){}", tags.join("|"))).unwrap()
});
static CLOSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)</(?:{NAMES})>")).unwrap());
static FRAGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)</?(?:{NAMES})(?-u:\b)[^>]*>")).unwrap());
static OPEN_TAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)<(?:{NAMES})(?:\s[^>]*)?(?:>|\r?\n)")).unwrap());
static CONTENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<content(?-u:\b)[^>]*>").unwrap());
static EMPTY_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\s|§[0-9]+§)*$").unwrap());

fn append(reasoning: &mut String, fragment: &str) {
    if !fragment.is_empty() {
        if !reasoning.is_empty() {
            reasoning.push_str("\n\n");
        }
        reasoning.push_str(fragment);
    }
}

fn extract(text: &str, reasoning: &mut String) -> String {
    let mut parts = String::new();
    let mut matched = false;
    let cleaned = COMPLETE.replace_all(text, |caps: &regex::Captures<'_>| {
        matched = true;
        for part in caps.iter().skip(1).flatten() {
            append(&mut parts, part.as_str().trim());
        }
        ""
    });
    let mut visible = cleaned.as_ref();
    if !matched {
        if let Some(close) = CLOSE.find(visible).filter(|m| m.start() > 0) {
            let tail = &visible[close.end()..];
            let prefix = FRAGMENT.replace_all(&visible[..close.start()], "");
            if CONTENT.is_match(tail) && !prefix.trim().is_empty() {
                append(reasoning, prefix.trim());
                return tail.trim().to_owned();
            }
        }
    }
    if let Some(open) = OPEN_TAIL.find(visible) {
        matched = true;
        append(&mut parts, visible[open.end()..].trim());
        visible = &visible[..open.start()];
        if EMPTY_PREFIX.is_match(visible) {
            visible = "";
        }
    }
    if !matched {
        return text.to_owned();
    }
    if let Some(content) = CONTENT.find(visible).filter(|m| m.start() > 0) {
        let prefix = FRAGMENT.replace_all(&visible[..content.start()], "");
        append(reasoning, prefix.trim());
        visible = &visible[content.start()..];
    }
    append(reasoning, &parts);
    visible.trim().to_owned()
}

/// Legacy thinkTagParser.ts. Before activation, untagged deltas are forwarded
/// immediately. Afterwards only the last tag-width suffix crosses a delta.
#[derive(Default)]
pub(crate) struct ThinkParser {
    active: bool,
    inside: bool,
    tail: String,
}

const OPEN_TAG: &str = "<think>";
const CLOSE_TAG: &str = "</think>";

#[cfg(test)]
pub(crate) fn oracle_options(chat: &Value) -> Options {
    let mut headers = HeaderMap::new();
    if let Some(values) = chat["headers"].as_object() {
        for (key, value) in values {
            let key = axum::http::HeaderName::from_bytes(key.as_bytes()).unwrap();
            headers.insert(key, value.as_str().unwrap().parse().unwrap());
        }
    }
    Options::read(&headers)
}

impl ThinkParser {
    pub(crate) fn for_route(provider: &str, model: &str) -> Option<Self> {
        should_parse_textual_reasoning_tags(provider, model).then(Self::default)
    }

    /// Returns (reasoning_content, content). Use UTF-16 widths like JS, but
    /// never split a scalar at the suffix boundary.
    pub(crate) fn push(&mut self, text: &str) -> (String, String) {
        if !self.active {
            if !text.contains(OPEN_TAG)
                && !(1..OPEN_TAG.len()).any(|len| text.ends_with(&OPEN_TAG[..len]))
            {
                return (String::new(), text.to_owned());
            }
            self.active = true;
        }
        self.tail.push_str(text);
        let mut buf = self.tail.as_str();
        let (mut reasoning, mut content) = (String::new(), String::new());
        while !buf.is_empty() {
            let (tag, out) = if self.inside {
                (CLOSE_TAG, &mut reasoning)
            } else {
                (OPEN_TAG, &mut content)
            };
            if let Some((prefix, rest)) = buf.split_once(tag) {
                out.push_str(prefix);
                buf = rest;
                self.inside = !self.inside;
            } else {
                if buf.encode_utf16().take(tag.len() + 1).count() > tag.len() {
                    let mut units = 0;
                    let mut cut = buf.len();
                    for (index, ch) in buf.char_indices().rev() {
                        units += ch.len_utf16();
                        cut = index;
                        if units >= tag.len() - 1 {
                            break;
                        }
                    }
                    out.push_str(&buf[..cut]);
                    buf = &buf[cut..];
                }
                break;
            }
        }
        self.tail = buf.to_owned();
        (reasoning, content)
    }

    pub(crate) fn flush(&mut self) -> (String, String) {
        let tail = std::mem::take(&mut self.tail);
        if self.inside {
            (tail, String::new())
        } else {
            (String::new(), tail)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn custom_client_headers_only_bypass_the_matching_cache_transport() {
        let marker = oracle_options(&json!({"headers":{"x-omniroute-thinking-marker":"keep"}}));
        let strip = oracle_options(&json!({"headers":{"x-omniroute-strip-reasoning":"1"}}));
        assert!(marker.custom_output(true));
        assert!(!marker.custom_output(false));
        assert!(strip.custom_output(false));
        assert!(!strip.custom_output(true));
        for stream in [true, false] {
            assert!(!Options::default().custom_output(stream));
        }
    }

    #[test]
    fn split_tags_never_split_unicode_or_lose_the_tail() {
        let raw = "前👩‍💻<think>💡測試élève</think>💻última linha <th";
        for at in raw.char_indices().map(|(index, _)| index) {
            let mut parser = ThinkParser::for_route("minimax", "MiniMax-M3").unwrap();
            let (left, right) = raw.split_at(at);
            let (mut why, mut answer) = parser.push(left);
            let (right_why, right_answer) = parser.push(right);
            let (tail_why, tail_answer) = parser.flush();
            why.push_str(&right_why);
            why.push_str(&tail_why);
            answer.push_str(&right_answer);
            answer.push_str(&tail_answer);
            assert_eq!(why, "💡測試élève", "{at}");
            assert_eq!(answer, "前👩‍💻💻última linha <th", "{at}");
        }
    }
}
