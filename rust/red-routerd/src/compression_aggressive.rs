//! The `aggressive` engine of the legacy compression catalog, ported from
//! `compressAggressive` (`open-sse/services/compression/aggressive.ts`) with
//! the tool-result strategies (`toolResultCompressor.ts`), progressive aging
//! (`progressiveAging.ts`) and the rule-based summarizer (`summarizer.ts`).
//!
//! Aggressive is lossy by design: tool results are cut to their head and
//! tail (file reads, grep matches, shell output, JSON, stack traces), older
//! turns are aged into `[COMPRESSED:aging:…]` summaries the further they are
//! from the end, long messages are summarized, and when that saves too little
//! caveman, then lite, are tried. The last user message is never touched.
//! Lengths and token estimates count UTF-16 units, and a JSON tool result is
//! summarized with the key order and number formatting of `JSON.parse` and
//! `JSON.stringify(…, null, 2)`. Pinned to `aggressive_oracle.json`, generated
//! from the legacy modules.

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MARKER: &str = "[COMPRESSED:";

/// A fraction in `0..=1` (legacy `minSavingsThreshold`).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Fraction(pub(crate) f64);

impl Eq for Fraction {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Thresholds {
    #[serde(default = "five")]
    pub(crate) full_summary: u32,
    #[serde(default = "three")]
    pub(crate) moderate: u32,
    #[serde(default = "two")]
    pub(crate) light: u32,
    #[serde(default = "two")]
    pub(crate) verbatim: u32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            full_summary: 5,
            moderate: 3,
            light: 2,
            verbatim: 2,
        }
    }
}

fn five() -> u32 {
    5
}

fn three() -> u32 {
    3
}

fn two() -> u32 {
    2
}

fn on() -> bool {
    true
}

/// Legacy `ToolStrategiesConfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ToolStrategies {
    #[serde(default = "on")]
    pub(crate) file_content: bool,
    #[serde(default = "on")]
    pub(crate) grep_search: bool,
    #[serde(default = "on")]
    pub(crate) shell_output: bool,
    #[serde(default = "on")]
    pub(crate) json: bool,
    #[serde(default = "on")]
    pub(crate) error_message: bool,
}

impl Default for ToolStrategies {
    fn default() -> Self {
        Self {
            file_content: true,
            grep_search: true,
            shell_output: true,
            json: true,
            error_message: true,
        }
    }
}

/// The options of legacy `compressAggressive`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AggressiveOptions {
    pub(crate) thresholds: Thresholds,
    pub(crate) tool_strategies: ToolStrategies,
    pub(crate) summarizer_enabled: bool,
    pub(crate) max_tokens_per_message: usize,
    pub(crate) min_savings_threshold: f64,
    pub(crate) preserve_system_prompt: bool,
}

impl Default for AggressiveOptions {
    fn default() -> Self {
        Self {
            thresholds: Thresholds::default(),
            tool_strategies: ToolStrategies::default(),
            summarizer_enabled: true,
            max_tokens_per_message: 2048,
            min_savings_threshold: 0.05,
            preserve_system_prompt: true,
        }
    }
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Legacy `estimateTokens`: a quarter of the UTF-16 length, rounded up.
fn tokens(text: &str) -> i64 {
    units(text).div_ceil(4) as i64
}

fn utf16_prefix(text: &str, length: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(length).collect();
    String::from_utf16_lossy(&units)
}

/// A JavaScript `\s` character.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(js_space)
}

/// Legacy `isTextBlock`.
fn text_block(part: &Value) -> bool {
    part.get("text").is_some_and(Value::is_string)
        && match part.get("type") {
            None => true,
            Some(kind) => kind == "text" || kind == "input_text",
        }
}

