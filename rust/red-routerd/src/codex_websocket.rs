//! The Codex Responses-over-WebSocket transport (legacy
//! `open-sse/executors/codex.ts` with `codexTransport = "websocket"`).
//!
//! A Codex account opted into the WebSocket transport opens
//! `wss://…/codex/responses` with the same identity headers as the HTTP call
//! (minus the hop and handshake headers, plus `Origin: https://chatgpt.com`),
//! sends the shaped body as one `response.create` frame, and relays every frame
//! as a Responses SSE event: `error` and `response.failed` frames become a
//! public `response.failed` (legacy `toCodexResponseFailedEvent` over
//! `projectCodexPublicError`), non-standard `codex.*` frames are dropped
//! (legacy `OMNIROUTE_CODEX_DROP_NONSTANDARD_EVENTS`, on by default), and a
//! terminal event ends the stream with `[DONE]`. A failed connect, a socket
//! error or a close before a terminal event answers a synthetic
//! `response.failed` (`upstream_websocket_connect_failed`,
//! `upstream_websocket_error`, `upstream_websocket_closed`), as the legacy does
//! inside its 200 stream.
//!
//! The upgrade runs through the account's own HTTP client (`reqwest`'s
//! HTTP/1.1 upgrade), so TLS, proxies and the upstream address guards are the
//! same as for the HTTP transport.

use axum::body::Bytes;
use futures_util::{stream, SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use std::time::Duration;
use tokio_tungstenite::tungstenite::{
    handshake::{client::generate_key, derive_accept_key},
    protocol::Role,
    Message,
};

/// Legacy `CODEX_PUBLIC_ERROR_MESSAGE` (before sanitization).
const PUBLIC_MESSAGE: &str = "Codex provider request failed";
const ORIGIN: &str = "https://chatgpt.com";
/// Handshake and hop headers the WebSocket request does not copy (legacy
/// `normalizeCodexWsHeaders`), plus the HTTP body's own framing.
const DROPPED_HEADERS: [&str; 8] = [
    "host",
    "connection",
    "upgrade",
    "sec-websocket-key",
    "sec-websocket-version",
    "sec-websocket-extensions",
    "content-type",
    "content-length",
];

/// Legacy `CODEX_PUBLIC_ERROR_RULES`: the public type of a closed code and
/// the statuses it may carry.
fn rule(code: &str, status: i64) -> Option<&'static str> {
    let (kind, allowed) = match code {
        "browser_stream_inconsistent"
        | "chatgpt_submission_ambiguous"
        | "chatgpt_submitted_turn_failed"
        | "multipart_protocol_violation"
        | "prompt_attachment_integrity"
        | "structured_output_validation_failed" => ("server_error", status == 502),
        "chatgpt_session_expired" | "invalid_api_key" => ("authentication_error", status == 401),
        "chatgpt_subscription_unavailable" | "server_is_overloaded" => {
            ("server_error", status == 503)
        }
        "client_cancelled" | "client_closed_request" => ("invalid_request_error", status == 499),
        "codex_app_server_turn_failed"
        | "upstream_websocket_connect_failed"
        | "upstream_websocket_closed"
        | "upstream_websocket_error" => ("provider_error", status == 502),
        "compaction_control_unavailable"
        | "compaction_handoff_failed"
        | "compaction_source_unavailable" => ("invalid_request_error", status == 409),
        "connector_not_found" => ("connector_error", status == 424),
        "context_length_exceeded" => ("invalid_request_error", matches!(status, 400 | 413)),
        "insufficient_quota" => ("insufficient_quota", status == 429),
        "invalid_output_schema" | "invalid_request_error" => {
            ("invalid_request_error", status == 400)
        }
        "origin_rejected" => ("invalid_request_error", status == 403),
        "permission_denied" | "subscription_required" => ("permission_error", status == 403),
        "rate_limit_exceeded" | "usage_limit_reached" => ("rate_limit_error", status == 429),
        "upstream_server_error" => (
            "server_error",
            (500..=599).contains(&status) && status != 503,
        ),
        _ => return None,
    };
    allowed.then_some(kind)
}

