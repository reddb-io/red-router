//! The A2A (agent-to-agent) protocol surface of the gateway: the pure parts of
//! the legacy JSON-RPC router (`src/app/a2a/route.ts`), task state machine
//! (`src/lib/a2a/taskManager.ts`), SSE frames (`src/lib/a2a/streaming.ts`),
//! smart-routing skill (`src/lib/a2a/skills/smartRouting.ts`) and Agent
//! Cards (`src/app/.well-known/agent.json` and `agent-card.json`), pinned to
//! `a2a_oracle.json`. The task store and the routes live in
//! `control_plane/a2a_tasks.rs`.
//!
//! JSON objects serialize with sorted keys (the legacy kept insertion order);
//! clients parse them, so only the order differs.
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// The task states (legacy `TaskState`).
pub(crate) const STATES: [&str; 5] = ["submitted", "working", "completed", "failed", "cancelled"];

/// The legacy task lifetime before an unfinished task fails (5 minutes).
pub(crate) const TASK_TTL_MS: i64 = 5 * 60 * 1_000;

/// Legacy `TERMINAL`.
pub(crate) fn is_terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled")
}

/// Legacy `VALID_TRANSITIONS`.
pub(crate) fn can_transition(from: &str, to: &str) -> bool {
    match from {
        "submitted" => matches!(to, "working" | "failed" | "cancelled"),
        "working" => matches!(to, "completed" | "failed" | "cancelled"),
        _ => false,
    }
}

/// Legacy `V1_METHOD_ALIASES`: the method a call runs and whether it used
/// an A2A 1.0 name.
pub(crate) fn normalize_method(method: &str) -> (&str, bool) {
    match method {
        "SendMessage" => ("message/send", true),
        "SendStreamingMessage" => ("message/stream", true),
        other => (other, false),
    }
}

/// One task message (legacy `A2AMessage`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Message {
    pub(crate) role: String,
    pub(crate) content: String,
}

/// JavaScript `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn role_of(message: &Map<String, Value>) -> String {
    match message.get("role").and_then(Value::as_str) {
        Some(role) if !js_trim(role).is_empty() => role.to_owned(),
        _ => "user".to_owned(),
    }
}

