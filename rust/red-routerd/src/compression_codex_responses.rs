//! The legacy `codex-responses` engine (`engines/codexResponses`): an
//! eligible Responses tool output (a shell or patch output, or a function
//! output of a known, unprotected tool, as the body adaptation marks it)
//! within the size bounds is rewritten to the smallest of its minified JSON,
//! its compacted diff, its grouped search matches and its collapsed log,
//! when that is smaller in bytes and in exact o200k tokens. A shell output
//! with a lossy candidate (diff, search or log) is left alone.

use crate::codex_tokens::{count_body_tokens, count_text_tokens};
use crate::compression_aggressive::Json;
use crate::compression_body::META;
use crate::compression_caveman::JsRegex;
use serde_json::Value;
use std::sync::OnceLock;

/// The bounds of one run (legacy `CodexResponsesConfig`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CodexResponsesOptions {
    pub(crate) min_bytes: usize,
    pub(crate) max_output_bytes: usize,
    pub(crate) max_candidate_bytes: usize,
    pub(crate) max_lines: usize,
    pub(crate) min_search_matches: usize,
    pub(crate) min_log_lines: usize,
}

impl Default for CodexResponsesOptions {
    fn default() -> Self {
        Self {
            min_bytes: 512,
            max_output_bytes: 2 * 1024 * 1024,
            max_candidate_bytes: 512 * 1024,
            max_lines: 160,
            min_search_matches: 8,
            min_log_lines: 24,
        }
    }
}

/// Legacy `SUPPORTED_TYPES`.
const SUPPORTED: [&str; 3] = [
    "function_call_output",
    "local_shell_call_output",
    "apply_patch_call_output",
];

struct Patterns {
    diff_hunk: JsRegex,
    search_line: JsRegex,
    important: JsRegex,
    frame: JsRegex,
    build: JsRegex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let compile = |pattern: &str, flags: &str| {
            JsRegex::new(pattern, flags).expect("codex-responses pattern")
        };
        Patterns {
            diff_hunk: compile(
                r"^@@{1,2}\s+-\d+(?:,\d+)?(?:\s+-\d+(?:,\d+)?)*\s+\+\d+(?:,\d+)?(?:,\d+)?\s+@@{1,2}",
                "m",
            ),
            search_line: compile(r"^\s*(?:[\w./-]+:\d+(?::\d+)?:|\d+(?::\d+)?[-:])\s*\S", "m"),
            important: compile(
                r"(?:^|\b)(?:error|warning|warn|failed|failure|fatal|panic|exception|traceback|assertion|exit\s+code)\b",
                "i",
            ),
            frame: compile(r"^(?:\s*(?:at\s|File\s|\S+[:(]\d+))", ""),
            build: compile(
                r"\b(?:build|compile|test|lint|npm|yarn|pnpm|mix|make|cargo|gradle|maven|pytest|rspec|exunit)\b",
                "i",
            ),
        }
    })
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A JavaScript `\s` character.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// `text.split(/\r?\n/)`.
fn lines(text: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = text.split('\n').collect();
    let last = parts.len() - 1;
    for part in &mut parts[..last] {
        let line: &str = part;
        *part = line.strip_suffix('\r').unwrap_or(line);
    }
    parts
}

/// Compact `JSON.stringify` of a parsed value.
fn stringify(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Json::Number(value) => out.push_str(&crate::response_cache::js_number(*value)),
        Json::String(text) => out.push_str(&Value::from(text.as_str()).to_string()),
        Json::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                stringify(item, out);
            }
            out.push(']');
        }
        Json::Object(entries) => {
            out.push('{');
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push(':');
                stringify(item, out);
            }
            out.push('}');
        }
    }
}

/// Legacy `minifyJson`: an object or array, re-serialized compactly.
fn minify_json(text: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Json>(text).ok()?;
    if !matches!(parsed, Json::Array(_) | Json::Object(_)) {
        return None;
    }
    let mut out = String::new();
    stringify(&parsed, &mut out);
    Some(out)
}