/// Legacy `projectCodexPublicError`: a fixed public message with only closed
/// codes kept (`None` status reads as 502).
pub(crate) fn public_error(status: Option<i64>, code: Option<&str>) -> Value {
    let status = status.unwrap_or(502);
    let message = crate::error_sanitization::sanitize_error_message(PUBLIC_MESSAGE);
    if let Some((code, kind)) = code.and_then(|code| rule(code, status).map(|kind| (code, kind))) {
        return json!({"message": message, "type": kind, "code": code});
    }
    let (kind, code) = match status {
        429 => ("rate_limit_error", "rate_limit_exceeded"),
        401 => ("authentication_error", "invalid_api_key"),
        403 => ("permission_error", "permission_denied"),
        499 => ("invalid_request_error", "client_closed_request"),
        503 => ("server_error", "server_is_overloaded"),
        500.. => ("server_error", "upstream_server_error"),
        _ => ("invalid_request_error", "invalid_request_error"),
    };
    json!({"message": message, "type": kind, "code": code})
}

/// Legacy `toStatusCode`: a 4xx or 5xx number or three-digit string.
fn status_code(value: Option<&Value>) -> Option<i64> {
    let status = match value? {
        Value::Number(number) => number.as_i64()?,
        Value::String(text) => {
            let text = text.trim();
            if text.len() != 3 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            text.parse().ok()?
        }
        _ => return None,
    };
    (400..=599).contains(&status).then_some(status)
}

/// Legacy `looksLikeQuotaOrRateLimit`.
fn looks_like_quota(code: &str, kind: &str, message: &str) -> bool {
    let haystack = format!("{code} {kind} {message}").to_lowercase();
    [
        "usage_limit_reached",
        "rate_limit",
        "rate limit",
        "quota",
        "too many requests",
        "limit has been reached",
        "limit reached",
    ]
    .iter()
    .any(|needle| haystack.contains(needle))
}

/// Legacy `buildSyntheticResponsesFailedEvent`.
fn synthetic_failed(id: Option<&str>, error: Value, failure_id: &str) -> Value {
    json!({
        "type": "response.failed",
        "sequence_number": crate::stream_error_format::SYNTHETIC_RESPONSES_SEQUENCE_NUMBER,
        "response": {
            "id": id.filter(|id| !id.is_empty()).unwrap_or(failure_id),
            "status": "failed",
            "error": error,
        },
    })
}

/// Legacy `toCodexResponseFailedEvent`.
fn failed_event(parsed: &Map<String, Value>, failure_id: &str) -> Value {
    let response = parsed.get("response").and_then(Value::as_object);
    let upstream = response
        .and_then(|response| response.get("error"))
        .and_then(Value::as_object)
        .or_else(|| parsed.get("error").and_then(Value::as_object))
        .unwrap_or(parsed);
    let text = |key: &str| upstream.get(key).and_then(Value::as_str);
    let code = text("code").or(text("type")).unwrap_or("upstream_error");
    let kind = text("type").unwrap_or("");
    let message = text("message")
        .filter(|message| !message.trim().is_empty())
        .unwrap_or("Codex upstream error");
    let explicit = status_code(parsed.get("status_code"))
        .or_else(|| status_code(parsed.get("status")))
        .or_else(|| status_code(response.and_then(|response| response.get("status_code"))))
        .or_else(|| status_code(response.and_then(|response| response.get("status"))))
        .or_else(|| status_code(upstream.get("status_code")))
        .or_else(|| status_code(upstream.get("status")));
    let status = explicit.or_else(|| looks_like_quota(code, kind, message).then_some(429));
    let mut error = public_error(status, Some(code));
    if let (Some(status), Some(object)) = (status, error.as_object_mut()) {
        object.insert("status_code".to_owned(), json!(status));
    }
    synthetic_failed(
        response
            .and_then(|response| response.get("id"))
            .and_then(Value::as_str),
        error,
        failure_id,
    )
}

