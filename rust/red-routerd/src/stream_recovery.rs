//! Transparent recovery of truncated upstream streams (legacy
//! `open-sse/services/streamRecovery.ts` `createRecoverableStream` and
//! `open-sse/services/throughputWatchdog.ts`; opt-in, off by default).
//!
//! With the setting on, the opening window of a successful upstream stream is
//! held (750 ms or 64 KiB, committed when a chunk arrives past either bound).
//! A cut inside that window (a transport error, or an end without a terminal
//! marker: `[DONE]`, `message_stop`, `response.completed`, `response.failed`,
//! `response.incomplete`) re-sends the same upstream request, up to four
//! times, dropping the dead attempt's held bytes; when no retry is possible the
//! held bytes are flushed and the stream ends.
//!
//! After the commit, the opt-in mid-stream continuation (`continue_mid_stream`)
//! re-requests a cut plain-text chat or Responses stream with the text already
//! sent as an assistant prefill, drains the answer, and emits only the missing
//! suffix (an answer that overlaps the sent text by fewer than eight
//! characters is treated as a restart and retried), then a clean terminal; a
//! tool call in flight is never continued. The opt-in throughput watchdog
//! aborts an attempt whose useful output stays below a rate after a warm-up
//! and a full window (reasoning and tool phases suspend it): before the commit
//! it re-sends, after it it continues or fails. The legacy
//! `STREAM_RECOVERY_TOOLCALL_ORDER_FIX` flag stays off, as by default.

use axum::body::Bytes;
use futures_util::{future::BoxFuture, stream, stream::BoxStream, StreamExt};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::time::Instant;

type Upstream = BoxStream<'static, Result<Bytes, reqwest::Error>>;
type Output = BoxStream<'static, Result<Bytes, io::Error>>;

/// Legacy `STREAM_RECOVERY.HOLDBACK_MS`.
const HOLDBACK: Duration = Duration::from_millis(750);
/// Legacy `STREAM_RECOVERY.BUFFER_MAX_BYTES`.
const BUFFER_MAX_BYTES: usize = 65_536;
/// Legacy `STREAM_RECOVERY.EARLY_RETRY_MAX` (also the continuation budget).
const EARLY_RETRY_MAX: u32 = 4;
/// Legacy `STREAM_RECOVERY.MIN_CONTINUATION_OVERLAP_CHARS`.
const MIN_CONTINUATION_OVERLAP: usize = 8;
const MAX_WATCHDOG_MS: u64 = 600_000;
const MAX_WATCHDOG_BYTES: u64 = 1_000_000;

/// Legacy `StreamThroughputWatchdogSettings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ThroughputWatchdogSettings {
    pub enabled: bool,
    pub warmup_ms: u64,
    pub window_ms: u64,
    pub min_useful_bytes_per_second: u64,
    pub min_useful_bytes: u64,
}

impl Default for ThroughputWatchdogSettings {
    /// Legacy `STREAM_THROUGHPUT_WATCHDOG` defaults.
    fn default() -> Self {
        Self {
            enabled: false,
            warmup_ms: 30_000,
            window_ms: 30_000,
            min_useful_bytes_per_second: 4,
            min_useful_bytes: 1,
        }
    }
}

/// Legacy `resilienceSettings.streamRecovery`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamRecovery {
    pub enabled: bool,
    #[serde(default)]
    pub continue_mid_stream: bool,
    #[serde(default)]
    pub throughput_watchdog: ThroughputWatchdogSettings,
}

impl StreamRecovery {
    /// The legacy normalizer's ranges.
    pub fn valid(&self) -> bool {
        let watchdog = &self.throughput_watchdog;
        watchdog.warmup_ms <= MAX_WATCHDOG_MS
            && (1_000..=MAX_WATCHDOG_MS).contains(&watchdog.window_ms)
            && (1..=MAX_WATCHDOG_BYTES).contains(&watchdog.min_useful_bytes_per_second)
            && (1..=MAX_WATCHDOG_BYTES).contains(&watchdog.min_useful_bytes)
    }

    /// Legacy chatCore gate: the stream is wrapped when recovery or the
    /// watchdog is on.
    pub fn active(&self) -> bool {
        self.enabled || self.throughput_watchdog.enabled
    }
}

// ───────────────────────────── throughput watchdog ─────────────────────────────

static PROTECTED_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(reasoning|thinking|tool|function_call)").expect("static pattern")
});
static PROTECTED_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(reasoning|thinking|tool_use)").expect("static pattern"));
static EVENT_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^event:\s*").expect("static pattern"));
static DATA_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^data:\s*").expect("static pattern"));