/// Legacy `collapseLines`: the head, the tail and the context of every
/// important line of a log, with omission markers.
fn collapse_lines(text: &str, options: &CodexResponsesOptions) -> Option<String> {
    let all = lines(text);
    if all.len() < options.min_log_lines {
        return None;
    }
    let important: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, line)| patterns().important.test(line) || patterns().frame.test(line))
        .map(|(index, _)| index)
        .collect();
    if important.is_empty() && !patterns().build.test(text) {
        return None;
    }
    let mut keep = std::collections::BTreeSet::new();
    keep.extend(0..all.len().min(8));
    keep.extend(all.len().saturating_sub(8)..all.len());
    for &index in &important {
        keep.extend(index.saturating_sub(2)..(index + 3).min(all.len()));
    }
    let mut output: Vec<String> = Vec::new();
    let mut previous: Option<usize> = None;
    for index in keep.into_iter().take(options.max_lines) {
        let gap = index - previous.map_or(0, |previous| previous + 1);
        if gap > 0 {
            output.push(format!("[compressed log output: omitted {gap} lines]"));
        }
        output.push(all[index].to_owned());
        previous = Some(index);
    }
    let shown = previous.map_or(0, |previous| previous + 1);
    if shown < all.len() {
        output.push(format!(
            "[compressed log output: omitted {} lines]",
            all.len() - shown
        ));
    }
    Some(output.join("\n"))
}

/// Legacy `compactDiff`: changed lines with at most two context lines after
/// each change.
fn compact_diff(text: &str, options: &CodexResponsesOptions) -> Option<String> {
    if !patterns().diff_hunk.test(text) {
        return None;
    }
    let all = lines(text);
    let mut output: Vec<&str> = Vec::new();
    let mut context = 0;
    for line in &all {
        if line.starts_with('+') || line.starts_with('-') || line.starts_with("@@") {
            output.push(line);
            context = 0;
        } else if context < 2 {
            output.push(line);
            context += 1;
        }
    }
    (output.len() < all.len() && output.len() <= options.max_lines * 4).then(|| output.join("\n"))
}

/// The text before the first match of `separator` then a digit
/// (`split(/<separator>\d/)[0]`).
fn before_digit(text: &str, separator: char) -> &str {
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == separator && chars.peek().is_some_and(|(_, next)| next.is_ascii_digit()) {
            return &text[..at];
        }
    }
    text
}

