//! Kiro's AWS EventStream answer as an OpenAI chat-completions event stream
//! (legacy `KiroExecutor.transformEventStreamToSSE` with
//! `flushBufferedToolArgs`, `buildKiroFinishChunk` and `ensureKiroUsage` from
//! `open-sse/executors/kiro.ts`, the inline `<thinking>` splitter of
//! `kiroThinking.ts` and the `tool_call` wrapper checks of
//! `kiroToolCallValidation.ts`).
//!
//! The first decoded frame emits a role-only chunk; `assistantResponseEvent`
//! and `codeEvent` become content, `reasoningContentEvent` (or a
//! `reasoningText` member) and inline thinking become `reasoning_content`,
//! `toolUseEvent` becomes tool calls (string inputs streamed, object inputs
//! buffered and sent once complete, `tool_call` wrappers validated before they
//! are sent), and the end of the stream sends a finish chunk with the usage
//! Kiro reported, or estimated from its context percentage, then `[DONE]`. An
//! invalid tool call ends the stream with an error event.

use crate::kiro_eventstream::{json_string, parse_event_frame, ByteQueue, JsJson};

const WRAPPER: &str = "tool_call";
const MAX_ITERATIONS: usize = 1000;
const DEFAULT_MAX_INPUT_TOKENS: f64 = 200_000.0;

/// Legacy `resolveKiroMaxInputTokens`: the registry context window of a Kiro
/// model, else the provider default.
fn max_input_tokens(model: &str) -> f64 {
    match model {
        "claude-sonnet-5" => 1_000_000.0,
        "claude-sonnet-4.5" | "claude-haiku-4.5" => 200_000.0,
        "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna" => 272_000.0,
        _ => DEFAULT_MAX_INPUT_TOKENS,
    }
}

