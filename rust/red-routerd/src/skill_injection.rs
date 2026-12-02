//! Skill injection (legacy `src/lib/skills/injection.ts` and the tool parts
//! of `open-sse/handlers/chatCore/memorySkillsInjection.ts`): the skills a
//! client key sees are offered to the model as tools on its non-streaming
//! chat requests, in the client's tool format, and every request's tools are
//! sorted by name.
//!
//! A skill in mode `on` is always offered; one in mode `auto` only when the
//! request scores at least 3 against its name, tags and description (at
//! most 5, best first); mode `off` and disabled skills never. A skill whose
//! tool name a client tool already uses is left out. Tool names are
//! `name@version`, base64url-encoded behind `omr_skill_` when that is not a
//! valid provider function name. Input schemas are repaired for strict
//! validators (bare property maps, shorthand types, boolean `required`).
//!
//! The legacy repair mutated the cached skill's nested schema objects, so
//! within its 60-second cache a later request lost a promoted `required`;
//! the native repair works on a copy and always promotes it.
//!
//! Pinned to `skills_oracle.json` (`scripts/legacy-oracle/oracles/skills-oracle.mjs`).
use crate::control_plane::skill_registry::{Skill, SYSTEM_OWNER};
use serde_json::{Map, Value};
use std::cmp::Ordering;

const TOOL_NAME_PREFIX: &str = "omr_skill_";
/// Legacy `MAX_SCHEMA_REPAIR_DEPTH`.
const MAX_SCHEMA_REPAIR_DEPTH: usize = 32;
const AUTO_MIN_SCORE: i64 = 3;
const AUTO_MAX_SKILLS: usize = 5;
const TOKEN_MIN_LEN: usize = 3;

const PRIMITIVE_TYPE_NAMES: [&str; 7] = [
    "string", "number", "integer", "boolean", "object", "array", "null",
];
const SCHEMA_MAP_KEYS: [&str; 4] = ["properties", "$defs", "definitions", "patternProperties"];
const SCHEMA_NODE_KEYS: [&str; 13] = [
    "additionalProperties",
    "additionalItems",
    "contains",
    "default",
    "dependencies",
    "discriminator",
    "else",
    "example",
    "examples",
    "if",
    "patternProperties",
    "propertyNames",
    "then",
];

/// The tool format a request's skills are written in (legacy
/// `getSkillsProviderForFormat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolProvider {
    OpenAi,
    Anthropic,
    Google,
}

impl ToolProvider {
    /// The provider of a client format: Claude Messages, Gemini, else the
    /// OpenAI function format.
    pub(crate) fn for_format(format: &str) -> Self {
        match format {
            "claude" => Self::Anthropic,
            "gemini" => Self::Google,
            _ => Self::OpenAi,
        }
    }

    fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::OpenAi => &["openai", "gpt"],
            Self::Anthropic => &["anthropic", "claude"],
            Self::Google => &["google", "gemini"],
        }
    }
}

fn valid_function_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Legacy `encodeSkillToolName`.
pub(crate) fn encode_tool_name(name: &str, version: &str) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let identifier = format!("{name}@{version}");
    if valid_function_name(&identifier) {
        identifier
    } else {
        format!(
            "{TOOL_NAME_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(identifier.as_bytes())
        )
    }
}

/// Node `Buffer.from(text, "base64url")`: both alphabets, other characters
/// skipped, decoding stops at `=`, leftover bits dropped.
fn node_base64url(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    out
}

/// Legacy `decodeSkillToolName`.
pub(crate) fn decode_tool_name(tool: &str) -> String {
    match tool.strip_prefix(TOOL_NAME_PREFIX) {
        Some(encoded) => String::from_utf8_lossy(&node_base64url(encoded)).into_owned(),
        None => tool.to_owned(),
    }
}

