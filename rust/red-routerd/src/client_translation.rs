//! The client translator of an attempt.
//!
//! The legacy translator hub (`open-sse/translator`) serves a client of any
//! format from an account of any format by pivoting on the OpenAI chat form:
//! the client request becomes a chat request, the chat request is translated
//! for the account, and the answer comes back the same way.
//!
//! The native attempt path already serves the OpenAI chat client from every
//! conversational account (`combo_protocols::translation`: the attempt
//! protocol `OpenAi`, `OpenAiToResponses`, `OpenAiToAntigravity` or
//! `OpenAiToGemini`). A client of another protocol reuses that path: its
//! attempt keeps the protocol the chat client would use for the account, and a
//! [`ClientTranslator`], chosen from the client protocol and that attempt
//! protocol, wraps it at three seams:
//!
//! 1. the request: [`ClientTranslator::request`] turns the client body into
//!    the chat body the attempt translates from;
//! 2. the whole answer: [`ClientAnswer::response`] turns the chat completion
//!    back into the client's answer;
//! 3. the stream: [`ClientAnswer::stream`] turns the chat chunks back into
//!    the client's stream events.
//!
//! An account that speaks the client's own protocol keeps
//! [`ClientTranslator::None`] and its untranslated passthrough.
//!
//! An OpenAI Responses client (the Codex CLI, for one) is served the same
//! way: its request becomes a chat request (`responses_client_translation`),
//! and the chat answer becomes a Responses object or the Responses stream
//! events (`responses_client_stream`). Its translator refuses the requests
//! the chat form cannot carry ([`ClientTranslator::refusal`]), and its stream
//! tells a `[DONE]` from a bare end and reports a broken chat stream in its
//! own terminal event ([`ClientStream::done`], [`ClientStream::abort`]).
//!
//! The attempts answer in the chat form and name the [`ClientAnswer`] of the
//! answering attempt; [`translate_answer`] applies seams 2 and 3 to that
//! answer before anything outside the attempts sees it, so the response cache,
//! the memory and skill hooks, the plugins and the request log all read the
//! client's own form.
use axum::{
    body::{Body, Bytes},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::{self, Instant, MissedTickBehavior};

use crate::messages_client_translation as messages;
use crate::responses_client_stream::{ResponsesClientStream, ResponsesEvent};
use crate::responses_client_translation as responses;
use crate::stream_error_format::StreamFailure;
use crate::ProviderProtocol;

/// The longest whole answer read for translation; a longer one passes as it is.
const MAX_ANSWER_BYTES: usize = 64 << 20;
/// The longest stream event buffered while its end is awaited.
const MAX_EVENT_BYTES: usize = 16 << 20;

/// Which client form an attempt is translated from and back to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ClientTranslator {
    /// The account speaks the client's protocol, or the attempt protocol is
    /// itself the translation (the OpenAI chat client).
    #[default]
    None,
    /// An Anthropic Messages client on an account reached in the chat form.
    Messages,
    /// An OpenAI Responses client on an account reached in the chat form.
    Responses,
    /// Gemini clients using the Chat hub, except for native Gemini accounts.
    Gemini,
}

/// What the request seam needs to know about the attempt's account.
#[derive(Clone, Copy, Default)]
pub(crate) struct HubTarget<'a> {
    /// The account honours OpenAI-format `cache_control` breakpoints.
    pub(crate) preserve_cache_control: bool,
    /// The chat body is translated on for a Responses account.
    pub(crate) responses_target: bool,
    /// The provider id of the account, when it is known.
    pub(crate) provider: Option<&'a str>,
    /// The client is GitHub Copilot (legacy `isCopilotClient`).
    pub(crate) copilot_client: bool,
    /// Gemini streaming is selected by the route action, never by caller JSON.
    pub(crate) gemini_stream: bool,
}

/// A client request its translator refuses: the chat form cannot carry it
/// (legacy `unsupportedFeature`, answered 400 `unsupported_feature`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ClientRefusal {
    message: String,
}

impl IntoResponse for ClientRefusal {
    fn into_response(self) -> Response {
        let status = responses::UnsupportedFeature::STATUS;
        let kind = responses::UnsupportedFeature::ERROR_TYPE;
        let body = crate::public_error::build_error_body(
            status,
            &self.message,
            None,
            &crate::public_error::Classification {
                error_type: Some(kind),
                code: Some(kind),
                ..crate::public_error::Classification::default()
            },
        );
        (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            Json(body),
        )
            .into_response()
    }
}

/// The failure of a chat stream that carried no error body of its own.
fn upstream_failure(message: &str) -> StreamFailure {
    StreamFailure {
        status: StatusCode::BAD_GATEWAY.as_u16(),
        message: message.to_owned(),
        code: Some("bad_gateway".to_owned()),
        error_type: Some("server_error".to_owned()),
    }
}

impl ClientTranslator {
    /// The translator of an attempt of `attempt` protocol for a client of
    /// `client` protocol.
    pub(crate) fn for_attempt(client: ProviderProtocol, attempt: ProviderProtocol) -> Self {
        match (client, attempt) {
            (
                ProviderProtocol::Anthropic,
                ProviderProtocol::OpenAi
                | ProviderProtocol::OpenAiToResponses
                | ProviderProtocol::OpenAiToAntigravity
                | ProviderProtocol::OpenAiToGemini,
            ) => Self::Messages,
            // A Responses account keeps the untranslated passthrough.
            (
                ProviderProtocol::OpenAiResponses,
                ProviderProtocol::OpenAi
                | ProviderProtocol::OpenAiToAnthropic
                | ProviderProtocol::OpenAiToAntigravity
                | ProviderProtocol::OpenAiToGemini,
            ) => Self::Responses,
            (
                ProviderProtocol::Gemini,
                ProviderProtocol::OpenAi
                | ProviderProtocol::OpenAiToAnthropic
                | ProviderProtocol::OpenAiToResponses
                | ProviderProtocol::OpenAiToAntigravity,
            ) => Self::Gemini,
            _ => Self::None,
        }
    }