/// Legacy `parseEvent`: the assistant output bytes of one SSE event, and
/// whether it is a reasoning or tool phase.
fn parse_watchdog_event(event: &str) -> (usize, bool) {
    let lines = event
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect::<Vec<_>>();
    let event_name = lines
        .iter()
        .find(|line| EVENT_LINE.is_match(line))
        .map(|line| EVENT_LINE.replace(line, "").trim().to_owned());
    let data = lines
        .iter()
        .filter(|line| DATA_LINE.is_match(line))
        .map(|line| DATA_LINE.replace(line, "").trim().to_owned())
        .collect::<Vec<_>>()
        .join("\n");
    if data.is_empty() || data == "[DONE]" {
        return (0, false);
    }
    let Ok(payload) = serde_json::from_str::<Value>(&data) else {
        return (0, false);
    };
    let empty = serde_json::Map::new();
    let record = payload.as_object().unwrap_or(&empty);
    let kind = record
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(event_name);
    if kind.is_some_and(|kind| PROTECTED_TYPE.is_match(&kind)) {
        return (0, true);
    }
    let mut useful = String::new();
    let mut protected = false;
    for choice in record
        .get("choices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
            continue;
        };
        if delta.get("tool_calls").is_some_and(Value::is_array)
            || delta.get("function_call").is_some_and(js_truthy)
        {
            protected = true;
        }
        for key in ["content", "text"] {
            if let Some(text) = delta.get(key).and_then(Value::as_str) {
                useful.push_str(text);
            }
        }
        if delta.get("reasoning_content").is_some_and(Value::is_string)
            || delta.get("reasoning").is_some_and(Value::is_string)
        {
            protected = true;
        }
    }
    match record.get("delta") {
        Some(Value::String(text)) => useful.push_str(text),
        Some(Value::Object(nested)) => {
            if nested
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| PROTECTED_TYPE.is_match(kind))
            {
                protected = true;
            }
            if let Some(text) = nested.get("text").and_then(Value::as_str) {
                useful.push_str(text);
            }
        }
        _ => {}
    }
    if record
        .get("content_block")
        .and_then(Value::as_object)
        .and_then(|block| block.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| PROTECTED_BLOCK.is_match(kind))
    {
        protected = true;
    }
    if protected {
        useful.clear();
    }
    (useful.len(), protected)
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Legacy `ThroughputWatchdogDecision` (the fields the recovery reads).
#[derive(Clone, Copy, Debug, PartialEq)]
struct WatchdogDecision {
    abort: bool,
    useful_bytes: u64,
    rate: f64,
    protected_phase: bool,
}

/// Legacy `ThroughputWatchdog`; `now_ms` is the stream clock.
struct ThroughputWatchdog {
    settings: ThroughputWatchdogSettings,
    started_at: Option<u64>,
    buffer: Vec<u8>,
    samples: Vec<(u64, u64)>,
    protected_phase: bool,
}

/// The end of the first event and the start of the next (legacy
/// `split(/\r?\n\r?\n/)`).
fn event_boundary(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            let end = if index > 0 && bytes[index - 1] == b'\r' {
                index - 1
            } else {
                index
            };
            match (bytes.get(index + 1), bytes.get(index + 2)) {
                (Some(b'\n'), _) => return Some((end, index + 2)),
                (Some(b'\r'), Some(b'\n')) => return Some((end, index + 3)),
                _ => {}
            }
        }
        index += 1;
    }
    None
}

impl ThroughputWatchdog {
    fn new(settings: ThroughputWatchdogSettings) -> Self {
        Self {
            settings,
            started_at: None,
            buffer: Vec::new(),
            samples: Vec::new(),
            protected_phase: false,
        }
    }

    fn observe(&mut self, chunk: &[u8], at: u64) -> WatchdogDecision {
        let started = *self.started_at.get_or_insert(at);
        if !self.settings.enabled {
            return self.decision(false, 0, 0.0);
        }
        self.buffer.extend_from_slice(chunk);
        let mut useful = 0_u64;
        while let Some((end, next)) = event_boundary(&self.buffer) {
            let event = String::from_utf8_lossy(&self.buffer[..end]).into_owned();
            self.buffer.drain(..next);
            let (bytes, protected) = parse_watchdog_event(&event);
            useful += bytes as u64;
            if protected {
                self.protected_phase = true;
            }
            if bytes > 0 {
                self.protected_phase = false;
            }
        }
        if useful > 0 {
            self.samples.push((at, useful));
        }
        let window = self.settings.window_ms.max(1);
        let cutoff = at.saturating_sub(window);
        self.samples.retain(|(sampled, _)| *sampled >= cutoff);
        let window_bytes = self.samples.iter().map(|(_, bytes)| *bytes).sum::<u64>();
        let elapsed = at.saturating_sub(started);
        let rate = window_bytes as f64 / (window as f64 / 1000.0).max(1.0);
        let ready = elapsed >= self.settings.warmup_ms + window;
        let measurable = window_bytes == 0 || window_bytes >= self.settings.min_useful_bytes.max(1);
        let abort = ready
            && !self.protected_phase
            && measurable
            && rate < self.settings.min_useful_bytes_per_second as f64;
        self.decision(abort, window_bytes, rate)
    }

