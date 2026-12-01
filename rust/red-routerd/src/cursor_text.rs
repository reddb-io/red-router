//! Cursor answer-text helpers, ported from the legacy
//! `open-sse/utils/kimiToolCallNarration.ts` (the history-dialect narration
//! scrubber and tool-call recovery) and `open-sse/utils/composerToolCalls.ts`
//! (the Composer DeepSeek-format inline tool-call parser).
//!
//! The legacy flattens a multi-turn history into one user text with its own
//! dialect ("Assistant called tool …", "Tool result (…):", "User:
//! <tool_result>…"). A model that mimics that dialect would stream it to the
//! client; the scrubber holds back text that may start such a construct,
//! drops the dialect and surfaces a narrated call as a structured tool call.
//! Composer models may write their tool calls inline between
//! `<｜tool▁calls▁begin｜>` markers; the parser holds those back and returns
//! the calls. Pinned by `cursor_text_oracle.json`.

use std::sync::OnceLock;

use crate::cursor_proto::{js_trim, js_trim_start};
use crate::kiro_eventstream::JsJson;

/// A recovered tool call: id, name and JSON arguments.
pub(crate) type Call = (String, String, String);

fn regex(cell: &'static OnceLock<regex::Regex>, pattern: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(pattern).unwrap_or_else(|_| unreachable!()))
}

fn narration_re() -> &'static regex::Regex {
    static CELL: OnceLock<regex::Regex> = OnceLock::new();
    regex(
        &CELL,
        r"Assistant called tool ([A-Za-z0-9_.\-:]+) \(((?:[^()]|\([^()]*\))*)\) with arguments: ",
    )
}

fn random_base36(length: usize) -> String {
    let mut bytes = vec![0_u8; length];
    let _ = getrandom::fill(&mut bytes);
    bytes
        .iter()
        .map(|byte| char::from_digit(u32::from(*byte) % 36, 36).unwrap_or('0'))
        .collect()
}

/// Legacy `genId`.
fn narration_id() -> String {
    format!("call_{}", random_base36(12))
}

fn narrated_id(raw: &str) -> Option<String> {
    (!raw.is_empty() && raw != "(unknown)" && raw != "unknown").then(|| raw.to_owned())
}

/// `JSON.parse` succeeds.
fn valid_json(text: &str) -> bool {
    serde_json::from_str::<JsJson>(text).is_ok()
}

// ─── JSON object scan ───────────────────────────────────────────────────────

#[derive(Clone, Copy, Default)]
struct JsonScan {
    depth: i64,
    in_string: bool,
    escaped: bool,
}

impl JsonScan {
    /// Legacy `stepJsonScan`: true when `ch` closes the outermost object.
    fn step(&mut self, ch: char) -> bool {
        if self.escaped {
            self.escaped = false;
            return false;
        }
        match ch {
            '\\' => self.escaped = true,
            '"' => self.in_string = !self.in_string,
            _ if self.in_string => {}
            '{' => self.depth += 1,
            '}' => {
                self.depth -= 1;
                return self.depth == 0;
            }
            _ => {}
        }
        false
    }
}

/// Legacy `scanJsonObjectEnd`: the byte after the object starting at `start`.
fn json_object_end(text: &str, start: usize) -> Option<usize> {
    if !text[start..].starts_with('{') {
        return None;
    }
    let mut scan = JsonScan::default();
    text[start..]
        .char_indices()
        .find(|(_, ch)| scan.step(*ch))
        .map(|(index, ch)| start + index + ch.len_utf8())
}

