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

use crate::messages_client_translation as messages;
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
}

/// What the request seam needs to know about the attempt's account.
#[derive(Clone, Copy, Default)]
pub(crate) struct HubTarget {
    /// The account honours OpenAI-format `cache_control` breakpoints.
    pub(crate) preserve_cache_control: bool,
    /// The chat body is translated on for a Responses account.
    pub(crate) responses_target: bool,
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
    pub(crate) fn request(self, body: &Value, model: &str, target: HubTarget) -> Option<Value> {
        match self {
            Self::None => None,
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
                if stream {
                    chat["stream_options"] = json!({ "include_usage": true });
                }
                Some(chat)
            }
        }
    }

    /// The answer seams of this translator for the client request `body`.
    pub(crate) fn answer(self, body: &Value) -> Option<ClientAnswer> {
        match self {
            Self::None => None,
            Self::Messages => Some(ClientAnswer::Messages {
                thinking: messages::requested_thinking(body),
            }),
        }
    }
}

/// The answer seams of the answering attempt, with what they need from the
/// client request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClientAnswer {
    Messages {
        /// The client asked for thinking blocks.
        thinking: bool,
    },
}

/// A chat completion the client translator cannot turn into the client's form.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UntranslatableAnswer;

/// Seam 3: the client stream of one answer, fed the chat chunks in order.
pub(crate) trait ClientStream {
    /// One chat chunk, as the SSE frames it produces.
    fn push(&mut self, chunk: &Value) -> Vec<String>;
    /// A failure event the chat stream carried instead of a chunk.
    fn fail(&mut self, error: &Value) -> Vec<String>;
    /// The end of the chat stream: the frames still held back.
    fn finish(&mut self) -> Vec<String>;
}

impl ClientAnswer {
    /// Seam 2: the chat completion `chat` as the client's whole answer.
    pub(crate) fn response(&self, chat: &Value) -> Result<Value, UntranslatableAnswer> {
        match self {
            Self::Messages { thinking } => {
                messages::chat_response_to_message(chat, &[], Some(*thinking), messages::now_ms())
                    .map_err(|_| UntranslatableAnswer)
            }
        }
    }

    /// Seam 3: a new client stream for one answer.
    pub(crate) fn stream(&self) -> Box<dyn ClientStream + Send> {
        match self {
            Self::Messages { thinking } => Box::new(MessagesClientStream(
                messages::MessagesStream::new(Some(*thinking), Vec::new()),
            )),
        }
    }

    /// The error body of the client's protocol.
    fn error(&self, message: &str) -> Value {
        match self {
            Self::Messages { .. } => json!({
                "type": "error",
                "error": { "type": "api_error", "message": message },
            }),
        }
    }
}

struct MessagesClientStream(messages::MessagesStream);

fn frames(events: Vec<Value>) -> Vec<String> {
    events.iter().map(messages::sse_frame).collect()
}

impl ClientStream for MessagesClientStream {
    fn push(&mut self, chunk: &Value) -> Vec<String> {
        frames(self.0.push(Some(chunk)))
    }

    fn fail(&mut self, error: &Value) -> Vec<String> {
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
        frames(self.0.finish())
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
            out.push_str(&self.end());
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
        let state = (body.into_data_stream(), StreamPump::new(answer.stream()));
        let translated = futures_util::stream::unfold(state, |(mut chat, mut pump)| async move {
            loop {
                if pump.ended {
                    return None;
                }
                let frames = match chat.next().await {
                    Some(Ok(bytes)) => pump.feed(&bytes),
                    Some(Err(error)) => {
                        pump.ended = true;
                        return Some((Err(error), (chat, pump)));
                    }
                    None => pump.end(),
                };
                if !frames.is_empty() {
                    return Some((Ok::<_, axum::Error>(Bytes::from(frames)), (chat, pump)));
                }
            }
        });
        return Response::from_parts(parts, Body::from_stream(translated));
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
        assert!(ClientTranslator::None.answer(&body).is_none());
        assert_eq!(
            ClientTranslator::Messages.answer(&json!({ "thinking": { "type": "enabled" } })),
            Some(ClientAnswer::Messages { thinking: true })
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
        let answer = slot(Some(ClientAnswer::Messages { thinking: false }));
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
        let answer = slot(Some(ClientAnswer::Messages { thinking: false }));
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
        let answer = slot(Some(ClientAnswer::Messages { thinking: false }));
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
        let answer = slot(Some(ClientAnswer::Messages { thinking: false }));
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
        let mut pump = StreamPump::new(ClientAnswer::Messages { thinking: false }.stream());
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
}