    fn decision(&self, abort: bool, useful_bytes: u64, rate: f64) -> WatchdogDecision {
        WatchdogDecision {
            abort,
            useful_bytes,
            rate,
            protected_phase: self.protected_phase,
        }
    }
}

// ───────────────────────────── continuation helpers ─────────────────────────────

/// Legacy `OpenAiSseScan`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SseScan {
    text: String,
    reasoning_text: String,
    saw_tool_call: bool,
    saw_tool_call_in_flight: bool,
    terminal: bool,
    finish_reason: Option<String>,
    parsed_openai: bool,
    parsed_responses: bool,
}

/// Legacy `scanOpenAiSseText`.
fn scan_sse_text(sse: &str) -> SseScan {
    let mut scan = SseScan::default();
    let mut tool_call_finished = false;
    for line in sse.split('\n') {
        let Some(payload) = line.trim_start().strip_prefix("data:") else {
            continue;
        };
        let payload = payload.trim();
        if payload.is_empty() {
            continue;
        }
        if payload == "[DONE]" {
            scan.terminal = true;
            continue;
        }
        let Ok(json) = serde_json::from_str::<Value>(payload) else {
            continue;
        };
        if let Some(choices) = json.get("choices").and_then(Value::as_array) {
            for choice in choices {
                if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
                    scan.parsed_openai = true;
                    if let Some(content) = delta.get("content").and_then(Value::as_str) {
                        scan.text.push_str(content);
                    }
                    if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str)
                    {
                        scan.reasoning_text.push_str(reasoning);
                    }
                    if delta
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .is_some_and(|calls| !calls.is_empty())
                    {
                        scan.saw_tool_call = true;
                    }
                }
                match choice.get("finish_reason") {
                    Some(Value::String(reason)) if reason == "tool_calls" => {
                        tool_call_finished = true;
                        scan.finish_reason = Some(reason.clone());
                    }
                    None | Some(Value::Null) => {}
                    Some(reason) => {
                        scan.terminal = true;
                        if let Some(reason) = reason.as_str() {
                            scan.finish_reason = Some(reason.to_owned());
                        }
                    }
                }
            }
            continue;
        }
        let Some(kind) = json.get("type").and_then(Value::as_str) else {
            continue;
        };
        match kind {
            "response.output_text.delta" | "response.reasoning_summary_text.delta" => {
                if let Some(delta) = json
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|delta| !delta.is_empty())
                {
                    if kind == "response.reasoning_summary_text.delta" {
                        scan.reasoning_text.push_str(delta);
                    } else {
                        scan.text.push_str(delta);
                    }
                }
                scan.parsed_responses = true;
            }
            "response.function_call_arguments.delta" => {
                scan.saw_tool_call = true;
                scan.parsed_responses = true;
            }
            "response.function_call_arguments.done" => {
                scan.saw_tool_call = true;
                tool_call_finished = true;
                scan.parsed_responses = true;
            }
            "response.output_item.added" | "response.output_item.done" => {
                let function_call = json
                    .get("item")
                    .and_then(|item| item.get("type"))
                    .and_then(Value::as_str)
                    == Some("function_call");
                if function_call {
                    scan.saw_tool_call = true;
                    if kind == "response.output_item.done" {
                        tool_call_finished = true;
                    }
                    scan.parsed_responses = true;
                }
            }
            "response.completed" | "response.failed" | "response.incomplete" => {
                scan.terminal = true;
                scan.parsed_responses = true;
            }
            _ => {}
        }
    }
    scan.saw_tool_call_in_flight = scan.saw_tool_call && !tool_call_finished;
    scan
}

