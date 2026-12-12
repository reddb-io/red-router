//! OpenAI Chat Completions to Anthropic Messages translation, ported from the
//! legacy `openaiToClaudeRequest` (`open-sse/translator/request/openai-to-claude.ts`
//! and its helpers) and, for whole answers, the Claude branch of
//! `translateNonStreamingResponse` followed by `sanitizeOpenAIResponse`. The
//! stream half lives in `anthropic_stream`.
//!
//! The translator follows the legacy field by field: what the legacy maps is
//! mapped the same way and what it drops is dropped. A request is refused only
//! where the legacy chat handler refuses it too (`messages` missing, not an
//! array, empty, or holding a non-object entry).
//!
//! `anthropic_translation_oracle.json` (legacy oracle `anthropic-translation`)
//! pins the request, answer and stream cases. Deliberate differences:
//!
//! - `stream: false` is left out of the Messages body (the legacy writes it).
//! - `parallel_tool_calls: false` becomes `disable_parallel_tool_use` on the
//!   tool choice; the legacy drops the field.
//! - `prompt_tokens` includes the cache-creation tokens, as the native
//!   accounting requires (`accounting::ChatUsage` refuses details larger than
//!   the prompt). The legacy leaves them out of `prompt_tokens` and reports
//!   them in `prompt_tokens_details.cache_creation_tokens` only.
//! - Strings built from JSON (the JSON-schema instruction, an unpaired tool
//!   result) use sorted keys, as `serde_json::Value` does.
use crate::openai_content::{CacheControlMode, CachePolicy};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

pub(crate) mod chat_output;
pub(crate) mod textual_tools;

/// Legacy `DEFAULT_MAX_TOKENS`: the `max_tokens` sent when the client sets
/// no limit.
pub(crate) const DEFAULT_MAX_TOKENS: u64 = 64_000;
/// Legacy `DEFAULT_MIN_TOKENS`: the floor of a request with tools, so long
/// tool arguments are not truncated.
const DEFAULT_MIN_TOKENS: u64 = 32_000;
/// Anthropic's minimum thinking budget, and the response room kept beside it.
const MIN_THINKING_BUDGET: f64 = 1024.0;

// ---------------------------------------------------------------- JavaScript values

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn truthy_field<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.get(key).filter(|value| truthy(value))
}

/// JavaScript `Number(value)`.
fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse().unwrap_or(f64::NAN)
            }
        }
        Some(_) => f64::NAN,
    }
}

/// A JavaScript number as JSON: integral values stay integers.
fn number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// JavaScript `String(value)`.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match number.as_f64() {
            Some(float) => number_text(float),
            None => number.to_string(),
        },
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn number_text(value: f64) -> String {
    match number(value) {
        Value::Number(number) => number.to_string(),
        _ => "NaN".to_owned(),
    }
}

fn is_type(value: &Value, kind: &str) -> bool {
    value.get("type").and_then(Value::as_str) == Some(kind)
}

fn random_tool_id() -> String {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        bytes = nanos.to_le_bytes();
    }
    format!("tool_{}", hex::encode(bytes))
}

/// Legacy `sanitizeToolId`: characters Anthropic refuses in a tool id become
/// underscores, and a missing id gets a fresh one.
fn sanitize_tool_id(id: Option<&Value>) -> String {
    let Some(id) = id.filter(|value| truthy(value)) else {
        return random_tool_id();
    };
    let mut sanitized = String::new();
    for character in js_string(id).chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            sanitized.push(character);
        } else {
            // One underscore per UTF-16 unit, as the legacy regular expression.
            for _ in 0..character.len_utf16() {
                sanitized.push('_');
            }
        }
    }
    sanitized
}

// ---------------------------------------------------------------- effort support

#[derive(serde::Deserialize)]
struct EffortModels {
    claude: Vec<(String, Option<bool>)>,
    global: Vec<(String, Option<bool>)>,
    /// Legacy `DEFAULT_THINKING_CLAUDE_SIGNATURE`.
    thinking_signature: String,
}

/// The registry entries that decide the legacy `supportsXHighEffort` and the
/// placeholder thinking signature, written by the legacy oracle
/// `claude-effort-models`.
static EFFORT_MODELS: LazyLock<EffortModels> = LazyLock::new(|| {
    serde_json::from_str(include_str!("claude_effort_models.json"))
        .expect("built-in Claude effort model table")
});
static EFFORT_GLOBAL: LazyLock<HashMap<&'static str, Option<bool>>> = LazyLock::new(|| {
    EFFORT_MODELS
        .global
        .iter()
        .map(|(id, flag)| (id.as_str(), *flag))
        .collect()
});
static CLAUDE_MODEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[/._-])claude(?:[._-]|$)").expect("Claude model pattern"));
static HAIKU_FAMILY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[/._-])haiku(?:[._-]|$)").expect("Haiku family pattern"));
static VERSION_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-\d+-\d+$").expect("version suffix pattern"));

/// Legacy `supportsClaudeMaxEffort`.
fn supports_claude_max_effort(model: &str) -> bool {
    let normalized = model.to_lowercase();
    let Some(found) = CLAUDE_MODEL.find(&normalized) else {
        return false;
    };
    !HAIKU_FAMILY.is_match(&normalized[found.start()..])
}

/// Legacy `getGlobalModel(model)?.supportsXHighEffort`: the exact id, the id
/// without its provider prefix, then the longest registry id it starts with.
fn global_xhigh_flag(model: &str) -> Option<bool> {
    if let Some(flag) = EFFORT_GLOBAL.get(model) {
        return *flag;
    }
    let basename = model
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(model);
    if let Some(flag) = EFFORT_GLOBAL.get(basename) {
        return *flag;
    }
    EFFORT_MODELS
        .global
        .iter()
        .filter(|(id, _)| basename.starts_with(id.as_str()))
        .max_by_key(|(id, _)| id.len())
        .and_then(|(_, flag)| *flag)
}

/// Legacy `findCanonicalClaudeEffortModel(model)?.supportsXHighEffort`.
fn canonical_claude_xhigh_flag(model: &str) -> Option<bool> {
    let lower = model.to_lowercase();
    let base = ["xhigh", "max", "high", "medium", "low"]
        .iter()
        .find_map(|level| {
            lower
                .strip_suffix(*level)
                .and_then(|rest| rest.strip_suffix('-'))
        })
        .unwrap_or(&lower);
    let found = CLAUDE_MODEL.find(base)?;
    let start = found.start() + found.as_str().find("claude").unwrap_or(0);
    let mut scoped = String::new();
    let mut characters = base[start..].chars().peekable();
    while let Some(character) = characters.next() {
        if character == '.' && characters.peek().is_some_and(char::is_ascii_digit) {
            scoped.push('-');
        } else {
            scoped.push(character);
        }
    }
    let mut candidates = vec![scoped.clone()];
    if let Some(plain) = scoped.strip_suffix("-thinking") {
        candidates.push(plain.to_owned());
    }
    for candidate in candidates {
        if let Some((_, flag)) = EFFORT_MODELS
            .claude
            .iter()
            .find(|(id, _)| id.to_lowercase() == candidate)
        {
            return *flag;
        }
        if !VERSION_SUFFIX.is_match(&candidate) {
            continue;
        }
        let prefix = format!("{candidate}-");
        let mut dated: Vec<(u32, &str, bool)> = EFFORT_MODELS
            .claude
            .iter()
            .filter_map(|(id, flag)| {
                let lower = id.to_lowercase();
                let date = lower.strip_prefix(&prefix)?;
                if date.len() != 8 || !date.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                Some((date.parse().ok()?, id.as_str(), (*flag)?))
            })
            .collect();
        dated.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(right.1)));
        if let Some((_, _, flag)) = dated.first() {
            return Some(*flag);
        }
    }
    None
}

