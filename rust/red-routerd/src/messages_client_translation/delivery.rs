//! Messages-only finalization from open-sse/utils/stream.ts. Usage estimates
//! belong strictly to the outgoing message_delta, downstream of accounting.
//! The translator's provider usage and the durable ledger stay untouched.

use crate::cursor::{estimate_input_tokens, estimate_output_tokens};
use crate::kiro_eventstream::JsJson;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fmt, sync::Arc};

/// Keep ownership of the original streaming request only until a missing
/// usage report needs estimating. Do not serialize the request on the
/// ordinary path, or include its contents in debug output.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EstimateSource(Arc<Value>);

impl EstimateSource {
    pub(crate) fn from_request(body: Value) -> Option<Self> {
        (body["stream"] == true).then(|| Self(Arc::new(body)))
    }

    fn count(&self) -> u64 {
        JsJson::deserialize(self.0.as_ref()).map_or(0, |body| estimate_input_tokens(&body))
    }
}

impl fmt::Debug for EstimateSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("EstimateSource(<redacted>)")
    }
}

#[derive(Default)]
pub(crate) struct Delivery {
    source: Option<EstimateSource>,
    length: usize,
    saw_payload: bool,
    started: bool,
    has_block: bool,
    terminal: bool,
}

impl Delivery {
    pub(crate) fn new(source: Option<EstimateSource>) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }

    pub(crate) fn terminal(&self) -> bool {
        self.terminal
    }

    pub(crate) fn terminate(&mut self) {
        self.terminal = true;
        self.source = None;
    }

    pub(crate) fn observe(&mut self, chunk: &Value) {
        self.saw_payload = true;
        let Some(delta) = chunk.pointer("/choices/0/delta") else {
            return;
        };
        // JavaScript counts UTF-16 code units, including raw reasoning before
        // the client's thinking preference or the textual tool parser.
        let units = |s: &str| s.encode_utf16().count();
        let content = match &delta["content"] {
            Value::String(text) => units(text),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .map(units)
                .sum(),
            _ => 0,
        };
        let text = |key: &str| delta[key].as_str().filter(|text| !text.is_empty());
        let reasoning = if let Some(reasoning) = text("reasoning_content") {
            units(reasoning)
        } else {
            let unsupported = ["reasoning_text", "thinking", "thought"]
                .into_iter()
                .find_map(text);
            text("reasoning").map_or(0, units)
                + unsupported.map_or_else(
                    || {
                        delta["reasoning_details"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|detail| {
                                detail["text"]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                    .or_else(|| detail["content"].as_str())
                            })
                            .map(units)
                            .sum::<usize>()
                    },
                    units,
                )
        };
        self.length = self
            .length
            .saturating_add(content)
            .saturating_add(reasoning);
    }

    fn error(&mut self) -> Value {
        self.terminate();
        let body = crate::public_error::build_error_body(
            502,
            "Claude returned an empty response (no content block)",
            None,
            &Default::default(),
        );
        json!({ "type": "error", "error": body["error"] })
    }

    fn estimate_if_missing(&self, event: &mut Value) {
        if self.length == 0
            || ["input_tokens", "output_tokens"].iter().any(|field| {
                event["usage"][*field]
                    .as_f64()
                    .is_some_and(|value| value > 0.0)
            })
        {
            return;
        }
        event["usage"] = json!({
            "input_tokens": self.source.as_ref().map_or(0, EstimateSource::count),
            "output_tokens": estimate_output_tokens(self.length),
            "estimated": true,
        });
    }

    /// The legacy 3685/12398 guards terminate an empty successful HTTP
    /// upstream with one SSE error. Never manufacture a successful answer
    /// or append this error to an upstream error or a valid tool-only turn.
    pub(crate) fn events(&mut self, mut events: Vec<Value>, flush: bool) -> Vec<Value> {
        if self.terminal {
            return Vec::new();
        }
        for (index, event) in events.iter_mut().enumerate() {
            match event["type"].as_str() {
                Some("message_start") => self.started = true,
                Some("content_block_start" | "content_block_delta" | "content_block_stop") => {
                    self.has_block = true;
                }
                Some("message_delta" | "message_stop") if self.started && !self.has_block => {
                    *event = self.error();
                    events.truncate(index + 1);
                    return events;
                }
                Some("message_delta") => self.estimate_if_missing(event),
                Some("message_stop" | "error") => self.terminate(),
                _ => {}
            }
        }
        if flush && !self.terminal && !self.has_block && (self.started || !self.saw_payload) {
            events.push(self.error());
        }
        events
    }
}
