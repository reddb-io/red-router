//! Transparent recovery of truncated upstream streams (legacy
//! `open-sse/services/streamRecovery.ts`, the early-retry part of
//! `createRecoverableStream`; opt-in, off by default).
//!
//! With the setting on, the opening window of a successful passthrough stream
//! is held (750 ms or 64 KiB, committed when a chunk arrives past either
//! bound). A cut inside that window, a transport error or an end without a
//! terminal marker (`[DONE]`, `message_stop`, `response.completed`,
//! `response.failed`, `response.incomplete`), re-sends the same upstream
//! request, up to four times, and the held bytes of the dead attempt are
//! dropped; when no retry is possible the held bytes are flushed and the
//! stream ends. Once committed, bytes flow through and an error reaches the
//! client as before. The legacy mid-stream continuation (`continueMidStream`)
//! and the throughput watchdog are not ported, and the cutover refuses them.

use axum::body::Bytes;
use futures_util::{future::BoxFuture, stream, stream::BoxStream, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::Instant;

type Source = BoxStream<'static, Result<Bytes, reqwest::Error>>;

/// Legacy `STREAM_RECOVERY.HOLDBACK_MS`.
const HOLDBACK: Duration = Duration::from_millis(750);
/// Legacy `STREAM_RECOVERY.BUFFER_MAX_BYTES`.
const BUFFER_MAX_BYTES: usize = 65_536;
/// Legacy `STREAM_RECOVERY.EARLY_RETRY_MAX`.
const EARLY_RETRY_MAX: u32 = 4;

/// Legacy `resilienceSettings.streamRecovery` (the ported `enabled` switch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamRecovery {
    pub enabled: bool,
}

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

    /// The chunks to emit now: none while holding, everything at the commit.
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

    /// Drops the held chunks without committing, before a retry.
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
/// failures (connection resets, a body cut off mid-message) can be retried.
fn retryable(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_body() || error.is_decode() || error.is_connect()
}

struct State<F> {
    reader: Source,
    reopen: F,
    holdback: Holdback,
    retries: u32,
    max_retries: u32,
    out: VecDeque<Result<Bytes, reqwest::Error>>,
    done: bool,
}

impl<F> State<F>
where
    F: FnMut() -> BoxFuture<'static, Option<Source>>,
{
    /// Legacy `tryReopen`: a fresh upstream in place of the dead one.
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
        true
    }

    fn flush_held(&mut self) {
        let held = self.holdback.flush();
        self.out.extend(held.into_iter().map(Ok));
    }
}

fn recoverable_with<F>(
    source: Source,
    reopen: F,
    window: Duration,
    max_bytes: usize,
    max_retries: u32,
) -> Source
where
    F: FnMut() -> BoxFuture<'static, Option<Source>> + Send + 'static,
{
    let state = State {
        reader: source,
        reopen,
        holdback: Holdback::new(window, max_bytes),
        retries: 0,
        max_retries,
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
                Some(Ok(chunk)) => {
                    let emitted = state.holdback.push(chunk);
                    state.out.extend(emitted.into_iter().map(Ok));
                }
                Some(Err(error)) => {
                    if state.holdback.committed {
                        state.done = true;
                        return Some((Err(error), state));
                    }
                    if retryable(&error) && state.reopen().await {
                        continue;
                    }
                    // Unrecoverable before the commit: what was held, then the end.
                    state.flush_held();
                    state.done = true;
                }
                None => {
                    if !state.holdback.committed
                        && !has_terminal_marker(&state.holdback.held())
                        && state.reopen().await
                    {
                        continue;
                    }
                    state.flush_held();
                    state.done = true;
                }
            }
        }
    })
    .boxed()
}

