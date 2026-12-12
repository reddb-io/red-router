//! An Anthropic Messages client served through the OpenAI chat hub.
//!
//! The legacy translator hub (`open-sse/translator/`) turns a `/v1/messages`
//! request into an OpenAI chat request and the chat answer back into Messages
//! form, so a Messages client reaches accounts that do not speak the Messages
//! protocol. This module ports the three pure pieces:
//!
//! - [`request_to_chat`] ports `claudeToOpenAIRequest`
//!   (`translator/request/claude-to-openai.ts`);
//! - [`chat_response_to_message`] ports `convertOpenAINonStreamingToClaude`
//!   (`handlers/responseTranslator.ts`);
//! - [`MessagesStream`] ports `openaiToClaudeResponse`
//!   (`translator/response/openai-to-claude.ts`), fed one chat chunk at a time.
//!
//! Every case of `messages_client_translation_oracle.json` (written by
//! `scripts/legacy-oracle/oracles/messages-client-oracle.mjs`) is replayed by
//! the tests below.
//!
//! Differences from the legacy, all deliberate:
//!
//! - `serde_json` sorts object keys, so a JSON text built here (tool call
//!   `arguments`, a stringified tool result, a shimmed tool input) lists its
//!   keys in sorted order where the legacy keeps insertion order.
//! - Values the legacy crashes on (a `null` message, content block or system
//!   block) are skipped instead; a non-numeric `max_tokens` is dropped.
//! - A finish chunk without usage is held until the usage chunk or the end of
//!   the stream. The legacy keeps the whole choice and runs its delta a second
//!   time on release, so a finish chunk that also carries text, reasoning or
//!   tool arguments emits them twice; here only the finish reason is held.
//! - The whole-answer converter of the legacy maps only `stop` and
//!   `tool_calls` and passes every other finish reason through, so `length`
//!   and `content_filter` reach a Messages client as OpenAI values, while its
//!   stream translator maps them. Here both use the stream mapping (`length`
//!   is `max_tokens`, `content_filter` is `refusal`, a Gemini abort reason is
//!   `tool_use`, anything else `end_turn`).
//! - The stream's DeepSeek DSML parser and opt-in preamble filtering also
//!   apply to whole answers, to keep the two client paths consistent.
//! - If a chunk matches part of a directive and then diverges, the matched
//!   characters are returned once. The legacy repeats that chunk's prefix.

mod delivery;
mod dsml;
mod preamble;
mod tool_aliases;

pub(crate) use delivery::{Delivery, EstimateSource};
pub(crate) use tool_aliases::{normalize_tool_names, request_tool_names};

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::vision_bridge::js_trim;

/// Legacy `DEFAULT_MIN_TOKENS`: the output budget floor of a request with tools.
const MIN_TOKENS_WITH_TOOLS: f64 = 32_000.0;
/// Legacy `NON_ANTHROPIC_THINKING_PLACEHOLDER`: request scaffolding a model may echo.
const REASONING_PLACEHOLDER: &str = "(prior reasoning summary unavailable)";
/// Legacy `CLAUDE_OAUTH_TOOL_PREFIX`.
const OAUTH_TOOL_PREFIX: &str = "proxy_";
const BILLING_HEADER: &str = "x-anthropic-billing-header:";
const MISSING_TOOL_RESULT: &str = "[No response received]";
const IMAGE_TOOL_RESULT: &str = "[tool returned an image; see attached]";
const EMPTY_RESPONSE: &str = "(empty response)";
/// Legacy `MAX_HOLD_CHARS` of the Markdown boundary buffer.
const MAX_MARKDOWN_HOLD: usize = 32;
/// Legacy `READ_MAX_LIMIT`: the line cap of Claude Code's Read tool.
const READ_MAX_LIMIT: f64 = 2000.0;

/// JavaScript truthiness of a JSON value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// JavaScript `String(value)`, as a template literal renders a value.
fn js_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_text(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// A JavaScript number as JSON: an integer when it has no fraction.
fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        if value >= 0.0 {
            json!(value as u64)
        } else {
            json!(value as i64)
        }
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

fn role_of(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

/// Milliseconds since the Unix epoch (the legacy `Date.now()`).
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

// ── Request: Anthropic Messages → OpenAI chat ──

/// The legacy credential flags the hub passes to `claudeToOpenAIRequest`.
#[derive(Clone, Copy, Default)]
pub(crate) struct RequestOptions {
    /// `_preserveCacheControl`: the target honours OpenAI-format `cache_control`
    /// breakpoints, so the client's markers stay on system and text blocks.
    pub(crate) preserve_cache_control: bool,
    /// `_ensureUserTurn`: the target rejects a transcript without a user turn.
    pub(crate) ensure_user_turn: bool,
    /// `_targetFormat` is the Responses API: an Anthropic server `web_search`
    /// tool becomes the native Responses web search tool.
    pub(crate) responses_target: bool,
}

/// Legacy `hasActiveClaudeThinking`: the client asked for thinking blocks.
pub(crate) fn requested_thinking(body: &Value) -> bool {
    matches!(
        body.get("thinking")
            .and_then(|thinking| thinking.get("type"))
            .and_then(Value::as_str),
        Some("enabled" | "adaptive")
    )
}

/// Legacy `claudeToOpenAIRequest`: an Anthropic Messages request as an OpenAI
/// chat request for `model`.
pub(crate) fn request_to_chat(
    model: &str,
    body: &Value,
    stream: bool,
    options: RequestOptions,
) -> Value {
    request_with_directive(model, body, stream, options, &preamble::directive())
}

fn request_with_directive(
    model: &str,
    body: &Value,
    stream: bool,
    options: RequestOptions,
    directive: &str,
) -> Value {
    let mut result = Map::new();
    result.insert("model".to_owned(), json!(model));
    result.insert("stream".to_owned(), json!(stream));
    if let Some(max_tokens) = adjusted_max_tokens(body) {
        result.insert("max_tokens".to_owned(), max_tokens);
    }
    for (from, to) in [
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("stop_sequences", "stop"),
    ] {
        if let Some(value) = body.get(from) {
            result.insert(to.to_owned(), value.clone());
        }
    }

    let mut messages = Vec::new();
    messages.extend(system_message(
        body.get("system"),
        options.preserve_cache_control,
    ));
    preamble::append(&mut messages, directive);
    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let mut converted = convert_message(message, options.preserve_cache_control);
        // A system turn after the first message is rejected by OpenAI-compatible
        // upstreams: it becomes a user turn, content untouched.
        for out in &mut converted {
            if role_of(out) == Some("system") && !messages.is_empty() {
                out["role"] = json!("user");
            }
        }
        messages.append(&mut converted);
    }
    let mut messages = regroup_tool_messages(messages);
    fill_missing_tool_results(&mut messages);
    if options.ensure_user_turn
        && !messages
            .iter()
            .any(|message| role_of(message) == Some("user"))
    {
        messages.push(json!({ "role": "user", "content": "(continue)" }));
    }
    result.insert("messages".to_owned(), Value::Array(messages));

    let tools = body.get("tools").and_then(Value::as_array);
    if let Some(tools) = tools {
        let converted: Vec<Value> = tools
            .iter()
            .filter_map(|tool| convert_tool(tool, options.responses_target))
            .collect();
        if !converted.is_empty() {
            result.insert("tools".to_owned(), Value::Array(converted));
        }
    }
    if let Some(choice) = body
        .get("tool_choice")
        .filter(|choice| truthy(Some(choice)))
    {
        let server_web_search = options.responses_target
            && tools.is_some_and(|tools| tools.iter().any(is_server_web_search));
        result.insert(
            "tool_choice".to_owned(),
            convert_tool_choice(choice, server_web_search),
        );
    }
    if let Some(effort) = reasoning_effort(body) {
        result.insert("reasoning_effort".to_owned(), json!(effort));
    }
    Value::Object(result)
}

/// Legacy `adjustMaxTokens` behind the `if (body.max_tokens)` guard: a request
/// with tools gets at least the tool floor, and never less than one token.
fn adjusted_max_tokens(body: &Value) -> Option<Value> {
    let requested = body.get("max_tokens").filter(|value| truthy(Some(value)))?;
    let number = requested.as_f64()?;
    let has_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    if has_tools && number < MIN_TOKENS_WITH_TOOLS {
        return Some(js_number(MIN_TOKENS_WITH_TOOLS));
    }
    if number < 1.0 {
        return Some(json!(1));
    }
    Some(requested.clone())
}

/// Legacy `stripAnthropicBillingHeader`: the per-request billing line Anthropic
/// puts at the top of a system prompt would break prompt caching upstream.
fn strip_billing_header(text: &str) -> &str {
    let head = text.as_bytes().get(..BILLING_HEADER.len());
    if !head.is_some_and(|head| head.eq_ignore_ascii_case(BILLING_HEADER.as_bytes())) {
        return text;
    }
    match text.find('\n') {
        Some(end) => &text[end + 1..],
        None => "",
    }
}

fn system_message(system: Option<&Value>, preserve_cache_control: bool) -> Option<Value> {
    let system = system.filter(|value| truthy(Some(value)))?;
    let blocks = system.as_array();
    let tagged = preserve_cache_control
        && blocks.is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block
                    .as_object()
                    .is_some_and(|block| block.contains_key("cache_control"))
            })
        });
    let content = if let Some(blocks) = blocks.filter(|_| tagged) {
        Value::Array(blocks.iter().map(tagged_system_block).collect())
    } else if let Some(blocks) = blocks {
        let joined = blocks
            .iter()
            .map(|block| {
                strip_billing_header(block.get("text").and_then(Value::as_str).unwrap_or(""))
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if joined.is_empty() {
            return None;
        }
        Value::String(joined)
    } else {
        let text = strip_billing_header(system.as_str().unwrap_or(""));
        if text.is_empty() {
            return None;
        }
        json!(text)
    };
    Some(json!({ "role": "system", "content": content }))
}

fn tagged_system_block(block: &Value) -> Value {
    let text = match block {
        Value::String(text) => text.as_str(),
        other => other.get("text").and_then(Value::as_str).unwrap_or(""),
    };
    let mut out = Map::new();
    out.insert("type".to_owned(), json!("text"));
    out.insert("text".to_owned(), json!(strip_billing_header(text)));
    if let Some(cache_control) = block.get("cache_control") {
        out.insert("cache_control".to_owned(), cache_control.clone());
    }
    Value::Object(out)
}

/// Legacy `convertClaudeMessage`: one Messages turn as zero or more chat turns.
fn convert_message(message: &Value, preserve_cache_control: bool) -> Vec<Value> {
    let role = match role_of(message) {
        Some("user" | "tool") => "user",
        Some("system") => "system",
        _ => "assistant",
    };
    match message.get("content") {
        Some(Value::String(text)) => vec![json!({ "role": role, "content": text })],
        Some(Value::Array(blocks)) => convert_blocks(role, blocks, preserve_cache_control),
        _ => Vec::new(),
    }
}

/// An `image_url` part of an Anthropic image source. An image lifted out of a
/// tool result takes any non-empty URL; an image block takes a string URL.
fn image_part(source: Option<&Value>, lifted: bool) -> Option<Value> {
    let source = source?;
    let url = match source.get("type").and_then(Value::as_str)? {
        "base64" => json!(format!(
            "data:{};base64,{}",
            js_text(source.get("media_type")),
            js_text(source.get("data"))
        )),
        "url" => source
            .get("url")
            .filter(|url| {
                if lifted {
                    truthy(Some(url))
                } else {
                    url.is_string()
                }
            })?
            .clone(),
        _ => return None,
    };
    Some(json!({ "type": "image_url", "image_url": { "url": url } }))
}

/// One text part collapses to its string; anything else stays a part list.
fn collapsed_content(parts: Vec<Value>) -> Option<Value> {
    if parts.len() == 1 && parts[0].get("type").and_then(Value::as_str) == Some("text") {
        return parts[0].get("text").cloned();
    }
    Some(Value::Array(parts))
}

fn tool_call_of(block: &Value) -> Value {
    let arguments = match block.get("input") {
        Some(Value::String(text)) => text.clone(),
        Some(input) if truthy(Some(input)) => input.to_string(),
        _ => "{}".to_owned(),
    };
    let mut function = Map::new();
    if let Some(name) = block.get("name") {
        function.insert("name".to_owned(), name.clone());
    }
    function.insert("arguments".to_owned(), json!(arguments));
    let mut call = Map::new();
    if let Some(id) = block.get("id") {
        call.insert("id".to_owned(), id.clone());
    }
    call.insert("type".to_owned(), json!("function"));
    call.insert("function".to_owned(), Value::Object(function));
    Value::Object(call)
}

/// A `tool_result` block as a chat `tool` message. A chat tool message cannot
/// carry images, so they are lifted into `parts` for a following user turn.
fn tool_result_of(block: &Value, parts: &mut Vec<Value>) -> Value {
    let content = match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => {
            let mut texts = Vec::new();
            let mut has_image = false;
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => texts.push(match item.get("text") {
                        None | Some(Value::Null) => String::new(),
                        other => js_text(other),
                    }),
                    Some("image") => {
                        if let Some(part) = image_part(item.get("source"), true) {
                            parts.push(part);
                            has_image = true;
                        }
                    }
                    _ => {}
                }
            }
            let joined = texts.join("\n");
            if !joined.is_empty() {
                joined
            } else if has_image {
                IMAGE_TOOL_RESULT.to_owned()
            } else {
                Value::Array(items.clone()).to_string()
            }
        }
        Some(other) if truthy(Some(other)) => other.to_string(),
        _ => String::new(),
    };
    let mut result = Map::new();
    result.insert("role".to_owned(), json!("tool"));
    if let Some(id) = block.get("tool_use_id") {
        result.insert("tool_call_id".to_owned(), id.clone());
    }
    result.insert("content".to_owned(), json!(content));
    Value::Object(result)
}

