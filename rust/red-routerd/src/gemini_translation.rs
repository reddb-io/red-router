//! OpenAI Chat Completions served by a Gemini `generateContent` upstream: the
//! Gemini API-key accounts and the Vertex accounts' Gemini models.
//!
//! Ports of the legacy `openaiToGeminiRequest` (request body),
//! `geminiToOpenAIResponse` (one call per streamed chunk) and the Gemini
//! branch of `translateNonStreamingResponse`, pinned by
//! `gemini_translation_oracle.json`. The SSE frame reader is shared with the
//! Antigravity translation, whose envelope wraps the same frames.
//!
//! Deliberate differences from the legacy, each an explicit refusal or a
//! narrower behavior rather than a silent divergence:
//! - A schema whose local references expand past a node budget is refused;
//!   the legacy expands without a bound.
//! - Thought signatures are not replayed: the legacy keeps them in process
//!   memory per connection, and a tool call is always sent without one.
//! - Text shaped like a tool call (`[Tool call: ...]`) or wrapped in
//!   reasoning tags stays text, and terminal escape codes are not stripped.
//! - The model limits come from the bundled model specs; the legacy also
//!   reads synced and learned limits from its database and process memory.
//! - A mid-stream `error` object ends the client stream with an error.

use axum::body::Bytes;
use futures_util::{stream, Stream, StreamExt};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    pin::Pin,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const MAX_BUFFER: usize = 2 * 1024 * 1024;
/// Legacy `GEMINI_FALLBACK_THINKING_CAP`: the ceiling of a Gemini model the
/// model specs do not list.
const FALLBACK_THINKING_CAP: f64 = 32_768.0;
const MAX_TOOL_NAME_LENGTH: usize = 64;
const SCHEMA_MAP_KEYS: [&str; 5] = [
    "properties",
    "$defs",
    "definitions",
    "patternProperties",
    "dependentSchemas",
];
const SCHEMA_NODE_KEYS: &[&str] = &[
    "additionalItems",
    "additionalProperties",
    "contentSchema",
    "contains",
    "default",
    "dependencies",
    "dependentRequired",
    "dependentSchemas",
    "discriminator",
    "else",
    "example",
    "examples",
    "externalDocs",
    "if",
    "patternProperties",
    "propertyNames",
    "then",
    "unevaluatedItems",
    "unevaluatedProperties",
    "xml",
];
/// Legacy `GEMINI_UNSUPPORTED_SCHEMA_KEYS`.
const UNSUPPORTED_SCHEMA_KEYS: &[&str] = &[
    "minLength",
    "maxLength",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "strict",
    "encrypted",
    "minItems",
    "maxItems",
    "format",
    "default",
    "examples",
    "$schema",
    "$id",
    "$anchor",
    "$dynamicRef",
    "$dynamicAnchor",
    "$vocabulary",
    "$comment",
    "$defs",
    "definitions",
    "const",
    "$ref",
    "ref",
    "propertyNames",
    "patternProperties",
    "unevaluatedProperties",
    "unevaluatedItems",
    "contains",
    "minContains",
    "maxContains",
    "uniqueItems",
    "prefixItems",
    "additionalItems",
    "anyOf",
    "oneOf",
    "allOf",
    "not",
    "dependencies",
    "dependentSchemas",
    "dependentRequired",
    "title",
    "if",
    "then",
    "else",
    "contentMediaType",
    "contentEncoding",
    "contentSchema",
    "readOnly",
    "writeOnly",
    "deprecated",
    "optional",
    "enumDescriptions",
    "markdownDescription",
    "markdownEnumDescriptions",
    "enumItemLabels",
    "tags",
    "cornerRadius",
    "fillColor",
    "fontFamily",
    "fontSize",
    "fontWeight",
    "gap",
    "padding",
    "strokeColor",
    "strokeThickness",
    "textColor",
];

/// The end of the first complete SSE frame in `bytes`.
pub(crate) fn frame_end(bytes: &[u8]) -> Option<usize> {
    let lf = bytes
        .windows(2)
        .position(|value| value == b"\n\n")
        .map(|at| at + 2);
    let crlf = bytes
        .windows(4)
        .position(|value| value == b"\r\n\r\n")
        .map(|at| at + 4);
    match (lf, crlf) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (left, right) => left.or(right),
    }
}

/// The JSON payload of one SSE frame (its `data:` lines joined).
pub(crate) fn decode_frame(frame: &[u8]) -> Result<Value, ()> {
    let text = std::str::from_utf8(frame).map_err(|_| ())?;
    let mut data = String::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
        }
    }
    if data.is_empty() || data.len() > MAX_BUFFER {
        return Err(());
    }
    serde_json::from_str(&data).map_err(|_| ())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(_) => true,
    }
}

/// The first truthy value (`a || b || c`).
fn first_truthy<const N: usize>(values: [Option<&Value>; N]) -> Option<&Value> {
    values
        .into_iter()
        .flatten()
        .find(|value| truthy(Some(*value)))
}

/// `a ?? b`.
fn nullish<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    first.filter(|value| !value.is_null()).or(second)
}

/// A field of a value that is an object (`toRecord(value).key`).
fn field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value
        .and_then(Value::as_object)
        .and_then(|map| map.get(key))
}

/// JavaScript `String(value)` for the values a request carries.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// A whole number as a JSON integer, anything else as a float.
fn number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn role(message: &Value) -> &str {
    message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn id_str(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|id| !id.is_empty())
}