/// Legacy `recoverKimiToolCallNarration`: the first narrated call of an
/// answer, and the answer without it.
pub(crate) fn recover(text: &str) -> Option<(String, Vec<Call>)> {
    static DELIMS: OnceLock<regex::Regex> = OnceLock::new();
    static SPACES: OnceLock<regex::Regex> = OnceLock::new();
    let found = narration_re().captures(text)?;
    let whole = found.get(0)?;
    let json_start = whole.end();
    let json_end = json_object_end(text, json_start)?;
    let arguments = &text[json_start..json_end];
    if !valid_json(arguments) {
        return None;
    }
    let tail = regex(
        &DELIMS,
        r"(?:\s*(?:<\|(?:close|sep)\|>|argument|call|tools|name))+",
    )
    .replace_all(&text[json_end..], " ");
    let tail = regex(&SPACES, r"\s+").replace_all(&tail, " ");
    let tail = js_trim(&tail);
    let before = text[..whole.start()].trim_end_matches(char::is_whitespace);
    let content = if tail.is_empty() {
        before.to_owned()
    } else if before.is_empty() {
        tail.to_owned()
    } else {
        format!("{before}\n{tail}")
    };
    let name = found.get(1).map_or("", |name| name.as_str()).to_owned();
    let id = narrated_id(found.get(2).map_or("", |id| id.as_str())).unwrap_or_else(narration_id);
    Some((content, vec![(id, name, arguments.to_owned())]))
}

// ─── Streaming scrubber ─────────────────────────────────────────────────────

const TRIGGERS: [&str; 4] = [
    "Assistant called tool",
    "Tool result (",
    "<tool_result>",
    "User:",
];
const MAX_TRIGGER_LEN: usize = 20;
const NARRATION_MARKER: &str = " with arguments: ";
const XML_OPEN: &str = "<tool_result>";
const XML_CLOSE: &str = "</tool_result>";
const DELIM_KEYWORDS: [&str; 4] = ["argument", "call", "tools", "name"];

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Scan,
    NarrationHead,
    NarrationJson,
    Delimiters,
    Xml,
    LineDrop,
    UserWait,
}

/// Legacy `createNarrationStreamScrubber`: `feed` returns the text safe to
/// stream; narrated calls collect in `calls`.
pub(crate) struct Scrubber {
    state: State,
    buffer: String,
    out: String,
    json_scanned: usize,
    json: JsonScan,
    name: String,
    id: String,
    /// Narrated tool calls surfaced since the last drain.
    pub(crate) calls: Vec<Call>,
}

impl Default for Scrubber {
    fn default() -> Self {
        Scrubber {
            state: State::Scan,
            buffer: String::new(),
            out: String::new(),
            json_scanned: 0,
            json: JsonScan::default(),
            name: String::new(),
            id: String::new(),
            calls: Vec::new(),
        }
    }
}

/// `DELIM_KEYWORD_RE`: a delimiter keyword followed by `<|` (its length).
fn delim_keyword(buffer: &str) -> Option<usize> {
    DELIM_KEYWORDS.iter().find_map(|keyword| {
        buffer
            .strip_prefix(keyword)
            .filter(|rest| {
                rest.trim_start_matches(char::is_whitespace)
                    .starts_with("<|")
            })
            .map(|_| keyword.len())
    })
}

fn delim_token() -> &'static regex::Regex {
    static CELL: OnceLock<regex::Regex> = OnceLock::new();
    regex(&CELL, r"^\s*<\|(?:close|sep)\|>")
}

fn delim_keyword_token() -> &'static regex::Regex {
    static CELL: OnceLock<regex::Regex> = OnceLock::new();
    regex(
        &CELL,
        r"^(?:argument|call|tools|name)\s*<\|(?:close|sep)\|>",
    )
}

/// Legacy `delimPartial`: the buffer may still become a delimiter.
fn delim_partial(buffer: &str) -> bool {
    static PARTIAL: OnceLock<regex::Regex> = OnceLock::new();
    static KEYWORD_PARTIAL: OnceLock<regex::Regex> = OnceLock::new();
    let trimmed = js_trim_start(buffer);
    trimmed.is_empty()
        || regex(&PARTIAL, r"^<\|?(?:(?:c|cl|clo|clos|close|s|se|sep)\|?)?$").is_match(trimmed)
        || delim_keyword(trimmed).is_some()
        || regex(
            &KEYWORD_PARTIAL,
            r"^(?:(?:a|ar|arg|argu|argum|argume|argumen|argument|c|ca|cal|call|t|to|too|tool|tools|n|na|nam|name)\s*)?(?:<\|?(?:(?:c|cl|clo|clos|close|s|se|sep)\|?)?)?$",
        )
        .is_match(trimmed)
}