fn convert_blocks(role: &str, blocks: &[Value], preserve_cache_control: bool) -> Vec<Value> {
    let mut parts = Vec::new();
    let mut tool_calls = Vec::new();
    let mut tool_results = Vec::new();
    let mut reasoning: Option<Value> = None;
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                let mut part = Map::new();
                part.insert("type".to_owned(), json!("text"));
                if let Some(text) = block.get("text") {
                    part.insert("text".to_owned(), text.clone());
                }
                if let Some(cache_control) = block
                    .get("cache_control")
                    .filter(|_| preserve_cache_control)
                {
                    part.insert("cache_control".to_owned(), cache_control.clone());
                }
                parts.push(Value::Object(part));
            }
            Some("image") => parts.extend(image_part(block.get("source"), false)),
            Some("thinking") => {
                reasoning = Some(
                    [block.get("thinking"), block.get("text")]
                        .into_iter()
                        .flatten()
                        .find(|value| truthy(Some(value)))
                        .cloned()
                        .unwrap_or_else(|| json!("")),
                );
            }
            Some("redacted_thinking") => {
                if reasoning.is_none() {
                    reasoning = Some(json!(""));
                }
            }
            Some("tool_use") => tool_calls.push(tool_call_of(block)),
            Some("tool_result") => {
                let result = tool_result_of(block, &mut parts);
                tool_results.push(result);
            }
            _ => {}
        }
    }

    if !tool_results.is_empty() {
        if !parts.is_empty() {
            let mut user = Map::new();
            user.insert("role".to_owned(), json!("user"));
            if let Some(content) = collapsed_content(parts) {
                user.insert("content".to_owned(), content);
            }
            tool_results.push(Value::Object(user));
        }
        return tool_results;
    }
    let mut out = Map::new();
    if !tool_calls.is_empty() {
        out.insert("role".to_owned(), json!("assistant"));
        if !parts.is_empty() {
            if let Some(content) = collapsed_content(parts) {
                out.insert("content".to_owned(), content);
            }
        }
        out.insert("tool_calls".to_owned(), Value::Array(tool_calls));
        if let Some(reasoning) = reasoning {
            out.insert("reasoning_content".to_owned(), reasoning);
        }
        return vec![Value::Object(out)];
    }
    let reasoning = reasoning.filter(|_| role == "assistant");
    out.insert("role".to_owned(), json!(role));
    if !parts.is_empty() {
        if let Some(content) = collapsed_content(parts) {
            out.insert("content".to_owned(), content);
        }
    } else if blocks.is_empty() || reasoning.is_some() {
        out.insert("content".to_owned(), json!(""));
    } else {
        return Vec::new();
    }
    if let Some(reasoning) = reasoning {
        out.insert("reasoning_content".to_owned(), reasoning);
    }
    vec![Value::Object(out)]
}

/// The tool call ids an assistant turn issued, as map keys (`String(id)`).
fn issued_call_keys(message: &Value) -> Vec<String> {
    if role_of(message) != Some("assistant") {
        return Vec::new();
    }
    message
        .get("tool_calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|call| call.get("id").filter(|id| truthy(Some(id))))
        .map(|id| js_text(Some(id)))
        .collect()
}

/// Legacy `regroupToolMessages`: every tool message moves right behind the
/// assistant turn that issued its call, in call order; orphans are dropped.
fn regroup_tool_messages(messages: Vec<Value>) -> Vec<Value> {
    let mut owner: HashMap<String, usize> = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        for key in issued_call_keys(message) {
            owner.entry(key).or_insert(index);
        }
    }
    let mut groups: HashMap<usize, HashMap<String, Value>> = HashMap::new();
    for message in &messages {
        if role_of(message) != Some("tool") {
            continue;
        }
        let key = match message.get("tool_call_id") {
            None | Some(Value::Null) => String::new(),
            other => js_text(other),
        };
        if let Some(assistant) = owner.get(&key) {
            groups
                .entry(*assistant)
                .or_default()
                .entry(key)
                .or_insert_with(|| message.clone());
        }
    }
    let mut out = Vec::with_capacity(messages.len());
    for (index, message) in messages.into_iter().enumerate() {
        if role_of(&message) == Some("tool") {
            continue;
        }
        let keys = issued_call_keys(&message);
        out.push(message);
        if let Some(group) = groups.get(&index) {
            out.extend(keys.iter().filter_map(|key| group.get(key)).cloned());
        }
    }
    out
}