/// Legacy `codexDropNonstandardEvents`.
fn drop_nonstandard_events() -> bool {
    match std::env::var("OMNIROUTE_CODEX_DROP_NONSTANDARD_EVENTS") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        ),
        Err(_) => true,
    }
}

/// Legacy `encodeResponseSseEvent`: one frame as an SSE event (empty when it
/// is dropped) and whether it ends the response.
fn encode_event(raw: &str, drop_nonstandard: bool, failure_id: &str) -> (String, bool) {
    let mut event = "message".to_owned();
    let mut payload = raw.to_owned();
    let mut terminal = false;
    if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(raw) {
        if let Some(kind) = parsed
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|kind| !kind.is_empty())
        {
            event = kind.to_owned();
            if event == "error" || event == "response.failed" {
                payload = failed_event(&parsed, failure_id).to_string();
                event = "response.failed".to_owned();
            }
            terminal = event == "response.completed" || event == "response.failed";
        }
    }
    if (event.starts_with("codex.") && drop_nonstandard) || payload.trim().is_empty() {
        return (String::new(), terminal);
    }
    (format!("event: {event}\ndata: {payload}\n\n"), terminal)
}

/// A `resp_error_<uuid>` id (legacy `buildSyntheticResponsesFailureId`).
fn failure_id() -> String {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        return "resp_error_unavailable".to_owned();
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!(
        "resp_error_{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// The legacy `failController` frame: a public `response.failed`, then `[DONE]`.
fn failure_frames(code: &str) -> Bytes {
    let event = synthetic_failed(None, public_error(Some(502), Some(code)), &failure_id());
    Bytes::from(format!(
        "event: response.failed\ndata: {event}\n\ndata: [DONE]\n\n"
    ))
}

/// The SSE answer the client receives (always 200, as the legacy stream).
fn sse_response(body: reqwest::Body) -> reqwest::Response {
    let mut response = axum::http::Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    reqwest::Response::from(response)
}

fn failed_response(code: &'static str) -> reqwest::Response {
    let frames = failure_frames(code);
    sse_response(reqwest::Body::wrap_stream(stream::once(async move {
        Ok::<_, std::io::Error>(frames)
    })))
}

/// The legacy `response.create` frame: the shaped body without the HTTP
/// stream fields.
fn create_frame(body: &[u8]) -> Option<String> {
    let mut body = match serde_json::from_slice::<Value>(body).ok()? {
        Value::Object(body) => body,
        _ => return None,
    };
    body.remove("stream");
    body.remove("stream_options");
    body.insert("type".to_owned(), Value::from("response.create"));
    Some(Value::Object(body).to_string())
}

/// Sends the attempt's shaped upstream request over the Codex WebSocket and
/// answers its frames as a Responses event stream.
pub(crate) async fn open(request: reqwest::RequestBuilder, timeout: Duration) -> reqwest::Response {
    let (client, built) = request.build_split();
    let Ok(built) = built else {
        return failed_response("upstream_websocket_connect_failed");
    };
    let Some(frame) = built
        .body()
        .and_then(reqwest::Body::as_bytes)
        .and_then(create_frame)
    else {
        return failed_response("upstream_websocket_connect_failed");
    };
    let key = generate_key();
    let mut upgrade = client.get(built.url().clone());
    for (name, value) in built.headers() {
        if !DROPPED_HEADERS.contains(&name.as_str()) {
            upgrade = upgrade.header(name.clone(), value.clone());
        }
    }
    let upgrade = upgrade
        .header(axum::http::header::CONNECTION, "Upgrade")
        .header(axum::http::header::UPGRADE, "websocket")
        .header(axum::http::header::SEC_WEBSOCKET_VERSION, "13")
        .header(axum::http::header::SEC_WEBSOCKET_KEY, &key)
        .header(axum::http::header::ORIGIN, ORIGIN);
    let socket = async {
        let response = upgrade.send().await.ok()?;
        let accepted = response
            .headers()
            .get(axum::http::header::SEC_WEBSOCKET_ACCEPT)
            .and_then(|value| value.to_str().ok())
            == Some(derive_accept_key(key.as_bytes()).as_str());
        if response.status() != axum::http::StatusCode::SWITCHING_PROTOCOLS || !accepted {
            return None;
        }
        let upgraded = response.upgrade().await.ok()?;
        let mut socket =
            tokio_tungstenite::WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await;
        socket.send(Message::text(frame)).await.ok()?;
        Some(socket)
    };
    let Ok(Some(socket)) = tokio::time::timeout(timeout, socket).await else {
        return failed_response("upstream_websocket_connect_failed");
    };
    let drop_nonstandard = drop_nonstandard_events();
    type Item = Result<Bytes, std::io::Error>;
    let frames = stream::unfold(Some(socket), move |socket| async move {
        let mut socket = socket?;
        loop {
            let raw = match socket.next().await {
                Some(Ok(Message::Text(text))) => text.as_str().to_owned(),
                Some(Ok(Message::Binary(bytes))) => String::from_utf8_lossy(&bytes).into_owned(),
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                Some(Ok(Message::Close(_))) | None => {
                    let item: Item = Ok(failure_frames("upstream_websocket_closed"));
                    return Some((item, None));
                }
                Some(Err(_)) => {
                    let item: Item = Ok(failure_frames("upstream_websocket_error"));
                    return Some((item, None));
                }
            };
            let (sse, terminal) = encode_event(&raw, drop_nonstandard, &failure_id());
            if terminal {
                let _ = socket.close(None).await;
                let done = format!("{sse}data: [DONE]\n\n");
                let item: Item = Ok(Bytes::from(done));
                return Some((item, None));
            }
            if !sse.is_empty() {
                let item: Item = Ok(Bytes::from(sse));
                return Some((item, Some(socket)));
            }
        }
    });
    sse_response(reqwest::Body::wrap_stream(frames))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::ws::{Message as ServerMessage, WebSocketUpgrade};

    /// Outputs of the legacy frame encoding for the same frames
    /// (`codex_websocket_oracle.json`, evaluated with Node from the legacy
    /// sources; the synthetic failure id pinned).
    #[test]
    fn frames_match_the_legacy_encoding() {
        let oracle: Value =
            serde_json::from_str(include_str!("codex_websocket_oracle.json")).unwrap();
        let parsed_frame = |sse: &str| -> (String, Value) {
            let mut lines = sse.lines();
            let event = lines.next().unwrap_or_default().to_owned();
            let data = lines
                .next()
                .unwrap_or_default()
                .trim_start_matches("data: ");
            let data = serde_json::from_str(data).unwrap_or_else(|_| Value::from(data));
            (event, data)
        };
        for case in oracle["encoded"].as_array().unwrap() {
            let (sse, terminal) = encode_event(case[0].as_str().unwrap(), true, "resp_error_fixed");
            let expected = case[1]["sse"].as_str().unwrap();
            assert_eq!(terminal, case[1]["terminal"].as_bool().unwrap(), "{case}");
            assert_eq!(sse.is_empty(), expected.is_empty(), "{case}");
            if !sse.is_empty() {
                assert_eq!(parsed_frame(&sse), parsed_frame(expected), "{case}");
                assert!(sse.ends_with("\n\n"));
            }
        }
        for case in oracle["failures"].as_array().unwrap() {
            let code = case[0].as_str().unwrap();
            assert_eq!(
                synthetic_failed(
                    None,
                    public_error(Some(502), Some(code)),
                    "resp_error_fixed"
                ),
                case[1],
                "{case}"
            );
        }
        for case in oracle["projections"].as_array().unwrap() {
            assert_eq!(
                public_error(case[0].as_i64(), case[1].as_str()),
                case[2],
                "{case}"
            );
        }
        assert!(encode_event(r#"{"type":"codex.rate_limits"}"#, false, "x")
            .0
            .starts_with("event: codex.rate_limits"));
        assert!(failure_id().starts_with("resp_error_") && failure_id().len() == 47);
    }

    async fn serve(app: axum::Router) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        address
    }

    fn request(address: std::net::SocketAddr) -> reqwest::RequestBuilder {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://{address}/responses"))
            .header("content-type", "application/json")
            .header("chatgpt-account-id", "ws-account")
            .body(r#"{"model":"gpt-5.5","stream":true,"stream_options":{},"input":[]}"#)
    }

    #[tokio::test]
    async fn frames_are_relayed_as_responses_events() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = seen.clone();
        let app = axum::Router::new().route(
            "/responses",
            axum::routing::get(
                move |upgrade: WebSocketUpgrade, headers: axum::http::HeaderMap| {
                    let observed = observed.clone();
                    async move {
                        upgrade.on_upgrade(move |mut socket| async move {
                            let Some(Ok(ServerMessage::Text(frame))) = socket.recv().await else {
                                return;
                            };
                            observed
                                .lock()
                                .unwrap()
                                .push((headers, frame.as_str().to_owned()));
                            for frame in [
                                r#"{"type":"response.created","response":{"id":"resp_1"}}"#,
                                r#"{"type":"codex.rate_limits","primary":{}}"#,
                                r#"{"type":"response.output_text.delta","delta":"hi"}"#,
                                r#"{"type":"response.completed","response":{"id":"resp_1"}}"#,
                            ] {
                                if socket
                                    .send(ServerMessage::Text(frame.into()))
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            let _ = socket.recv().await;
                        })
                    }
                },
            ),
        );
        let address = serve(app).await;
        let response = open(request(address), Duration::from_secs(5)).await;
        assert_eq!(response.status(), 200);
        let text = response.text().await.unwrap();
        assert!(text.starts_with("event: response.created\n"), "{text}");
        assert!(!text.contains("codex.rate_limits"), "{text}");
        assert!(
            text.contains("event: response.output_text.delta\n"),
            "{text}"
        );
        assert!(text.ends_with("event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\"}}\n\ndata: [DONE]\n\n"), "{text}");
        let seen = seen.lock().unwrap();
        let (headers, frame) = &seen[0];
        assert_eq!(headers["origin"], ORIGIN);
        assert_eq!(headers["chatgpt-account-id"], "ws-account");
        assert!(headers.get("content-type").is_none());
        let frame: Value = serde_json::from_str(frame).unwrap();
        assert_eq!(frame["type"], "response.create");
        assert_eq!(frame["model"], "gpt-5.5");
        assert!(frame.get("stream").is_none() && frame.get("stream_options").is_none());
    }

    #[tokio::test]
    async fn early_closes_and_refused_upgrades_fail_publicly() {
        let app = axum::Router::new().route(
            "/responses",
            axum::routing::get(|upgrade: WebSocketUpgrade| async move {
                upgrade.on_upgrade(|mut socket| async move {
                    let _ = socket.recv().await;
                    let _ = socket
                        .send(ServerMessage::Text(
                            r#"{"type":"response.output_text.delta","delta":"partial"}"#.into(),
                        ))
                        .await;
                    let _ = socket.send(ServerMessage::Close(None)).await;
                })
            }),
        );
        let address = serve(app).await;
        let text = open(request(address), Duration::from_secs(5))
            .await
            .text()
            .await
            .unwrap();
        assert!(text.contains("partial"), "{text}");
        assert!(
            text.contains("\"code\":\"upstream_websocket_closed\""),
            "{text}"
        );
        assert!(text.ends_with("data: [DONE]\n\n"), "{text}");

        let refused = serve(axum::Router::new()).await;
        let response = open(request(refused), Duration::from_secs(5)).await;
        assert_eq!(response.status(), 200);
        let text = response.text().await.unwrap();
        assert!(text.starts_with("event: response.failed\n"), "{text}");
        assert!(
            text.contains("\"code\":\"upstream_websocket_connect_failed\""),
            "{text}"
        );
    }
}
