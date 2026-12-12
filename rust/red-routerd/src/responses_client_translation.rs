//! An OpenAI Responses client served through the OpenAI Chat hub: the request
//! becomes a Chat Completions request and a whole Chat answer becomes a
//! Responses object. The stream direction lives in `responses_client_stream`.
//!
//! Ported from the legacy translator hub:
//!
//! - request: `open-sse/translator/request/openai-responses.ts`
//!   (`openaiResponsesToOpenAIRequest`), `utils/responsesInputNormalization.ts`
//!   (`normalizeResponsesInputForChat`), `openai-responses/additionalTools.ts`
//!   and `openai-responses/namespaceFlatten.ts`;
//! - the token field step of `handlers/chatCore/sanitization.ts`
//!   (`sanitizeChatRequestBody`) for a Chat target;
//! - whole answer: `handlers/responseSanitizer.ts`
//!   (`convertOpenAIResponseToResponses`, reached through
//!   `sanitizeResponsesApiResponse`) and the custom tool and namespace restore
//!   of `handlers/chatCore/nonStreamingClientTranslate.ts`.
//!
//! What the request translation keeps and drops follows the legacy code, not
//! the Responses reference: `previous_response_id` stays on the body (the
//! state policy in `responses_state` owns it), `store` survives only as the
//! `_omnirouteResponsesStore` marker of an account that stores Responses
//! state, `verbosity` and `prompt_cache_key` survive only for the `openai` and
//! `codex` destinations, `background` is dropped, `max_output_tokens` is left
//! for `chat_token_field`, and a `reasoning` input item is replayed as
//! `reasoning_content` only when the target needs reasoning replay.
//!
//! Differences from the legacy code, all on values a client does not send in
//! practice: a JSON fragment the legacy code builds with `JSON.stringify`
//! (object tool arguments, an object tool output) has its keys sorted here,
//! because `serde_json::Value` sorts object keys; and a whole answer with no
//! `choices` list is not translated (the legacy code then sanitizes it as a
//! Responses body, which the Chat hub never produces).

use crate::{
    reasoning_placeholder::strip_internal_reasoning_placeholder,
    responses_helpers::{
        normalize_reasoning_effort, normalize_verbosity, should_request_summarized_thinking,
    },
    responses_request::RESPONSES_STORE_MARKER,
    responses_stream_pure::extract_replayable_reasoning_text,
    responses_tool_identity::{plaintext_collaboration_fields, resolve_request_tool_identity},
};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

/// The marker the Copilot client's reasoning summary request leaves for the
/// Claude translator (legacy `COPILOT_REASONING_SUMMARY_MARKER`).
pub(crate) const COPILOT_REASONING_SUMMARY_MARKER: &str = "_omnirouteCopilotReasoningSummary";
/// Chat function names are commonly capped at 64 characters.
const MAX_TOOL_NAME_LEN: usize = 64;
const TOOL_IMAGE_PLACEHOLDER: &str =
    "[Image omitted: not supported on Chat Completions tool results]";

/// The legacy per-credential switches of the Responses request translation.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RequestOptions<'a> {
    /// The destination provider id (legacy `credentials.provider`): only
    /// `openai` and `codex` keep `verbosity` and `prompt_cache_key`.
    pub provider: Option<&'a str>,
    /// The account stores Responses state (legacy `openaiStoreEnabled`).
    pub store_enabled: bool,
    /// The target needs reasoning replay (legacy `_preserveReasoningContent`).
    pub preserve_reasoning_content: bool,
    /// The client is GitHub Copilot (legacy `_copilotClient`).
    pub copilot_client: bool,
}

/// A Responses feature the Chat hub cannot represent: HTTP 400 with the
/// `unsupported_feature` error type (legacy `unsupportedFeature`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnsupportedFeature {
    pub message: String,
}

impl UnsupportedFeature {
    pub(crate) const STATUS: u16 = 400;
    pub(crate) const ERROR_TYPE: &'static str = "unsupported_feature";
}

fn unsupported(message: String) -> UnsupportedFeature {
    UnsupportedFeature { message }
}

/// What the answer side needs to know about the request it answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ResponseContext {
    /// Chat wire names of the custom (freeform) tools the request declared.
    pub custom_tool_names: BTreeSet<String>,
    /// Names of the tools the request declared with a JSON schema.
    pub tool_schema_names: BTreeSet<String>,
    /// Chat wire name to the `{namespace, name}` a namespace tool declared.
    pub identities: Map<String, Value>,
    /// The number of choices the request asked for (`n`).
    pub expected_choices: i64,
}

impl ResponseContext {
    /// What the legacy chat core reads off the client request before any
    /// translation: the custom tool names (`collectResponsesCustomToolNames`),
    /// the tool schema names (`extractToolSchemaMap`) and `n`.
    pub(crate) fn for_request(body: &Value) -> Self {
        let root = body.as_object();
        let empty = Vec::new();
        let input = root
            .and_then(|root| root.get("input"))
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        let tools = root.and_then(|root| root.get("tools"));
        Self {
            custom_tool_names: collect_custom_tool_names(tools, input),
            tool_schema_names: tool_schema_names(tools),
            identities: Map::new(),
            expected_choices: root
                .and_then(|root| root.get("n"))
                .and_then(Value::as_i64)
                .unwrap_or(1),
        }
    }
}

/// A translated request: the Chat body and what the answer side needs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChatRequest {
    pub body: Value,
    pub response: ResponseContext,
    /// The client asked for a background run, which is served synchronously
    /// (legacy `BACKGROUND_DEGRADE` log marker). The request path serves it
    /// without the log line; the oracle tests read the flag.
    #[cfg_attr(not(test), allow(dead_code))]
    pub background: bool,
}

fn record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// Legacy `toString(value)`: strings only, otherwise empty.
fn text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or("")
}

fn type_of(record: &Map<String, Value>) -> &str {
    text(record.get("type"))
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// JavaScript `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// JavaScript `JSON.stringify(value)`, with sorted object keys.
fn stringify(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// JavaScript `String(value)` for a primitive.
fn primitive_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => stringify(other),
    }
}

fn object(entries: Vec<(&str, Value)>) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

// ---------------------------------------------------------------------------
// Namespace tool names
// ---------------------------------------------------------------------------

/// Legacy `flattenNamespaceToolName` (#8295): a namespace tool group's name
/// and a child leaf folded into one collision-safe Chat function name. No
/// namespace gives the bare leaf; a leaf that already carries `__` is kept; a
/// name past 64 UTF-16 units is cut to 56 and closed with `_` and seven hex
/// digits of its SHA-256.
pub(crate) fn flatten_namespace_tool_name(namespace: &str, leaf: &str) -> String {
    if namespace.is_empty() || leaf.contains("__") {
        return leaf.to_owned();
    }
    let qualified = if namespace.ends_with("__") {
        format!("{namespace}{leaf}")
    } else {
        format!("{namespace}__{leaf}")
    };
    let units: Vec<u16> = qualified.encode_utf16().collect();
    if units.len() <= MAX_TOOL_NAME_LEN {
        return qualified;
    }
    let hash = hex::encode(Sha256::digest(qualified.as_bytes()));
    format!(
        "{}_{}",
        String::from_utf16_lossy(&units[..MAX_TOOL_NAME_LEN - 8]),
        &hash[..7]
    )
}

// ---------------------------------------------------------------------------
// Input normalization (legacy `normalizeResponsesInputForChat`)
// ---------------------------------------------------------------------------

fn user_text_message(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "user",
        "content": [{"type": "input_text", "text": text}],
    })
}

fn is_agent_message(item: &Map<String, Value>) -> bool {
    type_of(item) == "agent_message" || text(item.get("role")) == "agent_message"
}