/// Legacy `fixMissingToolResponses`: OpenAI requires an answer to every tool
/// call, so an unanswered one gets a placeholder result.
fn fill_missing_tool_results(messages: &mut Vec<Value>) {
    let mut index = 0;
    while index < messages.len() {
        let message = &messages[index];
        let ids: Vec<Option<Value>> = if role_of(message) == Some("assistant") {
            message
                .get("tool_calls")
                .and_then(Value::as_array)
                .map(|calls| calls.iter().map(|call| call.get("id").cloned()).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if !ids.is_empty() {
            let mut answered = Vec::new();
            let mut insert_at = index + 1;
            for next in &messages[index + 1..] {
                let id = next.get("tool_call_id").filter(|id| truthy(Some(id)));
                match id {
                    Some(id) if role_of(next) == Some("tool") => {
                        answered.push(id.clone());
                        insert_at += 1;
                    }
                    _ => break,
                }
            }
            let missing: Vec<Value> = ids
                .into_iter()
                .filter(|id| !id.as_ref().is_some_and(|id| answered.contains(id)))
                .map(|id| {
                    let mut placeholder = Map::new();
                    placeholder.insert("role".to_owned(), json!("tool"));
                    if let Some(id) = id {
                        placeholder.insert("tool_call_id".to_owned(), id);
                    }
                    placeholder.insert("content".to_owned(), json!(MISSING_TOOL_RESULT));
                    Value::Object(placeholder)
                })
                .collect();
            if !missing.is_empty() {
                let count = missing.len();
                drop(messages.splice(insert_at..insert_at, missing));
                index = insert_at + count - 1;
            }
        }
        index += 1;
    }
}

/// Legacy `isClaudeServerWebSearchTool`: `web_search_<yyyymmdd>` named `web_search`.
fn is_server_web_search(tool: &Value) -> bool {
    tool.is_object()
        && tool.get("name").and_then(Value::as_str) == Some("web_search")
        && tool
            .get("type")
            .and_then(Value::as_str)
            .and_then(|kind| kind.strip_prefix("web_search_"))
            .is_some_and(|date| date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit()))
}

fn trimmed_strings(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(js_trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| json!(entry))
        .collect()
}

fn convert_tool(tool: &Value, responses_target: bool) -> Option<Value> {
    if responses_target && is_server_web_search(tool) {
        let mut filters = Map::new();
        for key in ["allowed_domains", "blocked_domains"] {
            let domains = trimmed_strings(tool.get(key));
            if !domains.is_empty() {
                filters.insert(key.to_owned(), Value::Array(domains));
            }
        }
        let mut out = Map::new();
        out.insert("type".to_owned(), json!("web_search"));
        if !filters.is_empty() {
            out.insert("filters".to_owned(), Value::Object(filters));
        }
        if let Some(location) = tool.get("user_location").filter(|value| value.is_object()) {
            out.insert("user_location".to_owned(), location.clone());
        }
        return Some(Value::Object(out));
    }
    let tool = tool.as_object()?;
    let name = js_trim(tool.get("name").and_then(Value::as_str).unwrap_or(""));
    if name.is_empty() {
        return None;
    }
    // OpenAI strict mode wants `properties` on an object schema, and a
    // description that is never null.
    let parameters = match tool.get("input_schema") {
        Some(Value::Object(schema)) => {
            let mut schema = schema.clone();
            if schema.get("type").and_then(Value::as_str) == Some("object")
                && !truthy(schema.get("properties"))
            {
                schema.insert("properties".to_owned(), json!({}));
            }
            Value::Object(schema)
        }
        _ => json!({ "type": "object", "properties": {} }),
    };
    Some(json!({
        "type": "function",
        "function": {
            "name": name,
            "description": tool.get("description").and_then(Value::as_str).unwrap_or(""),
            "parameters": parameters,
        },
    }))
}

fn convert_tool_choice(choice: &Value, server_web_search: bool) -> Value {
    if choice.is_string() {
        return choice.clone();
    }
    match choice.get("type").and_then(Value::as_str) {
        Some("none") => json!("none"),
        Some("any") => json!("required"),
        Some("tool") => {
            let name = choice.get("name");
            if server_web_search && name.and_then(Value::as_str) == Some("web_search") {
                return json!({ "type": "web_search" });
            }
            let mut function = Map::new();
            if let Some(name) = name {
                function.insert("name".to_owned(), name.clone());
            }
            json!({ "type": "function", "function": function })
        }
        _ => json!("auto"),
    }
}

/// `output_config.effort` (Claude Code) wins over `thinking.budget_tokens`,
/// whose buckets mirror the reverse mapping of the OpenAI → Claude translator.
fn reasoning_effort(body: &Value) -> Option<String> {
    let effort = body
        .get("output_config")
        .and_then(|config| config.get("effort"))
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .filter(|effort| !effort.is_empty());
    if effort.is_some() {
        return effort;
    }
    let thinking = body.get("thinking")?;
    if thinking.get("type").and_then(Value::as_str) != Some("enabled") {
        return None;
    }
    let budget = thinking.get("budget_tokens")?.as_f64()?;
    let effort = if budget <= 0.0 {
        return None;
    } else if budget <= 1024.0 {
        "low"
    } else if budget <= 10_240.0 {
        "medium"
    } else if budget < 131_072.0 {
        "high"
    } else {
        "xhigh"
    };
    Some(effort.to_owned())
}

// ── Tool names, ids and shims shared by both answer directions ──

/// Legacy `TOOL_RENAME_MAP` with `EXTRA_TOOL_RENAME_MAP`: the canonical name of
/// a Claude Code tool, by its lowercase spelling.
fn canonical_tool_name(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "subagents" => "SubDispatch",
        "session_status" => "CheckStatus",
        "bash" => "Bash",
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "glob" => "Glob",
        "grep" => "Grep",
        "task" => "Task",
        "agent" => "Agent",
        "webfetch" => "WebFetch",
        "websearch" => "WebSearch",
        "todowrite" => "TodoWrite",
        "todoread" => "TodoRead",
        "question" => "Question",
        "askuserquestion" => "AskUserQuestion",
        "skill" => "Skill",
        "slashcommand" => "SlashCommand",
        "multiedit" => "MultiEdit",
        "notebook" => "Notebook",
        "notebookedit" => "NotebookEdit",
        "notebookread" => "NotebookRead",
        "lsp" => "Lsp",
        "apply_patch" | "applypatch" => "ApplyPatch",
        "bashoutput" => "BashOutput",
        "killshell" => "KillShell",
        "killbash" => "KillBash",
        "enterplanmode" => "EnterPlanMode",
        "exitplanmode" => "ExitPlanMode",
        "enterworktree" => "EnterWorktree",
        "exitworktree" => "ExitWorktree",
        "artifact" => "Artifact",
        "designsync" => "DesignSync",
        "monitor" => "Monitor",
        "sendmessage" => "SendMessage",
        "listagents" => "ListAgents",
        "pushnotification" => "PushNotification",
        "reportfindings" => "ReportFindings",
        "schedulewakeup" => "ScheduleWakeup",
        "croncreate" => "CronCreate",
        "crondelete" => "CronDelete",
        "cronlist" => "CronList",
        "taskoutput" => "TaskOutput",
        "taskstop" => "TaskStop",
        "taskcreate" => "TaskCreate",
        "taskupdate" => "TaskUpdate",
        "tasklist" => "TaskList",
        "taskget" => "TaskGet",
        "workflow" => "Workflow",
        _ => return None,
    })
}

/// Legacy `restoreClaudeToolName`: the name a Claude client declared, from the
/// request-side aliases (`sanitized → original`, in insertion order) and the
/// canonical casing of the known Claude Code tools.
fn restore_tool_name(raw: &str, aliases: &[(String, String)]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let lower = raw.to_lowercase();
    let canonical_raw = canonical_tool_name(&lower);
    let canonical = canonical_raw.filter(|name| *name != raw);
    let exact = aliases
        .iter()
        .find(|(sanitized, _)| sanitized == raw)
        .filter(|(_, original)| original != raw || canonical.is_none());
    if let Some((_, original)) = exact {
        return original.clone();
    }
    let mut identity = None;
    for (sanitized, original) in aliases {
        if sanitized.to_lowercase() != lower && original.to_lowercase() != lower {
            continue;
        }
        if original != raw {
            return original.clone();
        }
        identity = Some(original);
    }
    if let Some(identity) = identity.filter(|_| canonical.is_none()) {
        return identity.clone();
    }
    canonical.unwrap_or(raw).to_owned()
}

/// Legacy `sanitizeToolId`: Anthropic tool ids are `[a-zA-Z0-9_-]+`. Like the
/// legacy pattern, a character outside the BMP becomes two underscores.
fn sanitize_tool_id(id: &str) -> String {
    if id.is_empty() {
        let unique = crate::cursor::uuid_v4().unwrap_or_default();
        return format!("tool_{}", unique.replace('-', "_"));
    }
    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push_str(&"_".repeat(ch.len_utf16()));
        }
    }
    out
}

/// Legacy `TOOL_SHIMS`: tools whose arguments other models get wrong often
/// enough that the stream buffers them and emits one corrected input.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolShim {
    Read,
    SubmitPrReview,
}

fn tool_shim(name: &str) -> Option<ToolShim> {
    match name.to_lowercase().as_str() {
        "read" => Some(ToolShim::Read),
        "submit_pr_review" => Some(ToolShim::SubmitPrReview),
        _ => None,
    }
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Legacy `sanitizeReadArgs`: numeric strings become numbers, the limit is
/// capped, a negative offset is zeroed and `pages` survives only for a PDF.
fn sanitize_read_arguments(arguments: &mut Map<String, Value>) {
    let digits = |key: &str, signed: bool| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .filter(|&text| {
                all_digits(if signed {
                    text.strip_prefix('-').unwrap_or(text)
                } else {
                    text
                })
            })
            .and_then(|text| text.parse::<f64>().ok())
    };
    let (limit, offset) = (digits("limit", false), digits("offset", true));
    if let Some(limit) = limit {
        arguments.insert("limit".to_owned(), js_number(limit));
    }
    if let Some(offset) = offset {
        arguments.insert("offset".to_owned(), js_number(offset));
    }
    if let Some(limit) = arguments
        .get("limit")
        .filter(|limit| limit.is_number())
        .and_then(Value::as_f64)
    {
        if limit > READ_MAX_LIMIT {
            arguments.insert("limit".to_owned(), js_number(READ_MAX_LIMIT));
        }
        if limit < 1.0 {
            arguments.remove("limit");
        }
    }
    let negative_offset = arguments
        .get("offset")
        .filter(|offset| offset.is_number())
        .and_then(Value::as_f64)
        .is_some_and(|offset| offset < 0.0);
    if negative_offset {
        arguments.insert("offset".to_owned(), json!(0));
    }
    let pdf = arguments
        .get("file_path")
        .and_then(Value::as_str)
        .is_some_and(|path| path.to_lowercase().ends_with(".pdf"));
    let page_range =
        arguments
            .get("pages")
            .and_then(Value::as_str)
            .is_some_and(|pages| match pages.split_once('-') {
                Some((first, last)) => all_digits(first) && all_digits(last),
                None => all_digits(pages),
            });
    if !(pdf && page_range) {
        arguments.remove("pages");
    }
}