/// Legacy `toMessageArray`.
fn message_array(raw: &Value) -> Option<Vec<Message>> {
    if let Value::Array(entries) = raw {
        let messages: Vec<Message> = entries
            .iter()
            .filter_map(|entry| {
                let message = entry.as_object()?;
                let content = message
                    .get("content")
                    .and_then(Value::as_str)
                    .filter(|content| !content.is_empty())?;
                Some(Message {
                    role: role_of(message),
                    content: content.to_owned(),
                })
            })
            .collect();
        return (!messages.is_empty()).then_some(messages);
    }
    let message = raw.as_object()?;
    let role = role_of(message);
    if let Some(content) = message
        .get("content")
        .and_then(Value::as_str)
        .filter(|content| !js_trim(content).is_empty())
    {
        return Some(vec![Message {
            role,
            content: content.to_owned(),
        }]);
    }
    let parts = message.get("parts")?.as_array()?;
    let text = parts
        .iter()
        .map(|part| match part {
            Value::String(text) => text.as_str(),
            Value::Object(chunk) => chunk
                .get("content")
                .and_then(Value::as_str)
                .or_else(|| chunk.get("text").and_then(Value::as_str))
                .unwrap_or(""),
            _ => "",
        })
        .filter(|chunk| !js_trim(chunk).is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then(|| {
        vec![Message {
            role,
            content: text,
        }]
    })
}

/// The messages of a `message/send` or `message/stream` call:
/// `params.messages`, else `params.message`.
pub(crate) fn request_messages(params: &Value) -> Option<Vec<Message>> {
    params
        .get("messages")
        .and_then(message_array)
        .or_else(|| params.get("message").and_then(message_array))
}

/// Legacy `toV1State`.
pub(crate) fn v1_state(state: &str) -> String {
    let upper = state.to_uppercase();
    if upper.starts_with("TASK_STATE_") {
        upper
    } else {
        format!("TASK_STATE_{upper}")
    }
}

/// Legacy `buildV1Task`: the A2A 1.0 task of a finished skill run.
pub(crate) fn v1_task(
    id: &str,
    state: &str,
    artifacts: &Value,
    context_id: Option<&Value>,
) -> Value {
    let text = artifacts
        .as_array()
        .map(|artifacts| {
            artifacts
                .iter()
                .filter_map(|artifact| artifact.get("content").and_then(Value::as_str))
                .filter(|content| !content.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let parts = json!([{"text": text, "mediaType": "text/plain"}]);
    let mut task = json!({
        "id": id,
        "status": {
            "state": v1_state(state),
            "message": {"role": "ROLE_AGENT", "parts": parts},
        },
        "artifacts": [{"role": "ROLE_AGENT", "parts": parts}],
    });
    if let Some(context) = context_id
        .and_then(Value::as_str)
        .filter(|context| !context.is_empty())
    {
        task["contextId"] = Value::from(context);
    }
    task
}

fn frame(task_id: &str, state: &str, field: &str, value: Value) -> String {
    let mut params = Map::new();
    params.insert("task".to_owned(), json!({"id": task_id, "state": state}));
    params.insert(field.to_owned(), value);
    let event = json!({"jsonrpc": "2.0", "method": "message/stream", "params": params});
    format!("data: {event}\n\n")
}

/// Legacy `createChunkEvent`.
pub(crate) fn chunk_frame(task_id: &str, content: &str) -> String {
    frame(
        task_id,
        "working",
        "chunk",
        json!({"type": "text", "content": content}),
    )
}

/// Legacy `createCompletionEvent`.
pub(crate) fn completion_frame(task_id: &str, metadata: &Value) -> String {
    frame(task_id, "completed", "metadata", metadata.clone())
}

/// Legacy `createFailureEvent`.
pub(crate) fn failure_frame(task_id: &str, error: &str) -> String {
    frame(task_id, "failed", "metadata", json!({"error": error}))
}

/// Legacy `createHeartbeat`.
pub(crate) fn heartbeat(now_iso: &str) -> String {
    format!(": heartbeat {now_iso}\n\n")
}

/// Legacy `historyRetentionDays` over `OMNIROUTE_A2A_HISTORY_RETENTION_DAYS`
/// (`Number.parseInt`, positive, else 30).
pub(crate) fn history_retention_days(raw: Option<&str>) -> i64 {
    let parsed = raw.and_then(|raw| {
        let trimmed = js_trim(raw);
        let (negative, digits) = match trimmed.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
        };
        let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
        let value = digits.parse::<i64>().ok()?;
        Some(if negative { -value } else { value })
    });
    parsed.filter(|days| *days > 0).unwrap_or(30)
}

/// JavaScript truthiness of a JSON value.
pub(crate) fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// JavaScript `String(number)` for the values a cost takes.
pub(crate) fn js_number(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else if value == value.trunc() && value.abs() < 1e21 {
        format!("{}", value as i64)
    } else if value.abs() < 1e-6 {
        format!("{value:e}")
    } else {
        format!("{value}")
    }
}

/// A JSON number as JavaScript serializes it (integral values without a
/// fraction).
pub(crate) fn js_number_value(value: f64) -> Value {
    if value == value.trunc() && value.abs() < 9.007_199_254_740_992e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// JavaScript `Math.round(value * 10000) / 10000`.
fn round4(value: f64) -> f64 {
    (value * 10_000.0 + 0.5).floor() / 10_000.0
}

fn metadata_str<'a>(metadata: &'a Value, key: &str) -> Option<&'a str> {
    metadata
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// The model a smart-routing task asks for: `metadata.model`, else the
/// combo `metadata.combo` names (the legacy sent it as an `x-combo` body
/// field no route reads), else `auto`.
pub(crate) fn smart_routing_model(metadata: &Value) -> String {
    metadata_str(metadata, "model")
        .or_else(|| metadata_str(metadata, "combo"))
        .unwrap_or("auto")
        .to_owned()
}

/// The chat completion a smart-routing task sends (legacy
/// `executeSmartRouting`).
pub(crate) fn smart_routing_body(messages: &[Message], model: &str) -> Value {
    json!({"model": model, "messages": messages, "stream": false})
}

/// A skill's artifacts and metadata (legacy `StreamTaskResult`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SkillResult {
    pub(crate) artifacts: Value,
    pub(crate) metadata: Value,
}

/// A text artifact (legacy `TaskArtifact`).
pub(crate) fn text_artifact(content: &str) -> Value {
    json!({"type": "text", "content": content})
}

/// Legacy `executeSmartRouting` after its chat completion answered `raw`.
pub(crate) fn smart_routing_result(
    raw: &Value,
    model: &str,
    budget: Option<&Value>,
    latency_ms: u128,
    now_iso: &str,
) -> SkillResult {
    let content = raw
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let provider = raw
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.is_empty())
        .unwrap_or("unknown");
    let actual = raw
        .get("cost")
        .and_then(Value::as_f64)
        .filter(|cost| *cost != 0.0 && !cost.is_nan())
        .unwrap_or(0.0);
    let prompt_tokens = raw
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let estimated = prompt_tokens / 1_000_000.0 * 3.0;
    let shown_model = raw
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .unwrap_or(model);
    let (allowed, reason) = if js_truthy(budget) {
        let limit = budget.and_then(|budget| match budget {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => {
                let text = js_trim(text);
                if text.is_empty() {
                    Some(0.0)
                } else {
                    text.parse::<f64>().ok()
                }
            }
            _ => None,
        });
        let shown = match budget {
            Some(Value::Number(number)) => js_number(number.as_f64().unwrap_or(0.0)),
            Some(Value::String(text)) => text.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        };
        if limit.is_some_and(|limit| actual <= limit) {
            (true, "within budget and quota limits".to_owned())
        } else {
            (
                false,
                format!("cost ${} exceeds budget ${shown}", js_number(actual)),
            )
        }
    } else {
        (true, "within budget and quota limits".to_owned())
    };
    let mut trace =
        vec![json!({"event": "primary_selected", "provider": provider, "timestamp": now_iso})];
    if js_truthy(raw.get("fallbacksTriggered")) {
        trace.push(
            json!({"event": "fallback_needed", "provider": "secondary", "timestamp": now_iso}),
        );
    }
    SkillResult {
        artifacts: json!([text_artifact(content)]),
        metadata: json!({
            "routing_explanation": format!(
                "Selected {shown_model} via provider \"{provider}\" (latency: {latency_ms}ms, cost: ${actual:.4})"
            ),
            "cost_envelope": {
                "estimated": js_number_value(round4(estimated)),
                "actual": js_number_value(round4(actual)),
                "currency": "USD",
            },
            "resilience_trace": trace,
            "policy_verdict": {"allowed": allowed, "reason": reason},
        }),
    }
}

/// The HTTP status of a JSON-RPC error answer (legacy `jsonRpcError`).
pub(crate) fn json_rpc_status(code: i64) -> u16 {
    match code {
        -32600 => 400,
        -32601 => 404,
        -32603 => 500,
        _ => 200,
    }
}

/// A JSON-RPC 2.0 error body.
pub(crate) fn json_rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// A JSON-RPC 2.0 result body.
pub(crate) fn json_rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// One built-in skill of the Agent Cards. `v1` holds the shorter A2A 1.0
/// card text.
pub(crate) struct SkillCard {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    description: &'static str,
    tags: &'static [&'static str],
    examples: &'static [&'static str],
    v1_description: &'static str,
    v1_examples: &'static [&'static str],
}

