//! Internal usage fields kept out of client answers (legacy
//! `filterUsageForFormat`).
//!
//! The legacy router computes a context-window headroom (`addBufferToUsage`)
//! as separate `context_budget_*` usage fields and strips them, with every
//! other field outside the format's allow-list, before an answer reaches a
//! client. The daemon forwards provider answers as they are, so it removes
//! exactly those fields wherever they appear in a usage object: a provider
//! (or a chained router) that reports them never leaks them to the client.
//! Answers without the marker are left byte for byte.

use axum::body::Bytes;
use futures_util::{stream, stream::BoxStream, StreamExt};
use serde_json::Value;

const MARKER: &[u8] = b"context_budget_";
const PREFIX: &str = "context_budget_";

fn has_marker(bytes: &[u8]) -> bool {
    bytes.windows(MARKER.len()).any(|window| window == MARKER)
}

/// Removes `context_budget_*` keys from every usage object of `value`
/// (`usage`, `response.usage`, `message.usage`, nested ones); true when one
/// was removed.
fn strip(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            for (key, child) in map.iter_mut() {
                if key == "usage" {
                    if let Value::Object(usage) = child {
                        let before = usage.len();
                        usage.retain(|name, _| !name.starts_with(PREFIX));
                        changed |= usage.len() != before;
                    }
                }
                changed |= strip(child);
            }
            changed
        }
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |changed, item| strip(item) | changed),
        _ => false,
    }
}

/// A JSON answer without its internal usage fields; `None` keeps it as is.
pub(crate) fn json_body(bytes: &[u8]) -> Option<Vec<u8>> {
    if !has_marker(bytes) {
        return None;
    }
    let mut value = serde_json::from_slice::<Value>(bytes).ok()?;
    if !strip(&mut value) {
        return None;
    }
    serde_json::to_vec(&value).ok()
}

/// One SSE frame (its blank-line terminator included) without internal usage
/// fields; `None` keeps it as is. The `event:`/`id:` lines and the terminator
/// style are kept; the data lines become one.
pub(crate) fn sse_frame(frame: &[u8]) -> Option<Vec<u8>> {
    if !has_marker(frame) {
        return None;
    }
    let text = std::str::from_utf8(frame).ok()?;
    let crlf = text.contains("\r\n");
    let lines = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let data = lines
        .iter()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| data.strip_prefix(' ').unwrap_or(data))
        .collect::<Vec<_>>()
        .join("\n");
    let mut value = serde_json::from_str::<Value>(&data).ok()?;
    if !strip(&mut value) {
        return None;
    }
    let encoded = serde_json::to_string(&value).ok()?;
    let newline = if crlf { "\r\n" } else { "\n" };
    let mut out = String::new();
    let mut written = false;
    for line in lines {
        if line.starts_with("data:") {
            if written {
                continue;
            }
            written = true;
            out.push_str("data: ");
            out.push_str(&encoded);
        } else {
            out.push_str(line);
        }
        out.push_str(newline);
    }
    out.push_str(newline);
    Some(out.into_bytes())
}

type Source = BoxStream<'static, Result<Bytes, reqwest::Error>>;

struct JsonState {
    source: Source,
    buffer: Vec<u8>,
    /// Too large to hold: the rest passes through as it arrives.
    raw: bool,
    done: bool,
}