/// Legacy `collectAgentMessageText`: the plain text of a Codex agent message,
/// or nothing when a part is encrypted or is not text.
fn agent_message_text(item: &Map<String, Value>) -> Option<String> {
    if let Some(Value::String(content)) = item.get("content") {
        return Some(content.clone());
    }
    if let Some(Value::String(content)) = item.get("text") {
        return Some(content.clone());
    }
    let parts = item.get("content")?.as_array()?;
    let mut lines = Vec::new();
    for part in parts {
        if let Value::String(line) = part {
            lines.push(line.as_str());
            continue;
        }
        let part = part.as_object()?;
        if !matches!(type_of(part), "input_text" | "output_text" | "text") {
            return None;
        }
        lines.push(part.get("text")?.as_str()?);
    }
    Some(lines.join("\n"))
}

/// Legacy `normalizeResponsesInputItemForChat`.
fn normalize_input_item(value: &Value) -> Value {
    if let Value::String(content) = value {
        return user_text_message(content);
    }
    let Some(item) = value.as_object() else {
        return value.clone();
    };
    if is_agent_message(item) {
        return match agent_message_text(item).filter(|text| !js_trim(text).is_empty()) {
            Some(content) => json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "input_text", "text": content}],
            }),
            // An encrypted or malformed agent message has no Chat form; it is
            // dropped like the other Responses-only metadata.
            None => json!({"type": "reasoning"}),
        };
    }
    let has_type = !type_of(item).is_empty();
    let has_role = !text(item.get("role")).is_empty();
    if has_type || has_role {
        let mut item = item.clone();
        if !has_type {
            item.insert("type".to_owned(), json!("message"));
        }
        return Value::Object(item);
    }
    if let Some(Value::String(content)) = item.get("text") {
        return user_text_message(content);
    }
    if let Some(content) = item.get("content") {
        return json!({"type": "message", "role": "user", "content": content});
    }
    value.clone()
}

fn normalize_input(input: Option<&Value>) -> Vec<Value> {
    match input {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().map(normalize_input_item).collect(),
        Some(item) => vec![normalize_input_item(item)],
    }
}

// ---------------------------------------------------------------------------
// Tool declarations (legacy `additionalTools.ts`)
// ---------------------------------------------------------------------------

/// A tool's own trimmed `name`, else its nested `function.name`.
fn tool_name(value: &Value) -> &str {
    let Some(tool) = value.as_object() else {
        return "";
    };
    let name = js_trim(text(tool.get("name")));
    if !name.is_empty() {
        return name;
    }
    js_trim(text(
        record(tool.get("function")).and_then(|function| function.get("name")),
    ))
}

fn is_namespace(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|tool| type_of(tool) == "namespace")
}

fn merge_namespace_tools(first: Option<&Value>, second: Option<&Value>) -> Vec<Value> {
    let mut merged = Vec::new();
    let mut seen = HashSet::new();
    for source in [first, second] {
        let Some(Value::Array(tools)) = source else {
            continue;
        };
        for tool in tools {
            let name = tool_name(tool);
            if !name.is_empty() && !seen.insert(name.to_owned()) {
                continue;
            }
            merged.push(tool.clone());
        }
    }
    merged
}

/// Legacy `collectResponsesTools`: the top-level `tools` followed by the
/// tools of every `additional_tools` input item. An earlier declaration wins
/// a name collision, namespaces of the same name are merged, a namespace
/// member shadowed by a top-level tool is dropped, and unnamed hosted tools
/// are kept as they are.
fn collect_responses_tools(root_tools: Option<&Value>, input_items: &[Value]) -> Vec<Value> {
    let empty = Vec::new();
    let mut sources: Vec<&Vec<Value>> =
        vec![root_tools.and_then(Value::as_array).unwrap_or(&empty)];
    for item in input_items {
        let Some(item) = item.as_object() else {
            continue;
        };
        if type_of(item) == "additional_tools" {
            if let Some(Value::Array(tools)) = item.get("tools") {
                sources.push(tools);
            }
        }
    }
    let explicit: HashSet<&str> = sources
        .iter()
        .flat_map(|tools| tools.iter())
        .filter(|tool| !is_namespace(tool))
        .map(tool_name)
        .filter(|name| !name.is_empty())
        .collect();

    let mut merged: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut namespaces: HashMap<String, usize> = HashMap::new();
    for source in &sources {
        for tool in source.iter() {
            let namespace = tool.as_object().filter(|tool| type_of(tool) == "namespace");
            let Some(namespace) = namespace else {
                let name = tool_name(tool);
                if !name.is_empty() && !seen.insert(format!("name:{name}")) {
                    continue;
                }
                merged.push(tool.clone());
                continue;
            };
            let name = tool_name(tool);
            let members = match namespace.get("tools") {
                Some(Value::Array(members)) => Some(Value::Array(
                    members
                        .iter()
                        .filter(|member| !explicit.contains(tool_name(member)))
                        .cloned()
                        .collect(),
                )),
                other => other.cloned(),
            };
            if let Some(index) = namespaces.get(name).copied() {
                let existing = merged[index].as_object().cloned().unwrap_or_default();
                let tools = merge_namespace_tools(existing.get("tools"), members.as_ref());
                let mut combined = namespace.clone();
                combined.extend(existing);
                combined.insert("tools".to_owned(), Value::Array(tools));
                merged[index] = Value::Object(combined);
                continue;
            }
            if !name.is_empty() {
                namespaces.insert(name.to_owned(), merged.len());
            }
            let mut entry = namespace.clone();
            match members {
                Some(members) => entry.insert("tools".to_owned(), members),
                None => entry.remove("tools"),
            };
            merged.push(Value::Object(entry));
        }
    }
    merged
}

fn visit_custom_tools(tools: &[Value], namespace: &str, names: &mut BTreeSet<String>) {
    for value in tools {
        let Some(tool) = value.as_object() else {
            continue;
        };
        let name = tool_name(value);
        if type_of(tool) == "custom" && !name.is_empty() {
            names.insert(flatten_namespace_tool_name(namespace, name));
        }
        if type_of(tool) == "namespace" {
            if let Some(Value::Array(members)) = tool.get("tools") {
                visit_custom_tools(members, name, names);
            }
        }
    }
}

/// Legacy `collectResponsesCustomToolNames`: the Chat wire names of the custom
/// tools a request declares, at the top level, inside a namespace or in an
/// `additional_tools` input item.
pub(crate) fn collect_custom_tool_names(
    root_tools: Option<&Value>,
    input_items: &[Value],
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    visit_custom_tools(
        &collect_responses_tools(root_tools, input_items),
        "",
        &mut names,
    );
    names
}

/// The names of legacy `extractToolSchemaMap`: every tool, in the Chat or the
/// flat Responses shape, that declares an object schema.
pub(crate) fn tool_schema_names(tools: Option<&Value>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let Some(Value::Array(tools)) = tools else {
        return names;
    };
    for tool in tools {
        let Some(item) = tool.as_object() else {
            continue;
        };
        let function = record(item.get("function"));
        let name = match function.and_then(|function| function.get("name")) {
            Some(Value::String(name)) => name.as_str(),
            _ => text(item.get("name")),
        };
        let name = js_trim(name);
        if name.is_empty() {
            continue;
        }
        let schema = [
            function.and_then(|function| function.get("parameters")),
            item.get("parameters"),
            item.get("input_schema"),
        ]
        .into_iter()
        .flatten()
        .find(|value| !value.is_null());
        if schema.is_some_and(Value::is_object) {
            names.insert(name.to_owned());
        }
    }
    names
}

fn has_type_prefix(tool_type: &str, prefix: &str) -> bool {
    tool_type.starts_with(prefix)
}

fn custom_tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"input": {"type": "string"}},
        "required": ["input"],
        "additionalProperties": false,
    })
}

fn function_tool(function: Map<String, Value>) -> Value {
    json!({"type": "function", "function": function})
}

