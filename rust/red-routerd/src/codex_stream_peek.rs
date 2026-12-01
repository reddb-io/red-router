//! Transient failures inside a 200 Codex stream (legacy
//! `peekCodexSseTransientError` in `open-sse/executors/codex.ts`).
//!
//! The Codex backend can answer 200 with an event stream whose first event is a
//! capacity or overload rejection. Left as a 200 it looks like a success to
//! every caller, so nothing retries, trips the breaker or falls back. The first
//! 8 KiB of the stream are peeked: a transient-error signature turns the answer
//! into the legacy 503 (`errorResponse` with the provider's message), a read
//! that stalls into a 504, and anything else is reassembled byte for byte. A
//! content or completion event ends the peek early.

use crate::{BufferedProviderResponse, ProviderResponse};
use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use futures_util::{stream, StreamExt};
use std::time::Duration;

/// Legacy `CODEX_SSE_TRANSIENT_ERROR_PATTERNS`.
const TRANSIENT_ERROR_PATTERNS: [&str; 3] = [
    "selected model is at capacity",
    "server_is_overloaded",
    "service_unavailable_error",
];
/// Legacy `CODEX_SSE_PEEK_MAX_BYTES`.
const PEEK_MAX_BYTES: usize = 8192;
/// Legacy `FETCH_BODY_TIMEOUT_MS` default (`DEFAULT_FETCH_TIMEOUT_MS`), per read.
const PEEK_READ_TIMEOUT: Duration = Duration::from_secs(600);

/// Legacy `extractCodexSseErrorMessage`: the first `error.message`,
/// `response.error.message` or `message` of a `data:` line, else the pattern.
fn error_message(text: &str, fallback: &str) -> String {
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        let message = |value: Option<&serde_json::Value>| {
            value
                .and_then(serde_json::Value::as_str)
                .filter(|message| !message.is_empty())
                .map(str::to_owned)
        };
        if let Some(found) = message(parsed.get("error").and_then(|error| error.get("message")))
            .or_else(|| {
                message(
                    parsed
                        .get("response")
                        .and_then(|response| response.get("error"))
                        .and_then(|error| error.get("message")),
                )
            })
            .or_else(|| message(parsed.get("message")))
        {
            return found;
        }
    }
    fallback.to_owned()
}

