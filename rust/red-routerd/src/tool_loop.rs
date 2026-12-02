//! The legacy server-owned tool loop (`src/lib/skills/serverOwnedToolLoop.ts`,
//! gated by `SERVER_OWNED_TOOL_LOOP_ENABLED`, off by default), its follow-up
//! transcript and result budget (`followUpTranscript.ts`), the ownership
//! classifier and escape-hatch formatter (`interception.ts`) and the
//! canonical request identity (`stableJson.ts`), pinned to
//! `tool_loop_oracle.json`.
//!
//! A non-streaming chat completions or Messages answer whose tool calls are
//! all server-owned (a builtin tool the request was offered, or an offered
//! skill with skill execution on) runs them, appends the assistant turn and
//! the results (each at most 32 KiB, 64 KiB in all, truncated on code point
//! boundaries with the legacy marker) to the client-format transcript and
//! resumes upstream on the same connection, up to three follow-ups within
//! 120 s. It stops at the first answer without server-owned calls; with
//! client tool calls mixed in, an exhausted budget, the follow-up limit or a
//! deadline closer than 10 s, the results join the answer as text
//! (`[name result]`) instead. An execution that is in progress elsewhere,
//! unknown, conflicting, failed or timed out ends the loop with the legacy
//! error; so does a follow-up served by another connection.
//!
//! The loop is driven through [`Driver`]: the request path supplies the
//! tool execution (builtin tools, skills and, later, MCP tools behind the
//! execution fence) and the follow-up provider leg.
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::future::Future;

pub(crate) const MAX_FOLLOW_UPS: u32 = 3;
pub(crate) const LOOP_BUDGET_MS: u64 = 120_000;
pub(crate) const MIN_REMAINING_FOR_FOLLOW_UP_MS: u64 = 10_000;
pub(crate) const MAX_RESULT_BYTES_PER_TOOL: usize = 32_768;
pub(crate) const MAX_RESULT_BYTES_TOTAL: usize = 65_536;

/// The client format the loop speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceFormat {
    OpenAi,
    Claude,
}

pub(crate) use crate::skill_injection::ToolCall;

/// One executed server-owned call (legacy `ExecutedToolResult`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Executed {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) result: Value,
    pub(crate) replayed: bool,
}

// ----- JSON text -----

/// JavaScript `String(number)` for a JSON number.
fn js_number(number: &serde_json::Number) -> String {
    const SAFE: u64 = 1 << 53;
    if let Some(int) = number.as_u64().filter(|int| *int <= SAFE) {
        return int.to_string();
    }
    if let Some(int) = number.as_i64().filter(|int| int.unsigned_abs() <= SAFE) {
        return int.to_string();
    }
    let value = number.as_f64().unwrap_or(0.0);
    if value == 0.0 {
        return "0".to_owned();
    }
    let magnitude = value.abs();
    if (1e-6..1e21).contains(&magnitude) {
        return format!("{value}");
    }
    let text = format!("{value:e}");
    match text.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => text,
    }
}

fn write_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&js_number(number)),
        Value::String(text) => out.push_str(&Value::String(text.clone()).to_string()),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_json(item, out);
            }
            out.push('}');
        }
    }
}

/// JavaScript `JSON.stringify` of a JSON value.
pub(crate) fn js_stringify(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

/// Legacy `canonicalJson`: keys in code point order (the order of the
/// value's map), JavaScript number text.
pub(crate) fn canonical_json(value: &Value) -> String {
    js_stringify(value)
}

/// Legacy `canonicalJsonSha256`.
pub(crate) fn canonical_sha256(value: &Value) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(canonical_json(value).as_bytes()))
}

/// Legacy `deriveToolRequestIdentity`: the execution fence key of one
/// request.
pub(crate) fn request_identity(
    api_key_id: &str,
    stable_client_request_id: Option<&str>,
    skill_request_id: &str,
    post_injection_body: &Value,
) -> String {
    let stable = stable_client_request_id.unwrap_or(skill_request_id);
    format!(
        "{api_key_id}:{stable}:{}",
        canonical_sha256(post_injection_body)
    )
}

// ----- Bounded results -----

/// One serialized tool result (legacy `BoundedToolResult`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Bounded {
    pub(crate) text: String,
    pub(crate) truncated: bool,
    pub(crate) original_bytes: usize,
}

fn marker(dropped: usize) -> String {
    format!("[TRUNCATED {dropped} BYTES BY OMNIROUTE]")
}

/// The longest prefix within `max_bytes` UTF-8 bytes, on a code point.
fn utf8_prefix(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Legacy `serializeBoundedToolResult`.
pub(crate) fn serialize_bounded(value: &Value, max_bytes: usize) -> Bounded {
    let text = js_stringify(value);
    let original_bytes = text.len();
    if original_bytes <= max_bytes {
        return Bounded {
            text,
            truncated: false,
            original_bytes,
        };
    }
    let full = marker(original_bytes);
    if max_bytes <= full.len() {
        return Bounded {
            text: utf8_prefix(&full, max_bytes).to_owned(),
            truncated: true,
            original_bytes,
        };
    }
    let prefix = utf8_prefix(&text, max_bytes - full.len());
    let dropped = original_bytes - prefix.len();
    Bounded {
        text: format!("{prefix}{}", marker(dropped)),
        truncated: true,
        original_bytes,
    }
}

// ----- Ownership -----

/// What a request offered server-side (legacy `ExecutionContext`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Ownership {
    pub(crate) builtin_names: Vec<String>,
    pub(crate) custom_names: Vec<String>,
    pub(crate) custom_enabled: bool,
}