impl Scrubber {
    fn flush(&mut self, text: &str) {
        self.out.push_str(text);
    }

    /// Legacy `safeLen`: the buffer up to a suffix that may start a trigger.
    fn safe_len(&self) -> usize {
        let buffer = &self.buffer;
        for start in buffer.len().saturating_sub(MAX_TRIGGER_LEN)..buffer.len() {
            let Some(suffix) = buffer.get(start..) else {
                continue;
            };
            if TRIGGERS
                .iter()
                .any(|trigger| trigger.starts_with(suffix) && suffix.len() < trigger.len())
            {
                return start;
            }
        }
        buffer.len()
    }

    fn scan(&mut self) {
        let best = TRIGGERS
            .iter()
            .filter_map(|trigger| self.buffer.find(trigger).map(|index| (index, *trigger)))
            .min_by_key(|(index, _)| *index);
        let Some((index, trigger)) = best else {
            let safe = self.safe_len();
            let text: String = self.buffer.drain(..safe).collect();
            self.flush(&text);
            return;
        };
        let text: String = self.buffer.drain(..index).collect();
        self.flush(&text);
        match trigger {
            "Assistant called tool" => {
                self.state = State::NarrationHead;
                self.narration_head();
            }
            "Tool result (" => {
                self.state = State::LineDrop;
                self.line_drop();
            }
            "<tool_result>" => {
                self.buffer.drain(..XML_OPEN.len());
                self.state = State::Xml;
                self.xml();
            }
            _ => {
                self.state = State::UserWait;
                self.user();
            }
        }
    }

    fn xml(&mut self) {
        if let Some(end) = self.buffer.find(XML_CLOSE) {
            let mut rest = self.buffer[end + XML_CLOSE.len()..].to_owned();
            if rest.starts_with('\n') {
                rest.remove(0);
            }
            self.buffer = rest;
            self.state = State::Scan;
            self.scan();
        }
    }

    /// Legacy `userCompatible`.
    fn user_compatible(&mut self, post: &str) -> bool {
        let rest = js_trim_start(post);
        if let Some(after) = rest.strip_prefix(XML_OPEN) {
            self.buffer = after.to_owned();
            self.state = State::Xml;
            self.xml();
            return true;
        }
        rest.is_empty() || XML_OPEN.starts_with(rest)
    }

    fn user(&mut self) {
        let post = self.buffer["User:".len()..].to_owned();
        if self.user_compatible(&post) {
            return;
        }
        self.flush("User:");
        self.buffer = post;
        self.state = State::Scan;
        self.scan();
    }

    fn narration_head(&mut self) {
        let newline = self.buffer.find('\n');
        let marker = self.buffer.find(NARRATION_MARKER);
        if let Some(marker) =
            marker.filter(|marker| newline.is_none_or(|newline| *marker < newline))
        {
            let end = marker + NARRATION_MARKER.len();
            let head = &self.buffer[..end];
            let found = narration_re().captures(head);
            self.name = found
                .as_ref()
                .and_then(|found| found.get(1))
                .map_or_else(String::new, |name| name.as_str().to_owned());
            self.id = found
                .as_ref()
                .and_then(|found| found.get(2))
                .and_then(|id| narrated_id(id.as_str()))
                .unwrap_or_default();
            self.buffer.drain(..end);
            self.json_scanned = 0;
            self.json = JsonScan::default();
            self.state = State::NarrationJson;
            self.narration_json();
            return;
        }
        if let Some(newline) = newline {
            let text: String = self.buffer.drain(..=newline).collect();
            self.flush(&text);
            self.state = State::Scan;
            self.scan();
        }
    }