/// Legacy `coerceToArray`.
fn coerce_to_array(value: Option<&Value>) -> Value {
    match value {
        Some(list @ Value::Array(_)) => list.clone(),
        Some(Value::String(text)) => serde_json::from_str::<Value>(text)
            .ok()
            .filter(Value::is_array)
            .unwrap_or_else(|| json!([])),
        _ => json!([]),
    }
}

/// Legacy `applyToolCallShimToBuffer`: the assembled arguments, corrected.
fn apply_tool_shim(shim: ToolShim, raw: &str) -> String {
    let parsed = if raw.is_empty() {
        json!({})
    } else {
        serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
    };
    let mut arguments = match parsed {
        Value::Object(arguments) => arguments,
        other => return other.to_string(),
    };
    match shim {
        ToolShim::Read => sanitize_read_arguments(&mut arguments),
        ToolShim::SubmitPrReview => {
            for key in ["functionalChanges", "findings"] {
                let list = coerce_to_array(arguments.get(key));
                arguments.insert(key.to_owned(), list);
            }
        }
    }
    Value::Object(arguments).to_string()
}

// ── Whole answer: OpenAI chat completion → Anthropic message ──

/// A tool call whose `arguments` text is not JSON: the legacy `JSON.parse`
/// throws there, which fails the request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InvalidToolArguments;

/// Legacy `getAnyReasoningValue`: the reasoning of a chat message under any of
/// its aliases.
fn any_reasoning_text(message: &Value) -> String {
    let text = |key: &str| {
        message
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    if let Some(found) = [
        "reasoning_content",
        "reasoning",
        "reasoning_text",
        "thinking",
        "thought",
    ]
    .into_iter()
    .find_map(text)
    {
        return found.to_owned();
    }
    message
        .get("reasoning_details")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|detail| {
            ["text", "content"].into_iter().find_map(|key| {
                detail
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
            })
        })
        .collect()
}

/// Legacy `toNumber`: a number, or a numeric string, else zero.
fn lenient_number(value: Option<&Value>) -> f64 {
    let parsed = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => js_trim(text).parse::<f64>().ok(),
        _ => None,
    };
    parsed.filter(|number| number.is_finite()).unwrap_or(0.0)
}

/// OpenAI counts cached tokens inside the prompt; Anthropic reports them
/// beside `input_tokens`.
fn anthropic_usage(prompt: f64, output: f64, cache_read: f64, cache_creation: f64) -> Value {
    let mut usage = Map::new();
    usage.insert(
        "input_tokens".to_owned(),
        js_number(prompt - cache_read - cache_creation),
    );
    usage.insert("output_tokens".to_owned(), js_number(output));
    if cache_read > 0.0 {
        usage.insert("cache_read_input_tokens".to_owned(), js_number(cache_read));
    }
    if cache_creation > 0.0 {
        usage.insert(
            "cache_creation_input_tokens".to_owned(),
            js_number(cache_creation),
        );
    }
    Value::Object(usage)
}

/// Legacy `convertOpenAINonStreamingToClaude`: a chat completion as an
/// Anthropic message. `thinking` is the client's thinking intent: `Some(false)`
/// suppresses thinking blocks (a reasoning-only answer is relayed as text),
/// `None` is a caller that never said. A body that is not a chat completion is
/// returned unchanged. The stop reason follows the stream translator
/// (`stop_reason`), not the narrower mapping of the legacy converter.
pub(crate) fn chat_response_to_message(
    response: &Value,
    aliases: &[(String, String)],
    thinking: Option<bool>,
    now_ms: u64,
) -> Result<Value, InvalidToolArguments> {
    let choices = response.get("choices").and_then(Value::as_array);
    if choices.is_none()
        && response.get("object").and_then(Value::as_str) != Some("chat.completion")
    {
        return Ok(if response.is_object() {
            response.clone()
        } else {
            json!({})
        });
    }
    let choice = choices.and_then(|choices| choices.first());
    let message = choice
        .and_then(|choice| choice.get("message"))
        .filter(|message| message.is_object())
        .unwrap_or(&Value::Null);

    let mut content = Vec::new();
    let reasoning = any_reasoning_text(message);
    let suppress_thinking = thinking == Some(false);
    let relayed_thinking = !reasoning.is_empty() && !suppress_thinking;
    if relayed_thinking {
        content.push(json!({ "type": "thinking", "thinking": reasoning }));
    }
    let mut text_calls = Vec::new();
    match message.get("content").filter(|text| !text.is_null()) {
        Some(text) => {
            let mut filter = preamble::Filter::configured();
            let text = filter.push(text.as_str().unwrap_or_default().to_owned()) + &filter.flush();
            let mut scanner = dsml::Scanner::default();
            let visible = if scanner.passthrough(&text) {
                text
            } else {
                let (mut visible, calls) = scanner.push(&text);
                visible.push_str(&scanner.finish());
                text_calls = calls;
                visible
            };
            if !visible.is_empty() {
                content.push(json!({ "type": "text", "text": visible }));
            } else if text_calls.is_empty() {
                content.push(json!({ "type": "text", "text": EMPTY_RESPONSE }));
            }
        }
        None if suppress_thinking && !reasoning.is_empty() => {
            content.push(json!({ "type": "text", "text": reasoning }));
        }
        None if !relayed_thinking => {
            content.push(json!({ "type": "text", "text": EMPTY_RESPONSE }));
        }
        None => {}
    }
    for call in message
        .get("tool_calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let function = call.get("function");
        let id = call
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("call_{now_ms}"), str::to_owned);
        let name = function
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let input = match function.and_then(|function| function.get("arguments")) {
            Some(Value::String(text)) => {
                serde_json::from_str::<Value>(if text.is_empty() { "{}" } else { text })
                    .map_err(|_| InvalidToolArguments)?
            }
            Some(other) if truthy(Some(other)) => other.clone(),
            _ => json!({}),
        };
        content.push(json!({
            "type": "tool_use",
            "id": sanitize_tool_id(&id),
            "name": restore_tool_name(name, aliases),
            "input": input,
        }));
    }

    // The legacy maps only `stop` and `tool_calls` here and passes any other
    // finish reason through. A Messages client must never see an OpenAI finish
    // reason, so the whole answer uses the mapping of the stream.
    let mut stop = choice
        .and_then(|choice| choice.get("finish_reason"))
        .and_then(Value::as_str)
        .map_or("end_turn", stop_reason);
    for call in text_calls {
        stop = "tool_use";
        content.push(call.block(aliases));
    }
    let usage = response.get("usage");
    let field = |key: &str| lenient_number(usage.and_then(|usage| usage.get(key)));
    let detail = |key: &str| {
        lenient_number(
            usage
                .and_then(|usage| usage.get("prompt_tokens_details"))
                .and_then(|details| details.get(key)),
        )
    };
    Ok(json!({
        "id": response
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("msg_{now_ms}"), str::to_owned),
        "type": "message",
        "role": "assistant",
        "model": response.get("model").and_then(Value::as_str).unwrap_or("claude"),
        "content": content,
        "stop_reason": stop,
        "stop_sequence": null,
        "usage": anthropic_usage(
            field("prompt_tokens"),
            field("completion_tokens"),
            detail("cached_tokens"),
            detail("cache_creation_tokens"),
        ),
    }))
}

// ── Stream: OpenAI chat chunks → Anthropic Messages events ──

/// Legacy `formatSSE` for the Claude format: one event as an SSE frame.
pub(crate) fn sse_frame(event: &Value) -> String {
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("message");
    format!("event: {kind}\ndata: {event}\n\n")
}

/// The Markdown scanner state carried between text deltas (legacy
/// `scanBacktickState`).
#[derive(Clone, Copy, Default)]
struct MarkdownScan {
    code_span_run: usize,
    trailing_backslash: bool,
    fence_run: usize,
    fence_opening: bool,
    fence_closing_run: usize,
    /// Spaces of indentation on the current line; `-1` inside a fence
    /// delimiter run, `4` once the line can no longer open or close a fence.
    line_indent: i32,
}

