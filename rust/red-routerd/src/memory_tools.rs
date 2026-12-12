//! The legacy server-side memory tools (`src/lib/skills/memoryBuiltins.ts`):
//! `memory_save`, `memory_update`, `memory_search` and `memory_delete`,
//! their tool definitions per client format and their handlers over the
//! memory store (`control_plane/memories.rs`), scoped to the calling client
//! key.
use crate::control_plane::memories::{self, Memory, MemoryStore, NewMemory};
use crate::skill_injection::ToolProvider;
use crate::storage::Database;
use serde_json::{json, Map, Value};

/// The legacy `MEMORY_BUILTIN_TOOL_NAMES`.
pub(crate) const NAMES: [&str; 4] = [
    "memory_save",
    "memory_update",
    "memory_search",
    "memory_delete",
];

const SAVE_DESCRIPTION: &str = "Save a memory entry for the current API key. Creates a new entry, or updates the existing entry with the same key (UPSERT). Use this to persist user preferences, facts, decisions, or context worth remembering across conversations. Returned memory.id can be used later with memory_update / memory_delete.";
const UPDATE_DESCRIPTION: &str = "Update an existing memory entry by id (returned by memory_save or memory_search). Only provided fields are changed. Content updates re-embed the memory.";
const SEARCH_DESCRIPTION: &str = "Search the current API key's memory entries by query or type. Returns matching memories with their ids so they can be referenced or updated.";
const DELETE_DESCRIPTION: &str =
    "Delete a memory entry by id (returned by memory_save or memory_search).";

fn type_schema() -> Value {
    json!({
        "type": "string",
        "enum": crate::memory::TYPES,
        "description": "Memory category: factual (facts/preferences), episodic (events), procedural (how-to), semantic (knowledge).",
    })
}

/// The tool name, description and input schema of each memory tool.
fn definitions() -> [(&'static str, &'static str, Value); 4] {
    let id = json!({"type": "string", "description": "Memory entry id returned by memory_save or memory_search."});
    [
        (
            "memory_save",
            SAVE_DESCRIPTION,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "key": {"type": "string", "description": "Unique key for the memory entry (e.g. 'preference:coffee'). Reusing a key updates the existing entry."},
                    "content": {"type": "string", "description": "The memory content to store."},
                    "type": type_schema(),
                    "metadata": {"type": "object", "description": "Optional structured metadata attached to the entry."},
                },
                "required": ["key", "content"],
            }),
        ),
        (
            "memory_update",
            UPDATE_DESCRIPTION,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "id": id,
                    "type": type_schema(),
                    "key": {"type": "string", "description": "New key for the entry."},
                    "content": {"type": "string", "description": "New content for the entry."},
                    "metadata": {"type": "object", "description": "Replacement metadata."},
                },
                "required": ["id"],
            }),
        ),
        (
            "memory_search",
            SEARCH_DESCRIPTION,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": {"type": "string", "description": "Search query text. When omitted, returns recent memories."},
                    "type": type_schema(),
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Maximum number of results (default 10)."},
                    "maxTokens": {"type": "integer", "minimum": 1, "maximum": 8000, "description": "Token budget for the results."},
                },
            }),
        ),
        (
            "memory_delete",
            DELETE_DESCRIPTION,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {"id": id},
                "required": ["id"],
            }),
        ),
    ]
}

/// Legacy `buildMemoryToolsForProvider`.
pub(crate) fn tools(provider: ToolProvider) -> Vec<Value> {
    definitions()
        .into_iter()
        .map(|(name, description, schema)| match provider {
            ToolProvider::Anthropic => {
                json!({"name": name, "description": description, "input_schema": schema})
            }
            ToolProvider::Google => {
                json!({"name": name, "description": description, "parameters": schema})
            }
            ToolProvider::OpenAi => json!({
                "type": "function",
                "function": {"name": name, "description": description, "parameters": schema},
            }),
        })
        .collect()
}

/// Legacy `injectMemoryAndSkills` for the memory tools: the tools the body
/// does not already name join its tools; their names are returned.
pub(crate) fn inject_into(body: &mut Value, provider: ToolProvider) -> Vec<String> {
    let mut existing: Vec<Value> = body
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let named: Vec<String> = existing
        .iter()
        .map(|tool| crate::skill_injection::tool_name(tool).to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    let added: Vec<Value> = tools(provider)
        .into_iter()
        .filter(|tool| {
            !named
                .iter()
                .any(|name| name == crate::skill_injection::tool_name(tool))
        })
        .collect();
    let names: Vec<String> = added
        .iter()
        .map(|tool| crate::skill_injection::tool_name(tool).to_owned())
        .collect();
    if !added.is_empty() {
        existing.extend(added);
        if let Some(body) = body.as_object_mut() {
            body.insert("tools".to_owned(), Value::Array(existing));
        }
    }
    names
}

/// The memory tool a call names (legacy `resolveBuiltinHandlerName`: the
/// part before `@`).
pub(crate) fn tool_for(call_name: &str) -> Option<&'static str> {
    let name = call_name.split('@').next().unwrap_or_default();
    NAMES.into_iter().find(|known| *known == name)
}