/// Legacy `extractTextContent`.
fn text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| text_block(part))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Legacy `replaceTextContent`.
fn replace_text(message: &Value, text: &str) -> Value {
    let mut message = message.clone();
    let Some(Value::Array(parts)) = message.get("content").cloned() else {
        message["content"] = Value::from(text);
        return message;
    };
    let mut replaced = false;
    let mut content = Vec::new();
    for part in &parts {
        if !text_block(part) {
            content.push(part.clone());
            continue;
        }
        if !replaced {
            replaced = true;
            let mut part = part.clone();
            part["text"] = Value::from(text);
            content.push(part);
            continue;
        }
        let part_text = part["text"].as_str().unwrap_or_default();
        if !part_text.is_empty() && !text.contains(part_text) {
            content.push(part.clone());
        }
    }
    if !replaced {
        let annotation = serde_json::json!({"type": "text", "text": text});
        let tool_results = parts
            .iter()
            .any(|part| part.get("type").and_then(Value::as_str) == Some("tool_result"));
        content = if tool_results {
            parts.iter().cloned().chain([annotation]).collect()
        } else {
            [annotation]
                .into_iter()
                .chain(parts.iter().cloned())
                .collect()
        };
    }
    message["content"] = Value::Array(content);
    message
}

/// A parsed JSON value with the property order of a JavaScript object (array
/// indices first, ascending, then insertion order) and JavaScript numbers.
#[derive(Clone, Debug)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

struct JsonVisitor;

/// A canonical array index (`0` to `2^32 - 2`).
fn array_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index.to_string() == key && index < u32::MAX).then_some(index)
}

