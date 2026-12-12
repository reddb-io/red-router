//! A Chat Completions chunk stream as Responses API events, for an OpenAI
//! Responses client served through the OpenAI Chat hub. Ported from
//! `openaiToOpenAIResponsesResponse` and its helpers in the legacy
//! `open-sse/translator/response/openai-responses.ts`, with the state of
//! `initState` (`translator/index.ts`) and the event numbering of
//! `openai-responses/eventEmitter.ts`.
//!
//! The stream is a state machine fed chunk by chunk. The first chunk with a
//! choice opens the response (`response.created`, `response.in_progress`).
//! Reasoning, text and tool calls each open an output item, stream their
//! deltas and close with the `done` events; the terminal event is
//! `response.completed`, `response.incomplete` (a `length`, `content_filter`
//! or `pause_turn` finish) or `response.failed` (an upstream error, or a
//! stream that ended with no finish reason). Completion waits for the usage
//! chunk an upstream sends after the finish reason. Every event carries the
//! next `sequence_number`, starting at 1. Ids follow the legacy code:
//! `resp_<chat id>`, `msg_<response id>_<index>`, `rs_<response id>_<index>`
//! and `fc_<call id>`.
//!
//! Legacy behaviors kept on purpose, pinned by the oracle: text that arrives
//! after a tool call closed the message opens a fresh message item for every
//! such delta (#13693); a custom tool streams no argument deltas and delivers
//! its raw input when it closes (#1007); a tool call that changes id at the
//! same index closes the first call, which is left out of the final output.
//!
//! Differences from the legacy code, on values an upstream does not send in
//! practice: a choice or tool call `index` that is not a non-negative integer
//! counts as 0, content that is not a string is ignored, and a tool call id
//! or name that is not a string counts as missing.

use crate::{
    reasoning_placeholder::{
        strip_internal_reasoning_placeholder, NON_ANTHROPIC_THINKING_PLACEHOLDER,
    },
    responses_client_translation::ResponseContext,
    responses_helpers::readable_reasoning,
    responses_stream_support::{
        append_tool_call_argument_delta, build_tool_call_item, finalize_terminal_status,
    },
    responses_tool_identity::{
        apply_function_call_identity, resolve_request_tool_identity, LocalToolCallIndex,
    },
    stream_error_format::{project_completed_stream_error, StreamFailure},
    stream_terminal::{StreamTerminalTracker, INCOMPLETE_STREAM_FAILURE},
};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// One Responses API server-sent event: the `event:` name and its `data:`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResponsesEvent {
    pub event: &'static str,
    pub data: Value,
}

fn record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

fn non_empty_string(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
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

/// The first value that is neither missing nor null (JavaScript `??`).
fn first_present<const N: usize>(values: [Option<&Value>; N]) -> Option<&Value> {
    values.into_iter().flatten().find(|value| !value.is_null())
}

/// A non-negative integer index, as a number or a numeric string; else 0.
fn index_of(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(number)) => number.as_u64().unwrap_or(0),
        Some(Value::String(text)) => text.parse().unwrap_or(0),
        _ => 0,
    }
}

static DEEPSEEK_R1: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"deepseek[-_/]?r1(?-u:\b)").expect("static pattern"));
static R1_DISTILL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"r1[-_/]?distill(?-u:\b)").expect("static pattern"));
static QWQ: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[/:_-])qwq(?:[/._:-]|$)").expect("static pattern"));
static K3: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[/_-])k3(?:[/._:-]|$)").expect("static pattern"));
static MINIMAX_M3: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"minimax[-_]?m3(?-u:\b)").expect("static pattern"));

/// Legacy `shouldParseTextualReasoningTags`: the routes whose upstream uses
/// `<think>` tags in the content as its native reasoning channel (DeepSeek
/// R1 and its distills, QwQ, K3, MiniMax M3), never an Antigravity route.
/// Other models keep the tags as visible text.
pub(crate) fn should_parse_textual_reasoning_tags(provider: &str, model: &str) -> bool {
    let provider = provider.to_lowercase();
    let model = model.to_lowercase();
    if provider.contains("antigravity")
        || provider == "agy"
        || model.contains("antigravity/")
        || model.starts_with("agy/")
    {
        return false;
    }
    let route = format!("{provider}/{model}");
    let minimax = provider == "minimax" || provider == "minimax-cn";
    DEEPSEEK_R1.is_match(&route)
        || R1_DISTILL.is_match(&route)
        || QWQ.is_match(&route)
        || K3.is_match(&model)
        || MINIMAX_M3.is_match(if minimax { &model } else { &route })
}

/// Whether the scan is inside a JSON string, and whether the fragment ended
/// in the middle of an escape sequence; kept per tool call across chunks.
#[derive(Debug, Clone, Copy, Default)]
struct EscapeState {
    in_string: bool,
    pending_escape: bool,
}

