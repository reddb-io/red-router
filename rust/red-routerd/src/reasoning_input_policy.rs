//! Reasoning continuation projected onto a target's reasoning transport
//! (legacy `open-sse/services/reasoningInputPolicy.ts`).
//!
//! A replayed conversation can carry reasoning as plaintext (`reasoning_text`
//! parts, Chat `reasoning_content` and friends) or as opaque provider state
//! (`encrypted_content`, `signature`, `format`). A target accepts one of the
//! two: the OpenAI, Codex, ChatGPT, xAI, Grok CLI and Muse Code providers take
//! opaque state, the others plaintext. Incompatible state is dropped (or the
//! attempt refused when asked), mixed state is projected item by item, and on
//! the Responses side string and `item_reference` items go, non-reasoning item
//! ids are stripped, inactive reasoning items are dropped (display summaries
//! too when the request does not store), an opaque item without `summary`
//! gets an empty one, and an empty input continues with "continue".

use serde_json::{json, Map, Value};

/// Legacy `ReasoningTransport`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transport {
    Plaintext,
    Opaque,
}

/// Legacy `ReasoningInputFormat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputFormat {
    Chat,
    Responses,
}

/// Registry providers (ids and aliases) declaring `reasoningTransport: "opaque"`.
const OPAQUE_PROVIDERS: [&str; 15] = [
    "chatgpt-web-codex",
    "cgpt-codex",
    "chatgpt-web",
    "codex-app-server",
    "cxa",
    "codex",
    "cx",
    "grok-cli",
    "gc",
    "muse-code",
    "mc",
    "openai",
    "xai",
    "xai-oauth",
    "xao",
];

const CHAT_PLAINTEXT_FIELDS: [&str; 5] = [
    "reasoning_content",
    "reasoning",
    "reasoning_text",
    "thinking",
    "thought",
];

/// Legacy `resolveReasoningTransport`.
pub(crate) fn resolve_transport(provider: Option<&str>, preserve_encrypted: bool) -> Transport {
    let normalized = provider
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    if OPAQUE_PROVIDERS.contains(&normalized.as_str())
        || normalized.starts_with("openai-compatible-responses")
        || normalized.starts_with("custom-openai-responses")
        || normalized.contains("codex")
        || normalized.contains("responses")
        || preserve_encrypted
    {
        Transport::Opaque
    } else {
        Transport::Plaintext
    }
}

fn non_empty_string(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty())
}

fn type_lower(record: &Map<String, Value>) -> String {
    record
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .unwrap_or_default()
}

fn is_summary_detail(record: &Map<String, Value>) -> bool {
    type_lower(record).contains("summary")
        || record.contains_key("summary")
        || record.contains_key("summary_text")
}

fn has_plaintext_reasoning(record: &Map<String, Value>) -> bool {
    record
        .get("content")
        .and_then(Value::as_array)
        .is_some_and(|content| {
            content.iter().any(|part| {
                part.as_object().is_some_and(|part| {
                    part.get("type").and_then(Value::as_str) == Some("reasoning_text")
                        && non_empty_string(part.get("text"))
                })
            })
        })
}

fn detail_has_plaintext(record: &Map<String, Value>) -> bool {
    !is_summary_detail(record)
        && (non_empty_string(record.get("text")) || non_empty_string(record.get("content")))
}

fn has_chat_plaintext_reasoning(record: &Map<String, Value>) -> bool {
    CHAT_PLAINTEXT_FIELDS
        .iter()
        .any(|field| non_empty_string(record.get(*field)))
        || record
            .get("reasoning_details")
            .and_then(Value::as_array)
            .is_some_and(|details| {
                details
                    .iter()
                    .filter_map(Value::as_object)
                    .any(detail_has_plaintext)
            })
}

/// Legacy `hasOpaqueReasoningState`.
fn has_opaque_state(record: &Map<String, Value>) -> bool {
    non_empty_string(record.get("encrypted_content"))
        || record.contains_key("signature")
        || record.contains_key("format")
}

fn has_opaque_detail(record: &Map<String, Value>) -> bool {
    let kind = type_lower(record);
    has_opaque_state(record)
        || ((kind.contains("encrypted") || kind.contains("opaque"))
            && non_empty_string(record.get("data")))
}