fn blocks(message: &Value) -> &[Value] {
    message
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn block_type(block: &Value) -> Option<&str> {
    block.get("type").and_then(Value::as_str)
}

/// The tool names sent upstream and the names the client gave them (legacy
/// `toolNameMap`: sanitized name to original, in the order they were made).
#[derive(Default)]
pub(crate) struct ToolNames(Vec<(String, String)>);

impl ToolNames {
    #[cfg(test)]
    fn from_pairs(pairs: Vec<(String, String)>) -> Self {
        Self(pairs)
    }

    fn taken(&self, sanitized: &str, original: &str) -> bool {
        self.0
            .iter()
            .any(|(name, owner)| name == sanitized && owner != original)
    }

    /// Legacy `sanitizeGeminiToolName`.
    fn sanitize(&mut self, name: &str) -> Result<String, ()> {
        if let Some((sanitized, _)) = self.0.iter().find(|(_, original)| original == name) {
            return Ok(sanitized.clone());
        }
        let normalized = normalize_tool_name(name);
        let mut sanitized = if normalized.len() <= MAX_TOOL_NAME_LENGTH {
            normalized.clone()
        } else {
            hashed_tool_name(&normalized, name, 8)
        };
        if self.taken(&sanitized, name) {
            sanitized = hashed_tool_name(&normalized, name, 8);
            let mut length = 10;
            while self.taken(&sanitized, name) && length <= 32 {
                sanitized = hashed_tool_name(&normalized, name, length);
                length += 2;
            }
            if self.taken(&sanitized, name) {
                return Err(());
            }
        }
        if !self.0.iter().any(|(existing, _)| existing == &sanitized) {
            self.0.push((sanitized.clone(), name.to_owned()));
        }
        Ok(sanitized)
    }

    /// Legacy `caseInsensitiveToolNameLookup` over `buildChangedToolNameMap`:
    /// the client's name of an upstream tool name, which Gemini may lowercase.
    pub(crate) fn restore<'a>(&'a self, name: &'a str) -> &'a str {
        if name.is_empty() {
            return name;
        }
        if let Some((_, original)) = self.0.iter().find(|(sanitized, _)| sanitized == name) {
            return original;
        }
        let lower = name.to_lowercase();
        self.0
            .iter()
            .find(|(sanitized, _)| sanitized.to_lowercase() == lower)
            .map_or(name, |(_, original)| original.as_str())
    }
}

/// Legacy `normalizeGeminiToolName`, `tool` for a name with nothing left.
fn normalize_tool_name(name: &str) -> String {
    let mut normalized = String::with_capacity(name.len());
    for character in name.chars() {
        let next = if character.is_ascii_alphanumeric() {
            character
        } else {
            '_'
        };
        if next == '_' && normalized.ends_with('_') {
            continue;
        }
        normalized.push(next);
    }
    let trimmed = normalized.trim_matches('_');
    if trimmed.is_empty() {
        return "tool".to_owned();
    }
    if trimmed.starts_with(|first: char| first.is_ascii_digit()) {
        format!("t{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// Legacy `buildHashedGeminiToolName`.
fn hashed_tool_name(base: &str, original: &str, hash_length: usize) -> String {
    let digest = hex::encode(Sha256::digest(original.as_bytes()));
    let hash = &digest[..hash_length.min(digest.len())];
    let prefix_length = MAX_TOOL_NAME_LENGTH
        .saturating_sub(1 + hash.len())
        .max(1)
        .min(base.len());
    format!("{}_{hash}", &base[..prefix_length])
}

/// Legacy `capThinkingBudget` of the capability resolver: the model's cap,
/// else the Gemini fallback for a Gemini model.
fn cap_thinking_budget(model: &str, budget: f64) -> f64 {
    let cap = crate::model_specs::model_spec(model)
        .and_then(|spec| spec.thinking_budget_cap)
        .map(|cap| cap as f64)
        .or_else(|| {
            model
                .to_lowercase()
                .contains("gemini")
                .then_some(FALLBACK_THINKING_CAP)
        });
    cap.map_or(budget, |cap| budget.min(cap))
}

/// Legacy `extractExplicitThinkingLevel`.
fn explicit_thinking_level(body: &Map<String, Value>) -> Option<String> {
    let nested = |key: &str| {
        body.get("generationConfig")
            .and_then(|config| config.get(key))
            .and_then(|config| config.get("thinkingLevel"))
    };
    [
        nested("thinkingConfig"),
        nested("thinking_config"),
        body.get("thinkingLevel"),
        body.get("thinking_level"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|level| !level.is_empty())
    .map(str::to_owned)
}

/// The legacy thinking rules: an effort, a Claude-style budget, the default
/// of a thinking model, and an explicit Gemini 3 level over all of them.
fn thinking_config(
    body: &Map<String, Value>,
    model: &str,
    output_cap: Option<f64>,
) -> Option<Value> {
    let level = explicit_thinking_level(body);
    let spec_cap = crate::model_specs::model_spec(model).and_then(|spec| spec.thinking_budget_cap);
    let default_budget = crate::model_specs::default_thinking_budget(model) as f64;
    let with_budget = |budget: f64, include: bool| {
        if level.is_some() {
            json!({"includeThoughts": include})
        } else {
            json!({"thinkingBudget": number(budget), "includeThoughts": include})
        }
    };
    let mut config = None;
    if !model.starts_with("gemma-4") {
        if truthy(body.get("reasoning_effort")) {
            let budget = match body.get("reasoning_effort").and_then(Value::as_str) {
                Some("none") => 0.0,
                Some("low") => cap_thinking_budget(model, 1024.0),
                Some("medium") => cap_thinking_budget(
                    model,
                    if default_budget > 0.0 {
                        default_budget
                    } else {
                        8192.0
                    },
                ),
                Some("high" | "auto" | "max" | "xhigh") => cap_thinking_budget(model, 32_768.0),
                _ => cap_thinking_budget(model, default_budget),
            };
            config = Some(with_budget(budget, budget != 0.0));
        }
        let claude_budget = body
            .get("thinking")
            .filter(|thinking| thinking.get("type").and_then(Value::as_str) == Some("enabled"))
            .and_then(|thinking| thinking.get("budget_tokens"))
            .and_then(Value::as_f64)
            .map(|tokens| cap_thinking_budget(model, tokens))
            .filter(|capped| *capped > 0.0 || spec_cap != Some(0));
        if let Some(capped) = claude_budget {
            config = Some(with_budget(capped, capped != 0.0));
        }
    }
    if config.is_none() {
        let lower = model.to_lowercase();
        if lower.contains("gemini")
            && !lower.contains("gemini-1")
            && (!lower.contains("gemini-2.0") || lower.contains("thinking"))
            && spec_cap != Some(0)
        {
            let mut budget = if default_budget > 0.0 {
                default_budget
            } else {
                cap_thinking_budget(model, 24_576.0)
            };
            // An injected budget keeps at most half of the output cap, but
            // never less than the tier's documented minimum.
            if let Some(output) = output_cap.filter(|output| *output > 0.0 && budget >= *output) {
                let minimum = if lower.contains("flash-lite") {
                    512.0
                } else if lower.contains("pro") {
                    128.0
                } else {
                    0.0
                };
                budget = budget.min((output / 2.0).floor().max(minimum));
            }
            config = Some(with_budget(budget, true));
        }
    }
    if let Some(level) = level {
        let mut merged = match config.take() {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        merged.insert("thinkingLevel".to_owned(), Value::String(level));
        config = Some(Value::Object(merged));
    }
    config
}

/// What the translator reads by index; anything else the legacy throws on.
fn validate_messages(messages: &[Value]) -> Result<(), ()> {
    for message in messages {
        let message = message.as_object().ok_or(())?;
        if message
            .get("tool_call_id")
            .is_some_and(|id| !id.is_null() && !id.is_string())
        {
            return Err(());
        }
        if let Some(Value::Array(content)) = message.get("content") {
            if content.iter().any(Value::is_null) {
                return Err(());
            }
        }
        match message.get("tool_calls") {
            None | Some(Value::Null) => {}
            Some(Value::Array(calls)) => {
                for call in calls {
                    let call = call.as_object().ok_or(())?;
                    if call
                        .get("id")
                        .is_some_and(|id| !id.is_null() && !id.is_string())
                    {
                        return Err(());
                    }
                }
            }
            Some(_) => return Err(()),
        }
    }
    Ok(())
}

/// Legacy `fixToolPairs`: a tool call that is not the last message and has no
/// result is dropped, and so is a result whose call is gone.
fn fix_tool_pairs(messages: &[Value]) -> Vec<Value> {
    let mut results = HashSet::new();
    for message in messages {
        match role(message) {
            "tool" => {
                if let Some(id) = id_str(message.get("tool_call_id")) {
                    results.insert(id.to_owned());
                }
            }
            "user" => {
                for block in blocks(message) {
                    if let Some(id) = id_str(block.get("tool_use_id"))
                        .filter(|_| block_type(block) == Some("tool_result"))
                    {
                        results.insert(id.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    let last = messages.len().saturating_sub(1);
    let filtered: Vec<Value> = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let mut next = message.clone();
            if role(message) != "assistant" || index == last {
                return next;
            }
            if let Some(calls) = next.get_mut("tool_calls").and_then(Value::as_array_mut) {
                calls.retain(|call| id_str(call.get("id")).is_none_or(|id| results.contains(id)));
            }
            if let Some(content) = next.get_mut("content").and_then(Value::as_array_mut) {
                content.retain(|block| {
                    block_type(block) != Some("tool_use")
                        || id_str(block.get("id")).is_none_or(|id| results.contains(id))
                });
            }
            next
        })
        .collect();
    let mut calls = HashSet::new();
    for message in &filtered {
        if role(message) != "assistant" {
            continue;
        }
        for call in tool_calls(message) {
            if let Some(id) = id_str(call.get("id")) {
                calls.insert(id.to_owned());
            }
        }
        for block in blocks(message) {
            if let Some(id) =
                id_str(block.get("id")).filter(|_| block_type(block) == Some("tool_use"))
            {
                calls.insert(id.to_owned());
            }
        }
    }
    filtered
        .into_iter()
        .filter_map(|mut message| {
            let kind = role(&message).to_owned();
            match kind.as_str() {
                "tool" => {
                    if id_str(message.get("tool_call_id")).is_some_and(|id| !calls.contains(id)) {
                        return None;
                    }
                }
                "user" => {
                    if let Some(content) = message.get_mut("content").and_then(Value::as_array_mut)
                    {
                        let before = content.len();
                        content.retain(|block| {
                            block_type(block) != Some("tool_result")
                                || id_str(block.get("tool_use_id"))
                                    .is_none_or(|id| calls.contains(id))
                        });
                        if content.len() != before && content.is_empty() {
                            return None;
                        }
                    }
                }
                "assistant" => {
                    let has_content = match message.get("content") {
                        Some(Value::String(text)) => !text.trim().is_empty(),
                        Some(Value::Array(items)) => !items.is_empty(),
                        _ => false,
                    };
                    let has_calls = !tool_calls(&message).is_empty();
                    if !has_content && !has_calls {
                        return None;
                    }
                }
                _ => {}
            }
            Some(message)
        })
        .collect()
}

fn tool_calls(message: &Value) -> &[Value] {
    message
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// The id and name of a function tool call that has both.
fn named_call(call: &Value) -> Option<(&str, &str)> {
    if block_type(call) != Some("function") {
        return None;
    }
    let id = id_str(call.get("id"))?;
    let name = id_str(field(call.get("function"), "name"))?;
    Some((id, name))
}

/// Legacy `extractTextContent`.
fn extract_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter(|item| block_type(item) == Some("text"))
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    }
}

/// `value.replace(/^data:[a-zA-Z0-9/+-]+;base64,/, "")`.
fn strip_data_prefix(value: &str) -> &str {
    let Some(rest) = value.strip_prefix("data:") else {
        return value;
    };
    let run = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'+' | b'-'))
        .count();
    if run == 0 {
        return value;
    }
    rest[run..].strip_prefix(";base64,").unwrap_or(value)
}

fn inline_data(mime: &str, data: &str) -> Value {
    json!({"inlineData": {"mimeType": mime, "data": data}})
}

/// Legacy `normalizeAudioMimeType`.
fn audio_mime(format: Option<&Value>) -> String {
    let format = format
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|format| !format.is_empty())
        .map_or_else(|| "wav".to_owned(), str::to_lowercase);
    if format == "mp3" {
        "audio/mpeg".to_owned()
    } else {
        format!("audio/{format}")
    }
}

/// The mime type and payload of a `data:` URI.
fn data_uri(value: &str) -> Option<(&str, &str)> {
    let (header, payload) = value.strip_prefix("data:")?.split_once(',')?;
    Some((header.split(';').next().unwrap_or_default(), payload))
}

/// Legacy `convertOpenAIContentToParts`.
fn content_parts(content: Option<&Value>) -> Vec<Value> {
    let mut parts = Vec::new();
    let items = match content {
        Some(Value::String(text)) => {
            parts.push(json!({"text": text}));
            return parts;
        }
        Some(Value::Array(items)) => items,
        _ => return parts,
    };
    for item in items {
        match block_type(item) {
            Some("text") => parts.push(match item.get("text") {
                Some(text) => json!({"text": text}),
                None => json!({}),
            }),
            Some("input_audio" | "audio") => {
                let audio = first_truthy([item.get("input_audio"), item.get("audio")]);
                if let Some(data) = id_str(field(audio, "data")) {
                    parts.push(inline_data(
                        &audio_mime(field(audio, "format")),
                        strip_data_prefix(data),
                    ));
                }
            }
            Some("audio_url") => {
                let url = field(item.get("audio_url"), "url")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some((mime, payload)) = data_uri(url) {
                    let mime = if mime.is_empty() { "audio/wav" } else { mime };
                    parts.push(inline_data(mime, payload));
                }
            }
            _ => {
                if let Some(part) = media_part(item) {
                    parts.push(part);
                }
            }
        }
    }
    parts
}

/// The part of an image, file or document block (the legacy fallthrough of
/// `convertOpenAIContentToParts`).
fn media_part(item: &Value) -> Option<Value> {
    let fallback = || "application/pdf".to_owned();
    // Gemini inline data placed in an OpenAI content array.
    let inline = first_truthy([item.get("inline_data"), item.get("inlineData")]);
    if let Some(data) = first_truthy([field(inline, "data")]) {
        let mime = first_truthy([field(inline, "mime_type"), field(inline, "mimeType")])
            .map_or_else(fallback, js_string);
        return Some(inline_data(&mime, strip_data_prefix(&js_string(data))));
    }
    // Claude-style source blocks.
    let source = item.get("source");
    let base64 = field(source, "type").and_then(Value::as_str) == Some("base64");
    if let Some(data) = first_truthy([field(source, "data")]).filter(|_| base64) {
        let mime = first_truthy([field(source, "media_type")]).map_or_else(fallback, js_string);
        return Some(inline_data(&mime, strip_data_prefix(&js_string(data))));
    }
    // Raw data strings, a data URI naming its own type.
    let file = item.get("file");
    let document = item.get("document");
    let raw = first_truthy([
        item.get("data"),
        item.get("file_data"),
        field(file, "data"),
        field(file, "file_data"),
        field(document, "data"),
        field(document, "file_data"),
    ])
    .and_then(Value::as_str)
    .filter(|raw| !raw.starts_with("http"));
    if let Some(raw) = raw {
        let named = first_truthy([
            item.get("mime_type"),
            item.get("media_type"),
            field(file, "mime_type"),
            field(document, "mime_type"),
        ])
        .map_or_else(fallback, js_string);
        let mime = data_uri(raw)
            .map(|(mime, _)| mime)
            .filter(|mime| !mime.is_empty())
            .map_or(named, str::to_owned);
        return Some(inline_data(&mime, strip_data_prefix(raw)));
    }
    // Data URIs and remote URLs.
    let location = first_truthy([
        item.get("file_url").filter(|value| value.is_string()),
        item.get("image").filter(|value| value.is_string()),
        field(item.get("image_url"), "url"),
        field(item.get("image"), "url"),
        field(item.get("file_url"), "url"),
        field(file, "url"),
        field(document, "url"),
    ])
    .and_then(Value::as_str)?;
    if location.starts_with("data:") {
        return data_uri(location).map(|(mime, payload)| inline_data(mime, payload));
    }
    let scheme: String = location.chars().take(8).collect::<String>().to_lowercase();
    if scheme.starts_with("http://") || scheme.starts_with("https://") {
        return Some(json!({"fileData": {"fileUri": location, "mimeType": "image/*"}}));
    }
    None
}

/// Legacy `convertOpenAIToolChoiceToGemini`.
fn tool_choice(choice: Option<&Value>) -> Value {
    let mode = |mode: &str| json!({"mode": mode});
    match choice {
        Some(Value::String(choice)) => match choice.as_str() {
            "none" => mode("NONE"),
            "required" | "any" => mode("ANY"),
            _ => mode("VALIDATED"),
        },
        Some(Value::Object(choice)) => {
            let kind = choice.get("type").and_then(Value::as_str);
            let name = first_truthy([field(choice.get("function"), "name")]);
            match (kind, name) {
                (Some("function"), Some(name)) => {
                    json!({"mode": "ANY", "allowedFunctionNames": [name]})
                }
                (Some("none"), _) => mode("NONE"),
                (Some("required" | "any"), _) => mode("ANY"),
                _ => mode("VALIDATED"),
            }
        }
        _ => mode("VALIDATED"),
    }
}

fn is_schema_node(record: &Map<String, Value>) -> bool {
    record
        .keys()
        .any(|key| key.starts_with("x-") || SCHEMA_NODE_KEYS.contains(&key.as_str()))
        || record
            .get("type")
            .is_some_and(|kind| kind.is_string() || kind.is_array())
        || record.contains_key("properties")
        || record.get("required").is_some_and(Value::is_array)
        || [
            "items",
            "prefixItems",
            "anyOf",
            "oneOf",
            "allOf",
            "not",
            "$ref",
            "enum",
            "const",
        ]
        .iter()
        .any(|key| record.contains_key(*key))
}

/// Legacy `promoteBooleanRequired`.
fn promote_boolean_required(record: &mut Map<String, Value>) {
    let mut required: Vec<String> = record
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let Some(properties) = record
        .get_mut("properties")
        .and_then(Value::as_object_mut)
        .filter(|properties| !properties.is_empty())
    else {
        return;
    };
    for (name, schema) in properties.iter_mut() {
        let Some(child) = schema.as_object_mut() else {
            continue;
        };
        if child.get("required") == Some(&Value::Bool(true)) && !required.contains(name) {
            required.push(name.clone());
        }
        if child.get("required").is_some_and(|value| !value.is_array()) {
            child.remove("required");
        }
    }
    if !required.is_empty() {
        record.insert("required".to_owned(), json!(required));
    } else if record
        .get("required")
        .is_some_and(|value| !value.is_array())
    {
        record.remove("required");
    }
}

/// Legacy `normalizeMalformedSchemaObjects`: a bare property map becomes an
/// object schema and a boolean `required` moves to its parent.
fn normalize_malformed(value: &mut Value, parent: Option<&str>) {
    match value {
        Value::Array(items) => {
            for item in items {
                normalize_malformed(item, parent);
            }
        }
        Value::Object(record) => {
            let bare = parent.is_none_or(|key| !SCHEMA_MAP_KEYS.contains(&key))
                && !record.is_empty()
                && !is_schema_node(record)
                && record.values().all(Value::is_object);
            if bare {
                let properties = std::mem::take(record);
                record.insert("type".to_owned(), json!("object"));
                record.insert("properties".to_owned(), Value::Object(properties));
            }
            promote_boolean_required(record);
            for (key, child) in record.iter_mut() {
                normalize_malformed(child, Some(key.as_str()));
            }
        }
        _ => {}
    }
}

/// Visit every schema node: the legacy `forEachSubschema` recursion, in which
/// a map of schemas (`properties`) is not a node itself.
fn walk(value: &mut Value, visit: &dyn Fn(&mut Map<String, Value>)) {
    match value {
        Value::Array(items) => {
            for item in items {
                walk(item, visit);
            }
        }
        Value::Object(record) => {
            visit(record);
            for (key, child) in record.iter_mut() {
                if SCHEMA_MAP_KEYS.contains(&key.as_str()) && child.is_object() {
                    let schemas = child
                        .as_object_mut()
                        .into_iter()
                        .flat_map(|map| map.values_mut());
                    for schema in schemas {
                        walk(schema, visit);
                    }
                } else {
                    walk(child, visit);
                }
            }
        }
        _ => {}
    }
}

/// The nodes one schema may expand to while its references are inlined.
const SCHEMA_NODE_BUDGET: usize = 200_000;

/// Legacy `resolveLocalReference`: the value a `#/...` JSON pointer names.
fn resolve_reference<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let mut current = root;
    for segment in reference.strip_prefix("#/")?.split('/') {
        if segment.is_empty() {
            continue;
        }
        let segment = segment.replace("~1", "/").replace("~0", "~");
        current = current.as_object()?.get(&segment)?;
    }
    Some(current)
}

/// Legacy `inlineLocalSchemaRefs`: a `$ref` into `$defs` or `definitions`
/// becomes the schema it names, its sibling keys winning; a reference that is
/// already being expanded is dropped.
fn inline_references(
    node: &Value,
    root: &Value,
    active: &mut Vec<String>,
    budget: &mut usize,
) -> Result<Value, ()> {
    *budget = budget.checked_sub(1).ok_or(())?;
    let record = match node {
        Value::Array(items) => {
            return items
                .iter()
                .map(|item| inline_references(item, root, active, budget))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array);
        }
        Value::Object(record) => record,
        other => return Ok(other.clone()),
    };
    let reference = record
        .get("$ref")
        .and_then(Value::as_str)
        .filter(|reference| {
            reference.starts_with("#/$defs/") || reference.starts_with("#/definitions/")
        });
    let Some(reference) = reference else {
        let mut inlined = Map::new();
        for (key, value) in record {
            inlined.insert(key.clone(), inline_references(value, root, active, budget)?);
        }
        return Ok(Value::Object(inlined));
    };
    let mut rest = record.clone();
    rest.remove("$ref");
    let resolved = resolve_reference(root, reference)
        .filter(|resolved| resolved.is_object() || resolved.is_array())
        .filter(|_| !active.iter().any(|seen| seen == reference));
    let Some(resolved) = resolved else {
        return inline_references(&Value::Object(rest), root, active, budget);
    };
    active.push(reference.to_owned());
    let expanded = inline_references(resolved, root, active, budget);
    active.pop();
    let mut merged = match expanded? {
        Value::Object(expanded) => expanded,
        _ => Map::new(),
    };
    merged.extend(rest);
    inline_references(&Value::Object(merged), root, active, budget)
}

/// Legacy `preserveNullable`: a null in a type list or union branch is
/// recorded as `nullable` before the union is flattened.
fn preserve_nullable(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(preserve_nullable),
        Value::Object(record) => {
            let null_branch = |key: &str| {
                record
                    .get(key)
                    .and_then(Value::as_array)
                    .is_some_and(|branches| {
                        branches.iter().any(|branch| {
                            truthy(Some(branch))
                                && branch.get("type").and_then(Value::as_str) == Some("null")
                        })
                    })
            };
            let nullable = record
                .get("type")
                .and_then(Value::as_array)
                .is_some_and(|types| types.iter().any(|kind| kind.as_str() == Some("null")))
                || null_branch("anyOf")
                || null_branch("oneOf");
            if nullable {
                record.insert("nullable".to_owned(), json!(true));
            }
            record.values_mut().for_each(preserve_nullable);
        }
        _ => {}
    }
}

/// Legacy `flattenAnyOfOneOf` selection: of the branches that are not null,
/// the first object, else the first array, else the first typed one.
fn union_branch(branches: &[Value]) -> Option<Value> {
    let score = |branch: &Value| {
        let kind = branch.get("type");
        if kind.and_then(Value::as_str) == Some("object") || truthy(branch.get("properties")) {
            3
        } else if kind.and_then(Value::as_str) == Some("array") || truthy(branch.get("items")) {
            2
        } else if truthy(kind) && kind.and_then(Value::as_str) != Some("null") {
            1
        } else {
            0
        }
    };
    let mut best: Option<(&Value, i32)> = None;
    for branch in branches {
        if !truthy(Some(branch)) || branch.get("type").and_then(Value::as_str) == Some("null") {
            continue;
        }
        let points = score(branch);
        if best.is_none_or(|(_, top)| points > top) {
            best = Some((branch, points));
        }
    }
    best.map(|(branch, _)| branch.clone())
}

/// Legacy `cleanJSONSchemaForAntigravity`; `nullable` is the response-schema
/// variant, which keeps a union's nullability.
fn clean_schema(schema: Value, nullable: bool) -> Result<Value, ()> {
    if !schema.is_object() && !schema.is_array() {
        return Ok(schema);
    }
    let mut budget = SCHEMA_NODE_BUDGET;
    let mut schema = inline_references(&schema, &schema, &mut Vec::new(), &mut budget)?;
    normalize_malformed(&mut schema, None);
    // const to enum.
    walk(&mut schema, &|record| {
        let constant = if truthy(record.get("enum")) {
            None
        } else {
            record.remove("const")
        };
        if let Some(value) = constant {
            record.insert("enum".to_owned(), json!([value]));
        }
    });
    // Enum values are strings; a numeric type takes no enum.
    walk(&mut schema, &|record| {
        let numeric = matches!(
            record.get("type").and_then(Value::as_str),
            Some("integer" | "number")
        );
        let Some(values) = record.get("enum").and_then(Value::as_array) else {
            return;
        };
        if numeric {
            record.remove("enum");
            return;
        }
        let strings = values
            .iter()
            .map(|value| Value::String(js_string(value)))
            .collect();
        record.insert("enum".to_owned(), Value::Array(strings));
        if !truthy(record.get("type")) {
            record.insert("type".to_owned(), json!("string"));
        }
    });
    if nullable {
        preserve_nullable(&mut schema);
    }
    // allOf members merge their properties and required names.
    walk(&mut schema, &|record| {
        let Some(Value::Array(members)) = record.get("allOf") else {
            return;
        };
        let mut properties = Map::new();
        let mut has_properties = false;
        let mut required: Vec<String> = Vec::new();
        let mut has_required = false;
        for member in members {
            let found = member
                .get("properties")
                .and_then(Value::as_object)
                .filter(|found| !found.is_empty());
            if let Some(found) = found {
                has_properties = true;
                properties.extend(found.clone());
            }
            if let Some(names) = member.get("required").and_then(Value::as_array) {
                has_required = true;
                for name in names.iter().filter_map(Value::as_str) {
                    if !required.iter().any(|known| known == name) {
                        required.push(name.to_owned());
                    }
                }
            }
        }
        record.remove("allOf");
        if has_properties {
            let mut next = match record.remove("properties") {
                Some(Value::Object(existing)) => existing,
                _ => Map::new(),
            };
            next.extend(properties);
            record.insert("properties".to_owned(), Value::Object(next));
        }
        if has_required {
            let mut next: Vec<Value> = match record.remove("required") {
                Some(Value::Array(existing)) => {
                    existing.into_iter().filter(Value::is_string).collect()
                }
                _ => Vec::new(),
            };
            next.extend(required.into_iter().map(Value::String));
            record.insert("required".to_owned(), Value::Array(next));
        }
    });
    // A union keeps one branch.
    walk(&mut schema, &|record| {
        for key in ["anyOf", "oneOf"] {
            let selected = record
                .get(key)
                .and_then(Value::as_array)
                .and_then(|branches| union_branch(branches.as_slice()));
            let Some(selected) = selected else {
                continue;
            };
            record.remove(key);
            if let Value::Object(selected) = selected {
                record.extend(selected);
            }
        }
    });
    // A type list keeps its first type that is not null.
    walk(&mut schema, &|record| {
        let Some(types) = record.get("type").and_then(Value::as_array) else {
            return;
        };
        let first = types
            .iter()
            .find(|kind| kind.as_str() != Some("null"))
            .cloned()
            .unwrap_or_else(|| json!("string"));
        record.insert("type".to_owned(), first);
    });
    // Protobuf-flavored type names.
    walk(&mut schema, &|record| {
        let Some(kind) = record.get("type").and_then(Value::as_str) else {
            return;
        };
        let lower = kind.to_lowercase();
        let next = match lower.as_str() {
            "float" | "double" => "number",
            "int" | "int32" | "int64" | "uint" | "uint32" | "uint64" => "integer",
            "bool" => "boolean",
            "dict" | "map" => "object",
            "list" | "set" => "array",
            "string" | "number" | "integer" | "boolean" | "array" | "object" => lower.as_str(),
            _ if record.contains_key("properties") => "object",
            _ if record.contains_key("items") => "array",
            _ => "string",
        }
        .to_owned();
        record.insert("type".to_owned(), Value::String(next));
    });
    walk(&mut schema, &|record| {
        record.remove("additionalProperties");
    });
    walk(&mut schema, &|record| {
        record.retain(|key, _| {
            !(UNSUPPORTED_SCHEMA_KEYS.contains(&key.as_str())
                || key.starts_with("x-")
                || key.starts_with('~'))
        });
    });
    // `required` names known properties, once each.
    walk(&mut schema, &|record| {
        if !truthy(record.get("properties")) {
            return;
        }
        let Some(required) = record.get("required").and_then(Value::as_array) else {
            return;
        };
        let properties = record.get("properties").and_then(Value::as_object);
        let mut valid: Vec<Value> = Vec::new();
        for name in required {
            let known = name
                .as_str()
                .is_some_and(|name| properties.is_some_and(|map| map.contains_key(name)));
            if known && !valid.contains(name) {
                valid.push(name.clone());
            }
        }
        if valid.is_empty() {
            record.remove("required");
        } else {
            record.insert("required".to_owned(), Value::Array(valid));
        }
    });
    // An object schema without properties takes the placeholder.
    walk(&mut schema, &|record| {
        if record.get("type").and_then(Value::as_str) != Some("object") {
            return;
        }
        let empty = !truthy(record.get("properties"))
            || record
                .get("properties")
                .and_then(Value::as_object)
                .is_none_or(Map::is_empty);
        if empty {
            record.insert(
                "properties".to_owned(),
                json!({"reason": {"type": "string", "description": "Brief explanation of why you are calling this tool"}}),
            );
            record.insert("required".to_owned(), json!(["reason"]));
        }
    });
    walk(&mut schema, &|record| {
        if !truthy(record.get("type"))
            && (record.contains_key("properties") || record.contains_key("required"))
        {
            record.insert("type".to_owned(), json!("object"));
        }
    });
    walk(&mut schema, &|record| {
        if record.get("type").and_then(Value::as_str) == Some("array")
            && !truthy(record.get("items"))
        {
            record.insert("items".to_owned(), json!({"type": "string"}));
        }
    });
    Ok(schema)
}

/// Legacy `toGeminiParametersSchema`: the parameters root is an object schema.
fn parameters_schema(raw: Option<&Value>) -> Value {
    let Some(record) = raw.and_then(Value::as_object) else {
        return json!({"type": "object", "properties": {}});
    };
    let mut next = record.clone();
    if record.get("type").and_then(Value::as_str) != Some("object") {
        next.insert("type".to_owned(), json!("object"));
        if record
            .get("properties")
            .is_none_or(|properties| !properties.is_object())
        {
            next.insert("properties".to_owned(), json!({}));
        }
    }
    Value::Object(next)
}

/// Legacy `toGeminiGoogleSearchTool`.
fn google_search_tool(tool: &Map<String, Value>) -> Option<Value> {
    for key in ["googleSearch", "google_search"] {
        if let Some(value) = tool.get(key) {
            let options = if value.is_object() {
                value.clone()
            } else {
                json!({})
            };
            return Some(json!({"googleSearch": options}));
        }
    }
    matches!(
        tool.get("type").and_then(Value::as_str),
        Some("googleSearch" | "google_search" | "web_search" | "web_search_preview")
    )
    .then(|| json!({"googleSearch": {}}))
}

/// Legacy `buildGeminiTools`.
fn build_tools(tools: &[Value], names: &mut ToolNames) -> Result<Option<Vec<Value>>, ()> {
    let mut declarations = Vec::new();
    let mut seen = HashSet::new();
    let mut search = None;
    let mut declare = |name: Option<&Value>,
                       description: Option<&Value>,
                       parameters: Option<&Value>|
     -> Result<(), ()> {
        let Some(name) = name
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
        else {
            return Ok(());
        };
        let sanitized = names.sanitize(name)?;
        if !seen.insert(sanitized.clone()) {
            return Ok(());
        }
        let schema = clean_schema(parameters_schema(parameters), false)?;
        declarations.push(json!({
            "name": sanitized,
            "description": description.and_then(Value::as_str).unwrap_or_default(),
            "parameters": schema,
        }));
        Ok(())
    };
    for tool in tools {
        let Some(tool) = tool.as_object() else {
            continue;
        };
        if let Some(found) = google_search_tool(tool) {
            search = Some(found);
            continue;
        }
        if let Some(functions) = tool.get("functionDeclarations").and_then(Value::as_array) {
            for function in functions {
                if function.is_object() {
                    declare(
                        function.get("name"),
                        function.get("description"),
                        function.get("parameters"),
                    )?;
                }
            }
            continue;
        }
        if tool
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| !name.trim().is_empty())
        {
            declare(
                tool.get("name"),
                tool.get("description"),
                tool.get("input_schema"),
            )?;
            continue;
        }
        let function = tool.get("function").filter(|function| function.is_object());
        if let Some(function) =
            function.filter(|_| tool.get("type").and_then(Value::as_str) == Some("function"))
        {
            declare(
                function.get("name"),
                function.get("description"),
                function.get("parameters"),
            )?;
        }
    }
    if let Some(search) = search {
        return Ok(Some(vec![search]));
    }
    if declarations.is_empty() {
        return Ok(None);
    }
    Ok(Some(vec![json!({"functionDeclarations": declarations})]))
}

/// The id-less tool name the legacy derives from a call id.
fn derived_tool_name(id: &str) -> String {
    let parts: Vec<&str> = id.split('-').collect();
    if parts.len() > 2 {
        parts[..parts.len() - 2].join("-")
    } else {
        id.to_owned()
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct RequestOptions {
    /// Vertex's function call and response messages have no `id` field.
    pub(crate) strip_function_call_id: bool,
}

/// A translated request and the tool names it renamed.
pub(crate) struct Translated {
    pub(crate) body: Value,
    pub(crate) tool_names: ToolNames,
}

/// Legacy `openaiToGeminiRequest`: an OpenAI chat body as a Gemini
/// `generateContent` body for `model`.
pub(crate) fn request(
    input: &Value,
    model: &str,
    options: RequestOptions,
) -> Result<Translated, ()> {
    let body = input.as_object().ok_or(())?;
    let mut names = ToolNames::default();
    let mut config = Map::new();
    for (source, target) in [
        ("temperature", "temperature"),
        ("top_p", "topP"),
        ("top_k", "topK"),
    ] {
        if let Some(value) = body.get(source) {
            config.insert(target.to_owned(), value.clone());
        }
    }
    if let Some(stop) = body.get("stop") {
        let stops = if stop.is_array() {
            stop.clone()
        } else {
            json!([stop])
        };
        config.insert("stopSequences".to_owned(), stops);
    }
    let requested =
        nullish(body.get("max_tokens"), body.get("max_completion_tokens")).and_then(Value::as_f64);
    let output_cap = crate::model_specs::cap_max_output_tokens(model, requested);
    if let Some(cap) = output_cap {
        config.insert("maxOutputTokens".to_owned(), number(cap));
    }
    if let Some(thinking) = thinking_config(body, model, output_cap) {
        config.insert("thinkingConfig".to_owned(), thinking);
    }

    let messages = match body.get("messages") {
        Some(Value::Array(messages)) => {
            validate_messages(messages)?;
            fix_tool_pairs(messages)
        }
        _ => Vec::new(),
    };
    let mut call_names: HashMap<&str, &str> = HashMap::new();
    let mut responses: HashMap<&str, Option<&Value>> = HashMap::new();
    for message in &messages {
        match role(message) {
            "assistant" => call_names.extend(tool_calls(message).iter().filter_map(named_call)),
            "tool" => {
                if let Some(id) = id_str(message.get("tool_call_id")) {
                    responses.insert(id, message.get("content"));
                }
            }
            _ => {}
        }
    }

    let mut contents: Vec<(&'static str, Vec<Value>)> = Vec::new();
    let mut system_parts = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let content = message.get("content");
        match role(message) {
            "system" if messages.len() > 1 => {
                let text = extract_text(content);
                if !text.is_empty() {
                    system_parts.push(json!({"text": text}));
                }
            }
            "user" | "system" => {
                let parts = content_parts(content);
                if !parts.is_empty() {
                    contents.push(("user", parts));
                }
            }
            "assistant" => {
                let mut parts = Vec::new();
                if truthy(message.get("reasoning_content")) {
                    parts.push(json!({"thought": true, "text": message.get("reasoning_content")}));
                }
                if truthy(content) {
                    let text = extract_text(content);
                    if !text.is_empty() {
                        parts.push(json!({"text": text}));
                    }
                }
                let Some(calls) = message.get("tool_calls").and_then(Value::as_array) else {
                    if !parts.is_empty() {
                        contents.push(("model", parts));
                    }
                    continue;
                };
                let mut ids: Vec<&str> = Vec::new();
                for call in calls {
                    if block_type(call) != Some("function") {
                        continue;
                    }
                    let Some(function) = first_truthy([call.get("function")]) else {
                        continue;
                    };
                    let id = call.get("id").and_then(Value::as_str).ok_or(())?;
                    let name = function.get("name").and_then(Value::as_str).ok_or(())?;
                    let arguments = match function.get("arguments") {
                        None | Some(Value::Null) => "{}",
                        Some(Value::String(text)) if text.is_empty() => "{}",
                        Some(Value::String(text)) => text.as_str(),
                        Some(_) => return Err(()),
                    };
                    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
                    let sanitized = names.sanitize(name)?;
                    let mut part = json!({"name": sanitized, "args": args});
                    if !options.strip_function_call_id {
                        part["id"] = json!(id);
                    }
                    parts.push(json!({"functionCall": part}));
                    ids.push(id);
                }
                if !parts.is_empty() {
                    contents.push(("model", parts));
                }
                // The results of this turn follow it; an id reused later
                // must not answer an earlier call.
                let mut turn: HashMap<&str, Option<&Value>> = HashMap::new();
                for later in &messages[index + 1..] {
                    match role(later) {
                        "assistant" | "user" => break,
                        "tool" => {
                            if let Some(id) = id_str(later.get("tool_call_id")) {
                                turn.insert(id, later.get("content"));
                            }
                        }
                        _ => {}
                    }
                }
                let turn_names: HashMap<&str, &str> = calls.iter().filter_map(named_call).collect();
                let mut tool_parts = Vec::new();
                for id in ids {
                    let response = turn
                        .get(id)
                        .copied()
                        .flatten()
                        .or_else(|| responses.get(id).copied().flatten());
                    let Some(response) = response else {
                        continue;
                    };
                    let name = turn_names
                        .get(id)
                        .or_else(|| call_names.get(id))
                        .map_or_else(|| derived_tool_name(id), |name| (*name).to_owned());
                    let sanitized = names.sanitize(&name)?;
                    let mut part = json!({
                        "name": sanitized,
                        "response": {"result": response},
                    });
                    if !options.strip_function_call_id {
                        part["id"] = json!(id);
                    }
                    tool_parts.push(json!({"functionResponse": part}));
                }
                if !tool_parts.is_empty() {
                    contents.push(("user", tool_parts));
                }
            }
            _ => {}
        }
    }
    // Gemini refuses consecutive turns of one role, and a history that opens
    // with a function call.
    let mut merged: Vec<(&'static str, Vec<Value>)> = Vec::new();
    for (role, mut parts) in contents {
        match merged.last_mut() {
            Some((last, existing)) if *last == role => existing.append(&mut parts),
            _ => merged.push((role, parts)),
        }
    }
    if merged.first().is_some_and(|(role, parts)| {
        *role == "model" && parts.iter().any(|part| part.get("functionCall").is_some())
    }) {
        merged.insert(
            0,
            (
                "user",
                vec![json!({"text": "(continuing the conversation)"})],
            ),
        );
    }

    let mut result = Map::new();
    result.insert("model".to_owned(), json!(model));
    result.insert(
        "contents".to_owned(),
        Value::Array(
            merged
                .into_iter()
                .map(|(role, parts)| json!({"role": role, "parts": parts}))
                .collect(),
        ),
    );
    result.insert(
        "safetySettings".to_owned(),
        first_truthy([body.get("safetySettings")]).map_or_else(
            || {
                json!([
                    {"category": "HARM_CATEGORY_HATE_SPEECH", "threshold": "OFF"},
                    {"category": "HARM_CATEGORY_DANGEROUS_CONTENT", "threshold": "OFF"},
                    {"category": "HARM_CATEGORY_SEXUALLY_EXPLICIT", "threshold": "OFF"},
                    {"category": "HARM_CATEGORY_HARASSMENT", "threshold": "OFF"},
                ])
            },
            Value::clone,
        ),
    );
    if let Some(cached) = first_truthy([body.get("cachedContent")]) {
        result.insert("cachedContent".to_owned(), cached.clone());
    }
    if !system_parts.is_empty() {
        result.insert(
            "systemInstruction".to_owned(),
            json!({"role": "system", "parts": system_parts}),
        );
    }

    let tools = match body.get("tools") {
        None | Some(Value::Null) => None,
        Some(Value::Array(tools)) => Some(tools),
        Some(_) => return Err(()),
    };
    let declared = match tools {
        Some(tools) => build_tools(tools, &mut names)?,
        None => None,
    };
    let search_function = tools.is_some_and(|tools| {
        tools.iter().any(|tool| {
            block_type(tool) == Some("function")
                && matches!(
                    field(tool.get("function"), "name").and_then(Value::as_str),
                    Some("google_search" | "googleSearch")
                )
        })
    });
    match declared {
        Some(mut list) => {
            if search_function {
                list.push(json!({"googleSearch": {}}));
            }
            result.insert("tools".to_owned(), Value::Array(list));
            result.insert(
                "toolConfig".to_owned(),
                json!({"functionCallingConfig": tool_choice(body.get("tool_choice"))}),
            );
        }
        None if search_function => {
            result.insert("tools".to_owned(), json!([{"googleSearch": {}}]));
        }
        None => {}
    }

    if let Some(format) = first_truthy([body.get("response_format")]) {
        let wrapper = first_truthy([format.get("json_schema")]);
        match (block_type(format), wrapper) {
            (Some("json_schema"), Some(wrapper)) => {
                config.insert("responseMimeType".to_owned(), json!("application/json"));
                let schema = first_truthy([wrapper.get("schema")]).unwrap_or(wrapper);
                if schema.is_object() || schema.is_array() {
                    let cleaned = clean_schema(schema.clone(), true)?;
                    config.insert("responseSchema".to_owned(), cleaned);
                }
            }
            (Some("json_object"), _) => {
                config.insert("responseMimeType".to_owned(), json!("application/json"));
            }
            (Some("text"), _) => {
                config.insert("responseMimeType".to_owned(), json!("text/plain"));
            }
            _ => {}
        }
    }
    result.insert("generationConfig".to_owned(), Value::Object(config));
    Ok(Translated {
        body: Value::Object(result),
        tool_names: names,
    })
}

/// The tool names `request` renames for this body, for the answer.
pub(crate) fn tool_names(input: &Value, model: &str) -> ToolNames {
    request(input, model, RequestOptions::default())
        .map(|translated| translated.tool_names)
        .unwrap_or_default()
}

/// Legacy `normalizeOpenAICompatibleFinishReasonString`.
fn finish_reason(value: Option<&Value>) -> String {
    let Some(value) = value.and_then(Value::as_str) else {
        return "stop".to_owned();
    };
    let lower = value.to_lowercase();
    match lower.as_str() {
        "" => "stop",
        "stop" | "length" | "tool_calls" | "content_filter" | "function_call" => lower.as_str(),
        "max_tokens" | "model_context_window_exceeded" => "length",
        "safety" | "recitation" | "blocklist" | "prohibited_content" | "content_filtered"
        | "policy_violation" | "malformed_response" | "refusal" => "content_filter",
        "end_turn" | "stop_sequence" | "pause_turn" => "stop",
        "tool_use" => "tool_calls",
        _ => lower.as_str(),
    }
    .to_owned()
}

/// Legacy `normalizeToolCallArgs` over `args || {}`.
fn call_arguments(args: Option<&Value>) -> Value {
    match first_truthy([args]) {
        None => json!({}),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(text.clone()))
            } else {
                Value::String(text.clone())
            }
        }
        Some(args) => args.clone(),
    }
}

fn count(usage: &Map<String, Value>, key: &str) -> f64 {
    usage.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// The usage of a streamed answer: a missing candidates count is what is
/// left of the total, and the thoughts count as completion tokens.
fn stream_usage(usage: &Map<String, Value>) -> Value {
    let prompt = count(usage, "promptTokenCount");
    let thoughts = count(usage, "thoughtsTokenCount");
    let total = count(usage, "totalTokenCount");
    let mut candidates = count(usage, "candidatesTokenCount");
    if candidates == 0.0 && total > 0.0 {
        candidates = (total - prompt - thoughts).max(0.0);
    }
    usage_value(
        prompt,
        candidates + thoughts,
        total,
        count(usage, "cachedContentTokenCount"),
        thoughts,
    )
}

fn usage_value(prompt: f64, completion: f64, total: f64, cached: f64, thoughts: f64) -> Value {
    let mut value = json!({
        "prompt_tokens": number(prompt),
        "completion_tokens": number(completion),
        "total_tokens": number(total),
    });
    if cached > 0.0 {
        value["prompt_tokens_details"] = json!({"cached_tokens": number(cached)});
    }
    if thoughts > 0.0 {
        value["completion_tokens_details"] = json!({"reasoning_tokens": number(thoughts)});
    }
    value
}

/// Legacy `geminiToOpenAIResponse` state: one streamed answer.
pub(crate) struct StreamState {
    names: ToolNames,
    message_id: Option<String>,
    model: String,
    function_index: usize,
    tool_calls: usize,
    usage: Option<Value>,
    grounding_done: bool,
    finished: bool,
    clock: fn() -> u64,
}

impl StreamState {
    pub(crate) fn new(names: ToolNames) -> Self {
        Self::with_clock(names, now_ms)
    }

    fn with_clock(names: ToolNames, clock: fn() -> u64) -> Self {
        Self {
            names,
            message_id: None,
            model: String::new(),
            function_index: 0,
            tool_calls: 0,
            usage: None,
            grounding_done: false,
            finished: false,
            clock,
        }
    }

    fn chunk(&self, delta: Value, finish: Option<&str>) -> Value {
        json!({
            "id": format!("chatcmpl-{}", self.message_id.as_deref().unwrap_or_default()),
            "object": "chat.completion.chunk",
            "created": (self.clock)() / 1000,
            "model": self.model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        })
    }

    fn start(&mut self, response: &Value) {
        self.message_id = Some(
            id_str(response.get("responseId"))
                .map_or_else(|| format!("msg_{}", (self.clock)()), str::to_owned),
        );
        self.model = id_str(response.get("modelVersion"))
            .unwrap_or("gemini")
            .to_owned();
    }

    fn function_call(&mut self, call: &Value) -> Value {
        let raw = call.get("name").and_then(Value::as_str).unwrap_or_default();
        let name = self.names.restore(raw).to_owned();
        let index = self.function_index;
        self.function_index += 1;
        self.tool_calls += 1;
        let id = id_str(call.get("id")).map_or_else(
            || format!("{name}-{}-{index}", (self.clock)()),
            str::to_owned,
        );
        let arguments = call_arguments(call.get("args")).to_string();
        self.chunk(
            json!({"tool_calls": [{
                "id": id,
                "index": index,
                "type": "function",
                "function": {"name": name, "arguments": arguments},
            }]}),
            None,
        )
    }

    /// The chat completion chunks of one upstream chunk; the error is the
    /// message of an upstream `error` object.
    pub(crate) fn event(&mut self, chunk: &Value) -> Result<Vec<Value>, String> {
        let response = first_truthy([chunk.get("response")]).unwrap_or(chunk);
        let mut out = Vec::new();
        let candidate = response
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|candidates| first_truthy([candidates.first()]));
        let Some(candidate) = candidate else {
            let error = first_truthy([response.get("error"), chunk.get("error")])
                .filter(|error| error.is_object());
            if let Some(error) = error {
                return Err(error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Gemini upstream failure")
                    .to_owned());
            }
            if first_truthy([response.get("promptFeedback"), chunk.get("promptFeedback")]).is_none()
            {
                return Ok(out);
            }
            if self.message_id.is_none() {
                self.start(response);
                out.push(self.chunk(json!({"role": "assistant", "content": ""}), None));
            }
            out.push(self.chunk(json!({}), Some("content_filter")));
            return Ok(out);
        };
        if self.message_id.is_none() {
            self.start(response);
            self.function_index = 0;
            out.push(self.chunk(json!({"role": "assistant"}), None));
        }
        let parts = candidate
            .pointer("/content/parts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        for part in parts {
            let text = id_str(part.get("text"));
            let signed =
                first_truthy([part.get("thoughtSignature"), part.get("thought_signature")])
                    .is_some();
            let thought = part.get("thought") == Some(&Value::Bool(true));
            if let Some(text) = text {
                let delta = if thought {
                    json!({"reasoning_content": text})
                } else {
                    json!({"content": text})
                };
                out.push(self.chunk(delta, None));
            }
            if let Some(call) = first_truthy([part.get("functionCall")]) {
                let chunk = self.function_call(call);
                out.push(chunk);
            }
            if signed || thought {
                continue;
            }
            let inline = first_truthy([part.get("inlineData"), part.get("inline_data")]);
            if let Some(data) = first_truthy([field(inline, "data")]) {
                let mime = first_truthy([field(inline, "mimeType"), field(inline, "mime_type")])
                    .map_or_else(|| "image/png".to_owned(), js_string);
                let url = format!("data:{mime};base64,{}", js_string(data));
                out.push(self.chunk(
                    json!({"images": [{"type": "image_url", "image_url": {"url": url}}]}),
                    None,
                ));
            }
        }
        let grounding = first_truthy([
            candidate.get("groundingMetadata"),
            candidate.get("grounding_metadata"),
        ])
        .filter(|_| !self.grounding_done);
        if let Some(grounding) = grounding {
            let citations: Vec<Value> = first_truthy([
                grounding.get("groundingChunks"),
                grounding.get("grounding_chunks"),
            ])
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|chunk| first_truthy([chunk.get("web")]))
            .map(|web| {
                let mut citation = Map::new();
                if let Some(title) = web.get("title") {
                    citation.insert("title".to_owned(), title.clone());
                }
                if let Some(uri) = web.get("uri") {
                    citation.insert("url".to_owned(), uri.clone());
                }
                Value::Object(citation)
            })
            .collect();
            if !citations.is_empty() {
                out.push(self.chunk(json!({"citations": citations}), None));
                self.grounding_done = true;
            }
        }
        let usage = first_truthy([response.get("usageMetadata"), chunk.get("usageMetadata")])
            .and_then(Value::as_object);
        if let Some(usage) = usage {
            self.usage = Some(stream_usage(usage));
        }
        if let Some(reason) = first_truthy([candidate.get("finishReason")]) {
            // Gemini's own parser refused a tool call: the failure reaches
            // the client as one more tool call, so an agent loop sees it.
            let malformed = reason.as_str().is_some_and(|reason| {
                matches!(
                    reason.to_lowercase().as_str(),
                    "malformed_function_call" | "unexpected_tool_call"
                )
            });
            if malformed {
                let message = candidate
                    .get("finishMessage")
                    .filter(|message| message.is_string())
                    .cloned()
                    .unwrap_or(Value::Null);
                let call = json!({
                    "name": "malformed_tool_call",
                    "args": {"error": reason, "message": message},
                });
                let chunk = self.function_call(&call);
                out.push(chunk);
            }
            let mut finish = finish_reason(Some(reason));
            if (finish == "stop" || malformed) && self.tool_calls > 0 {
                finish = "tool_calls".to_owned();
            }
            out.push(self.last_chunk(&finish));
        }
        Ok(out)
    }

    fn last_chunk(&mut self, finish: &str) -> Value {
        let mut last = self.chunk(json!({}), Some(finish));
        if let Some(usage) = &self.usage {
            last["usage"] = usage.clone();
        }
        self.finished = true;
        last
    }

    /// The chunks owed when the upstream ends: a stream that never named a
    /// finish reason stops.
    fn end(&mut self) -> Vec<Value> {
        if self.finished {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.message_id.is_none() {
            self.start(&Value::Null);
            out.push(self.chunk(json!({"role": "assistant"}), None));
        }
        out.push(self.last_chunk("stop"));
        out
    }
}

type Source = Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>;

struct Translation {
    source: Source,
    buffer: Vec<u8>,
    pending: VecDeque<Bytes>,
    state: StreamState,
    ended: bool,
    done: bool,
}

impl Translation {
    /// One upstream frame; comments, keep-alives and frames that are not
    /// JSON are skipped as the legacy line reader skips them.
    fn frame(&mut self, frame: &[u8]) -> io::Result<()> {
        let Ok(event) = decode_frame(frame) else {
            return Ok(());
        };
        let chunks = self.state.event(&event).map_err(io::Error::other)?;
        self.publish(chunks);
        Ok(())
    }

    fn publish(&mut self, chunks: Vec<Value>) {
        for chunk in chunks {
            self.pending
                .push_back(Bytes::from(format!("data: {chunk}\n\n")));
        }
    }
}

/// Translate a Gemini `streamGenerateContent?alt=sse` answer into Chat
/// Completions SSE, the usage on the last chunk before `[DONE]`.
pub(crate) fn translate(
    response: reqwest::Response,
    names: ToolNames,
) -> impl Stream<Item = io::Result<Bytes>> {
    let translation = Translation {
        source: response.bytes_stream().boxed(),
        buffer: Vec::new(),
        pending: VecDeque::new(),
        state: StreamState::new(names),
        ended: false,
        done: false,
    };
    stream::try_unfold(translation, |mut translation| async move {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid Gemini stream");
        loop {
            if let Some(bytes) = translation.pending.pop_front() {
                return Ok(Some((bytes, translation)));
            }
            if translation.done {
                return Ok(None);
            }
            if translation.ended {
                let chunks = translation.state.end();
                translation.publish(chunks);
                translation
                    .pending
                    .push_back(Bytes::from_static(b"data: [DONE]\n\n"));
                translation.done = true;
                continue;
            }
            match translation.source.next().await {
                Some(Ok(bytes)) => {
                    if translation.buffer.len().saturating_add(bytes.len()) > MAX_BUFFER {
                        return Err(invalid());
                    }
                    translation.buffer.extend_from_slice(&bytes);
                    while let Some(end) = frame_end(&translation.buffer) {
                        let frame: Vec<u8> = translation.buffer.drain(..end).collect();
                        translation.frame(&frame)?;
                    }
                }
                Some(Err(_)) => return Err(io::Error::other("Gemini stream failed")),
                None => {
                    let rest = std::mem::take(&mut translation.buffer);
                    translation.frame(&rest)?;
                    translation.ended = true;
                }
            }
        }
    })
}

/// The Gemini branch of legacy `translateNonStreamingResponse`: one
/// `generateContent` answer as a chat completion.
pub(crate) fn response(bytes: &[u8], names: &ToolNames) -> Result<Value, ()> {
    if bytes.is_empty() {
        return Err(());
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| ())?;
    answer(&root, names, now_ms()).ok_or(())
}

fn answer(root: &Value, names: &ToolNames, now: u64) -> Option<Value> {
    let response = nullish(root.get("response"), Some(root))?;
    let candidates = response
        .get("candidates")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let usage = nullish(response.get("usageMetadata"), root.get("usageMetadata"))
        .and_then(Value::as_object)
        .filter(|usage| !usage.is_empty());
    let blocked = nullish(response.get("promptFeedback"), root.get("promptFeedback"))
        .and_then(Value::as_object)
        .is_some_and(|feedback| !feedback.is_empty());
    if candidates.is_empty() && !blocked {
        return None;
    }
    let created = response
        .get("createTime")
        .and_then(Value::as_str)
        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
        .map_or(now / 1000, |time| {
            u64::try_from(time.timestamp()).unwrap_or_default()
        });
    let choices: Vec<Value> = if candidates.is_empty() {
        vec![json!({
            "index": 0,
            "message": {"role": "assistant", "content": ""},
            "finish_reason": "content_filter",
        })]
    } else {
        candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| choice(index, candidate, names, now))
            .collect()
    };
    let mut result = json!({
        "id": format!(
            "chatcmpl-{}",
            response
                .get("responseId")
                .and_then(Value::as_str)
                .map_or_else(|| now.to_string(), str::to_owned)
        ),
        "object": "chat.completion",
        "created": created,
        "model": response
            .get("modelVersion")
            .and_then(Value::as_str)
            .unwrap_or("gemini"),
        "choices": choices,
    });
    if let Some(usage) = usage {
        let thoughts = count(usage, "thoughtsTokenCount");
        result["usage"] = usage_value(
            count(usage, "promptTokenCount"),
            count(usage, "candidatesTokenCount") + thoughts,
            count(usage, "totalTokenCount"),
            count(usage, "cachedContentTokenCount"),
            thoughts,
        );
    }
    Some(result)
}

fn choice(index: usize, candidate: &Value, names: &ToolNames, now: u64) -> Value {
    let mut text = String::new();
    let mut content = Vec::new();
    let mut calls = Vec::new();
    let mut reasoning = String::new();
    let parts = candidate
        .pointer("/content/parts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for part in parts {
        let part_text = part.get("text").and_then(Value::as_str);
        let thought = part_text.filter(|_| part.get("thought") == Some(&Value::Bool(true)));
        if let Some(thought) = thought {
            // Thinking parts are discrete segments.
            if !reasoning.is_empty() {
                reasoning.push_str("\n\n");
            }
            reasoning.push_str(thought);
            continue;
        }
        if let Some(part_text) = part_text {
            text.push_str(part_text);
            content.push(json!({"type": "text", "text": part_text}));
        }
        let inline = nullish(part.get("inlineData"), part.get("inline_data"));
        if let Some(data) = id_str(field(inline, "data")) {
            let mime = nullish(field(inline, "mimeType"), field(inline, "mime_type"))
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            content.push(json!({
                "type": "image_url",
                "image_url": {"url": format!("data:{mime};base64,{data}")},
            }));
        }
        if let Some(call) = first_truthy([part.get("functionCall")]) {
            let raw = call.get("name").and_then(Value::as_str).unwrap_or_default();
            let name = names.restore(raw);
            let id = id_str(call.get("id")).map_or_else(
                || format!("call_{name}_{now}_{}", calls.len()),
                str::to_owned,
            );
            calls.push(json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": call_arguments(call.get("args")).to_string(),
                },
            }));
        }
    }
    let mut message = Map::new();
    message.insert("role".to_owned(), json!("assistant"));
    let single_text = content.len() == 1 && content[0]["type"] == "text";
    if single_text {
        message.insert("content".to_owned(), content[0]["text"].clone());
    } else if !content.is_empty() {
        message.insert("content".to_owned(), Value::Array(content));
    } else if !text.is_empty() {
        message.insert("content".to_owned(), Value::String(text));
    }
    if !reasoning.is_empty() {
        message.insert("reasoning_content".to_owned(), Value::String(reasoning));
    }
    let has_calls = !calls.is_empty();
    if has_calls {
        message.insert("tool_calls".to_owned(), Value::Array(calls));
    }
    if !truthy(message.get("content")) && !has_calls {
        message.insert("content".to_owned(), json!(""));
    }
    let mut finish = finish_reason(candidate.get("finishReason"));
    if finish == "stop" && has_calls {
        finish = "tool_calls".to_owned();
    }
    json!({"index": index, "message": message, "finish_reason": finish})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("gemini_translation_oracle.json")).unwrap()
    }

    /// Tool call arguments as JSON: the legacy keeps the key order of the
    /// upstream object, `serde_json` sorts it.
    fn parsed_arguments(mut value: Value) -> Value {
        fn visit(value: &mut Value) {
            match value {
                Value::Array(items) => items.iter_mut().for_each(visit),
                Value::Object(map) => {
                    let parsed = map
                        .get("arguments")
                        .and_then(Value::as_str)
                        .and_then(|text| serde_json::from_str::<Value>(text).ok());
                    if let Some(parsed) = parsed {
                        map.insert("arguments".to_owned(), parsed);
                    }
                    map.values_mut().for_each(visit);
                }
                _ => {}
            }
        }
        visit(&mut value);
        value
    }

    fn names(case: &Value) -> ToolNames {
        ToolNames::from_pairs(
            case["names"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| {
                    (
                        pair[0].as_str().unwrap().to_owned(),
                        pair[1].as_str().unwrap().to_owned(),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn requests_follow_the_legacy_translator() {
        let oracle = oracle();
        let mut failures = Vec::new();
        for case in oracle["requests"].as_array().unwrap() {
            let options = RequestOptions {
                strip_function_call_id: case["vertex"] == true,
            };
            let model = case["model"].as_str().unwrap();
            match request(&case["body"], model, options) {
                Ok(translated) if translated.body == case["output"] => {}
                Ok(translated) => failures.push(format!(
                    "{}: {} != {}",
                    case["name"], translated.body, case["output"]
                )),
                Err(()) => failures.push(format!("{}: refused", case["name"])),
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn streamed_answers_follow_the_legacy_translator() {
        let oracle = oracle();
        let mut failures = Vec::new();
        for case in oracle["streams"].as_array().unwrap() {
            let mut state = StreamState::with_clock(names(case), || 0);
            let expected = case["output"].as_array().unwrap();
            for (chunk, expected) in case["chunks"].as_array().unwrap().iter().zip(expected) {
                let expected = if expected.is_null() {
                    json!([])
                } else {
                    expected.clone()
                };
                let actual = state.event(chunk).map(Value::Array);
                if actual.clone().map(parsed_arguments) != Ok(parsed_arguments(expected.clone())) {
                    failures.push(format!("{}: {actual:?} != {expected}", case["name"]));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        let mut state = StreamState::with_clock(ToolNames::default(), || 0);
        assert_eq!(
            state.event(&oracle["error"]["chunk"]),
            Err(oracle["error"]["upstreamError"]["message"]
                .as_str()
                .unwrap()
                .to_owned())
        );
    }

    #[test]
    fn whole_answers_follow_the_legacy_translator() {
        let oracle = oracle();
        let mut failures = Vec::new();
        for case in oracle["answers"].as_array().unwrap() {
            let actual = answer(&case["body"], &names(case), 0).map(parsed_arguments);
            if actual != Some(parsed_arguments(case["output"].clone())) {
                failures.push(format!(
                    "{}: {actual:?} != {}",
                    case["name"], case["output"]
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn a_schema_that_expands_without_end_is_refused() {
        // Every definition names the next one twice: the expansion doubles
        // at each level.
        let mut definitions = Map::new();
        for level in 0..40 {
            let next = json!({"$ref": format!("#/$defs/d{}", level + 1)});
            definitions.insert(
                format!("d{level}"),
                json!({"type": "object", "properties": {"a": next.clone(), "b": next}}),
            );
        }
        definitions.insert("d40".to_owned(), json!({"type": "string"}));
        let body = json!({
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"type": "function", "function": {"name": "t", "parameters": {
                "type": "object",
                "properties": {"root": {"$ref": "#/$defs/d0"}},
                "$defs": definitions,
            }}}],
        });
        assert!(request(&body, "gemini-2.5-flash", RequestOptions::default()).is_err());
    }

    #[test]
    fn a_stream_without_a_finish_reason_stops() {
        let mut state = StreamState::with_clock(ToolNames::default(), || 0);
        let chunks = state
            .event(&json!({"responseId": "r", "candidates": [{"content": {"parts": [{"text": "x"}]}}]}))
            .unwrap();
        assert_eq!(chunks.len(), 2);
        let end = state.end();
        assert_eq!(end.len(), 1);
        assert_eq!(end[0]["choices"][0]["finish_reason"], "stop");
        assert!(state.end().is_empty());
    }

    #[test]
    fn frames_split_on_either_line_ending() {
        assert_eq!(frame_end(b"data: {}\n\nrest"), Some(10));
        assert_eq!(frame_end(b"data: {}\r\n\r\nrest"), Some(12));
        assert_eq!(frame_end(b"data: {}"), None);
        assert_eq!(
            decode_frame(b"data: {\"a\":1}\r\n\r\n"),
            Ok(json!({"a": 1}))
        );
        assert!(decode_frame(b": keep-alive\n\n").is_err());
    }
}