/// The Chat tools one Responses tool declaration becomes (legacy tools
/// `flatMap`): none for a hosted tool with no Chat form, several for a
/// namespace group.
fn chat_tools(value: &Value, identities: &mut Map<String, Value>) -> Vec<Value> {
    let empty = Map::new();
    let tool = value.as_object().unwrap_or(&empty);
    if truthy(tool.get("function")) {
        return vec![value.clone()];
    }
    let tool_type = type_of(tool);
    if tool_type == "namespace" {
        let namespace = text(tool.get("name"));
        let Some(Value::Array(members)) = tool.get("tools") else {
            return Vec::new();
        };
        return members
            .iter()
            .filter_map(Value::as_object)
            .filter(|member| !text(member.get("name")).is_empty())
            .map(|member| {
                let leaf = text(member.get("name"));
                let wire = flatten_namespace_tool_name(namespace, leaf);
                if !namespace.is_empty() {
                    identities.insert(wire.clone(), json!({"namespace": namespace, "name": leaf}));
                }
                let parameters = if type_of(member) == "custom" {
                    custom_tool_schema()
                } else {
                    [member.get("parameters"), member.get("input_schema")]
                        .into_iter()
                        .flatten()
                        .find(|value| !value.is_null())
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object", "properties": {}}))
                };
                let mut function = object(vec![
                    ("name", json!(wire)),
                    ("description", json!(text(member.get("description")))),
                    ("parameters", parameters),
                ]);
                if let Some(strict) = member.get("strict") {
                    function.insert("strict".to_owned(), strict.clone());
                }
                function_tool(function)
            })
            .collect();
    }
    if has_type_prefix(tool_type, "tool_search") {
        // A client-executed tool (Codex resolves it locally): hiding it breaks
        // deferred tool loading, so it becomes a normal function (#7532).
        let name = Some(text(tool.get("name")))
            .filter(|name| !name.is_empty())
            .unwrap_or("tool_search");
        let description = Some(text(tool.get("description")))
            .filter(|description| !description.is_empty())
            .unwrap_or("Search for additional deferred tools by query.");
        let parameters = tool
            .get("parameters")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| {
                json!({
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Natural-language or keyword query over available tools.",
                        },
                    },
                    "required": ["query"],
                })
            });
        return vec![function_tool(object(vec![
            ("name", json!(name)),
            ("description", json!(description)),
            ("parameters", parameters),
        ]))];
    }
    if has_type_prefix(tool_type, "web_search") {
        return vec![value.clone()];
    }
    if has_type_prefix(tool_type, "x_search") {
        return Vec::new();
    }
    if tool_type == "local_shell" {
        return vec![function_tool(object(vec![
            ("name", json!("shell")),
            (
                "description",
                json!("Run a shell command and return its output."),
            ),
            (
                "parameters",
                json!({
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "Command and arguments to execute.",
                        },
                        "workdir": {"type": "string", "description": "Working directory."},
                        "timeout_ms": {"type": "number", "description": "Timeout in milliseconds."},
                    },
                    "required": ["command"],
                }),
            ),
        ]))];
    }
    // A hosted tool with no name (Codex `request_user_input`) has no Chat
    // function form; an empty name is rejected by strict upstreams.
    let Some(Value::String(name)) = tool.get("name") else {
        return Vec::new();
    };
    if js_trim(name).is_empty() {
        return Vec::new();
    }
    let mut function = object(vec![
        ("name", json!(name)),
        ("description", json!(text(tool.get("description")))),
    ]);
    if tool_type == "custom" {
        // A freeform tool has no parameters; the model fills `{input}` (#1007).
        function.insert("parameters".to_owned(), custom_tool_schema());
    } else if let Some(parameters) = tool.get("parameters") {
        function.insert("parameters".to_owned(), parameters.clone());
    }
    if let Some(strict) = tool.get("strict") {
        function.insert("strict".to_owned(), strict.clone());
    }
    vec![function_tool(function)]
}

// ---------------------------------------------------------------------------
// Conversation items
// ---------------------------------------------------------------------------

/// Legacy `toolOutputContentToString` (#8459): a tool output as the text a
/// Chat `tool` message carries. Text parts are joined by line, an image part
/// becomes a placeholder, and a missing output stays missing.
fn tool_output_text(output: Option<&Value>) -> Option<String> {
    let output = output?;
    let parts = match output {
        Value::String(content) => return Some(content.clone()),
        Value::Array(parts) => parts,
        other => return Some(stringify(other)),
    };
    let mut lines = Vec::new();
    for part in parts {
        let Some(part_record) = part.as_object() else {
            lines.push(if part.is_array() {
                stringify(part)
            } else {
                primitive_string(part)
            });
            continue;
        };
        match type_of(part_record) {
            "input_text" | "output_text" => {
                let content = text(part_record.get("text"));
                if !content.is_empty() {
                    lines.push(content.to_owned());
                }
            }
            "input_image" => lines.push(TOOL_IMAGE_PLACEHOLDER.to_owned()),
            _ => lines.push(stringify(part)),
        }
    }
    Some(lines.join("\n"))
}

fn image_part(url: &str, detail: Option<&Value>) -> Value {
    let mut image = object(vec![("url", json!(url))]);
    if let Some(detail) = detail {
        image.insert("detail".to_owned(), detail.clone());
    }
    json!({"type": "image_url", "image_url": image})
}

/// Legacy `toolOutputImagesToChatParts` (#14111): the images of a tool output
/// as Chat `image_url` parts, carried by a user message after the tool one.
fn tool_output_images(output: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(parts)) = output else {
        return Vec::new();
    };
    parts
        .iter()
        .filter_map(Value::as_object)
        .filter(|part| type_of(part) == "input_image")
        .filter_map(|part| {
            let url = text(part.get("image_url"));
            (!url.is_empty()).then(|| image_part(url, part.get("detail")))
        })
        .collect()
}

/// One Responses message content part as a Chat content part.
fn chat_part(value: &Value) -> Value {
    let Some(part) = value.as_object() else {
        return value.clone();
    };
    match type_of(part) {
        "input_text" | "output_text" => json!({"type": "text", "text": text(part.get("text"))}),
        "refusal" => json!({"type": "text", "text": text(part.get("refusal"))}),
        "input_image" => image_part(text(part.get("image_url")), part.get("detail")),
        "input_file" => {
            let file: Map<String, Value> = ["file_data", "file_id", "file_url", "filename"]
                .into_iter()
                .filter_map(|key| Some((key.to_owned(), part.get(key)?.clone())))
                .collect();
            json!({"type": "file", "file": file})
        }
        _ => value.clone(),
    }
}

fn arguments_text(arguments: Option<&Value>) -> String {
    match arguments {
        Some(Value::String(arguments)) => arguments.clone(),
        None | Some(Value::Null) => "{}".to_owned(),
        Some(other) => stringify(other),
    }
}

fn tool_call(id: &str, name: &str, arguments: String) -> Value {
    json!({
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments},
    })
}

/// Legacy `normalizeRoleBasedToolCalls`: the Chat `tool_calls` a role-based
/// assistant item carries, without the ones missing a name or an id.
fn role_based_tool_calls(value: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(calls)) = value else {
        return Vec::new();
    };
    calls
        .iter()
        .filter_map(|call| {
            let call = call.as_object()?;
            let function = record(call.get("function"));
            let name = js_trim(text(function.and_then(|function| function.get("name"))));
            let id = js_trim(text(call.get("id")));
            (!name.is_empty() && !id.is_empty()).then(|| {
                tool_call(
                    id,
                    name,
                    arguments_text(function.and_then(|function| function.get("arguments"))),
                )
            })
        })
        .collect()
}

fn append_reasoning(current: Option<&Value>, next: &str) -> String {
    match current.and_then(Value::as_str) {
        Some(existing) if !existing.is_empty() => format!("{existing}\n\n{next}"),
        _ => next.to_owned(),
    }
}

