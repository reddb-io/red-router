//! Gemini GenerateContent client on a Chat-format attempt.
//! Port of open-sse/translator/response/openai-to-gemini-sse.ts. Native
//! Gemini targets bypass both sides. The upstream usage ledger is settled
//! before the presentation step. Never forward Chat's [DONE] to a Gemini SDK.

mod request;
pub(crate) use request::request;

use crate::client_translation::{ClientStream, UntranslatableAnswer};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn finish_reason(reason: &str) -> &'static str {
    match reason {
        "length" => "MAX_TOKENS",
        "content_filter" => "SAFETY",
        _ => "STOP",
    }
}

fn attach_usage(answer: &mut Value, usage: &Value) {
    if !usage.is_object() {
        return;
    }
    let mut metadata = json!({
        "promptTokenCount": usage["prompt_tokens"].as_u64().unwrap_or_default(),
        "candidatesTokenCount": usage["completion_tokens"].as_u64().unwrap_or_default(),
        "totalTokenCount": usage["total_tokens"].as_u64().unwrap_or_default(),
    });
    if let Some(thoughts) = usage["completion_tokens_details"]["reasoning_tokens"]
        .as_u64()
        .filter(|n| *n > 0)
    {
        metadata["thoughtsTokenCount"] = thoughts.into();
    }
    answer["usageMetadata"] = metadata;
}