/// A non-streamed JSON answer held whole (up to `limit` bytes) so its
/// internal usage fields can be removed; a larger answer passes through as it
/// arrives, and a transport error after held bytes still reaches the client.
pub(crate) fn json_stream(source: Source, limit: usize) -> Source {
    stream::unfold(
        JsonState {
            source,
            buffer: Vec::new(),
            raw: false,
            done: false,
        },
        move |mut state| async move {
            if state.done {
                return None;
            }
            loop {
                match state.source.next().await {
                    Some(Ok(chunk)) if state.raw => return Some((Ok(chunk), state)),
                    Some(Ok(chunk)) => {
                        state.buffer.extend_from_slice(&chunk);
                        if state.buffer.len() > limit {
                            state.raw = true;
                            let held = std::mem::take(&mut state.buffer);
                            return Some((Ok(Bytes::from(held)), state));
                        }
                    }
                    Some(Err(error)) => {
                        state.done = true;
                        // The held bytes are lost with the error, as a cut
                        // answer is not valid JSON either way.
                        return Some((Err(error), state));
                    }
                    None => {
                        state.done = true;
                        if state.raw || state.buffer.is_empty() {
                            return None;
                        }
                        let held = std::mem::take(&mut state.buffer);
                        let body = json_body(&held).unwrap_or(held);
                        return Some((Ok(Bytes::from(body)), state));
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

    #[test]
    fn json_answers_lose_only_the_internal_usage_fields() {
        let body = br#"{"id":"x","usage":{"prompt_tokens":69,"completion_tokens":3,"total_tokens":72,"context_budget_prompt_tokens":2069,"context_budget_total_tokens":2072},"note":"context_budget_ in text"}"#;
        let stripped: Value = serde_json::from_slice(&json_body(body).unwrap()).unwrap();
        assert_eq!(
            stripped,
            serde_json::json!({"id":"x","usage":{"prompt_tokens":69,"completion_tokens":3,"total_tokens":72},"note":"context_budget_ in text"})
        );
        // Responses and Claude answers carry usage one level down.
        let nested = br#"{"type":"response.completed","response":{"usage":{"input_tokens":2,"context_budget_input_tokens":2002}}}"#;
        let stripped: Value = serde_json::from_slice(&json_body(nested).unwrap()).unwrap();
        assert_eq!(
            stripped["response"]["usage"],
            serde_json::json!({"input_tokens":2})
        );
        // No marker, or a marker outside usage: byte for byte.
        assert_eq!(json_body(br#"{"usage":{"prompt_tokens":1}}"#), None);
        assert_eq!(
            json_body(br#"{"text":"context_budget_total_tokens"}"#),
            None
        );
        assert_eq!(json_body(b"not json context_budget_"), None);
    }

    #[tokio::test]
    async fn json_streams_are_held_whole_up_to_the_limit() {
        let parts: Vec<Result<Bytes, reqwest::Error>> = vec![
            Ok(Bytes::from_static(b"{\"usage\":{\"prompt_tokens\":1,")),
            Ok(Bytes::from_static(
                b"\"context_budget_prompt_tokens\":2001}}",
            )),
        ];
        let held = json_stream(stream::iter(parts).boxed(), 1024)
            .map(|chunk| chunk.unwrap())
            .collect::<Vec<_>>()
            .await;
        assert_eq!(
            held,
            vec![Bytes::from_static(b"{\"usage\":{\"prompt_tokens\":1}}")]
        );
        let parts: Vec<Result<Bytes, reqwest::Error>> = vec![
            Ok(Bytes::from_static(b"{\"usage\":{\"context_budget_")),
            Ok(Bytes::from_static(b"total_tokens\":1}}")),
        ];
        let raw = json_stream(stream::iter(parts).boxed(), 8)
            .map(|chunk| chunk.unwrap())
            .collect::<Vec<_>>()
            .await
            .concat();
        assert_eq!(
            raw,
            b"{\"usage\":{\"context_budget_total_tokens\":1}}".to_vec()
        );
    }

    #[test]
    fn sse_frames_keep_their_event_line_and_terminator() {
        let frame = b"event: message_delta\r\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":3,\"context_budget_input_tokens\":2005}}\r\n\r\n";
        assert_eq!(
            String::from_utf8(sse_frame(frame).unwrap()).unwrap(),
            "event: message_delta\r\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":3}}\r\n\r\n"
        );
        let frame = b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"context_budget_prompt_tokens\":2001}}\n\n";
        assert_eq!(
            String::from_utf8(sse_frame(frame).unwrap()).unwrap(),
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1}}\n\n"
        );
        assert_eq!(sse_frame(b"data: [DONE]\n\n"), None);
        assert_eq!(
            sse_frame(b"data: {\"usage\":{\"prompt_tokens\":1}}\n\n"),
            None
        );
    }
}