/// The passthrough stream with early truncations retried by re-sending
/// `replay` (the attempt's own upstream request).
pub(crate) fn recoverable(
    source: Source,
    replay: reqwest::RequestBuilder,
    timeout: Duration,
) -> Source {
    let reopen = move || -> BoxFuture<'static, Option<Source>> {
        let request = replay.try_clone();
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
    };
    recoverable_with(source, reopen, HOLDBACK, BUFFER_MAX_BYTES, EARLY_RETRY_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn source(chunks: &[&str]) -> Source {
        let chunks = chunks
            .iter()
            .map(|chunk| Ok(Bytes::from(chunk.to_string())))
            .collect::<Vec<_>>();
        stream::iter(chunks).boxed()
    }

    async fn collect(stream: Source) -> String {
        let chunks = stream.collect::<Vec<_>>().await;
        chunks
            .into_iter()
            .map(|chunk| String::from_utf8(chunk.unwrap().to_vec()).unwrap())
            .collect()
    }

    type Reopen = Box<dyn FnMut() -> BoxFuture<'static, Option<Source>> + Send>;

    /// A reopen that serves `replies` in order and counts its calls.
    fn reopener(replies: Vec<Vec<&'static str>>) -> (Reopen, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let reopen = move || -> BoxFuture<'static, Option<Source>> {
            let index = counter.fetch_add(1, Ordering::SeqCst);
            let reply = replies.get(index).cloned();
            Box::pin(async move { reply.map(|chunks| source(&chunks)) })
        };
        (Box::new(reopen), calls)
    }

    #[test]
    fn terminal_markers_follow_the_legacy_list() {
        assert!(has_terminal_marker(b"data: [DONE]\n\n"));
        assert!(has_terminal_marker(b"event: message_stop\ndata: {}\n\n"));
        assert!(has_terminal_marker(
            b"data: {\"type\":\"response.completed\"}\n\n"
        ));
        assert!(has_terminal_marker(
            b"data: {\"type\":\"response.incomplete\"}\n\n"
        ));
        assert!(!has_terminal_marker(b"data: {\"choices\":[]}\n\n"));
        assert!(!has_terminal_marker(b""));
    }

    #[tokio::test]
    async fn a_short_complete_stream_is_flushed_without_a_retry() {
        let (reopen, calls) = reopener(vec![vec!["data: unused\n\n"]]);
        let input = ["data: {\"choices\":[]}\n\n", "data: [DONE]\n\n"];
        let output = collect(recoverable_with(
            source(&input),
            reopen,
            Duration::from_secs(60),
            1 << 20,
            4,
        ))
        .await;
        assert_eq!(output, input.concat());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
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
        let output = collect(recoverable_with(
            source(&["data: {\"choices\":[{\"delta\":{\"content\":\"cut\"}}]}\n\n"]),
            reopen,
            Duration::from_secs(60),
            1 << 20,
            4,
        ))
        .await;
        assert_eq!(
            output,
            "data: {\"choices\":[{\"delta\":{\"content\":\"whole\"}}]}\n\ndata: [DONE]\n\n"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn retries_are_bounded_and_the_held_bytes_flushed_at_the_end() {
        let (reopen, calls) = reopener(vec![vec!["data: 1\n\n"], vec!["data: 2\n\n"]]);
        let output = collect(recoverable_with(
            source(&["data: 0\n\n"]),
            reopen,
            Duration::from_secs(60),
            1 << 20,
            2,
        ))
        .await;
        // Two retries were allowed; the last attempt's held bytes are flushed.
        assert_eq!(output, "data: 2\n\n");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // A failed reopen keeps the held bytes of the current attempt.
        let (reopen, calls) = reopener(Vec::new());
        let output = collect(recoverable_with(
            source(&["data: 0\n\n"]),
            reopen,
            Duration::from_secs(60),
            1 << 20,
            4,
        ))
        .await;
        assert_eq!(output, "data: 0\n\n");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_committed_stream_is_never_retried() {
        let (reopen, calls) = reopener(vec![vec!["data: unused\n\n"]]);
        // A byte cap of 1 commits at the first chunk.
        let output = collect(recoverable_with(
            source(&["data: a\n\n", "data: b\n\n"]),
            reopen,
            Duration::from_secs(60),
            1,
            4,
        ))
        .await;
        assert_eq!(output, "data: a\n\ndata: b\n\n");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_setting_defaults_off_and_rejects_unknown_fields() {
        assert!(!StreamRecovery::default().enabled);
        assert!(
            serde_json::from_str::<StreamRecovery>(r#"{"enabled":true}"#)
                .unwrap()
                .enabled
        );
        assert!(serde_json::from_str::<StreamRecovery>(r#"{"enabled":true,"x":1}"#).is_err());
    }
}
