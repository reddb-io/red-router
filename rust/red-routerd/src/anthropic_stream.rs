//! Incremental Anthropic SSE to OpenAI Chat Completions SSE conversion, ported
//! from the legacy `claudeToOpenAIResponse`
//! (`open-sse/translator/response/claude-to-openai.ts`): text deltas become
//! content, thinking deltas `reasoning_content`, tool uses tool-call deltas,
//! and events or blocks without a Chat Completions form are skipped.
//!
//! `anthropic_translation_oracle.json` pins the chunk sequences. Deliberate
//! differences from the legacy:
//!
//! - Usage is its own final chunk, sent when the client asked for it with
//!   `stream_options.include_usage` (the usage wrapper settles on it); the
//!   legacy attaches it to the finish chunk. Its `prompt_tokens` includes the
//!   cache creation (see `translation::Usage::chat`).
//! - A tool call that received no argument fragment gets `{}` when its block
//!   closes, so the arguments are always JSON.
//! - A stream that ends before any finish reason is an error, not a completed
//!   answer.
use crate::translation::chat_output::{sanitize_delta, Options, ThinkParser};
use crate::translation::{tokens, ToolNames, Usage};
use axum::body::Bytes;
use futures_util::{stream, Stream, StreamExt};
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, VecDeque},
    io,
    pin::Pin,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_BUFFER: usize = 1024 * 1024;
const MAX_TOOL_CALLS: usize = 128;
type Source = Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>;

struct ToolCall {
    index: usize,
    has_arguments: bool,
    closed: bool,
}

struct State {
    source: Source,
    buffer: Vec<u8>,
    data: String,
    pending: VecDeque<Bytes>,
    /// Tool calls by the index of their content block.
    tools: HashMap<String, ToolCall>,
    tool_names: ToolNames,
    chat: Option<Options>,
    provider: String,
    think_parser: Option<ThinkParser>,
    thinking_block: Option<String>,
    pending_marker: bool,
    argument_bytes: usize,
    message_id: Option<String>,
    model: Option<String>,
    created: u64,
    usage: Option<Usage>,
    include_usage: bool,
    finish_reason: Option<String>,
    finish_reason_sent: bool,
    done: bool,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or unsupported upstream stream",
    )
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis())
}

/// A JSON number, as the legacy `typeof value === "number"` reads it.
fn number(value: Option<&Value>) -> Option<u64> {
    value
        .filter(|value| value.is_number())
        .map(|value| tokens(Some(value)))
}

/// Legacy `convertStopReason`.
fn convert_stop_reason(reason: &str) -> &'static str {
    match reason {
        "max_tokens" => "length",
        "tool_use" => "tool_calls",
        "refusal" => "content_filter",
        _ => "stop",
    }
}