/// Legacy `toMemoryType`.
fn memory_type(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .filter(|kind| crate::memory::TYPES.contains(kind))
        .unwrap_or("factual")
        .to_owned()
}

/// Legacy `toPositiveInt`.
fn positive_int(value: Option<&Value>, fallback: u32, max: u32) -> u32 {
    let parsed = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        Some(Value::Bool(flag)) => Some(f64::from(u8::from(*flag))),
        _ => None,
    };
    match parsed {
        Some(parsed) if parsed.fract() == 0.0 && parsed > 0.0 => {
            if parsed > f64::from(max) {
                max
            } else {
                parsed as u32
            }
        }
        _ => fallback,
    }
}

/// A non-empty string field.
fn required<'v>(input: &'v Value, field: &str) -> Result<&'v str, String> {
    input
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("Missing required field: {field}"))
}

/// Legacy `memoryToPlain`.
fn plain(memory: &Memory) -> Value {
    let view = memory.view();
    json!({
        "id": view["id"],
        "type": view["type"],
        "key": view["key"],
        "content": view["content"],
        "metadata": view["metadata"],
        "createdAt": view["createdAt"],
        "updatedAt": view["updatedAt"],
    })
}

/// Legacy `assertOwner`.
async fn owned(pool: &Database, id: &str, api_key_id: &str) -> Result<(), String> {
    match memories::get(pool, id).await? {
        None => Err(format!("Memory not found: {id}")),
        Some(memory) if memory.api_key_id != api_key_id => {
            Err("Memory does not belong to this API key".to_owned())
        }
        Some(_) => Ok(()),
    }
}

/// What a memory tool call runs with.
pub(crate) struct Context<'a> {
    /// The daemon, for the embeddings of the semantic and hybrid tiers;
    /// without it `memory_search` stays on the keyword tier.
    pub(crate) state: Option<&'a crate::ProxyState>,
    pub(crate) pool: &'a Database,
    pub(crate) settings: &'a crate::memory::MemorySettings,
    pub(crate) api_key_id: &'a str,
    pub(crate) session_id: &'a str,
}

/// Runs a memory tool: its result or the error it throws.
pub(crate) async fn run(tool: &str, input: &Value, context: &Context<'_>) -> Result<Value, String> {
    match tool {
        "memory_save" => save(input, context).await,
        "memory_update" => update(input, context).await,
        "memory_search" => search(input, context).await,
        "memory_delete" => delete(input, context).await,
        _ => Err(format!("No handler for tool: {tool}")),
    }
}

async fn save(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    let key = required(input, "key")?;
    let content = required(input, "content")?;
    let metadata = input
        .get("metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let saved = memories::create(
        context.pool,
        NewMemory {
            api_key_id: context.api_key_id.to_owned(),
            session_id: context.session_id.to_owned(),
            memory_type: memory_type(input.get("type")),
            key: key.to_owned(),
            content: content.to_owned(),
            metadata,
            expires_at: None,
        },
    )
    .await?;
    Ok(json!({
        "success": true,
        "memory": plain(&saved),
        "message": "Memory saved successfully",
        "context": context.api_key_id,
    }))
}

async fn update(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    let id = required(input, "id")?;
    owned(context.pool, id, context.api_key_id).await?;
    let text = |value: &Value| match value {
        Value::String(text) => Value::from(text.as_str()),
        other => Value::from(other.to_string()),
    };
    let mut patch = Map::new();
    if let Some(kind) = input.get("type") {
        patch.insert("type".to_owned(), Value::from(memory_type(Some(kind))));
    }
    for field in ["key", "content"] {
        if let Some(value) = input.get(field) {
            patch.insert(field.to_owned(), text(value));
        }
    }
    if let Some(metadata) = input.get("metadata") {
        let metadata = metadata.as_object().cloned().unwrap_or_default();
        patch.insert("metadata".to_owned(), Value::Object(metadata));
    }
    if patch.is_empty() {
        return Err("No fields to update".to_owned());
    }
    let patch = serde_json::from_value(Value::Object(patch))
        .map_err(|_| format!("Failed to update memory: {id}"))?;
    if !memories::update(context.pool, id, patch).await? {
        return Err(format!("Failed to update memory: {id}"));
    }
    Ok(json!({
        "success": true,
        "id": id,
        "message": "Memory updated successfully",
        "context": context.api_key_id,
    }))
}