/// Legacy `classifyServerOwnedCalls`: server-owned and client calls.
pub(crate) fn classify(
    calls: Vec<ToolCall>,
    ownership: &Ownership,
) -> (Vec<ToolCall>, Vec<ToolCall>) {
    calls.into_iter().partition(|call| {
        ownership.builtin_names.contains(&call.name)
            || (ownership.custom_enabled && ownership.custom_names.contains(&call.name))
    })
}

/// Legacy `extractToolCalls` for a source format.
pub(crate) fn tool_calls(response: &Value, format: SourceFormat) -> Vec<ToolCall> {
    let provider = match format {
        SourceFormat::OpenAi => crate::skill_injection::ToolProvider::OpenAi,
        SourceFormat::Claude => crate::skill_injection::ToolProvider::Anthropic,
    };
    crate::skill_injection::tool_calls(response, provider)
}

// ----- Transcript -----

fn validate(calls: &[ToolCall], results: &[Executed]) -> Result<(), String> {
    if calls.len() != results.len() {
        return Err(format!(
            "buildFollowUpSourceBody requires toolCalls ({}) and results ({}) to have the same length",
            calls.len(),
            results.len()
        ));
    }
    let unique = |ids: Vec<&str>| {
        let count = ids.len();
        ids.into_iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            == count
    };
    if !unique(calls.iter().map(|call| call.id.as_str()).collect()) {
        return Err("buildFollowUpSourceBody requires unique tool call ids".to_owned());
    }
    if !unique(results.iter().map(|result| result.id.as_str()).collect()) {
        return Err("buildFollowUpSourceBody requires unique tool result ids".to_owned());
    }
    for call in calls {
        if !results.iter().any(|result| result.id == call.id) {
            return Err(format!(
                "buildFollowUpSourceBody requires every tool call to have a matching result (missing: {})",
                call.id
            ));
        }
    }
    for result in results {
        if let Some(call) = calls.iter().find(|call| call.id == result.id) {
            if call.name != result.name {
                return Err(format!(
                    "buildFollowUpSourceBody: result name \"{}\" for id \"{}\" does not match tool call name \"{}\"",
                    result.name, result.id, call.name
                ));
            }
        }
    }
    Ok(())
}

fn openai_message(response: &Value) -> Option<&Map<String, Value>> {
    response
        .pointer("/choices/0/message")
        .and_then(Value::as_object)
        .or_else(|| response.get("message").and_then(Value::as_object))
}

/// Legacy `resolveOpenAIAssistantToolCalls`.
fn openai_assistant_calls(
    previous: &Value,
    calls: &[ToolCall],
    matched: &[&str],
) -> Result<Vec<Value>, String> {
    let own: Vec<Value> = openai_message(previous)
        .and_then(|message| message.get("tool_calls"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let original = if own.is_empty() {
        calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {"name": call.name, "arguments": js_stringify(&call.arguments)},
                })
            })
            .collect()
    } else {
        for call in calls
            .iter()
            .filter(|call| matched.contains(&call.id.as_str()))
        {
            let same: Vec<&Value> = own
                .iter()
                .filter(|raw| raw.get("id").and_then(Value::as_str) == Some(call.id.as_str()))
                .collect();
            if same.len() != 1 {
                return Err(format!(
                    "buildFollowUpSourceBody: previous response tool_calls must contain exactly one match per call ID (id \"{}\" has {})",
                    call.id,
                    same.len()
                ));
            }
            if let Some(name) = same[0].pointer("/function/name").and_then(Value::as_str) {
                if name != call.name {
                    return Err(format!(
                        "buildFollowUpSourceBody: previous response tool_call \"{}\" name \"{name}\" does not match tool call name \"{}\"",
                        call.id, call.name
                    ));
                }
            }
        }
        own
    };
    Ok(original
        .into_iter()
        .filter(|call| {
            call.get("id")
                .or_else(|| call.get("call_id"))
                .and_then(Value::as_str)
                .is_some_and(|id| matched.contains(&id))
        })
        .collect())
}

/// Legacy `resolveClaudeToolUseBlocks`.
fn claude_tool_use_blocks(
    previous: &Value,
    calls: &[ToolCall],
    matched: &[&str],
) -> Result<Vec<Value>, String> {
    let Some(blocks) = previous.get("content").and_then(Value::as_array) else {
        return Ok(calls
            .iter()
            .map(|call| json!({"type": "tool_use", "id": call.id, "name": call.name, "input": call.arguments}))
            .collect());
    };
    let is_tool_use = |block: &Value| block.get("type").and_then(Value::as_str) == Some("tool_use");
    for call in calls
        .iter()
        .filter(|call| matched.contains(&call.id.as_str()))
    {
        let same: Vec<&Value> = blocks
            .iter()
            .filter(|block| {
                is_tool_use(block)
                    && block.get("id").and_then(Value::as_str) == Some(call.id.as_str())
            })
            .collect();
        if same.len() != 1 {
            return Err(format!(
                "buildFollowUpSourceBody: previous response content must contain exactly one tool_use match per call ID (id \"{}\" has {})",
                call.id,
                same.len()
            ));
        }
        if let Some(name) = same[0].get("name").and_then(Value::as_str) {
            if name != call.name {
                return Err(format!(
                    "buildFollowUpSourceBody: previous response tool_use \"{}\" name \"{name}\" does not match tool call name \"{}\"",
                    call.id, call.name
                ));
            }
        }
    }
    let mut seen_tool_use = false;
    let mut replay = Vec::new();
    for block in blocks.iter().filter(|block| block.is_object()) {
        let kind = block.get("type").and_then(Value::as_str);
        if kind == Some("tool_use") {
            seen_tool_use = true;
            if block
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| matched.contains(&id))
            {
                replay.push(block.clone());
            }
            continue;
        }
        if matches!(kind, Some("thinking" | "redacted_thinking")) || !seen_tool_use {
            replay.push(block.clone());
        }
    }
    Ok(replay)
}