/// Legacy `supportsXHighEffort("claude", model)`.
pub(crate) fn supports_xhigh_effort(model: &str) -> bool {
    if let Some((_, flag)) = EFFORT_MODELS.claude.iter().find(|(id, _)| id == model) {
        if let Some(flag) = flag {
            return *flag;
        }
    } else if let Some(flag) = global_xhigh_flag(model) {
        return flag;
    }
    canonical_claude_xhigh_flag(model).unwrap_or(true)
}

// ---------------------------------------------------------------- thinking and max_tokens

/// Legacy `adjustMaxTokens`: the client limit or 64000, at least 32000 with
/// tools. `NaN` stands for a limit JavaScript could not read as a number.
fn adjust_max_tokens(body: &Map<String, Value>) -> f64 {
    let requested = match body.get("max_tokens") {
        None | Some(Value::Null) => body.get("max_completion_tokens"),
        value => value,
    };
    let mut max_tokens = match requested.filter(|value| truthy(value)) {
        Some(value) => js_number(Some(value)),
        None => DEFAULT_MAX_TOKENS as f64,
    };
    let has_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    if has_tools && max_tokens < DEFAULT_MIN_TOKENS as f64 {
        max_tokens = DEFAULT_MIN_TOKENS as f64;
    }
    if max_tokens.is_nan() {
        return f64::NAN;
    }
    max_tokens.max(1.0)
}

/// The thinking configuration of the request and the adaptive effort level,
/// from `thinking` or `reasoning_effort` (legacy "Thinking configuration").
fn thinking_config(
    body: &Map<String, Value>,
    model: &str,
) -> (Option<Map<String, Value>>, Option<String>) {
    if let Some(source) = truthy_field(body, "thinking") {
        let field = |key: &str| source.get(key).filter(|value| truthy(value));
        let kind = field("type").cloned().unwrap_or_else(|| json!("enabled"));
        let mut thinking = Map::new();
        if kind == "adaptive" && !crate::model_specs::is_adaptive_thinking_only(model) {
            // A model with manual thinking only: the adaptive shape becomes the
            // manual one with a safe budget.
            let caller = js_number(source.get("budget_tokens"));
            let mut budget = if caller.is_finite() && caller > 0.0 {
                caller
            } else {
                0.0
            };
            if budget == 0.0 {
                budget = crate::model_specs::default_thinking_budget(model) as f64;
            }
            if budget == 0.0 {
                budget = MIN_THINKING_BUDGET;
            }
            thinking.insert("type".to_owned(), json!("enabled"));
            thinking.insert("budget_tokens".to_owned(), number(budget));
        } else {
            thinking.insert("type".to_owned(), kind);
            for key in ["budget_tokens", "max_tokens"] {
                if let Some(value) = field(key) {
                    thinking.insert(key.to_owned(), value.clone());
                }
            }
        }
        return (Some(thinking), None);
    }
    let Some(effort) = truthy_field(body, "reasoning_effort") else {
        return (None, None);
    };
    let requested = js_string(effort).to_lowercase();
    let normalized = if (requested == "max" && !supports_claude_max_effort(model))
        || (requested == "xhigh" && !supports_xhigh_effort(model))
    {
        "high".to_owned()
    } else {
        requested
    };
    let adaptive = || {
        let mut thinking = Map::new();
        thinking.insert("type".to_owned(), json!("adaptive"));
        thinking
    };
    if crate::model_specs::is_adaptive_thinking_only(model) {
        // No manual budget on these models: every level is an adaptive effort.
        return if matches!(
            normalized.as_str(),
            "low" | "medium" | "high" | "xhigh" | "max"
        ) {
            (Some(adaptive()), Some(normalized))
        } else {
            (None, None)
        };
    }
    if normalized == "max" || normalized == "xhigh" {
        return (Some(adaptive()), Some(normalized));
    }
    let budget = match normalized.as_str() {
        "low" => 1024,
        "medium" => 10_240,
        "high" => 131_072,
        _ => return (None, None),
    };
    let mut thinking = Map::new();
    thinking.insert("type".to_owned(), json!("enabled"));
    thinking.insert("budget_tokens".to_owned(), json!(budget));
    (Some(thinking), None)
}

/// Legacy `fitThinkingToMaxTokens`: `max_tokens` holds the answer and the
/// thinking budget, within the model's output cap; a cap too tight for any
/// thinking disables it.
fn fit_thinking(
    caller_max_tokens: f64,
    thinking: Option<Map<String, Value>>,
    cap: Option<f64>,
) -> (f64, Option<Map<String, Value>>) {
    let requested = thinking
        .as_ref()
        .map(|thinking| js_number(thinking.get("budget_tokens")))
        .filter(|budget| !budget.is_nan())
        .unwrap_or(0.0);
    let capped = |value: f64| cap.map_or(value, |cap| value.min(cap));
    if thinking.is_none() || requested <= 0.0 {
        return (capped(caller_max_tokens.max(1.0)), thinking);
    }
    let mut room = caller_max_tokens.max(MIN_THINKING_BUDGET);
    let mut target = capped(room + requested);
    let mut fitted = target - room;
    if fitted < MIN_THINKING_BUDGET && room > MIN_THINKING_BUDGET {
        room = MIN_THINKING_BUDGET;
        target = capped(room + requested);
        fitted = target - room;
    }
    if fitted < MIN_THINKING_BUDGET {
        return (cap.unwrap_or_else(|| caller_max_tokens.max(1.0)), None);
    }
    let mut thinking = thinking.unwrap_or_default();
    if fitted < requested {
        thinking.insert("budget_tokens".to_owned(), number(fitted));
    }
    (target, Some(thinking))
}

/// Legacy `wantsCopilotSummarizedThinking`: a client that sets
/// `reasoning_effort` reads the reasoning, so Claude is asked for its summary.
fn wants_summarized_thinking(body: &Map<String, Value>) -> bool {
    body.get("_omnirouteCopilotReasoningSummary")
        .and_then(Value::as_str)
        == Some("summarized")
        || body
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .is_some_and(|effort| !effort.is_empty() && effort != "none")
}

// ---------------------------------------------------------------- content

/// Legacy `normalizeContentToString`: the text parts of a system message.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| is_type(part, "text"))
            .map(|part| match part.get("text") {
                None | Some(Value::Null) => String::new(),
                Some(text) => js_string(text),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Legacy `urlToClaudeImageBlock`: a data URL becomes a base64 source, any
/// other URL a URL source.
fn image_block(url: &str) -> Option<Value> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    Some(match data_url(url) {
        Some((media_type, data)) => {
            json!({"type":"image","source":{"type":"base64","media_type":media_type,"data":data}})
        }
        None => json!({"type":"image","source":{"type":"url","url":url}}),
    })
}

/// The legacy `^data:([^;]+);base64,(.+)$` match: media type and payload.
fn data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (media_type, rest) = rest.split_once(';')?;
    let data = rest.strip_prefix("base64,")?;
    if media_type.is_empty()
        || data.is_empty()
        || data.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
    {
        return None;
    }
    Some((media_type, data))
}

/// Legacy `openAiImagePartToClaudeBlock`: `None` when the part is no image.
fn image_part_block(part: &Value) -> Option<Value> {
    match part.get("type").and_then(Value::as_str) {
        Some("image_url") => {
            let url = match part.get("image_url") {
                Some(Value::String(url)) => url.as_str(),
                Some(Value::Object(image)) => {
                    image.get("url").and_then(Value::as_str).unwrap_or("")
                }
                _ => "",
            };
            image_block(url)
        }
        Some("image") => match (part.get("source"), part.get("image")) {
            (Some(source @ Value::Object(_)), _) => Some(json!({"type":"image","source":source})),
            (_, Some(Value::String(url))) => image_block(url),
            _ => None,
        },
        _ => None,
    }
}