/// The legacy built-in skills, in card order.
pub(crate) const SKILLS: &[SkillCard] = &[
    SkillCard {
        id: "smart-routing",
        name: "Smart Request Routing",
        description: "Routes AI requests to the optimal provider based on quota, cost, latency, and reliability. Supports combo-based routing with several strategies: priority, weighted, round-robin, cost-optimized.",
        tags: &["routing", "llm", "optimization", "fallback"],
        examples: &[
            "Route this coding task to the fastest available model",
            "Send this review to an analytical model under a $0.50 budget",
            "Find the cheapest provider with available quota",
        ],
        v1_description: "Routes AI requests to the optimal provider based on quota, cost, latency, and reliability.",
        v1_examples: &[
            "Route this coding task to the fastest available model",
            "Send this review to an analytical model under a $0.50 budget",
        ],
    },
    SkillCard {
        id: "quota-management",
        name: "Quota & Cost Management",
        description: "Tracks and manages API quotas across 36+ providers, with auto-fallback when a quota is exhausted. Provides real-time cost tracking and budget enforcement.",
        tags: &["quota", "cost", "monitoring", "budget"],
        examples: &[
            "Check remaining quota for all providers",
            "Which provider has the most quota left?",
            "Generate a cost report for today",
        ],
        v1_description: "Tracks and manages API quotas across providers with auto-fallback when quotas are exhausted.",
        v1_examples: &[
            "Check remaining quota for all providers",
            "Generate a cost report for today",
        ],
    },
    SkillCard {
        id: "provider-discovery",
        name: "Provider Discovery",
        description: "Discovers providers that can handle a requested capability, such as chat, images, audio, search, embeddings, rerank or video. Reports availability, health, configuration state and recommended providers.",
        tags: &["providers", "discovery", "capabilities", "health"],
        examples: &[
            "Which providers can handle image generation?",
            "Find healthy providers for embeddings",
            "Which local providers are configured?",
        ],
        v1_description: "Discovers providers that can handle a requested capability (chat, images, audio, search, embeddings, rerank, video).",
        v1_examples: &[
            "Which providers can handle image generation?",
            "Find healthy providers for embeddings",
        ],
    },
    SkillCard {
        id: "cost-analysis",
        name: "Cost Analysis",
        description: "Analyzes usage costs by provider and model, compares recent periods, and returns cost-saving opportunities an agent can act on.",
        tags: &["cost", "usage", "analytics", "optimization"],
        examples: &[
            "How much did we spend this week?",
            "Which provider costs the most?",
            "Suggest cost-saving opportunities for the last 30 days",
        ],
        v1_description: "Analyzes usage costs by provider and model and returns cost-saving opportunities.",
        v1_examples: &["How much did we spend this week?", "Which provider costs the most?"],
    },
    SkillCard {
        id: "health-report",
        name: "Health Report",
        description: "Summarizes provider health, circuit-breaker state, rate-limit queues, lockouts and telemetry into a structured report for orchestration.",
        tags: &["health", "monitoring", "resilience", "telemetry"],
        examples: &[
            "Is everything healthy?",
            "Report degraded providers and retry timing",
            "Summarize active rate limits and lockouts",
        ],
        v1_description: "Summarizes provider health, circuit-breaker state, rate-limit queues, and telemetry into a structured report.",
        v1_examples: &["Is everything healthy?", "Report degraded providers and retry timing"],
    },
    SkillCard {
        id: "list-capabilities",
        name: "List Capabilities",
        description: "Returns the full catalog of RedRouter agent skills and the raw URLs of their SKILL.md documents.",
        tags: &["discovery", "capabilities"],
        examples: &["What can you do?", "List your skills", "Show capabilities"],
        v1_description: "Returns the full catalog of RedRouter agent skills.",
        v1_examples: &["What can you do?", "List your skills"],
    },
];