    fn narration_json(&mut self) {
        let start = self.json_scanned;
        let mut closed = None;
        for (offset, ch) in self.buffer[start..].char_indices() {
            self.json_scanned = start + offset + ch.len_utf8();
            if self.json.step(ch) {
                closed = Some(self.json_scanned);
                break;
            }
        }
        let Some(end) = closed else {
            return;
        };
        let arguments: String = self.buffer.drain(..end).collect();
        if !self.name.is_empty() && valid_json(&arguments) {
            let id = if self.id.is_empty() {
                narration_id()
            } else {
                self.id.clone()
            };
            self.calls.push((id, self.name.clone(), arguments));
        }
        self.state = State::Delimiters;
        self.delimiters();
    }

    fn delimiters(&mut self) {
        loop {
            if let Some(token) = delim_token().find(&self.buffer) {
                self.buffer.drain(..token.end());
                if let Some(keyword) = delim_keyword(&self.buffer) {
                    self.buffer.drain(..keyword);
                }
                continue;
            }
            if let Some(token) = delim_keyword_token().find(&self.buffer) {
                self.buffer.drain(..token.end());
                continue;
            }
            if delim_partial(&self.buffer) {
                return;
            }
            self.buffer = self
                .buffer
                .trim_start_matches(char::is_whitespace)
                .to_owned();
            self.state = State::Scan;
            self.scan();
            return;
        }
    }

    fn line_drop(&mut self) {
        if let Some(newline) = self.buffer.find('\n') {
            self.buffer.drain(..=newline);
            self.state = State::Scan;
            self.scan();
        }
    }

    fn step(&mut self) {
        match self.state {
            State::Scan => self.scan(),
            State::NarrationHead => self.narration_head(),
            State::NarrationJson => self.narration_json(),
            State::Delimiters => self.delimiters(),
            State::Xml => self.xml(),
            State::LineDrop => self.line_drop(),
            State::UserWait => self.user(),
        }
    }

    /// Legacy `feed`: the text of `delta` (and what it released) safe to
    /// stream.
    pub(crate) fn feed(&mut self, delta: &str) -> String {
        if delta.is_empty() {
            return String::new();
        }
        self.buffer.push_str(delta);
        self.out.clear();
        for _ in 0..50 {
            let before = self.state;
            self.step();
            if self.state == before {
                break;
            }
        }
        std::mem::take(&mut self.out)
    }

    /// Legacy `finish`: the held text that can no longer become dialect.
    pub(crate) fn finish(&mut self) -> String {
        self.out.clear();
        match self.state {
            State::Scan | State::NarrationHead => {
                let buffer = std::mem::take(&mut self.buffer);
                self.flush(&buffer);
            }
            State::UserWait => {
                let rest = js_trim_start(&self.buffer["User:".len()..]);
                let text = if XML_OPEN.starts_with(rest) && !rest.is_empty() {
                    "User:".to_owned()
                } else {
                    self.buffer.clone()
                };
                self.flush(&text);
            }
            _ => {}
        }
        self.buffer.clear();
        self.state = State::Scan;
        std::mem::take(&mut self.out)
    }
}

/// Legacy `scrubKimiNarrationText(text).content`.
pub(crate) fn scrub(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut scrubber = Scrubber::default();
    scrubber.feed(text) + &scrubber.finish()
}

// ─── Composer inline tool calls ─────────────────────────────────────────────

const FW: &str = "[\u{ff5c}|]";
const SEP: &str = "[\u{2581}_]";

fn composer_re(cell: &'static OnceLock<regex::Regex>, inner: &str) -> &'static regex::Regex {
    cell.get_or_init(|| {
        let pattern = inner.replace("{FW}", FW).replace("{SEP}", SEP);
        regex::Regex::new(&pattern).unwrap_or_else(|_| unreachable!())
    })
}

fn outer_re() -> &'static regex::Regex {
    static CELL: OnceLock<regex::Regex> = OnceLock::new();
    composer_re(
        &CELL,
        "(?is)<{FW}tool{SEP}calls{SEP}begin{FW}>(.*?)<{FW}tool{SEP}calls{SEP}end{FW}>",
    )
}