/// The usage object in its legacy member order.
#[derive(Default)]
struct Usage(Vec<(&'static str, f64)>);

impl Usage {
    fn set(&mut self, key: &'static str, value: f64) {
        match self.0.iter_mut().find(|(name, _)| *name == key) {
            Some(member) => member.1 = value,
            None => self.0.push((key, value)),
        }
    }

    fn has(&self, key: &str) -> bool {
        self.0.iter().any(|(name, _)| *name == key)
    }

    fn json(&self) -> String {
        let members: Vec<String> = self
            .0
            .iter()
            .map(|(name, value)| format!("\"{name}\":{}", number(*value)))
            .collect();
        format!("{{{}}}", members.join(","))
    }
}

fn number(value: f64) -> String {
    if value.is_finite() {
        crate::response_cache::js_number(value)
    } else {
        "null".to_owned()
    }
}

#[derive(PartialEq)]
enum InputKind {
    Text,
    Object,
}

struct PendingWrapper {
    id: String,
    name: String,
    kind: Option<InputKind>,
    text: String,
    object: Option<JsJson>,
}

/// The legacy `<thinking>` splitter state.
#[derive(Default)]
struct Thinking {
    in_thinking: bool,
    pending_tag: String,
}

enum Piece {
    Content(String),
    Reasoning(String),
}

impl Thinking {
    /// Legacy `splitInlineThinking`.
    fn split(&mut self, raw: &str) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut text = format!("{}{raw}", std::mem::take(&mut self.pending_tag));
        let route = |in_thinking: bool, value: &str| {
            if in_thinking {
                Piece::Reasoning(value.to_owned())
            } else {
                Piece::Content(value.to_owned())
            }
        };
        while !text.is_empty() {
            let target = if self.in_thinking {
                "</thinking>"
            } else {
                "<thinking>"
            };
            let Some(index) = text.find(target) else {
                // Hold back a tail that may begin the tag (at most 11 units).
                let mut hold_from = text.len();
                let window = text.len().saturating_sub(11);
                for (position, _) in text.char_indices() {
                    if position < window {
                        continue;
                    }
                    if target.starts_with(&text[position..]) {
                        hold_from = position;
                        break;
                    }
                }
                if hold_from > 0 {
                    pieces.push(route(self.in_thinking, &text[..hold_from]));
                }
                self.pending_tag = text[hold_from..].to_owned();
                return pieces;
            };
            if index > 0 {
                pieces.push(route(self.in_thinking, &text[..index]));
            }
            self.in_thinking = !self.in_thinking;
            text = text[index + target.len()..].to_owned();
        }
        pieces
    }

    /// Legacy `flushPendingThinking`.
    fn flush(&mut self) -> Option<Piece> {
        if self.pending_tag.is_empty() {
            return None;
        }
        let leftover = std::mem::take(&mut self.pending_tag);
        Some(if self.in_thinking {
            Piece::Reasoning(leftover)
        } else {
            Piece::Content(leftover)
        })
    }
}

/// The translation state of one Kiro answer.
pub(crate) struct KiroStream {
    queue: ByteQueue,
    response_id: String,
    created: i64,
    model: String,
    thinking: Option<Thinking>,
    chunk_index: usize,
    start_emitted: bool,
    finish_emitted: bool,
    has_tool_calls: bool,
    invalid_tool_call: bool,
    tool_call_index: usize,
    seen_tool_ids: Vec<(String, usize)>,
    tool_args_emitted: Vec<(String, String)>,
    tool_args_buffered: Vec<(String, usize, String)>,
    generated_tool_ids: u64,
    pending_wrappers: Vec<PendingWrapper>,
    total_content_length: usize,
    context_usage_percentage: f64,
    usage: Option<Usage>,
    reasoning_chunks: usize,
    terminated: bool,
    /// Truncated request tool names with their originals.
    tool_names: Vec<(String, String)>,
}

impl KiroStream {
    /// `thinking_expected` when the request enabled inline thinking (its
    /// current message carries `<thinking_mode>enabled</thinking_mode>`).
    pub(crate) fn new(
        response_id: String,
        created: i64,
        model: &str,
        thinking_expected: bool,
    ) -> Self {
        KiroStream {
            queue: ByteQueue::default(),
            response_id,
            created,
            model: model.to_owned(),
            thinking: thinking_expected.then(Thinking::default),
            chunk_index: 0,
            start_emitted: false,
            finish_emitted: false,
            has_tool_calls: false,
            invalid_tool_call: false,
            tool_call_index: 0,
            seen_tool_ids: Vec::new(),
            tool_args_emitted: Vec::new(),
            tool_args_buffered: Vec::new(),
            generated_tool_ids: 0,
            pending_wrappers: Vec::new(),
            total_content_length: 0,
            context_usage_percentage: 0.0,
            usage: None,
            reasoning_chunks: 0,
            terminated: false,
            tool_names: Vec::new(),
        }
    }

    /// The request's hash-truncated tool names with their originals: the
    /// answer's tool calls are named back (legacy `restoreOpenAIToolNames`
    /// with the Kiro name map, exact then case-insensitive).
    pub(crate) fn with_tool_names(mut self, tool_names: Vec<(String, String)>) -> Self {
        self.tool_names = tool_names;
        self
    }

    fn restored_name(&self, name: &str) -> String {
        let exact = self
            .tool_names
            .iter()
            .find(|(truncated, _)| truncated == name);
        let lower = name.to_lowercase();
        exact
            .or_else(|| {
                self.tool_names
                    .iter()
                    .find(|(truncated, _)| truncated.to_lowercase() == lower)
            })
            .map_or_else(|| name.to_owned(), |(_, original)| original.clone())
    }

    /// True once an invalid tool call ended the stream.
    pub(crate) fn terminated(&self) -> bool {
        self.terminated
    }

    fn chunk(&self, delta: &str, finish_reason: &str) -> String {
        format!(
            "data: {{\"id\":{},\"object\":\"chat.completion.chunk\",\"created\":{},\"model\":{},\"choices\":[{{\"index\":0,\"delta\":{delta},\"finish_reason\":{finish_reason}}}]}}\n\n",
            json_string(&self.response_id),
            self.created,
            json_string(&self.model),
        )
    }

    fn emit(&mut self, out: &mut String, delta: &str) {
        self.chunk_index += 1;
        out.push_str(&self.chunk(delta, "null"));
    }

    fn emit_content(&mut self, out: &mut String, text: &str) {
        let delta = if self.chunk_index == 0 {
            format!(
                "{{\"role\":\"assistant\",\"content\":{}}}",
                json_string(text)
            )
        } else {
            format!("{{\"content\":{}}}", json_string(text))
        };
        self.emit(out, &delta);
    }

    fn emit_reasoning(&mut self, out: &mut String, text: &str) {
        let delta = if self.reasoning_chunks == 0 && self.chunk_index == 0 {
            format!(
                "{{\"role\":\"assistant\",\"reasoning_content\":{}}}",
                json_string(text)
            )
        } else {
            format!("{{\"reasoning_content\":{}}}", json_string(text))
        };
        self.reasoning_chunks += 1;
        self.emit(out, &delta);
    }

    fn emit_tool_start(&mut self, out: &mut String, id: &str, name: &str, index: usize) {
        let name = self.restored_name(name);
        let role = if self.chunk_index == 0 {
            "\"role\":\"assistant\","
        } else {
            ""
        };
        let delta = format!(
            "{{{role}\"tool_calls\":[{{\"index\":{index},\"id\":{},\"type\":\"function\",\"function\":{{\"name\":{},\"arguments\":\"\"}}}}]}}",
            json_string(id),
            json_string(&name)
        );
        self.emit(out, &delta);
    }

    fn tool_args_delta(index: usize, arguments: &str) -> String {
        format!(
            "{{\"tool_calls\":[{{\"index\":{index},\"function\":{{\"arguments\":{}}}}}]}}",
            json_string(arguments)
        )
    }

    fn fail(&mut self, out: &mut String, message: &str) {
        self.invalid_tool_call = true;
        self.finish_emitted = true;
        self.terminated = true;
        out.push_str(&format!(
            "data: {{\"error\":{{\"message\":{},\"type\":\"invalid_request_error\",\"code\":\"invalid_kiro_tool_call\"}}}}\n\n",
            json_string(message)
        ));
        out.push_str("data: [DONE]\n\n");
    }

    fn seen(&self, id: &str) -> Option<usize> {
        self.seen_tool_ids
            .iter()
            .find(|(seen, _)| seen == id)
            .map(|(_, index)| *index)
    }

    /// Legacy `flushBufferedToolArgs` (no chunk counted).
    fn flush_buffered_tool_args(&mut self, out: &mut String) {
        for (id, index, canonical) in std::mem::take(&mut self.tool_args_buffered) {
            let already = self
                .tool_args_emitted
                .iter()
                .find(|(emitted, _)| *emitted == id)
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            if !canonical.is_empty() && canonical != already {
                out.push_str(&self.chunk(&Self::tool_args_delta(index, &canonical), "null"));
                match self
                    .tool_args_emitted
                    .iter_mut()
                    .find(|(emitted, _)| *emitted == id)
                {
                    Some(entry) => entry.1 = canonical,
                    None => self.tool_args_emitted.push((id, canonical)),
                }
            }
        }
    }

    /// Legacy `flushPendingWrapperToolCalls`: false when one was invalid.
    fn flush_pending_wrappers(&mut self, out: &mut String) -> bool {
        for wrapper in std::mem::take(&mut self.pending_wrappers) {
            let input = match wrapper.kind {
                Some(InputKind::Text) => Some(JsJson::String(wrapper.text.clone())),
                Some(InputKind::Object) => wrapper.object.clone(),
                None => None,
            };
            if let Err(message) = validate_wrapper_input(input.as_ref()) {
                self.fail(out, &message);
                return false;
            }
            let index = self.tool_call_index;
            self.tool_call_index += 1;
            self.seen_tool_ids.push((wrapper.id.clone(), index));
            self.emit_tool_start(out, &wrapper.id, &wrapper.name, index);
            let arguments = match &input {
                Some(JsJson::String(text)) => text.clone(),
                Some(value) => value.stringify(),
                None => "{}".to_owned(),
            };
            if !arguments.is_empty() {
                self.emit(out, &Self::tool_args_delta(index, &arguments));
            }
        }
        true
    }

    /// Decodes a received chunk; the SSE text to send.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> String {
        let mut out = String::new();
        if self.terminated {
            return out;
        }
        self.queue.push(chunk);
        let mut iterations = 0;
        while self.queue.queued() >= 16 && iterations < MAX_ITERATIONS {
            iterations += 1;
            let Some(total) = self.queue.peek_u32_be(0).map(|value| value as usize) else {
                break;
            };
            if total < 16 || total > self.queue.queued() {
                break;
            }
            let Some(data) = self.queue.read(total) else {
                break;
            };
            let Some(frame) = parse_event_frame(&data) else {
                continue;
            };
            if !self.start_emitted {
                self.start_emitted = true;
                self.emit(&mut out, "{\"role\":\"assistant\"}");
            }
            let event_type = frame.header(":event-type").unwrap_or("").to_owned();
            if self.handle(&mut out, &event_type, frame.payload.as_ref()) {
                return out;
            }
        }
        out
    }

    /// One frame; true when it ended the stream.
    fn handle(&mut self, out: &mut String, event_type: &str, payload: Option<&JsJson>) -> bool {
        let reasoning_text = payload.and_then(|payload| payload.get("reasoningText"));
        if event_type == "reasoningContentEvent" || reasoning_text.is_some() {
            let text = match reasoning_text {
                Some(value @ JsJson::Object(_)) => value
                    .get("text")
                    .and_then(JsJson::as_str)
                    .or_else(|| value.get("Text").and_then(JsJson::as_str))
                    .unwrap_or("")
                    .to_owned(),
                Some(JsJson::String(text)) => text.clone(),
                _ => payload
                    .and_then(|payload| payload.get("text"))
                    .and_then(JsJson::as_str)
                    .unwrap_or("")
                    .to_owned(),
            };
            if !text.is_empty() {
                self.emit_reasoning(out, &text);
            }
            return false;
        }
        if event_type == "assistantResponseEvent" {
            let content = payload
                .and_then(|payload| payload.get("content"))
                .and_then(JsJson::as_str)
                .unwrap_or("")
                .to_owned();
            if content.is_empty() {
                return false;
            }
            self.total_content_length += content.encode_utf16().count();
            let pieces = self
                .thinking
                .as_mut()
                .map(|thinking| thinking.split(&content));
            match pieces {
                Some(pieces) => {
                    for piece in pieces {
                        match piece {
                            Piece::Content(text) => self.emit_content(out, &text),
                            Piece::Reasoning(text) => self.emit_reasoning(out, &text),
                        }
                    }
                }
                None => self.emit_content(out, &content),
            }
        }
        if event_type == "codeEvent" {
            if let Some(content) = payload
                .and_then(|payload| payload.get("content"))
                .filter(|content| content.truthy())
            {
                let delta = format!("{{\"content\":{}}}", content.stringify());
                self.emit(out, &delta);
            }
        }
        if event_type == "toolUseEvent" {
            if let Some(payload) = payload.filter(|payload| payload.truthy()) {
                self.has_tool_calls = true;
                let uses: Vec<&JsJson> = match payload {
                    JsJson::Array(items) => items.iter().collect(),
                    other => vec![other],
                };
                for tool_use in uses {
                    if self.tool_use(out, tool_use) {
                        return true;
                    }
                }
            }
        }
        if event_type == "messageStopEvent" {
            if !self.flush_pending_wrappers(out) {
                return true;
            }
            self.flush_buffered_tool_args(out);
        }
        if event_type == "contextUsageEvent" {
            let percentage = payload
                .and_then(|payload| payload.get("contextUsagePercentage"))
                .and_then(JsJson::as_f64)
                .unwrap_or(0.0);
            if percentage <= 0.0 {
                return false;
            }
            self.context_usage_percentage = percentage;
        }
        if event_type == "metricsEvent" || event_type == "metadataEvent" {
            self.read_usage(payload);
        }
        false
    }

    fn tool_use(&mut self, out: &mut String, tool_use: &JsJson) -> bool {
        if matches!(tool_use, JsJson::Null) {
            self.fail(out, "Cannot read properties of null (reading 'name')");
            return true;
        }
        let name = tool_use
            .get("name")
            .and_then(JsJson::as_str)
            .map(js_trim)
            .unwrap_or("")
            .to_owned();
        if name.is_empty() {
            self.fail(out, "Invalid Kiro toolUseEvent: missing tool name");
            return true;
        }
        let id = match tool_use
            .get("toolUseId")
            .and_then(JsJson::as_str)
            .filter(|id| !id.is_empty())
        {
            Some(id) => id.to_owned(),
            None => {
                self.generated_tool_ids += 1;
                format!("call_{}_{}", self.created, self.generated_tool_ids)
            }
        };
        let input = tool_use.get("input");
        if name == WRAPPER {
            if !self.pending_wrappers.iter().any(|wrapper| wrapper.id == id) {
                if self.seen(&id).is_some() {
                    self.fail(
                        out,
                        "Invalid Kiro tool_call payload: duplicate toolUseId reused by wrapper",
                    );
                    return true;
                }
                self.pending_wrappers.push(PendingWrapper {
                    id: id.clone(),
                    name: name.clone(),
                    kind: None,
                    text: String::new(),
                    object: None,
                });
            }
            let fragment = match input {
                Some(JsJson::String(_)) => Some(InputKind::Text),
                Some(JsJson::Object(_)) => Some(InputKind::Object),
                _ => None,
            };
            let Some(fragment) = fragment else {
                return false;
            };
            let Some(wrapper) = self
                .pending_wrappers
                .iter_mut()
                .find(|wrapper| wrapper.id == id)
            else {
                return false;
            };
            if wrapper.kind.as_ref().is_some_and(|kind| *kind != fragment) {
                self.fail(
                    out,
                    "Invalid Kiro tool_call payload: mixed input fragment types",
                );
                return true;
            }
            match input {
                Some(JsJson::String(text)) => wrapper.text.push_str(text),
                Some(object) => wrapper.object = Some(object.clone()),
                None => {}
            }
            wrapper.kind = Some(fragment);
            return false;
        }
        if self.pending_wrappers.iter().any(|wrapper| wrapper.id == id) {
            self.fail(
                out,
                "Invalid Kiro tool_call payload: mixed wrapper and direct tool fragments",
            );
            return true;
        }
        let index = match self.seen(&id) {
            Some(index) => index,
            None => {
                let index = self.tool_call_index;
                self.tool_call_index += 1;
                self.seen_tool_ids.push((id.clone(), index));
                self.emit_tool_start(out, &id, &name, index);
                index
            }
        };
        match input {
            Some(JsJson::String(text)) => {
                match self
                    .tool_args_emitted
                    .iter_mut()
                    .find(|(emitted, _)| *emitted == id)
                {
                    Some(entry) => entry.1.push_str(text),
                    None => self.tool_args_emitted.push((id.clone(), text.clone())),
                }
                self.emit(out, &Self::tool_args_delta(index, text));
            }
            Some(value) if value.is_object_like() => {
                let canonical = value.stringify();
                match self
                    .tool_args_buffered
                    .iter_mut()
                    .find(|(buffered, _, _)| *buffered == id)
                {
                    Some(entry) => {
                        entry.1 = index;
                        entry.2 = canonical;
                    }
                    None => self.tool_args_buffered.push((id, index, canonical)),
                }
            }
            _ => {}
        }
        false
    }

    fn read_usage(&mut self, payload: Option<&JsJson>) {
        let Some(payload) = payload else {
            return;
        };
        let metrics = [
            payload.get("metricsEvent"),
            payload.get("usage"),
            payload
                .get("metadataEvent")
                .and_then(|event| event.get("usage")),
        ]
        .into_iter()
        .flatten()
        .find(|value| value.truthy())
        .unwrap_or(payload);
        if !metrics.is_object_like() {
            return;
        }
        let read = |names: &[&str]| -> Option<f64> {
            names
                .iter()
                .find_map(|name| metrics.get(name).and_then(JsJson::as_f64))
        };
        let falsy_zero = |value: Option<f64>| value.filter(|value| *value != 0.0).unwrap_or(0.0);
        let input = falsy_zero(read(&["inputTokens", "prompt_tokens"]));
        let output = falsy_zero(read(&["outputTokens", "completion_tokens"]));
        let cache_read = read(&[
            "cacheReadInputTokens",
            "cacheReadTokens",
            "cache_read_input_tokens",
        ]);
        let cache_creation = read(&[
            "cacheWriteInputTokens",
            "cacheCreationTokens",
            "cache_creation_input_tokens",
        ]);
        let positive = |value: Option<f64>| value.filter(|value| *value > 0.0);
        if input > 0.0 || output > 0.0 {
            let mut usage = Usage::default();
            usage.set("prompt_tokens", input);
            usage.set("completion_tokens", output);
            usage.set("total_tokens", input + output);
            if let Some(value) = positive(cache_read) {
                usage.set("cache_read_input_tokens", value);
            }
            if let Some(value) = positive(cache_creation) {
                usage.set("cache_creation_input_tokens", value);
            }
            self.usage = Some(usage);
        } else if positive(cache_read).is_some() || positive(cache_creation).is_some() {
            let usage = self.usage.get_or_insert_with(Usage::default);
            if let Some(value) = positive(cache_read) {
                usage.set("cache_read_input_tokens", value);
            }
            if let Some(value) = positive(cache_creation) {
                usage.set("cache_creation_input_tokens", value);
            }
        }
    }

    /// Legacy `ensureKiroUsage`: estimates from the context percentage and the
    /// answer length when Kiro sent no token totals.
    fn ensure_usage(&mut self) {
        if self
            .usage
            .as_ref()
            .is_some_and(|usage| usage.has("total_tokens"))
        {
            return;
        }
        let output = if self.total_content_length > 0 {
            ((self.total_content_length / 4) as f64).max(1.0)
        } else {
            0.0
        };
        let total = if self.context_usage_percentage > 0.0 {
            (self.context_usage_percentage * max_input_tokens(&self.model) / 100.0).floor()
        } else {
            0.0
        };
        if total <= 0.0 && output <= 0.0 {
            return;
        }
        let usage = self.usage.get_or_insert_with(Usage::default);
        if total <= 0.0 {
            usage.set("prompt_tokens", 0.0);
            usage.set("completion_tokens", output);
            usage.set("total_tokens", output);
            return;
        }
        let prompt = (total - output).max(0.0);
        usage.set("prompt_tokens", prompt);
        usage.set("completion_tokens", output);
        usage.set("total_tokens", prompt + output);
    }

    /// The end of the upstream stream: pending tool arguments and thinking,
    /// the finish chunk and `[DONE]`.
    pub(crate) fn finish(&mut self) -> String {
        let mut out = String::new();
        if self.terminated {
            return out;
        }
        if !self.flush_pending_wrappers(&mut out) || self.invalid_tool_call {
            return out;
        }
        self.flush_buffered_tool_args(&mut out);
        let leftover = self.thinking.as_mut().and_then(Thinking::flush);
        if let Some(piece) = leftover {
            let delta = match piece {
                Piece::Content(text) => format!("{{\"content\":{}}}", json_string(&text)),
                Piece::Reasoning(text) => {
                    format!("{{\"reasoning_content\":{}}}", json_string(&text))
                }
            };
            self.emit(&mut out, &delta);
        }
        if !self.finish_emitted {
            self.finish_emitted = true;
            self.ensure_usage();
            let reason = if self.has_tool_calls {
                "\"tool_calls\""
            } else {
                "\"stop\""
            };
            let mut finish = self.chunk("{}", reason);
            if let Some(usage) = self.usage.as_ref() {
                // `…]}` + `,"usage":{…}}`
                let end = finish.len() - "}\n\n".len();
                finish.truncate(end);
                finish.push_str(&format!(",\"usage\":{}}}\n\n", usage.json()));
            }
            out.push_str(&finish);
        }
        out.push_str("data: [DONE]\n\n");
        self.terminated = true;
        out
    }
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Legacy `validateKiroToolCallWrapperInput`.
fn validate_wrapper_input(input: Option<&JsJson>) -> Result<(), String> {
    let Some(input) = input else {
        return Err("Invalid Kiro tool_call payload: missing input".to_owned());
    };
    let parsed;
    let input = match input {
        JsJson::String(text) => {
            parsed = serde_json::from_str::<JsJson>(text).map_err(|error| {
                format!("Invalid Kiro tool_call payload: input must be valid JSON ({error})")
            })?;
            &parsed
        }
        other => other,
    };
    let JsJson::Object(_) = input else {
        return Err(
            "Invalid Kiro tool_call payload: input must be an object with name and arguments"
                .to_owned(),
        );
    };
    if !input
        .get("name")
        .and_then(JsJson::as_str)
        .is_some_and(|name| !js_trim(name).is_empty())
    {
        return Err(
            "Invalid Kiro tool_call payload: missing nested MCP tool name at input.name".to_owned(),
        );
    }
    if input.get("arguments").is_none() {
        return Err(
            "Invalid Kiro tool_call payload: missing nested MCP tool arguments at input.arguments"
                .to_owned(),
        );
    }
    Ok(())
}

/// The SSE answer of a successful Kiro response: its event stream translated
/// chunk by chunk.
pub(crate) fn translate_response(
    response: reqwest::Response,
    model: &str,
    thinking_expected: bool,
    tool_names: Vec<(String, String)>,
) -> reqwest::Response {
    use futures_util::StreamExt;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let created = i64::try_from(now.as_secs()).unwrap_or_default();
    let state = KiroStream::new(
        format!("chatcmpl-{}", now.as_millis()),
        created,
        model,
        thinking_expected,
    )
    .with_tool_names(tool_names);
    let upstream = response.bytes_stream();
    type Item = Result<axum::body::Bytes, std::io::Error>;
    let frames = futures_util::stream::unfold(Some((state, upstream)), |current| async move {
        let (mut state, mut upstream) = current?;
        loop {
            match upstream.next().await {
                Some(Ok(chunk)) => {
                    let out = state.push(&chunk);
                    if state.terminated() {
                        let item: Item = Ok(axum::body::Bytes::from(out));
                        return Some((item, None));
                    }
                    if !out.is_empty() {
                        let item: Item = Ok(axum::body::Bytes::from(out));
                        return Some((item, Some((state, upstream))));
                    }
                }
                Some(Err(_)) => {
                    let item: Item = Err(std::io::Error::other("Kiro stream interrupted"));
                    return Some((item, None));
                }
                None => {
                    let item: Item = Ok(axum::body::Bytes::from(state.finish()));
                    return Some((item, None));
                }
            }
        }
    });
    let mut translated = axum::http::Response::new(reqwest::Body::wrap_stream(frames));
    let headers = translated.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    reqwest::Response::from(translated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn event_streams_translate_as_the_legacy_executor() {
        let oracle: Value = serde_json::from_str(include_str!("kiro_oracle.json")).unwrap();
        let now = oracle["now"].as_i64().unwrap();
        for case in oracle["streams"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let bytes = hex::decode(case["bytes"].as_str().unwrap()).unwrap();
            let expected = case["sse"].as_str().unwrap();
            for size in [bytes.len().max(1), 1, 7, 64] {
                let mut stream = KiroStream::new(
                    format!("chatcmpl-{now}"),
                    now / 1000,
                    case["model"].as_str().unwrap(),
                    case["thinkingExpected"].as_bool().unwrap(),
                );
                let mut out = String::new();
                for chunk in bytes.chunks(size) {
                    out.push_str(&stream.push(chunk));
                }
                out.push_str(&stream.finish());
                if name == "wrapperBadJson" {
                    // The JSON parser's own message differs (V8 against serde).
                    let prefix = "Invalid Kiro tool_call payload: input must be valid JSON (";
                    assert!(
                        out.contains(prefix) && expected.contains(prefix),
                        "{name}: {out}"
                    );
                    continue;
                }
                assert_eq!(out, expected, "{name} at chunk size {size}");
            }
        }
    }

    #[test]
    fn thinking_tags_split_across_slices() {
        let mut thinking = Thinking::default();
        let text = |pieces: Vec<Piece>| {
            pieces
                .into_iter()
                .map(|piece| match piece {
                    Piece::Content(text) => format!("C:{text}"),
                    Piece::Reasoning(text) => format!("R:{text}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(text(thinking.split("é<thin")), vec!["C:é"]);
        assert_eq!(
            text(thinking.split("king>x</thinking>y")),
            vec!["R:x", "C:y"]
        );
        assert!(thinking.flush().is_none());
    }

    #[test]
    fn truncated_tool_names_are_named_back() {
        let oracle: Value = serde_json::from_str(include_str!("kiro_oracle.json")).unwrap();
        let case = oracle["streams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == "stringTool")
            .unwrap();
        let bytes = hex::decode(case["bytes"].as_str().unwrap()).unwrap();
        for (names, expected) in [
            (vec![("Bash", "original_tool")], "original_tool"),
            (vec![("bash", "lower_match")], "lower_match"),
            (vec![("Other", "x")], "Bash"),
        ] {
            let names = names
                .into_iter()
                .map(|(truncated, original)| (truncated.to_owned(), original.to_owned()))
                .collect();
            let mut stream =
                KiroStream::new("chatcmpl-1".to_owned(), 1, "claude-sonnet-4.5", false)
                    .with_tool_names(names);
            let mut out = stream.push(&bytes);
            out.push_str(&stream.finish());
            assert!(out.contains(&format!(r#""name":"{expected}""#)), "{out}");
        }
    }
}