/// The Chat messages under construction: consecutive assistant items of the
/// Responses input fold into one assistant message.
#[derive(Default)]
struct Turns {
    messages: Vec<Value>,
    assistant: Option<Map<String, Value>>,
    pending_reasoning: String,
}

impl Turns {
    fn flush_assistant(&mut self) {
        if let Some(message) = self.assistant.take() {
            self.messages.push(Value::Object(message));
        }
    }

    fn flush_reasoning(&mut self) {
        if !self.pending_reasoning.is_empty() {
            let reasoning = std::mem::take(&mut self.pending_reasoning);
            self.messages.push(json!({
                "role": "assistant",
                "content": null,
                "reasoning_content": reasoning,
            }));
        }
    }

    fn push_tool_call(&mut self, call: Value) {
        if self.assistant.is_none() {
            let mut message = object(vec![("role", json!("assistant")), ("content", Value::Null)]);
            if !self.pending_reasoning.is_empty() {
                let reasoning = std::mem::take(&mut self.pending_reasoning);
                message.insert("reasoning_content".to_owned(), json!(reasoning));
            }
            self.assistant = Some(message);
        }
        if let Some(message) = self.assistant.as_mut() {
            let mut calls = match message.remove("tool_calls") {
                Some(Value::Array(calls)) => calls,
                _ => Vec::new(),
            };
            calls.push(call);
            message.insert("tool_calls".to_owned(), Value::Array(calls));
        }
    }

    fn push_tool_result(&mut self, call_id: &str, content: Option<String>, output: Option<&Value>) {
        self.flush_assistant();
        let mut message = object(vec![
            ("role", json!("tool")),
            ("tool_call_id", json!(call_id)),
        ]);
        if let Some(content) = content {
            message.insert("content".to_owned(), json!(content));
        }
        self.messages.push(Value::Object(message));
        // A Chat `tool` message is text-only: a user message carries the images.
        let images = tool_output_images(output);
        if !images.is_empty() {
            self.messages
                .push(json!({"role": "user", "content": images}));
        }
    }

    fn push_message(&mut self, item: &Map<String, Value>) {
        let item_role = text(item.get("role"));
        let role = if item_role == "agent_message" {
            "assistant"
        } else {
            item_role
        };
        if role != "assistant" {
            self.flush_assistant();
            self.flush_reasoning();
        }
        if item_role == "tool" {
            let content = item.get("content");
            self.push_tool_result(
                text(item.get("tool_call_id")),
                tool_output_text(content),
                content,
            );
            return;
        }
        let content = match item.get("content") {
            Some(Value::Array(parts)) => Some(Value::Array(parts.iter().map(chat_part).collect())),
            other => other.cloned(),
        };
        if role != "assistant" {
            let mut message = object(vec![("role", json!(role))]);
            if let Some(content) = content {
                message.insert("content".to_owned(), content);
            }
            self.messages.push(Value::Object(message));
            return;
        }
        let calls = role_based_tool_calls(item.get("tool_calls"));
        let has_content = content.as_ref().is_some_and(|content| !content.is_null());
        if !calls.is_empty() || self.assistant.is_none() {
            self.flush_assistant();
            let mut message = object(vec![("role", json!(role))]);
            if let Some(content) = content {
                message.insert("content".to_owned(), content);
            }
            if !calls.is_empty() {
                message.insert("tool_calls".to_owned(), Value::Array(calls));
            }
            self.assistant = Some(message);
        } else if let Some(message) = self.assistant.as_mut() {
            if has_content {
                let existing = match message.remove("content") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(parts)) => Some(parts),
                    Some(other) => Some(vec![other]),
                };
                let content = match (existing, content) {
                    (Some(mut parts), Some(Value::Array(more))) => {
                        parts.extend(more);
                        Value::Array(parts)
                    }
                    (Some(mut parts), Some(other)) => {
                        parts.push(other);
                        Value::Array(parts)
                    }
                    (_, content) => content.unwrap_or(Value::Null),
                };
                message.insert("content".to_owned(), content);
            }
        }
        if !self.pending_reasoning.is_empty() {
            let reasoning = std::mem::take(&mut self.pending_reasoning);
            if let Some(message) = self.assistant.as_mut() {
                let joined = append_reasoning(message.get("reasoning_content"), &reasoning);
                message.insert("reasoning_content".to_owned(), json!(joined));
            }
        }
    }

    fn push_reasoning(&mut self, reasoning: &str) {
        match self.assistant.as_mut() {
            Some(message) => {
                let joined = append_reasoning(message.get("reasoning_content"), reasoning);
                message.insert("reasoning_content".to_owned(), json!(joined));
            }
            None => {
                self.pending_reasoning = if self.pending_reasoning.is_empty() {
                    reasoning.to_owned()
                } else {
                    format!("{}\n\n{reasoning}", self.pending_reasoning)
                };
            }
        }
    }
}

fn wire_name(item: &Map<String, Value>) -> String {
    let leaf = js_trim(text(item.get("name")));
    if leaf.is_empty() {
        String::new()
    } else {
        flatten_namespace_tool_name(text(item.get("namespace")), leaf)
    }
}

fn convert_input(
    items: &[Value],
    preserve_reasoning_content: bool,
) -> Result<Vec<Value>, UnsupportedFeature> {
    let mut turns = Turns::default();
    let empty = Map::new();
    for value in items {
        let item = value.as_object().unwrap_or(&empty);
        // Droid CLI sends role-based items with no `type`.
        let item_type = match type_of(item) {
            "" if truthy(item.get("role")) => "message",
            other => other,
        };
        match item_type {
            "message" => turns.push_message(item),
            "function_call" => {
                // A call with no name loops on a placeholder tool; one with no
                // call id can never be matched to its output (#2893).
                let name = wire_name(item);
                if name.is_empty() || js_trim(text(item.get("call_id"))).is_empty() {
                    continue;
                }
                turns.push_tool_call(tool_call(
                    text(item.get("call_id")),
                    &name,
                    arguments_text(item.get("arguments")),
                ));
            }
            "function_call_output" => {
                let output = item.get("output");
                turns.push_tool_result(text(item.get("call_id")), tool_output_text(output), output);
            }
            "custom_tool_call" => {
                // The raw input of a freeform tool is wrapped as `{input}`,
                // the schema the tool declaration advertises.
                let name = wire_name(item);
                if name.is_empty() {
                    continue;
                }
                let arguments = match item.get("input") {
                    Some(input) => stringify(&json!({"input": input})),
                    None => "{}".to_owned(),
                };
                turns.push_tool_call(tool_call(text(item.get("call_id")), &name, arguments));
            }
            "custom_tool_call_output" => {
                let output = item.get("output");
                let raw = tool_output_text(output);
                // `{"output": "...", "metadata": {...}}` unwraps to its text.
                let unwrapped = raw
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .and_then(|parsed| match parsed.get("output") {
                        Some(Value::String(content)) => Some(content.clone()),
                        _ => None,
                    });
                turns.push_tool_result(text(item.get("call_id")), unwrapped.or(raw), output);
            }
            "reasoning" => {
                // Only plaintext reasoning crosses into Chat; opaque state and
                // its display summary have no Chat replay form.
                if preserve_reasoning_content {
                    let reasoning = extract_replayable_reasoning_text(value);
                    if !reasoning.is_empty() {
                        turns.push_reasoning(&reasoning);
                    }
                }
            }
            "tool_search_call" | "tool_search_result" | "web_search_call" | "additional_tools"
            | "agent_message" => {}
            _ if text(item.get("role")) == "agent_message" => {}
            other => {
                let shown = if other.is_empty() { "missing" } else { other };
                return Err(unsupported(format!(
                    "Unsupported Responses API feature: input item type '{shown}' cannot be represented in Chat Completions"
                )));
            }
        }
    }
    turns.flush_assistant();
    turns.flush_reasoning();
    Ok(turns.messages)
}

