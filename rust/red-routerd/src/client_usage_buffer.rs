//! Final JSON projection of chatCore/clientUsageBuffer.ts. This runs after
//! ledger settlement, cache writes, plugins and logging. It owns the winning
//! translated request only for the lifetime of the answer, never a DB row.
use crate::{
    cursor::{estimate_input_tokens, estimate_output_tokens},
    kiro_eventstream::JsJson,
};
use axum::{
    body::Body,
    http::{header, StatusCode},
    response::Response,
};
use futures_util::{stream, StreamExt};
use serde_json::{json, Map, Value};
use std::sync::Mutex;

const CHAT_FIELDS: &[&str] = &[
    "prompt_tokens",
    "completion_tokens",
    "total_tokens",
    "cached_tokens",
    "reasoning_tokens",
    "prompt_tokens_details",
    "completion_tokens_details",
    "prompt_cache_hit_tokens",
    "prompt_cache_miss_tokens",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
    "estimated",
    "tokens_per_second",
];
const RESPONSES_FIELDS: &[&str] = &[
    "input_tokens",
    "output_tokens",
    "total_tokens",
    "input_tokens_details",
    "output_tokens_details",
    "estimated",
    "cost_in_usd_ticks",
    "server_side_tool_usage_details",
    "server_side_tool_usage",
    "tokens_per_second",
];

/// Only translated Chat and Responses JSON reach this layer. A provider that
/// speaks OpenAI directly does not use the Claude bridge, even on AgentRouter.
pub(crate) struct Presentation {
    payload: Vec<u8>,
    responses: bool,
    bridge: bool,
    provider_estimate: bool,
    configured: Option<u64>,
}

fn buffer(raw: Option<&str>, configured: Option<u64>) -> u64 {
    // Legacy parseInt(value, 10), non-negative, with zero as the opt-out.
    raw.and_then(|value| {
        let value = value.trim_start();
        let value = value.strip_prefix('+').unwrap_or(value);
        let count = value.bytes().take_while(u8::is_ascii_digit).count();
        value[..count].parse().ok()
    })
    .or(configured)
    .unwrap_or(2_000)
}

fn remote_reference(value: &JsJson, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    match value {
        JsJson::Array(items) => items.iter().any(|item| remote_reference(item, depth + 1)),
        JsJson::Object(map) => map.iter().any(|(key, nested)| {
            let reference = matches!(
                key.as_str(),
                "previous_response_id"
                    | "previousResponseId"
                    | "conversation_id"
                    | "conversationId"
                    | "thread_id"
                    | "threadId"
                    | "parent_message_id"
                    | "parentMessageId"
                    | "cached_content"
                    | "cachedContent"
                    | "file_id"
                    | "fileId"
                    | "image_url"
                    | "imageUrl"
                    | "audio_url"
                    | "audioUrl"
                    | "video_url"
                    | "videoUrl"
            );
            let present = match nested {
                JsJson::Null | JsJson::Bool(false) => false,
                JsJson::String(text) => !text.trim().is_empty(),
                JsJson::Array(items) => !items.is_empty(),
                JsJson::Object(items) => !items.is_empty(),
                _ => true,
            };
            (reference && present) || remote_reference(nested, depth + 1)
        }),
        _ => false,
    }
}

fn nonempty(usage: &Map<String, Value>) -> bool {
    [
        "prompt_tokens",
        "completion_tokens",
        "total_tokens",
        "input_tokens",
        "output_tokens",
        "promptTokenCount",
        "candidatesTokenCount",
        "totalTokenCount",
    ]
    .iter()
    .any(|key| {
        usage
            .get(*key)
            .and_then(Value::as_f64)
            .is_some_and(|count| count > 0.0)
    })
}

fn copy_if_absent(usage: &mut Map<String, Value>, target: &str, source: &str) {
    if !usage.contains_key(target) {
        if let Some(value) = usage.get(source).cloned() {
            usage.insert(target.to_owned(), value);
        }
    }
}

fn ensure_total(usage: &mut Map<String, Value>) {
    if !usage.contains_key("total_tokens") {
        if let (Some(input), Some(output)) = (
            usage.get("prompt_tokens").and_then(Value::as_u64),
            usage.get("completion_tokens").and_then(Value::as_u64),
        ) {
            usage.insert("total_tokens".into(), input.saturating_add(output).into());
        }
    }
}