fn is_schema_node(record: &Map<String, Value>) -> bool {
    if record
        .keys()
        .any(|key| key.starts_with("x-") || SCHEMA_NODE_KEYS.contains(&key.as_str()))
    {
        return true;
    }
    if matches!(record.get("type"), Some(Value::String(_) | Value::Array(_))) {
        return true;
    }
    if record.contains_key("properties") || matches!(record.get("required"), Some(Value::Array(_)))
    {
        return true;
    }
    ["items", "anyOf", "oneOf", "allOf", "$ref", "enum", "const"]
        .iter()
        .any(|key| record.contains_key(*key))
}

fn is_bare_property_map(record: &Map<String, Value>) -> bool {
    !record.is_empty() && !is_schema_node(record) && record.values().all(Value::is_object)
}

/// Legacy `promoteBooleanRequired`.
fn promote_boolean_required(record: &mut Map<String, Value>) {
    let mut required: Vec<String> = match record.get("required") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    let Some(Value::Object(properties)) = record.get_mut("properties") else {
        return;
    };
    for (name, schema) in properties.iter_mut() {
        let Value::Object(child) = schema else {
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
        record.insert(
            "required".to_owned(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    } else if !matches!(record.get("required"), Some(Value::Array(_))) {
        record.remove("required");
    }
}

/// Legacy `repairMalformedSchema`.
fn repair(node: &mut Value, parent_key: Option<&str>, depth: usize) {
    if depth > MAX_SCHEMA_REPAIR_DEPTH {
        return;
    }
    let record = match node {
        Value::Array(items) => {
            for item in items {
                repair(item, parent_key, depth + 1);
            }
            return;
        }
        Value::Object(record) => record,
        _ => return,
    };
    let expand_all = parent_key.is_some_and(|key| SCHEMA_MAP_KEYS.contains(&key));
    let expand_typed = parent_key.is_some() && !is_schema_node(record);
    if expand_all || expand_typed {
        for value in record.values_mut() {
            if let Value::String(text) = value {
                if !text.is_empty() && (expand_all || PRIMITIVE_TYPE_NAMES.contains(&text.as_str()))
                {
                    let mut typed = Map::new();
                    typed.insert("type".to_owned(), Value::String(std::mem::take(text)));
                    *value = Value::Object(typed);
                }
            }
        }
    }
    for (key, value) in record.iter_mut() {
        if value.is_object() || value.is_array() {
            repair(value, Some(key.as_str()), depth + 1);
        }
    }
    if parent_key.is_none_or(|key| !SCHEMA_MAP_KEYS.contains(&key)) && is_bare_property_map(record)
    {
        let properties = std::mem::take(record);
        record.insert("type".to_owned(), Value::from("object"));
        record.insert("properties".to_owned(), Value::Object(properties));
    }
    promote_boolean_required(record);
}

/// Legacy `normalizeInputSchema` over a skill's `schema.input`.
pub(crate) fn normalize_input_schema(input: Option<&Value>) -> Value {
    let input = match input {
        None | Some(Value::Null) => return Value::Object(Map::new()),
        Some(Value::Object(input)) => input,
        Some(other) => return other.clone(),
    };
    let mut root = if input.get("type").is_some_and(Value::is_string) {
        Value::Object(input.clone())
    } else {
        let properties: Map<String, Value> = input
            .iter()
            .map(|(key, value)| {
                let value = match value {
                    Value::String(kind) => serde_json::json!({ "type": kind }),
                    other => other.clone(),
                };
                (key.clone(), value)
            })
            .collect();
        serde_json::json!({"type": "object", "properties": properties})
    };
    repair(&mut root, None, 0);
    root
}

/// One skill as a tool in the provider's format.
fn skill_tool(skill: &Skill, provider: ToolProvider) -> Value {
    let name = encode_tool_name(&skill.name, &skill.version);
    let parameters = normalize_input_schema(skill.schema.get("input"));
    match provider {
        ToolProvider::Anthropic => serde_json::json!({
            "name": name,
            "description": skill.description,
            "input_schema": parameters,
        }),
        ToolProvider::Google => serde_json::json!({
            "name": name,
            "description": skill.description,
            "parameters": parameters,
        }),
        ToolProvider::OpenAi => serde_json::json!({
            "type": "function",
            "function": {"name": name, "description": skill.description, "parameters": parameters},
        }),
    }
}

/// Legacy `getToolName`: a tool's `name`, else its `function.name`.
pub(crate) fn tool_name(tool: &Value) -> &str {
    if let Some(name) = tool.get("name").and_then(Value::as_str) {
        return name;
    }
    tool.get("function")
        .and_then(|function| function.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// The CLDR root collation order of a printable ASCII character (what
/// `String.prototype.localeCompare` sorts by): spaces, punctuation and
/// symbols, digits, then letters with case ignored. Other characters sort
/// after them by code point.
fn collation_weight(c: char) -> usize {
    const ORDER: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";
    ORDER
        .find(c.to_ascii_lowercase())
        .unwrap_or(ORDER.len() + c as usize)
}

/// `localeCompare`: the primary weights first, then lowercase before
/// uppercase.
pub(crate) fn locale_compare(left: &str, right: &str) -> Ordering {
    left.chars()
        .map(collation_weight)
        .cmp(right.chars().map(collation_weight))
        .then_with(|| {
            left.chars()
                .map(|c| c.is_ascii_uppercase())
                .cmp(right.chars().map(|c| c.is_ascii_uppercase()))
        })
}

/// Legacy `sortToolsByName`: a stable sort by tool name.
pub(crate) fn sort_tools(tools: &mut [Value]) {
    tools.sort_by(|a, b| locale_compare(tool_name(a), tool_name(b)));
}

/// The request facts the auto skills are scored against (legacy
/// `InjectionOptions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Request<'a> {
    pub(crate) existing_tools: &'a [Value],
    pub(crate) model: Option<&'a str>,
    pub(crate) source_format: Option<&'a str>,
    pub(crate) target_format: Option<&'a str>,
    pub(crate) background_reason: Option<&'a str>,
    pub(crate) messages: Option<&'a [Value]>,
}

/// Legacy `extractTokens`: the lowercase ASCII alphanumeric runs of at least
/// three characters.
fn tokens(text: &str) -> std::collections::HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|token| token.len() >= TOKEN_MIN_LEN)
        .map(str::to_owned)
        .collect()
}

/// Legacy `splitNameTokens`: camelCase split, `._@-/` runs as spaces.
fn name_tokens(name: &str) -> std::collections::HashSet<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut expanded = String::with_capacity(name.len() + 4);
    let mut index = 0;
    while index < chars.len() {
        let current = chars[index];
        if (current.is_ascii_lowercase() || current.is_ascii_digit())
            && chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_uppercase())
        {
            expanded.push(current);
            expanded.push(' ');
            expanded.push(chars[index + 1]);
            index += 2;
            continue;
        }
        expanded.push(if matches!(current, '.' | '_' | '@' | '-' | '/') {
            ' '
        } else {
            current
        });
        index += 1;
    }
    tokens(&expanded)
}