/// Legacy `stripEmptyTextBlocks`: Anthropic refuses empty text blocks, also
/// inside a nested tool result.
fn strip_empty_text_blocks(content: &[Value]) -> Vec<Value> {
    let empty_text = |block: &Value| {
        is_type(block, "text")
            && match block.get("text") {
                None | Some(Value::Null) => true,
                Some(Value::String(text)) => text.is_empty(),
                Some(_) => false,
            }
    };
    content
        .iter()
        .filter(|block| !empty_text(block))
        .map(|block| match block.get("content") {
            Some(Value::Array(nested)) if is_type(block, "tool_result") => {
                let mut block = block.clone();
                block["content"] = Value::Array(strip_empty_text_blocks(nested));
                block
            }
            _ => block.clone(),
        })
        .collect()
}

/// Legacy `normalizeToolResultImages`: OpenAI image parts inside a tool
/// result become Claude image blocks.
fn normalize_tool_result_images(content: Vec<Value>) -> Vec<Value> {
    content
        .into_iter()
        .map(|block| {
            if !block.is_object() {
                return block;
            }
            if let Some(image) = image_part_block(&block) {
                return image;
            }
            let nested = match block.get("content") {
                Some(Value::Array(nested)) if is_type(&block, "tool_result") => {
                    Some(nested.clone())
                }
                _ => None,
            };
            match nested {
                Some(nested) => {
                    let mut block = block;
                    block["content"] = Value::Array(normalize_tool_result_images(nested));
                    block
                }
                None => block,
            }
        })
        .collect()
}

/// The content of a tool result: arrays lose their empty text blocks and get
/// their images converted, anything else passes unchanged.
fn tool_result_content(content: Option<&Value>) -> Option<Value> {
    Some(match content? {
        Value::Array(blocks) => Value::Array(normalize_tool_result_images(
            strip_empty_text_blocks(blocks),
        )),
        other => other.clone(),
    })
}

fn tool_result_block(id: String, content: Option<&Value>) -> Map<String, Value> {
    let mut block = Map::new();
    block.insert("type".to_owned(), json!("tool_result"));
    block.insert("tool_use_id".to_owned(), Value::String(id));
    if let Some(content) = tool_result_content(content) {
        block.insert("content".to_owned(), content);
    }
    block
}

/// The OpenAI `file` part: a PDF becomes a document block, an image an image
/// block, an http(s) URL a document by URL; other files have no Claude form.
fn file_block(file: &Value) -> Option<Value> {
    let data = file
        .get("file_data")
        .filter(|value| truthy(value))
        .or_else(|| file.get("data").filter(|value| truthy(value)))?
        .as_str()?;
    let title = file.get("filename").filter(|value| truthy(value));
    let mut block = if let Some((media_type, payload)) = data_url(data) {
        if media_type == "application/pdf" {
            json!({"type":"document","source":{"type":"base64","media_type":media_type,"data":payload}})
        } else if media_type.starts_with("image/") {
            return Some(
                json!({"type":"image","source":{"type":"base64","media_type":media_type,"data":payload}}),
            );
        } else {
            return None;
        }
    } else {
        let lower = data.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return None;
        }
        json!({"type":"document","source":{"type":"url","url":data}})
    };
    if let Some(title) = title {
        block["title"] = title.clone();
    }
    Some(block)
}

/// Legacy `parseToolInput`: the arguments of a tool call as an object.
fn parse_tool_input(arguments: Option<&Value>) -> Value {
    let parsed = match arguments {
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok(),
        other => other.cloned(),
    };
    match parsed {
        Some(value @ Value::Object(_)) => value,
        _ => json!({}),
    }
}

fn text_block(text: &Value) -> Value {
    json!({"type":"text","text":text})
}

/// Legacy `getContentBlocksFromMessage`.
fn content_blocks(
    message: &Map<String, Value>,
    thinking_enabled: bool,
    tool_prefix: &str,
) -> Vec<Value> {
    let mut blocks = Vec::new();
    let role = message.get("role").and_then(Value::as_str);
    let content = message.get("content");
    match role {
        Some("tool") => {
            // A result without an id can never match a tool use.
            if let Some(id) = truthy_field(message, "tool_call_id") {
                blocks.push(Value::Object(tool_result_block(
                    sanitize_tool_id(Some(id)),
                    content,
                )));
            }
        }
        Some("user") => match content {
            Some(Value::String(text)) if !text.is_empty() => {
                blocks.push(json!({"type":"text","text":text}));
            }
            Some(Value::Array(parts)) => {
                for part in parts {
                    match part.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = part.get("text").filter(|text| truthy(text)) {
                                blocks.push(text_block(text));
                            }
                        }
                        Some("tool_result") => {
                            let Some(id) = part.get("tool_use_id").filter(|id| truthy(id)) else {
                                continue;
                            };
                            let mut block =
                                tool_result_block(sanitize_tool_id(Some(id)), part.get("content"));
                            if let Some(error) = part.get("is_error").filter(|flag| truthy(flag)) {
                                block.insert("is_error".to_owned(), error.clone());
                            }
                            blocks.push(Value::Object(block));
                        }
                        Some("image_url" | "image") => blocks.extend(image_part_block(part)),
                        Some("file") => blocks.extend(part.get("file").and_then(file_block)),
                        _ => {}
                    }
                }
            }
            _ => {}
        },
        Some("assistant") => {
            match content {
                Some(Value::Array(parts)) => {
                    for part in parts {
                        match part.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(text) = part.get("text").filter(|text| truthy(text)) {
                                    blocks.push(text_block(text));
                                }
                            }
                            Some(kind @ ("thinking" | "redacted_thinking")) => {
                                // A thinking block without a signature (another
                                // provider's reasoning) cannot be replayed.
                                let signature = part.get("signature").filter(|value| truthy(value));
                                if (kind == "thinking" && signature.is_none())
                                    || (kind == "redacted_thinking"
                                        && part.get("data").and_then(Value::as_str) == Some(""))
                                {
                                    continue;
                                }
                                let mut block = part.clone();
                                block["signature"] = signature
                                    .cloned()
                                    .unwrap_or_else(|| json!(EFFORT_MODELS.thinking_signature));
                                blocks.push(block);
                            }
                            Some("tool_use") => {
                                let named = part
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .is_some_and(|name| !name.trim().is_empty());
                                if named {
                                    let mut block = Map::new();
                                    block.insert("type".to_owned(), json!("tool_use"));
                                    block.insert(
                                        "id".to_owned(),
                                        Value::String(sanitize_tool_id(part.get("id"))),
                                    );
                                    block.insert("name".to_owned(), part["name"].clone());
                                    if let Some(input) = part.get("input") {
                                        block.insert("input".to_owned(), input.clone());
                                    }
                                    blocks.push(Value::Object(block));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some(Value::String(text)) if !text.is_empty() => {
                    blocks.push(json!({"type":"text","text":text}));
                }
                _ => {}
            }
            if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    if !is_type(call, "function") {
                        continue;
                    }
                    let Some(name) = call
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                    else {
                        continue;
                    };
                    blocks.push(json!({
                        "type":"tool_use",
                        "id":sanitize_tool_id(call.get("id")),
                        "name":format!("{tool_prefix}{name}"),
                        "input":parse_tool_input(call.pointer("/function/arguments")),
                    }));
                }
            }
            // `reasoning_content` carries no Claude signature. It becomes a
            // redacted placeholder only where Anthropic requires a thinking
            // block: thinking is on and the turn holds a tool use.
            let has_thinking = blocks
                .iter()
                .any(|block| is_type(block, "thinking") || is_type(block, "redacted_thinking"));
            let has_tool_use = blocks.iter().any(|block| is_type(block, "tool_use"));
            if truthy_field(message, "reasoning_content").is_some()
                && thinking_enabled
                && has_tool_use
                && !has_thinking
            {
                blocks.insert(
                    0,
                    json!({"type":"redacted_thinking","data":EFFORT_MODELS.thinking_signature}),
                );
            }
        }
        _ => {}
    }
    blocks
}