    /// The translator the attempts of a route need, when any of them does:
    /// the request checks that run once before the attempts read the chat
    /// form through it.
    pub(crate) fn for_attempts(
        client: ProviderProtocol,
        attempts: impl IntoIterator<Item = ProviderProtocol>,
    ) -> Self {
        attempts
            .into_iter()
            .map(|attempt| Self::for_attempt(client, attempt))
            .find(|translator| translator.is_active())
            .unwrap_or_default()
    }

    pub(crate) fn is_active(self) -> bool {
        self != Self::None
    }

    /// Seam 1: the client request `body` as the OpenAI chat request for
    /// `model`; `None` when the attempt takes the client body as it is. A
    /// streamed chat request asks for the usage chunk, which the answer seams
    /// and the usage accounting read.
    pub(crate) fn request(self, body: &Value, model: &str, target: HubTarget<'_>) -> Option<Value> {
        match self {
            Self::None => None,
            Self::Gemini => {
                let mut chat =
                    crate::gemini_client_translation::request(body, model, target.gemini_stream)
                        .ok()?;
                if target.gemini_stream {
                    chat["stream_options"] = json!({"include_usage":true});
                }
                Some(chat)
            }
            Self::Responses => {
                let options = responses::RequestOptions {
                    provider: target.provider,
                    // Only a Responses account stores Responses state, and it
                    // keeps the untranslated passthrough.
                    store_enabled: false,
                    preserve_reasoning_content: target.provider.is_some_and(|provider| {
                        crate::reasoning_replay::requires_reasoning_replay(
                            provider,
                            model,
                            crate::reasoning_replay::has_thinking_config(body),
                        )
                    }),
                    copilot_client: target.copilot_client,
                };
                // Without a target model the client's own names the request.
                let named = if model.is_empty() {
                    Value::Null
                } else {
                    json!(model)
                };
                let mut chat = responses::responses_to_chat_request(&named, body, &options)
                    .ok()?
                    .body;
                let record = chat.as_object_mut()?;
                responses::chat_token_field(record);
                if !model.is_empty() {
                    record.insert("model".to_owned(), named);
                }
                if record.get("stream") == Some(&Value::Bool(true)) {
                    match record
                        .get_mut("stream_options")
                        .and_then(Value::as_object_mut)
                    {
                        Some(stream_options) => {
                            stream_options.insert("include_usage".to_owned(), json!(true));
                        }
                        None => {
                            record.insert(
                                "stream_options".to_owned(),
                                json!({ "include_usage": true }),
                            );
                        }
                    }
                }
                Some(chat)
            }
            Self::Messages => {
                let stream = body.get("stream").and_then(Value::as_bool) == Some(true);
                let mut chat = messages::request_to_chat(
                    model,
                    body,
                    stream,
                    messages::RequestOptions {
                        preserve_cache_control: target.preserve_cache_control,
                        ensure_user_turn: false,
                        responses_target: target.responses_target,
                    },
                );
                messages::normalize_tool_names(&mut chat, target.provider);
                if stream {
                    chat["stream_options"] = json!({ "include_usage": true });
                }
                Some(chat)
            }
        }
    }

    /// Why the client request `body` has no chat form, when this translator
    /// refuses it: no client-translated attempt can carry the request.
    pub(crate) fn refusal(self, body: &Value) -> Option<ClientRefusal> {
        match self {
            Self::None | Self::Messages => None,
            Self::Gemini => crate::gemini_client_translation::request(body, "", false)
                .err()
                .map(|_| ClientRefusal {
                    message: "Unsupported Gemini request for Chat translation".to_owned(),
                }),
            Self::Responses => responses::responses_to_chat_request(
                &Value::Null,
                body,
                &responses::RequestOptions::default(),
            )
            .err()
            .map(|unsupported| ClientRefusal {
                message: unsupported.message,
            }),
        }
    }

    /// The answer seams of this translator for the client request `body`.
    pub(crate) fn answer(self, body: Value, provider: Option<&str>) -> Option<ClientAnswer> {
        match self {
            Self::None => None,
            // The request translation names the namespace tools the answer
            // restores; a refused request never reaches an answer.
            Self::Responses => Some(ClientAnswer::Responses {
                context: responses::responses_to_chat_request(
                    &Value::Null,
                    &body,
                    &responses::RequestOptions::default(),
                )
                .map_or_else(
                    |_| responses::ResponseContext::for_request(&body),
                    |request| request.response,
                ),
            }),
            Self::Gemini => Some(ClientAnswer::Gemini {
                model: body["model"].as_str().unwrap_or_default().to_owned(),
            }),
            Self::Messages => Some(ClientAnswer::Messages {
                thinking: messages::requested_thinking(&body),
                aliases: messages::request_tool_names(&body, provider),
                estimate: messages::EstimateSource::from_request(body),
            }),
        }
    }
}

/// The answer seams of the answering attempt, with what they need from the
/// client request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClientAnswer {
    Gemini {
        model: String,
    },
    Messages {
        /// The client asked for thinking blocks.
        thinking: bool,
        /// Only the provider that answered may have rewritten these names.
        aliases: Vec<(String, String)>,
        estimate: Option<messages::EstimateSource>,
    },
    Responses {
        /// The tools and the choice count of the request the answer restores.
        context: responses::ResponseContext,
    },
}

/// A chat completion the client translator cannot turn into the client's form.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UntranslatableAnswer;

/// Seam 3: the client stream of one answer, fed the chat chunks in order.
pub(crate) trait ClientStream {
    /// Some translators send their terminal event before upstream EOF.
    fn is_complete(&self) -> bool {
        false
    }

    /// One chat chunk, as the SSE frames it produces.
    fn push(&mut self, chunk: &Value) -> Vec<String>;
    /// A failure event the chat stream carried instead of a chunk.
    fn fail(&mut self, error: &Value) -> Vec<String>;
    /// The end of the chat stream: the frames still held back.
    fn finish(&mut self) -> Vec<String>;
    /// The `[DONE]` sentinel of the chat stream, an end on purpose. A client
    /// stream that does not tell it from a bare end takes `finish`.
    fn done(&mut self) -> Vec<String> {
        self.finish()
    }
    /// The chat stream broke before its end: the frames the client stream
    /// closes with. With none, the client stream is cut with the same error.
    fn abort(&mut self) -> Vec<String> {
        Vec::new()
    }
}