impl State {
    fn new(source: Source, include_usage: bool, tool_names: ToolNames) -> Self {
        Self {
            source,
            buffer: Vec::new(),
            data: String::new(),
            pending: VecDeque::new(),
            tools: HashMap::new(),
            tool_names,
            chat: None,
            provider: String::new(),
            think_parser: None,
            thinking_block: None,
            pending_marker: false,
            argument_bytes: 0,
            message_id: None,
            model: None,
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_secs()),
            usage: None,
            include_usage,
            finish_reason: None,
            finish_reason_sent: false,
            done: false,
        }
    }

    fn frame(&mut self, mut value: Map<String, Value>) {
        if let Some(model) = &self.model {
            value.insert("model".to_owned(), json!(model));
        }
        let value = Value::Object(value);
        self.pending
            .push_back(Bytes::from(format!("data: {value}\n\n")));
    }

    fn envelope(&mut self) -> Map<String, Value> {
        let id = self
            .message_id
            .get_or_insert_with(|| format!("msg_{}", now_ms()));
        let mut value = Map::new();
        value.insert("id".to_owned(), json!(format!("chatcmpl-{id}")));
        value.insert("object".to_owned(), json!("chat.completion.chunk"));
        value.insert("created".to_owned(), json!(self.created));
        value
    }

    fn chunk(&mut self, mut delta: Value, finish: Option<&str>) {
        if self.chat.is_some() && !sanitize_delta(&mut delta) {
            return;
        }
        let mut value = self.envelope();
        value.insert(
            "choices".to_owned(),
            json!([{"index":0,"delta":delta,"finish_reason":finish}]),
        );
        self.frame(value);
    }

    fn text_parts(&mut self, (reasoning, content): (String, String)) {
        if !reasoning.is_empty() {
            self.chunk(json!({"reasoning_content":reasoning}), None);
        }
        if !content.is_empty() {
            self.chunk(json!({"content":content}), None);
        }
    }

    fn flush_text(&mut self) {
        if let Some(parser) = &mut self.think_parser {
            let parts = parser.flush();
            self.text_parts(parts);
        }
    }

    fn emit_marker(&mut self) {
        if std::mem::take(&mut self.pending_marker) {
            self.chunk(json!({"content":"</think>"}), None);
        }
    }

    fn finish(&mut self, reason: &str) {
        self.chunk(json!({}), Some(reason));
        self.finish_reason_sent = true;
    }

    /// The end of the answer: the usage chunk a client asked for, then `[DONE]`.
    fn complete(&mut self) {
        if let Some(usage) = self.usage.filter(|_| self.include_usage) {
            let mut value = self.envelope();
            value.insert("choices".to_owned(), json!([]));
            value.insert("usage".to_owned(), usage.chat());
            self.frame(value);
        }
        self.pending
            .push_back(Bytes::from_static(b"data: [DONE]\n\n"));
        self.done = true;
    }

    fn message_start(&mut self, event: &Value) {
        let message = event.get("message");
        let field = |key: &str| {
            message
                .and_then(|message| message.get(key))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        self.message_id = Some(field("id").unwrap_or_else(|| format!("msg_{}", now_ms())));
        self.model = field("model");
        if self.chat.is_some() {
            self.think_parser =
                ThinkParser::for_route(&self.provider, self.model.as_deref().unwrap_or(""));
        }
        if let Some(usage) = message
            .and_then(|message| message.get("usage"))
            .filter(|usage| usage.is_object())
        {
            let first = |names: [&str; 2]| {
                names
                    .into_iter()
                    .find_map(|name| number(usage.get(name)))
                    .unwrap_or(0)
            };
            let input = first(["input_tokens", "prompt_tokens"]);
            let output = first(["output_tokens", "completion_tokens"]);
            let cache_read = number(usage.get("cache_read_input_tokens")).unwrap_or(0);
            let cache_creation = number(usage.get("cache_creation_input_tokens")).unwrap_or(0);
            if input > 0 || output > 0 || cache_read > 0 || cache_creation > 0 {
                self.usage = Some(Usage {
                    prompt: input.saturating_add(cache_read),
                    completion: output,
                    cache_read,
                    cache_creation,
                    reasoning: None,
                });
            }
        }
        self.chunk(json!({"role":"assistant"}), None);
    }

    /// Legacy `message_delta` usage: the output count replaces the one of
    /// `message_start`, the input and cache counts only when the event has them.
    fn message_usage(&mut self, usage: &Value) {
        let previous = self.usage.unwrap_or_default();
        let input = number(usage.get("input_tokens")).unwrap_or(0);
        let cache_read = number(usage.get("cache_read_input_tokens")).unwrap_or(0);
        let cache_creation = number(usage.get("cache_creation_input_tokens")).unwrap_or(0);
        let prompt = if input > 0 || cache_read > 0 || cache_creation > 0 {
            input.saturating_add(cache_read)
        } else {
            previous.prompt
        };
        let or_previous =
            |current: u64, previous: u64| if current > 0 { current } else { previous };
        self.usage = Some(Usage {
            prompt,
            completion: number(usage.get("output_tokens")).unwrap_or(0),
            cache_read: or_previous(cache_read, previous.cache_read),
            cache_creation: or_previous(cache_creation, previous.cache_creation),
            reasoning: number(
                usage
                    .get("output_tokens_details")
                    .and_then(|details| details.get("thinking_tokens")),
            ),
        });
    }

    fn event(&mut self, event: &Value) -> io::Result<()> {
        if self.done {
            return Ok(());
        }
        let block_key = || event.get("index").map(Value::to_string).unwrap_or_default();
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => self.message_start(event),
            Some("content_block_start") => {
                let block = event.get("content_block");
                match block
                    .and_then(|block| block.get("type"))
                    .and_then(Value::as_str)
                {
                    Some("thinking") => {
                        if self.chat.is_some_and(|chat| chat.marker) {
                            self.thinking_block = Some(block_key());
                        }
                        self.chunk(json!({"reasoning_content":""}), None);
                    }
                    Some("tool_use") => {
                        if self.tools.len() >= MAX_TOOL_CALLS {
                            return Err(invalid());
                        }
                        let index = self.tools.len();
                        let mut function = Map::new();
                        if let Some(name) = block.and_then(|block| block.get("name")) {
                            // Legacy SSE only restores exact aliases, unlike whole answers.
                            let original = name
                                .as_str()
                                .and_then(|name| self.tool_names.stream_name(name));
                            function.insert(
                                "name".to_owned(),
                                original.map_or_else(|| name.clone(), |name| json!(name)),
                            );
                        }
                        function.insert("arguments".to_owned(), json!(""));
                        let mut call = Map::new();
                        call.insert("index".to_owned(), json!(index));
                        if let Some(id) = block.and_then(|block| block.get("id")) {
                            call.insert("id".to_owned(), id.clone());
                        }
                        call.insert("type".to_owned(), json!("function"));
                        call.insert("function".to_owned(), Value::Object(function));
                        self.tools.insert(
                            block_key(),
                            ToolCall {
                                index,
                                has_arguments: false,
                                closed: false,
                            },
                        );
                        self.chunk(json!({"tool_calls":[call]}), None);
                    }
                    _ => {}
                }
            }
            Some("content_block_delta") => {
                let delta = event.get("delta");
                let text = |key: &str| {
                    delta
                        .and_then(|delta| delta.get(key))
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                };
                match delta
                    .and_then(|delta| delta.get("type"))
                    .and_then(Value::as_str)
                {
                    Some("text_delta") => {
                        if let Some(text) = text("text") {
                            self.emit_marker();
                            if let Some(parser) = &mut self.think_parser {
                                let parts = parser.push(text);
                                self.text_parts(parts);
                            } else {
                                self.chunk(json!({"content":text}), None);
                            }
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(thinking) = text("thinking") {
                            self.chunk(json!({"reasoning_content":thinking}), None);
                        }
                    }
                    Some("input_json_delta") => {
                        let fragment = text("partial_json");
                        let tool = self.tools.get_mut(&block_key()).filter(|tool| !tool.closed);
                        if let (Some(fragment), Some(tool)) = (fragment, tool) {
                            tool.has_arguments = true;
                            let index = tool.index;
                            self.argument_bytes = self
                                .argument_bytes
                                .checked_add(fragment.len())
                                .filter(|bytes| *bytes <= MAX_BUFFER)
                                .ok_or_else(invalid)?;
                            self.chunk(
                                json!({"tool_calls":[{"index":index,"function":{"arguments":fragment}}]}),
                                None,
                            );
                        }
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                self.flush_text();
                // #5123: never inject a text delta before a tool-only answer.
                if self
                    .thinking_block
                    .as_ref()
                    .is_some_and(|key| *key == block_key())
                {
                    self.thinking_block = None;
                    self.pending_marker = true;
                }
                let empty = self
                    .tools
                    .get_mut(&block_key())
                    .filter(|tool| !tool.closed)
                    .map(|tool| {
                        tool.closed = true;
                        (tool.index, !tool.has_arguments)
                    });
                if let Some((index, true)) = empty {
                    // Not in the legacy: arguments that never came are `{}`.
                    self.chunk(
                        json!({"tool_calls":[{"index":index,"function":{"arguments":"{}"}}]}),
                        None,
                    );
                }
            }
            Some("message_delta") => {
                if let Some(usage) = event.get("usage").filter(|usage| usage.is_object()) {
                    self.message_usage(usage);
                }
                let delta = event.get("delta");
                let reason = delta
                    .and_then(|delta| delta.get("stop_reason"))
                    .and_then(Value::as_str)
                    .filter(|reason| !reason.is_empty());
                if let Some(reason) = reason {
                    self.flush_text();
                    if self.tools.is_empty() {
                        self.emit_marker();
                    }
                    if reason == "refusal" {
                        // The explanation of a refusal is the answer's content.
                        let explanation = delta
                            .and_then(|delta| delta.pointer("/stop_details/explanation"))
                            .and_then(Value::as_str)
                            .filter(|text| !text.trim().is_empty());
                        if let Some(explanation) = explanation {
                            self.chunk(json!({"content":explanation}), None);
                        }
                    }
                    let finish = convert_stop_reason(reason);
                    self.finish_reason = Some(finish.to_owned());
                    self.finish(finish);
                }
            }
            Some("message_stop") => {
                if !self.finish_reason_sent {
                    self.flush_text();
                    let reason = match self.finish_reason.take() {
                        Some(reason) => reason,
                        None if self.tools.is_empty() => "stop".to_owned(),
                        None => "tool_calls".to_owned(),
                    };
                    self.finish(&reason);
                }
                self.complete();
            }
            Some("error") => {
                // Legacy `formatTranslatedStreamError`: the public `{error}`
                // chunk and `[DONE]`, and the stream ends.
                if crate::stream_error_format::project_stream_failure_event(event).is_some() {
                    let text = crate::stream_error_format::format_translated_stream_error(
                        event,
                        Some("openai"),
                        now_ms(),
                    );
                    self.pending.push_back(Bytes::from(text));
                    self.done = true;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(crate) fn translate(
    response: reqwest::Response,
    include_usage: bool,
    tool_names: ToolNames,
    chat: Option<Options>,
    provider: String,
) -> impl Stream<Item = io::Result<Bytes>> {
    let mut state = State::new(response.bytes_stream().boxed(), include_usage, tool_names);
    state.chat = chat;
    state.provider = provider;
    stream::try_unfold(state, |mut state| async move {
        loop {
            if let Some(bytes) = state.pending.pop_front() {
                return Ok(Some((bytes, state)));
            }
            if state.done {
                return Ok(None);
            }
            if let Some(end) = state.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = state.buffer.drain(..=end).collect();
                let line = &line[..line.len() - 1];
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                let line = std::str::from_utf8(line).map_err(|_| invalid())?;
                if line.is_empty() {
                    if !state.data.is_empty() {
                        // A frame that is not JSON (a stray `[DONE]`) is skipped.
                        let event = serde_json::from_str::<Value>(&state.data).ok();
                        state.data.clear();
                        if let Some(event) = event {
                            state.event(&event)?;
                        }
                    }
                } else if let Some(data) = line.strip_prefix("data:") {
                    let data = data.strip_prefix(' ').unwrap_or(data);
                    if !state.data.is_empty() {
                        state.data.push('\n');
                    }
                    state.data.push_str(data);
                    if state.data.len() > MAX_BUFFER {
                        return Err(invalid());
                    }
                }
                continue;
            }
            match state.source.next().await {
                Some(Ok(bytes)) => {
                    if state.buffer.len().saturating_add(bytes.len()) > MAX_BUFFER {
                        return Err(invalid());
                    }
                    state.buffer.extend_from_slice(&bytes);
                }
                Some(Err(_)) => return Err(io::Error::other("upstream stream failed")),
                // An upstream that closes after the finish reason without
                // `message_stop` still completed its answer.
                None if state.finish_reason_sent => state.complete(),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "upstream stream ended before message_stop",
                    ))
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(include_usage: bool) -> State {
        State::new(stream::empty().boxed(), include_usage, ToolNames::default())
    }

    fn frames(state: &mut State) -> Vec<Value> {
        state
            .pending
            .drain(..)
            .filter(|bytes| bytes[..] != b"data: [DONE]\n\n"[..])
            .map(|bytes| {
                let text = std::str::from_utf8(&bytes).unwrap();
                let data = text.strip_prefix("data: ").unwrap().trim_end();
                let mut chunk: Value = serde_json::from_str(data).unwrap();
                chunk.as_object_mut().unwrap().remove("created");
                chunk
            })
            .collect()
    }

    /// The `{}` arguments a tool call without fragments gets, which the
    /// legacy does not send.
    fn is_arguments_fill_in(chunk: &Value) -> bool {
        chunk.pointer("/choices/0/delta/tool_calls/0")
            == Some(
                &json!({"index":chunk.pointer("/choices/0/delta/tool_calls/0/index"),"function":{"arguments":"{}"}}),
            )
    }

    #[test]
    fn streams_follow_the_legacy_translator() {
        let oracle: Value =
            serde_json::from_str(include_str!("anthropic_translation_oracle.json")).unwrap();
        let cases = oracle["streams"].as_array().unwrap();
        assert!(cases.len() > 25);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut state = state(true);
            if let Some(chat) = case.get("chat") {
                state.chat = Some(crate::translation::chat_output::oracle_options(chat));
                state.provider = chat["provider"].as_str().unwrap().to_owned();
            }
            for event in case["events"].as_array().unwrap() {
                state.event(event).unwrap();
            }
            assert!(state.done, "{name}");
            assert_eq!(
                state.pending.back().map(|bytes| &bytes[..]),
                Some(&b"data: [DONE]\n\n"[..]),
                "{name}"
            );
            let mut chunks = frames(&mut state);
            let usage = chunks
                .iter()
                .position(|chunk| chunk["choices"] == json!([]))
                .map(|index| chunks.remove(index)["usage"].take());
            chunks.retain(|chunk| !is_arguments_fill_in(chunk));
            // The legacy carries the usage on the finish chunk.
            let mut expected = case["chunks"].as_array().unwrap().clone();
            let expected_usage = expected
                .iter_mut()
                .find_map(|chunk| chunk.as_object_mut()?.remove("usage"))
                .map(|usage| crate::translation::native_usage(&usage));
            assert_eq!(chunks, expected, "{name}");
            assert_eq!(usage, expected_usage, "{name}");
        }
    }

    #[test]
    fn usage_is_a_final_chunk_only_when_the_client_asked_for_it() {
        let events = [
            json!({"type":"message_start","message":{"id":"msg","model":"model","usage":{"input_tokens":5,"cache_creation_input_tokens":2,"cache_read_input_tokens":3}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tool","name":"f","input":{}}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":3}}),
            json!({"type":"message_stop"}),
        ];
        let run = |include_usage: bool| {
            let mut state = state(include_usage);
            for event in &events {
                state.event(event).unwrap();
            }
            assert!(state.done);
            frames(&mut state)
        };
        let with_usage = run(true);
        assert_eq!(
            with_usage.last().unwrap(),
            &json!({
                "id":"chatcmpl-msg","object":"chat.completion.chunk","model":"model","choices":[],
                "usage":{
                    "prompt_tokens":10,"completion_tokens":3,"total_tokens":13,
                    "prompt_tokens_details":{"cached_tokens":3,"cache_creation_tokens":2},
                },
            })
        );
        // The tool call without argument fragments got its `{}`.
        assert!(with_usage.iter().any(is_arguments_fill_in));
        let without_usage = run(false);
        assert_eq!(without_usage.len(), with_usage.len() - 1);
        assert!(without_usage
            .iter()
            .all(|chunk| chunk.get("usage").is_none()));
    }

    #[test]
    fn an_upstream_error_event_ends_the_stream_with_the_public_error() {
        let mut state = state(false);
        state
            .event(&json!({"type":"message_start","message":{"id":"msg","model":"model","usage":{"input_tokens":1}}}))
            .unwrap();
        state
            .event(
                &json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
            )
            .unwrap();
        assert!(state.done);
        let text: String = state
            .pending
            .iter()
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .collect();
        assert!(text.contains("\"error\""), "{text}");
        assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
        // Nothing follows the end of the stream.
        let before = state.pending.len();
        state.event(&json!({"type":"message_stop"})).unwrap();
        assert_eq!(state.pending.len(), before);
    }

    #[test]
    fn truncated_tool_arguments_are_forwarded_with_the_finish_reason() {
        let mut state = state(false);
        for event in [
            json!({"type":"message_start","message":{"id":"msg","model":"model","usage":{"input_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tool","name":"f","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"x\":"}}),
            json!({"type":"content_block_stop","index":0}),
        ] {
            state.event(&event).unwrap();
        }
        // No finish reason yet: the answer is not complete.
        assert!(!state.done && !state.finish_reason_sent);
        state
            .event(&json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":2}}))
            .unwrap();
        assert!(state.finish_reason_sent);
        let chunks = frames(&mut state);
        assert_eq!(
            chunks.last().unwrap()["choices"][0]["finish_reason"],
            "length"
        );
        assert!(!chunks.iter().any(is_arguments_fill_in));
    }
}