const NO_BLOCKS: &[Value] = &[];

fn message_blocks(message: &Value) -> &[Value] {
    message
        .get("content")
        .and_then(Value::as_array)
        .map_or(NO_BLOCKS, Vec::as_slice)
}

/// Legacy `enforceToolResultAdjacency`: every tool result moves right after
/// the assistant turn holding its tool use; a result without one stays as
/// labelled user text.
fn enforce_tool_result_adjacency(messages: Vec<Value>) -> Vec<Value> {
    let mut assistant_by_tool_use: HashMap<String, usize> = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        if message["role"] != "assistant" {
            continue;
        }
        for block in message_blocks(message) {
            if !is_type(block, "tool_use") {
                continue;
            }
            if let Some(id) = block.get("id").filter(|id| truthy(id)) {
                assistant_by_tool_use.entry(js_string(id)).or_insert(index);
            }
        }
    }
    let mut results: HashMap<usize, Vec<Value>> = HashMap::new();
    let mut stripped: Vec<(usize, Value)> = Vec::new();
    for (index, message) in messages.into_iter().enumerate() {
        if message["role"] != "user" {
            stripped.push((index, message));
            continue;
        }
        let mut remaining = Vec::new();
        for block in message_blocks(&message) {
            if !is_type(block, "tool_result") {
                remaining.push(block.clone());
                continue;
            }
            let id = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let matched = assistant_by_tool_use
                .get(id)
                .filter(|_| !id.is_empty())
                .is_some_and(|assistant| {
                    let grouped = results.entry(*assistant).or_default();
                    if grouped.iter().any(|result| result["tool_use_id"] == id) {
                        return false;
                    }
                    grouped.push(block.clone());
                    true
                });
            if !matched {
                let serialized = match block.get("content") {
                    Some(Value::String(text)) => text.clone(),
                    None | Some(Value::Null) => "\"\"".to_owned(),
                    Some(other) => serde_json::to_string(other).unwrap_or_default(),
                };
                let label = if id.is_empty() { "unknown" } else { id };
                remaining.push(json!({
                    "type":"text",
                    "text":format!("[Unpaired tool result {label}]\n{serialized}"),
                }));
            }
        }
        if !remaining.is_empty() {
            stripped.push((index, json!({"role":"user","content":remaining})));
        }
    }
    let mut reordered = Vec::new();
    for (index, message) in stripped {
        let adjacent: Vec<Value> = match results.get(&index) {
            Some(grouped) if message["role"] == "assistant" => message_blocks(&message)
                .iter()
                .filter(|block| is_type(block, "tool_use"))
                .filter_map(|block| block.get("id").filter(|id| truthy(id)))
                .flat_map(|id| {
                    let id = js_string(id);
                    grouped
                        .iter()
                        .filter(move |result| result["tool_use_id"] == id.as_str())
                        .cloned()
                })
                .collect(),
            _ => Vec::new(),
        };
        reordered.push(message);
        if !adjacent.is_empty() {
            reordered.push(json!({"role":"user","content":adjacent}));
        }
    }
    reordered
}

/// The Claude messages of the non-system turns, with the legacy merge rules:
/// a tool result gets its own user message and a tool use closes its turn.
fn claude_messages(
    source: &[&Map<String, Value>],
    thinking_enabled: bool,
    tool_prefix: &str,
) -> Vec<Value> {
    fn flush(messages: &mut Vec<Value>, role: Option<&str>, parts: &mut Vec<Value>) {
        if let Some(role) = role.filter(|_| !parts.is_empty()) {
            messages.push(json!({"role":role,"content":std::mem::take(parts)}));
        }
    }
    let mut messages = Vec::new();
    let mut current_role: Option<&str> = None;
    let mut current: Vec<Value> = Vec::new();
    for message in source {
        let role = match message.get("role").and_then(Value::as_str) {
            Some("user" | "tool") => "user",
            _ => "assistant",
        };
        let blocks = content_blocks(message, thinking_enabled, tool_prefix);
        let has_tool_use = blocks.iter().any(|block| is_type(block, "tool_use"));
        if blocks.iter().any(|block| is_type(block, "tool_result")) {
            let (results, others): (Vec<Value>, Vec<Value>) = blocks
                .into_iter()
                .partition(|block| is_type(block, "tool_result"));
            flush(&mut messages, current_role, &mut current);
            messages.push(json!({"role":"user","content":results}));
            if !others.is_empty() {
                current_role = Some(role);
                current.extend(others);
            }
            continue;
        }
        if current_role != Some(role) {
            flush(&mut messages, current_role, &mut current);
            current_role = Some(role);
        }
        current.extend(blocks);
        if has_tool_use {
            flush(&mut messages, current_role, &mut current);
        }
    }
    flush(&mut messages, current_role, &mut current);
    let mut messages = enforce_tool_result_adjacency(messages);
    // The cache breakpoint of the last assistant turn.
    if let Some(last) = messages
        .iter_mut()
        .rev()
        .filter(|message| message["role"] == "assistant")
        .find_map(|message| message["content"].as_array_mut()?.last_mut())
    {
        if last.is_object() {
            last["cache_control"] = json!({"type":"ephemeral"});
        }
    }
    messages
}

// ---------------------------------------------------------------- tools

/// Legacy `normalizeClaudeToolInputSchema`: Anthropic refuses `anyOf`,
/// `oneOf` and `allOf` at the root of a tool schema, so the branches that can
/// be objects are flattened into the root.
fn normalize_tool_input_schema(schema: Value) -> Value {
    const UNIONS: [&str; 3] = ["anyOf", "oneOf", "allOf"];
    let mut result = match schema {
        Value::Object(result) => result,
        other => return other,
    };
    if !UNIONS.iter().any(|keyword| result.contains_key(*keyword)) {
        return Value::Object(result);
    }
    fn merge_required(target: &mut Vec<String>, source: Option<&Value>) {
        for name in source.and_then(Value::as_array).into_iter().flatten() {
            if let Some(name) = name.as_str() {
                if !target.iter().any(|seen| seen == name) {
                    target.push(name.to_owned());
                }
            }
        }
    }
    let mut properties = match result.get("properties") {
        Some(Value::Object(properties)) => properties.clone(),
        _ => Map::new(),
    };
    let mut required = Vec::new();
    merge_required(&mut required, result.get("required"));
    for keyword in UNIONS {
        let Some(branches) = result.remove(keyword) else {
            continue;
        };
        for branch in branches.as_array().into_iter().flatten() {
            let Some(branch) = branch.as_object() else {
                continue;
            };
            let can_be_object = match branch.get("type") {
                None => true,
                Some(Value::String(kind)) => kind == "object",
                Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind == "object"),
                Some(_) => false,
            };
            if !can_be_object {
                continue;
            }
            if let Some(Value::Object(branch_properties)) = branch.get("properties") {
                for (name, property) in branch_properties {
                    if !properties.contains_key(name) {
                        properties.insert(name.clone(), property.clone());
                    }
                }
            }
            if keyword == "allOf" {
                merge_required(&mut required, branch.get("required"));
            }
        }
    }
    result.insert("type".to_owned(), json!("object"));
    result.insert("properties".to_owned(), Value::Object(properties));
    if !required.is_empty() {
        result.insert("required".to_owned(), json!(required));
    }
    Value::Object(result)
}