/// The serialized text of each result: the loop's own, else bounded here.
fn result_texts(
    results: &[Executed],
    serialized: Option<&HashMap<String, String>>,
    max_result_bytes: usize,
    max_total_bytes: usize,
) -> Vec<String> {
    if let Some(serialized) = serialized {
        return results
            .iter()
            .map(|result| serialized.get(&result.id).cloned().unwrap_or_default())
            .collect();
    }
    let mut remaining = max_total_bytes;
    results
        .iter()
        .map(|result| {
            let bounded = serialize_bounded(&result.result, max_result_bytes.min(remaining));
            remaining = remaining.saturating_sub(bounded.text.len());
            bounded.text
        })
        .collect()
}

/// Legacy `buildFollowUpSourceBody`: the source body with the assistant
/// tool-call turn and the results appended.
pub(crate) fn build_follow_up(
    source_body: &Value,
    previous: &Value,
    calls: &[ToolCall],
    results: &[Executed],
    format: SourceFormat,
    serialized: Option<&HashMap<String, String>>,
    (max_result_bytes, max_total_bytes): (usize, usize),
) -> Result<Value, String> {
    let Some(mut messages) = source_body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
    else {
        return Err("buildFollowUpSourceBody requires sourceBody.messages array".to_owned());
    };
    validate(calls, results)?;
    let texts = result_texts(results, serialized, max_result_bytes, max_total_bytes);
    let matched: Vec<&str> = results.iter().map(|result| result.id.as_str()).collect();
    let mut body = source_body.as_object().cloned().unwrap_or_default();
    match format {
        SourceFormat::OpenAi => {
            let content = openai_message(previous)
                .and_then(|message| message.get("content"))
                .cloned()
                .unwrap_or(Value::Null);
            let mut assistant = Map::new();
            assistant.insert("role".to_owned(), Value::from("assistant"));
            assistant.insert("content".to_owned(), content);
            let tool_calls = openai_assistant_calls(previous, calls, &matched)?;
            if !tool_calls.is_empty() {
                assistant.insert("tool_calls".to_owned(), Value::Array(tool_calls));
            }
            messages.push(Value::Object(assistant));
            for (result, text) in results.iter().zip(texts) {
                messages.push(json!({"role": "tool", "tool_call_id": result.id, "content": text}));
            }
            body.insert("messages".to_owned(), Value::Array(messages));
            body.insert("stream".to_owned(), Value::Bool(false));
        }
        SourceFormat::Claude => {
            let blocks = claude_tool_use_blocks(previous, calls, &matched)?;
            messages.push(json!({"role": "assistant", "content": blocks}));
            let content: Vec<Value> = results
                .iter()
                .zip(texts)
                .map(|(result, text)| json!({"type": "tool_result", "tool_use_id": result.id, "content": text}))
                .collect();
            messages.push(json!({"role": "user", "content": content}));
            body.insert("messages".to_owned(), Value::Array(messages));
        }
    }
    Ok(Value::Object(body))
}