fn has_chat_opaque_reasoning(record: &Map<String, Value>) -> bool {
    has_opaque_state(record)
        || record
            .get("reasoning_details")
            .and_then(Value::as_array)
            .is_some_and(|details| {
                details
                    .iter()
                    .filter_map(Value::as_object)
                    .any(has_opaque_detail)
            })
}

#[derive(Default)]
struct Inspection {
    plaintext: bool,
    opaque: bool,
}

fn inspect_chat(messages: Option<&Value>) -> Inspection {
    let mut inspection = Inspection::default();
    for record in messages
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|record| record.get("role").and_then(Value::as_str) == Some("assistant"))
    {
        inspection.plaintext |= has_chat_plaintext_reasoning(record);
        inspection.opaque |= has_chat_opaque_reasoning(record);
        if inspection.plaintext && inspection.opaque {
            break;
        }
    }
    inspection
}

fn inspect_responses(input: Option<&Value>) -> Inspection {
    let mut inspection = Inspection::default();
    for record in input
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|record| record.get("type").and_then(Value::as_str) == Some("reasoning"))
    {
        inspection.plaintext |= has_plaintext_reasoning(record);
        inspection.opaque |= has_opaque_state(record);
        if inspection.plaintext && inspection.opaque {
            break;
        }
    }
    inspection
}

fn compatible(inspection: &Inspection, transport: Transport) -> bool {
    if !inspection.plaintext && !inspection.opaque {
        return true;
    }
    match transport {
        Transport::Plaintext => !inspection.opaque,
        Transport::Opaque => !inspection.plaintext,
    }
}

fn strip_opaque_fields(record: &mut Map<String, Value>) {
    for key in ["encrypted_content", "signature", "format", "data"] {
        record.remove(key);
    }
}

fn strip_chat_details(details: &[Value], transport: Transport) -> Vec<Value> {
    details
        .iter()
        .filter_map(|detail| {
            let Some(record) = detail.as_object() else {
                return Some(detail.clone());
            };
            let plaintext = detail_has_plaintext(record);
            let opaque = has_opaque_detail(record);
            if (!plaintext || transport == Transport::Plaintext)
                && (!opaque || transport == Transport::Opaque)
            {
                return Some(detail.clone());
            }
            let mut next = record.clone();
            if plaintext && transport != Transport::Plaintext {
                next.remove("text");
                next.remove("content");
            }
            if opaque && transport != Transport::Opaque {
                strip_opaque_fields(&mut next);
            }
            next.keys()
                .any(|key| key != "type")
                .then_some(Value::Object(next))
        })
        .collect()
}

fn drop_incompatible_chat(messages: &mut [Value], transport: Transport) {
    for message in messages.iter_mut() {
        let Some(record) = message.as_object_mut() else {
            continue;
        };
        if record.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        if transport != Transport::Plaintext {
            for field in CHAT_PLAINTEXT_FIELDS {
                record.remove(field);
            }
        }
        if transport != Transport::Opaque {
            strip_opaque_fields(record);
        }
        if let Some(Value::Array(details)) = record.get("reasoning_details") {
            let details = strip_chat_details(details, transport);
            if details.is_empty() {
                record.remove("reasoning_details");
            } else {
                record.insert("reasoning_details".to_owned(), Value::Array(details));
            }
        }
    }
}

fn has_display_summary(record: &Map<String, Value>) -> bool {
    record.contains_key("summary") || record.contains_key("summary_text")
}

fn drop_incompatible_responses(
    record: &Map<String, Value>,
    transport: Transport,
) -> Option<Map<String, Value>> {
    let mut next = record.clone();
    if transport != Transport::Plaintext {
        if let Some(Value::Array(content)) = record.get("content") {
            let content = content
                .iter()
                .filter(|part| {
                    part.as_object()
                        .and_then(|part| part.get("type"))
                        .and_then(Value::as_str)
                        != Some("reasoning_text")
                })
                .cloned()
                .collect::<Vec<_>>();
            if content.is_empty() {
                next.remove("content");
            } else {
                next.insert("content".to_owned(), Value::Array(content));
            }
        }
    }
    if transport != Transport::Opaque {
        strip_opaque_fields(&mut next);
    }
    let active = has_plaintext_reasoning(&next) || has_opaque_state(&next);
    (active || has_display_summary(&next)).then_some(next)
}