async fn search(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    let query = input
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let max_tokens = positive_int(input.get("maxTokens"), context.settings.max_tokens, 8_000);
    // Legacy: the configured strategy and retention, enabled, with the
    // call's token budget.
    let settings = crate::memory::MemorySettings {
        enabled: true,
        max_tokens: max_tokens.max(1),
        ..context.settings.clone()
    };
    let mut plan = crate::memory::retrieval_plan(&settings, query)
        .ok_or_else(|| "Memory retrieval failed".to_owned())?;
    plan.max_tokens = max_tokens;
    // Legacy `retrieveMemories`: the semantic and hybrid tiers with an
    // embeddings model, else (or when they cannot serve) the keyword tier.
    let vectors = match (context.state, context.pool.sqlite_pool()) {
        (Some(state), Some(sqlite)) => {
            crate::control_plane::memory_vectors::retrieve(
                state,
                sqlite,
                context.api_key_id,
                &plan,
                context.settings.embedding_provider_model.as_deref(),
            )
            .await
        }
        _ => None,
    };
    let found = match vectors {
        Some(found) => found,
        None => memories::retrieve(context.pool, context.api_key_id, &plan).await?,
    };
    let wanted = input.get("type").filter(|kind| !kind.is_null());
    let mut found: Vec<Memory> = found
        .into_iter()
        .filter(|memory| {
            wanted.is_none_or(|kind| kind.as_str() == Some(memory.memory_type.as_str()))
        })
        .collect();
    if input.get("limit").is_some_and(truthy) {
        found.truncate(positive_int(input.get("limit"), 10, 50) as usize);
    }
    let total_tokens: usize = found
        .iter()
        .map(|memory| crate::memory::estimate_tokens(&memory.content))
        .sum();
    Ok(json!({
        "success": true,
        "data": {
            "memories": found.iter().map(plain).collect::<Vec<_>>(),
            "count": found.len(),
            "totalTokens": total_tokens,
        },
        "context": context.api_key_id,
    }))
}

async fn delete(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    let id = required(input, "id")?;
    owned(context.pool, id, context.api_key_id).await?;
    if !memories::delete(context.pool, id).await? {
        return Err(format!("Failed to delete memory: {id}"));
    }
    Ok(json!({
        "success": true,
        "id": id,
        "message": "Memory deleted successfully",
        "context": context.api_key_id,
    }))
}

/// JavaScript truthiness.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_tools_follow_the_legacy_definitions() {
        let openai = tools(ToolProvider::OpenAi);
        let names: Vec<&str> = openai
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, NAMES);
        assert_eq!(
            openai[0]["function"]["parameters"]["required"],
            json!(["key", "content"])
        );
        let claude = tools(ToolProvider::Anthropic);
        assert_eq!(claude[3]["name"], "memory_delete");
        assert_eq!(claude[3]["input_schema"]["required"], json!(["id"]));
        assert_eq!(
            tools(ToolProvider::Google)[2]["parameters"]["properties"]["limit"]["maximum"],
            50
        );
        assert_eq!(tool_for("memory_save@1.0.0"), Some("memory_save"));
        assert_eq!(tool_for("memory_purge"), None);
    }

    #[test]
    fn memory_tools_join_the_tools_the_body_does_not_name() {
        let mut body =
            json!({"tools": [{"type": "function", "function": {"name": "memory_search"}}]});
        let added = inject_into(&mut body, ToolProvider::OpenAi);
        assert_eq!(added, ["memory_save", "memory_update", "memory_delete"]);
        assert_eq!(body["tools"].as_array().unwrap().len(), 4);
        let mut empty = json!({});
        assert_eq!(inject_into(&mut empty, ToolProvider::Anthropic).len(), 4);
        assert_eq!(empty["tools"][0]["name"], "memory_save");
    }

    #[test]
    fn memory_tool_inputs_follow_the_legacy_coercions() {
        assert_eq!(memory_type(Some(&json!("episodic"))), "episodic");
        assert_eq!(memory_type(Some(&json!("other"))), "factual");
        assert_eq!(memory_type(None), "factual");
        assert_eq!(positive_int(Some(&json!(70)), 10, 50), 50);
        assert_eq!(positive_int(Some(&json!(1.5)), 10, 50), 10);
        assert_eq!(positive_int(Some(&json!("7")), 10, 50), 7);
        assert_eq!(positive_int(Some(&json!(-2)), 10, 50), 10);
        assert_eq!(positive_int(None, 10, 50), 10);
        assert_eq!(
            required(&json!({"key": ""}), "key"),
            Err("Missing required field: key".to_owned())
        );
    }
}