const CARD_NAME: &str = "RedRouter AI Gateway";
const CARD_DESCRIPTION: &str = "Intelligent AI routing gateway with 36+ providers, smart fallback, quota tracking, format translation, and auto-managed combos. Routes AI requests to the optimal provider based on cost, latency, quota availability, and task requirements.";

fn card_skills(served: &dyn Fn(&str) -> bool, v1: bool) -> Vec<Value> {
    SKILLS
        .iter()
        .filter(|skill| served(skill.id))
        .map(|skill| {
            json!({
                "id": skill.id,
                "name": skill.name,
                "description": if v1 { skill.v1_description } else { skill.description },
                "tags": skill.tags,
                "examples": if v1 { skill.v1_examples } else { skill.examples },
            })
        })
        .collect()
}

/// Legacy `/.well-known/agent.json` (A2A 0.3), listing the skills `served`
/// admits.
pub(crate) fn agent_card(base_url: &str, version: &str, served: &dyn Fn(&str) -> bool) -> Value {
    json!({
        "name": CARD_NAME,
        "description": CARD_DESCRIPTION,
        "url": format!("{base_url}/a2a"),
        "version": version,
        "capabilities": {"streaming": true, "pushNotifications": false},
        "skills": card_skills(served, false),
        "authentication": {"schemes": ["api-key"], "apiKeyHeader": "Authorization"},
    })
}