/// Legacy `errorResponse(status, message)` as a buffered provider answer.
fn failure(status: StatusCode, message: &str) -> ProviderResponse {
    let body = crate::public_error::build_error_body(
        status.as_u16(),
        &crate::error_sanitization::sanitize_error_message(message),
        None,
        &crate::public_error::Classification::default(),
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    ProviderResponse::Buffered(BufferedProviderResponse {
        status,
        headers,
        body: Some(Bytes::from(body.to_string())),
    })
}

/// Legacy `readCodexReasoningReplayRejection` and its rewrite in
/// `CodexExecutor.execute`: a 400 refusing a replayed reasoning item becomes
/// `errorResponse(400, message, {type: "invalid_request_error", code:
/// "invalid_encrypted_content"})`; any other answer is kept.
pub(crate) fn rewrite_reasoning_replay_rejection(response: ProviderResponse) -> ProviderResponse {
    let buffered = match response {
        ProviderResponse::Buffered(buffered) => buffered,
        other => return other,
    };
    let message = (buffered.status == StatusCode::BAD_REQUEST)
        .then(|| {
            buffered
                .body
                .as_deref()
                .and_then(crate::codex_request::reasoning_replay_rejection)
        })
        .flatten();
    let Some(message) = message else {
        return ProviderResponse::Buffered(buffered);
    };
    let body = crate::public_error::build_error_body(
        400,
        &crate::error_sanitization::sanitize_error_message(&message),
        None,
        &crate::public_error::Classification {
            error_type: Some("invalid_request_error"),
            code: Some(crate::codex_request::REASONING_REPLAY_ERROR_CODE),
            ..crate::public_error::Classification::default()
        },
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    ProviderResponse::Buffered(BufferedProviderResponse {
        status: StatusCode::BAD_REQUEST,
        headers,
        body: Some(Bytes::from(body.to_string())),
    })
}

/// Legacy `peekCodexSseTransientError` applied to a Codex answer.
pub(crate) async fn peek(response: reqwest::Response) -> ProviderResponse {
    peek_with(response, PEEK_READ_TIMEOUT).await
}

async fn peek_with(response: reqwest::Response, read_timeout: Duration) -> ProviderResponse {
    let event_stream = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("text/event-stream"));
    if !response.status().is_success() || !event_stream {
        return ProviderResponse::Streaming(response);
    }
    let status = response.status();
    let version = response.version();
    let headers = response.headers().clone();
    let mut upstream = response.bytes_stream();
    let mut chunks: Vec<Bytes> = Vec::new();
    let mut seen = Vec::new();
    let mut read_error = None;
    while seen.len() < PEEK_MAX_BYTES {
        let chunk = match tokio::time::timeout(read_timeout, upstream.next()).await {
            Err(_) => {
                return failure(
                    StatusCode::GATEWAY_TIMEOUT,
                    "Upstream Codex SSE body read timed out",
                )
            }
            Ok(None) => break,
            // A read error is passed through to the client unchanged.
            Ok(Some(Err(error))) => {
                read_error = Some(error);
                break;
            }
            Ok(Some(Ok(chunk))) => chunk,
        };
        seen.extend_from_slice(&chunk);
        chunks.push(chunk);
        let text = String::from_utf8_lossy(&seen);
        let lower = text.to_lowercase();
        if let Some(pattern) = TRANSIENT_ERROR_PATTERNS
            .iter()
            .find(|pattern| lower.contains(*pattern))
        {
            return failure(
                StatusCode::SERVICE_UNAVAILABLE,
                &error_message(&text, pattern),
            );
        }
        if lower.contains("\"type\":\"response.output_text.delta\"")
            || lower.contains("\"type\":\"response.completed\"")
        {
            break;
        }
    }
    let rest = stream::iter(chunks.into_iter().map(Ok))
        .chain(stream::iter(read_error.map(Err)))
        .chain(upstream);
    let mut rebuilt = axum::http::Response::new(reqwest::Body::wrap_stream(rest));
    *rebuilt.status_mut() = status;
    *rebuilt.version_mut() = version;
    *rebuilt.headers_mut() = headers;
    ProviderResponse::Streaming(reqwest::Response::from(rebuilt))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sse(chunks: &[&str]) -> reqwest::Response {
        let chunks = chunks
            .iter()
            .map(|chunk| Ok::<_, std::io::Error>(Bytes::from(chunk.to_string())))
            .collect::<Vec<_>>();
        let mut response =
            axum::http::Response::new(reqwest::Body::wrap_stream(stream::iter(chunks)));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        reqwest::Response::from(response)
    }

    async fn body_text(response: ProviderResponse) -> (StatusCode, String) {
        let status = response.status();
        let mut text = Vec::new();
        let mut body = response.into_body_stream().unwrap();
        while let Some(chunk) = body.next().await {
            text.extend_from_slice(&chunk.unwrap());
        }
        (status, String::from_utf8(text).unwrap())
    }

    // Ported from tests/unit/codex-sse-capacity-fallback.test.ts.
    #[tokio::test]
    async fn a_capacity_error_in_a_200_stream_becomes_a_503() {
        let (status, body) = body_text(
            peek(sse(&[
                "event: error\ndata: {\"error\":{\"message\":\"Selected model is at capacity. Please try a different model.\"}}\n\n",
            ]))
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("at capacity"));
        for signature in [
            "data: {\"type\":\"error\",\"code\":\"server_is_overloaded\"}\n\n",
            "data: {\"response\":{\"error\":{\"code\":\"service_unavailable_error\",\"message\":\"try later\"}}}\n\n",
        ] {
            let (status, body) = body_text(peek(sse(&[signature])).await).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        }
        let (_, body) = body_text(
            peek(sse(&[
                "data: {\"response\":{\"error\":{\"code\":\"service_unavailable_error\",\"message\":\"try later\"}}}\n\n",
            ]))
            .await,
        )
        .await;
        assert!(body.contains("try later"), "{body}");
    }

    #[tokio::test]
    async fn a_normal_stream_is_reassembled_byte_for_byte() {
        let normal = [
            "event: response.created\ndata: {\"type\":\"response.created\"}\n\n",
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{}}\n\n",
        ];
        let (status, body) = body_text(peek(sse(&normal)).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, normal.concat());
        // Split across network chunks inside an event.
        let joined = normal.concat();
        let (first, second) = joined.split_at(17);
        let (status, body) = body_text(peek(sse(&[first, second])).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, joined);
    }

    #[tokio::test]
    async fn a_stalled_stream_becomes_a_504() {
        let pending = stream::pending::<Result<Bytes, std::io::Error>>();
        let mut response = axum::http::Response::new(reqwest::Body::wrap_stream(pending));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        let peeked = peek_with(reqwest::Response::from(response), Duration::from_millis(20)).await;
        assert_eq!(peeked.status(), StatusCode::GATEWAY_TIMEOUT);
    }
}