/// Legacy `formatEscapeHatchResponse`: the server results join the answer
/// as text; client calls stay.
pub(crate) fn format_escape_hatch(
    response: &Value,
    server: &[ToolCall],
    results: &[Executed],
    client: &[ToolCall],
    format: SourceFormat,
    serialized: &HashMap<String, String>,
) -> Value {
    let server_ids: Vec<&str> = server.iter().map(|call| call.id.as_str()).collect();
    let own: Vec<&Executed> = results
        .iter()
        .filter(|result| server_ids.contains(&result.id.as_str()))
        .collect();
    let text_of = |result: &Executed| {
        serialized
            .get(&result.id)
            .cloned()
            .unwrap_or_else(|| js_stringify(&result.result))
    };
    let Some(root) = response.as_object() else {
        return response.clone();
    };
    match format {
        SourceFormat::OpenAi => {
            let outputs = || -> Vec<Value> {
                own.iter()
                    .map(|result| json!({"type": "function_call_output", "call_id": result.id, "output": text_of(result)}))
                    .collect()
            };
            if let Some(output) = root.get("output").and_then(Value::as_array) {
                let mut formatted = root.clone();
                formatted.remove("response");
                let mut items = output.clone();
                items.extend(outputs());
                formatted.insert("output".to_owned(), Value::Array(items));
                return Value::Object(formatted);
            }
            if let Some(inner) = root.get("response").and_then(Value::as_object) {
                if let Some(output) = inner.get("output").and_then(Value::as_array) {
                    let mut formatted = root.clone();
                    let mut inner = inner.clone();
                    let mut items = output.clone();
                    items.extend(outputs());
                    inner.insert("output".to_owned(), Value::Array(items));
                    formatted.insert("response".to_owned(), Value::Object(inner));
                    return Value::Object(formatted);
                }
            }
            let original: Vec<Value> = root
                .get("tool_calls")
                .and_then(Value::as_array)
                .filter(|calls| !calls.is_empty())
                .or_else(|| {
                    response
                        .pointer("/choices/0/message/tool_calls")
                        .and_then(Value::as_array)
                })
                .cloned()
                .unwrap_or_default();
            let remaining: Vec<Value> = original
                .into_iter()
                .filter(|call| {
                    let id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .or_else(|| call.get("call_id").and_then(Value::as_str))
                        .unwrap_or_default();
                    !server_ids.contains(&id)
                })
                .collect();
            let texts: Vec<String> = own
                .iter()
                .map(|result| format!("[{} result]\n{}", result.name, text_of(result)))
                .collect();
            let texts = texts.join("\n\n");
            let existing = response
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let content = if existing.is_empty() {
                texts
            } else {
                format!("{existing}\n\n{texts}")
            };
            let mut formatted = response.clone();
            let all_server = remaining.is_empty() && client.is_empty();
            if let Some(message) = formatted
                .pointer_mut("/choices/0/message")
                .and_then(Value::as_object_mut)
            {
                message.insert("content".to_owned(), Value::from(content));
                if remaining.is_empty() {
                    message.remove("tool_calls");
                } else {
                    message.insert("tool_calls".to_owned(), Value::Array(remaining));
                }
            }
            if all_server {
                if let Some(choice) = formatted
                    .pointer_mut("/choices/0")
                    .and_then(Value::as_object_mut)
                {
                    choice.insert("finish_reason".to_owned(), Value::from("stop"));
                }
            }
            formatted
        }
        SourceFormat::Claude => {
            let is_tool_use =
                |block: &Value| block.get("type").and_then(Value::as_str) == Some("tool_use");
            let remaining: Vec<Value> = root
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|block| {
                    !(is_tool_use(block)
                        && block
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| server_ids.contains(&id)))
                })
                .cloned()
                .collect();
            let texts = own.iter().map(|result| {
                json!({"type": "text", "text": format!("[{} result]\n{}", result.name, text_of(result))})
            });
            let first = remaining.iter().position(is_tool_use);
            let content: Vec<Value> = match first {
                Some(index) => remaining[..index]
                    .iter()
                    .cloned()
                    .chain(texts)
                    .chain(remaining[index..].iter().cloned())
                    .collect(),
                None => remaining.iter().cloned().chain(texts).collect(),
            };
            let mut formatted = root.clone();
            formatted.insert("content".to_owned(), Value::Array(content));
            if first.is_none() && client.is_empty() {
                formatted.insert("stop_reason".to_owned(), Value::from("end_turn"));
                formatted.insert("stop_sequence".to_owned(), Value::Null);
            }
            Value::Object(formatted)
        }
    }
}

// ----- Usage -----

/// One provider leg's usage (legacy `ProviderLegUsage`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Usage {
    pub(crate) prompt_tokens: u64,
    pub(crate) completion_tokens: u64,
    pub(crate) cached_tokens: Option<u64>,
    pub(crate) cache_read_input_tokens: Option<u64>,
    pub(crate) cache_creation_input_tokens: Option<u64>,
    pub(crate) reasoning_tokens: Option<u64>,
}

impl Usage {
    /// The legacy JSON.
    pub(crate) fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("prompt_tokens".to_owned(), Value::from(self.prompt_tokens));
        out.insert(
            "completion_tokens".to_owned(),
            Value::from(self.completion_tokens),
        );
        out.insert(
            "total_tokens".to_owned(),
            Value::from(self.prompt_tokens + self.completion_tokens),
        );
        let optional = [
            ("cached_tokens", self.cached_tokens),
            ("cache_read_input_tokens", self.cache_read_input_tokens),
            (
                "cache_creation_input_tokens",
                self.cache_creation_input_tokens,
            ),
            ("reasoning_tokens", self.reasoning_tokens),
        ];
        out.extend(
            optional
                .into_iter()
                .filter_map(|(key, value)| Some((key.to_owned(), Value::from(value?)))),
        );
        Value::Object(out)
    }

    /// Reads the legacy JSON.
    pub(crate) fn from_json(value: &Value) -> Option<Usage> {
        let field = |key: &str| value.get(key).and_then(Value::as_u64);
        Some(Usage {
            prompt_tokens: field("prompt_tokens")?,
            completion_tokens: field("completion_tokens")?,
            cached_tokens: field("cached_tokens"),
            cache_read_input_tokens: field("cache_read_input_tokens"),
            cache_creation_input_tokens: field("cache_creation_input_tokens"),
            reasoning_tokens: field("reasoning_tokens"),
        })
    }
}