impl ClientAnswer {
    /// Seam 2: the chat completion `chat` as the client's whole answer.
    pub(crate) fn response(&self, chat: &Value) -> Result<Value, UntranslatableAnswer> {
        match self {
            Self::Messages {
                thinking, aliases, ..
            } => messages::chat_response_to_message(
                chat,
                aliases,
                Some(*thinking),
                messages::now_ms(),
            )
            .map_err(|_| UntranslatableAnswer),
            Self::Responses { context } => {
                responses::chat_completion_to_response(chat, context).ok_or(UntranslatableAnswer)
            }
            Self::Gemini { model } => crate::gemini_client_translation::response(chat, model),
        }
    }

    /// Seam 3: a new client stream for one answer.
    pub(crate) fn stream(&self) -> Box<dyn ClientStream + Send> {
        match self {
            Self::Messages {
                thinking,
                aliases,
                estimate,
            } => Box::new(MessagesClientStream {
                translator: messages::MessagesStream::new(Some(*thinking), aliases.clone()),
                delivery: messages::Delivery::new(estimate.clone()),
            }),
            Self::Responses { context } => {
                Box::new(ResponsesFrames(ResponsesClientStream::new(context.clone())))
            }
            Self::Gemini { model } => {
                Box::new(crate::gemini_client_translation::GeminiStream::new(model))
            }
        }
    }

    /// The error body of the client's protocol.
    fn error(&self, message: &str) -> Value {
        match self {
            Self::Messages { .. } => json!({
                "type": "error",
                "error": { "type": "api_error", "message": message },
            }),
            Self::Gemini { .. } => {
                json!({"error":{"message":message,"code":502,"status":"UNAVAILABLE"}})
            }
            Self::Responses { .. } => crate::public_error::build_error_body(
                StatusCode::BAD_GATEWAY.as_u16(),
                message,
                None,
                &crate::public_error::Classification::default(),
            ),
        }
    }
}

struct MessagesClientStream {
    translator: messages::MessagesStream,
    delivery: messages::Delivery,
}

fn frames(events: Vec<Value>) -> Vec<String> {
    events.iter().map(messages::sse_frame).collect()
}

impl ClientStream for MessagesClientStream {
    fn push(&mut self, chunk: &Value) -> Vec<String> {
        if self.delivery.terminal() {
            return Vec::new();
        }
        self.delivery.observe(chunk);
        frames(
            self.delivery
                .events(self.translator.push(Some(chunk)), false),
        )
    }

    fn fail(&mut self, error: &Value) -> Vec<String> {
        if self.delivery.terminal() {
            return Vec::new();
        }
        self.delivery.terminate();
        let text = |key: &str| error.get(key).and_then(Value::as_str);
        frames(vec![json!({
            "type": "error",
            "error": {
                "type": text("type").unwrap_or("api_error"),
                "message": text("message").unwrap_or("Upstream stream failed"),
            },
        })])
    }

    fn finish(&mut self) -> Vec<String> {
        frames(self.delivery.events(self.translator.finish(), true))
    }
}

/// The Responses events of one answer, each framed as `event:` and `data:`.
/// A Responses stream ends with its terminal event, never with `[DONE]`.
struct ResponsesFrames(ResponsesClientStream);

fn response_frames(events: Vec<ResponsesEvent>) -> Vec<String> {
    events
        .iter()
        .map(|event| format!("event: {}\ndata: {}\n\n", event.event, event.data))
        .collect()
}

impl ClientStream for ResponsesFrames {
    fn is_complete(&self) -> bool {
        self.0.is_complete()
    }

    fn push(&mut self, chunk: &Value) -> Vec<String> {
        response_frames(self.0.push(chunk))
    }

    /// The failure is reported by the terminal event (`response.failed`)
    /// once the chat stream ends.
    fn fail(&mut self, error: &Value) -> Vec<String> {
        if error.is_object() || error.is_array() {
            return response_frames(self.0.push(&json!({ "error": error })));
        }
        self.0.fail(upstream_failure(
            error.as_str().unwrap_or("Upstream stream failed"),
        ));
        Vec::new()
    }

    /// A stream that ends with neither a finish reason nor `[DONE]` failed.
    fn finish(&mut self) -> Vec<String> {
        response_frames(self.0.finish())
    }

    fn done(&mut self) -> Vec<String> {
        response_frames(self.0.done())
    }

    fn abort(&mut self) -> Vec<String> {
        self.0.fail(upstream_failure("Upstream stream failed"));
        response_frames(self.0.finish())
    }
}

/// The chat SSE of an answer, read event by event into a client stream.
struct StreamPump {
    stream: Box<dyn ClientStream + Send>,
    buffer: Vec<u8>,
    ended: bool,
}

/// Where the first complete SSE event of `buffer` ends, and where the next
/// one starts.
fn event_end(buffer: &[u8]) -> Option<(usize, usize)> {
    let position = |needle: &[u8]| {
        buffer
            .windows(needle.len())
            .position(|window| window == needle)
            .map(|start| (start, start + needle.len()))
    };
    match (position(b"\n\n"), position(b"\r\n\r\n")) {
        (Some(unix), Some(dos)) => Some(if dos.0 < unix.0 { dos } else { unix }),
        (unix, dos) => unix.or(dos),
    }
}

impl StreamPump {
    fn new(stream: Box<dyn ClientStream + Send>) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
            ended: false,
        }
    }

    /// The frames of every complete event received so far.
    fn feed(&mut self, bytes: &[u8]) -> String {
        self.buffer.extend_from_slice(bytes);
        let mut out = String::new();
        while let Some((end, next)) = event_end(&self.buffer) {
            let event: Vec<u8> = self.buffer.drain(..next).take(end).collect();
            self.event(&event, &mut out);
        }
        if self.buffer.len() > MAX_EVENT_BYTES {
            self.buffer.clear();
        }
        out
    }

    fn event(&mut self, event: &[u8], out: &mut String) {
        let Ok(event) = std::str::from_utf8(event) else {
            return;
        };
        let data = event
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() || self.ended {
            return;
        }
        if data.trim() == "[DONE]" {
            out.push_str(&self.sentinel());
            return;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(&data) else {
            return;
        };
        let frames = match chunk
            .get("error")
            .filter(|_| chunk.get("choices").is_none())
        {
            Some(error) => self.stream.fail(error),
            None => self.stream.push(&chunk),
        };
        out.extend(frames);
    }

    /// The end of the chat stream, once.
    fn end(&mut self) -> String {
        if std::mem::replace(&mut self.ended, true) {
            return String::new();
        }
        self.stream.finish().concat()
    }

    /// The `[DONE]` sentinel of the chat stream, once.
    fn sentinel(&mut self) -> String {
        if std::mem::replace(&mut self.ended, true) {
            return String::new();
        }
        self.stream.done().concat()
    }

    /// The chat stream broke: the frames the client stream closes with.
    fn abort(&mut self) -> String {
        if std::mem::replace(&mut self.ended, true) {
            return String::new();
        }
        self.stream.abort().concat()
    }
}