/// The reverse mapping belongs to one upstream attempt. Only declarations
/// establish aliases, never history blocks or a name guessed from its prefix.
#[derive(Default)]
pub(crate) struct ToolNames {
    exact: HashMap<String, String>,
    folded: HashMap<String, String>,
    // No aliases are needed when the prefix is disabled. Keep declarations
    // separate so textual calls cannot introduce an undeclared tool.
    unprefixed: Vec<String>,
}

impl ToolNames {
    pub(crate) fn stream_name(&self, upstream: &str) -> Option<&str> {
        self.exact.get(upstream).map(String::as_str)
    }

    /// Legacy `caseInsensitiveToolNameLookup`: exact first, then the first
    /// declaration in insertion order when an upstream changes the casing.
    fn whole_name<'a>(&'a self, upstream: &'a str) -> &'a str {
        if self.exact.is_empty() {
            return upstream;
        }
        self.stream_name(upstream)
            .or_else(|| {
                self.folded
                    .get(&upstream.to_lowercase())
                    .map(String::as_str)
            })
            .unwrap_or(upstream)
    }
}

/// The Claude tool declarations: the function wrapper is optional, a missing
/// schema gets the empty object schema and unnamed tools are dropped.
fn claude_tools(
    tools: &[Value],
    tool_prefix: &str,
    names: &mut ToolNames,
    vertex: bool,
) -> Vec<Value> {
    let mut converted: Vec<Value> = tools
        .iter()
        .filter_map(|tool| {
            let data = match tool.get("function") {
                None | Some(Value::Null) => tool,
                Some(function) => function,
            };
            let name = data.get("name").and_then(Value::as_str)?.trim();
            if name.is_empty() {
                return None;
            }
            let upstream = format!("{tool_prefix}{name}");
            if !tool_prefix.is_empty() {
                names.exact.insert(upstream.clone(), name.to_owned());
                names
                    .folded
                    .entry(upstream.to_lowercase())
                    .or_insert_with(|| name.to_owned());
            } else {
                names.unprefixed.push(name.to_owned());
            }
            let mut schema = data
                .get("parameters")
                .filter(|value| truthy(value))
                .or_else(|| data.get("input_schema").filter(|value| truthy(value)))
                .cloned()
                .unwrap_or_else(|| json!({"type":"object","properties":{},"required":[]}));
            if schema.get("type").and_then(Value::as_str) == Some("object")
                && !schema.get("properties").is_some_and(truthy)
            {
                schema["properties"] = json!({});
            }
            let description = data
                .get("description")
                .filter(|value| truthy(value))
                .cloned()
                .unwrap_or_else(|| json!(""));
            Some(json!({
                "name":upstream,
                "description":description,
                "input_schema":normalize_tool_input_schema(schema),
            }))
        })
        .collect();
    if let Some(last) = converted.last_mut() {
        last["cache_control"] = default_cache_marker(vertex);
    }
    converted
}

/// Legacy `convertOpenAIToolChoice`.
fn claude_tool_choice(choice: &Value) -> Value {
    let auto = || json!({"type":"auto"});
    if let Some(kind) = choice.get("type").filter(|kind| truthy(kind)) {
        let function_name = choice.pointer("/function/name").filter(|name| truthy(name));
        return match (kind.as_str(), function_name) {
            (Some("function"), Some(name)) => json!({"type":"tool","name":name}),
            (Some("auto"), _) => auto(),
            (Some("none"), _) => json!({"type":"none"}),
            (Some("required" | "any"), _) => json!({"type":"any"}),
            (Some("tool"), _) if choice.get("name").is_some_and(truthy) => choice.clone(),
            _ => auto(),
        };
    }
    match choice.as_str() {
        Some("auto") => auto(),
        Some("none") => json!({"type":"none"}),
        Some("required") => json!({"type":"any"}),
        _ => match choice.get("function").filter(|function| truthy(function)) {
            Some(function) => {
                let mut tool = json!({"type":"tool"});
                if let Some(name) = function.get("name") {
                    tool["name"] = name.clone();
                }
                tool
            }
            None => auto(),
        },
    }
}

// ---------------------------------------------------------------- request

/// Legacy `createDefaultClaudeCacheControl`: the default five-minute
/// lifetime is implicit on Vertex, even on models that accept an hour.
fn default_cache_marker(vertex: bool) -> Value {
    if vertex {
        json!({"type":"ephemeral"})
    } else {
        json!({"type":"ephemeral","ttl":"1h"})
    }
}

fn has_cache_marker(body: &Value) -> bool {
    let marked = |block: &Value| block.get("cache_control").is_some_and(truthy);
    ["system", "tools"].iter().any(|key| {
        body[*key]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(marked))
    }) || body["messages"].as_array().is_some_and(|messages| {
        messages
            .iter()
            .any(|message| message_blocks(message).iter().any(marked))
    })
}

/// Cache pass of `prepareClaudeRequest`, after the chat translator has
/// assembled the actual turns. Never run this over native Messages passthrough.
fn prepare_cache(body: &mut Value, provider: &str, policy: CachePolicy) {
    let preserve = match policy.mode {
        CacheControlMode::Always => true,
        CacheControlMode::Never => false,
        // All named Claude-format targets qualify for the client policy.
        // CachePolicy::preserves is specifically for the OpenAI wire format.
        CacheControlMode::Auto => policy.claude_code_client,
    };
    if preserve && has_cache_marker(body) {
        return;
    }
    let vertex = crate::vertex::is_vertex(Some(provider));
    let supported = vertex || provider == "claude" || provider.starts_with("anthropic-compatible-");
    let clear = |block: &mut Value| {
        if let Some(fields) = block.as_object_mut() {
            fields.remove("cache_control");
        }
    };
    for key in ["system", "tools"] {
        if let Some(blocks) = body.get_mut(key).and_then(Value::as_array_mut) {
            let mut marked = false;
            for block in blocks.iter_mut().rev() {
                let deferred = key == "tools" && block.get("defer_loading").is_some_and(truthy);
                if supported && !marked && !deferred && block.is_object() {
                    block["cache_control"] = default_cache_marker(vertex);
                    marked = true;
                } else {
                    clear(block);
                }
            }
        }
    }
    // A reverse pass needs no index vector, even for long conversations.
    let mut users = 0;
    let mut assistant_marked = false;
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages.iter_mut().rev() {
            let assistant = message["role"] == "assistant";
            if !assistant {
                users += 1;
            }
            let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) else {
                continue;
            };
            blocks.iter_mut().for_each(clear);
            if supported
                && (if assistant {
                    !assistant_marked
                } else {
                    users == 2
                })
            {
                if let Some(last) = blocks.last_mut().filter(|block| block.is_object()) {
                    last["cache_control"] = json!({"type":"ephemeral"});
                    assistant_marked |= assistant;
                }
            }
        }
    }
}

pub(crate) fn routed_request(
    input: &Value,
    model: &str,
    output_cap: Option<u64>,
    provider: Option<&str>,
    policy: CachePolicy,
) -> Result<(Value, ToolNames), ()> {
    // Explicit URL-only routes and the native anthropic alias use Claude defaults.
    let provider = match provider {
        None | Some("" | "anthropic") => "claude",
        Some(provider) => provider,
    };
    let (mut body, names) = translate_request(
        input,
        model,
        output_cap,
        crate::vertex::is_vertex(Some(provider)),
    )?;
    prepare_cache(&mut body, provider, policy);
    Ok((body, names))
}

pub(crate) fn request(input: &Value, model: &str) -> Result<Value, ()> {
    request_capped(input, model, None).map(|(body, _)| body)
}

fn request_capped(
    input: &Value,
    model: &str,
    output_cap: Option<u64>,
) -> Result<(Value, ToolNames), ()> {
    translate_request(input, model, output_cap, false)
}