/// The ids of every tool call the assistant messages declare.
fn tool_call_ids(messages: &[Value]) -> HashSet<String> {
    messages
        .iter()
        .filter_map(|message| message.get("tool_calls")?.as_array())
        .flatten()
        .map(|call| text(call.get("id")))
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect()
}

fn chat_tool_name(tool: &Value) -> &str {
    text(record(tool.get("function")).and_then(|function| function.get("name")))
}

/// Legacy `tool_choice` translation: the Responses `{type, name}` forms become
/// Chat `{type, function: {name}}`, `allowed_tools` narrows the tool list, and
/// a built-in tool choice is refused.
fn translate_tool_choice(result: &mut Map<String, Value>) -> Result<(), UnsupportedFeature> {
    let Some(choice) = record(result.get("tool_choice")).cloned() else {
        return Ok(());
    };
    let choice_type = type_of(&choice);
    let forced = |name: &Value| json!({"type": "function", "function": {"name": name}});
    let named = matches!(choice_type, "function" | "custom") && choice.contains_key("name");
    if named && (choice_type == "custom" || !truthy(choice.get("function"))) {
        let choice = forced(choice.get("name").unwrap_or(&Value::Null));
        result.insert("tool_choice".to_owned(), choice);
    } else if choice_type == "local_shell" {
        result.insert("tool_choice".to_owned(), forced(&json!("shell")));
    } else if choice_type == "allowed_tools" {
        let mode = text(choice.get("mode"));
        if !matches!(mode, "auto" | "required") {
            let shown = if mode.is_empty() { "missing" } else { mode };
            return Err(unsupported(format!(
                "Unsupported Responses API feature: allowed_tools mode '{shown}' is not supported by omniroute"
            )));
        }
        let allowed = match choice.get("tools") {
            Some(Value::Array(allowed)) if !allowed.is_empty() => allowed,
            _ => {
                return Err(unsupported(
                    "Unsupported Responses API feature: allowed_tools requires at least one function tool"
                        .to_owned(),
                ))
            }
        };
        let mut names: Vec<&str> = Vec::new();
        for descriptor in allowed {
            let descriptor = descriptor.as_object();
            let descriptor_type = descriptor.map_or("", type_of);
            let name = js_trim(text(
                descriptor.and_then(|descriptor| descriptor.get("name")),
            ));
            if descriptor_type != "function" || name.is_empty() {
                let shown = if descriptor_type.is_empty() {
                    "missing"
                } else {
                    descriptor_type
                };
                return Err(unsupported(format!(
                    "Unsupported Responses API feature: allowed_tools descriptor type '{shown}' cannot be represented in Chat Completions"
                )));
            }
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let tools = match result.get("tools") {
            Some(Value::Array(tools)) => tools.clone(),
            _ => Vec::new(),
        };
        let missing: Vec<&str> = names
            .iter()
            .copied()
            .filter(|name| !tools.iter().any(|tool| chat_tool_name(tool) == *name))
            .collect();
        if !missing.is_empty() {
            return Err(unsupported(format!(
                "Unsupported Responses API feature: allowed_tools references unavailable function tool(s): {}",
                missing.join(", ")
            )));
        }
        let kept: Vec<Value> = tools
            .into_iter()
            .filter(|tool| names.contains(&chat_tool_name(tool)))
            .collect();
        if kept.is_empty() {
            return Err(unsupported(
                "Unsupported Responses API feature: allowed_tools resolved to zero Chat Completions function tools"
                    .to_owned(),
            ));
        }
        result.insert("tools".to_owned(), Value::Array(kept));
        result.insert("tool_choice".to_owned(), json!(mode));
    } else if !choice_type.is_empty() && choice_type != "function" {
        return Err(unsupported(format!(
            "Unsupported Responses API feature: tool_choice type '{choice_type}' is not supported by omniroute"
        )));
    }
    Ok(())
}

/// Legacy `requiresPlainStringContent(extractProviderHint(model))`: the model,
/// or its provider prefix, names a provider whose backend only takes plain
/// string content. The legacy registry flags `aihorde` alone.
fn requires_plain_string_content(model: &Value) -> bool {
    model
        .as_str()
        .is_some_and(|model| model.split('/').next() == Some("aihorde"))
}

/// Translate a Responses API request into a Chat Completions request.
///
/// `model` is what the legacy hub passes: the requested model, which carries
/// the provider prefix when the caller has one. A body with no `input` is not
/// a Responses request and comes back unchanged.
pub(crate) fn responses_to_chat_request(
    model: &Value,
    body: &Value,
    options: &RequestOptions<'_>,
) -> Result<ChatRequest, UnsupportedFeature> {
    let mut response = ResponseContext::for_request(body);
    let Some(root) = body.as_object().filter(|root| root.contains_key("input")) else {
        return Ok(ChatRequest {
            body: body.clone(),
            response,
            background: false,
        });
    };
    let raw_items = normalize_input(root.get("input"));

    // Tools are declared at the top level or in `additional_tools` items.
    let tools = collect_responses_tools(root.get("tools"), &raw_items);
    for tool in &tools {
        let tool_record = tool.as_object();
        let tool_type = tool_record.map_or("", type_of);
        let known = matches!(
            tool_type,
            "" | "function" | "custom" | "command" | "namespace" | "local_shell"
        ) || ["web_search", "x_search", "tool_search", "image_generation"]
            .iter()
            .any(|prefix| has_type_prefix(tool_type, prefix));
        if !known && !tool_record.is_some_and(|tool| truthy(tool.get("function"))) {
            return Err(unsupported(format!(
                "Unsupported Responses API feature: {tool_type} tool type is not supported by omniroute"
            )));
        }
    }

    let mut result = root.clone();
    let openai_destination = matches!(options.provider, Some("openai" | "codex"));

    // `text.verbosity` is a top-level Chat field, kept for OpenAI-operated
    // destinations only (#7533); `text.format` is the Chat `response_format`.
    let text_record = record(root.get("text"));
    let verbosity = text_record
        .and_then(|text| text.get("verbosity"))
        .and_then(normalize_verbosity);
    if let Some(verbosity) = verbosity.filter(|_| openai_destination) {
        result.insert("verbosity".to_owned(), json!(verbosity));
    }
    if let Some(format) = record(text_record.and_then(|text| text.get("format"))) {
        match (type_of(format), format.get("schema")) {
            ("json_schema", Some(schema)) => {
                let name = match format.get("name") {
                    Some(Value::String(name)) => name.as_str(),
                    _ => "response",
                };
                let mut json_schema =
                    object(vec![("name", json!(name)), ("schema", schema.clone())]);
                for key in ["description", "strict"] {
                    if let Some(value) = format.get(key) {
                        json_schema.insert(key.to_owned(), value.clone());
                    }
                }
                result.insert(
                    "response_format".to_owned(),
                    json!({"type": "json_schema", "json_schema": json_schema}),
                );
            }
            ("json_object", _) => {
                result.insert("response_format".to_owned(), json!({"type": "json_object"}));
            }
            _ => {}
        }
    }
    result.remove("text");

    // A background run is served synchronously: the flag is dropped.
    let background = result.remove("background") == Some(Value::Bool(true));

    let mut messages = Vec::new();
    let instructions = text(root.get("instructions"));
    if !instructions.is_empty() {
        messages.push(json!({"role": "system", "content": instructions}));
    }
    // Upstreams reject an empty message list: an empty input gets a
    // placeholder user message.
    let placeholder = [user_text_message("...")];
    let items: &[Value] = if raw_items.is_empty() {
        &placeholder
    } else {
        &raw_items
    };
    messages.extend(convert_input(items, options.preserve_reasoning_content)?);

    if !tools.is_empty() {
        let converted: Vec<Value> = tools
            .iter()
            .filter(|tool| {
                // A hosted tool with no Chat form is dropped silently (#2950).
                !has_type_prefix(tool.as_object().map_or("", type_of), "image_generation")
            })
            .flat_map(|tool| chat_tools(tool, &mut response.identities))
            .collect();
        result.insert("tools".to_owned(), Value::Array(converted));
    }

    // A tool result with no matching tool call is rejected upstream (#2893).
    let call_ids = tool_call_ids(&messages);
    messages.retain(|message| {
        text(message.get("role")) != "tool" || call_ids.contains(text(message.get("tool_call_id")))
    });

    translate_tool_choice(&mut result)?;

    // A neutral tool choice with no tools is rejected by strict endpoints (#12141).
    let no_tools = result
        .get("tools")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    if no_tools && matches!(text(result.get("tool_choice")), "auto" | "none") {
        result.remove("tool_choice");
    }

    if !openai_destination {
        result.remove("prompt_cache_key");
    }
    if options.store_enabled {
        if let Some(store) = root.get("store") {
            result.insert(RESPONSES_STORE_MARKER.to_owned(), store.clone());
        }
    }
    if let Some(reasoning) = record(root.get("reasoning")) {
        let effort = reasoning
            .get("effort")
            .filter(|effort| effort.as_str().is_some_and(|effort| !effort.is_empty()));
        if let Some(effort) = effort.filter(|_| !result.contains_key("reasoning_effort")) {
            let model = if model.is_null() {
                root.get("model").unwrap_or(&Value::Null)
            } else {
                model
            };
            result.insert(
                "reasoning_effort".to_owned(),
                json!(normalize_reasoning_effort(effort, model)),
            );
        }
        let summary = reasoning.get("summary").unwrap_or(&Value::Null);
        if options.copilot_client && should_request_summarized_thinking(summary) {
            result.insert(
                COPILOT_REASONING_SUMMARY_MARKER.to_owned(),
                json!("summarized"),
            );
        }
    }
    // Responses-only fields strict Chat endpoints reject.
    for key in [
        "input",
        "instructions",
        "include",
        "store",
        "reasoning",
        "safety_identifier",
        "client_metadata",
        "truncation",
        "max_tool_calls",
        "conversation",
        "prompt_cache_options",
        "prompt_cache_retention",
    ] {
        result.remove(key);
    }

    // A single text part and a plain string mean the same; some backends only
    // implement the string.
    if requires_plain_string_content(model) {
        for message in &mut messages {
            let collapsed = match message.get("content") {
                Some(Value::Array(parts)) if parts.len() == 1 => match parts[0].as_object() {
                    Some(part) if type_of(part) == "text" => match part.get("text") {
                        Some(Value::String(content)) => Some(content.clone()),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            };
            if let (Some(content), Some(message)) = (collapsed, message.as_object_mut()) {
                message.insert("content".to_owned(), json!(content));
            }
        }
    }
    result.insert("messages".to_owned(), Value::Array(messages));

    Ok(ChatRequest {
        body: Value::Object(result),
        response,
        background,
    })
}

/// The token field step of legacy `sanitizeChatRequestBody` for a Chat
/// target: `max_output_tokens` becomes `max_tokens` unless one is already
/// present.
pub(crate) fn chat_token_field(body: &mut Map<String, Value>) {
    if let Some(limit) = body.remove("max_output_tokens") {
        body.entry("max_tokens").or_insert(limit);
    }
}

// ---------------------------------------------------------------------------
// Whole answer
// ---------------------------------------------------------------------------

static TOOL_ENVELOPE_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"to=(?:functions\.[A-Za-z0-9_.-]+|multi_tool_use\.[A-Za-z0-9_.-]+|[A-Za-z_][A-Za-z0-9_]*)",
    )
    .expect("static pattern")
});
static THREE_NEWLINES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n{3,}").expect("static pattern"));
static TWO_NEWLINES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n{2,}").expect("static pattern"));

fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200c}' | '\u{200d}')
}

fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Legacy `stripObfuscationZeroWidth`: U+200B and U+FEFF always go; a run of
/// zero-width joiners goes only between ASCII word characters or at an edge
/// next to one, where the request side obfuscation puts it. Joiners that
/// belong to the text (Persian half-space, emoji sequences) stay.
pub(crate) fn strip_obfuscation_zero_width(text: &str) -> String {
    if !text
        .chars()
        .any(|c| matches!(c, '\u{200b}'..='\u{200d}' | '\u{feff}'))
    {
        return text.to_owned();
    }
    let chars: Vec<char> = text
        .chars()
        .filter(|c| !matches!(*c, '\u{200b}' | '\u{feff}'))
        .collect();
    let mut cleaned = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if !is_joiner(chars[index]) {
            cleaned.push(chars[index]);
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len() && is_joiner(chars[index]) {
            index += 1;
        }
        let next_is_word = chars.get(index).copied().is_some_and(is_ascii_word);
        let removed = if start == 0 {
            next_is_word
        } else {
            is_ascii_word(chars[start - 1]) && (next_is_word || index == chars.len())
        };
        if !removed {
            cleaned.extend(&chars[start..index]);
        }
    }
    cleaned
}

/// Legacy `findBalancedJsonEnd`: the byte index of the brace closing the
/// object that opens at `start`.
fn balanced_json_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    let mut in_string = false;
    let mut escaped = false;
    for (index, byte) in bytes.iter().enumerate().skip(start) {
        if in_string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match *byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Legacy `stripInternalToolEnvelopeText`: a model that leaks its internal
/// tool envelope (`to=functions.name {json}`) into visible text has the
/// marker and its JSON removed. An envelope whose JSON never closes cuts the
/// text there.
pub(crate) fn strip_internal_tool_envelope(content: &str) -> String {
    let mut sanitized = strip_obfuscation_zero_width(content);
    while let Some(marker) = TOOL_ENVELOPE_MARKER.find(&sanitized) {
        let (start, end) = (marker.start(), marker.end());
        let json_start = sanitized[start..]
            .find('{')
            .map(|offset| start + offset)
            .filter(|json_start| sanitized[start..*json_start].encode_utf16().count() < 1200);
        let Some(json_start) = json_start else {
            sanitized.replace_range(start..end, "");
            continue;
        };
        let Some(json_end) = balanced_json_end(&sanitized, json_start) else {
            sanitized.truncate(start);
            break;
        };
        let prefix = sanitized[..start].trim_end_matches([' ', '\t']);
        let suffix = sanitized[json_end + 1..].trim_start_matches([' ', '\t']);
        sanitized = format!("{prefix}{suffix}");
    }
    js_trim(&THREE_NEWLINES.replace_all(&sanitized, "\n\n")).to_owned()
}

fn clean_output_text(content: &str) -> String {
    let stripped = strip_internal_reasoning_placeholder(&strip_internal_tool_envelope(content));
    TWO_NEWLINES.replace_all(&stripped, "\n\n").into_owned()
}

fn output_text_part(content: &str) -> Value {
    json!({"type": "output_text", "text": clean_output_text(content), "annotations": []})
}

/// Legacy `sanitizeResponsesMessageContent`: Chat message content as
/// Responses `output_text` parts.
fn message_content_parts(content: Option<&Value>) -> Vec<Value> {
    let parts = match content {
        Some(Value::String(content)) if !content.is_empty() => {
            return vec![output_text_part(content)]
        }
        Some(Value::Array(parts)) => parts,
        _ => return Vec::new(),
    };
    parts
        .iter()
        .filter_map(|part| {
            let record = match part {
                Value::String(content) => return Some(output_text_part(content)),
                Value::Object(record) => record,
                _ => return None,
            };
            let part_type = record.get("type").and_then(Value::as_str);
            let is_text = match part_type {
                Some("output_text" | "text") => true,
                None | Some("") => record.get("text").is_some_and(Value::is_string),
                Some(_) => false,
            };
            let mut record = record.clone();
            if is_text {
                let content = clean_output_text(text(record.get("text")));
                record.insert("type".to_owned(), json!("output_text"));
                record.insert("text".to_owned(), json!(content));
                if !record.get("annotations").is_some_and(Value::is_array) {
                    record.insert("annotations".to_owned(), json!([]));
                }
            }
            Some(Value::Object(record))
        })
        .collect()
}

/// Legacy `toNumber`: a finite JSON number.
fn finite(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| value.as_f64().is_some_and(f64::is_finite))
}