fn scan_backticks(text: &str, prior: MarkdownScan) -> MarkdownScan {
    let chars: Vec<char> = text.chars().collect();
    let run_end = |from: usize| {
        let mut end = from + 1;
        while end < chars.len() && chars[end] == '`' {
            end += 1;
        }
        end
    };
    let mut open_run = prior.code_span_run;
    let mut fence_run = prior.fence_run;
    let mut fence_opening = prior.fence_opening;
    let mut fence_closing_run = prior.fence_closing_run;
    let mut line_indent = prior.line_indent;
    let mut backslashes = usize::from(open_run == 0 && fence_run == 0 && prior.trailing_backslash);
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let newline = ch == '\n' || ch == '\r';
        if fence_opening {
            if newline {
                fence_opening = false;
                line_indent = 0;
            } else if ch == '`' && line_indent == -1 {
                let end = run_end(index);
                fence_run += end - index;
                index = end;
                continue;
            } else if ch == '`' {
                open_run = fence_run;
                fence_run = 0;
                fence_opening = false;
                continue;
            } else {
                line_indent = 4;
            }
            index += 1;
            continue;
        }
        if fence_closing_run != 0 {
            if newline {
                fence_run = 0;
                fence_closing_run = 0;
                line_indent = 0;
            } else if ch == '`' && line_indent == -1 {
                let end = run_end(index);
                fence_closing_run += end - index;
                index = end;
                continue;
            } else if ch == ' ' || ch == '\t' {
                line_indent = 4;
            } else {
                fence_closing_run = 0;
                line_indent = 4;
            }
            index += 1;
            continue;
        }
        if fence_run != 0 {
            if newline {
                line_indent = 0;
                index += 1;
            } else if ch == ' ' && line_indent < 4 {
                line_indent += 1;
                index += 1;
            } else if ch == '`' && line_indent <= 3 {
                let end = run_end(index);
                if end - index >= fence_run {
                    fence_closing_run = end - index;
                    line_indent = -1;
                } else {
                    line_indent = 4;
                }
                index = end;
            } else {
                line_indent = 4;
                index += 1;
            }
            continue;
        }
        if ch != '`' {
            if newline {
                line_indent = 0;
            } else if ch == ' ' && line_indent < 4 {
                line_indent += 1;
            } else {
                line_indent = 4;
            }
            if open_run == 0 {
                backslashes = if ch == '\\' { backslashes + 1 } else { 0 };
            }
            index += 1;
            continue;
        }
        if open_run == 0 && backslashes % 2 == 1 {
            backslashes = 0;
            line_indent = 4;
            index += 1;
            continue;
        }
        let end = run_end(index);
        let length = end - index;
        if open_run == 0 && length >= 3 && line_indent <= 3 {
            fence_run = length;
            fence_opening = true;
            line_indent = -1;
        } else if open_run == 0 {
            open_run = length;
        } else if open_run == length {
            open_run = 0;
        }
        if !fence_opening {
            line_indent = 4;
        }
        backslashes = 0;
        index = end;
    }
    MarkdownScan {
        code_span_run: open_run,
        trailing_backslash: open_run == 0 && fence_run == 0 && backslashes % 2 == 1,
        fence_run,
        fence_opening,
        fence_closing_run,
        line_indent,
    }
}

/// A delimiter is an opener unless a word character precedes it.
fn opener_context(text: &str, start: usize) -> bool {
    !text[..start]
        .chars()
        .next_back()
        .is_some_and(|previous| previous.is_ascii_alphanumeric() || previous == '_')
}

/// Where a trailing, possibly incomplete backtick token starts: one or two
/// backticks with an optional word, or a fence with a partial info string.
fn trailing_backtick_token(text: &str) -> Option<usize> {
    let last = text.rfind('`')?;
    let start = text[..last].trim_end_matches('`').len();
    let rest = &text[last + 1..];
    let held = if last + 1 - start <= 2 {
        rest.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'#' | b'-'))
    } else {
        !rest.is_empty() && !rest.contains(['\r', '\n'])
    };
    held.then_some(start)
}

struct MarkdownSplit {
    emit: String,
    hold: String,
    scan: MarkdownScan,
}

/// Legacy `splitMarkdownBoundary`: a text delta that ends inside a Markdown
/// token (a code span or fence opener, an emphasis opener) keeps that token
/// back for the next delta, so the client never renders half of it.
fn split_markdown_boundary(text: &str, prior: MarkdownScan) -> MarkdownSplit {
    let split = |at: usize| MarkdownSplit {
        emit: text[..at].to_owned(),
        hold: text[at..].to_owned(),
        scan: scan_backticks(&text[..at], prior),
    };
    if text.is_empty() {
        return MarkdownSplit {
            emit: String::new(),
            hold: String::new(),
            scan: MarkdownScan::default(),
        };
    }
    if let Some(start) = trailing_backtick_token(text) {
        let suffix = &text[start..];
        let run = suffix.bytes().take_while(|byte| *byte == b'`').count();
        let before = scan_backticks(&text[..start], prior);
        if suffix.encode_utf16().count() <= MAX_MARKDOWN_HOLD
            && before.fence_run == 0
            && before.code_span_run != run
            && (before.code_span_run > run || opener_context(text, start))
        {
            return split(start);
        }
    }
    let body = text.trim_end_matches('*');
    if (1..=3).contains(&(text.len() - body.len())) && opener_context(text, body.len()) {
        return split(body.len());
    }
    split(text.len())
}

/// A tool call a model wrote as text instead of a `tool_calls` delta.
struct TextToolCall {
    id: String,
    name: String,
    input: Value,
}

impl TextToolCall {
    fn block(self, aliases: &[(String, String)]) -> Value {
        json!({
            "type": "tool_use",
            "id": self.id,
            "name": restore_tool_name(&self.name, aliases),
            "input": self.input,
        })
    }
}

fn invoke_open() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r#"<invoke\s+name="([^"]*)"\s*>"#).expect("the invoke pattern compiles")
    })
}

fn invoke_parameter() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r#"(?s)<parameter\s+name="([^"]*)"[^>]*>(.*?)</parameter>"#)
            .expect("the parameter pattern compiles")
    })
}

fn textual_call() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"TOOL_CALL\s+([A-Za-z0-9_]+):\s*").expect("the textual call pattern compiles")
    })
}