/// The Anthropic Messages body of an OpenAI chat request, as the legacy
/// `openaiToClaudeRequest` builds it. `output_cap` is the model's output cap
/// when one is known: `max_tokens` and the thinking budget fit within it.
fn translate_request(
    input: &Value,
    model: &str,
    output_cap: Option<u64>,
    vertex: bool,
) -> Result<(Value, ToolNames), ()> {
    let body = input.as_object().ok_or(())?;
    // The legacy chat handler refuses these before any translation.
    let source = body.get("messages").and_then(Value::as_array).ok_or(())?;
    if source.is_empty() {
        return Err(());
    }
    let source: Vec<&Map<String, Value>> = source
        .iter()
        .map(|message| message.as_object().ok_or(()))
        .collect::<Result<_, _>>()?;

    let mut result = Map::new();
    result.insert("model".to_owned(), json!(model));
    if body.get("stream") == Some(&Value::Bool(true)) {
        result.insert("stream".to_owned(), json!(true));
    }

    // Claude refuses `temperature` under extended thinking, which the
    // opus-4 and sonnet-4 families may run without being asked.
    let lower_model = model.to_lowercase();
    let forces_thinking =
        lower_model.contains("claude-opus-4") || lower_model.contains("claude-sonnet-4");
    let temperature = body.get("temperature");
    if let Some(temperature) = temperature.filter(|_| !forces_thinking) {
        result.insert("temperature".to_owned(), temperature.clone());
    }
    if let Some(top_p) = body.get("top_p").filter(|_| temperature.is_none()) {
        result.insert("top_p".to_owned(), top_p.clone());
    }
    if let Some(stop) = body.get("stop") {
        let stops = match stop {
            Value::Array(_) => stop.clone(),
            other => json!([other]),
        };
        result.insert("stop_sequences".to_owned(), stops);
    }

    let (thinking, effort) = thinking_config(body, model);
    let caller_max_tokens = Some(adjust_max_tokens(body))
        .filter(|value| !value.is_nan())
        .unwrap_or(0.0);
    let cap = output_cap.filter(|cap| *cap > 0).map(|cap| cap as f64);
    let (max_tokens, mut thinking) = fit_thinking(caller_max_tokens, thinking, cap);
    result.insert("max_tokens".to_owned(), number(max_tokens));
    if let Some(effort) = effort {
        result.insert("output_config".to_owned(), json!({"effort":effort}));
    }
    if let Some(thinking) = thinking.as_mut() {
        if wants_summarized_thinking(body) && thinking.get("type") != Some(&json!("disabled")) {
            thinking.insert("display".to_owned(), json!("summarized"));
        }
        result.remove("temperature");
    }
    let thinking_enabled = thinking
        .as_ref()
        .is_some_and(|thinking| thinking.get("type") != Some(&json!("disabled")));
    if let Some(thinking) = thinking {
        result.insert("thinking".to_owned(), Value::Object(thinking));
    }

    // System and developer messages reach the system field wherever they sit.
    let is_system = |message: &&Map<String, Value>| {
        matches!(
            message.get("role").and_then(Value::as_str),
            Some("system" | "developer")
        )
    };
    let mut system_parts: Vec<String> = source
        .iter()
        .filter(|message| is_system(message))
        .map(|message| content_text(message.get("content")))
        .collect();
    let turns: Vec<&Map<String, Value>> = source
        .iter()
        .copied()
        .filter(|message| !is_system(message))
        .collect();
    let tool_prefix = if body.get("_disableToolPrefix") == Some(&Value::Bool(true)) {
        ""
    } else {
        "proxy_"
    };
    let mut messages = claude_messages(&turns, thinking_enabled, tool_prefix);

    let mut names = ToolNames::default();
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        result.insert(
            "tools".to_owned(),
            Value::Array(claude_tools(tools, tool_prefix, &mut names, vertex)),
        );
    }
    // The legacy leaves a forced tool_choice name unprefixed.
    let mut tool_choice = truthy_field(body, "tool_choice").map(claude_tool_choice);
    // Not in the legacy, which drops `parallel_tool_calls`.
    if body.get("parallel_tool_calls") == Some(&Value::Bool(false)) {
        let has_tools = result
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty());
        tool_choice = match tool_choice {
            Some(mut choice) => {
                if choice["type"] != "none" {
                    choice["disable_parallel_tool_use"] = json!(true);
                }
                Some(choice)
            }
            None if has_tools => Some(json!({"type":"auto","disable_parallel_tool_use":true})),
            None => None,
        };
    }
    if let Some(choice) = tool_choice {
        result.insert("tool_choice".to_owned(), choice);
    }

    // Claude has no `response_format`: JSON mode is a system instruction.
    if let Some(format) = truthy_field(body, "response_format") {
        let schema = format
            .pointer("/json_schema/schema")
            .filter(|schema| truthy(schema));
        match (format.get("type").and_then(Value::as_str), schema) {
            (Some("json_schema"), Some(schema)) => {
                let schema = serde_json::to_string_pretty(schema).map_err(|_| ())?;
                system_parts.push(format!(
                    "You must respond with valid JSON that strictly follows this JSON schema:\n```json\n{schema}\n```\nRespond ONLY with the JSON object, no other text."
                ));
            }
            (Some("json_object"), _) => system_parts.push(
                "You must respond with valid JSON. Respond ONLY with a JSON object, no other text."
                    .to_owned(),
            ),
            _ => {}
        }
    }

    let body_system = body.get("system");
    if !system_parts.is_empty() {
        let block = json!({
            "type":"text",
            "text":system_parts.join("\n"),
            "cache_control":default_cache_marker(vertex),
        });
        let mut system = match body_system {
            Some(Value::Array(blocks)) => blocks.clone(),
            Some(Value::String(text)) if !text.is_empty() => {
                vec![json!({"type":"text","text":text})]
            }
            _ => Vec::new(),
        };
        system.push(block);
        result.insert("system".to_owned(), Value::Array(system));
    } else if let Some(system) = body_system.filter(|system| truthy(system)) {
        let system = match system {
            Value::Array(_) => system.clone(),
            other => json!([{"type":"text","text":js_string(other)}]),
        };
        result.insert("system".to_owned(), system);
    }

    // A request of system turns only still needs one message.
    if messages.is_empty() {
        messages.push(json!({"role":"user","content":[{"type":"text","text":"."}]}));
    }
    result.insert("messages".to_owned(), Value::Array(messages));
    Ok((Value::Object(result), names))
}

// ---------------------------------------------------------------- answers

/// Token usage of an Anthropic answer in the legacy reading: `prompt` is the
/// input plus the cache reads, the cache creation is kept apart.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Usage {
    pub(crate) prompt: u64,
    pub(crate) completion: u64,
    pub(crate) cache_read: u64,
    pub(crate) cache_creation: u64,
    pub(crate) reasoning: Option<u64>,
}

/// A JSON number as a token count (a negative or missing one is zero).
pub(crate) fn tokens(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_f64)
        .filter(|count| count.is_finite() && *count > 0.0)
        .map_or(0, |count| count as u64)
}

/// Legacy `toNumber`: a number or a numeric string, else zero.
fn lenient_tokens(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::String(text)) if !text.trim().is_empty() => {
            let parsed = js_number(value);
            if parsed.is_finite() && parsed > 0.0 {
                parsed as u64
            } else {
                0
            }
        }
        other => tokens(other),
    }
}

impl Usage {
    /// The usage of a whole answer; `None` when the upstream sent none.
    fn from_message(usage: Option<&Value>) -> Option<Self> {
        let usage = usage?.as_object().filter(|usage| !usage.is_empty())?;
        let cache_read = lenient_tokens(usage.get("cache_read_input_tokens"));
        let reasoning = [
            usage
                .get("output_tokens_details")
                .and_then(|details| details.get("thinking_tokens")),
            usage
                .get("completion_tokens_details")
                .and_then(|details| details.get("reasoning_tokens")),
            usage.get("reasoning_tokens"),
        ]
        .into_iter()
        .map(lenient_tokens)
        .find(|count| *count > 0);
        Some(Self {
            prompt: lenient_tokens(usage.get("input_tokens")).saturating_add(cache_read),
            completion: lenient_tokens(usage.get("output_tokens")),
            cache_read,
            cache_creation: lenient_tokens(usage.get("cache_creation_input_tokens")),
            reasoning,
        })
    }

