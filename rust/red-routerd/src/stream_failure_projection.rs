//! Failure events inside a passthrough stream (legacy
//! `open-sse/utils/passthroughTailProcessor.ts` over `projectStreamFailureEvent`).
//!
//! Once the upstream has answered 200 and the first bytes have reached the
//! client, a later failure can no longer change the status. The legacy tail
//! processor rewrites such a failure event (an OpenAI `{"error": ...}` chunk, a
//! Claude `error` event, a Responses `response.failed` or failed
//! `response.completed`) from its public pieces only, so provider wording,
//! paths and keys never reach the client, keeps its `event:` line, and ends
//! the stream after it. Every other frame passes through byte for byte; frames
//! are only re-cut at their blank-line boundaries.

use crate::stream_error_format::project_stream_failure_event;
use axum::body::Bytes;
use futures_util::{stream, stream::BoxStream, StreamExt};

type Source = BoxStream<'static, Result<Bytes, reqwest::Error>>;

/// The frame rewritten when it is a failure event; `None` keeps it as is.
fn project_frame(frame: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(frame).ok()?;
    let lines = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let mut data_lines = lines.iter().filter(|line| line.starts_with("data:"));
    let data = data_lines.next()?;
    if data_lines.next().is_some() {
        return None;
    }
    let payload = data["data:".len()..].trim();
    if payload == "[DONE]" {
        return None;
    }
    let value = serde_json::from_str::<serde_json::Value>(payload).ok()?;
    let projected = project_stream_failure_event(&value)?;
    let mut out = String::new();
    for line in &lines {
        if line.starts_with("data:") {
            out.push_str("data: ");
            out.push_str(&projected.public_payload.to_string());
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out.push('\n');
    Some(out.into_bytes())
}

/// The end of the first complete frame, its blank-line terminator included.
fn frame_end(bytes: &[u8]) -> Option<usize> {
    let lf = bytes.windows(2).position(|w| w == b"\n\n").map(|n| n + 2);
    let crlf = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|n| n + 4);
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The complete frames of `buffer`, failure events projected; true when a
/// failure ended the stream. An incomplete tail stays in `buffer` unless
/// `flush` is set.
fn drain(buffer: &mut Vec<u8>, flush: bool) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    loop {
        let end = match frame_end(buffer) {
            Some(end) => end,
            None if flush && !buffer.is_empty() => buffer.len(),
            None => return (out, false),
        };
        let frame = buffer.drain(..end).collect::<Vec<_>>();
        if let Some(projected) = project_frame(&frame) {
            out.extend_from_slice(&projected);
            buffer.clear();
            return (out, true);
        }
        // Legacy filterUsageForFormat: internal usage fields never reach the client.
        match crate::usage_client_filter::sse_frame(&frame) {
            Some(filtered) => out.extend_from_slice(&filtered),
            None => out.extend_from_slice(&frame),
        }
    }
}

struct State {
    source: Source,
    buffer: Vec<u8>,
    done: bool,
}

/// The passthrough stream with its failure events projected and ended after.
pub(crate) fn project(source: Source) -> Source {
    stream::unfold(
        State {
            source,
            buffer: Vec::new(),
            done: false,
        },
        |mut state| async move {
            loop {
                if state.done {
                    return None;
                }
                match state.source.next().await {
                    Some(Ok(chunk)) => {
                        state.buffer.extend_from_slice(&chunk);
                        let (out, failed) = drain(&mut state.buffer, false);
                        state.done = failed;
                        if !out.is_empty() {
                            return Some((Ok(Bytes::from(out)), state));
                        }
                    }
                    Some(Err(error)) => {
                        state.done = true;
                        return Some((Err(error), state));
                    }
                    None => {
                        state.done = true;
                        let (out, _) = drain(&mut state.buffer, true);
                        if out.is_empty() {
                            return None;
                        }
                        return Some((Ok(Bytes::from(out)), state));
                    }
                }
            }
        },
    )
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&str]) -> String {
        let chunks = chunks
            .iter()
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::from(chunk.to_string())))
            .collect::<Vec<_>>();
        let projected = project(stream::iter(chunks).boxed());
        let collected = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(projected.collect::<Vec<_>>());
        collected
            .into_iter()
            .map(|chunk| String::from_utf8(chunk.unwrap().to_vec()).unwrap())
            .collect()
    }

    #[test]
    fn ordinary_frames_pass_through_byte_for_byte() {
        let input = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\nevent: ping\r\ndata: {}\r\n\r\ndata: [DONE]\n\n";
        assert_eq!(run(&[&input[..10], &input[10..40], &input[40..]]), input);
        // An unterminated tail is flushed at the end.
        assert_eq!(run(&["data: {\"a\":1}"]), "data: {\"a\":1}");
    }

    #[test]
    fn a_failure_event_is_projected_and_ends_the_stream() {
        let failure = "data: {\"error\":{\"message\":\"Invalid key sk-abcdefghijklmnop at /srv/app/x.ts:1:2\",\"type\":\"invalid_request_error\",\"code\":\"invalid_api_key\"}}\n\n";
        let output = run(&[
            "data: {\"choices\":[]}\n\n",
            failure,
            "data: {\"choices\":[]}\n\ndata: [DONE]\n\n",
        ]);
        let mut frames = output.split("\n\n").filter(|frame| !frame.is_empty());
        assert_eq!(frames.next(), Some("data: {\"choices\":[]}"));
        let projected = frames.next().unwrap();
        assert_eq!(frames.next(), None);
        assert!(!projected.contains("sk-abcdefghijklmnop"), "{projected}");
        assert!(!projected.contains("/srv/app"), "{projected}");
        let value: serde_json::Value =
            serde_json::from_str(projected.strip_prefix("data: ").unwrap()).unwrap();
        let expected = project_stream_failure_event(
            &serde_json::from_str(failure.trim().strip_prefix("data: ").unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(value, expected.public_payload);
    }

    #[test]
    fn claude_and_responses_failures_keep_their_event_line() {
        let output = run(&[
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
        ]);
        assert!(output.starts_with("event: error\ndata: {"), "{output}");
        assert!(output.ends_with("\n\n"));
        let output = run(&[
            "event: response.failed\ndata: {\"type\":\"response.failed\",\"sequence_number\":7,\"response\":{\"id\":\"resp_1\",\"status\":\"failed\",\"error\":{\"code\":\"server_error\",\"message\":\"boom\"}}}\n\nevent: response.output_text.delta\ndata: {}\n\n",
        ]);
        assert!(
            output.starts_with("event: response.failed\ndata: {"),
            "{output}"
        );
        assert!(!output.contains("output_text.delta"), "{output}");
    }
}