/// The end of the first balanced `{...}` in `text`, strings respected.
fn json_object_end(text: &str) -> Option<usize> {
    let (mut depth, mut in_string, mut escape) = (0_i64, false, false);
    for (index, ch) in text.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        match ch {
            '\\' if in_string => escape = true,
            '"' => in_string = !in_string,
            '{' if !in_string => depth += 1,
            '}' if !in_string => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// The name and input of a `<tool_call>{json}</tool_call>` body. `Err` is a
/// body the legacy fails to read (it stays in the text); `Ok(None)` one it
/// reads and drops for want of a name.
fn tagged_call(body: &str) -> Result<Option<(String, Value)>, ()> {
    let parsed: Value = serde_json::from_str(body).map_err(|_| ())?;
    if parsed.is_null() {
        return Err(());
    }
    let pick = |keys: &[&str]| {
        keys.iter()
            .filter_map(|key| parsed.get(*key))
            .find(|value| truthy(Some(value)))
    };
    let input = match pick(&["arguments", "args", "parameters"]) {
        Some(Value::String(text)) => serde_json::from_str(text).map_err(|_| ())?,
        Some(other) => other.clone(),
        None => json!({}),
    };
    Ok(pick(&["name", "tool_name"])
        .and_then(Value::as_str)
        .map(|name| (name.to_owned(), input)))
}

enum TextCallKind {
    Invoke { open: usize, name: String },
    Tagged,
    Textual { open: usize, name: String },
}

/// The earliest text tool-call opener in `text`.
fn first_text_call(text: &str) -> Option<(usize, TextCallKind)> {
    let capture = |pattern: &Regex| {
        let captures = pattern.captures(text)?;
        let whole = captures.get(0)?;
        let name = captures.get(1)?.as_str().to_owned();
        Some((whole.start(), whole.len(), name))
    };
    let invoke = capture(invoke_open())
        .map(|(start, open, name)| (start, TextCallKind::Invoke { open, name }));
    let tagged = text
        .find("<tool_call>")
        .map(|start| (start, TextCallKind::Tagged));
    let textual = capture(textual_call())
        .map(|(start, open, name)| (start, TextCallKind::Textual { open, name }));
    [invoke, tagged, textual]
        .into_iter()
        .flatten()
        .min_by_key(|(start, _)| *start)
}

struct ToolBlock {
    id: String,
    name: String,
    block_index: u64,
    shim: Option<ToolShim>,
    arguments: String,
    start_emitted: bool,
}

impl ToolBlock {
    fn start_event(&self) -> Value {
        json!({
            "type": "content_block_start",
            "index": self.block_index,
            "content_block": { "type": "tool_use", "id": self.id, "name": self.name, "input": {} },
        })
    }
}

/// Legacy `appendToolCallArgumentDelta`: appends a streamed arguments fragment
/// and returns what it added. An upstream that resends the whole arguments so
/// far (an identical repeat or a growing snapshot) adds only the new tail.
fn append_arguments(current: &mut String, incoming: &str) -> String {
    if incoming.is_empty() || incoming == current {
        return String::new();
    }
    if let Some(tail) = incoming.strip_prefix(current.as_str()) {
        let tail = tail.to_owned();
        current.push_str(&tail);
        return tail;
    }
    current.push_str(incoming);
    incoming.to_owned()
}

fn block_stop(index: u64) -> Value {
    json!({ "type": "content_block_stop", "index": index })
}

fn text_delta(index: u64, text: &str) -> Value {
    json!({
        "type": "content_block_delta",
        "index": index,
        "delta": { "type": "text_delta", "text": text },
    })
}

fn input_json_delta(index: u64, partial_json: &str) -> Value {
    json!({
        "type": "content_block_delta",
        "index": index,
        "delta": { "type": "input_json_delta", "partial_json": partial_json },
    })
}

/// Legacy `stripInternalReasoningPlaceholder`: the placeholder is removed from
/// visible text, and text that was only the placeholder becomes empty.
fn strip_reasoning_placeholder(text: &str) -> String {
    if !text.contains(REASONING_PLACEHOLDER) {
        return text.to_owned();
    }
    let stripped = text.replace(REASONING_PLACEHOLDER, "");
    if js_trim(&stripped).is_empty() {
        String::new()
    } else {
        stripped
    }
}

/// The reasoning text of a chunk delta: `reasoning_content`, `reasoning` or
/// the `reasoning_details` texts, unless it is only the internal placeholder.
fn reasoning_delta(delta: &Value) -> Option<String> {
    let picked = ["reasoning_content", "reasoning"]
        .into_iter()
        .filter_map(|key| delta.get(key))
        .find(|value| truthy(Some(value)));
    let text = match picked {
        Some(value) => value.as_str()?.to_owned(),
        None => delta
            .get("reasoning_details")?
            .as_array()?
            .iter()
            .filter_map(|detail| {
                ["text", "content"]
                    .into_iter()
                    .filter_map(|key| detail.get(key))
                    .find(|value| truthy(Some(value)))
                    .and_then(Value::as_str)
            })
            .collect(),
    };
    (!text.is_empty() && js_trim(&text) != REASONING_PLACEHOLDER).then_some(text)
}

/// Legacy `convertFinishReason`. A Gemini-family abort reason that reached the
/// hub unrecognised is not a clean end of turn.
fn stop_reason(finish_reason: &str) -> &'static str {
    match finish_reason {
        "stop" => "end_turn",
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        "content_filter" => "refusal",
        other => match other.to_lowercase().as_str() {
            "malformed_function_call"
            | "unexpected_tool_call"
            | "finish_reason_unspecified"
            | "other"
            | "language"
            | "no_image" => "tool_use",
            _ => "end_turn",
        },
    }
}

/// Legacy `openaiToClaudeResponse` and its translator state: OpenAI chat
/// stream chunks in, Anthropic Messages stream events out.
pub(crate) struct MessagesStream {
    thinking: Option<bool>,
    aliases: Vec<(String, String)>,
    clock: fn() -> u64,
    started: bool,
    next_block: u64,
    thinking_started: bool,
    thinking_index: u64,
    text_started: bool,
    text_closed: bool,
    text_index: u64,
    /// The tool calls by their chunk `index`, in arrival order.
    tools: Vec<(String, ToolBlock)>,
    text_calls: Vec<TextToolCall>,
    preamble: preamble::Filter,
    dsml: dsml::Scanner,
    /// An unfinished text tool call, kept for the next delta.
    text_call_buffer: String,
    markdown: MarkdownScan,
    markdown_buffer: String,
    reasoning: String,
    usage: Option<Value>,
    /// The finish reason of a finish chunk held until the usage chunk that
    /// follows it, or the flush.
    pending_finish: Option<String>,
    finished: bool,
    finish_reason: Option<String>,
}

impl MessagesStream {
    /// `thinking` is the client's thinking intent (see
    /// [`chat_response_to_message`]); `aliases` the request-side tool aliases.
    pub(crate) fn new(thinking: Option<bool>, aliases: Vec<(String, String)>) -> Self {
        Self {
            preamble: preamble::Filter::configured(),
            ..Self::with_clock(thinking, aliases, now_ms)
        }
    }

    fn with_clock(
        thinking: Option<bool>,
        aliases: Vec<(String, String)>,
        clock: fn() -> u64,
    ) -> Self {
        Self {
            thinking,
            aliases,
            clock,
            started: false,
            next_block: 0,
            thinking_started: false,
            thinking_index: 0,
            text_started: false,
            text_closed: false,
            text_index: 0,
            tools: Vec::new(),
            text_calls: Vec::new(),
            preamble: preamble::Filter::default(),
            dsml: dsml::Scanner::default(),
            text_call_buffer: String::new(),
            markdown: MarkdownScan::default(),
            markdown_buffer: String::new(),
            reasoning: String::new(),
            usage: None,
            pending_finish: None,
            finished: false,
            finish_reason: None,
        }
    }

    /// The OpenAI finish reason the stream ended with, once it has.
    pub(crate) fn finish_reason(&self) -> Option<&str> {
        self.finish_reason.as_deref()
    }

    /// The Anthropic usage harvested from the chunks so far.
    pub(crate) fn usage(&self) -> Option<&Value> {
        self.usage.as_ref()
    }

    /// The end of the upstream stream: emits a finish still held back.
    pub(crate) fn finish(&mut self) -> Vec<Value> {
        self.push(None)
    }

    /// One chat chunk (`None` flushes), as the events it produces.
    pub(crate) fn push(&mut self, chunk: Option<&Value>) -> Vec<Value> {
        let mut events = Vec::new();
        let chunk = chunk.filter(|chunk| truthy(Some(chunk)));
        if chunk.is_none() && self.pending_finish.is_none() {
            return events;
        }
        // Usage is read before the choices: many upstreams send it on a
        // trailing chunk with no choices.
        let has_usage = chunk.is_some_and(|chunk| self.track_usage(chunk));
        let chunk_choice = chunk
            .and_then(|chunk| chunk.get("choices"))
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .filter(|choice| truthy(Some(choice)));
        let Some(choice) = chunk_choice else {
            // A chunk without a choice (the usage chunk, or the flush) releases
            // a held finish.
            if let Some(reason) = self.pending_finish.take().filter(|_| !self.finished) {
                self.emit_finish(&reason, &mut events);
            }
            return events;
        };
        let delta = choice.get("delta");
        if !self.started {
            self.start(chunk.unwrap_or(&Value::Null), &mut events);
        }

        if let Some(reasoning) = delta.and_then(reasoning_delta) {
            // Only an explicit opt-out hides the thinking block.
            if self.thinking != Some(false) {
                self.stop_text(&mut events);
                if !self.thinking_started {
                    self.thinking_index = self.take_block_index();
                    self.thinking_started = true;
                    events.push(json!({
                        "type": "content_block_start",
                        "index": self.thinking_index,
                        "content_block": { "type": "thinking", "thinking": "" },
                    }));
                }
                events.push(json!({
                    "type": "content_block_delta",
                    "index": self.thinking_index,
                    "delta": { "type": "thinking_delta", "thinking": reasoning },
                }));
            }
            self.reasoning.push_str(&reasoning);
        }

        let content = delta
            .and_then(|delta| delta.get("content"))
            .and_then(Value::as_str)
            .map(strip_reasoning_placeholder)
            .map(|text| self.preamble.push(text))
            .filter(|content| !content.is_empty());
        if let Some(content) = content {
            self.push_content(&content, &mut events);
        }

        for call in delta
            .and_then(|delta| delta.get("tool_calls"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.push_tool_call(call, &mut events);
        }

        let reason = choice
            .get("finish_reason")
            .filter(|reason| truthy(Some(reason)))
            .map(|reason| js_text(Some(reason)));
        if let Some(reason) = reason.filter(|_| !self.finished) {
            // The finish waits for the usage: either this chunk carries it, or
            // a later usage-only chunk or the flush releases it.
            if has_usage {
                self.emit_finish(&reason, &mut events);
            } else {
                self.pending_finish = Some(reason);
            }
        }
        events
    }

    fn take_block_index(&mut self) -> u64 {
        let index = self.next_block;
        self.next_block += 1;
        index
    }

    /// Legacy `trackUsageFromChunk`; `true` when the chunk carries a usage
    /// object. Both the chat and the Responses field names are read.
    fn track_usage(&mut self, chunk: &Value) -> bool {
        let Some(usage) = chunk.get("usage").filter(|usage| usage.is_object()) else {
            return false;
        };
        let first_number = |keys: [&str; 2]| {
            keys.into_iter()
                .filter_map(|key| usage.get(key))
                .find(|value| value.is_number())
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        let detail = |key: &str| {
            ["prompt_tokens_details", "input_tokens_details"]
                .into_iter()
                .filter_map(|details| usage.get(details).and_then(|details| details.get(key)))
                .find(|value| !value.is_null())
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        self.usage = Some(anthropic_usage(
            first_number(["prompt_tokens", "input_tokens"]),
            first_number(["completion_tokens", "output_tokens"]),
            detail("cached_tokens"),
            detail("cache_creation_tokens"),
        ));
        true
    }

    fn start(&mut self, chunk: &Value, events: &mut Vec<Value>) {
        self.started = true;
        let clock = self.clock;
        let fallback = || format!("msg_{}", clock());
        let mut id = chunk
            .get("id")
            .and_then(Value::as_str)
            .map(|id| id.replacen("chatcmpl-", "", 1))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(fallback);
        if id == "chat" || id.encode_utf16().count() < 8 {
            id = ["requestId", "traceId"]
                .into_iter()
                .filter_map(|key| {
                    chunk
                        .get("extend_fields")
                        .and_then(|fields| fields.get(key))
                })
                .find(|value| truthy(Some(value)))
                .map_or_else(fallback, |value| js_text(Some(value)));
        }
        let model = chunk
            .get("model")
            .filter(|model| truthy(Some(model)))
            .cloned()
            .unwrap_or_else(|| json!("unknown"));
        events.push(json!({
            "type": "message_start",
            "message": {
                "id": id,
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": { "input_tokens": 0, "output_tokens": 0 },
            },
        }));
    }

    fn stop_thinking(&mut self, events: &mut Vec<Value>) {
        if self.thinking_started {
            events.push(block_stop(self.thinking_index));
            self.thinking_started = false;
        }
    }

    fn open_text(&mut self, events: &mut Vec<Value>) {
        if self.text_started {
            return;
        }
        self.text_index = self.take_block_index();
        self.text_started = true;
        self.text_closed = false;
        events.push(json!({
            "type": "content_block_start",
            "index": self.text_index,
            "content_block": { "type": "text", "text": "" },
        }));
    }

    /// Legacy `stopTextBlock` with `flushMarkdownBuffer`: held Markdown text is
    /// released before the block closes.
    fn stop_text(&mut self, events: &mut Vec<Value>) {
        self.markdown = MarkdownScan::default();
        let held = std::mem::take(&mut self.markdown_buffer);
        if !held.is_empty() {
            self.open_text(events);
            if !self.text_closed {
                events.push(text_delta(self.text_index, &held));
            }
        }
        if self.text_started && !self.text_closed {
            self.text_closed = true;
            self.text_started = false;
            events.push(block_stop(self.text_index));
        }
    }

    fn push_content(&mut self, content: &str, events: &mut Vec<Value>) {
        self.stop_thinking(events);
        if self.dsml.passthrough(content) {
            self.push_visible(content, Vec::new(), events);
            return;
        }
        let (visible, dsml) = self.dsml.push(content);
        self.push_visible(&visible, dsml, events);
    }

    fn push_visible(&mut self, content: &str, dsml: Vec<TextToolCall>, events: &mut Vec<Value>) {
        let combined = std::mem::take(&mut self.markdown_buffer) + content;
        let (cleaned, mut calls) = self.extract_text_calls(&combined);
        calls.extend(dsml);
        if !calls.is_empty() {
            self.stop_text(events);
            self.text_calls.extend(calls);
        }
        let split = split_markdown_boundary(&cleaned, self.markdown);
        self.markdown_buffer = split.hold;
        self.markdown = split.scan;
        if !split.emit.is_empty() {
            self.open_text(events);
            events.push(text_delta(self.text_index, &split.emit));
        }
    }

    /// Legacy `extractXmlInvokeBlocks`: some models write tool calls as text
    /// (`<invoke name="..">`, `<tool_call>{json}</tool_call>`, `TOOL_CALL name:
    /// {json}`). Complete ones leave the text and are emitted at the finish; an
    /// unfinished one is kept for the next delta.
    fn extract_text_calls(&mut self, text: &str) -> (String, Vec<TextToolCall>) {
        let combined = std::mem::take(&mut self.text_call_buffer) + text;
        let now = (self.clock)();
        let mut remaining = combined.as_str();
        let mut cleaned = String::new();
        let mut calls: Vec<TextToolCall> = Vec::new();
        while !remaining.is_empty() {
            let Some((start, kind)) = first_text_call(remaining) else {
                cleaned.push_str(remaining);
                break;
            };
            cleaned.push_str(&remaining[..start]);
            let rest = &remaining[start..];
            let (close, prefix) = match &kind {
                TextCallKind::Invoke { .. } => ("</invoke>", "toolu_xml"),
                TextCallKind::Tagged => ("</tool_call>", "toolu_txt"),
                TextCallKind::Textual { .. } => ("", "toolu_txt"),
            };
            let end = match &kind {
                TextCallKind::Textual { open, .. } => {
                    json_object_end(&rest[*open..]).map(|end| open + end)
                }
                _ => rest.find(close).map(|end| end + close.len()),
            };
            let Some(end) = end else {
                self.text_call_buffer = rest.to_owned();
                break;
            };
            let parsed = match kind {
                TextCallKind::Invoke { open, name } => {
                    let inner = rest.get(open..end - close.len()).unwrap_or("");
                    let input = invoke_parameter()
                        .captures_iter(inner)
                        .map(|found| (found[1].to_owned(), json!(js_trim(&found[2]))))
                        .collect::<Map<String, Value>>();
                    Ok(Some((name, Value::Object(input))))
                }
                TextCallKind::Tagged => {
                    tagged_call(js_trim(&rest["<tool_call>".len()..end - close.len()]))
                }
                TextCallKind::Textual { open, name } => serde_json::from_str(&rest[open..end])
                    .map(|input| Some((name, input)))
                    .map_err(|_| ()),
            };
            match parsed {
                Ok(Some((name, input))) => calls.push(TextToolCall {
                    id: format!("{prefix}_{now}_{}", calls.len()),
                    name,
                    input,
                }),
                Ok(None) => {}
                Err(()) => cleaned.push_str(&rest[..end]),
            }
            remaining = &rest[end..];
        }
        (cleaned, calls)
    }

    fn push_tool_call(&mut self, call: &Value, events: &mut Vec<Value>) {
        let key = call
            .get("index")
            .filter(|index| !index.is_null())
            .map_or_else(|| "0".to_owned(), Value::to_string);
        let function = call.get("function");
        let raw_name = function
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let name = restore_tool_name(
            raw_name.strip_prefix(OAUTH_TOOL_PREFIX).unwrap_or(raw_name),
            &self.aliases,
        );
        let arguments = function.and_then(|function| function.get("arguments"));
        let id = call
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let mut position = self.tools.iter().position(|(existing, _)| *existing == key);
        // The call is registered by its id. Its block start waits for the
        // name, which some upstreams send in a later chunk.
        if let (Some(id), None) = (id, position) {
            self.stop_thinking(events);
            self.stop_text(events);
            let block = ToolBlock {
                id: sanitize_tool_id(id),
                shim: tool_shim(&name),
                name: name.clone(),
                block_index: self.take_block_index(),
                arguments: String::new(),
                start_emitted: false,
            };
            position = Some(self.tools.len());
            self.tools.push((key, block));
        }
        let Some((_, tool)) = position.and_then(|position| self.tools.get_mut(position)) else {
            return;
        };
        if !name.is_empty() && !tool.start_emitted && tool.name.is_empty() {
            tool.shim = tool_shim(&name);
            tool.name = name;
        }
        if !tool.start_emitted
            && (!tool.name.is_empty() || arguments.is_some_and(|arguments| !arguments.is_null()))
        {
            tool.start_emitted = true;
            events.push(tool.start_event());
        }
        // An upstream may send the arguments as an object instead of JSON text.
        let incoming = match arguments {
            Some(Value::String(text)) => text.clone(),
            Some(value @ (Value::Object(_) | Value::Array(_))) => value.to_string(),
            _ => String::new(),
        };
        let added = append_arguments(&mut tool.arguments, &incoming);
        // A shimmed tool emits one corrected input at the finish instead.
        if tool.shim.is_none() && !added.is_empty() {
            events.push(input_json_delta(tool.block_index, &added));
        }
    }

    fn emit_finish(&mut self, reason: &str, events: &mut Vec<Value>) {
        self.finished = true;
        self.stop_thinking(events);
        let remaining = self.preamble.flush();
        if !remaining.is_empty() {
            self.push_content(&remaining, events);
        }
        let tail = self.dsml.finish();
        if !tail.is_empty() {
            self.push_visible(&tail, Vec::new(), events);
        }
        // A reasoning-only answer to a client that opted out of thinking is
        // relayed as text: a client reading the text block would otherwise see
        // an empty answer.
        if !self.text_started && !self.reasoning.is_empty() && self.thinking == Some(false) {
            self.open_text(events);
            events.push(text_delta(self.text_index, &self.reasoning));
        }
        self.stop_text(events);
        for (_, tool) in &mut self.tools {
            if !tool.start_emitted {
                tool.start_emitted = true;
                events.push(tool.start_event());
            }
            if let Some(shim) = tool.shim {
                let patched = apply_tool_shim(shim, &tool.arguments);
                events.push(input_json_delta(tool.block_index, &patched));
            }
            events.push(block_stop(tool.block_index));
        }
        let text_calls = std::mem::take(&mut self.text_calls);
        let reason = if text_calls.is_empty() {
            reason
        } else {
            "tool_calls"
        };
        for call in text_calls {
            let index = self.take_block_index();
            events.push(json!({
                "type": "content_block_start",
                "index": index,
                "content_block": call.block(&self.aliases),
            }));
            events.push(block_stop(index));
        }
        self.finish_reason = Some(reason.to_owned());
        let usage = self
            .usage
            .clone()
            .unwrap_or_else(|| json!({ "input_tokens": 0, "output_tokens": 0 }));
        events.push(json!({
            "type": "message_delta",
            "delta": { "stop_reason": stop_reason(reason) },
            "usage": usage,
        }));
        events.push(json!({ "type": "message_stop" }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stream cases whose finish chunk also carries a delta: the legacy
    /// emits that delta a second time when it releases the held finish.
    const REPLAYED_DELTA: [&str; 3] = [
        "finish chunk carries content, flushed",
        "finish chunk carries content, usage follows",
        "finish chunk carries reasoning, flushed",
    ];

    fn oracle() -> Value {
        serde_json::from_str(include_str!("messages_client_translation_oracle.json")).unwrap()
    }

    fn oracle_clock() -> u64 {
        1_700_000_000_000
    }

    fn cases<'a>(oracle: &'a Value, section: &str) -> &'a Vec<Value> {
        oracle[section].as_array().unwrap()
    }

    fn aliases_of(case: &Value) -> Vec<(String, String)> {
        case["toolNames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| {
                (
                    pair[0].as_str().unwrap().to_owned(),
                    pair[1].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    /// Equality up to the limits the module documents: the key order and the
    /// number spelling inside a JSON text, and the random part of a made-up
    /// tool id.
    fn same(actual: &Value, expected: &Value) -> bool {
        match (actual, expected) {
            (Value::Number(actual), Value::Number(expected)) => {
                actual.as_f64() == expected.as_f64()
            }
            (Value::String(actual), Value::String(expected)) => {
                if actual == expected {
                    return true;
                }
                if expected == "tool_00000000_0000_4000_8000_000000000000" {
                    return actual.len() == expected.len() && actual.starts_with("tool_");
                }
                if expected == "call_dsml_0000000000" {
                    return actual.strip_prefix("call_dsml_").is_some_and(|suffix| {
                        suffix.len() == 10 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
                    });
                }
                actual.starts_with(['{', '['])
                    && match (
                        serde_json::from_str::<Value>(actual),
                        serde_json::from_str::<Value>(expected),
                    ) {
                        (Ok(actual), Ok(expected)) => same(&actual, &expected),
                        _ => false,
                    }
            }
            (Value::Array(actual), Value::Array(expected)) => {
                actual.len() == expected.len()
                    && actual
                        .iter()
                        .zip(expected)
                        .all(|(actual, expected)| same(actual, expected))
            }
            (Value::Object(actual), Value::Object(expected)) => {
                actual.len() == expected.len()
                    && actual.iter().all(|(key, actual)| {
                        expected
                            .get(key)
                            .is_some_and(|expected| same(actual, expected))
                    })
            }
            _ => actual == expected,
        }
    }

    #[test]
    fn requests_match_the_legacy_translator() {
        let oracle = oracle();
        for case in cases(&oracle, "request") {
            let options = RequestOptions {
                preserve_cache_control: case["preserveCacheControl"] == true,
                ensure_user_turn: case["ensureUserTurn"] == true,
                responses_target: case["responsesTarget"] == true,
            };
            let actual = request_with_directive(
                case["model"].as_str().unwrap(),
                &case["body"],
                case["stream"] == true,
                options,
                js_trim(case["directive"].as_str().unwrap_or_default()),
            );
            assert!(
                same(&actual, &case["out"]),
                "request case {}:\n actual   {actual}\n expected {}",
                case["name"],
                case["out"]
            );
        }
    }

    #[test]
    fn whole_answers_match_the_legacy_converter() {
        let oracle = oracle();
        for case in cases(&oracle, "response") {
            let actual = chat_response_to_message(
                &case["body"],
                &aliases_of(case),
                case["thinking"].as_bool(),
                oracle_clock(),
            );
            if case["throws"] == true {
                assert_eq!(actual, Err(InvalidToolArguments), "{}", case["name"]);
                continue;
            }
            let actual = actual.unwrap();
            // The stop reason is aligned with the stream translator: where the
            // legacy converter passes an OpenAI finish reason through, the
            // expected value is the Anthropic one.
            let mut expected = case["out"].clone();
            let aligned = match expected["stop_reason"].as_str() {
                Some("length") => Some("max_tokens"),
                Some("content_filter") => Some("refusal"),
                Some("MALFORMED_FUNCTION_CALL") => Some("tool_use"),
                Some("function_call" | "") => Some("end_turn"),
                Some("end_turn" | "tool_use") | None => None,
                Some(other) => panic!("{}: unmapped legacy stop reason {other}", case["name"]),
            };
            if let Some(aligned) = aligned {
                expected["stop_reason"] = json!(aligned);
            }
            assert!(
                same(&actual, &expected),
                "response case {}:\n actual   {actual}\n expected {expected}",
                case["name"]
            );
        }
    }

    #[test]
    fn streams_match_the_legacy_translator() {
        let oracle = oracle();
        for case in cases(&oracle, "stream") {
            let name = case["name"].as_str().unwrap();
            let mut stream = MessagesStream::with_clock(
                case["thinking"].as_bool(),
                aliases_of(case),
                oracle_clock,
            );
            stream.preamble = preamble::Filter::new(
                case["directive"].as_str().unwrap_or_default().to_owned(),
                case["stripSystem"] == true,
            );
            let chunks = case["chunks"].as_array().unwrap();
            let outs = case["outs"].as_array().unwrap();
            for (step, (chunk, expected)) in chunks.iter().zip(outs).enumerate() {
                let actual = stream.push(Some(chunk));
                let mut expected = expected.as_array().unwrap().as_slice();
                if REPLAYED_DELTA.contains(&name) && expected.len() > actual.len() {
                    let (replayed, rest) = expected.split_at(expected.len() - actual.len());
                    assert!(
                        replayed
                            .iter()
                            .all(|event| event["type"] == "content_block_delta"),
                        "stream case {name} step {step}: {replayed:?}"
                    );
                    expected = rest;
                }
                let actual = Value::Array(actual);
                let expected = Value::Array(expected.to_vec());
                assert!(
                    same(&actual, &expected),
                    "stream case {name} step {step}:\n actual   {actual}\n expected {expected}"
                );
            }
            assert_eq!(
                stream.finish_reason(),
                case["finishReason"].as_str(),
                "stream case {name}"
            );
        }
    }

    #[test]
    fn dsml_each_possible_chunk_cut_matches_the_whole_answer() {
        let text = "Before <｜DSML｜:read><path>📚</path></|DSML|:Read> after";
        let message = chat_response_to_message(
            &json!({"choices":[{"message":{"content":text},"finish_reason":"stop"}]}),
            &[],
            None,
            oracle_clock(),
        )
        .unwrap();
        assert_eq!(message["stop_reason"], "tool_use");
        assert_eq!(message["content"][0]["text"], "Before  after");
        assert_eq!(message["content"][1]["name"], "Read");
        assert_eq!(message["content"][1]["input"], json!({"path":"📚"}));
        for (cut, _) in text.char_indices() {
            let mut stream = MessagesStream::with_clock(None, Vec::new(), oracle_clock);
            let mut events = Vec::new();
            for part in [&text[..cut], &text[cut..]] {
                events.extend(stream.push(Some(&json!({"choices":[{"delta":{"content":part}}]}))));
            }
            events.extend(stream.push(Some(
                &json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
            )));
            events.extend(stream.push(Some(
                &json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4}}),
            )));
            assert!(stream.finish().is_empty());
            let visible: String = events
                .iter()
                .filter_map(|event| event["delta"]["text"].as_str())
                .collect();
            assert_eq!(visible, "Before  after", "cut {cut}");
            let tools: Vec<_> = events
                .iter()
                .filter(|event| event["content_block"]["type"] == "tool_use")
                .collect();
            assert_eq!(tools.len(), 1, "cut {cut}");
            assert_eq!(
                tools[0]["content_block"]["input"],
                message["content"][1]["input"]
            );
            assert_eq!(tools[0]["content_block"]["name"], "Read");
            assert_eq!(events[events.len() - 2]["delta"]["stop_reason"], "tool_use");
            assert_eq!(events[events.len() - 2]["usage"]["output_tokens"], 4);
        }
    }

    #[test]
    fn dsml_orphan_closers_and_incomplete_calls_never_leak() {
        for text in [
            "safe</parameter>\n</invoke>\n</｜DSML｜tool_calls>\n",
            "safe<｜DSML｜:read><path>unfinished",
            "safe<|DS",
        ] {
            let mut scanner = dsml::Scanner::default();
            let mut visible = String::new();
            for ch in text.chars() {
                let (output, calls) = scanner.push(&ch.to_string());
                assert!(calls.is_empty());
                visible.push_str(&output);
            }
            visible.push_str(&scanner.finish());
            assert_eq!(visible, "safe");
        }
        for text in [
            "normal </parameter> and 2 <",
            "ordinary <|token",
            "<|endoftext|>",
            "x </invoke>",
        ] {
            let mut scanner = dsml::Scanner::default();
            let mut visible = String::new();
            for ch in text.chars() {
                let (output, calls) = scanner.push(&ch.to_string());
                assert!(calls.is_empty());
                visible.push_str(&output);
            }
            assert_eq!(visible + &scanner.finish(), text);
        }
    }

    #[test]
    fn partial_directive_divergence_releases_the_matching_prefix_once() {
        let mut filter = preamble::Filter::new("Speak plainly".to_owned(), false);
        assert_eq!(filter.push("Spe".to_owned()), "");
        assert_eq!(filter.push("aking".to_owned()), "Speaking");
        assert_eq!(filter.push("Speak plainly".to_owned()), "Speak plainly");
        assert_eq!(filter.flush(), "");
    }

    #[test]
    fn nvidia_definition_choice_and_history_match_the_default_executor() {
        for case in cases(&oracle(), "nvidia") {
            let body = &case["body"];
            let mut request =
                request_with_directive("m", body, false, RequestOptions::default(), "");
            normalize_tool_names(&mut request, Some("nvidia"));
            assert_eq!(request, case["chat"]);
            let aliases = request_tool_names(body, Some("nvidia"));
            for pair in case["aliases"].as_array().unwrap() {
                assert_eq!(
                    restore_tool_name(pair[0].as_str().unwrap(), &aliases),
                    pair[1]
                );
            }
        }
    }

    #[test]
    fn a_whole_answer_never_carries_an_openai_finish_reason() {
        for (finish, expected) in [
            ("stop", "end_turn"),
            ("length", "max_tokens"),
            ("tool_calls", "tool_use"),
            ("content_filter", "refusal"),
            ("function_call", "end_turn"),
            ("MALFORMED_FUNCTION_CALL", "tool_use"),
            ("", "end_turn"),
        ] {
            let body = json!({
                "id": "chatcmpl-1",
                "model": "m",
                "choices": [{ "message": { "content": "x" }, "finish_reason": finish }],
            });
            let message = chat_response_to_message(&body, &[], None, oracle_clock()).unwrap();
            assert_eq!(message["stop_reason"], expected, "{finish}");
        }
    }

    #[test]
    fn a_finish_chunk_with_text_is_not_replayed() {
        let mut stream = MessagesStream::with_clock(None, Vec::new(), oracle_clock);
        let chunk = json!({
            "id": "chatcmpl-abc12345",
            "model": "m",
            "choices": [{ "index": 0, "delta": { "content": "once" }, "finish_reason": "stop" }],
        });
        let mut events = stream.push(Some(&chunk));
        events.extend(stream.finish());
        let text: String = events
            .iter()
            .filter_map(|event| event["delta"]["text"].as_str())
            .collect();
        assert_eq!(text, "once");
        assert_eq!(events.last().unwrap()["type"], "message_stop");
        assert!(stream.finish().is_empty());
        assert!(stream.usage().is_none());
    }

    #[test]
    fn values_the_legacy_crashes_on_are_skipped() {
        let body = json!({
            "max_tokens": "many",
            "system": [null, { "type": "text", "text": "sys" }],
            "messages": [null, { "role": "user", "content": [null, { "type": "text", "text": "hi" }] }],
        });
        let chat = request_to_chat("m", &body, false, RequestOptions::default());
        assert_eq!(
            chat,
            json!({
                "model": "m",
                "stream": false,
                "messages": [
                    { "role": "system", "content": "sys" },
                    { "role": "user", "content": "hi" },
                ],
            })
        );
    }

    #[test]
    fn events_are_framed_with_their_type() {
        let frame = sse_frame(&json!({ "type": "message_stop" }));
        assert_eq!(
            frame,
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
    }

    #[test]
    fn thinking_intent_follows_the_request() {
        assert!(requested_thinking(
            &json!({ "thinking": { "type": "enabled" } })
        ));
        assert!(requested_thinking(
            &json!({ "thinking": { "type": "adaptive" } })
        ));
        assert!(!requested_thinking(
            &json!({ "thinking": { "type": "disabled" } })
        ));
        assert!(!requested_thinking(&json!({})));
        assert!(now_ms() > oracle_clock());
    }
}