    /// The Chat Completions usage object. `prompt_tokens` includes the cache
    /// creation, which the native accounting expects; the legacy leaves it out.
    pub(crate) fn chat(&self) -> Value {
        let prompt = self.prompt.saturating_add(self.cache_creation);
        let mut usage = json!({
            "prompt_tokens":prompt,
            "completion_tokens":self.completion,
            "total_tokens":prompt.saturating_add(self.completion),
        });
        if let Some(reasoning) = self.reasoning {
            usage["completion_tokens_details"] = json!({"reasoning_tokens":reasoning});
        }
        if self.cache_read > 0 || self.cache_creation > 0 {
            let mut details = Map::new();
            if self.cache_read > 0 {
                details.insert("cached_tokens".to_owned(), json!(self.cache_read));
            }
            if self.cache_creation > 0 {
                details.insert(
                    "cache_creation_tokens".to_owned(),
                    json!(self.cache_creation),
                );
            }
            usage["prompt_tokens_details"] = Value::Object(details);
        }
        usage
    }
}

/// Legacy `normalizeOpenAICompatibleFinishReason` over a Claude stop reason.
fn finish_reason(stop_reason: &str) -> String {
    let normalized = stop_reason.to_lowercase();
    let mapped = match normalized.as_str() {
        "max_tokens" | "model_context_window_exceeded" => Some("length"),
        "safety" | "recitation" | "blocklist" | "prohibited_content" | "content_filtered"
        | "policy_violation" | "malformed_response" | "refusal" => Some("content_filter"),
        "end_turn" | "stop_sequence" | "pause_turn" => Some("stop"),
        "tool_use" => Some("tool_calls"),
        // The OpenAI reasons and unknown ones pass through, lowercased.
        _ => None,
    };
    mapped.map_or(normalized, str::to_owned)
}

fn now() -> std::time::Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// The Chat Completions form of a whole Anthropic answer: text blocks join
/// into the content, thinking blocks into `reasoning_content`, tool uses
/// become tool calls and any other block is left out.
pub(crate) fn response_with_tools(input: &Value, names: &ToolNames) -> Result<Value, ()> {
    let root = input.as_object().ok_or(())?;
    let blocks = message_blocks(input);
    let stop_reason = root.get("stop_reason").filter(|reason| !reason.is_null());
    // Neither content nor a stop reason: not an Anthropic answer.
    if blocks.is_empty() && stop_reason.is_none() {
        return Err(());
    }
    let mut text = String::new();
    let mut thinking = String::new();
    let mut calls = Vec::new();
    for block in blocks {
        let field = |key: &str| block.get(key).and_then(Value::as_str);
        match field("type") {
            Some("text") => text.push_str(field("text").unwrap_or("")),
            Some("thinking") => thinking.push_str(field("thinking").unwrap_or("")),
            Some("tool_use") => {
                let id = field("id").map_or_else(
                    || format!("call_{}_{}", now().as_millis(), calls.len()),
                    str::to_owned,
                );
                let arguments = match block.get("input").filter(|input| truthy(input)) {
                    Some(input) => serde_json::to_string(input).map_err(|_| ())?,
                    None => "{}".to_owned(),
                };
                calls.push(json!({
                    "id":id,
                    "type":"function",
                    "function":{"name":names.whole_name(field("name").unwrap_or("")),"arguments":arguments},
                }));
            }
            _ => {}
        }
    }
    let mut finish = finish_reason(stop_reason.and_then(Value::as_str).unwrap_or("stop"));
    if !calls.is_empty() {
        finish = "tool_calls".to_owned();
    }
    let mut message = json!({"role":"assistant","content":text});
    if !thinking.is_empty() {
        message["reasoning_content"] = json!(thinking);
    }
    if !calls.is_empty() {
        message["tool_calls"] = json!(calls);
    }
    let id = match root.get("id").and_then(Value::as_str) {
        Some(id) => format!("chatcmpl-{id}"),
        None => format!("chatcmpl-{}", now().as_millis()),
    };
    let mut result = json!({
        "id":id,
        "object":"chat.completion",
        "created":now().as_secs(),
        "model":root.get("model").and_then(Value::as_str).unwrap_or("claude"),
        "choices":[{"index":0,"message":message,"finish_reason":finish}],
    });
    if let Some(usage) = Usage::from_message(root.get("usage")) {
        result["usage"] = usage.chat();
    }
    Ok(result)
}

/// Stateless translator previews and tool-free fusion panels have no
/// request-side aliases to restore.
pub(crate) fn response(input: &Value) -> Result<Value, ()> {
    response_with_tools(input, &ToolNames::default())
}