fn media_type(response: &Response) -> String {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|media| media.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Legacy runtimeTimeouts.readTimeoutMs(allowZero: true). The Responses
/// keepalive is independent of the generic OMNIROUTE_SSE_COMMENTS toggle.
fn responses_heartbeat_period(raw: Option<&str>) -> Option<Duration> {
    let millis = raw
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map_or(15_000, |value| value.floor() as u64);
    (millis > 0).then(|| Duration::from_millis(millis))
}

/// Emit the legacy OPENAI_RESPONSES_KEEPALIVE_FRAME between client events.
/// This is downstream of accounting. No invented response id, usage, sequence
/// number or progress event. The body owns both the timer and the chat source:
/// a slow reader queues no ticks, and a disconnect drops them together.
fn translated_stream(body: Body, answer: &ClientAnswer, interval: Option<&str>) -> Body {
    let heartbeat = match answer {
        ClientAnswer::Responses { .. } => responses_heartbeat_period(interval).and_then(|period| {
            let mut timer = time::interval_at(Instant::now().checked_add(period)?, period);
            timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
            Some(timer)
        }),
        ClientAnswer::Messages { .. } | ClientAnswer::Gemini { .. } => None,
    };
    let state = (
        body.into_data_stream(),
        StreamPump::new(answer.stream()),
        heartbeat,
    );
    Body::from_stream(futures_util::stream::unfold(
        state,
        |(mut chat, mut pump, mut heartbeat)| async move {
            let result = loop {
                if pump.ended {
                    return None;
                }
                let next = if let Some(timer) = &mut heartbeat {
                    tokio::select! {
                        biased;
                        chunk = chat.next() => chunk,
                        _ = timer.tick() => break Ok(Bytes::from_static(b": keepalive\n\n")),
                    }
                } else {
                    chat.next().await
                };
                let frames = match next {
                    Some(Ok(bytes)) => pump.feed(&bytes),
                    Some(Err(error)) => {
                        // A client stream that reports the failure itself
                        // ends with its own terminal event; any other is cut.
                        let frames = pump.abort();
                        if frames.is_empty() {
                            break Err(error);
                        }
                        frames
                    }
                    None => pump.end(),
                };
                // A trailing usage frame can complete a response before the
                // chat sentinel. Still drain the chat source as before.
                if heartbeat.is_some() && pump.stream.is_complete() {
                    heartbeat = None;
                }
                if !frames.is_empty() {
                    break Ok(Bytes::from(frames));
                }
            };
            Some((result, (chat, pump, heartbeat)))
        },
    ))
}

/// Seams 2 and 3 on the answer of the attempts: a successful chat completion
/// or chat stream of a client-translated attempt becomes the client's answer.
/// Any other answer (a failure, an answer no translated attempt gave) passes
/// as it is.
pub(crate) async fn translate_answer(
    response: Response,
    slot: &std::sync::Mutex<Option<ClientAnswer>>,
) -> Response {
    let Some(answer) = slot.lock().ok().and_then(|mut slot| slot.take()) else {
        return response;
    };
    if response.status() != StatusCode::OK {
        return response;
    }
    // Owned, so no borrow of the (not `Sync`) response lives across an await.
    let media = media_type(&response);
    let (mut parts, body) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    if media == "text/event-stream" {
        let interval = std::env::var("SSE_HEARTBEAT_INTERVAL_MS").ok();
        return Response::from_parts(parts, translated_stream(body, &answer, interval.as_deref()));
    }
    if media != "application/json" {
        return Response::from_parts(parts, body);
    }
    let mut chat = body.into_data_stream();
    let mut buffered = Vec::new();
    while let Some(chunk) = chat.next().await {
        match chunk {
            Ok(chunk) if buffered.len() + chunk.len() <= MAX_ANSWER_BYTES => {
                buffered.extend_from_slice(&chunk);
            }
            _ => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(answer.error("Upstream answer could not be read")),
                )
                    .into_response();
            }
        }
    }
    let translated = serde_json::from_slice::<Value>(&buffered)
        .map_err(|_| UntranslatableAnswer)
        .and_then(|chat| answer.response(&chat))
        .and_then(|value| serde_json::to_vec(&value).map_err(|_| UntranslatableAnswer));
    match translated {
        Ok(body) => Response::from_parts(parts, Body::from(body)),
        Err(UntranslatableAnswer) => (
            StatusCode::BAD_GATEWAY,
            Json(answer.error("Upstream answer could not be translated")),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat_sse(chunks: &[Value]) -> String {
        let mut text: String = chunks
            .iter()
            .map(|chunk| format!("data: {chunk}\n\n"))
            .collect();
        text.push_str("data: [DONE]\n\n");
        text
    }

    fn slot(answer: Option<ClientAnswer>) -> std::sync::Mutex<Option<ClientAnswer>> {
        std::sync::Mutex::new(answer)
    }

    async fn body_text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[test]
    fn gemini_action_controls_streaming_and_preserves_native_fallback() {
        use ProviderProtocol::*;
        let body = json!({"contents":[{"parts":[{"text":"hi"}]}],"stream":true});
        assert_eq!(
            ClientTranslator::for_attempt(Gemini, Gemini),
            ClientTranslator::None
        );
        for target in [
            OpenAi,
            OpenAiToAnthropic,
            OpenAiToResponses,
            OpenAiToAntigravity,
        ] {
            let translator = ClientTranslator::for_attempt(Gemini, target);
            assert_eq!(translator, ClientTranslator::Gemini);
            for stream in [false, true] {
                let chat = translator
                    .request(
                        &body,
                        "target",
                        HubTarget {
                            gemini_stream: stream,
                            ..HubTarget::default()
                        },
                    )
                    .unwrap();
                assert_eq!(chat["stream"], stream);
                assert_eq!(chat["model"], "target");
                assert_eq!(chat["stream_options"]["include_usage"] == true, stream);
            }
        }
        let native_only = json!({"contents":[{"parts":[{"text":"hi"}]}],"cachedContent":"cache"});
        assert!(ClientTranslator::Gemini.refusal(&native_only).is_some());
        assert!(ClientTranslator::None.refusal(&native_only).is_none());
    }

    #[test]
    fn the_translator_follows_the_client_and_the_attempt_protocol() {
        use ProviderProtocol::*;
        for attempt in [
            OpenAi,
            OpenAiToResponses,
            OpenAiToAntigravity,
            OpenAiToGemini,
        ] {
            assert_eq!(
                ClientTranslator::for_attempt(Anthropic, attempt),
                ClientTranslator::Messages
            );
            assert_eq!(
                ClientTranslator::for_attempt(OpenAi, attempt),
                ClientTranslator::None
            );
        }
        // An Anthropic account keeps the untranslated passthrough.
        assert_eq!(
            ClientTranslator::for_attempt(Anthropic, Anthropic),
            ClientTranslator::None
        );
        assert_eq!(
            ClientTranslator::for_attempts(Anthropic, [Anthropic, OpenAiToGemini]),
            ClientTranslator::Messages
        );
        assert_eq!(
            ClientTranslator::for_attempts(Anthropic, [Anthropic]),
            ClientTranslator::None
        );
        assert!(!ClientTranslator::None.is_active());
    }

    #[test]
    fn the_request_seam_builds_the_chat_body() {
        let body = json!({
            "model": "claude-x",
            "max_tokens": 64,
            "stream": true,
            "system": "be brief",
            "messages": [{ "role": "user", "content": "hi" }],
        });
        let chat = ClientTranslator::Messages
            .request(&body, "gpt-x", HubTarget::default())
            .unwrap();
        assert_eq!(chat["model"], "gpt-x");
        assert_eq!(chat["stream"], true);
        assert_eq!(chat["stream_options"]["include_usage"], true);
        assert_eq!(chat["messages"][0]["role"], "system");
        assert_eq!(chat["messages"][1]["content"], "hi");
        let whole = ClientTranslator::Messages
            .request(&json!({ "messages": [] }), "gpt-x", HubTarget::default())
            .unwrap();
        assert!(whole.get("stream_options").is_none());
        assert!(ClientTranslator::None
            .request(&body, "gpt-x", HubTarget::default())
            .is_none());
        assert!(ClientTranslator::None.answer(body, None).is_none());
        assert_eq!(
            ClientTranslator::Messages.answer(json!({ "thinking": { "type": "enabled" } }), None),
            Some(ClientAnswer::Messages {
                thinking: true,
                aliases: Vec::new(),
                estimate: None,
            })
        );
    }

    fn messages_answer() -> ClientAnswer {
        ClientTranslator::Messages.answer(json!({}), None).unwrap()
    }

    #[test]
    fn messages_delivery_matches_stream_layer_usage_and_empty_guards() {
        let oracle: Value =
            serde_json::from_str(include_str!("messages_client_translation_oracle.json")).unwrap();
        for case in oracle["delivery"].as_array().unwrap() {
            let answer = ClientTranslator::Messages
                .answer(case["body"].clone(), Some("openai"))
                .unwrap();
            assert!(!format!("{answer:?}").contains("hiThere"));
            let mut stream = answer.stream();
            let mut output = String::new();
            for chunk in case["chunks"].as_array().unwrap() {
                output.extend(stream.push(chunk));
            }
            output.extend(stream.finish());
            let actual: Vec<Value> = output
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(Value::Array(actual), case["events"], "{}", case["name"]);
            assert!(stream.finish().is_empty());
        }
    }

    #[test]
    fn messages_does_not_turn_an_upstream_error_into_an_empty_success_or_second_error() {
        let mut pump = StreamPump::new(messages_answer().stream());
        let start = pump.feed(b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n");
        assert!(start.contains("event: message_start"));
        let end =
            pump.feed(b"data: {\"error\":{\"message\":\"upstream busy\"}}\n\ndata: [DONE]\n\n");
        assert_eq!(end.matches("event: error").count(), 1);
        assert!(end.contains("upstream busy"));
        assert!(!end.contains("message_stop"));
        assert!(pump.end().is_empty());
    }

    #[test]
    fn messages_names_follow_the_answering_attempt_in_json_and_sse() {
        let translator = ClientTranslator::Messages;
        let request = json!({"tools":[{"name":"internal.lookup"}]});
        let chat = translator
            .request(
                &request,
                "model",
                HubTarget {
                    provider: Some("nvidia"),
                    ..HubTarget::default()
                },
            )
            .unwrap();
        let name = &chat["tools"][0]["function"]["name"];
        assert_eq!(name, "internal_lookup_8790218d0756");
        let call = json!({"id":"call_1","index":0,"function":{"name":name,"arguments":"{}"}});
        let completion = json!({"choices":[{"message":{"content":"hello","tool_calls":[call]},"finish_reason":"tool_calls"}]});
        let answer = translator.answer(request.clone(), Some("nvidia")).unwrap();
        let message = answer.response(&completion).unwrap();
        assert_eq!(message["content"][1]["name"], "internal.lookup");
        let mut stream = answer.stream();
        let frames = stream
            .push(&json!({"choices":[{"delta":{"tool_calls":[call]}}]}))
            .concat();
        assert!(frames.contains(r#""name":"internal.lookup""#), "{frames}");
        // A fallback that used the original wire name cannot inherit NVIDIA's aliases.
        let direct = translator.answer(request, Some("openai")).unwrap();
        assert_eq!(
            direct.response(&completion).unwrap()["content"][1]["name"],
            *name
        );
    }

    #[tokio::test]
    async fn a_whole_chat_answer_becomes_a_message() {
        let chat = json!({
            "id": "chatcmpl-1", "object": "chat.completion", "model": "gpt-x",
            "choices": [{ "message": { "content": "hello" }, "finish_reason": "length" }],
            "usage": { "prompt_tokens": 7, "completion_tokens": 2 },
        });
        let response = Json(chat).into_response();
        let answer = slot(Some(messages_answer()));
        let translated = translate_answer(response, &answer).await;
        assert_eq!(translated.status(), StatusCode::OK);
        let message: Value = serde_json::from_str(&body_text(translated).await).unwrap();
        assert_eq!(message["type"], "message");
        assert_eq!(message["content"][0]["text"], "hello");
        assert_eq!(message["stop_reason"], "max_tokens");
        assert_eq!(message["usage"]["input_tokens"], 7);
        // The seams apply once.
        assert!(answer.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn an_answer_without_a_translated_attempt_passes() {
        let chat = json!({ "choices": [{ "message": { "content": "hello" } }] });
        let untouched = translate_answer(Json(chat.clone()).into_response(), &slot(None)).await;
        let value: Value = serde_json::from_str(&body_text(untouched).await).unwrap();
        assert_eq!(value, chat);
        // A failure keeps its own body.
        let failure = (StatusCode::BAD_GATEWAY, Json(json!({ "error": "x" }))).into_response();
        let answer = slot(Some(messages_answer()));
        let passed = translate_answer(failure, &answer).await;
        assert_eq!(passed.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(body_text(passed).await, r#"{"error":"x"}"#);
    }

    #[tokio::test]
    async fn an_untranslatable_answer_is_a_bad_gateway() {
        let chat = json!({
            "choices": [{ "message": { "tool_calls": [
                { "id": "c1", "function": { "name": "f", "arguments": "{broken" } },
            ] } }],
        });
        let answer = slot(Some(messages_answer()));
        let response = translate_answer(Json(chat).into_response(), &answer).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body: Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(body["type"], "error");
    }

    #[tokio::test]
    async fn a_chat_stream_becomes_message_events() {
        let chunk = |delta: Value, finish: Value| {
            json!({
                "id": "chatcmpl-stream01", "model": "gpt-x",
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
            })
        };
        let sse = chat_sse(&[
            chunk(
                json!({ "role": "assistant", "content": "Hel" }),
                Value::Null,
            ),
            chunk(json!({ "content": "lo" }), Value::Null),
            chunk(json!({}), json!("stop")),
            json!({ "id": "chatcmpl-stream01", "choices": [], "usage": { "prompt_tokens": 9, "completion_tokens": 3 } }),
        ]);
        // The chat stream arrives split in the middle of an event.
        let (first, second) = sse.split_at(sse.len() / 2);
        let parts = [first.to_owned(), second.to_owned()];
        let body = Body::from_stream(futures_util::stream::iter(
            parts.map(|part| Ok::<_, std::convert::Infallible>(Bytes::from(part))),
        ));
        let mut response = Response::new(body);
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/event-stream; charset=utf-8"),
        );
        let answer = slot(Some(messages_answer()));
        let text = body_text(translate_answer(response, &answer).await).await;
        let kinds: Vec<&str> = text
            .lines()
            .filter_map(|line| line.strip_prefix("event: "))
            .collect();
        assert_eq!(
            kinds,
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ],
            "{text}"
        );
        assert!(text.contains(r#""text":"Hel""#), "{text}");
        assert!(text.contains(r#""input_tokens":9"#), "{text}");
        assert!(!text.contains("[DONE]"), "{text}");
    }

    #[test]
    fn a_stream_failure_becomes_an_error_event() {
        let mut pump = StreamPump::new(messages_answer().stream());
        let out = pump.feed(
            b"data: {\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\r\n\r\n: ping\n\n",
        );
        assert!(out.starts_with("event: error\n"), "{out}");
        assert!(out.contains(r#""type":"overloaded_error""#), "{out}");
        assert!(out.contains(r#""message":"busy""#), "{out}");
        // A stream that ends without a finish chunk ends without one.
        assert_eq!(pump.end(), "");
        assert_eq!(pump.end(), "");
    }

    fn responses_request() -> Value {
        json!({
            "model": "codex-combo",
            "stream": true,
            "stream_options": { "include_obfuscation": false },
            "instructions": "be brief",
            "max_output_tokens": 64,
            "store": false,
            "prompt_cache_key": "cache-key",
            "text": { "verbosity": "low" },
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }],
        })
    }

    fn responses_answer() -> std::sync::Mutex<Option<ClientAnswer>> {
        slot(ClientTranslator::Responses.answer(responses_request(), None))
    }

    fn event_stream(text: String) -> Response {
        let mut response = Response::new(Body::from(text));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/event-stream"),
        );
        response
    }

    fn text_chunk(delta: Value, finish: Value) -> Value {
        json!({
            "id": "chatcmpl-stream02", "model": "gpt-x",
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        })
    }

    fn event_names(text: &str) -> Vec<&str> {
        text.lines()
            .filter_map(|line| line.strip_prefix("event: "))
            .collect()
    }

    #[test]
    fn responses_heartbeat_uses_the_legacy_transport_interval() {
        for raw in [None, Some(""), Some("NaN"), Some("-1"), Some("bad")] {
            assert_eq!(
                responses_heartbeat_period(raw),
                Some(Duration::from_secs(15))
            );
        }
        assert_eq!(responses_heartbeat_period(Some(" 0 ")), None);
        assert_eq!(responses_heartbeat_period(Some("0.9")), None);
        assert_eq!(
            responses_heartbeat_period(Some(" 21.9 ")),
            Some(Duration::from_millis(21))
        );
    }

    fn chat_pipe() -> (tokio::sync::mpsc::Sender<Bytes>, Body) {
        let (send, receive) = tokio::sync::mpsc::channel::<Bytes>(1);
        let source = futures_util::stream::unfold(receive, |mut receiver| async move {
            let frame = receiver.recv().await?;
            Some((Ok::<_, std::convert::Infallible>(frame), receiver))
        });
        (send, Body::from_stream(source))
    }

    #[tokio::test]
    async fn responses_heartbeat_preserves_split_frames_usage_and_terminal_order() {
        let answer = responses_answer().into_inner().unwrap().unwrap();
        let (send, body) = chat_pipe();
        let mut data = translated_stream(body, &answer, Some("5")).into_data_stream();
        let first = format!(
            "data: {}\n\n",
            text_chunk(json!({"content":"Olá"}), Value::Null)
        );
        let (left, right) = first.split_at(15);
        send.send(Bytes::copy_from_slice(left.as_bytes()))
            .await
            .unwrap();
        let beat = time::timeout(Duration::from_secs(5), data.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(&beat[..], b": keepalive\n\n");
        // Upstream comments cannot create extra client events. A real frame
        // already available wins over a delayed timer tick.
        send.send(Bytes::from(format!(
            "{right}: ping\n\ndata: {}\n\n",
            text_chunk(json!({}), json!("stop"))
        )))
        .await
        .unwrap();
        let opened = data.next().await.unwrap().unwrap();
        let opened = std::str::from_utf8(&opened).unwrap();
        assert_eq!(event_names(opened)[0], "response.created");
        assert!(opened.contains(r#""sequence_number":1"#));
        assert!(opened.contains(r#""delta":"Olá""#));
        assert!(!opened.contains("response.completed"));
        let beat = time::timeout(Duration::from_secs(5), data.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(&beat[..], b": keepalive\n\n");
        send.send(Bytes::from_static(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":3,\"total_tokens\":12}}\n\n")).await.unwrap();
        let terminal = data.next().await.unwrap().unwrap();
        let terminal = std::str::from_utf8(&terminal).unwrap();
        assert_eq!(event_names(terminal), ["response.completed"]);
        assert!(terminal.contains(r#""input_tokens":9"#));
        assert!(terminal.contains(r#""output_tokens":3"#));
        // Usage can precede the chat sentinel by arbitrarily many ticks.
        assert!(time::timeout(Duration::from_millis(30), data.next())
            .await
            .is_err());
        send.send(Bytes::from_static(b"data: [DONE]\n\ndata: [DONE]\n\n"))
            .await
            .unwrap();
        assert!(data.next().await.is_none());
    }

    #[tokio::test]
    async fn responses_heartbeat_respects_backpressure_disconnect_and_protocol() {
        let responses = responses_answer().into_inner().unwrap().unwrap();
        for (answer, interval) in [(&responses, "0"), (&messages_answer(), "5")] {
            let (send, body) = chat_pipe();
            let mut data = translated_stream(body, answer, Some(interval)).into_data_stream();
            assert!(time::timeout(Duration::from_millis(30), data.next())
                .await
                .is_err());
            drop(data);
            assert!(send.is_closed());
        }

        let (send, body) = chat_pipe();
        let mut data = translated_stream(body, &responses, Some("5")).into_data_stream();
        send.send(Bytes::from_static(b": ping\n\n")).await.unwrap();
        time::sleep(Duration::from_millis(20)).await;
        assert_eq!(send.capacity(), 0, "no pulling without client demand");
        let beat = data.next().await.unwrap().unwrap();
        assert_eq!(&beat[..], b": keepalive\n\n");
        drop(data);
        assert!(send.is_closed());
    }

    #[test]
    fn a_responses_client_translates_on_every_account_but_its_own() {
        use ProviderProtocol::*;
        for attempt in [
            OpenAi,
            OpenAiToAnthropic,
            OpenAiToAntigravity,
            OpenAiToGemini,
        ] {
            assert_eq!(
                ClientTranslator::for_attempt(OpenAiResponses, attempt),
                ClientTranslator::Responses
            );
        }
        // A Responses account keeps the untranslated passthrough.
        assert_eq!(
            ClientTranslator::for_attempt(OpenAiResponses, OpenAiResponses),
            ClientTranslator::None
        );
        assert_eq!(
            ClientTranslator::for_attempts(OpenAiResponses, [OpenAiResponses, OpenAiToAnthropic]),
            ClientTranslator::Responses
        );
        assert_eq!(
            ClientTranslator::for_attempts(OpenAiResponses, [OpenAiResponses]),
            ClientTranslator::None
        );
    }

    #[test]
    fn the_responses_request_seam_builds_the_chat_body() {
        let body = responses_request();
        let compatible = HubTarget {
            provider: Some("openai-compatible"),
            ..HubTarget::default()
        };
        let chat = ClientTranslator::Responses
            .request(&body, "gpt-x", compatible)
            .unwrap();
        assert_eq!(chat["model"], "gpt-x");
        assert_eq!(chat["messages"][0]["role"], "system");
        assert_eq!(chat["messages"][0]["content"], "be brief");
        assert_eq!(chat["messages"][1]["role"], "user");
        assert_eq!(chat["max_tokens"], 64);
        assert_eq!(chat["stream"], true);
        // The usage chunk is asked for beside the client's own stream options.
        assert_eq!(chat["stream_options"]["include_usage"], true);
        assert_eq!(chat["stream_options"]["include_obfuscation"], false);
        for dropped in [
            "input",
            "instructions",
            "store",
            "max_output_tokens",
            "text",
            "verbosity",
            "prompt_cache_key",
            "_omnirouteResponsesStore",
        ] {
            assert!(chat.get(dropped).is_none(), "{dropped}: {chat}");
        }
        // An OpenAI destination keeps the cache key and the verbosity.
        let openai = HubTarget {
            provider: Some("openai"),
            ..HubTarget::default()
        };
        let chat = ClientTranslator::Responses
            .request(&body, "gpt-x", openai)
            .unwrap();
        assert_eq!(chat["prompt_cache_key"], "cache-key");
        assert_eq!(chat["verbosity"], "low");
        // Without a target model the client's own stays, and a whole request
        // asks for no usage chunk.
        let whole = ClientTranslator::Responses
            .request(
                &json!({ "model": "codex-combo", "input": "hi" }),
                "",
                HubTarget::default(),
            )
            .unwrap();
        assert_eq!(whole["model"], "codex-combo");
        assert_eq!(whole["messages"][0]["role"], "user");
        assert!(whole.get("stream_options").is_none());
    }

    #[tokio::test]
    async fn a_responses_request_without_a_chat_form_is_refused() {
        let body = json!({
            "model": "codex-combo",
            "input": "hi",
            "tools": [{ "type": "computer_use_preview" }],
        });
        assert!(ClientTranslator::Responses
            .request(&body, "gpt-x", HubTarget::default())
            .is_none());
        let refusal = ClientTranslator::Responses.refusal(&body).unwrap();
        let response = refusal.into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error: Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(error["error"]["type"], "unsupported_feature", "{error}");
        assert_eq!(error["error"]["code"], "unsupported_feature", "{error}");
        assert!(ClientTranslator::Responses
            .refusal(&responses_request())
            .is_none());
        assert!(ClientTranslator::Messages.refusal(&body).is_none());
        assert!(ClientTranslator::None.refusal(&body).is_none());
    }

    #[tokio::test]
    async fn a_whole_chat_answer_becomes_a_response() {
        let chat = json!({
            "id": "chatcmpl-1", "object": "chat.completion", "model": "gpt-x",
            "choices": [{
                "message": { "role": "assistant", "content": "hello" },
                "finish_reason": "stop",
            }],
            "usage": { "prompt_tokens": 7, "completion_tokens": 2, "total_tokens": 9 },
        });
        let translated = translate_answer(Json(chat).into_response(), &responses_answer()).await;
        assert_eq!(translated.status(), StatusCode::OK);
        let response: Value = serde_json::from_str(&body_text(translated).await).unwrap();
        assert_eq!(response["object"], "response", "{response}");
        assert_eq!(response["id"], "resp_chatcmpl-1", "{response}");
        assert_eq!(response["status"], "completed", "{response}");
        assert_eq!(response["output"][0]["type"], "message", "{response}");
        assert_eq!(response["output_text"], "hello", "{response}");
        assert_eq!(response["usage"]["input_tokens"], 7, "{response}");
        assert_eq!(response["usage"]["output_tokens"], 2, "{response}");
        assert!(response.get("choices").is_none(), "{response}");
        // An answer that is no chat completion is a bad gateway, in the
        // OpenAI error shape.
        let unreadable = Json(json!({ "object": "list" })).into_response();
        let response = translate_answer(unreadable, &responses_answer()).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body: Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(body["error"]["type"], "server_error", "{body}");
    }

    #[tokio::test]
    async fn a_chat_stream_becomes_response_events() {
        let sse = chat_sse(&[
            text_chunk(
                json!({ "role": "assistant", "content": "Hel" }),
                Value::Null,
            ),
            text_chunk(json!({ "content": "lo" }), Value::Null),
            text_chunk(json!({}), json!("stop")),
            json!({
                "id": "chatcmpl-stream02", "choices": [],
                "usage": { "prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12 },
            }),
        ]);
        let text = body_text(translate_answer(event_stream(sse), &responses_answer()).await).await;
        let events = event_names(&text);
        assert_eq!(
            events[..2],
            ["response.created", "response.in_progress"],
            "{text}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|name| **name == "response.output_text.delta")
                .count(),
            2,
            "{text}"
        );
        assert_eq!(events.last().copied(), Some("response.completed"), "{text}");
        assert!(text.contains(r#""delta":"Hel""#), "{text}");
        assert!(text.contains(r#""input_tokens":9"#), "{text}");
        assert!(text.contains(r#""sequence_number":1"#), "{text}");
        // A Responses stream ends with its terminal event.
        assert!(!text.contains("[DONE]"), "{text}");
        assert!(!text.contains("chat.completion"), "{text}");
    }

    #[tokio::test]
    async fn a_chat_stream_that_only_stops_fails_the_response() {
        // No finish reason and no sentinel: the upstream stream was cut.
        let cut = format!(
            "data: {}\n\n",
            text_chunk(
                json!({ "role": "assistant", "content": "Hel" }),
                Value::Null
            )
        );
        let text =
            body_text(translate_answer(event_stream(cut.clone()), &responses_answer()).await).await;
        assert_eq!(
            event_names(&text).last().copied(),
            Some("response.failed"),
            "{text}"
        );
        // The sentinel ends it on purpose.
        let ended = format!("{cut}data: [DONE]\n\n");
        let text =
            body_text(translate_answer(event_stream(ended), &responses_answer()).await).await;
        assert_eq!(
            event_names(&text).last().copied(),
            Some("response.completed"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_broken_chat_stream_ends_with_a_failed_response() {
        let first = format!(
            "data: {}\n\n",
            text_chunk(
                json!({ "role": "assistant", "content": "Hel" }),
                Value::Null
            )
        );
        let parts: [Result<Bytes, std::io::Error>; 2] = [
            Ok(Bytes::from(first)),
            Err(std::io::Error::other("connection reset")),
        ];
        let mut response = Response::new(Body::from_stream(futures_util::stream::iter(parts)));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/event-stream"),
        );
        // The client stream closes itself: the body ends without an error.
        let text = body_text(translate_answer(response, &responses_answer()).await).await;
        let events = event_names(&text);
        assert_eq!(events.first().copied(), Some("response.created"), "{text}");
        assert_eq!(events.last().copied(), Some("response.failed"), "{text}");
        assert!(!text.contains("connection reset"), "{text}");
    }

    #[test]
    fn a_responses_stream_failure_waits_for_the_terminal_event() {
        let answer = ClientTranslator::Responses
            .answer(responses_request(), None)
            .unwrap();
        let mut pump = StreamPump::new(answer.stream());
        let opened = pump.feed(
            format!(
                "data: {}\n\n",
                text_chunk(
                    json!({ "role": "assistant", "content": "Hel" }),
                    Value::Null
                )
            )
            .as_bytes(),
        );
        assert!(opened.starts_with("event: response.created\n"), "{opened}");
        let failed = pump.feed(b"data: {\"error\":{\"message\":\"busy\",\"code\":429}}\n\n");
        assert!(!failed.contains("response.failed"), "{failed}");
        let closed = pump.end();
        assert_eq!(
            event_names(&closed).last().copied(),
            Some("response.failed"),
            "{closed}"
        );
        assert_eq!(pump.end(), "");
        assert_eq!(pump.sentinel(), "");
        assert_eq!(pump.abort(), "");
    }
}