/// Legacy `makeContinuationBody`: the chat or Responses body with the text
/// sent so far appended as an assistant turn (re-sent unchanged when empty).
fn continuation_body(body: &Value, assistant_so_far: &str) -> Option<Value> {
    let record = body.as_object()?;
    let mut next = record.clone();
    if let Some(messages) = record
        .get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty())
    {
        let mut messages = messages.clone();
        if !assistant_so_far.is_empty() {
            messages.push(json!({"role": "assistant", "content": assistant_so_far}));
        }
        next.insert("messages".to_owned(), Value::Array(messages));
        next.insert("stream".to_owned(), Value::Bool(true));
        return Some(Value::Object(next));
    }
    let input = record
        .get("input")
        .and_then(Value::as_array)
        .filter(|input| !input.is_empty())?;
    let mut input = input.clone();
    if !assistant_so_far.is_empty() {
        input.push(json!({
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": assistant_so_far}],
            "status": "completed"
        }));
    }
    next.insert("input".to_owned(), Value::Array(input));
    next.insert("stream".to_owned(), Value::Bool(true));
    Some(Value::Object(next))
}

/// Legacy `trimContinuationOverlap` (UTF-16 units, a 512-unit seam).
fn trim_continuation_overlap(emitted: &str, continuation: &str) -> String {
    if continuation.is_empty() {
        return String::new();
    }
    if emitted.is_empty() {
        return continuation.to_owned();
    }
    let emitted = emitted.encode_utf16().collect::<Vec<_>>();
    let continuation = continuation.encode_utf16().collect::<Vec<_>>();
    let max = emitted.len().min(continuation.len()).min(512);
    for k in (1..=max).rev() {
        if emitted.ends_with(&continuation[..k]) {
            return String::from_utf16_lossy(&continuation[k..]);
        }
    }
    String::from_utf16_lossy(&continuation)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

// ───────────────────────────── the recoverable stream ─────────────────────────────

/// Legacy `HoldbackBuffer`.
struct Holdback {
    chunks: Vec<Bytes>,
    bytes: usize,
    started: Option<Instant>,
    window: Duration,
    max_bytes: usize,
    committed: bool,
}

impl Holdback {
    fn new(window: Duration, max_bytes: usize) -> Self {
        Self {
            chunks: Vec::new(),
            bytes: 0,
            started: None,
            window,
            max_bytes,
            committed: false,
        }
    }

    fn push(&mut self, chunk: Bytes) -> Vec<Bytes> {
        if self.committed {
            return vec![chunk];
        }
        let started = *self.started.get_or_insert_with(Instant::now);
        self.bytes += chunk.len();
        self.chunks.push(chunk);
        if self.bytes >= self.max_bytes || started.elapsed() >= self.window {
            return self.flush();
        }
        Vec::new()
    }

    fn flush(&mut self) -> Vec<Bytes> {
        if self.committed {
            return Vec::new();
        }
        self.committed = true;
        self.bytes = 0;
        self.started = None;
        std::mem::take(&mut self.chunks)
    }

    fn discard(&mut self) {
        self.chunks.clear();
        self.bytes = 0;
        self.started = None;
    }

    fn held(&self) -> Vec<u8> {
        self.chunks
            .iter()
            .flat_map(|chunk| chunk.iter().copied())
            .collect()
    }
}

/// Legacy `hasTerminalMarker` over the held window.
fn has_terminal_marker(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    [
        "[DONE]",
        "message_stop",
        "response.completed",
        "response.failed",
        "response.incomplete",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

/// Legacy `isRetryableStreamError` for a body read: timeouts and transport
/// failures (connection resets, a body cut off mid-message).
fn retryable(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_body() || error.is_decode() || error.is_connect()
}

type Reopen = Box<dyn FnMut() -> BoxFuture<'static, Option<Upstream>> + Send>;
type Continue = Box<dyn FnMut(String) -> BoxFuture<'static, Option<Upstream>> + Send>;

/// What the stream emitted, for the continuation (legacy `emit` tracking).
#[derive(Default)]
struct Emitted {
    tail: String,
    text: String,
    reasoning_text: String,
    finish_reason: Option<String>,
    terminal: bool,
    tool_call_in_flight: bool,
    saw_tool_call: bool,
    parsed_openai: bool,
    parsed_responses: bool,
}

struct State {
    reader: Upstream,
    reopen: Reopen,
    continue_stream: Option<Continue>,
    watchdog_settings: ThroughputWatchdogSettings,
    watchdog: ThroughputWatchdog,
    clock: Instant,
    holdback: Holdback,
    retries: u32,
    max_retries: u32,
    continuations: u32,
    emitted: Emitted,
    out: VecDeque<Result<Bytes, io::Error>>,
    done: bool,
}

fn watchdog_error() -> io::Error {
    io::Error::other("Upstream stream throughput remained below the configured minimum")
}

impl State {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Legacy `tryReopen`.
    async fn reopen(&mut self) -> bool {
        if self.retries >= self.max_retries {
            return false;
        }
        self.retries += 1;
        let Some(next) = (self.reopen)().await else {
            return false;
        };
        self.reader = next;
        self.holdback.discard();
        self.watchdog = ThroughputWatchdog::new(self.watchdog_settings);
        true
    }

    /// Legacy `emit`: to the client, folded into the continuation scan.
    fn emit(&mut self, chunk: Bytes) {
        if self.continue_stream.is_some() {
            self.emitted.tail.push_str(&String::from_utf8_lossy(&chunk));
            if let Some(boundary) = self.emitted.tail.rfind("\n\n") {
                let complete = self.emitted.tail[..boundary + 2].to_owned();
                self.emitted.tail.drain(..boundary + 2);
                let scan = scan_sse_text(&complete);
                self.emitted.text.push_str(&scan.text);
                self.emitted.reasoning_text.push_str(&scan.reasoning_text);
                if scan.finish_reason.is_some() {
                    self.emitted.finish_reason = scan.finish_reason.clone();
                }
                self.emitted.terminal |= scan.terminal;
                self.emitted.tool_call_in_flight |= scan.saw_tool_call_in_flight;
                self.emitted.saw_tool_call |= scan.saw_tool_call;
                self.emitted.parsed_openai |= scan.parsed_openai;
                self.emitted.parsed_responses |= scan.parsed_responses;
            }
        }
        self.out.push_back(Ok(chunk));
    }

    fn flush_held(&mut self) {
        for chunk in self.holdback.flush() {
            self.emit(chunk);
        }
    }

    fn hallucinated_empty_stop(&self) -> bool {
        self.emitted.finish_reason.as_deref() == Some("stop")
            && !self.emitted.saw_tool_call
            && self.emitted.text.is_empty()
            && !self.emitted.reasoning_text.is_empty()
    }

    fn can_continue(&self) -> bool {
        self.continue_stream.is_some()
            && self.continuations < EARLY_RETRY_MAX
            && (self.emitted.parsed_openai || self.emitted.parsed_responses)
            && !self.emitted.tool_call_in_flight
            && if self.emitted.text.is_empty() {
                self.hallucinated_empty_stop()
            } else {
                !self.emitted.terminal
            }
    }

    fn responses_turn(&self) -> bool {
        self.emitted.parsed_responses && !self.emitted.parsed_openai
    }

    fn emit_clean_terminal(&mut self) {
        if self.responses_turn() {
            self.out.push_back(Ok(Bytes::from_static(
                b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n",
            )));
            return;
        }
        self.out.push_back(Ok(Bytes::from_static(
            b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        )));
        self.out
            .push_back(Ok(Bytes::from_static(b"data: [DONE]\n\n")));
    }

    /// Legacy `tryContinue`, its recursion unrolled: true once the recovered
    /// stream has been terminated.
    async fn try_continue(&mut self) -> bool {
        let mut nested = false;
        loop {
            if !self.can_continue() {
                if nested {
                    self.emit_clean_terminal();
                }
                return nested;
            }
            self.continuations += 1;
            let text = self.emitted.text.clone();
            let next = match self.continue_stream.as_mut() {
                Some(continue_stream) => continue_stream(text).await,
                None => None,
            };
            let Some(mut continuation) = next else {
                if nested {
                    self.emit_clean_terminal();
                }
                return nested;
            };
            let mut raw = Vec::new();
            while let Some(Ok(chunk)) = continuation.next().await {
                raw.extend_from_slice(&chunk);
            }
            let scan = scan_sse_text(&String::from_utf8_lossy(&raw));
            let suffix = trim_continuation_overlap(&self.emitted.text, &scan.text);
            let overlap = utf16_len(&scan.text) - utf16_len(&suffix);
            if !self.emitted.text.is_empty()
                && !scan.text.is_empty()
                && overlap < MIN_CONTINUATION_OVERLAP
            {
                // A suspected restart: ask again.
                nested = true;
                continue;
            }
            if !suffix.is_empty() {
                let frame = if self.responses_turn() {
                    json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": suffix})
                } else {
                    json!({"choices": [{"index": 0, "delta": {"content": suffix}}]})
                };
                self.emit(Bytes::from(format!("data: {frame}\n\n")));
            }
            if scan.terminal || scan.saw_tool_call {
                self.emit_clean_terminal();
                return true;
            }
            nested = true;
        }
    }
}

fn recoverable_with(
    source: Upstream,
    reopen: Reopen,
    continue_stream: Option<Continue>,
    watchdog: ThroughputWatchdogSettings,
    window: Duration,
    max_bytes: usize,
) -> Output {
    let state = State {
        reader: source,
        reopen,
        continue_stream,
        watchdog_settings: watchdog,
        watchdog: ThroughputWatchdog::new(watchdog),
        clock: Instant::now(),
        holdback: Holdback::new(window, max_bytes),
        retries: 0,
        max_retries: EARLY_RETRY_MAX,
        continuations: 0,
        emitted: Emitted::default(),
        out: VecDeque::new(),
        done: false,
    };
    stream::unfold(state, |mut state| async move {
        loop {
            if let Some(item) = state.out.pop_front() {
                return Some((item, state));
            }
            if state.done {
                return None;
            }
            match state.reader.next().await {
                Some(Err(error)) => {
                    if state.holdback.committed {
                        // Post-commit: continue a retryable cut, else fail as before.
                        state.done = true;
                        if retryable(&error) && state.try_continue().await {
                            continue;
                        }
                        return Some((Err(io::Error::other(error)), state));
                    }
                    if retryable(&error) && state.reopen().await {
                        continue;
                    }
                    state.flush_held();
                    state.done = true;
                }
                None => {
                    if state.holdback.committed {
                        state.try_continue().await;
                        state.done = true;
                        continue;
                    }
                    if !has_terminal_marker(&state.holdback.held()) && state.reopen().await {
                        continue;
                    }
                    state.flush_held();
                    state.done = true;
                }
                Some(Ok(chunk)) => {
                    let at = state.now_ms();
                    if state.watchdog.observe(&chunk, at).abort {
                        if !state.holdback.committed && state.reopen().await {
                            continue;
                        }
                        state.done = true;
                        if state.holdback.committed {
                            if state.try_continue().await {
                                continue;
                            }
                            return Some((Err(watchdog_error()), state));
                        }
                        state.flush_held();
                        continue;
                    }
                    for chunk in state.holdback.push(chunk) {
                        state.emit(chunk);
                    }
                }
            }
        }
    })
    .boxed()
}

/// A re-sent upstream request's stream when it answers 2xx.
fn send_upstream(
    request: Option<reqwest::RequestBuilder>,
    timeout: Duration,
) -> BoxFuture<'static, Option<Upstream>> {
    Box::pin(async move {
        let response = tokio::time::timeout(timeout, request?.send())
            .await
            .ok()?
            .ok()?;
        response
            .status()
            .is_success()
            .then(|| response.bytes_stream().boxed())
    })
}

/// The upstream answer with recovery applied: `replay` is the attempt's own
/// upstream request and `payload` its body (for the continuation prefill).
pub(crate) fn recover_response(
    response: reqwest::Response,
    settings: StreamRecovery,
    replay: reqwest::RequestBuilder,
    payload: Vec<u8>,
    timeout: Duration,
) -> reqwest::Response {
    let status = response.status();
    let version = response.version();
    let headers = response.headers().clone();
    let reopen_request = replay.try_clone();
    let reopen: Reopen = Box::new(move || {
        send_upstream(
            reopen_request
                .as_ref()
                .and_then(reqwest::RequestBuilder::try_clone),
            timeout,
        )
    });
    let continue_stream: Option<Continue> = settings.continue_mid_stream.then(|| {
        let body = serde_json::from_slice::<Value>(&payload).ok();
        let continuation: Continue = Box::new(move |assistant_so_far: String| {
            let request = body
                .as_ref()
                .and_then(|body| continuation_body(body, &assistant_so_far))
                .and_then(|next| serde_json::to_vec(&next).ok())
                .and_then(|bytes| replay.try_clone().map(|request| request.body(bytes)));
            send_upstream(request, timeout)
        });
        continuation
    });
    let recovered = recoverable_with(
        response.bytes_stream().boxed(),
        reopen,
        continue_stream,
        settings.throughput_watchdog,
        HOLDBACK,
        BUFFER_MAX_BYTES,
    );
    let mut rebuilt = axum::http::Response::new(reqwest::Body::wrap_stream(recovered));
    *rebuilt.status_mut() = status;
    *rebuilt.version_mut() = version;
    *rebuilt.headers_mut() = headers;
    reqwest::Response::from(rebuilt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn source(chunks: &[&str]) -> Upstream {
        let chunks = chunks
            .iter()
            .map(|chunk| Ok(Bytes::from(chunk.to_string())))
            .collect::<Vec<_>>();
        stream::iter(chunks).boxed()
    }

    async fn collect(stream: Output) -> String {
        let chunks = stream.collect::<Vec<_>>().await;
        chunks
            .into_iter()
            .map(|chunk| String::from_utf8(chunk.unwrap().to_vec()).unwrap())
            .collect()
    }

    /// A reopen serving `replies` in order and counting its calls.
    fn reopener(replies: Vec<Vec<&'static str>>) -> (Reopen, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let reopen: Reopen = Box::new(move || {
            let index = counter.fetch_add(1, Ordering::SeqCst);
            let reply = replies.get(index).cloned();
            Box::pin(async move { reply.map(|chunks| source(&chunks)) })
        });
        (reopen, calls)
    }

    fn continuer(
        replies: Vec<Vec<&'static str>>,
    ) -> (Continue, Arc<std::sync::Mutex<Vec<String>>>) {
        let prefills = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = prefills.clone();
        let continuation: Continue = Box::new(move |text: String| {
            let mut seen = seen.lock().unwrap();
            let reply = replies.get(seen.len()).cloned();
            seen.push(text);
            Box::pin(async move { reply.map(|chunks| source(&chunks)) })
        });
        (continuation, prefills)
    }

    fn run(
        input: &[&str],
        reopen: Reopen,
        continue_stream: Option<Continue>,
        max_bytes: usize,
    ) -> Output {
        recoverable_with(
            source(input),
            reopen,
            continue_stream,
            ThroughputWatchdogSettings::default(),
            Duration::from_secs(60),
            max_bytes,
        )
    }

    /// Outputs of the legacy helpers for the same inputs
    /// (`stream_recovery_oracle.json`, evaluated with Node from the legacy
    /// sources with the constants and feature-flag imports replaced).
    #[test]
    fn helpers_match_the_legacy_stream_recovery() {
        let oracle: Value =
            serde_json::from_str(include_str!("stream_recovery_oracle.json")).unwrap();
        for case in oracle["scan"].as_array().unwrap() {
            let scan = scan_sse_text(case[0].as_str().unwrap());
            let expected = &case[1];
            assert_eq!(
                json!({
                    "text": scan.text,
                    "reasoningText": scan.reasoning_text,
                    "sawToolCall": scan.saw_tool_call,
                    "sawToolCallInFlight": scan.saw_tool_call_in_flight,
                    "terminal": scan.terminal,
                    "finishReason": scan.finish_reason,
                    "parsedOpenAi": scan.parsed_openai,
                    "parsedResponses": scan.parsed_responses,
                }),
                *expected,
                "{case}"
            );
        }
        for case in oracle["continuation"].as_array().unwrap() {
            assert_eq!(
                continuation_body(&case[0], case[1].as_str().unwrap()).unwrap_or(Value::Null),
                case[2],
                "{case}"
            );
        }
        for case in oracle["overlap"].as_array().unwrap() {
            assert_eq!(
                trim_continuation_overlap(case[0].as_str().unwrap(), case[1].as_str().unwrap()),
                case[2].as_str().unwrap(),
                "{case}"
            );
        }
        for run in oracle["watchdog"].as_array().unwrap() {
            let options = &run["options"];
            let defaults = ThroughputWatchdogSettings::default();
            let number = |key: &str, fallback: u64| options[key].as_u64().unwrap_or(fallback);
            let mut watchdog = ThroughputWatchdog::new(ThroughputWatchdogSettings {
                enabled: options["enabled"].as_bool().unwrap_or(false),
                warmup_ms: number("warmupMs", defaults.warmup_ms),
                window_ms: number("windowMs", defaults.window_ms),
                min_useful_bytes_per_second: number(
                    "minUsefulBytesPerSecond",
                    defaults.min_useful_bytes_per_second,
                ),
                min_useful_bytes: number("minUsefulBytes", defaults.min_useful_bytes),
            });
            for (step, expected) in run["steps"]
                .as_array()
                .unwrap()
                .iter()
                .zip(run["decisions"].as_array().unwrap())
            {
                let decision = watchdog.observe(
                    step[1].as_str().unwrap().as_bytes(),
                    step[0].as_u64().unwrap(),
                );
                assert_eq!(
                    decision.abort,
                    expected["abort"].as_bool().unwrap(),
                    "{step} {expected}"
                );
                assert_eq!(
                    decision.useful_bytes,
                    expected["usefulBytes"].as_u64().unwrap(),
                    "{step}"
                );
                assert_eq!(
                    decision.rate,
                    expected["rateBytesPerSecond"].as_f64().unwrap(),
                    "{step}"
                );
                assert_eq!(
                    decision.protected_phase,
                    expected["protectedPhase"].as_bool().unwrap(),
                    "{step}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_truncation_inside_the_window_is_retried_invisibly() {
        let (reopen, calls) = reopener(vec![
            vec!["data: {\"choices\":[{\"delta\":{\"content\":\"again cut\"}}]}\n\n"],
            vec![
                "data: {\"choices\":[{\"delta\":{\"content\":\"whole\"}}]}\n\n",
                "data: [DONE]\n\n",
            ],
        ]);
        let output = collect(run(
            &["data: {\"choices\":[{\"delta\":{\"content\":\"cut\"}}]}\n\n"],
            reopen,
            None,
            1 << 20,
        ))
        .await;
        assert_eq!(
            output,
            "data: {\"choices\":[{\"delta\":{\"content\":\"whole\"}}]}\n\ndata: [DONE]\n\n"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_short_complete_stream_and_a_committed_one_are_never_retried() {
        let (reopen, calls) = reopener(vec![vec!["data: unused\n\n"]]);
        let input = ["data: {\"choices\":[]}\n\n", "data: [DONE]\n\n"];
        assert_eq!(
            collect(run(&input, reopen, None, 1 << 20)).await,
            input.concat()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        // A byte cap of 1 commits at the first chunk; without continuation a
        // later cut is relayed as it came.
        let (reopen, calls) = reopener(vec![vec!["data: unused\n\n"]]);
        let output = collect(run(&["data: a\n\n", "data: b\n\n"], reopen, None, 1)).await;
        assert_eq!(output, "data: a\n\ndata: b\n\n");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        // Without any reopen left the held bytes are flushed.
        let (reopen, _) = reopener(Vec::new());
        assert_eq!(
            collect(run(&["data: 0\n\n"], reopen, None, 1 << 20)).await,
            "data: 0\n\n"
        );
    }

    #[tokio::test]
    async fn a_committed_cut_is_continued_with_only_the_missing_suffix() {
        let (reopen, _) = reopener(Vec::new());
        let (continuation, prefills) = continuer(vec![vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"quick brown fox jumps\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        ]]);
        let output = collect(run(
            &["data: {\"choices\":[{\"delta\":{\"content\":\"The quick brown fox\"}}]}\n\n"],
            reopen,
            Some(continuation),
            1,
        ))
        .await;
        assert_eq!(prefills.lock().unwrap().as_slice(), ["The quick brown fox"]);
        assert_eq!(
            output,
            "data: {\"choices\":[{\"delta\":{\"content\":\"The quick brown fox\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{\"content\":\" jumps\"},\"index\":0}]}\n\n\
             data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
             data: [DONE]\n\n"
        );
    }

    #[tokio::test]
    async fn a_tool_call_in_flight_or_a_finished_stream_is_not_continued() {
        let (reopen, _) = reopener(Vec::new());
        let (continuation, prefills) = continuer(vec![vec!["data: unused\n\n"]]);
        let input = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0}]}}]}\n\n";
        assert_eq!(
            collect(run(&[input], reopen, Some(continuation), 1)).await,
            input
        );
        assert!(prefills.lock().unwrap().is_empty());
        let (reopen, _) = reopener(Vec::new());
        let (continuation, prefills) = continuer(vec![vec!["data: unused\n\n"]]);
        let input = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n";
        assert_eq!(
            collect(run(&[input], reopen, Some(continuation), 1)).await,
            input
        );
        assert!(prefills.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_restarted_continuation_is_asked_again_then_closed_cleanly() {
        let (reopen, _) = reopener(Vec::new());
        let restart = "data: {\"choices\":[{\"delta\":{\"content\":\"Something unrelated\"}}]}\n\n";
        let (continuation, prefills) = continuer(vec![vec![restart]; 4]);
        let output = collect(run(
            &["data: {\"choices\":[{\"delta\":{\"content\":\"The beginning\"}}]}\n\n"],
            reopen,
            Some(continuation),
            1,
        ))
        .await;
        assert_eq!(prefills.lock().unwrap().len(), 4);
        assert!(!output.contains("unrelated"), "{output}");
        assert!(output.ends_with("data: [DONE]\n\n"), "{output}");
    }

    #[test]
    fn the_setting_defaults_off_and_keeps_the_legacy_ranges() {
        let recovery = StreamRecovery::default();
        assert!(!recovery.active() && recovery.valid());
        let parsed: StreamRecovery = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(parsed.enabled && !parsed.continue_mid_stream);
        assert_eq!(
            parsed.throughput_watchdog,
            ThroughputWatchdogSettings::default()
        );
        let watchdog: StreamRecovery = serde_json::from_str(
            r#"{"enabled":false,"throughput_watchdog":{"enabled":true,"window_ms":500}}"#,
        )
        .unwrap();
        assert!(watchdog.active() && !watchdog.valid());
        assert!(serde_json::from_str::<StreamRecovery>(r#"{"enabled":true,"x":1}"#).is_err());
    }
}