/// The legacy usage of an oracle case in the native reading: the cache
/// creation counted in `prompt_tokens`, and without the top-level
/// `reasoning_tokens` the legacy sanitizer drops.
#[cfg(test)]
pub(crate) fn native_usage(legacy: &Value) -> Value {
    let mut usage = legacy.clone();
    let creation = legacy
        .pointer("/prompt_tokens_details/cache_creation_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    for key in ["prompt_tokens", "total_tokens"] {
        usage[key] = json!(legacy[key].as_u64().unwrap() + creation);
    }
    usage.as_object_mut().unwrap().remove("reasoning_tokens");
    usage
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("anthropic_translation_oracle.json")).unwrap()
    }

    #[test]
    fn requests_follow_the_legacy_translator() {
        let oracle = oracle();
        let cases = oracle["requests"].as_array().unwrap();
        assert!(cases.len() > 250);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut expected = case["out"].clone();
            if expected["stream"] == false {
                expected.as_object_mut().unwrap().remove("stream");
            }
            let mut body = case["body"].clone();
            body["_disableToolPrefix"] = json!(true);
            let (translated, names) =
                request_capped(&body, case["model"].as_str().unwrap(), case["cap"].as_u64())
                    .unwrap();
            assert_eq!(translated, expected, "{name}");
            assert!(names.exact.is_empty(), "{name}");
        }
    }

    #[test]
    fn prefixed_tools_and_name_maps_follow_the_legacy_translator() {
        let oracle = oracle();
        let mut count = 0;
        for case in oracle["requests"].as_array().unwrap() {
            let Some(prefixed) = case.get("prefixed") else {
                continue;
            };
            let name = case["name"].as_str().unwrap();
            let mut expected = prefixed["out"].clone();
            if expected["stream"] == false {
                expected.as_object_mut().unwrap().remove("stream");
            }
            let (translated, names) = request_capped(
                &case["body"],
                case["model"].as_str().unwrap(),
                case["cap"].as_u64(),
            )
            .unwrap();
            assert_eq!(translated, expected, "{name}");
            let aliases = (!names.exact.is_empty()).then_some(names.exact);
            assert_eq!(json!(aliases), prefixed["tool_name_map"], "{name}");
            count += 1;
        }
        assert!(count >= 48);
    }

    #[test]
    fn routed_cache_markers_follow_prepare_claude_request() {
        let oracle = oracle();
        let cases = oracle["prepared"].as_array().unwrap();
        assert!(cases.len() >= 19);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut expected = case["out"].clone();
            if expected["stream"] == false {
                expected.as_object_mut().unwrap().remove("stream");
            }
            let policy = CachePolicy {
                mode: serde_json::from_value(case["mode"].clone()).unwrap(),
                claude_code_client: case["cli"].as_bool().unwrap(),
            };
            let (translated, _) = routed_request(
                &case["body"],
                case["model"].as_str().unwrap(),
                None,
                case["provider"].as_str(),
                policy,
            )
            .unwrap();
            assert_eq!(translated, expected, "{name}");
        }
    }

    #[test]
    fn only_declared_tools_are_restored_and_exact_names_win_over_case_folding() {
        let input = json!({
            "messages":[
                {"role":"user","content":"hello"},
                {"role":"assistant","content":[{"type":"tool_use","id":"old","name":"proxy_Native","input":{}}]}
            ],
            "tools":[{"name":"Read"},{"name":"read"},{"name":"proxy_Edit"}]
        });
        let (body, names) = request_capped(&input, "target", None).unwrap();
        assert_eq!(body["messages"][1]["content"][0]["name"], "proxy_Native");
        assert_eq!(body["tools"][2]["name"], "proxy_proxy_Edit");
        assert_eq!(names.whole_name("proxy_read"), "read");
        assert_eq!(names.whole_name("PROXY_READ"), "Read");
        assert_eq!(names.whole_name("proxy_Native"), "proxy_Native");
        assert_eq!(names.whole_name("proxy_proxy_Edit"), "proxy_Edit");
        assert_eq!(names.stream_name("proxy_Read"), Some("Read"));
        assert_eq!(names.stream_name("PROXY_READ"), None);
    }

    #[test]
    fn answers_follow_the_legacy_translator() {
        let oracle = oracle();
        let cases = oracle["responses"].as_array().unwrap();
        assert!(cases.len() > 30);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut expected = case["out"].clone();
            if let Some(usage) = case["out"].get("usage") {
                expected["usage"] = native_usage(usage);
            }
            let mut translated = response(&case["body"]).unwrap();
            if let Some(chat) = case.get("chat") {
                chat_output::oracle_options(chat).sanitize(
                    &mut translated,
                    chat["provider"].as_str().unwrap(),
                    chat["model"].as_str().unwrap(),
                );
            }
            translated.as_object_mut().unwrap().remove("created");
            // The arguments are the same JSON; the key order is not compared.
            for side in [&mut translated, &mut expected] {
                if let Some(calls) = side
                    .pointer_mut("/choices/0/message/tool_calls")
                    .and_then(Value::as_array_mut)
                {
                    for call in calls {
                        let arguments: Value =
                            serde_json::from_str(call["function"]["arguments"].as_str().unwrap())
                                .unwrap();
                        call["function"]["arguments"] = arguments;
                    }
                }
            }
            assert_eq!(translated, expected, "{name}");
        }
    }

    #[test]
    fn effort_support_follows_the_legacy_registry() {
        let table: Value = serde_json::from_str(include_str!("claude_effort_models.json")).unwrap();
        let cases = table["cases"].as_array().unwrap();
        assert!(cases.len() > 300);
        for case in cases {
            let model = case[0].as_str().unwrap();
            assert_eq!(
                supports_xhigh_effort(model),
                case[1] == 1,
                "xhigh for {model:?}"
            );
            assert_eq!(
                supports_claude_max_effort(model),
                case[2] == 1,
                "max for {model:?}"
            );
        }
    }

    #[test]
    fn max_tokens_follow_the_legacy_default_tool_floor_and_output_cap() {
        let plain = json!({"model":"alias","messages":[{"role":"user","content":"hello"}]});
        assert_eq!(request(&plain, "target").unwrap()["max_tokens"], 64_000);
        assert_eq!(
            request_capped(&plain, "target", Some(32_000)).unwrap().0["max_tokens"],
            32_000
        );
        let mut limited = plain.clone();
        limited["max_tokens"] = json!(100);
        assert_eq!(request(&limited, "target").unwrap()["max_tokens"], 100);
        limited["tools"] =
            json!([{"type":"function","function":{"name":"f","parameters":{"type":"object"}}}]);
        assert_eq!(request(&limited, "target").unwrap()["max_tokens"], 32_000);
        assert_eq!(
            request_capped(&limited, "target", Some(8_192)).unwrap().0["max_tokens"],
            8_192
        );
    }

    #[test]
    fn only_the_requests_the_legacy_handler_refuses_are_refused() {
        for body in [
            json!([]),
            json!({"model":"alias"}),
            json!({"model":"alias","messages":"hello"}),
            json!({"model":"alias","messages":[]}),
            json!({"model":"alias","messages":[null]}),
            json!({"model":"alias","messages":[{"role":"user","content":"hello"},"text"]}),
        ] {
            assert!(request(&body, "target").is_err(), "{body}");
        }
        // Fields the bounded translator used to refuse are mapped or dropped.
        let body = json!({
            "model":"alias","stream":"invalid","modalities":["audio"],"logit_bias":{},
            "stream_options":{"include_usage":true},"max_tokens":10,"max_completion_tokens":20,
            "messages":[{"role":"user","content":[{"type":"image_url"}]}],
        });
        let translated = request(&body, "target").unwrap();
        assert_eq!(
            translated,
            json!({"model":"target","max_tokens":10,"messages":[{"role":"user","content":[{"type":"text","text":"."}]}]})
        );
        assert!(response(&json!({"id":"msg"})).is_err());
        assert!(response(&json!("text")).is_err());
    }

    #[test]
    fn parallel_tool_calls_off_disables_parallel_tool_use() {
        let tools =
            json!([{"type":"function","function":{"name":"f","parameters":{"type":"object"}}}]);
        let body = |choice: Value| {
            let mut body = json!({
                "messages":[{"role":"user","content":"hello"}],
                "tools":tools.clone(),
                "parallel_tool_calls":false,
            });
            if !choice.is_null() {
                body["tool_choice"] = choice;
            }
            request(&body, "target").unwrap()["tool_choice"].clone()
        };
        assert_eq!(
            body(Value::Null),
            json!({"type":"auto","disable_parallel_tool_use":true})
        );
        assert_eq!(
            body(json!("required")),
            json!({"type":"any","disable_parallel_tool_use":true})
        );
        assert_eq!(body(json!("none")), json!({"type":"none"}));
        let without_tools =
            json!({"messages":[{"role":"user","content":"hello"}],"parallel_tool_calls":false});
        assert!(request(&without_tools, "target")
            .unwrap()
            .get("tool_choice")
            .is_none());
    }

    #[test]
    fn a_tool_use_without_an_id_gets_a_fresh_one() {
        let body = json!({"messages":[
            {"role":"user","content":"hello"},
            {"role":"assistant","tool_calls":[{"type":"function","function":{"name":"f","arguments":"{}"}}]},
        ]});
        let translated = request(&body, "target").unwrap();
        let id = translated["messages"][1]["content"][0]["id"]
            .as_str()
            .unwrap();
        assert!(id.starts_with("tool_") && id.len() == 37, "{id}");
        assert_eq!(
            sanitize_tool_id(Some(&json!("call:1/a.b\u{1F600}"))),
            "call_1_a_b__"
        );
    }

    #[test]
    fn usage_keeps_the_cache_creation_in_the_prompt_total() {
        let usage = Usage::from_message(Some(
            &json!({"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":4}),
        ))
        .unwrap();
        assert_eq!(
            usage.chat(),
            json!({
                "prompt_tokens":12,"completion_tokens":4,"total_tokens":16,
                "prompt_tokens_details":{"cached_tokens":3,"cache_creation_tokens":2},
            })
        );
        assert_eq!(Usage::from_message(Some(&json!({}))), None);
        assert_eq!(Usage::from_message(None), None);
        let saturated = Usage {
            prompt: u64::MAX,
            completion: 1,
            cache_creation: 1,
            ..Usage::default()
        };
        assert_eq!(saturated.chat()["total_tokens"], u64::MAX);
    }
}