fn sanitize_responses_input(
    input: &[Value],
    transport: Transport,
    drop_incompatible: bool,
    strip_orphaned_summaries: bool,
) -> Vec<Value> {
    let mut filtered = Vec::new();
    for item in input {
        if item.is_string() {
            continue;
        }
        let Some(record) = item.as_object() else {
            filtered.push(item.clone());
            continue;
        };
        let kind = record.get("type").and_then(Value::as_str);
        if kind == Some("item_reference") {
            continue;
        }
        if kind == Some("reasoning") {
            let next = if drop_incompatible {
                drop_incompatible_responses(record, transport)
            } else {
                Some(record.clone())
            };
            let Some(mut next) = next else {
                continue;
            };
            let plaintext = has_plaintext_reasoning(&next);
            let opaque = has_opaque_state(&next);
            if !plaintext && !opaque && (!has_display_summary(&next) || strip_orphaned_summaries) {
                continue;
            }
            if !opaque || !next.get("id").is_some_and(Value::is_string) {
                next.remove("id");
            }
            if opaque && !next.contains_key("summary") {
                next.insert("summary".to_owned(), json!([]));
            }
            filtered.push(Value::Object(next));
            continue;
        }
        let mut cloned = record.clone();
        cloned.remove("id");
        filtered.push(Value::Object(cloned));
    }
    filtered
}

/// Legacy `applyReasoningInputPolicy`. With `reject` set, incompatible state
/// leaves the body untouched and returns true, so the caller can refuse the
/// attempt.
pub(crate) fn apply(
    body: &mut Map<String, Value>,
    format: InputFormat,
    transport: Transport,
    reject: bool,
) -> bool {
    let inspection = match format {
        InputFormat::Responses => inspect_responses(body.get("input")),
        InputFormat::Chat => inspect_chat(body.get("messages")),
    };
    let mixed = inspection.plaintext && inspection.opaque;
    let incompatible = !mixed && !compatible(&inspection, transport);
    if incompatible && reject {
        return true;
    }
    if format == InputFormat::Chat {
        if incompatible || mixed {
            if let Some(Value::Array(messages)) = body.get_mut("messages") {
                drop_incompatible_chat(messages, transport);
            }
        }
        return false;
    }
    if body
        .get("input")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        body.insert(
            "input".to_owned(),
            json!([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "continue"}]}]),
        );
    }
    let strip_orphaned_summaries = body.get("store") == Some(&Value::Bool(false));
    if let Some(Value::Array(input)) = body.get("input") {
        let sanitized = sanitize_responses_input(
            input,
            transport,
            incompatible || mixed,
            strip_orphaned_summaries,
        );
        body.insert("input".to_owned(), Value::Array(sanitized));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outputs of the legacy policy for the same bodies
    /// (`reasoning_input_policy_oracle.json`, generated with Node from the
    /// legacy module with its registry import replaced by the transport table
    /// above): each case through both transports, the reject option, and the
    /// transport resolution.
    #[test]
    fn projections_match_the_legacy_reasoning_input_policy() {
        let oracle: Value =
            serde_json::from_str(include_str!("reasoning_input_policy_oracle.json")).unwrap();
        for case in oracle["apply"].as_array().unwrap() {
            let format = match case["format"].as_str().unwrap() {
                "chat" => InputFormat::Chat,
                _ => InputFormat::Responses,
            };
            let transport = match case["transport"].as_str().unwrap() {
                "opaque" => Transport::Opaque,
                _ => Transport::Plaintext,
            };
            let reject = case["reject"].as_bool().unwrap();
            let mut body = case["body"].as_object().unwrap().clone();
            let refused = apply(&mut body, format, transport, reject);
            assert_eq!(refused, case["incompatible"].as_bool().unwrap(), "{case}");
            assert_eq!(Value::Object(body), case["out"], "{case}");
        }
        for case in oracle["transport"].as_array().unwrap() {
            let resolved = resolve_transport(case[0].as_str(), case[1].as_bool().unwrap());
            let expected = match case[2].as_str().unwrap() {
                "opaque" => Transport::Opaque,
                _ => Transport::Plaintext,
            };
            assert_eq!(resolved, expected, "{case}");
        }
    }
}