/// Legacy `aggregateProviderLegUsage`, `None` when no leg reported usage.
pub(crate) fn aggregate(usages: &[Option<Usage>]) -> Option<Usage> {
    if usages.iter().all(Option::is_none) {
        return None;
    }
    let sum = |left: Option<u64>, right: Option<u64>| match (left, right) {
        (None, None) => None,
        (left, right) => Some(left.unwrap_or(0) + right.unwrap_or(0)),
    };
    Some(
        usages
            .iter()
            .flatten()
            .fold(Usage::default(), |total, usage| Usage {
                prompt_tokens: total.prompt_tokens + usage.prompt_tokens,
                completion_tokens: total.completion_tokens + usage.completion_tokens,
                cached_tokens: sum(total.cached_tokens, usage.cached_tokens),
                cache_read_input_tokens: sum(
                    total.cache_read_input_tokens,
                    usage.cache_read_input_tokens,
                ),
                cache_creation_input_tokens: sum(
                    total.cache_creation_input_tokens,
                    usage.cache_creation_input_tokens,
                ),
                reasoning_tokens: sum(total.reasoning_tokens, usage.reasoning_tokens),
            }),
    )
}

// ----- The loop -----

/// A control-flow failure of a server-owned execution (legacy
/// `ServerOwnedExecutionError`); never fed back to the model.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ExecutionError {
    InProgress,
    Unknown,
    IdentityConflict,
    Failed(Option<String>),
    TimedOut(Option<String>),
}

impl ExecutionError {
    fn error(&self) -> LoopError {
        let (status, message, code) = match self {
            Self::InProgress => (
                409,
                "Tool execution in progress".to_owned(),
                "TOOL_IN_PROGRESS",
            ),
            Self::Unknown => (
                500,
                "Tool execution state unknown".to_owned(),
                "TOOL_STATE_UNKNOWN",
            ),
            Self::IdentityConflict => (
                409,
                "Tool execution identity conflict".to_owned(),
                "IDENTITY_CONFLICT",
            ),
            Self::Failed(message) => (
                500,
                message
                    .clone()
                    .unwrap_or_else(|| "Tool execution failed".to_owned()),
                "TOOL_EXECUTION_ERROR",
            ),
            Self::TimedOut(message) => (
                504,
                message
                    .clone()
                    .unwrap_or_else(|| "Tool execution timed out".to_owned()),
                "TOOL_EXECUTION_TIMEOUT",
            ),
        };
        LoopError {
            status,
            message,
            code,
            kind: "server_tool_execution_error",
        }
    }

    fn termination(&self) -> Termination {
        match self {
            Self::InProgress => Termination::ExecutionInProgress,
            Self::Unknown => Termination::ExecutionUnknown,
            Self::IdentityConflict => Termination::ExecutionIdentityConflict,
            Self::Failed(_) => Termination::ExecutionError,
            Self::TimedOut(_) => Termination::ExecutionTimeout,
        }
    }
}

/// An error the loop answers itself (legacy `createErrorResult` arguments).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LoopError {
    pub(crate) status: u16,
    pub(crate) message: String,
    pub(crate) code: &'static str,
    pub(crate) kind: &'static str,
}

/// Why the loop stopped (legacy `termination`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Termination {
    Completed,
    ClientTools,
    MixedTools,
    ToolOutputBudget,
    MaxFollowUps,
    Deadline,
    ClientAbort,
    ProviderError,
    ConnectionMismatch,
    ExecutionInProgress,
    ExecutionUnknown,
    ExecutionIdentityConflict,
    ExecutionError,
    ExecutionTimeout,
}

impl Termination {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::ClientTools => "client_tools",
            Self::MixedTools => "mixed_tools",
            Self::ToolOutputBudget => "tool_output_budget",
            Self::MaxFollowUps => "max_followups",
            Self::Deadline => "deadline",
            Self::ClientAbort => "client_abort",
            Self::ProviderError => "provider_error",
            Self::ConnectionMismatch => "connection_mismatch",
            Self::ExecutionInProgress => "execution_in_progress",
            Self::ExecutionUnknown => "execution_unknown",
            Self::ExecutionIdentityConflict => "execution_identity_conflict",
            Self::ExecutionError => "execution_error",
            Self::ExecutionTimeout => "execution_timeout",
        }
    }
}

/// One provider leg (legacy `NonStreamingProviderLegResult`); `E` is the
/// request path's own failed answer.
#[derive(Clone, Debug)]
pub(crate) enum Leg<E> {
    Ok {
        response: Value,
        connection_id: String,
        usage: Option<Usage>,
        cost: Option<f64>,
    },
    Failed {
        error: E,
        usage: Option<Usage>,
        cost: Option<f64>,
    },
}

/// How the loop ended.
#[derive(Clone, Debug)]
pub(crate) enum Ending<E> {
    /// The answer to send.
    Answer(Value),
    /// A failed follow-up leg's own answer.
    Provider(E),
    /// An error the loop answers.
    Error(LoopError),
}

/// The loop's result (legacy `ServerOwnedToolLoopResult`).
#[derive(Clone, Debug)]
pub(crate) struct Outcome<E> {
    pub(crate) ending: Ending<E>,
    pub(crate) usage: Option<Usage>,
    pub(crate) cost: f64,
    pub(crate) follow_ups: u32,
    pub(crate) termination: Termination,
}

/// The request path's side of the loop.
pub(crate) trait Driver {
    type Failure;
    /// Runs server-owned calls (behind the execution fence).
    fn execute(
        &self,
        calls: &[ToolCall],
    ) -> impl Future<Output = Result<Vec<Executed>, ExecutionError>> + Send;
    /// Sends a follow-up leg on the initial connection.
    fn resume(&self, body: Value) -> impl Future<Output = Leg<Self::Failure>> + Send;
    /// The client went away.
    fn aborted(&self) -> bool;
    /// Milliseconds on the loop's clock.
    fn now_ms(&self) -> u64;
}