/// Legacy `compactSearch`: up to three matches per path.
fn compact_search(text: &str, options: &CodexResponsesOptions) -> Option<String> {
    let matches: Vec<&str> = lines(text)
        .into_iter()
        .filter(|line| patterns().search_line.test(line))
        .collect();
    if matches.len() < options.min_search_matches {
        return None;
    }
    let mut grouped: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in matches {
        let trimmed = line.trim_matches(js_space);
        let path = before_digit(before_digit(trimmed, ':'), '-');
        match grouped.iter_mut().find(|(known, _)| *known == path) {
            Some((_, group)) => {
                if group.len() < 3 {
                    group.push(trimmed);
                }
            }
            None => grouped.push((path, vec![trimmed])),
        }
    }
    let output = grouped
        .iter()
        .map(|(path, entries)| {
            std::iter::once(*path)
                .chain(entries.iter().copied())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n");
    (units(&output) < units(text)).then_some(output)
}

/// Legacy `candidateRewrite`: the smallest candidate in bytes.
fn candidate(text: &str, options: &CodexResponsesOptions) -> Option<String> {
    if text.len() < options.min_bytes || text.len() > options.max_candidate_bytes {
        return None;
    }
    let mut candidates: Vec<String> = [
        minify_json(text),
        compact_diff(text, options),
        compact_search(text, options),
        collapse_lines(text, options),
    ]
    .into_iter()
    .flatten()
    .collect();
    // A stable sort, like `Array.prototype.sort`.
    candidates.sort_by_key(String::len);
    candidates.into_iter().next()
}

/// Legacy `rewriteText`.
fn rewrite(text: &str, options: &CodexResponsesOptions) -> Option<String> {
    if text.len() > options.max_output_bytes {
        return None;
    }
    let rewritten = candidate(text, options)?;
    (rewritten.len() < text.len() && count_text_tokens(&rewritten) < count_text_tokens(text))
        .then_some(rewritten)
}

/// Legacy `hasLossyRewriteCandidate`.
fn lossy(text: &str, options: &CodexResponsesOptions) -> bool {
    compact_diff(text, options).is_some()
        || compact_search(text, options).is_some()
        || collapse_lines(text, options).is_some()
}

/// One run: the rewritten body, whether it saved tokens, and the exact token
/// counts of the body before and after.
#[derive(Debug)]
pub(crate) struct CodexResponsesResult {
    pub(crate) body: Value,
    pub(crate) compressed: bool,
    pub(crate) original_tokens: i64,
    pub(crate) compressed_tokens: i64,
}

/// Legacy `codexResponsesEngine.apply` on an adapted body; `None` when no
/// output was rewritten.
pub(crate) fn apply(body: &Value, options: &CodexResponsesOptions) -> Option<CodexResponsesResult> {
    let messages = body.get("messages")?.as_array()?;
    let mut changed = false;
    let rewritten: Vec<Value> = messages
        .iter()
        .map(|message| {
            if message.get("role").and_then(Value::as_str) != Some("tool")
                || message[META]["eligible"] != true
            {
                return message.clone();
            }
            let Some(kind) = message[META]["type"].as_str() else {
                return message.clone();
            };
            if !SUPPORTED.contains(&kind) {
                return message.clone();
            }
            let Some(content) = message.get("content").and_then(Value::as_str) else {
                return message.clone();
            };
            if kind == "local_shell_call_output" && lossy(content, options) {
                return message.clone();
            }
            match rewrite(content, options) {
                Some(next) => {
                    changed = true;
                    let mut message = message.clone();
                    message["content"] = Value::String(next);
                    message
                }
                None => message.clone(),
            }
        })
        .collect();
    if !changed {
        return None;
    }
    let mut next = body.clone();
    next["messages"] = Value::Array(rewritten);
    let original_tokens = count_body_tokens(body);
    let compressed_tokens = count_body_tokens(&next);
    Some(CodexResponsesResult {
        body: next,
        compressed: compressed_tokens < original_tokens,
        original_tokens,
        compressed_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(config: &Value) -> CodexResponsesOptions {
        let defaults = CodexResponsesOptions::default();
        let field = |key: &str, default: usize| {
            config[key].as_u64().map_or(default, |value| value as usize)
        };
        CodexResponsesOptions {
            min_bytes: field("minBytes", defaults.min_bytes),
            max_output_bytes: field("maxOutputBytes", defaults.max_output_bytes),
            max_candidate_bytes: field("maxCandidateBytes", defaults.max_candidate_bytes),
            max_lines: field("maxLines", defaults.max_lines),
            min_search_matches: field("minSearchMatches", defaults.min_search_matches),
            min_log_lines: field("minLogLines", defaults.min_log_lines),
        }
    }

    #[test]
    fn codex_responses_rewrites_and_counts_like_the_legacy_engine() {
        let oracle: Value =
            serde_json::from_str(include_str!("codex_responses_oracle.json")).unwrap();
        for case in oracle["tokenCases"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            assert_eq!(
                count_text_tokens(text),
                case["tokens"].as_i64().unwrap(),
                "tokens of {:?}",
                &text[..text.len().min(40)]
            );
        }
        for case in oracle["estimateCases"].as_array().unwrap() {
            assert_eq!(
                crate::compression_stats::estimate_tokens(&case["body"]),
                case["tokens"].as_i64().unwrap(),
                "estimate of {}",
                case["body"]
            );
        }
        let bodies = oracle["bodies"].as_array().unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let config = &case["config"];
            let preserve: Vec<String> = config["preserveToolNames"]
                .as_array()
                .map(|names| {
                    names
                        .iter()
                        .filter_map(|name| name.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let body = &bodies[case["body"].as_u64().unwrap() as usize];
            let adapted = crate::compression_body::adapt_with(body, &preserve);
            let working = adapted
                .as_ref()
                .map_or_else(|| body.clone(), |adapted| adapted.body.clone());
            let result = apply(&working, &options(config));
            assert_eq!(
                result.as_ref().is_some_and(|result| result.compressed),
                case["compressed"] == true,
                "{config} on body {}",
                case["body"]
            );
            let rewritten = result
                .as_ref()
                .map_or_else(|| working.clone(), |result| result.body.clone());
            let restored = match &adapted {
                Some(adapted) => adapted.restore(&rewritten),
                None => rewritten,
            };
            assert_eq!(restored, case["out"], "{config} on body {}", case["body"]);
            if let Some(result) = &result {
                // The body serializes with sorted keys where the legacy kept
                // their written order, which moves a few boundary tokens.
                for (ours, legacy) in [
                    (result.original_tokens, &case["originalTokens"]),
                    (result.compressed_tokens, &case["compressedTokens"]),
                ] {
                    let legacy = legacy.as_i64().unwrap();
                    assert!((ours - legacy).abs() * 100 <= legacy, "{ours} vs {legacy}");
                }
            }
        }
    }
}