fn sum(left: &Value, right: &Value) -> Value {
    match (left.as_i64(), right.as_i64()) {
        (Some(left), Some(right)) => json!(left.saturating_add(right)),
        _ => json!(left.as_f64().unwrap_or(0.0) + right.as_f64().unwrap_or(0.0)),
    }
}

const RESPONSES_USAGE_FIELDS: [&str; 9] = [
    "input_tokens",
    "output_tokens",
    "total_tokens",
    "input_tokens_details",
    "output_tokens_details",
    "estimated",
    "cost_in_usd_ticks",
    "server_side_tool_usage_details",
    "server_side_tool_usage",
];

/// Legacy `sanitizeResponsesUsage`: Chat usage as Responses usage. The Chat
/// names map onto `input_tokens`, `output_tokens` and their details, the flat
/// cache and reasoning counters some providers report fold into the details,
/// and only the Responses usage fields survive.
fn responses_usage(usage: &Value) -> Value {
    let Some(source) = usage.as_object() else {
        return usage.clone();
    };
    let mut normalized = source.clone();
    for (chat, responses) in [
        ("prompt_tokens", "input_tokens"),
        ("completion_tokens", "output_tokens"),
        ("prompt_tokens_details", "input_tokens_details"),
        ("completion_tokens_details", "output_tokens_details"),
    ] {
        if let Some(value) = normalized.get(chat).cloned() {
            normalized.entry(responses.to_owned()).or_insert(value);
        }
    }
    let details_of = |normalized: &Map<String, Value>, key: &str| {
        record(normalized.get(key)).cloned().unwrap_or_default()
    };
    // DeepSeek reports `prompt_cache_hit_tokens`, MiniMax and Bedrock a flat
    // `cache_read_input_tokens`.
    let zero = |value: &Value| value.as_f64() == Some(0.0);
    for flat in ["prompt_cache_hit_tokens", "cache_read_input_tokens"] {
        let Some(value) = normalized.get(flat).cloned() else {
            continue;
        };
        if flat == "cache_read_input_tokens" && zero(&value) {
            continue;
        }
        let mut details = details_of(&normalized, "input_tokens_details");
        if !truthy(details.get("cached_tokens")) {
            details.insert("cached_tokens".to_owned(), value);
            normalized.insert("input_tokens_details".to_owned(), Value::Object(details));
        }
    }
    let mut input_details = details_of(&normalized, "input_tokens_details");
    let cached = [
        normalized.get("cached_tokens"),
        normalized.get("cache_read_input_tokens"),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_null())
    .cloned()
    .or_else(|| {
        // JavaScript `null ?? null` is null, which is still written.
        normalized
            .contains_key("cache_read_input_tokens")
            .then_some(Value::Null)
    });
    if let Some(cached) = cached {
        input_details
            .entry("cached_tokens".to_owned())
            .or_insert(cached);
    }
    if let Some(created) = normalized.get("cache_creation_input_tokens").cloned() {
        input_details
            .entry("cache_creation_tokens".to_owned())
            .or_insert(created);
    }
    if !input_details.is_empty() {
        normalized.insert(
            "input_tokens_details".to_owned(),
            Value::Object(input_details),
        );
    }
    let mut output_details = details_of(&normalized, "output_tokens_details");
    if let Some(reasoning) = normalized.get("reasoning_tokens").cloned() {
        output_details
            .entry("reasoning_tokens".to_owned())
            .or_insert(reasoning);
    }
    if !output_details.is_empty() {
        normalized.insert(
            "output_tokens_details".to_owned(),
            Value::Object(output_details),
        );
    }

    let mut sanitized: Map<String, Value> = RESPONSES_USAGE_FIELDS
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), normalized.get(key)?.clone())))
        .collect();
    let input = finite(sanitized.get("input_tokens"))
        .cloned()
        .unwrap_or_else(|| json!(0));
    let output = finite(sanitized.get("output_tokens"))
        .cloned()
        .unwrap_or_else(|| json!(0));
    let total = finite(sanitized.get("total_tokens"))
        .cloned()
        .unwrap_or_else(|| sum(&input, &output));
    sanitized.insert("input_tokens".to_owned(), input);
    sanitized.insert("output_tokens".to_owned(), output);
    sanitized.insert("total_tokens".to_owned(), total);
    Value::Object(sanitized)
}

/// Legacy `normalizeResponsesId`: `resp_` in front of the Chat id, a fresh id
/// when there is none.
fn response_id(id: Option<&Value>, new_id: &mut dyn FnMut() -> String) -> String {
    match id {
        Some(Value::String(id)) if id.starts_with("resp_") => id.clone(),
        Some(Value::String(id)) if !id.is_empty() => format!("resp_{id}"),
        _ => new_id(),
    }
}

fn random_response_id() -> String {
    let mut random = [0_u8; 12];
    if getrandom::fill(&mut random).is_err() {
        random = [0; 12];
    }
    format!("resp_{}", hex::encode(random))
}

/// The custom tool and namespace restore of legacy
/// `translateNonStreamingClientResponse`: a call to a custom tool goes back to
/// a `custom_tool_call` with its raw input, and a flattened namespace tool
/// name goes back to `namespace` and `name`.
fn restore_tool_items(output: &mut [Value], context: &ResponseContext) {
    for item in output.iter_mut() {
        let Some(item) = item.as_object_mut() else {
            continue;
        };
        if type_of(item) == "function_call"
            && context.custom_tool_names.contains(text(item.get("name")))
        {
            let arguments = item.remove("arguments").unwrap_or(Value::Null);
            let raw = primitive_string(&arguments);
            let input = serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|parsed| match parsed.get("input") {
                    Some(Value::String(input)) => Some(input.clone()),
                    _ => None,
                })
                .unwrap_or(raw);
            item.insert("type".to_owned(), json!("custom_tool_call"));
            item.insert("input".to_owned(), json!(input));
            item.entry("status".to_owned())
                .or_insert_with(|| json!("completed"));
        }
        if !matches!(type_of(item), "function_call" | "custom_tool_call") {
            continue;
        }
        let identity =
            resolve_request_tool_identity(Some(&context.identities), text(item.get("name")));
        if let Some(identity) = identity {
            item.insert("namespace".to_owned(), json!(identity.namespace));
            item.insert("name".to_owned(), json!(identity.name));
        }
        let fields = plaintext_collaboration_fields(
            item.get("namespace").and_then(Value::as_str),
            item.get("name").and_then(Value::as_str),
        );
        item.extend(fields);
    }
}

/// Translate a whole Chat Completions answer into a Responses object. `None`
/// when the body carries no `choices` list.
pub(crate) fn chat_completion_to_response(
    body: &Value,
    context: &ResponseContext,
) -> Option<Value> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    chat_completion_to_response_at(body, context, now, &mut random_response_id)
}