/// The loop's inputs besides the driver.
pub(crate) struct Start {
    pub(crate) response: Value,
    pub(crate) connection_id: String,
    pub(crate) usage: Option<Usage>,
    pub(crate) cost: Option<f64>,
    pub(crate) source_body: Value,
    pub(crate) format: SourceFormat,
    pub(crate) ownership: Ownership,
    /// The caller's deadline on the driver's clock.
    pub(crate) deadline_ms: u64,
}

fn client_abort() -> LoopError {
    LoopError {
        status: 499,
        message: "Client closed request".to_owned(),
        code: "client_closed_request",
        kind: "invalid_request_error",
    }
}

/// Legacy `runServerOwnedToolLoop`.
pub(crate) async fn run<D: Driver>(driver: &D, start: Start) -> Outcome<D::Failure> {
    let started = driver.now_ms();
    let deadline = start.deadline_ms.min(started + LOOP_BUDGET_MS);
    let format = start.format;
    let mut source_body = start.source_body;
    let mut response = start.response;
    let mut cumulative_bytes = 0_usize;
    let mut follow_ups = 0_u32;
    let mut usages = vec![start.usage];
    let mut cost = start.cost.unwrap_or(0.0);
    macro_rules! finish {
        ($ending:expr, $termination:expr) => {
            return Outcome {
                ending: $ending,
                usage: aggregate(&usages),
                cost,
                follow_ups,
                termination: $termination,
            }
        };
    }
    loop {
        let (server, client) = classify(tool_calls(&response, format), &start.ownership);
        if server.is_empty() {
            let termination = if client.is_empty() {
                Termination::Completed
            } else {
                Termination::ClientTools
            };
            finish!(Ending::Answer(response), termination);
        }
        if driver.aborted() {
            finish!(Ending::Error(client_abort()), Termination::ClientAbort);
        }
        let executed = match driver.execute(&server).await {
            Ok(executed) => executed,
            Err(error) => finish!(Ending::Error(error.error()), error.termination()),
        };
        if !client.is_empty() {
            // Mixed calls: the server results join the answer, no follow-up.
            let mut serialized = HashMap::new();
            let mut remaining = MAX_RESULT_BYTES_TOTAL;
            for result in &executed {
                let bounded =
                    serialize_bounded(&result.result, MAX_RESULT_BYTES_PER_TOOL.min(remaining));
                remaining = remaining.saturating_sub(bounded.text.len());
                serialized.insert(result.id.clone(), bounded.text);
            }
            let formatted =
                format_escape_hatch(&response, &server, &executed, &client, format, &serialized);
            finish!(Ending::Answer(formatted), Termination::MixedTools);
        }
        let mut serialized = HashMap::new();
        let mut truncated = false;
        let mut remaining = MAX_RESULT_BYTES_TOTAL.saturating_sub(cumulative_bytes);
        for result in &executed {
            let bounded =
                serialize_bounded(&result.result, MAX_RESULT_BYTES_PER_TOOL.min(remaining));
            cumulative_bytes += bounded.text.len();
            remaining = remaining.saturating_sub(bounded.text.len());
            truncated |= bounded.truncated;
            serialized.insert(result.id.clone(), bounded.text);
        }
        let escape = |termination| {
            let formatted =
                format_escape_hatch(&response, &server, &executed, &[], format, &serialized);
            (Ending::Answer(formatted), termination)
        };
        if truncated || cumulative_bytes >= MAX_RESULT_BYTES_TOTAL {
            let (ending, termination) = escape(Termination::ToolOutputBudget);
            finish!(ending, termination);
        }
        if follow_ups >= MAX_FOLLOW_UPS {
            let (ending, termination) = escape(Termination::MaxFollowUps);
            finish!(ending, termination);
        }
        if deadline.saturating_sub(driver.now_ms()) < MIN_REMAINING_FOR_FOLLOW_UP_MS {
            let (ending, termination) = escape(Termination::Deadline);
            finish!(ending, termination);
        }
        if driver.aborted() {
            finish!(Ending::Error(client_abort()), Termination::ClientAbort);
        }
        let next = match build_follow_up(
            &source_body,
            &response,
            &server,
            &executed,
            format,
            Some(&serialized),
            (
                MAX_RESULT_BYTES_PER_TOOL,
                MAX_RESULT_BYTES_TOTAL.saturating_sub(cumulative_bytes),
            ),
        ) {
            Ok(next) => next,
            Err(message) => finish!(
                Ending::Error(LoopError {
                    status: 500,
                    message,
                    code: "internal_error",
                    kind: "server_error",
                }),
                Termination::ProviderError
            ),
        };
        match driver.resume(next.clone()).await {
            Leg::Failed {
                error,
                usage,
                cost: leg_cost,
            } => {
                usages.push(usage);
                cost += leg_cost.unwrap_or(0.0);
                follow_ups += 1;
                finish!(Ending::Provider(error), Termination::ProviderError);
            }
            Leg::Ok {
                response: next_response,
                connection_id,
                usage,
                cost: leg_cost,
            } => {
                usages.push(usage);
                cost += leg_cost.unwrap_or(0.0);
                if connection_id != start.connection_id {
                    follow_ups += 1;
                    finish!(
                        Ending::Error(LoopError {
                            status: 409,
                            message: "Follow-up connection does not match initial connection"
                                .to_owned(),
                            code: "LEASE_CONNECTION_MISMATCH",
                            kind: "lease_error",
                        }),
                        Termination::ConnectionMismatch
                    );
                }
                source_body = next;
                response = next_response;
                follow_ups += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("tool_loop_oracle.json")).unwrap()
    }

    fn calls_of(value: &Value) -> Vec<ToolCall> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|call| ToolCall {
                id: call["id"].as_str().unwrap().to_owned(),
                name: call["name"].as_str().unwrap().to_owned(),
                arguments: call["arguments"].clone(),
            })
            .collect()
    }

    fn results_of(value: &Value) -> Vec<Executed> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|result| Executed {
                id: result["id"].as_str().unwrap().to_owned(),
                name: result["name"].as_str().unwrap().to_owned(),
                result: result["result"].clone(),
                replayed: false,
            })
            .collect()
    }

    fn format_of(value: &Value) -> SourceFormat {
        if value == "claude" {
            SourceFormat::Claude
        } else {
            SourceFormat::OpenAi
        }
    }

    #[test]
    fn execution_errors_map_to_the_legacy_answers() {
        let unknown = ExecutionError::Unknown.error();
        assert_eq!((unknown.status, unknown.code), (500, "TOOL_STATE_UNKNOWN"));
        assert_eq!(unknown.message, "Tool execution state unknown");
        assert_eq!(
            ExecutionError::Unknown.termination().as_str(),
            "execution_unknown"
        );
    }

    #[test]
    fn results_are_bounded_like_the_legacy_serializer() {
        for case in oracle()["serialize"].as_array().unwrap() {
            let value = if case[0] == "__undefined__" {
                Value::Null
            } else {
                case[0].clone()
            };
            let bounded = serialize_bounded(&value, case[1].as_u64().unwrap() as usize);
            assert_eq!(
                json!({"text": bounded.text, "truncated": bounded.truncated, "originalBytes": bounded.original_bytes}),
                case[2],
                "{}",
                case[0]
            );
        }
    }

    #[test]
    fn the_request_identity_is_canonical_like_the_legacy_one() {
        let oracle = oracle();
        for case in oracle["canonical"].as_array().unwrap() {
            // The oracle's own big integer lost its precision in Node.
            if case[0].get("big").is_some() {
                let mut value = case[0].clone();
                value["big"] = json!(12345678901234567890_u64);
                assert_eq!(canonical_json(&value), case[1]);
            }
            assert_eq!(canonical_json(&case[0]), case[1]);
            assert_eq!(canonical_sha256(&case[0]), case[2]);
        }
        for case in oracle["identity"].as_array().unwrap() {
            assert_eq!(
                request_identity(
                    case[0].as_str().unwrap(),
                    case[1].as_str(),
                    case[2].as_str().unwrap(),
                    &case[3]
                ),
                case[4]
            );
        }
    }

    #[test]
    fn follow_up_transcripts_match_the_legacy_builder() {
        for (index, case) in oracle()["followUps"].as_array().unwrap().iter().enumerate() {
            let input = &case[0];
            let serialized: Option<HashMap<String, String>> =
                input["serializedResultTextById"].as_object().map(|map| {
                    map.iter()
                        .map(|(id, text)| (id.clone(), text.as_str().unwrap().to_owned()))
                        .collect()
                });
            let got = build_follow_up(
                &input["sourceBody"],
                &input["previousResponse"],
                &calls_of(&input["toolCalls"]),
                &results_of(&input["results"]),
                format_of(&input["sourceFormat"]),
                serialized.as_ref(),
                (
                    input["maxResultBytes"]
                        .as_u64()
                        .map_or(MAX_RESULT_BYTES_PER_TOOL, |max| max as usize),
                    MAX_RESULT_BYTES_TOTAL,
                ),
            );
            let got = match got {
                Ok(body) => json!({"ok": body}),
                Err(error) => json!({"error": error}),
            };
            assert_eq!(got, case[1], "case {index}");
        }
    }

    #[test]
    fn escape_hatch_answers_match_the_legacy_formatter() {
        for (index, case) in oracle()["escapes"].as_array().unwrap().iter().enumerate() {
            let format = format_of(&case[3]);
            let ids = |value: &Value| -> Vec<String> {
                value
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| id.as_str().unwrap().to_owned())
                    .collect()
            };
            let (server_ids, client_ids) = (ids(&case[1]), ids(&case[2]));
            let mut calls = tool_calls(&case[0], format);
            if calls.is_empty() {
                // Responses output items (the chat loop never sees them).
                calls = case[0]
                    .get("output")
                    .or_else(|| case[0].pointer("/response/output"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|item| ToolCall {
                        id: item["call_id"].as_str().unwrap().to_owned(),
                        name: item["name"].as_str().unwrap().to_owned(),
                        arguments: json!({}),
                    })
                    .collect();
            }
            let server: Vec<ToolCall> = calls
                .iter()
                .filter(|call| server_ids.contains(&call.id))
                .cloned()
                .collect();
            let client: Vec<ToolCall> = calls
                .iter()
                .filter(|call| client_ids.contains(&call.id))
                .cloned()
                .collect();
            let results: Vec<Executed> = server
                .iter()
                .map(|call| Executed {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    result: json!({"done": call.id}),
                    replayed: false,
                })
                .collect();
            let serialized: HashMap<String, String> = server
                .iter()
                .map(|call| (call.id.clone(), format!("{{\"done\":\"{}\"}}", call.id)))
                .collect();
            assert_eq!(
                format_escape_hatch(&case[0], &server, &results, &client, format, &serialized),
                case[4],
                "case {index}"
            );
        }
    }

    struct Scripted {
        scenario: Value,
        legs: Mutex<std::collections::VecDeque<Value>>,
        executed: Mutex<Vec<Value>>,
        bodies: Mutex<Vec<Value>>,
    }

    impl Driver for Scripted {
        type Failure = u64;

        fn execute(
            &self,
            calls: &[ToolCall],
        ) -> impl Future<Output = Result<Vec<Executed>, ExecutionError>> + Send {
            self.executed.lock().unwrap().push(Value::Array(
                calls
                    .iter()
                    .map(|call| json!([call.id, call.name, call.arguments]))
                    .collect(),
            ));
            let outcome = match self.scenario["throws"][1].as_str() {
                Some("TOOL_IN_PROGRESS") => Err(ExecutionError::InProgress),
                Some("TOOL_EXECUTION_ERROR") => Err(ExecutionError::Failed(None)),
                Some("TOOL_EXECUTION_TIMEOUT") => Err(ExecutionError::TimedOut(None)),
                Some("IDENTITY_CONFLICT") => Err(ExecutionError::IdentityConflict),
                _ => Ok(calls
                    .iter()
                    .map(|call| Executed {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        result: self.scenario["results"]
                            .get(&call.id)
                            .cloned()
                            .unwrap_or(Value::Null),
                        replayed: false,
                    })
                    .collect()),
            };
            std::future::ready(outcome)
        }

        fn resume(&self, body: Value) -> impl Future<Output = Leg<u64>> + Send {
            self.bodies.lock().unwrap().push(body);
            let leg = self.legs.lock().unwrap().pop_front().unwrap();
            let usage = Usage::from_json(&leg["usage"]);
            let cost = leg["cost"].as_f64();
            std::future::ready(if leg["kind"] == "ok" {
                Leg::Ok {
                    response: leg["response"].clone(),
                    connection_id: leg["connectionId"].as_str().unwrap().to_owned(),
                    usage,
                    cost,
                }
            } else {
                Leg::Failed {
                    error: leg["status"].as_u64().unwrap(),
                    usage,
                    cost,
                }
            })
        }

        fn aborted(&self) -> bool {
            self.scenario["aborted"] == true
        }

        fn now_ms(&self) -> u64 {
            0
        }
    }

    #[tokio::test]
    async fn the_loop_matches_the_legacy_state_machine() {
        for scenario in oracle()["loops"].as_array().unwrap() {
            let name = scenario["name"].as_str().unwrap();
            let driver = Scripted {
                scenario: scenario.clone(),
                legs: Mutex::new(
                    scenario["legs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .cloned()
                        .collect(),
                ),
                executed: Mutex::new(Vec::new()),
                bodies: Mutex::new(Vec::new()),
            };
            let custom_enabled = scenario["context"]["customSkillExecutionEnabled"] != false;
            let outcome = run(
                &driver,
                Start {
                    response: scenario["initial"].clone(),
                    connection_id: "conn-1".to_owned(),
                    usage: Usage::from_json(&scenario["initialUsage"]),
                    cost: Some(0.001),
                    source_body: json!({"model": "m", "messages": [{"role": "user", "content": "go"}], "tools": []}),
                    format: format_of(&scenario["format"]),
                    ownership: Ownership {
                        builtin_names: vec!["memory_search".to_owned(), "memory_save".to_owned()],
                        custom_names: vec!["omr_skill_x".to_owned()],
                        custom_enabled,
                    },
                    deadline_ms: scenario["deadlineAfterMs"].as_u64().unwrap_or(1_000_000),
                },
            )
            .await;
            let expected = &scenario["out"];
            assert_eq!(
                outcome.termination.as_str(),
                expected["termination"],
                "{name}"
            );
            assert_eq!(outcome.follow_ups, expected["followUps"], "{name}");
            assert_eq!(
                outcome.usage.map_or(Value::Null, |usage| usage.to_json()),
                expected["usage"],
                "{name}"
            );
            assert_eq!(Value::from(outcome.cost), expected["cost"], "{name}");
            match outcome.ending {
                Ending::Answer(response) => {
                    assert_eq!(expected["kind"], "ok", "{name}");
                    assert_eq!(response, expected["response"], "{name}");
                }
                Ending::Provider(status) => {
                    assert_eq!(expected["error"]["status"], status, "{name}");
                }
                Ending::Error(error) => {
                    assert_eq!(
                        json!({"status": error.status, "message": error.message, "code": error.code, "type": error.kind}),
                        expected["error"],
                        "{name}"
                    );
                }
            }
            assert_eq!(
                Value::Array(driver.executed.into_inner().unwrap()),
                scenario["executed"],
                "{name}"
            );
            assert_eq!(
                Value::Array(driver.bodies.into_inner().unwrap()),
                scenario["followUpBodies"],
                "{name}"
            );
        }
    }
}