/// Legacy `extractMessageText`.
fn message_text(messages: &[Value]) -> String {
    let mut chunks: Vec<&str> = Vec::new();
    for message in messages {
        match message.get("content") {
            Some(Value::String(text)) => chunks.push(text),
            Some(Value::Array(items)) => {
                for item in items {
                    match item {
                        Value::String(text) => chunks.push(text),
                        Value::Object(part) => {
                            if let Some(Value::String(text)) = part.get("text") {
                                chunks.push(text);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    chunks.join(" ").to_lowercase()
}

/// Legacy `buildContextText`.
fn context_text(request: &Request<'_>) -> String {
    let mut parts = vec![Value::from(request.existing_tools.to_vec())
        .to_string()
        .to_lowercase()];
    for part in [
        request.model,
        request.source_format,
        request.target_format,
        request.background_reason,
    ] {
        parts.push(part.unwrap_or_default().to_lowercase());
    }
    if let Some(messages) = request.messages.filter(|messages| !messages.is_empty()) {
        parts.push(message_text(messages));
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" ")
}

/// Legacy `scoreAutoSkill`.
fn score(
    skill: &Skill,
    provider: ToolProvider,
    context: &str,
    context_tokens: &std::collections::HashSet<String>,
    background_tokens: &std::collections::HashSet<String>,
) -> i64 {
    let name = skill.name.to_lowercase();
    let tags: Vec<String> = skill.tags.iter().map(|tag| tag.to_lowercase()).collect();
    let names = name_tokens(&skill.name);
    let description = tokens(&skill.description.to_lowercase());
    let mut score = 0;
    if !name.is_empty() && context.contains(&name) {
        score += 6;
    }
    score += 2 * names
        .iter()
        .filter(|token| context_tokens.contains(*token))
        .count() as i64;
    score += 3 * tags
        .iter()
        .filter(|tag| !tag.is_empty() && context.contains(tag.as_str()))
        .count() as i64;
    score += description
        .iter()
        .filter(|token| context_tokens.contains(*token))
        .count() as i64;
    for token in background_tokens {
        if names.contains(token) {
            score += 2;
        }
        if tags
            .iter()
            .any(|tag| tag.contains(token.as_str()) || token.contains(tag.as_str()))
        {
            score += 2;
        }
    }
    const HINTS: [&str; 6] = ["openai", "gpt", "anthropic", "claude", "google", "gemini"];
    let hints: Vec<&String> = tags
        .iter()
        .filter(|tag| HINTS.contains(&tag.as_str()))
        .collect();
    if !hints.is_empty() {
        if hints
            .iter()
            .any(|hint| provider.aliases().contains(&hint.as_str()))
        {
            score += 2;
        } else {
            score -= 2;
        }
    }
    score
}

/// The skills a client key sees (legacy `scopedSkills`): its own, then the
/// global ones (`system` first) whose `name@version` it does not own. A
/// repeated owner and `name@version` keeps its first place and its last
/// row, like the legacy cache.
pub(crate) fn scoped<'a>(skills: &'a [Skill], api_key_id: &str) -> Vec<&'a Skill> {
    let mut unique: Vec<&Skill> = Vec::new();
    for skill in skills {
        match unique.iter_mut().find(|seen| {
            seen.api_key_id == skill.api_key_id
                && seen.name == skill.name
                && seen.version == skill.version
        }) {
            Some(seen) => *seen = skill,
            None => unique.push(skill),
        }
    }
    let global = |skill: &Skill| {
        crate::control_plane::skill_registry::GLOBAL_OWNERS.contains(&skill.api_key_id.as_str())
    };
    let mut visible: Vec<&Skill> = unique
        .iter()
        .copied()
        .filter(|skill| skill.api_key_id == api_key_id)
        .collect();
    let owned_globals = unique
        .iter()
        .copied()
        .filter(|skill| skill.api_key_id == SYSTEM_OWNER)
        .chain(
            unique
                .iter()
                .copied()
                .filter(|skill| skill.api_key_id != SYSTEM_OWNER && global(skill)),
        );
    for skill in owned_globals {
        if !visible
            .iter()
            .any(|seen| seen.name == skill.name && seen.version == skill.version)
        {
            visible.push(skill);
        }
    }
    visible
}

/// What injection did: the request's tools and the injected tool names.
#[derive(Debug, PartialEq)]
pub(crate) struct Injection {
    pub(crate) tools: Vec<Value>,
    pub(crate) injected_names: Vec<String>,
}

/// Legacy `injectSkillsWithMetadata` over the skills the key sees.
pub(crate) fn inject(
    skills: &[&Skill],
    provider: ToolProvider,
    request: &Request<'_>,
) -> Injection {
    let context = context_text(request);
    let context_tokens = tokens(&context);
    let background_tokens = tokens(&request.background_reason.unwrap_or_default().to_lowercase());
    let offered: Vec<&Skill> = skills
        .iter()
        .copied()
        .filter(|skill| skill.mode != "off" && skill.enabled)
        .collect();
    let mut auto: Vec<(&Skill, i64)> = offered
        .iter()
        .copied()
        .filter(|skill| skill.mode == "auto")
        .map(|skill| {
            (
                skill,
                score(
                    skill,
                    provider,
                    &context,
                    &context_tokens,
                    &background_tokens,
                ),
            )
        })
        .filter(|(_, score)| *score >= AUTO_MIN_SCORE)
        .collect();
    auto.sort_by(|(a, a_score), (b, b_score)| {
        b_score
            .cmp(a_score)
            .then_with(|| b.install_count.cmp(&a.install_count))
            .then_with(|| locale_compare(&a.name, &b.name))
    });
    let selected: Vec<&Skill> = offered
        .iter()
        .copied()
        .filter(|skill| skill.mode == "on")
        .chain(
            auto.into_iter()
                .take(AUTO_MAX_SKILLS)
                .map(|(skill, _)| skill),
        )
        .collect();
    if selected.is_empty() {
        return Injection {
            tools: request.existing_tools.to_vec(),
            injected_names: Vec::new(),
        };
    }
    let existing: Vec<&str> = request
        .existing_tools
        .iter()
        .map(tool_name)
        .filter(|name| !name.is_empty())
        .collect();
    let mut tools: Vec<Value> = selected
        .iter()
        .map(|skill| skill_tool(skill, provider))
        .filter(|tool| {
            let name = tool_name(tool);
            !name.is_empty() && !existing.contains(&name)
        })
        .collect();
    let injected_names = tools
        .iter()
        .map(|tool| tool_name(tool).to_owned())
        .collect();
    tools.extend(request.existing_tools.iter().cloned());
    Injection {
        tools,
        injected_names,
    }
}

/// Legacy `injectMemoryAndSkills` for skills: the key's skills join the
/// body's tools when any is offered; the injected tool names are returned.
/// The scoring sees the requested model and the client format (the target
/// format is not known before routing).
pub(crate) fn inject_into(
    body: &mut Value,
    skills: &[&Skill],
    format: &str,
    model: Option<&str>,
) -> Vec<String> {
    let existing = body
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .or_else(|| body.get("input").and_then(Value::as_array))
        .cloned();
    let request = Request {
        existing_tools: &existing,
        model,
        source_format: Some(format),
        target_format: None,
        background_reason: None,
        messages: messages.as_deref(),
    };
    let injection = inject(skills, ToolProvider::for_format(format), &request);
    if injection.tools.len() > existing.len() {
        if let Some(body) = body.as_object_mut() {
            body.insert("tools".to_owned(), Value::Array(injection.tools));
        }
    }
    injection.injected_names
}

/// One tool call of a complete answer (legacy `ToolCall`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToolCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) arguments: Value,
}

/// Legacy `parseArguments`: an object as is, JSON text parsed, else `{}`.
fn parse_arguments(arguments: Option<&Value>) -> Value {
    match arguments {
        Some(Value::String(text)) if !text.is_empty() => {
            serde_json::from_str(text).unwrap_or_else(|_| Value::Object(Map::new()))
        }
        Some(value @ Value::Object(_)) => value.clone(),
        _ => Value::Object(Map::new()),
    }
}

/// The first non-empty string among the values.
fn first_text(values: [Option<&Value>; 2]) -> Option<String> {
    values
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|text| !text.is_empty())
        .map(str::to_owned)
}

/// A string value, else empty.
fn str_of(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default()
}

/// Legacy `extractToolCalls` for an OpenAI chat or a Claude answer.
pub(crate) fn tool_calls(answer: &Value, provider: ToolProvider) -> Vec<ToolCall> {
    match provider {
        ToolProvider::Anthropic => answer
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
            .map(|block| ToolCall {
                id: str_of(block.get("id")).to_owned(),
                name: str_of(block.get("name")).to_owned(),
                arguments: block
                    .get("input")
                    .filter(|input| !input.is_null())
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new())),
            })
            .collect(),
        ToolProvider::OpenAi => {
            let root: Vec<&Value> = answer
                .get("tool_calls")
                .and_then(Value::as_array)
                .map(|calls| calls.iter().collect())
                .unwrap_or_default();
            let calls: Vec<&Value> = if root.is_empty() {
                answer
                    .get("choices")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|choice| choice.pointer("/message/tool_calls"))
                    .filter_map(Value::as_array)
                    .flatten()
                    .collect()
            } else {
                root
            };
            calls
                .into_iter()
                .map(|call| {
                    let function = call.get("function");
                    let arguments = function
                        .and_then(|function| function.get("arguments"))
                        .filter(|value| value.as_str() != Some(""))
                        .or_else(|| call.get("arguments"));
                    ToolCall {
                        id: first_text([call.get("call_id"), call.get("id")])
                            .unwrap_or_else(|| "call_0".to_owned()),
                        name: first_text([
                            function.and_then(|function| function.get("name")),
                            call.get("name"),
                        ])
                        .unwrap_or_default(),
                        arguments: parse_arguments(arguments),
                    }
                })
                .collect()
        }
        ToolProvider::Google => Vec::new(),
    }
}