/// Legacy `escapeJsonStringValues`: raw newlines, carriage returns and tabs
/// inside JSON string values are escaped, for upstreams that emit them
/// literally in tool arguments. Argument deltas are arbitrary slices of one
/// JSON text, so the state persists across the fragments of a tool call.
fn escape_json_string_values(json: &str, state: &mut EscapeState) -> String {
    let mut escaped = String::with_capacity(json.len());
    for ch in json.chars() {
        if state.pending_escape {
            escaped.push(ch);
            state.pending_escape = false;
        } else if state.in_string && ch == '\\' {
            escaped.push(ch);
            state.pending_escape = true;
        } else if ch == '"' {
            escaped.push(ch);
            state.in_string = !state.in_string;
        } else if state.in_string && ch == '\n' {
            escaped.push_str("\\n");
        } else if state.in_string && ch == '\r' {
            escaped.push_str("\\r");
        } else if state.in_string && ch == '\t' {
            escaped.push_str("\\t");
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

/// Legacy `fixDoubleEscapedTabs` (#12831): a tab over-escaped as `\\t` inside
/// a JSON string value becomes the single escape `\t`. The scan starts
/// outside a string for every fragment, as the legacy code does.
fn fix_double_escaped_tabs(json: &str) -> String {
    let chars: Vec<char> = json.chars().collect();
    let mut fixed = String::with_capacity(json.len());
    let mut in_string = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if in_string && ch == '\\' {
            if chars.get(index + 1) == Some(&'\\') && chars.get(index + 2) == Some(&'t') {
                fixed.push_str("\\t");
                index += 3;
            } else {
                fixed.push(ch);
                fixed.extend(chars.get(index + 1));
                index += 2;
            }
            continue;
        }
        if ch == '"' {
            in_string = !in_string;
        }
        fixed.push(ch);
        index += 1;
    }
    fixed
}

fn number_sum(left: &Value, right: &Value) -> Value {
    match (left.as_i64(), right.as_i64()) {
        (Some(left), Some(right)) => json!(left.saturating_add(right)),
        _ => json!(left.as_f64().unwrap_or(0.0) + right.as_f64().unwrap_or(0.0)),
    }
}

/// One field of a usage details object, when the container is an object.
fn usage_detail<'a>(
    usage: &'a Map<String, Value>,
    container: &str,
    key: &str,
) -> Option<&'a Value> {
    record(usage.get(container)).and_then(|details| details.get(key))
}

/// The usage of a chunk in Responses fields: the Chat or the Responses token
/// names, the cache read and cache creation counters from any upstream shape
/// (legacy `resolveResponsesCacheUsageDetails`), and the reasoning tokens.
fn responses_usage(usage: &Value) -> Value {
    let empty = Map::new();
    let usage = usage.as_object().unwrap_or(&empty);
    let detail = |container, key| usage_detail(usage, container, key);
    let zero = json!(0);
    let input =
        first_present([usage.get("input_tokens"), usage.get("prompt_tokens")]).unwrap_or(&zero);
    let output = first_present([usage.get("output_tokens"), usage.get("completion_tokens")])
        .unwrap_or(&zero);
    let cached = first_present([
        detail("input_tokens_details", "cached_tokens"),
        detail("prompt_tokens_details", "cached_tokens"),
    ]);
    let created = first_present([
        usage.get("cache_creation_input_tokens"),
        detail("prompt_tokens_details", "cache_creation_tokens"),
        detail("input_tokens_details", "cache_creation_tokens"),
        detail("prompt_tokens_details", "cache_write_tokens"),
        detail("input_tokens_details", "cache_write_tokens"),
        usage.get("cache_write_tokens"),
    ]);
    let mut input_details = Map::new();
    input_details.insert("cached_tokens".to_owned(), json!(0));
    if let Some(cached) = cached.filter(|cached| truthy(Some(*cached))) {
        input_details.insert("cached_tokens".to_owned(), cached.clone());
    }
    if let Some(created) = created.filter(|created| truthy(Some(*created))) {
        input_details.insert("cache_creation_tokens".to_owned(), created.clone());
    }
    let reasoning = first_present([
        detail("output_tokens_details", "reasoning_tokens"),
        detail("completion_tokens_details", "reasoning_tokens"),
    ])
    .filter(|value| value.as_f64().is_some_and(f64::is_finite))
    .unwrap_or(&zero);
    let total = first_present([usage.get("total_tokens")])
        .cloned()
        .unwrap_or_else(|| number_sum(input, output));
    json!({
        "input_tokens": input,
        "input_tokens_details": input_details,
        "output_tokens": output,
        "output_tokens_details": {"reasoning_tokens": reasoning},
        "total_tokens": total,
    })
}

/// A message output item, keyed by its output index.
#[derive(Debug, Default)]
struct MessageItem {
    content_added: bool,
    done: bool,
    text: String,
}

/// A tool call in flight, keyed by the upstream tool call index.
#[derive(Debug, Default)]
struct ToolCall {
    call_id: Option<String>,
    name: Option<String>,
    /// The arguments received so far; `None` until the first delta.
    arguments: Option<String>,
    escape: EscapeState,
    added: bool,
    done: bool,
}