/// Legacy `/.well-known/agent-card.json` (A2A 1.0).
pub(crate) fn agent_card_v1(base_url: &str, version: &str, served: &dyn Fn(&str) -> bool) -> Value {
    let url = format!("{base_url}/a2a");
    json!({
        "name": CARD_NAME,
        "description": CARD_DESCRIPTION,
        "url": url,
        "version": version,
        "supportedInterfaces": [
            {"url": url, "protocolBinding": "JSONRPC", "protocolVersion": "1.0"},
            {"url": url, "protocolBinding": "JSONRPC", "protocolVersion": "0.3"},
        ],
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "capabilities": {"streaming": true, "pushNotifications": false},
        "skills": card_skills(served, true),
        "security": {"schemes": ["api-key"], "apiKeyHeader": "Authorization"},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("a2a_oracle.json")).unwrap()
    }

    fn opt(value: &Value) -> Option<&Value> {
        (!value.is_null()).then_some(value)
    }

    #[test]
    fn messages_normalize_like_the_legacy_router() {
        let oracle = oracle();
        for case in oracle["messages"].as_array().unwrap() {
            let expected = &case[1];
            let actual =
                message_array(&case[0]).map(|messages| serde_json::to_value(messages).unwrap());
            assert_eq!(
                actual.as_ref().unwrap_or(&Value::Null),
                expected,
                "{}",
                case[0]
            );
        }
        // `messages` wins over `message`.
        let params = json!({"messages": [{"content": "a"}], "message": {"content": "b"}});
        assert_eq!(request_messages(&params).unwrap()[0].content, "a");
        let params = json!({"messages": [], "message": {"content": "b"}});
        assert_eq!(request_messages(&params).unwrap()[0].content, "b");
        assert!(request_messages(&json!({})).is_none());
    }

    #[test]
    fn v1_tasks_and_states_follow_the_legacy_reshaping() {
        let oracle = oracle();
        for case in oracle["v1_tasks"].as_array().unwrap() {
            let actual = v1_task(
                case[0]["id"].as_str().unwrap(),
                case[0]["state"].as_str().unwrap(),
                case[1].get("artifacts").unwrap_or(&Value::Null),
                opt(&case[2]),
            );
            assert_eq!(actual, case[3], "{}", case[0]);
        }
        for case in oracle["v1_states"].as_array().unwrap() {
            assert_eq!(v1_state(case[0].as_str().unwrap()), case[1]);
        }
        for (name, method) in oracle["v1_method_aliases"].as_object().unwrap() {
            assert_eq!(normalize_method(name), (method.as_str().unwrap(), true));
        }
        assert_eq!(normalize_method("tasks/get"), ("tasks/get", false));
    }

    #[test]
    fn transitions_and_retention_match_the_task_manager() {
        let oracle = oracle();
        for from in STATES {
            let allowed: Vec<&str> = oracle["transitions"][from]
                .as_array()
                .unwrap()
                .iter()
                .map(|state| state.as_str().unwrap())
                .collect();
            for to in STATES {
                assert_eq!(
                    can_transition(from, to),
                    allowed.contains(&to),
                    "{from} -> {to}"
                );
            }
            assert_eq!(is_terminal(from), allowed.is_empty());
        }
        for case in oracle["retention"].as_array().unwrap() {
            assert_eq!(
                history_retention_days(case[0].as_str()),
                case[1].as_i64().unwrap(),
                "{}",
                case[0]
            );
        }
    }

    #[test]
    fn sse_frames_carry_the_legacy_events() {
        let oracle = oracle();
        let frames = &oracle["frames"];
        let parse = |frame: &str| -> Value {
            serde_json::from_str(
                frame
                    .strip_prefix("data: ")
                    .unwrap()
                    .strip_suffix("\n\n")
                    .unwrap(),
            )
            .unwrap()
        };
        assert_eq!(
            parse(&chunk_frame("task-1", "partial ✓ text")),
            parse(frames["chunk"].as_str().unwrap())
        );
        assert_eq!(
            parse(&completion_frame(
                "task-1",
                &json!({"cost": 0.5, "nested": {"a": [1, 2]}})
            )),
            parse(frames["completion"].as_str().unwrap())
        );
        assert_eq!(
            parse(&failure_frame("task-1", "boom \"quoted\"")),
            parse(frames["failure"].as_str().unwrap())
        );
        assert!(heartbeat("now").starts_with(oracle["heartbeat_prefix"].as_str().unwrap()));
    }

    #[test]
    fn smart_routing_builds_the_legacy_request_and_result() {
        let oracle = oracle();
        let messages = vec![Message {
            role: "user".into(),
            content: "route me".into(),
        }];
        for case in oracle["smart_routing"].as_array().unwrap() {
            let metadata = if case[1].is_null() {
                json!({})
            } else {
                case[1].clone()
            };
            let model = smart_routing_model(&metadata);
            let sent = &case[2]["sent"][0]["body"];
            let body = smart_routing_body(&messages, &model);
            if metadata.get("combo").is_some() {
                // Deliberate difference: the combo is routed to by name.
                assert_eq!(body["model"], metadata["combo"]);
                assert_eq!(sent["x-combo"], metadata["combo"]);
            } else {
                assert_eq!(&body, sent, "{}", case[0]);
            }
            let Some(expected) = case[2].get("result") else {
                continue;
            };
            let result = smart_routing_result(
                &case[0],
                sent["model"].as_str().unwrap(),
                metadata.get("budget"),
                0,
                "2026-03-04T05:06:07.890Z",
            );
            assert_eq!(result.artifacts, expected["artifacts"], "{}", case[0]);
            assert_eq!(result.metadata, expected["metadata"], "{}", case[0]);
        }
    }

    #[test]
    fn agent_cards_list_the_served_skills() {
        let card = agent_card("http://gw", "1.2.3", &|id| id == "smart-routing");
        assert_eq!(card["url"], "http://gw/a2a");
        assert_eq!(card["skills"].as_array().unwrap().len(), 1);
        assert_eq!(card["skills"][0]["examples"].as_array().unwrap().len(), 3);
        let v1 = agent_card_v1("http://gw", "1.2.3", &|_| true);
        assert_eq!(v1["skills"].as_array().unwrap().len(), SKILLS.len());
        assert_eq!(v1["supportedInterfaces"][1]["protocolVersion"], "0.3");
        assert_eq!(js_number(0.5), "0.5");
        assert_eq!(js_number(2.0), "2");
        assert_eq!(json_rpc_status(-32602), 200);
    }
}