/// The skill a tool name calls (legacy interception): the decoded
/// `name@version`, or the name alone for its newest version.
pub(crate) fn called_skill(tool: &str) -> String {
    let decoded = decode_tool_name(tool);
    let mut parts = decoded.split('@');
    let name = parts.next().unwrap_or_default();
    match parts.next() {
        Some(version) if version != "latest" => format!("{name}@{version}"),
        _ => name.to_owned(),
    }
}

/// Legacy `handleToolCallExecution` formatting: an OpenAI answer gains
/// `tool_results`; a Claude answer loses the executed `tool_use` blocks and
/// gains one `[Skill result: name]` text block per call, before the first
/// remaining client tool call, and ends its turn when none remains.
pub(crate) fn apply_results(
    answer: &mut Value,
    provider: ToolProvider,
    calls: &[ToolCall],
    results: &[Value],
) {
    let Some(root) = answer.as_object_mut() else {
        return;
    };
    match provider {
        ToolProvider::OpenAi => {
            let results = calls
                .iter()
                .zip(results)
                .map(|(call, result)| {
                    serde_json::json!({"tool_call_id": call.id, "output": result.to_string()})
                })
                .collect();
            root.insert("tool_results".to_owned(), Value::Array(results));
        }
        ToolProvider::Anthropic => {
            let handled: Vec<&str> = calls.iter().map(|call| call.id.as_str()).collect();
            let remaining: Vec<Value> = root
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|block| {
                    let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                    !(block.get("type").and_then(Value::as_str) == Some("tool_use")
                        && handled.contains(&id))
                })
                .cloned()
                .collect();
            let texts = calls.iter().zip(results).map(|(call, result)| {
                serde_json::json!({
                    "type": "text",
                    "text": format!("[Skill result: {}]\n{}", call.name, result),
                })
            });
            let first_tool = remaining
                .iter()
                .position(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"));
            let content: Vec<Value> = match first_tool {
                Some(index) => remaining[..index]
                    .iter()
                    .cloned()
                    .chain(texts)
                    .chain(remaining[index..].iter().cloned())
                    .collect(),
                None => remaining.into_iter().chain(texts).collect(),
            };
            root.insert("content".to_owned(), Value::Array(content));
            if first_tool.is_none() {
                root.insert("stop_reason".to_owned(), Value::from("end_turn"));
                root.insert("stop_sequence".to_owned(), Value::Null);
            }
        }
        ToolProvider::Google => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn skill_from(value: &Value) -> Skill {
        Skill {
            id: value["id"].as_str().unwrap_or_default().to_owned(),
            api_key_id: value["apiKeyId"].as_str().unwrap_or_default().to_owned(),
            name: value["name"].as_str().unwrap().to_owned(),
            version: value["version"].as_str().unwrap().to_owned(),
            description: value["description"].as_str().unwrap_or_default().to_owned(),
            schema: value["schema"].clone(),
            handler: value["handler"].as_str().unwrap_or_default().to_owned(),
            enabled: value["enabled"].as_bool().unwrap(),
            mode: crate::skills::stored_mode(value["mode"].as_str().unwrap()),
            source_provider: None,
            tags: value["tags"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tag| tag.as_str().unwrap().to_owned())
                .collect(),
            install_count: value["installCount"].as_i64().unwrap(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn oracle() -> Value {
        serde_json::from_str(include_str!("skills_oracle.json")).unwrap()
    }

    #[test]
    fn tool_names_match_the_legacy_encoding() {
        let oracle = oracle();
        for case in oracle["encode"].as_array().unwrap() {
            let (name, version) = (case[0].as_str().unwrap(), case[1].as_str().unwrap());
            assert_eq!(encode_tool_name(name, version), case[2], "{name}");
            assert_eq!(decode_tool_name(case[2].as_str().unwrap()), case[3]);
        }
        for case in oracle["decodeOnly"].as_array().unwrap() {
            assert_eq!(decode_tool_name(case[0].as_str().unwrap()), case[1]);
        }
    }

    #[test]
    fn injection_matches_the_legacy_selection_and_schemas() {
        let oracle = oracle();
        for (index, case) in oracle["inject"].as_array().unwrap().iter().enumerate() {
            let skills: Vec<Skill> = case[0].as_array().unwrap().iter().map(skill_from).collect();
            let skills: Vec<&Skill> = skills.iter().collect();
            let options = &case[1];
            let provider = match options["provider"].as_str().unwrap() {
                "anthropic" => ToolProvider::Anthropic,
                "google" => ToolProvider::Google,
                "openai" => ToolProvider::OpenAi,
                // The chat path never offers the generic format.
                _ => continue,
            };
            let existing = options["existingTools"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let messages = options["messages"].as_array().cloned();
            let request = Request {
                existing_tools: &existing,
                model: options["model"].as_str(),
                source_format: options["sourceFormat"].as_str(),
                target_format: options["targetFormat"].as_str(),
                background_reason: options["backgroundReason"].as_str(),
                messages: messages.as_deref(),
            };
            let injection = inject(&skills, provider, &request);
            assert_eq!(
                Value::from(injection.injected_names),
                case[2]["injectedNames"],
                "case {index}"
            );
            assert_eq!(
                Value::from(injection.tools),
                case[2]["tools"],
                "case {index}"
            );
        }
    }

    #[test]
    fn tools_sort_like_locale_compare() {
        let oracle = oracle();
        for case in oracle["sort"].as_array().unwrap() {
            let mut tools = case[0].as_array().unwrap().clone();
            sort_tools(&mut tools);
            assert_eq!(Value::from(tools), case[1]);
        }
        for case in oracle["formats"].as_array().unwrap() {
            let expected = match case[1].as_str().unwrap() {
                "anthropic" => ToolProvider::Anthropic,
                "google" => ToolProvider::Google,
                _ => ToolProvider::OpenAi,
            };
            assert_eq!(
                ToolProvider::for_format(case[0].as_str().unwrap()),
                expected
            );
        }
    }

    #[test]
    fn a_key_sees_its_skills_then_the_global_ones() {
        let make = |owner: &str, name: &str, description: &str| {
            skill_from(&json!({
                "apiKeyId": owner, "name": name, "version": "1.0.0", "description": description,
                "schema": {}, "enabled": true, "mode": "on", "tags": [], "installCount": 0
            }))
        };
        let skills = vec![
            make("skillssh", "git", "community"),
            make("key-a", "lint", "own"),
            make("system", "git", "system"),
            make("key-b", "other", "not visible"),
            make("system", "lint", "shadowed"),
            make("key-a", "lint", "own, newer row"),
        ];
        let seen: Vec<(&str, &str)> = scoped(&skills, "key-a")
            .into_iter()
            .map(|skill| (skill.name.as_str(), skill.description.as_str()))
            .collect();
        assert_eq!(seen, [("lint", "own, newer row"), ("git", "system")]);
    }
}