/// The translation of one Chat Completions stream into Responses events.
pub(crate) struct ResponsesClientStream {
    context: ResponseContext,
    sequence: u64,
    response_id: String,
    created: u64,
    started: bool,
    model: Option<String>,
    messages: BTreeMap<u64, MessageItem>,
    reasoning_id: String,
    reasoning_index: i64,
    reasoning_text: String,
    reasoning_done: bool,
    in_thinking: bool,
    parse_reasoning_tags: bool,
    tool_calls: BTreeMap<u64, ToolCall>,
    local_indexes: LocalToolCallIndex,
    allocated_tool_indexes: BTreeSet<u64>,
    /// Closed items as `(output_index, sequence, item)`.
    completed: Vec<(u64, u64, Value)>,
    completed_sent: bool,
    usage: Option<Value>,
    finish_reason: Option<String>,
    saw_generation_terminal: bool,
    saw_explicit_done: bool,
    awaiting_trailing_usage: bool,
    upstream_error: Option<StreamFailure>,
    terminal: StreamTerminalTracker,
}

impl ResponsesClientStream {
    /// A stream answering the request `context` describes.
    pub(crate) fn new(context: ResponseContext) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        Self::at(context, now)
    }

    /// As `new`, with the clock that names a response whose upstream sends no
    /// id (`resp_<milliseconds>`) and stamps `created_at`.
    pub(crate) fn at(context: ResponseContext, now_ms: u128) -> Self {
        let terminal = StreamTerminalTracker::new("openai", context.expected_choices);
        Self {
            context,
            sequence: 0,
            response_id: format!("resp_{now_ms}"),
            created: u64::try_from(now_ms / 1000).unwrap_or(u64::MAX),
            started: false,
            model: None,
            messages: BTreeMap::new(),
            reasoning_id: String::new(),
            reasoning_index: -1,
            reasoning_text: String::new(),
            reasoning_done: false,
            in_thinking: false,
            parse_reasoning_tags: false,
            tool_calls: BTreeMap::new(),
            local_indexes: LocalToolCallIndex::default(),
            allocated_tool_indexes: BTreeSet::new(),
            completed: Vec::new(),
            completed_sent: false,
            usage: None,
            finish_reason: None,
            saw_generation_terminal: false,
            saw_explicit_done: false,
            awaiting_trailing_usage: false,
            upstream_error: None,
            terminal,
        }
    }

    /// The failure the stream ended with, if any: a mid-stream error chunk,
    /// one set through `fail`, or the missing terminal event `finish` found.
    #[cfg(test)]
    pub(crate) fn upstream_error(&self) -> Option<&StreamFailure> {
        self.upstream_error.as_ref()
    }

    /// Whether the terminal event has been emitted. This can precede the
    /// underlying chat sentinel when the final usage has already arrived.
    pub(crate) fn is_complete(&self) -> bool {
        self.completed_sent
    }

    /// Record an upstream failure found outside the chunks (the transport
    /// broke, the upstream sent an error frame): the items still open close
    /// as `incomplete` and the terminal event is `response.failed`.
    pub(crate) fn fail(&mut self, failure: StreamFailure) {
        self.upstream_error = Some(failure);
    }

    /// The upstream `[DONE]` sentinel: the stream ended on purpose, so a
    /// missing finish reason is not a failure.
    pub(crate) fn done(&mut self) -> Vec<ResponsesEvent> {
        if self.completed_sent {
            return Vec::new();
        }
        self.saw_explicit_done = true;
        self.finish()
    }

    /// The end of the upstream stream: close what is open and emit the
    /// terminal event. A stream that never finished and saw no `[DONE]` fails
    /// with the incomplete stream failure.
    pub(crate) fn finish(&mut self) -> Vec<ResponsesEvent> {
        if self.completed_sent {
            return Vec::new();
        }
        if !self.saw_generation_terminal && !self.saw_explicit_done && self.upstream_error.is_none()
        {
            self.upstream_error = Some(StreamFailure {
                status: INCOMPLETE_STREAM_FAILURE.status,
                message: INCOMPLETE_STREAM_FAILURE.message.to_owned(),
                code: Some(INCOMPLETE_STREAM_FAILURE.code.to_owned()),
                error_type: Some(INCOMPLETE_STREAM_FAILURE.error_type.to_owned()),
            });
        }
        let mut events = Vec::new();
        self.close_open_items(&mut events);
        self.send_completed(&mut events);
        events
    }

    /// Feed one Chat Completions chunk (the parsed `data:` JSON). A null
    /// chunk ends the stream and `{"done": true}` is the `[DONE]` sentinel,
    /// as in the legacy translator.
    pub(crate) fn push(&mut self, chunk: &Value) -> Vec<ResponsesEvent> {
        if !truthy(Some(chunk)) {
            return self.finish();
        }
        if self.completed_sent {
            return Vec::new();
        }
        let empty = Map::new();
        let root = chunk.as_object().unwrap_or(&empty);
        if root.get("done") == Some(&Value::Bool(true)) {
            return self.done();
        }
        if !self.saw_generation_terminal {
            self.saw_generation_terminal = self.terminal.observe(chunk);
        }
        // Usage from any chunk, so the terminal event has the Responses fields.
        if let Some(usage) = root.get("usage").filter(|usage| truthy(Some(*usage))) {
            self.usage = Some(responses_usage(usage));
        }

        let choices = root
            .get("choices")
            .and_then(Value::as_array)
            .filter(|choices| !choices.is_empty());
        let Some(choices) = choices else {
            // An aggregator can answer 200 and then send a chunk with no
            // choices and a top-level error: the stream failed mid-request.
            let error = root
                .get("error")
                .filter(|error| error.is_object() || error.is_array());
            if let Some(error) = error {
                self.upstream_error = Some(error_chunk_failure(error));
                return Vec::new();
            }
            // The usage chunk a finish reason was waiting for (#6906).
            let mut events = Vec::new();
            if self.awaiting_trailing_usage {
                self.send_completed(&mut events);
            }
            return events;
        };

        let mut events = Vec::new();
        let choice = choices[0].as_object().unwrap_or(&empty);
        let index = index_of(choice.get("index"));
        let delta = record(choice.get("delta")).unwrap_or(&empty);
        let chunk_model = root.get("model").and_then(Value::as_str);
        if let (false, Some(model)) = (self.parse_reasoning_tags, chunk_model) {
            self.parse_reasoning_tags = should_parse_textual_reasoning_tags("", model);
        }
        if self.model.is_none() {
            self.model = chunk_model
                .map(js_trim)
                .filter(|model| !model.is_empty())
                .map(str::to_owned);
        }

        if !self.started {
            self.started = true;
            match root.get("id") {
                Some(Value::String(id)) if !id.is_empty() => {
                    self.response_id = format!("resp_{id}");
                }
                Some(id @ Value::Number(_)) if truthy(Some(id)) => {
                    self.response_id = format!("resp_{id}");
                }
                _ => {}
            }
            for event in ["response.created", "response.in_progress"] {
                let response = self.response_snapshot("in_progress", Value::Null, Vec::new());
                self.emit(&mut events, event, json!({"response": response}));
            }
        }

        let reasoning = readable_reasoning(choice.get("delta").unwrap_or(&Value::Null));
        if !reasoning.is_empty() && js_trim(&reasoning) != NON_ANTHROPIC_THINKING_PLACEHOLDER {
            self.start_reasoning(&mut events, index);
            self.emit_reasoning_delta(&mut events, &reasoning);
        }

        // The internal reasoning placeholder a model echoes into content is
        // stripped (#8081); the tool calls and the finish reason of the same
        // chunk are still handled.
        let content = non_empty_string(delta.get("content"))
            .map(strip_internal_reasoning_placeholder)
            .filter(|content| !content.is_empty());
        if let Some(mut content) = content {
            if self.reasoning_open() && (!self.parse_reasoning_tags || !self.in_thinking) {
                self.close_reasoning(&mut events);
            }
            if self.parse_reasoning_tags {
                if content.contains("<think>") {
                    self.in_thinking = true;
                    content = content.replace("<think>", "");
                    self.start_reasoning(&mut events, index);
                }
                if let Some((thinking, rest)) = content.split_once("</think>") {
                    let (thinking, rest) = (thinking.to_owned(), rest.to_owned());
                    self.emit_reasoning_delta(&mut events, &thinking);
                    self.close_reasoning(&mut events);
                    self.in_thinking = false;
                    content = rest;
                }
                if self.in_thinking && !content.is_empty() {
                    // A textual think block that is still open ends the
                    // handling of this chunk, as in the legacy translator.
                    self.emit_reasoning_delta(&mut events, &content);
                    return events;
                }
            }
            if !content.is_empty() {
                let message_index = self.message_index(index);
                self.emit_text(&mut events, message_index, &content);
            }
        }

        let calls = delta
            .get("tool_calls")
            .and_then(Value::as_array)
            .filter(|calls| !calls.is_empty());
        if let Some(calls) = calls {
            // Reasoning and the message close first, so a tool call never
            // shares an output index with an open item.
            if self.reasoning_open() {
                self.close_reasoning(&mut events);
            }
            let message_index = self.message_index(index);
            self.close_message(&mut events, message_index);
            for call in calls.iter().filter_map(Value::as_object) {
                self.emit_tool_call(&mut events, call);
            }
        }

        let finish_reason = choice
            .get("finish_reason")
            .filter(|reason| truthy(Some(*reason)));
        if let Some(reason) = finish_reason {
            self.finish_reason = Some(match reason {
                Value::String(reason) => reason.clone(),
                other => other.to_string(),
            });
            if self.saw_generation_terminal {
                self.close_open_items(&mut events);
                // Usage that already arrived completes now; otherwise the
                // completion waits for the trailing usage chunk (#6906).
                if self.usage.is_some() {
                    self.send_completed(&mut events);
                } else {
                    self.awaiting_trailing_usage = true;
                }
            }
        }
        events
    }

    fn emit(&mut self, events: &mut Vec<ResponsesEvent>, event: &'static str, data: Value) {
        self.sequence += 1;
        let mut data = match data {
            Value::Object(data) => data,
            _ => Map::new(),
        };
        data.insert("type".to_owned(), json!(event));
        data.insert("sequence_number".to_owned(), json!(self.sequence));
        events.push(ResponsesEvent {
            event,
            data: Value::Object(data),
        });
    }

    fn response_snapshot(
        &self,
        status: &str,
        error: Value,
        output: Vec<Value>,
    ) -> Map<String, Value> {
        let mut response = Map::new();
        response.insert("id".to_owned(), json!(self.response_id));
        response.insert("object".to_owned(), json!("response"));
        response.insert("created_at".to_owned(), json!(self.created));
        response.insert("status".to_owned(), json!(status));
        response.insert("background".to_owned(), json!(false));
        response.insert("error".to_owned(), error);
        response.insert("output".to_owned(), Value::Array(output));
        // The upstream-resolved model, which the Responses object carries (#3697).
        if let Some(model) = &self.model {
            response.insert("model".to_owned(), json!(model));
        }
        response
    }

    fn item_status(&self) -> &'static str {
        if self.upstream_error.is_some() {
            "incomplete"
        } else {
            "completed"
        }
    }

    fn record_completed(&mut self, output_index: u64, item: Value) {
        self.completed.push((output_index, self.sequence, item));
    }

    fn reasoning_open(&self) -> bool {
        !self.reasoning_id.is_empty() && !self.reasoning_done
    }

    /// The reasoning output index, 0 before any reasoning item.
    fn reasoning_output_index(&self) -> u64 {
        u64::try_from(self.reasoning_index).unwrap_or(0)
    }

    /// The message sits after the reasoning item when there is one.
    fn message_index(&self, choice_index: u64) -> u64 {
        if self.reasoning_id.is_empty() {
            choice_index
        } else {
            self.reasoning_output_index() + 1
        }
    }

    fn start_reasoning(&mut self, events: &mut Vec<ResponsesEvent>, index: u64) {
        if !self.reasoning_id.is_empty() {
            return;
        }
        self.reasoning_id = format!("rs_{}_{index}", self.response_id);
        self.reasoning_index = i64::try_from(index).unwrap_or(i64::MAX);
        let id = self.reasoning_id.clone();
        self.emit(
            events,
            "response.output_item.added",
            json!({
                "output_index": index,
                "item": {"id": id, "type": "reasoning", "summary": [], "status": "in_progress"},
            }),
        );
        self.emit(
            events,
            "response.reasoning_summary_part.added",
            json!({
                "item_id": id,
                "output_index": index,
                "summary_index": 0,
                "part": {"type": "summary_text", "text": ""},
            }),
        );
    }

    fn emit_reasoning_delta(&mut self, events: &mut Vec<ResponsesEvent>, text: &str) {
        if text.is_empty() {
            return;
        }
        self.reasoning_text.push_str(text);
        let data = json!({
            "item_id": self.reasoning_id,
            "output_index": self.reasoning_index,
            "summary_index": 0,
            "delta": text,
        });
        self.emit(events, "response.reasoning_summary_text.delta", data);
    }

    fn close_reasoning(&mut self, events: &mut Vec<ResponsesEvent>) {
        if !self.reasoning_open() {
            return;
        }
        self.reasoning_done = true;
        let (id, index, text) = (
            self.reasoning_id.clone(),
            self.reasoning_index,
            self.reasoning_text.clone(),
        );
        self.emit(
            events,
            "response.reasoning_summary_text.done",
            json!({"item_id": id, "output_index": index, "summary_index": 0, "text": text}),
        );
        self.emit(
            events,
            "response.reasoning_summary_part.done",
            json!({
                "item_id": id,
                "output_index": index,
                "summary_index": 0,
                "part": {"type": "summary_text", "text": text},
            }),
        );
        let item = json!({
            "id": id,
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": text}],
            "status": self.item_status(),
        });
        self.emit(
            events,
            "response.output_item.done",
            json!({"output_index": index, "item": item}),
        );
        self.record_completed(self.reasoning_output_index(), item);
    }

    /// The next output index no message, tool call or reasoning item claims.
    fn next_free_message_index(&self, requested: u64) -> u64 {
        let mut candidate = requested;
        while self.messages.contains_key(&candidate)
            || self.allocated_tool_indexes.contains(&candidate)
            || (!self.reasoning_id.is_empty() && candidate == self.reasoning_output_index())
        {
            candidate += 1;
        }
        candidate
    }

    fn emit_text(&mut self, events: &mut Vec<ResponsesEvent>, requested: u64, content: &str) {
        // Text after a tool call closed the message goes to a fresh message
        // item: a closed item stays immutable (#13693).
        let index = if self.messages.get(&requested).is_some_and(|item| item.done) {
            self.next_free_message_index(requested)
        } else {
            requested
        };
        let id = format!("msg_{}_{index}", self.response_id);
        let opened = match self.messages.entry(index) {
            Entry::Vacant(slot) => {
                slot.insert(MessageItem::default());
                true
            }
            Entry::Occupied(_) => false,
        };
        if opened {
            self.emit(
                events,
                "response.output_item.added",
                json!({
                    "output_index": index,
                    "item": {
                        "id": id,
                        "type": "message",
                        "content": [],
                        "role": "assistant",
                        "status": "in_progress",
                    },
                }),
            );
        }
        let content_added = self
            .messages
            .get(&index)
            .is_some_and(|item| item.content_added);
        if !content_added {
            self.emit(
                events,
                "response.content_part.added",
                json!({
                    "item_id": id,
                    "output_index": index,
                    "content_index": 0,
                    "part": {"type": "output_text", "annotations": [], "logprobs": [], "text": ""},
                }),
            );
        }
        self.emit(
            events,
            "response.output_text.delta",
            json!({
                "item_id": id,
                "output_index": index,
                "content_index": 0,
                "delta": content,
                "logprobs": [],
            }),
        );
        if let Some(item) = self.messages.get_mut(&index) {
            item.content_added = true;
            item.text.push_str(content);
        }
    }

    fn close_message(&mut self, events: &mut Vec<ResponsesEvent>, index: u64) {
        let Some(item) = self.messages.get_mut(&index).filter(|item| !item.done) else {
            return;
        };
        item.done = true;
        let text = item.text.clone();
        let id = format!("msg_{}_{index}", self.response_id);
        let part = json!({"type": "output_text", "annotations": [], "logprobs": [], "text": text});
        self.emit(
            events,
            "response.output_text.done",
            json!({
                "item_id": id,
                "output_index": index,
                "content_index": 0,
                "text": text,
                "logprobs": [],
            }),
        );
        self.emit(
            events,
            "response.content_part.done",
            json!({"item_id": id, "output_index": index, "content_index": 0, "part": part}),
        );
        let item = json!({
            "id": id,
            "type": "message",
            "content": [part],
            "role": "assistant",
            "status": self.item_status(),
        });
        self.emit(
            events,
            "response.output_item.done",
            json!({"output_index": index, "item": item}),
        );
        self.record_completed(index, item);
    }

    /// Tool calls sit after the reasoning item, if any, and after the message
    /// a model emitted before calling the tool, if any.
    fn tool_output_base(&self) -> u64 {
        let message_index = if self.reasoning_id.is_empty() {
            0
        } else {
            self.reasoning_output_index() + 1
        };
        if self.messages.contains_key(&message_index) {
            message_index + 1
        } else {
            message_index
        }
    }

    /// A custom tool is surfaced as a `custom_tool_call` item. `apply_patch`
    /// is custom by the Codex convention unless the request declared it as a
    /// function with a schema.
    fn is_custom_tool(&self, name: &str) -> bool {
        let lower = name.to_lowercase();
        ((lower == "apply_patch" || lower == "applypatch")
            && !self.context.tool_schema_names.contains(name))
            || self.context.custom_tool_names.contains(name)
    }

    fn tool_output_index(&mut self, index: u64) -> u64 {
        let local = self.local_indexes.resolve(&index.to_string());
        self.tool_output_base() + u64::try_from(local).unwrap_or(0)
    }

    fn emit_tool_call(&mut self, events: &mut Vec<ResponsesEvent>, call: &Map<String, Value>) {
        let index = index_of(call.get("index"));
        let output_index = self.tool_output_index(index);
        // A post-close text relocation must never land on a tool call index.
        self.allocated_tool_indexes.insert(output_index);
        let new_call_id = non_empty_string(call.get("id"));
        let function = record(call.get("function"));
        let new_name = non_empty_string(function.and_then(|function| function.get("name")));

        // The same index with another id is a new call: the current one
        // closes without entering the final output.
        let current_id = self
            .tool_calls
            .get(&index)
            .and_then(|slot| slot.call_id.as_deref());
        if matches!((current_id, new_call_id), (Some(current), Some(new)) if current != new) {
            self.close_tool_call(events, index, false);
            self.tool_calls.remove(&index);
        }

        let mut slot = self.tool_calls.remove(&index).unwrap_or_default();
        if let Some(name) = new_name {
            slot.name = Some(name.to_owned());
        }
        let tool_name = slot.name.clone().unwrap_or_default();
        let custom = self.is_custom_tool(&tool_name);
        if slot.call_id.is_none() {
            slot.call_id = new_call_id.map(str::to_owned);
        }

        if let Some(call_id) = slot.call_id.clone() {
            if !tool_name.is_empty() && !slot.added {
                // The `{namespace, name}` a namespace tool declared (#7936).
                let identity =
                    resolve_request_tool_identity(Some(&self.context.identities), &tool_name);
                let item = match &identity {
                    Some(identity) => build_tool_call_item(
                        &call_id,
                        &identity.name,
                        custom,
                        Some(identity.namespace.as_str()),
                    ),
                    None => build_tool_call_item(&call_id, &tool_name, custom, None),
                };
                self.emit(
                    events,
                    "response.output_item.added",
                    json!({"output_index": output_index, "item": item}),
                );
                slot.added = true;
                let buffered = slot.arguments.clone().unwrap_or_default();
                if !buffered.is_empty() && !custom {
                    self.emit(
                        events,
                        "response.function_call_arguments.delta",
                        json!({
                            "item_id": format!("fc_{call_id}"),
                            "output_index": output_index,
                            "delta": buffered,
                        }),
                    );
                }
            }
        }

        let existing = slot.arguments.take().unwrap_or_default();
        let fragment = non_empty_string(function.and_then(|function| function.get("arguments")));
        let next = match fragment {
            Some(fragment) => {
                let sanitized =
                    escape_json_string_values(&fix_double_escaped_tabs(fragment), &mut slot.escape);
                append_tool_call_argument_delta(
                    Some(&Value::String(existing.clone())),
                    Some(&Value::String(sanitized)),
                )
            }
            None => existing.clone(),
        };
        let delta = next.get(existing.len()..).unwrap_or("").to_owned();
        slot.arguments = Some(next);
        if let Some(call_id) = &slot.call_id {
            if !delta.is_empty() && !custom && slot.added {
                self.emit(
                    events,
                    "response.function_call_arguments.delta",
                    json!({
                        "item_id": format!("fc_{call_id}"),
                        "output_index": output_index,
                        "delta": delta,
                    }),
                );
            }
        }
        self.tool_calls.insert(index, slot);
    }

    fn close_tool_call(&mut self, events: &mut Vec<ResponsesEvent>, index: u64, keep: bool) {
        let Some(slot) = self.tool_calls.get(&index).filter(|slot| !slot.done) else {
            return;
        };
        let Some(call_id) = slot.call_id.clone() else {
            return;
        };
        let arguments = slot
            .arguments
            .clone()
            .filter(|arguments| !arguments.is_empty())
            .unwrap_or_else(|| "{}".to_owned());
        let tool_name = slot.name.clone().unwrap_or_default();
        let output_index = self.tool_output_index(index);
        let item_id = format!("fc_{call_id}");
        let status = self.item_status();

        let item = if self.is_custom_tool(&tool_name) {
            // The model wrote `{"input": "..."}` against the custom tool
            // schema; the client gets the raw input back (#1007).
            let input = serde_json::from_str::<Value>(&arguments)
                .ok()
                .and_then(|parsed| match parsed.get("input") {
                    Some(Value::String(input)) => Some(input.clone()),
                    _ => None,
                })
                .unwrap_or(arguments);
            self.emit(
                events,
                "response.custom_tool_call_input.delta",
                json!({"item_id": item_id, "output_index": output_index, "delta": input}),
            );
            self.emit(
                events,
                "response.custom_tool_call_input.done",
                json!({"item_id": item_id, "output_index": output_index, "input": input}),
            );
            let mut item = Map::new();
            item.insert("id".to_owned(), json!(item_id));
            item.insert("type".to_owned(), json!("custom_tool_call"));
            item.insert("input".to_owned(), json!(input));
            item.insert("call_id".to_owned(), json!(call_id));
            item.insert("name".to_owned(), json!(tool_name));
            item.insert("status".to_owned(), json!(status));
            let identity =
                resolve_request_tool_identity(Some(&self.context.identities), &tool_name);
            if let Some(identity) = identity {
                item.insert("namespace".to_owned(), json!(identity.namespace));
                item.insert("name".to_owned(), json!(identity.name));
            }
            Value::Object(item)
        } else {
            self.emit(
                events,
                "response.function_call_arguments.done",
                json!({"item_id": item_id, "output_index": output_index, "arguments": arguments}),
            );
            let mut item = Map::new();
            item.insert("id".to_owned(), json!(item_id));
            item.insert("type".to_owned(), json!("function_call"));
            item.insert("arguments".to_owned(), json!(arguments));
            item.insert("call_id".to_owned(), json!(call_id));
            item.insert("name".to_owned(), json!(tool_name));
            item.insert("status".to_owned(), json!(status));
            apply_function_call_identity(&mut item, Some(&self.context.identities), &tool_name);
            Value::Object(item)
        };
        self.emit(
            events,
            "response.output_item.done",
            json!({"output_index": output_index, "item": item}),
        );
        if keep {
            self.record_completed(output_index, item);
        }
        if let Some(slot) = self.tool_calls.get_mut(&index) {
            slot.done = true;
        }
    }

    fn close_open_items(&mut self, events: &mut Vec<ResponsesEvent>) {
        let messages: Vec<u64> = self.messages.keys().copied().collect();
        for index in messages {
            self.close_message(events, index);
        }
        self.close_reasoning(events);
        let calls: Vec<u64> = self.tool_calls.keys().copied().collect();
        for index in calls {
            self.close_tool_call(events, index, true);
        }
    }

    fn send_completed(&mut self, events: &mut Vec<ResponsesEvent>) {
        if self.completed_sent {
            return;
        }
        self.completed_sent = true;
        // The closed items, ordered by output index and then by emission.
        let mut items = std::mem::take(&mut self.completed);
        items.sort_by_key(|(output_index, sequence, _)| (*output_index, *sequence));
        let output = items.into_iter().map(|(_, _, item)| item).collect();
        let failed = self.upstream_error.is_some();
        let error = self
            .upstream_error
            .as_ref()
            .map_or(Value::Null, project_completed_stream_error);
        let status = if failed { "failed" } else { "completed" };
        let mut response = self.response_snapshot(status, error, output);
        if let Some(usage) = &self.usage {
            response.insert("usage".to_owned(), usage.clone());
        }
        let event = finalize_terminal_status(&mut response, self.finish_reason.as_deref(), failed);
        self.emit(events, event.event_type(), json!({"response": response}));
    }
}