fn chat_completion_to_response_at(
    body: &Value,
    context: &ResponseContext,
    now_seconds: u64,
    new_id: &mut dyn FnMut() -> String,
) -> Option<Value> {
    let root = body.as_object()?;
    let choices = root.get("choices")?.as_array()?;
    let empty = Map::new();
    let choice = choices.first().and_then(Value::as_object).unwrap_or(&empty);
    let message = record(choice.get("message")).unwrap_or(&empty);
    let id = response_id(root.get("id"), new_id);
    let mut output = Vec::new();

    let reasoning = match text(message.get("reasoning_content")) {
        "" => text(message.get("reasoning")),
        reasoning => reasoning,
    };
    if !reasoning.is_empty() {
        output.push(json!({
            "id": format!("rs_{id}_0"),
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": reasoning}],
        }));
    }

    let calls = message.get("tool_calls").and_then(Value::as_array);
    let content = message_content_parts(message.get("content"));
    if !content.is_empty() || (calls.is_none_or(Vec::is_empty) && reasoning.is_empty()) {
        let role = Some(text(message.get("role")))
            .filter(|role| !role.is_empty())
            .unwrap_or("assistant");
        let content = if content.is_empty() {
            vec![json!({"type": "output_text", "text": "", "annotations": []})]
        } else {
            content
        };
        output.push(json!({
            "id": format!("msg_{id}_0"),
            "type": "message",
            "role": role,
            "content": content,
        }));
    }

    // The deprecated single `function_call` is one call named after the choice.
    let deprecated;
    let calls: &[Value] = match (calls, message.get("function_call")) {
        (Some(calls), _) => calls,
        (None, function) if truthy(function) => {
            let call_id = Some(text(choice.get("id")))
                .filter(|id| !id.is_empty())
                .unwrap_or("call_0");
            deprecated = [json!({"id": call_id, "type": "function", "function": function})];
            &deprecated
        }
        _ => &[],
    };
    for (index, call) in calls.iter().enumerate() {
        let call = call.as_object().unwrap_or(&empty);
        let function = record(call.get("function")).unwrap_or(&empty);
        let call_id = match text(call.get("id")) {
            "" => format!("call_{index}"),
            call_id => call_id.to_owned(),
        };
        let arguments = match function.get("arguments") {
            Some(Value::String(arguments)) => arguments.clone(),
            arguments if truthy(arguments) => stringify(arguments.unwrap_or(&Value::Null)),
            _ => "{}".to_owned(),
        };
        output.push(json!({
            "id": format!("fc_{call_id}"),
            "type": "function_call",
            "call_id": call_id,
            "name": text(function.get("name")),
            "arguments": strip_obfuscation_zero_width(&arguments),
        }));
    }
    restore_tool_items(&mut output, context);

    let output_text: String = output
        .iter()
        .filter(|item| text(item.get("type")) == "message")
        .filter_map(|item| item.get("content")?.as_array())
        .flatten()
        .filter(|part| matches!(text(part.get("type")), "output_text" | "text"))
        .map(|part| text(part.get("text")))
        .collect();

    let created = finite(root.get("created"))
        .cloned()
        .unwrap_or_else(|| json!(now_seconds));
    let model = Some(text(root.get("model")))
        .filter(|model| !model.is_empty())
        .unwrap_or("unknown");
    let mut response = object(vec![
        ("id", json!(id)),
        ("object", json!("response")),
        ("created_at", created),
        ("model", json!(model)),
        ("status", json!("completed")),
        ("background", json!(false)),
        ("error", Value::Null),
        ("output", Value::Array(output)),
    ]);
    if !output_text.is_empty() {
        response.insert("output_text".to_owned(), json!(output_text));
    }
    if let Some(usage) = root.get("usage") {
        response.insert("usage".to_owned(), responses_usage(usage));
    }
    Some(Value::Object(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("responses_client_translation_oracle.json")).unwrap()
    }

    fn names(value: &Value) -> BTreeSet<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap().to_owned())
            .collect()
    }

    /// Requests the legacy translator produced, or refused, for the same
    /// inputs (`responses_client_translation_oracle.json`, generated with Node).
    #[test]
    fn requests_match_the_legacy_translator() {
        let oracle = oracle();
        let cases = oracle["request"].as_array().unwrap();
        assert!(cases.len() >= 100, "{}", cases.len());
        for case in cases {
            let name = &case["name"];
            let options = RequestOptions {
                provider: case["options"]["provider"].as_str(),
                store_enabled: case["options"]["store"].as_bool().unwrap(),
                preserve_reasoning_content: case["options"]["preserve"].as_bool().unwrap(),
                copilot_client: case["options"]["copilot"].as_bool().unwrap(),
            };
            let actual = responses_to_chat_request(&case["model"], &case["body"], &options);
            if let Some(error) = case.get("error") {
                let refused = actual.expect_err(&name.to_string());
                assert_eq!(refused.message, error["message"], "{name}");
                assert_eq!(UnsupportedFeature::STATUS, error["status"], "{name}");
                assert_eq!(UnsupportedFeature::ERROR_TYPE, error["type"], "{name}");
                continue;
            }
            let request = actual.unwrap_or_else(|error| panic!("{name}: {}", error.message));
            assert_eq!(request.body, case["expected"], "{name}");
            assert_eq!(
                Value::Object(request.response.identities),
                case["identities"],
                "{name}"
            );
            assert_eq!(
                request.response.custom_tool_names,
                names(&case["custom_tools"]),
                "{name}"
            );
        }
    }

    #[test]
    fn token_field_matches_the_legacy_sanitizer() {
        let oracle = oracle();
        for case in oracle["tokens"].as_array().unwrap() {
            let mut body = case[0].as_object().unwrap().clone();
            chat_token_field(&mut body);
            assert_eq!(Value::Object(body), case[1], "{case}");
        }
    }

    /// Whole answers the legacy sanitizer and client translation produced for
    /// the same Chat completions; the clock and the fresh id are pinned.
    #[test]
    fn answers_match_the_legacy_translator() {
        let oracle = oracle();
        let cases = oracle["answer"].as_array().unwrap();
        assert!(cases.len() >= 50, "{}", cases.len());
        for case in cases {
            let context = ResponseContext {
                custom_tool_names: names(&case["custom_tools"]),
                identities: case["identities"].as_object().cloned().unwrap_or_default(),
                ..ResponseContext::default()
            };
            let mut new_id = || "resp_000000000000400080000000".to_owned();
            let actual =
                chat_completion_to_response_at(&case["body"], &context, 1_700_000_000, &mut new_id);
            assert_eq!(actual.as_ref(), Some(&case["expected"]), "{}", case["name"]);
        }
    }

    #[test]
    fn a_body_without_choices_is_not_an_answer() {
        let context = ResponseContext::default();
        for body in [
            json!({"object": "response", "output": []}),
            json!("text"),
            json!({"choices": {}}),
        ] {
            assert_eq!(chat_completion_to_response(&body, &context), None, "{body}");
        }
        let id = random_response_id();
        assert!(id.len() == 29 && id.starts_with("resp_"), "{id}");
    }

    #[test]
    fn response_context_reads_the_client_request() {
        let body = json!({
            "n": 2,
            "input": [{"type": "additional_tools", "tools": [{"type": "custom", "name": "late"}]}],
            "tools": [
                {"type": "function", "name": " flat ", "parameters": {"type": "object"}},
                {"type": "function", "function": {"name": "chat", "parameters": {"type": "object"}}},
                {"type": "function", "name": "no_schema"},
                {"type": "function", "name": "null_schema", "parameters": null, "input_schema": {"type": "object"}},
                {"type": "custom", "name": "apply_patch"},
                {"type": "namespace", "name": "mcp__ns", "tools": [{"type": "custom", "name": "raw"}]},
                "junk",
            ],
        });
        let context = ResponseContext::for_request(&body);
        assert_eq!(context.expected_choices, 2);
        assert_eq!(
            context.tool_schema_names,
            BTreeSet::from(["chat", "flat", "null_schema"].map(str::to_owned))
        );
        assert_eq!(
            context.custom_tool_names,
            BTreeSet::from(["apply_patch", "late", "mcp__ns__raw"].map(str::to_owned))
        );
        assert_eq!(
            ResponseContext::for_request(&json!("x")).expected_choices,
            1
        );
    }
}