fn model<'a>(body: &'a Value, fallback: &'a str) -> &'a str {
    body["model"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
}

fn text_parts(message: &Value) -> Vec<Value> {
    let mut parts = Vec::new();
    if let Some(text) = message["reasoning_content"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        parts.push(json!({"text":text, "thought":true}));
    }
    if let Some(text) = message["content"].as_str().filter(|s| !s.is_empty()) {
        parts.push(json!({"text":text}));
    }
    parts
}

fn call_part(name: &str, arguments: &str) -> Value {
    let args = serde_json::from_str::<Value>(arguments).unwrap_or_else(|_| json!({}));
    json!({"functionCall":{"name":name, "args":args}})
}

fn candidate(parts: Vec<Value>, reason: Option<&str>) -> Value {
    let mut candidate = json!({"content":{"role":"model","parts":parts},"index":0});
    if let Some(reason) = reason {
        candidate["finishReason"] = finish_reason(reason).into();
    }
    json!({"candidates":[candidate]})
}

pub(crate) fn response(chat: &Value, fallback: &str) -> Result<Value, UntranslatableAnswer> {
    if chat["candidates"].is_array() || chat["error"].is_object() {
        return Ok(chat.clone());
    }
    let choice = &chat["choices"][0];
    let message = &choice["message"];
    if !message.is_object() {
        return Err(UntranslatableAnswer);
    }
    let mut parts = text_parts(message);
    let calls = message["tool_calls"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if calls.is_empty() && message["content"].as_str().unwrap_or_default().is_empty() {
        parts.push(json!({"text":""}));
    }
    for call in calls {
        let function = &call["function"];
        parts.push(call_part(
            function["name"].as_str().unwrap_or_default(),
            function["arguments"].as_str().unwrap_or_default(),
        ));
    }
    let mut answer = candidate(
        parts,
        Some(choice["finish_reason"].as_str().unwrap_or("stop")),
    );
    answer["modelVersion"] = model(chat, fallback).into();
    attach_usage(&mut answer, &chat["usage"]);
    Ok(answer)
}

#[derive(Default)]
struct ToolCall {
    name: String,
    arguments: String,
}

pub(crate) struct GeminiStream {
    model: String,
    calls: BTreeMap<u64, ToolCall>,
    buffered: usize,
    finished: bool,
    usage_sent: bool,
}

fn frame(body: Value) -> Vec<String> {
    vec![format!("data: {body}\r\n\r\n")]
}

impl GeminiStream {
    pub(crate) fn new(model: &str) -> Self {
        Self {
            model: model.to_owned(),
            calls: BTreeMap::new(),
            buffered: 0,
            finished: false,
            usage_sent: false,
        }
    }

    fn collect(&mut self, call: &Value) -> Result<(), ()> {
        let index = call["index"].as_u64().unwrap_or_default();
        let function = &call["function"];
        let name = function["name"].as_str().unwrap_or_default();
        let args = function["arguments"].as_str().unwrap_or_default();
        // Charge each fragment, including an empty one, to prevent a stream
        // of sparse indices from growing the map without bound.
        self.buffered = self.buffered.saturating_add(64 + name.len() + args.len());
        if self.buffered > crate::MAX_BODY_BYTES {
            return Err(());
        }
        let entry = self.calls.entry(index).or_default();
        entry.name.push_str(name);
        entry.arguments.push_str(args);
        Ok(())
    }
}

impl ClientStream for GeminiStream {
    fn push(&mut self, chunk: &Value) -> Vec<String> {
        if self.finished {
            // Some Chat servers deliver usage in a separate, choices-empty
            // event. A metadata-only update cannot replay a tool or stop.
            if !self.usage_sent
                && chunk["usage"].is_object()
                && chunk["choices"].as_array().is_some_and(Vec::is_empty)
            {
                self.usage_sent = true;
                let mut update = json!({"candidates": [], "modelVersion":model(chunk,&self.model)});
                attach_usage(&mut update, &chunk["usage"]);
                return frame(update);
            }
            return Vec::new();
        }
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        let mut parts = text_parts(delta);
        if let Some(calls) = delta["tool_calls"].as_array() {
            for call in calls {
                if self.collect(call).is_err() {
                    return self.fail(&Value::Null);
                }
            }
        }
        let reason = choice["finish_reason"].as_str().filter(|s| !s.is_empty());
        if reason.is_some() {
            self.finished = true;
            for call in std::mem::take(&mut self.calls).into_values() {
                if !call.name.is_empty() {
                    parts.push(call_part(&call.name, &call.arguments));
                }
            }
            if parts.is_empty() {
                parts.push(json!({"text":""}));
            }
        }
        if parts.is_empty() {
            return Vec::new();
        }
        let mut answer = candidate(parts, reason);
        if self.finished && chunk["usage"].is_object() {
            self.usage_sent = true;
            attach_usage(&mut answer, &chunk["usage"]);
            answer["modelVersion"] = model(chunk, &self.model).into();
        }
        frame(answer)
    }

    fn fail(&mut self, _: &Value) -> Vec<String> {
        if self.finished {
            return Vec::new();
        }
        self.calls.clear();
        self.finished = true;
        self.usage_sent = true;
        frame(
            json!({"error":{"code":502,"status":"UNAVAILABLE","message":"Invalid upstream stream"}}),
        )
    }

    fn finish(&mut self) -> Vec<String> {
        if self.finished {
            Vec::new()
        } else {
            self.fail(&Value::Null)
        }
    }

    fn abort(&mut self) -> Vec<String> {
        self.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(frames: Vec<String>) -> Value {
        assert_eq!(frames.len(), 1);
        serde_json::from_str(frames[0].strip_prefix("data: ").unwrap()).unwrap()
    }

    #[test]
    fn legacy_generate_content_and_stream_fixtures_match() {
        let oracle: Value =
            serde_json::from_str(include_str!("gemini_client_oracle.json")).unwrap();
        let fallback = oracle["fallback"].as_str().unwrap();
        for case in oracle["whole"].as_array().unwrap() {
            assert_eq!(
                response(&case["input"], fallback).unwrap(),
                case["expected"]
            );
        }
        for case in oracle["streams"].as_array().unwrap() {
            let mut stream = GeminiStream::new(fallback);
            let actual = case["input"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|chunk| stream.push(chunk))
                .map(|event| decode(vec![event]))
                .collect::<Vec<_>>();
            assert_eq!(Value::Array(actual), case["expected"]);
            assert!(stream.done().is_empty());
        }
    }

    #[test]
    fn whole_answer_keeps_thoughts_and_structured_calls() {
        let body = json!({"choices":[{"message":{"reasoning_content":"think","tool_calls":[
            {"function":{"name":"find","arguments":"{\"q\":42}"}}]},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":2,"completion_tokens":4,"total_tokens":6,
              "completion_tokens_details":{"reasoning_tokens":1}}});
        let actual = response(&body, "public").unwrap();
        assert_eq!(
            actual["candidates"][0]["content"]["parts"],
            json!([
                {"text":"think","thought":true},{"functionCall":{"name":"find","args":{"q":42}}}
            ])
        );
        assert_eq!(actual["candidates"][0]["finishReason"], "STOP");
        assert_eq!(actual["usageMetadata"]["thoughtsTokenCount"], 1);
        assert_eq!(actual["modelVersion"], "public");
        assert!(response(&json!({}), "public").is_err());
    }

    #[test]
    fn interleaved_calls_are_flushed_once_in_index_order_then_usage() {
        let mut s = GeminiStream::new("fallback");
        assert!(s
            .push(&json!({"choices":[{"delta":{"role":"assistant"}}]}))
            .is_empty());
        for calls in [
            json!([{"index":1,"function":{"name":"b","arguments":"{"}},{"index":0,"function":{"name":"a"}}]),
            json!([{"index":1,"function":{"arguments":"\"x\":1}"}}]),
        ] {
            assert!(s
                .push(&json!({"choices":[{"delta":{"tool_calls":calls}}]}))
                .is_empty());
        }
        let stop = json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]});
        let result = decode(s.push(&stop));
        assert_eq!(
            result["candidates"][0]["content"]["parts"],
            json!([
                {"functionCall":{"name":"a","args":{}}},{"functionCall":{"name":"b","args":{"x":1}}}
            ])
        );
        assert!(s.push(&stop).is_empty());
        let usage = json!({"choices":[],"usage":{"total_tokens":5}});
        assert_eq!(
            decode(s.push(&usage))["usageMetadata"]["totalTokenCount"],
            5
        );
        assert!(s.push(&usage).is_empty());
        assert!(s.done().is_empty());
    }

    #[test]
    fn broken_stream_does_not_dispatch_a_partial_tool() {
        let mut s = GeminiStream::new("model");
        assert!(s.push(&json!({"choices":[{"delta":{"tool_calls":[{"function":{"name":"x","arguments":"{"}}]}}]})).is_empty());
        assert_eq!(decode(s.abort())["error"]["code"], 502);
        assert!(s.finish().is_empty());
    }
}