/// The failure a chunk with no choices and a top-level `error` reports: its
/// numeric `code` when it is an HTTP error status, otherwise 502.
fn error_chunk_failure(error: &Value) -> StreamFailure {
    let status = error
        .get("code")
        .and_then(Value::as_f64)
        .filter(|code| (400.0..=599.0).contains(code))
        .map_or(502, |code| code as u16);
    let rate_limited = status == 429;
    let code = match error
        .get("metadata")
        .and_then(|metadata| metadata.get("error_type"))
    {
        Some(Value::String(error_type)) => error_type.clone(),
        _ if rate_limited => "rate_limit_exceeded".to_owned(),
        _ => "bad_gateway".to_owned(),
    };
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Upstream failure");
    StreamFailure {
        status,
        message: message.to_owned(),
        code: Some(code),
        error_type: Some(
            if rate_limited {
                "rate_limit_error"
            } else {
                "server_error"
            }
            .to_owned(),
        ),
    }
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

    fn failure(value: &Value) -> StreamFailure {
        StreamFailure {
            status: value["status"].as_u64().unwrap() as u16,
            message: value["message"].as_str().unwrap().to_owned(),
            code: value["code"].as_str().map(str::to_owned),
            error_type: value["type"].as_str().map(str::to_owned),
        }
    }

    /// Event sequences the legacy translator produced for the same chunks
    /// (`responses_client_translation_oracle.json`, generated with Node, the
    /// clock pinned): names, payloads, ids and sequence numbers.
    #[test]
    fn streams_match_the_legacy_translator() {
        let oracle = oracle();
        let cases = oracle["stream"].as_array().unwrap();
        assert!(cases.len() >= 90, "{}", cases.len());
        for case in cases {
            let name = &case["name"];
            let options = &case["options"];
            let context = ResponseContext {
                custom_tool_names: names(&options["custom_tools"]),
                tool_schema_names: names(&options["tool_schemas"]),
                identities: options["identities"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                expected_choices: options["expected_choices"].as_i64().unwrap(),
            };
            let mut stream = ResponsesClientStream::at(context, 1_700_000_000_000);
            let steps = case["steps"].as_array().unwrap();
            let expected = case["events"].as_array().unwrap();
            for (position, (step, expected)) in steps.iter().zip(expected).enumerate() {
                let events = match step.get("__upstream_error") {
                    Some(error) => {
                        stream.fail(failure(error));
                        Vec::new()
                    }
                    None => stream.push(step),
                };
                let actual: Vec<Value> = events
                    .into_iter()
                    .map(|event| json!([event.event, event.data]))
                    .collect();
                assert_eq!(&Value::Array(actual), expected, "{name} step {position}");
            }
            let error = &case["upstream_error"];
            match stream.upstream_error() {
                Some(actual) => assert_eq!(actual, &failure(error), "{name}"),
                None => assert!(error.is_null(), "{name}"),
            }
        }
    }

    #[test]
    fn reasoning_tag_routes_match_the_legacy_rule() {
        let oracle = oracle();
        let cases = oracle["tags"].as_array().unwrap();
        assert!(cases.len() >= 20, "{}", cases.len());
        for case in cases {
            assert_eq!(
                should_parse_textual_reasoning_tags(
                    case[0].as_str().unwrap(),
                    case[1].as_str().unwrap()
                ),
                case[2].as_bool().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn the_done_sentinel_and_the_end_of_stream_are_idempotent() {
        let mut stream = ResponsesClientStream::new(ResponseContext::default());
        let chunk = json!({"id": "c", "choices": [{"index": 0, "delta": {"content": "hi"}}]});
        assert_eq!(stream.push(&chunk).len(), 5);
        assert!(!stream.is_complete());
        let closing = stream.done();
        assert_eq!(closing.last().unwrap().event, "response.completed");
        assert!(stream.is_complete() && stream.upstream_error().is_none());
        assert!(stream.done().is_empty() && stream.finish().is_empty());
        assert!(stream.push(&chunk).is_empty());
    }
}
