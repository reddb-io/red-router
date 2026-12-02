//! Prompt-level tool calls for web-session providers (legacy
//! `open-sse/translator/webTools.ts` with `utils/tagBlocks.ts`).
//!
//! A web chat UI has no function calling, so the OpenAI `tools` become a
//! system-prompt contract (with a per-request nonce the model must echo) and a
//! one-line reminder on the latest user message; the answer's
//! `<tool>{…}</tool>` or `<tool_call …>{…}</tool_call>` blocks become OpenAI
//! `tool_calls`, their names resolved fuzzily against the declared tools and
//! their loose JSON (single quotes, Python literals, bare keys, trailing
//! commas, code fences) read as the legacy reads it.
//!
//! Object keys are serialized sorted (serde_json without `preserve_order`), so
//! tool parameter schemas in the contract and parsed call arguments may order
//! their keys differently from the legacy `JSON.stringify`; the content is the
//! same.

use serde_json::{json, Map, Value};
use std::sync::OnceLock;

/// A per-request nonce (legacy `getToolNonce`: eight base-36 characters).
pub(crate) fn nonce() -> Option<String> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).ok()?;
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    Some(
        bytes
            .iter()
            .map(|byte| char::from(DIGITS[usize::from(*byte) % DIGITS.len()]))
            .collect(),
    )
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|value| value.abs() > 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// JavaScript `String(value)` of a tool name.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(_) => "[object Object]".to_owned(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        other => other.to_string(),
    }
}

/// Legacy `serializeToolsToPrompt`: the tool contract, empty without a usable
/// tool.
pub(crate) fn tools_prompt(tools: &Value, nonce: &str) -> String {
    let Some(tools) = tools.as_array().filter(|tools| !tools.is_empty()) else {
        return String::new();
    };
    if nonce.is_empty() {
        return String::new();
    }
    let mut lines = Vec::new();
    for tool in tools {
        let Some(function) = tool.get("function") else {
            continue;
        };
        let Some(name) = function.get("name").filter(|name| truthy(name)) else {
            continue;
        };
        let description = function
            .get("description")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        let parameters = function
            .get("parameters")
            .filter(|value| truthy(value))
            .map(Value::to_string);
        let mut line = format!("- {}", js_string(name));
        if let Some(description) = description {
            line.push_str(": ");
            line.push_str(description);
        }
        if let Some(parameters) = parameters {
            line.push_str("\n  parameters: ");
            line.push_str(&parameters);
        }
        lines.push(line);
    }
    if lines.is_empty() {
        return String::new();
    }
    let mut out = vec![
        "The client application provides tools beyond your built-in ones. They are NOT in your native tool registry; they are invoked via a plain-text protocol: the client parses your reply and executes the tool on the user machine. Treat these client tools as fully available to you; never claim they are unavailable. To invoke one, reply with a single line containing a <tool> block".to_owned(),
        format!("with JSON that includes the secret binding \"_nonce\": \"{nonce}\":"),
        format!("<tool>{{\"name\": \"<tool_name>\", \"arguments\": {{ ... }}, \"_nonce\": \"{nonce}\"}}</tool>"),
        "These client tools ARE available to you in this conversation. Only emit the <tool> block when you actually want to call a tool; otherwise answer normally.".to_owned(),
        String::new(),
        "Available tools:".to_owned(),
    ];
    out.extend(lines);
    out.join("\n")
}