impl<'de> serde::de::Visitor<'de> for JsonVisitor {
    type Value = Json;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("JSON")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
        Ok(Json::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
        Ok(Json::Number(value as f64))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
        Ok(Json::Number(value as f64))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Json, E> {
        Ok(Json::Number(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Json, E> {
        Ok(Json::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Json, E> {
        Ok(Json::String(value))
    }

    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Json>()? {
            items.push(item);
        }
        Ok(Json::Array(items))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut entries: Vec<(String, Json)> = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Json>()? {
            // A repeated key keeps its first position and its last value.
            match entries.iter_mut().find(|(name, _)| *name == key) {
                Some(entry) => entry.1 = value,
                None => entries.push((key, value)),
            }
        }
        let (mut indices, rest): (Vec<_>, Vec<_>) = entries
            .into_iter()
            .partition(|(key, _)| array_index(key).is_some());
        indices.sort_by_key(|(key, _)| array_index(key));
        indices.extend(rest);
        Ok(Json::Object(indices))
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

/// `JSON.stringify(value, null, 2)`.
fn pretty(value: &Json, indent: usize, out: &mut String) {
    let pad = |depth: usize| "  ".repeat(depth);
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Json::Number(number) if number.is_finite() => {
            out.push_str(&crate::response_cache::js_number(*number))
        }
        Json::Number(_) => out.push_str("null"),
        Json::String(text) => out.push_str(&Value::from(text.as_str()).to_string()),
        Json::Array(items) if items.is_empty() => out.push_str("[]"),
        Json::Array(items) => {
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad(indent + 1));
                pretty(item, indent + 1, out);
            }
            out.push('\n');
            out.push_str(&pad(indent));
            out.push(']');
        }
        Json::Object(entries) if entries.is_empty() => out.push_str("{}"),
        Json::Object(entries) => {
            out.push_str("{\n");
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad(indent + 1));
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push_str(": ");
                pretty(item, indent + 1, out);
            }
            out.push('\n');
            out.push_str(&pad(indent));
            out.push('}');
        }
    }
}

fn stringify(value: &Json) -> String {
    let mut out = String::new();
    pretty(value, 0, &mut out);
    out
}

/// Legacy `isCodeLikeLine`.
fn code_like(line: &str) -> bool {
    let line = line.trim_start_matches(js_space);
    [
        "import ",
        "export ",
        "function ",
        "class ",
        "const ",
        "let ",
        "var ",
        "return ",
        "if(",
        "if (",
        "for(",
        "for (",
        "while(",
        "while (",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

fn file_content(content: &str) -> Option<String> {
    let lines: Vec<&str> = content.split('\n').collect();
    if lines.len() < 3 || !lines.iter().any(|line| code_like(line)) {
        return None;
    }
    if lines.len() <= 25 {
        return Some(content.to_owned());
    }
    Some(format!(
        "{}\n… [{} lines elided] …\n{}",
        lines[..20].join("\n"),
        lines.len() - 25,
        lines[lines.len() - 5..].join("\n")
    ))
}

/// Legacy `parseGrepLinePath`: `path:line:` with a numeric line.
fn grep_path(line: &str) -> Option<&str> {
    let first = line.find(':').filter(|first| *first > 0)?;
    let second = line[first + 1..].find(':').map(|at| first + 1 + at)?;
    let number = &line[first + 1..second];
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let path = &line[..first];
    (!path.chars().any(js_space)).then_some(path)
}

fn grep_search(content: &str) -> Option<String> {
    let matches: Vec<&str> = content
        .split('\n')
        .filter(|line| grep_path(line).is_some())
        .collect();
    if matches.is_empty() {
        return None;
    }
    let mut paths: Vec<&str> = Vec::new();
    for line in &matches {
        if let Some(path) = grep_path(line) {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    let mut result = matches[..matches.len().min(30)].join("\n");
    if matches.len() > 30 {
        result.push_str(&format!("\n… [{} more matches]", matches.len() - 30));
    }
    result.push_str(&format!("\nFiles: {}", paths.join(", ")));
    Some(result)
}

fn ansi() -> &'static crate::compression_caveman::JsRegex {
    static ANSI: std::sync::OnceLock<crate::compression_caveman::JsRegex> =
        std::sync::OnceLock::new();
    ANSI.get_or_init(|| {
        crate::compression_caveman::JsRegex::new(r"\x1b\[[0-9;]*[a-zA-Z]", "g").expect("ansi")
    })
}

fn shell_output(content: &str) -> Option<String> {
    let has_ansi = ansi().test(content);
    let has_prompt = content
        .char_indices()
        .any(|(at, c)| c == '$' && content[at + 1..].chars().next().is_some_and(js_space));
    if !has_ansi && !has_prompt {
        return None;
    }
    let cleaned = ansi().replace(content, "");
    let lines: Vec<&str> = cleaned.split('\n').collect();
    let mut deduped: Vec<&str> = Vec::new();
    for line in &lines[lines.len().saturating_sub(50)..] {
        if deduped.last() != Some(line) {
            deduped.push(line);
        }
    }
    Some(deduped.join("\n"))
}

fn json_summary(content: &str) -> Option<String> {
    if units(content) <= 2000 || !content.trim_start_matches(js_space).starts_with(['{', '[']) {
        return None;
    }
    let parsed: Json = serde_json::from_str(content).ok()?;
    match parsed {
        Json::Array(items) => {
            if items.len() <= 7 {
                return Some(content.to_owned());
            }
            Some(stringify(&Json::Object(vec![
                ("type".to_owned(), Json::String("array".to_owned())),
                ("total".to_owned(), Json::Number(items.len() as f64)),
                ("first5".to_owned(), Json::Array(items[..5].to_vec())),
                (
                    "last2".to_owned(),
                    Json::Array(items[items.len() - 2..].to_vec()),
                ),
            ])))
        }
        Json::Object(entries) => {
            let mut summary: Vec<(String, Json)> = entries
                .iter()
                .take(20)
                .map(|(key, value)| {
                    let value = match value {
                        Json::Object(inner) => Json::String(format!("{{…{} keys}}", inner.len())),
                        Json::Array(inner) => Json::String(format!("{{…{} keys}}", inner.len())),
                        other => other.clone(),
                    };
                    (key.clone(), value)
                })
                .collect();
            if entries.len() > 20 {
                summary.push((
                    format!("_remaining_{}_keys", entries.len() - 20),
                    Json::Bool(true),
                ));
            }
            Some(stringify(&Json::Object(summary)))
        }
        _ => None,
    }
}

fn error_message(content: &str) -> Option<String> {
    let lower = content.to_lowercase();
    if ![
        "error:",
        "error ",
        "[error]",
        "exception:",
        "exception ",
        "[exception]",
        "traceback",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        return None;
    }
    let lines: Vec<&str> = content.split('\n').collect();
    let stack = &lines[1..];
    let mut result: Vec<String> = vec![lines[0].to_owned()];
    result.extend(stack.iter().take(10).map(|line| (*line).to_owned()));
    if stack.len() > 13 {
        result.push(format!("… [{} frames elided] …", stack.len() - 13));
    }
    if stack.len() > 10 {
        result.extend(
            stack[stack.len() - 3..]
                .iter()
                .map(|line| (*line).to_owned()),
        );
    }
    Some(result.join("\n"))
}

/// One tool-result strategy: the compressed text when it applies.
type Strategy = fn(&str) -> Option<String>;

/// Legacy `compressToolResult`: the first strategy that applies, with the
/// tokens it saved.
pub(crate) fn compress_tool_result(
    content: &str,
    strategies: &ToolStrategies,
) -> Option<(String, i64)> {
    let steps: [(bool, Strategy); 5] = [
        (strategies.file_content, file_content),
        (strategies.grep_search, grep_search),
        (strategies.shell_output, shell_output),
        (strategies.json, json_summary),
        (strategies.error_message, error_message),
    ];
    steps
        .iter()
        .filter(|(enabled, _)| *enabled)
        .find_map(|(_, step)| step(content))
        .map(|result| {
            let saved = tokens(content) - tokens(&result);
            (result, saved)
        })
}

/// A tool result text worth replacing (not empty, not already compressed,
/// saving tokens).
fn tool_text(text: &str, strategies: &ToolStrategies) -> Option<(String, i64)> {
    if text.is_empty() || text.starts_with(MARKER) {
        return None;
    }
    compress_tool_result(text, strategies).filter(|(_, saved)| *saved > 0)
}

/// Legacy `compressAnthropicToolResultBlock`.
fn tool_result_block(block: &Value, strategies: &ToolStrategies) -> (Value, i64) {
    match block.get("content") {
        Some(Value::String(text)) => match tool_text(text, strategies) {
            Some((compressed, saved)) => {
                let mut block = block.clone();
                block["content"] = Value::from(compressed);
                (block, saved)
            }
            None => (block.clone(), 0),
        },
        Some(Value::Array(parts)) => {
            let mut saved = 0;
            let mut changed = false;
            let parts: Vec<Value> = parts
                .iter()
                .map(|part| {
                    let text = part.get("text").and_then(Value::as_str);
                    let Some(text) =
                        text.filter(|_| part.get("type").and_then(Value::as_str) == Some("text"))
                    else {
                        return part.clone();
                    };
                    match tool_text(text, strategies) {
                        Some((compressed, gained)) => {
                            saved += gained;
                            changed = true;
                            let mut part = part.clone();
                            part["text"] = Value::from(compressed);
                            part
                        }
                        None => part.clone(),
                    }
                })
                .collect();
            if !changed {
                return (block.clone(), 0);
            }
            let mut block = block.clone();
            block["content"] = Value::Array(parts);
            (block, saved)
        }
        _ => (block.clone(), 0),
    }
}

/// Legacy `RuleBasedSummarizer` helpers.
mod summary {
    use super::*;

    const EXTENSIONS: [&str; 21] = [
        "ts", "tsx", "js", "jsx", "py", "md", "json", "sql", "css", "html", "yaml", "yml", "sh",
        "rb", "go", "rs", "java", "c", "cpp", "h", "hpp",
    ];

    /// Legacy `extractText`: every part with a `text` key.
    pub(super) fn text(content: Option<&Value>) -> String {
        match content {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter(|part| part.get("text").is_some())
                .map(|part| part["text"].as_str().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        }
    }

    fn file_path(token: &str) -> Option<String> {
        let clean = token
            .trim_start_matches(['\'', '"', '`', '(', '[', '{'])
            .trim_end_matches(['\'', '"', '`', ')', ']', '}', ',', ';', ':']);
        let dot = clean
            .rfind('.')
            .filter(|dot| *dot > 0 && *dot < clean.len() - 1)?;
        let extension = clean[dot + 1..].to_lowercase();
        EXTENSIONS
            .contains(&extension.as_str())
            .then(|| clean.to_owned())
    }

    fn intent_trigger(line: &str) -> bool {
        let lower = line.to_ascii_lowercase();
        [
            "request",
            "fix",
            "implement",
            "add",
            "remove",
            "update",
            "refactor",
            "create",
            "delete",
            "change",
            "build",
        ]
        .iter()
        .any(|word| {
            lower
                .strip_prefix(word)
                .is_some_and(|rest| rest.trim_start_matches(js_space).starts_with(':'))
        })
    }

    fn error_snippet(segment: &str) -> bool {
        [
            "TypeError:",
            "ReferenceError:",
            "SyntaxError:",
            "RangeError:",
            "URIError:",
            "EvalError:",
            "Error:",
            "Exception:",
        ]
        .iter()
        .any(|marker| segment.contains(marker))
            || segment.to_lowercase().contains("error ts")
    }

    /// Legacy `trimCodeFences`: a code block longer than four lines keeps
    /// its first three and last line.
    fn trim_code_fences(text: &str) -> String {
        let mut output = String::new();
        let mut cursor = 0;
        while cursor < text.len() {
            let Some(start) = text[cursor..].find("```").map(|at| cursor + at) else {
                output.push_str(&text[cursor..]);
                break;
            };
            let Some(opening_end) = text[start + 3..].find('\n').map(|at| start + 3 + at) else {
                output.push_str(&text[cursor..]);
                break;
            };
            let Some(close) = text[opening_end + 1..]
                .find("\n```")
                .map(|at| opening_end + 1 + at)
            else {
                output.push_str(&text[cursor..]);
                break;
            };
            let close_end = close + 4;
            let opening = &text[start..opening_end];
            let lines: Vec<&str> = text[opening_end + 1..close].split('\n').collect();
            output.push_str(&text[cursor..start]);
            if lines.len() <= 4 {
                output.push_str(&text[start..close_end]);
            } else {
                output.push_str(&format!(
                    "{opening}\n{}\n…\n{}\n```",
                    lines[..3].join("\n"),
                    lines[lines.len() - 1]
                ));
            }
            cursor = close_end;
        }
        output
    }

    /// Legacy `RuleBasedSummarizer.summarize`.
    pub(crate) fn summarize(messages: &[&Value], max_len: usize) -> String {
        let filtered: Vec<(&Value, String)> = messages
            .iter()
            .map(|message| (*message, text(message.get("content"))))
            .filter(|(_, text)| !js_trim(text).is_empty() && !text.starts_with(MARKER))
            .collect();
        if filtered.is_empty() {
            return String::new();
        }
        let role = |message: &Value| {
            message
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let mut intents: Vec<String> = Vec::new();
        for (message, text) in &filtered {
            if role(message) != "user" {
                continue;
            }
            let first = js_trim(text.split('\n').next().unwrap_or_default());
            if !first.is_empty() && (intent_trigger(first) || intents.is_empty()) {
                intents.push(utf16_prefix(first, 120));
            }
        }
        let mut files: Vec<String> = Vec::new();
        for (_, text) in &filtered {
            for token in text.split(js_space) {
                if let Some(path) = file_path(token) {
                    if !files.contains(&path) {
                        files.push(path);
                    }
                }
            }
        }
        files.truncate(20);
        let mut errors: Vec<String> = Vec::new();
        for (_, text) in &filtered {
            for segment in text.split(['.', '\n']) {
                let segment = js_trim(segment);
                if !segment.is_empty() && error_snippet(segment) {
                    errors.push(utf16_prefix(segment, 150));
                }
            }
        }
        errors.truncate(10);
        let decision = filtered
            .iter()
            .rev()
            .find(|(message, text)| role(message) == "assistant" && !text.is_empty())
            .map(|(_, text)| text.clone())
            .unwrap_or_default();
        let mut parts = vec!["[COMPRESSED:summary]".to_owned()];
        if !intents.is_empty() {
            parts.push(format!("Intents: {}.", intents.join("; ")));
        }
        if !files.is_empty() {
            parts.push(format!("Files touched: {}.", files.join(", ")));
        }
        if !errors.is_empty() {
            parts.push(format!("Errors: {}.", errors.join("; ")));
        }
        if !decision.is_empty() {
            parts.push(format!(
                "Last decision: {}.",
                utf16_prefix(&trim_code_fences(&decision), 200)
            ));
        }
        let result = parts.join(" ");
        if units(&result) > max_len {
            return format!("{}...", utf16_prefix(&result, max_len.saturating_sub(3)));
        }
        result
    }
}

fn role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

/// Legacy `tagAged`: JSON stays as it is, a fenced block gets the tag on
/// its own line, anything else is replaced by the tagged compression.
fn tag_aged(tier: &str, original: &str, compressed: &str) -> String {
    let trimmed = js_trim(original);
    let fenced =
        trimmed.trim_start_matches(js_space).starts_with("```") && trimmed.ends_with("```");
    if fenced {
        return format!("[COMPRESSED:aging:{tier}]\n{original}");
    }
    if trimmed.starts_with(['{', '[']) && serde_json::from_str::<Value>(trimmed).is_ok() {
        return original.to_owned();
    }
    format!("[COMPRESSED:aging:{tier}] {compressed}")
}

/// The content of the first message an engine returned, as aging reads it.
fn first_content(body: &Value) -> Option<String> {
    match &body["messages"][0]["content"] {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::String(_) | Value::Null | Value::Bool(false) => None,
        Value::Number(number) if number.as_f64() == Some(0.0) => None,
        content => Some(text_content(Some(content))),
    }
}

/// Legacy `applyAging`: verbatim near the end, lite, then caveman with its
/// default (disabled) settings, then a summary for the oldest turns.
fn age(
    messages: &[Value],
    thresholds: &Thresholds,
    preserve_system_prompt: bool,
    spare: Option<usize>,
) -> (Vec<Value>, i64) {
    if messages.is_empty() {
        return (Vec::new(), 0);
    }
    let total = messages.len();
    let mut saved = 0;
    let mut result = Vec::with_capacity(total);
    for (index, message) in messages.iter().enumerate() {
        let text = text_content(message.get("content"));
        if (preserve_system_prompt && role(message) == Some("system"))
            || text.starts_with(MARKER)
            || spare == Some(index)
        {
            result.push(message.clone());
            continue;
        }
        let distance = (total - 1 - index) as u32;
        let single = serde_json::json!({"messages": [message]});
        let aged = if distance <= thresholds.verbatim {
            None
        } else if distance <= thresholds.light {
            let (body, _) = crate::compression_lossless::apply_lite(
                &single,
                &crate::compression_lossless::LiteOptions {
                    preserve_system_prompt: false,
                    compress_tool_results: true,
                    max_tool_length: None,
                    supports_vision: None,
                },
            );
            first_content(&body).map(|compressed| tag_aged("light", &text, &compressed))
        } else if distance <= thresholds.moderate {
            // The legacy calls caveman without settings: disabled, so the
            // message comes back unchanged.
            first_content(&single).map(|compressed| tag_aged("moderate", &text, &compressed))
        } else {
            match role(message) {
                Some("assistant") => {
                    let summary = summary::summarize(&[message], 2000);
                    Some(tag_aged("fullSummary", &text, &summary))
                }
                Some("user") => {
                    let first = text.split('\n').next().unwrap_or_default();
                    Some(tag_aged("fullSummary", &text, &utf16_prefix(first, 120)))
                }
                _ => None,
            }
        };
        match aged {
            Some(tagged) => {
                saved += tokens(&text) - tokens(&tagged);
                result.push(replace_text(message, &tagged));
            }
            None => result.push(message.clone()),
        }
    }
    (result, saved.max(0))
}

fn total_tokens(messages: &[Value]) -> i64 {
    messages
        .iter()
        .map(|message| tokens(&text_content(message.get("content"))))
        .sum()
}

/// The result of legacy `compressAggressive`.
pub(crate) struct AggressiveResult {
    pub(crate) messages: Vec<Value>,
    /// Legacy `stats.savingsPercent` over the message texts.
    pub(crate) savings_percent: f64,
}

/// Legacy `compressAggressive`.
pub(crate) fn compress(messages: &[Value], options: &AggressiveOptions) -> AggressiveResult {
    let original = total_tokens(messages);
    let last_user = messages
        .iter()
        .rposition(|message| role(message) == Some("user"));
    let preserve = options.preserve_system_prompt;
    // Step 1: tool results.
    let mut current: Vec<Value> = messages
        .iter()
        .map(|message| {
            if preserve && role(message) == Some("system") {
                return message.clone();
            }
            if matches!(role(message), Some("tool" | "function")) {
                let text = text_content(message.get("content"));
                return match tool_text(&text, &options.tool_strategies) {
                    Some((compressed, _)) => replace_text(message, &compressed),
                    None => message.clone(),
                };
            }
            let Some(parts) = message.get("content").and_then(Value::as_array) else {
                return message.clone();
            };
            let is_result =
                |part: &Value| part.get("type").and_then(Value::as_str) == Some("tool_result");
            if !parts.iter().any(is_result) {
                return message.clone();
            }
            let mut saved = 0;
            let next: Vec<Value> = parts
                .iter()
                .map(|part| {
                    if !is_result(part) {
                        return part.clone();
                    }
                    let (block, gained) = tool_result_block(part, &options.tool_strategies);
                    saved += gained;
                    block
                })
                .collect();
            if saved <= 0 {
                return message.clone();
            }
            let mut message = message.clone();
            message["content"] = Value::Array(next);
            message
        })
        .collect();
    // Step 2: progressive aging.
    current = age(&current, &options.thresholds, preserve, last_user).0;
    // Step 3: the fallback summarizer for long messages.
    if options.summarizer_enabled {
        current = current
            .iter()
            .enumerate()
            .map(|(index, message)| {
                if (preserve && role(message) == Some("system")) || Some(index) == last_user {
                    return message.clone();
                }
                let text = text_content(message.get("content"));
                if text.is_empty()
                    || text.starts_with(MARKER)
                    || units(&text) <= options.max_tokens_per_message * 4
                {
                    return message.clone();
                }
                let summary = summary::summarize(&[message], options.max_tokens_per_message);
                if summary.is_empty() || units(&summary) >= units(&text) {
                    return message.clone();
                }
                let summary = if summary.starts_with(MARKER) {
                    summary
                } else {
                    format!("[COMPRESSED:summary] {summary}")
                };
                replace_text(message, &summary)
            })
            .collect();
    }
    let percent = |tokens: i64| {
        if original > 0 {
            (original - tokens) as f64 / original as f64 * 100.0
        } else {
            0.0
        }
    };
    let mut savings = percent(total_tokens(&current));
    if savings < options.min_savings_threshold * 100.0 {
        // The caveman fallback, its default settings switched on.
        let caveman = crate::compression_caveman::compress(
            &serde_json::json!({"messages": current}),
            &crate::compression_caveman::CavemanOptions {
                enabled: true,
                compress_roles: vec!["user".to_owned()],
                skip_rules: Vec::new(),
                min_message_length: 50,
                preserve_patterns: crate::compression_caveman::default_preserve_patterns(),
                intensity: crate::compression_caveman::Intensity::Lite,
                language: None,
            },
        );
        if caveman.compressed {
            if let Some(candidate) = keep_last_user(&caveman.body, &current, last_user) {
                let candidate_savings = percent(total_tokens(&candidate));
                if candidate_savings > savings {
                    current = candidate;
                    savings = candidate_savings;
                }
            }
        }
        let (lite, techniques) = crate::compression_lossless::apply_lite(
            &serde_json::json!({"messages": current}),
            &crate::compression_lossless::LiteOptions {
                preserve_system_prompt: preserve,
                compress_tool_results: true,
                max_tool_length: None,
                supports_vision: None,
            },
        );
        if !techniques.is_empty() {
            if let Some(candidate) = keep_last_user(&lite, &current, last_user) {
                let candidate_savings = percent(total_tokens(&candidate));
                if candidate_savings > savings {
                    current = candidate;
                    savings = candidate_savings;
                }
            }
        }
    }
    AggressiveResult {
        messages: current,
        savings_percent: savings,
    }
}

/// A fallback's messages with the last user message (by position) kept.
fn keep_last_user(body: &Value, current: &[Value], last_user: Option<usize>) -> Option<Vec<Value>> {
    let messages = body.get("messages")?.as_array()?;
    Some(
        messages
            .iter()
            .enumerate()
            .map(|(index, message)| match current.get(index) {
                Some(original) if Some(index) == last_user => original.clone(),
                _ => message.clone(),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(config: &Value) -> AggressiveOptions {
        let defaults = AggressiveOptions::default();
        let thresholds = &config["thresholds"];
        let strategies = &config["toolStrategies"];
        let threshold = |key: &str, default: u32| {
            thresholds[key]
                .as_u64()
                .map_or(default, |value| value as u32)
        };
        let strategy = |key: &str| strategies[key].as_bool().unwrap_or(true);
        AggressiveOptions {
            thresholds: Thresholds {
                full_summary: threshold("fullSummary", 5),
                moderate: threshold("moderate", 3),
                light: threshold("light", 2),
                verbatim: threshold("verbatim", 2),
            },
            tool_strategies: ToolStrategies {
                file_content: strategy("fileContent"),
                grep_search: strategy("grepSearch"),
                shell_output: strategy("shellOutput"),
                json: strategy("json"),
                error_message: strategy("errorMessage"),
            },
            summarizer_enabled: config["summarizerEnabled"] != false,
            max_tokens_per_message: config["maxTokensPerMessage"]
                .as_u64()
                .map_or(defaults.max_tokens_per_message, |value| value as usize),
            min_savings_threshold: config["minSavingsThreshold"]
                .as_f64()
                .unwrap_or(defaults.min_savings_threshold),
            preserve_system_prompt: config["preserveSystemPrompt"] != false,
        }
    }

    #[test]
    fn aggressive_compresses_like_the_legacy_engine() {
        let oracle: Value = serde_json::from_str(include_str!("aggressive_oracle.json")).unwrap();
        let texts = oracle["toolTexts"].as_array().unwrap();
        for (number, case) in oracle["toolCases"].as_array().unwrap().iter().enumerate() {
            let text = texts[case["text"].as_u64().unwrap() as usize]
                .as_str()
                .unwrap();
            let opts = &case["opts"];
            let strategies = ToolStrategies {
                file_content: opts["fileContent"] == true,
                grep_search: opts["grepSearch"] == true,
                shell_output: opts["shellOutput"] == true,
                json: opts["json"] == true,
                error_message: opts["errorMessage"] == true,
            };
            let result = &case["result"];
            match compress_tool_result(text, &strategies) {
                Some((compressed, saved)) => {
                    assert_eq!(
                        compressed,
                        result["compressed"].as_str().unwrap(),
                        "case {number}"
                    );
                    assert_eq!(Value::from(saved), result["saved"], "case {number}");
                }
                None => assert_eq!(result["strategy"], "none", "case {number}"),
            }
        }
        for (number, case) in oracle["summaryCases"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            assert_eq!(
                summary::summarize(&[&case["message"]], 300),
                case["summary"].as_str().unwrap(),
                "summary {number}"
            );
        }
        let lists = oracle["lists"].as_array().unwrap();
        for (number, case) in oracle["cases"].as_array().unwrap().iter().enumerate() {
            let messages = lists[case["messages"].as_u64().unwrap() as usize]
                .as_array()
                .unwrap();
            let result = compress(messages, &options(&case["config"]));
            assert_eq!(Value::Array(result.messages), case["out"], "case {number}");
            assert_eq!(
                result.savings_percent,
                case["savingsPercent"].as_f64().unwrap(),
                "case {number}"
            );
        }
    }
}