fn inner_re() -> &'static regex::Regex {
    static CELL: OnceLock<regex::Regex> = OnceLock::new();
    composer_re(
        &CELL,
        "(?is)<{FW}tool{SEP}call{SEP}begin{FW}>(.*?)<{FW}tool{SEP}call{SEP}end{FW}>",
    )
}

fn separator_re() -> &'static regex::Regex {
    static CELL: OnceLock<regex::Regex> = OnceLock::new();
    composer_re(&CELL, "(?i)<{FW}tool{SEP}sep{FW}>")
}

fn open_re() -> &'static regex::Regex {
    static CELL: OnceLock<regex::Regex> = OnceLock::new();
    composer_re(&CELL, "(?i)<{FW}tool{SEP}calls{SEP}begin{FW}>")
}

fn partial_open_re() -> &'static regex::Regex {
    static CELL: OnceLock<regex::Regex> = OnceLock::new();
    composer_re(
        &CELL,
        "(?i)<{FW}?(?:t(?:o(?:o(?:l(?:{SEP}(?:c(?:a(?:l(?:l(?:s)?(?:{SEP}(?:b(?:e(?:g(?:i(?:n{FW}?>?)?)?)?)?)?)?)?)?)?)?)?)?)?)?)?$",
    )
}

/// Legacy `generateToolCallId` of the Composer parser.
fn composer_id(index: usize) -> String {
    let mut bytes = [0_u8; 5];
    let _ = getrandom::fill(&mut bytes);
    format!("call_{}{index}", hex::encode(bytes))
}

/// Legacy `coerceArgValue`.
fn coerce(raw: &str) -> JsJson {
    if raw.is_empty() {
        return JsJson::String(String::new());
    }
    let stripped = js_trim(raw);
    if (stripped.starts_with('{') && stripped.ends_with('}'))
        || (stripped.starts_with('[') && stripped.ends_with(']'))
    {
        if let Ok(value) = serde_json::from_str::<JsJson>(stripped) {
            return value;
        }
    }
    match stripped {
        "true" => return JsJson::Bool(true),
        "false" => return JsJson::Bool(false),
        "null" => return JsJson::Null,
        _ => {}
    }
    let digits = stripped.strip_prefix('-').unwrap_or(stripped);
    if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        if let Ok(number) = stripped.parse::<f64>() {
            if number.abs() <= 9_007_199_254_740_991.0 {
                return JsJson::Number(number);
            }
        }
    }
    if let Some((whole, fraction)) = digits.split_once('.') {
        if whole.bytes().all(|byte| byte.is_ascii_digit())
            && !fraction.is_empty()
            && fraction.bytes().all(|byte| byte.is_ascii_digit())
        {
            if let Ok(number) = format!(
                "{}0{digits}",
                if stripped.starts_with('-') { "-" } else { "" }
            )
            .parse::<f64>()
            {
                if number.is_finite() {
                    return JsJson::Number(number);
                }
            }
        }
    }
    JsJson::String(raw.to_owned())
}

/// Legacy `parseInnerCall`: the name and JSON arguments of one call.
fn inner_call(body: &str) -> Option<(String, String)> {
    let trimmed = js_trim(body);
    let mut segments = separator_re().split(trimmed);
    let name = js_trim(segments.next().unwrap_or_default()).to_owned();
    if name.is_empty() {
        return None;
    }
    let mut args: Vec<(String, JsJson)> = Vec::new();
    for segment in segments {
        if segment.is_empty() {
            continue;
        }
        let (key, value) = match segment.find('\n') {
            Some(newline) => (js_trim(&segment[..newline]), &segment[newline + 1..]),
            None => match segment.char_indices().find(|(_, ch)| ch.is_whitespace()) {
                Some((space, ch)) => (
                    js_trim(&segment[..space]),
                    js_trim(&segment[space + ch.len_utf8()..]),
                ),
                None => (js_trim(segment), ""),
            },
        };
        if key.is_empty() {
            continue;
        }
        let value = coerce(value.trim_end_matches('\n'));
        match args.iter_mut().find(|(name, _)| name == key) {
            Some(member) => member.1 = value,
            None => args.push((key.to_owned(), value)),
        }
    }
    Some((name, JsJson::Object(args).stringify()))
}