fn filter(usage: &mut Map<String, Value>, responses: bool) {
    let fields = if responses {
        copy_if_absent(usage, "input_tokens", "prompt_tokens");
        copy_if_absent(usage, "output_tokens", "completion_tokens");
        RESPONSES_FIELDS
    } else {
        copy_if_absent(usage, "prompt_tokens", "input_tokens");
        copy_if_absent(usage, "completion_tokens", "output_tokens");
        ensure_total(usage);
        if let Some(cached) = usage
            .get("cached_tokens")
            .filter(|v| !v.is_null())
            .or_else(|| usage.get("cache_read_input_tokens"))
            .cloned()
        {
            let details = usage
                .entry("prompt_tokens_details")
                .or_insert_with(|| json!({}));
            if let Some(fields) = details.as_object_mut() {
                if fields
                    .get("cached_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    == 0
                {
                    fields.insert("cached_tokens".into(), cached);
                }
            }
        }
        CHAT_FIELDS
    };
    usage.retain(|name, _| fields.contains(&name.as_str()));
}

impl Presentation {
    pub(crate) fn new(
        payload: Vec<u8>,
        responses: bool,
        claude: bool,
        provider: Option<&str>,
    ) -> Self {
        let bridge = claude
            && provider.is_some_and(|name| {
                name.starts_with("anthropic-compatible-cc-") || name == "agentrouter"
            });
        Self {
            payload,
            responses,
            bridge,
            provider_estimate: false,
            configured: None,
        }
    }

    /// The settings snapshot is updated by the admin API. Read it once per
    /// winning attempt, without another database query.
    pub(crate) async fn configured(
        mut self,
        control: Option<&crate::control_plane::ControlPlane>,
    ) -> Self {
        if let Some(control) = control {
            self.configured = control.usage_token_buffer().await;
        }
        self
    }

    /// The Claude translator intentionally does not carry the estimate bit in
    /// its accounting usage. Save only this bit for the final presentation.
    pub(crate) fn note_estimate(&mut self) {
        self.provider_estimate = true;
    }

    /// #10705. A plausible upstream count is authoritative. Only parse the
    /// request if a repair is needed. This is the actual compact JSON sent to
    /// the selected provider, including tool definitions, not a route alias.
    fn repair(&self, usage: &mut Map<String, Value>) {
        let (key, alias, output, details) = if self.responses {
            (
                "input_tokens",
                "prompt_tokens",
                "output_tokens",
                "input_tokens_details",
            )
        } else {
            (
                "prompt_tokens",
                "input_tokens",
                "completion_tokens",
                "prompt_tokens_details",
            )
        };
        let reported = usage
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| usage.get(alias))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if reported > 0.0 && reported <= self.payload.len() as f64 * 2.0 + 8192.0 {
            return;
        }
        let Ok(request) = serde_json::from_slice::<JsJson>(&self.payload) else {
            return;
        };
        if reported >= 0.0 && remote_reference(&request, 0) {
            return;
        }
        let input = estimate_input_tokens(&request).max(1);
        usage.insert(key.into(), input.into());
        for field in ["cache_read_input_tokens", "cache_creation_input_tokens"] {
            usage.insert(field.into(), 0.into());
        }
        if !self.responses {
            usage.insert("cached_tokens".into(), 0.into());
        }
        if let Some(Value::Object(fields)) = usage.get_mut(details) {
            for field in [
                "cached_tokens",
                "cache_creation_tokens",
                "cache_write_tokens",
            ] {
                if let Some(value) = fields.get_mut(field) {
                    *value = 0.into();
                }
            }
        }
        if usage.contains_key("total_tokens") {
            let output = usage
                .get(output)
                .and_then(Value::as_u64)
                .unwrap_or_default();
            usage.insert("total_tokens".into(), input.saturating_add(output).into());
        }
    }

    /// #8331. Only the compatible bridge folds context headroom into visible
    /// counts. Never trust upstream context_budget_* values and never use one
    /// as the base for a second margin. Consume the context exactly once.
    fn project(self, answer: &mut Value, margin: u64) {
        let mut usage = match answer.get("usage").and_then(Value::as_object) {
            Some(reported) => {
                let mut usage = reported.clone();
                if self.provider_estimate {
                    usage.insert("estimated".into(), true.into());
                }
                self.repair(&mut usage);
                usage
            }
            None => Map::new(),
        };
        if !nonempty(&usage) {
            let Ok(request) = serde_json::from_slice::<JsJson>(&self.payload) else {
                return;
            };
            let input = estimate_input_tokens(&request);
            // JSON.stringify(choices?.[0]?.message?.content || "").length
            // deliberately counts the quotes, even on a Responses payload.
            let length = answer
                .pointer("/choices/0/message/content")
                .filter(|value| !value.is_null() && **value != false && **value != 0)
                .and_then(|value| serde_json::to_string(value).ok())
                .map_or(2, |content| content.encode_utf16().count());
            let output = estimate_output_tokens(length);
            usage.clear();
            usage.insert("prompt_tokens".into(), input.into());
            usage.insert("completion_tokens".into(), output.into());
            usage.insert("total_tokens".into(), input.saturating_add(output).into());
            usage.insert("estimated".into(), true.into());
        } else if margin > 0 && usage.get("estimated") != Some(&Value::Bool(true)) {
            ensure_total(&mut usage);
            if self.bridge {
                for field in ["prompt_tokens", "input_tokens", "total_tokens"] {
                    if let Some(count) = usage.get(field).and_then(Value::as_u64) {
                        usage.insert(field.into(), count.saturating_add(margin).into());
                    }
                }
            }
        }
        filter(&mut usage, self.responses);
        answer["usage"] = Value::Object(usage);
    }
}