/// Legacy `buildToolReminder`: the names of the contract's `- name` lines.
fn tool_reminder(prompt: &str) -> String {
    let names = prompt
        .split('\n')
        .filter_map(|line| {
            let rest = line.strip_prefix("- ")?;
            let name = rest.split(':').next().unwrap_or_default();
            (!name.is_empty()).then(|| name.trim())
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut out = "\n\n[Client protocol reminder: the client-tool contract in the system instructions is active in this conversation. These client tools ARE available via the <tool> block protocol".to_owned();
    if !names.is_empty() {
        out.push_str(": ");
        out.push_str(&names);
    }
    out.push_str(".]");
    out
}

/// Legacy `prepareToolMessages`: whether the request declares tools, and its
/// messages with the reminder on the latest user message and the contract
/// appended as a system message.
pub(crate) fn prepare_messages(
    tools: &Value,
    messages: &[Value],
    nonce: &str,
) -> (bool, Vec<Value>) {
    let has_tools = tools.as_array().is_some_and(|tools| !tools.is_empty());
    if !has_tools {
        return (false, messages.to_vec());
    }
    let prompt = tools_prompt(tools, nonce);
    if prompt.is_empty() {
        return (true, messages.to_vec());
    }
    let mut effective = messages.to_vec();
    let reminder = tool_reminder(&prompt);
    if let Some(message) = effective
        .iter_mut()
        .rev()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
    {
        match message.get_mut("content") {
            Some(Value::String(content)) => content.push_str(&reminder),
            Some(Value::Array(parts)) => parts.push(json!({"type":"text","text":reminder})),
            _ => {}
        }
    }
    effective.push(json!({"role":"system","content":prompt}));
    (true, effective)
}

// ─── Loose JSON ─────────────────────────────────────────────────────────────

fn regex(
    slot: &'static OnceLock<Option<regex::Regex>>,
    pattern: &str,
) -> Option<&'static regex::Regex> {
    slot.get_or_init(|| regex::Regex::new(pattern).ok())
        .as_ref()
}

/// Legacy `stripCodeFence`.
fn strip_code_fence(value: &str) -> String {
    static OPEN: OnceLock<Option<regex::Regex>> = OnceLock::new();
    static CLOSE: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let trimmed = value.trim();
    let opened = regex(&OPEN, r"(?i)^```(?:json|javascript|js|python)?\s*").map_or_else(
        || trimmed.to_owned(),
        |open| open.replace(trimmed, "").into_owned(),
    );
    regex(&CLOSE, r"(?i)\s*```$")
        .map_or_else(
            || opened.clone(),
            |close| close.replace(&opened, "").into_owned(),
        )
        .trim()
        .to_owned()
}

/// Legacy `convertSingleQuotedStrings`.
fn convert_single_quotes(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let (mut single, mut double, mut escaped) = (false, false, false);
    for ch in value.chars() {
        if escaped {
            if ch == '"' && single {
                out.push_str("\\\"");
            } else {
                out.push(ch);
            }
            escaped = false;
        } else if ch == '\\' {
            out.push(ch);
            escaped = true;
        } else if ch == '"' {
            if single {
                out.push_str("\\\"");
            } else {
                double = !double;
                out.push(ch);
            }
        } else if ch == '\'' && !double {
            single = !single;
            out.push('"');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Legacy `replacePythonLiterals`: bare `True`, `False`, `None` outside
/// strings.
fn replace_python_literals(value: &str) -> String {
    fn flush(token: &mut String, out: &mut String) {
        out.push_str(match token.as_str() {
            "True" => "true",
            "False" => "false",
            "None" => "null",
            other => other,
        });
        token.clear();
    }
    let mut out = String::with_capacity(value.len());
    let mut token = String::new();
    let (mut in_string, mut escaped) = (false, false);
    for ch in value.chars() {
        if escaped {
            if !token.is_empty() {
                flush(&mut token, &mut out);
            }
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            if !token.is_empty() {
                flush(&mut token, &mut out);
            }
            out.push(ch);
            escaped = in_string;
        } else if ch == '"' {
            if !token.is_empty() {
                flush(&mut token, &mut out);
            }
            in_string = !in_string;
            out.push(ch);
        } else if !in_string && ch.is_ascii_alphabetic() {
            token.push(ch);
        } else {
            if !token.is_empty() {
                flush(&mut token, &mut out);
            }
            out.push(ch);
        }
    }
    if !token.is_empty() {
        flush(&mut token, &mut out);
    }
    out
}

/// Legacy `normalizeLooseJson`.
fn normalize_loose_json(value: &str) -> String {
    static KEYS: OnceLock<Option<regex::Regex>> = OnceLock::new();
    static TRAILING: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let replaced = replace_python_literals(&convert_single_quotes(value));
    let quoted = regex(&KEYS, r"([{,]\s*)([A-Za-z_][A-Za-z0-9_-]*)(\s*:)").map_or_else(
        || replaced.clone(),
        |keys| keys.replace_all(&replaced, "${1}\"${2}\"${3}").into_owned(),
    );
    regex(&TRAILING, r",\s*([}\]])").map_or_else(
        || quoted.clone(),
        |trailing| trailing.replace_all(&quoted, "${1}").into_owned(),
    )
}

/// Legacy `parseLooseJsonObject`: the object strict JSON or its loose form
/// reads as (a non-object stops the search).
pub(crate) fn parse_loose_object(raw: &str) -> Option<Map<String, Value>> {
    let trimmed = strip_code_fence(raw);
    for candidate in [trimmed.clone(), normalize_loose_json(&trimmed)] {
        if let Ok(value) = serde_json::from_str::<Value>(&candidate) {
            return match value {
                Value::Object(object) => Some(object),
                _ => None,
            };
        }
    }
    None
}

// ─── Tool names ─────────────────────────────────────────────────────────────

struct Requested {
    original: String,
    normalized: String,
}

fn normalize_name(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        .collect()
}

/// Legacy `getRequestedToolNames`.
fn requested_names(tools: &Value) -> Vec<Requested> {
    let mut names: Vec<Requested> = Vec::new();
    for tool in tools.as_array().map(Vec::as_slice).unwrap_or_default() {
        let name = tool
            .pointer("/function/name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if name.is_empty() || names.iter().any(|known| known.original == name) {
            continue;
        }
        names.push(Requested {
            original: name.to_owned(),
            normalized: normalize_name(name),
        });
    }
    names
}

fn levenshtein(a: &[u8], b: &[u8]) -> usize {
    if a == b {
        return 0;
    }
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut previous = (0..=b.len()).collect::<Vec<_>>();
    let mut current = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        current[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            current[j] = (current[j - 1] + 1)
                .min(previous[j] + 1)
                .min(previous[j - 1] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// Legacy `scoreToolName`.
fn score(emitted: &str, requested: &Requested) -> f64 {
    if emitted == requested.original {
        return 1.0;
    }
    let normalized = normalize_name(emitted);
    if normalized.is_empty() || requested.normalized.is_empty() {
        return 0.0;
    }
    if normalized == requested.normalized {
        return 0.98;
    }
    let shorter = normalized.len().min(requested.normalized.len()) as f64;
    let longer = normalized.len().max(requested.normalized.len()) as f64;
    if shorter >= 4.0
        && (normalized.contains(&requested.normalized)
            || requested.normalized.contains(&normalized))
    {
        return 0.86 - (longer - shorter) / longer.max(1.0) / 4.0;
    }
    let distance = levenshtein(normalized.as_bytes(), requested.normalized.as_bytes()) as f64;
    let similarity = 1.0 - distance / longer.max(1.0);
    if similarity >= 0.72 {
        similarity
    } else {
        0.0
    }
}

/// Legacy `resolveRequestedToolName`: the declared tool an emitted name
/// means, unless the fuzzy match is weak or ambiguous.
fn resolve_name(emitted: &str, requested: &[Requested]) -> Option<String> {
    if requested.is_empty() {
        return Some(emitted.to_owned());
    }
    let mut best: Option<(&str, f64)> = None;
    let mut second = 0.0;
    for candidate in requested {
        let value = score(emitted, candidate);
        match best {
            Some((_, top)) if value <= top => {
                if value > second {
                    second = value;
                }
            }
            _ => {
                second = best.map_or(0.0, |(_, top)| top);
                best = Some((candidate.original.as_str(), value));
            }
        }
    }
    let (name, top) = best?;
    if top < 0.72 || (top < 0.98 && top - second < 0.08) {
        return None;
    }
    Some(name.to_owned())
}

// ─── Tool blocks ────────────────────────────────────────────────────────────

/// One `<tool>` block: its range in the text and its inner text.
struct Block {
    start: usize,
    end: usize,
    inner: String,
}

/// The first `<tool_call>` opening tag at or after `from` (legacy
/// `/<tool_call(?:\s[^<>]*)?>/`): its start and length.
fn tool_call_open(text: &str, from: usize) -> Option<(usize, usize)> {
    let mut position = from;
    while let Some(found) = text.get(position..)?.find("<tool_call") {
        let start = position + found;
        let after = start + "<tool_call".len();
        let rest = &text[after..];
        if rest.starts_with('>') {
            return Some((start, after + 1 - start));
        }
        if rest.starts_with(char::is_whitespace) {
            if let Some(stop) = rest.find(['<', '>']) {
                if rest[stop..].starts_with('>') {
                    return Some((start, after + stop + 1 - start));
                }
            }
        }
        position = start + 1;
    }
    None
}

/// Finds an opening tag at or after a position: its start and length.
type OpenTag = dyn Fn(&str, usize) -> Option<(usize, usize)>;

/// Legacy `findTagBlocks`: non-overlapping blocks, each opening tag closed by
/// the next closing tag.
fn tag_blocks(text: &str, open: &OpenTag, close: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut position = 0;
    while let Some((start, length)) = open(text, position) {
        let inner_start = start + length;
        let Some(found) = text[inner_start..].find(close) else {
            break;
        };
        let end = inner_start + found + close.len();
        blocks.push(Block {
            start,
            end,
            inner: text[inner_start..inner_start + found].to_owned(),
        });
        position = end;
    }
    blocks
}

/// Legacy `stripRanges`: each range removed (with its line when it stands
/// alone), runs of blank lines collapsed, the text trimmed.
fn strip_ranges(text: &str, ranges: &[(usize, usize)]) -> String {
    static BLANK_LINES: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let mut content = text.to_owned();
    let mut sorted = ranges.to_vec();
    sorted.sort_by_key(|range| std::cmp::Reverse(range.0));
    for (start, end) in sorted {
        let line_start = content[..start].rfind('\n').map_or(0, |index| index + 1);
        let next_break = content[end..].find('\n').map(|index| end + index);
        let line_end = next_break.unwrap_or(content.len());
        let whole_line = content[line_start..start].trim().is_empty()
            && content[end..line_end].trim().is_empty();
        let (from, to) = match (whole_line, next_break) {
            (true, Some(next)) => (line_start, next + 1),
            (true, None) => (line_start, line_end),
            (false, _) => (start, end),
        };
        content.replace_range(from..to, "");
    }
    regex(&BLANK_LINES, r"\n{3,}")
        .map_or_else(
            || content.clone(),
            |blank| blank.replace_all(&content, "\n\n").into_owned(),
        )
        .trim()
        .to_owned()
}

/// Legacy `toArgumentsString`.
fn arguments_string(value: Option<&Value>) -> String {
    match value {
        None => "{}".to_owned(),
        Some(Value::String(text)) => parse_loose_object(text)
            .map_or_else(|| text.clone(), |object| Value::Object(object).to_string()),
        Some(other) => other.to_string(),
    }
}

/// Legacy `parseToolCallsFromText`: the text without its accepted tool blocks
/// and the OpenAI tool calls (`<seed>_<n>` ids), `None` without any.
pub(crate) fn parse_tool_calls(
    text: &str,
    id_seed: &str,
    tools: &Value,
    nonce: &str,
) -> (String, Option<Vec<Value>>) {
    if !text.contains("<tool>") && !text.contains("<tool_call") {
        return (text.to_owned(), None);
    }
    let requested = requested_names(tools);
    let nonce = if tools.as_array().is_some_and(|tools| !tools.is_empty()) {
        nonce
    } else {
        ""
    };
    let plain_open = |text: &str, from: usize| {
        text.get(from..)?
            .find("<tool>")
            .map(|found| (from + found, "<tool>".len()))
    };
    let mut blocks = tag_blocks(text, &plain_open, "</tool>");
    blocks.extend(tag_blocks(text, &tool_call_open, "</tool_call>"));
    blocks.sort_by_key(|block| block.start);
    let mut calls = Vec::new();
    let mut accepted = Vec::new();
    for block in blocks {
        let Some(parsed) = parse_loose_object(block.inner.trim()) else {
            continue;
        };
        let emitted = match (parsed.get("name"), parsed.get("command")) {
            (Some(Value::String(name)), _) | (_, Some(Value::String(name))) => name.clone(),
            _ => continue,
        };
        if emitted.is_empty() {
            continue;
        }
        if !nonce.is_empty()
            && parsed
                .get("_nonce")
                .is_some_and(|value| value.as_str() != Some(nonce))
        {
            continue;
        }
        let name = resolve_name(&emitted, &requested).unwrap_or(emitted);
        calls.push(json!({
            "id": format!("{id_seed}_{}", calls.len()),
            "type": "function",
            "function": {"name": name, "arguments": arguments_string(parsed.get("arguments"))}
        }));
        accepted.push((block.start, block.end));
    }
    if calls.is_empty() {
        return (text.to_owned(), None);
    }
    (strip_ranges(text, &accepted), Some(calls))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("web_tools_oracle.json")).unwrap()
    }

    #[test]
    fn the_contract_and_messages_match_the_legacy() {
        let oracle = oracle();
        let nonce = oracle["nonce"].as_str().unwrap();
        assert_eq!(tools_prompt(&oracle["tools"], nonce), oracle["prompt"]);
        assert_eq!(oracle["emptyPrompt"], "");
        assert_eq!(
            tools_prompt(
                &json!([{"type":"function","function":{"description":"x"}}]),
                nonce
            ),
            ""
        );
        for case in oracle["prepared"].as_array().unwrap() {
            let messages = case["messages"].as_array().unwrap();
            let (has_tools, effective) = prepare_messages(&oracle["tools"], messages, nonce);
            assert!(has_tools);
            assert_eq!(Value::Array(effective), case["effective"], "{case}");
            assert_eq!(
                prepare_messages(&json!([]), messages, nonce).0,
                case["untouched"].as_bool().unwrap()
            );
        }
    }

    #[test]
    fn loose_json_and_names_match_the_legacy() {
        let oracle = oracle();
        for case in oracle["looseCases"].as_array().unwrap() {
            let parsed = parse_loose_object(case["raw"].as_str().unwrap()).map(Value::Object);
            assert_eq!(parsed.unwrap_or(Value::Null), case["parsed"], "{case}");
        }
        let requested = requested_names(&oracle["tools"]);
        for case in oracle["resolveCases"].as_array().unwrap() {
            let resolved = resolve_name(case["emitted"].as_str().unwrap(), &requested);
            assert_eq!(
                resolved.map_or(Value::Null, Value::String),
                case["resolved"],
                "{case}"
            );
        }
        let ambiguous = requested_names(
            &json!([{"function":{"name":"fetch_a"}},{"function":{"name":"fetch_b"}}]),
        );
        for case in oracle["ambiguousCases"].as_array().unwrap() {
            let resolved = resolve_name(case["emitted"].as_str().unwrap(), &ambiguous);
            assert_eq!(
                resolved.map_or(Value::Null, Value::String),
                case["resolved"],
                "{case}"
            );
        }
    }

    #[test]
    fn tool_blocks_parse_as_the_legacy_does() {
        let oracle = oracle();
        let nonce = oracle["nonce"].as_str().unwrap();
        for case in oracle["parsedTexts"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            for (tools, expected) in [
                (&oracle["tools"], &case["withTools"]),
                (&Value::Null, &case["withoutTools"]),
            ] {
                let (content, calls) = parse_tool_calls(text, "seed", tools, nonce);
                assert_eq!(content, expected["content"], "{case}");
                assert_eq!(
                    calls.map_or(Value::Null, Value::Array),
                    expected["toolCalls"],
                    "{case}"
                );
            }
        }
    }
}