fn block_calls(block: &str) -> Vec<Call> {
    inner_re()
        .captures_iter(block)
        .filter_map(|found| inner_call(found.get(1).map_or("", |body| body.as_str())))
        .enumerate()
        .map(|(index, (name, arguments))| (composer_id(index), name, arguments))
        .collect()
}

/// Legacy `parseComposerToolCalls`: the answer without the inline block, and
/// the block's calls.
pub(crate) fn parse_composer(text: &str) -> (String, Vec<Call>) {
    let Some(found) = outer_re().captures(text) else {
        return (text.to_owned(), Vec::new());
    };
    let Some(whole) = found.get(0) else {
        return (text.to_owned(), Vec::new());
    };
    let calls = block_calls(found.get(1).map_or("", |block| block.as_str()));
    let residual = format!("{}{}", &text[..whole.start()], &text[whole.end()..]);
    (js_trim(&residual).to_owned(), calls)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(units)` on UTF-16 code units.
fn utf16_from(text: &str, units: usize) -> &str {
    let mut count = 0;
    for (index, ch) in text.char_indices() {
        if count >= units {
            return &text[index..];
        }
        count += ch.len_utf16();
    }
    ""
}

/// One step of the Composer stream parser.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Fed {
    pub(crate) safe_delta: String,
    pub(crate) ready: bool,
    pub(crate) calls: Vec<Call>,
    /// Text is held back for a marker (read by the oracle test only).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) holdback: bool,
}

/// Legacy Composer `StreamingState` (`emitted` in UTF-16 code units).
#[derive(Debug, Default)]
pub(crate) struct ComposerStream {
    pub(crate) emitted: usize,
    done: bool,
}

impl ComposerStream {
    fn release(&mut self, safe: &str) -> String {
        let delta = if utf16_len(safe) > self.emitted {
            utf16_from(safe, self.emitted).to_owned()
        } else {
            String::new()
        };
        self.emitted = utf16_len(safe);
        delta
    }

    /// Legacy `feedStreamingChunk`: `accumulated` is the whole visible text so
    /// far.
    pub(crate) fn feed(&mut self, accumulated: &str) -> Fed {
        if self.done || accumulated.is_empty() {
            return Fed::default();
        }
        if let Some(found) = outer_re().captures(accumulated) {
            let start = found.get(0).map_or(0, |whole| whole.start());
            let calls = block_calls(found.get(1).map_or("", |block| block.as_str()));
            let safe_delta = self.release(&accumulated[..start]);
            self.done = true;
            return Fed {
                safe_delta,
                ready: true,
                calls,
                holdback: false,
            };
        }
        if let Some(found) = open_re()
            .find(accumulated)
            .or_else(|| partial_open_re().find(accumulated))
        {
            return Fed {
                safe_delta: self.release(&accumulated[..found.start()]),
                holdback: true,
                ..Fed::default()
            };
        }
        Fed {
            safe_delta: self.release(accumulated),
            ..Fed::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> JsJson {
        serde_json::from_str(include_str!("cursor_text_oracle.json")).unwrap()
    }

    fn items<'a>(value: &'a JsJson, key: &str) -> &'a [JsJson] {
        match value.get(key) {
            Some(JsJson::Array(items)) => items,
            _ => panic!("{key} is not an array"),
        }
    }

    fn str_of<'a>(value: &'a JsJson, key: &str) -> &'a str {
        value.get(key).and_then(JsJson::as_str).unwrap_or_default()
    }

    /// Calls as the oracle records them (generated ids masked).
    fn calls_json(calls: &[Call], keep: impl Fn(&str) -> bool) -> JsJson {
        JsJson::Array(
            calls
                .iter()
                .map(|(id, name, arguments)| {
                    JsJson::Object(vec![
                        (
                            "id".to_owned(),
                            JsJson::String(if keep(id) {
                                id.clone()
                            } else {
                                "<random>".to_owned()
                            }),
                        ),
                        ("name".to_owned(), JsJson::String(name.clone())),
                        ("arguments".to_owned(), JsJson::String(arguments.clone())),
                    ])
                })
                .collect(),
        )
    }

    fn kept(id: &str) -> bool {
        id.starts_with("call_given") || id == "call(2)"
    }

    fn chunks(text: &str, size: usize) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        chars
            .chunks(size)
            .map(|chunk| chunk.iter().collect())
            .collect()
    }

    #[test]
    fn the_narration_scrubber_matches_the_legacy() {
        let oracle = oracle();
        for case in items(&oracle, "scrub") {
            let text = str_of(case, "text");
            let runs = case.get("runs").unwrap();
            for (name, pieces) in [
                ("whole", vec![text.to_owned()]),
                ("chars", chunks(text, 1)),
                ("seven", chunks(text, 7)),
            ] {
                let run = runs.get(name).unwrap();
                let mut scrubber = Scrubber::default();
                let deltas: Vec<JsJson> = pieces
                    .iter()
                    .map(|piece| JsJson::String(scrubber.feed(piece)))
                    .collect();
                let finish = scrubber.finish();
                assert_eq!(
                    JsJson::Array(deltas),
                    *run.get("deltas").unwrap(),
                    "{name}: {}",
                    case.stringify()
                );
                assert_eq!(
                    finish,
                    str_of(run, "finish"),
                    "{name}: {}",
                    case.stringify()
                );
                assert_eq!(
                    calls_json(&scrubber.calls, kept),
                    *run.get("calls").unwrap(),
                    "{name}: {}",
                    case.stringify()
                );
            }
            assert_eq!(
                scrub(text),
                str_of(case.get("scrubbed").unwrap(), "content"),
                "{}",
                case.stringify()
            );
            let recovered = recover(text).map(|(content, calls)| {
                JsJson::Object(vec![
                    ("content".to_owned(), JsJson::String(content)),
                    ("calls".to_owned(), calls_json(&calls, kept)),
                ])
            });
            assert_eq!(
                recovered.unwrap_or(JsJson::Null),
                *case.get("recovered").unwrap(),
                "{}",
                case.stringify()
            );
        }
    }

    #[test]
    fn the_composer_parser_matches_the_legacy() {
        let oracle = oracle();
        for case in items(&oracle, "parsed") {
            let (content, calls) = parse_composer(str_of(case, "text"));
            assert_eq!(content, str_of(case, "content"), "{}", case.stringify());
            assert_eq!(
                calls_json(&calls, |_| false),
                *case.get("calls").unwrap(),
                "{}",
                case.stringify()
            );
        }
        for case in items(&oracle, "streams") {
            let mut stream = ComposerStream::default();
            let mut prefix = String::new();
            let steps = items(case, "steps");
            for (ch, step) in str_of(case, "text").chars().zip(steps) {
                prefix.push(ch);
                let fed = stream.feed(&prefix);
                let expected = match step {
                    JsJson::Array(values) => values,
                    _ => panic!("step is not an array"),
                };
                assert_eq!(JsJson::String(fed.safe_delta), expected[0], "{prefix:?}");
                assert_eq!(JsJson::Bool(fed.ready), expected[1], "{prefix:?}");
                assert_eq!(JsJson::Bool(fed.holdback), expected[2], "{prefix:?}");
                assert_eq!(calls_json(&fed.calls, |_| false), expected[3], "{prefix:?}");
            }
        }
    }
}