/// The last seam. A cache hit and internal loop legs never arm a projection.
/// Preserve the original bytes on a no-op, and stream any oversized, malformed
/// or unexpected payload through unchanged.
pub(crate) async fn deliver(response: Response, slot: &Mutex<Option<Presentation>>) -> Response {
    let Some(context) = slot.lock().ok().and_then(|mut slot| slot.take()) else {
        return response;
    };
    if response.status() != StatusCode::OK
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
    {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let mut source = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = source.next().await {
        match chunk {
            Ok(chunk) if bytes.len().saturating_add(chunk.len()) <= 64 << 20 => {
                bytes.extend_from_slice(&chunk)
            }
            other => {
                let prefix = stream::iter([Ok(bytes.into()), other]);
                return Response::from_parts(parts, Body::from_stream(prefix.chain(source)));
            }
        }
    }
    if let Ok(mut answer) = serde_json::from_slice::<Value>(&bytes) {
        if answer.is_object() && answer.get("error").is_none() {
            let before = answer.get("usage").cloned();
            let margin = buffer(
                std::env::var("USAGE_TOKEN_BUFFER").ok().as_deref(),
                context.configured,
            );
            context.project(&mut answer, margin);
            if answer.get("usage") != before.as_ref() {
                if let Ok(projected) = serde_json::to_vec(&answer) {
                    parts.headers.remove(header::CONTENT_LENGTH);
                    bytes = projected;
                }
            }
        }
    }
    Response::from_parts(parts, Body::from(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_usage_matches_the_typescript_client_oracle() {
        let fixtures: Vec<Value> =
            serde_json::from_str(include_str!("client_usage_oracle.json")).unwrap();
        assert!(fixtures.len() >= 34);
        for case in fixtures {
            let bridge = case["bridge"] == true;
            let context = Presentation::new(
                serde_json::to_vec(&case["request"]).unwrap(),
                case["format"] == "openai-responses",
                bridge,
                Some(if bridge {
                    "anthropic-compatible-cc-local"
                } else {
                    "claude"
                }),
            );
            let mut answer = case["answer"].clone();
            context.project(&mut answer, case["buffer"].as_u64().unwrap());
            assert_eq!(answer, case["expected"], "{}", case["name"]);
        }
    }

    #[test]
    fn only_a_compatible_messages_route_gets_headroom_and_never_an_estimate() {
        assert_eq!(buffer(None, None), 2000);
        assert_eq!(buffer(None, Some(0)), 0);
        assert_eq!(buffer(None, Some(37)), 37);
        assert_eq!(buffer(Some("0"), Some(37)), 0);
        assert_eq!(buffer(Some(" +47.5"), Some(37)), 47);
        assert_eq!(buffer(Some("-1"), Some(37)), 37);
        let reported =
            json!({"usage":{"prompt_tokens":69,"completion_tokens":3,"total_tokens":72}});
        for (provider, claude, estimated, expected) in [
            ("agentrouter", true, false, 2069),
            ("agentrouter", false, false, 69),
            ("anthropic-compatible-cc-test", true, true, 69),
            ("anthropic-compatible-test", true, false, 69),
            ("claude", true, false, 69),
        ] {
            let mut context = Presentation::new(b"{}".to_vec(), false, claude, Some(provider));
            if estimated {
                context.note_estimate();
            }
            let mut client = reported.clone();
            context.project(&mut client, 2000);
            assert_eq!(client["usage"]["prompt_tokens"], expected, "{provider}");
            assert_eq!(client["usage"]["completion_tokens"], 3);
            assert_eq!(client["usage"]["total_tokens"], expected + 3);
            assert_eq!(client["usage"]["estimated"] == true, estimated);
            assert_eq!(reported["usage"]["prompt_tokens"], 69);
        }
    }

    #[tokio::test]
    async fn final_projection_is_consumed_once_and_never_rewrites_sse() {
        let slot = || {
            Mutex::new(Some(Presentation::new(
                b"{}".to_vec(),
                false,
                true,
                Some("agentrouter"),
            )))
        };
        let make = |media: &'static str, bytes: &str| {
            Response::builder()
                .header(header::CONTENT_TYPE, media)
                .body(Body::from(bytes.to_owned()))
                .unwrap()
        };
        let once = slot();
        let answer = make(
            "application/json",
            r#"{"usage":{"prompt_tokens":69,"completion_tokens":3,"total_tokens":72}}"#,
        );
        let delivered = deliver(answer, &once).await;
        assert!(once.lock().unwrap().is_none());
        let bytes = axum::body::to_bytes(delivered.into_body(), usize::MAX)
            .await
            .unwrap();
        let second = deliver(
            make("application/json", std::str::from_utf8(&bytes).unwrap()),
            &once,
        )
        .await;
        assert_eq!(
            axum::body::to_bytes(second.into_body(), usize::MAX)
                .await
                .unwrap(),
            bytes
        );
        let sse = "data: [DONE]\n\n";
        let answer = deliver(make("text/event-stream", sse), &slot()).await;
        assert_eq!(
            &axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .unwrap()[..],
            sse.as_bytes()
        );
    }
}
