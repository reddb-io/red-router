//! DeepSeek-V4-Flash's inline calls (open-sse/utils/dsmlToolCalls.ts).
//! The scanner owns a partial marker, not a copy of every delta received:
//! a long argument fragmented over many chunks is scanned only once.

use super::{js_trim, TextToolCall};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

static OPEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^<[｜|]DSML[｜|]:([a-zA-Z0-9_]+)[^>]*>$").unwrap());
static CLOSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^</[｜|]DSML[｜|](:[a-zA-Z0-9_]+|parameter|invoke|tool_calls)\s*>$").unwrap()
});
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?si)<parameter\s+name="([^"]*)"[^>]*>(.*?)</parameter>"#).unwrap()
});
static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([A-Za-z0-9_]+)>").unwrap());

fn arguments(body: &str) -> Value {
    let mut args = Map::new();
    // A nested element of a named argument is part of the argument's text.
    let mut named = NAMED.captures_iter(body).peekable();
    let mut rest = body;
    while !rest.is_empty() {
        let next = named.peek().map(|m| m.get(0).unwrap().start());
        let end = next.unwrap_or(body.len()) - (body.len() - rest.len());
        let mut bare = &rest[..end];
        while let Some(found) = BARE.captures(bare) {
            let key = &found[1];
            bare = &bare[found.get(0).unwrap().end()..];
            let close = format!("</{key}>");
            // On malformed input do not rescan the entire body for every
            // unmatched opening tag.
            let Some(index) = bare.find(&close) else {
                break;
            };
            args.insert(key.to_owned(), json!(js_trim(&bare[..index])));
            bare = &bare[index + close.len()..];
        }
        let Some(found) = named.next() else { break };
        args.insert(found[1].to_owned(), json!(js_trim(&found[2])));
        rest = &body[found.get(0).unwrap().end()..];
    }
    Value::Object(args)
}

fn call_id() -> String {
    let mut bytes = [0; 5];
    if getrandom::fill(&mut bytes).is_err() {
        return super::sanitize_tool_id("");
    }
    format!("call_dsml_{}", hex::encode(bytes))
}

const PIPES: [char; 2] = ['|', '｜'];

fn potential_marker(tag: &str) -> bool {
    let prefix = tag.to_ascii_lowercase();
    let body = prefix.strip_prefix("</").unwrap_or(&prefix[1..]);
    body.is_empty()
        || body.strip_prefix(PIPES).is_some_and(|rest| {
            "dsml".starts_with(rest)
                || rest
                    .strip_prefix("dsml")
                    .is_some_and(|tail| tail.starts_with(PIPES))
        })
        || "</parameter>".starts_with(&prefix)
        || "</invoke>".starts_with(&prefix)
}

// Keep the same bound as the hub's largest buffered SSE event. An
// oversized call is discarded through its closing tag, never executed.
const MAX_ARGUMENT_BYTES: usize = 16 << 20;
const MAX_TAG_BYTES: usize = 4096;

struct Call {
    name: String,
    body: Option<String>,
}

#[derive(Default)]
pub(super) struct Scanner {
    partial: String,
    current: Option<Call>,
    // ASCII closers are only scrubbed when followed by a DSML closer.
    // Preserve ordinary XML, including the existing <invoke> translator.
    ascii_closers: String,
    in_invoke: bool,
    trim_newlines: bool,
}

impl Scanner {
    pub(super) fn passthrough(&self, text: &str) -> bool {
        self.partial.is_empty()
            && self.current.is_none()
            && self.ascii_closers.is_empty()
            && !self.trim_newlines
            && !text.contains('<')
    }

    fn literal(&mut self, text: &str, out: &mut String) {
        if let Some(call) = self.current.as_mut() {
            if let Some(body) = call.body.as_mut() {
                if body.len() + text.len() <= MAX_ARGUMENT_BYTES {
                    body.push_str(text);
                } else {
                    call.body = None;
                }
            }
        } else if !self.ascii_closers.is_empty()
            && text.trim_matches('\n').is_empty()
            && self.ascii_closers.len() + text.len() <= MAX_TAG_BYTES
        {
            self.ascii_closers.push_str(text);
        } else {
            out.push_str(&self.ascii_closers);
            self.ascii_closers.clear();
            out.push_str(text);
        }
    }

    fn tag(&mut self, tag: &str, out: &mut String, calls: &mut Vec<TextToolCall>) {
        if let Some(close) = CLOSE.captures(tag) {
            if let Some(name) = close[1].strip_prefix(':') {
                if self
                    .current
                    .as_ref()
                    .is_some_and(|call| call.name.eq_ignore_ascii_case(name))
                {
                    let call = self.current.take().unwrap();
                    if let Some(body) = call.body {
                        calls.push(TextToolCall {
                            id: call_id(),
                            name: call.name,
                            input: arguments(&body),
                        });
                    }
                    return;
                }
            } else if self.current.is_none() {
                self.ascii_closers.clear();
                self.trim_newlines = true;
                return;
            }
        }
        if self.current.is_none() {
            if let Some(open) = OPEN.captures(tag) {
                out.push_str(&self.ascii_closers);
                self.ascii_closers.clear();
                self.current = Some(Call {
                    name: open[1].to_owned(),
                    body: Some(String::new()),
                });
                return;
            }
            if tag.starts_with("<invoke ") {
                self.in_invoke = true;
            }
            if tag.eq_ignore_ascii_case("</parameter>") || tag.eq_ignore_ascii_case("</invoke>") {
                if !self.in_invoke && self.ascii_closers.len() + tag.len() <= MAX_TAG_BYTES {
                    self.ascii_closers.push_str(tag);
                    return;
                }
                if tag.eq_ignore_ascii_case("</invoke>") {
                    self.in_invoke = false;
                }
            }
        }
        self.literal(tag, out);
    }

    pub(super) fn push(&mut self, incoming: &str) -> (String, Vec<TextToolCall>) {
        let joined;
        let mut rest = if self.partial.is_empty() {
            incoming
        } else {
            joined = std::mem::take(&mut self.partial) + incoming;
            &joined
        };
        let mut out = String::new();
        let mut calls = Vec::new();
        while !rest.is_empty() {
            if self.trim_newlines {
                rest = rest.trim_start_matches('\n');
                if rest.is_empty() {
                    break;
                }
                self.trim_newlines = false;
            }
            let index = rest.find('<').unwrap_or(rest.len());
            if index > 0 {
                self.literal(&rest[..index], &mut out);
                rest = &rest[index..];
                continue;
            }
            match rest[1..].find(['<', '>']) {
                Some(index) if rest.as_bytes()[1 + index] == b'>' => {
                    self.tag(&rest[..index + 2], &mut out, &mut calls);
                    rest = &rest[index + 2..];
                }
                Some(index) => {
                    self.literal(&rest[..index + 1], &mut out);
                    rest = &rest[index + 1..];
                }
                None => {
                    if rest.len() <= MAX_TAG_BYTES && potential_marker(rest) {
                        self.partial.push_str(rest);
                    } else {
                        self.literal(rest, &mut out);
                    }
                    break;
                }
            }
        }
        (out, calls)
    }

    pub(super) fn finish(&mut self) -> String {
        let mut text = std::mem::take(&mut self.ascii_closers);
        // Never expose an unfinished DSML block. Ambiguous ordinary text
        // such as a trailing '<' is still part of the reply.
        let tail = std::mem::take(&mut self.partial);
        if self.current.take().is_none() && !tail.contains(PIPES) {
            text.push_str(&tail);
        }
        text
    }
}
