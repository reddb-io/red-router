//! The server-owned tool loop on the request path (legacy
//! `serverOwnedToolLoopWire.ts` and `serverOwnedToolLoopGate.ts`): with
//! `SERVER_OWNED_TOOL_LOOP_ENABLED` (the `skills` setting's override, else
//! the environment; off by default), a non-streaming chat completions or
//! Messages request of a client key that was offered server tools runs the
//! loop of `tool_loop.rs` on its answer instead of the single-shot calls.
//!
//! Follow-up legs re-enter the proxy pipeline with the accumulated
//! client-format transcript, pinned to the connection and model that
//! answered the first leg (no fallback or rotation; another connection is
//! the legacy `LEASE_CONNECTION_MISMATCH`), without tool injection, the
//! response cache or memory extraction. Each leg is logged and accounted
//! like a request; the answer carries the final leg's usage. Calls run
//! behind the execution fence (`tool_fence.rs`) keyed by the legacy request
//! identity (client key, `Idempotency-Key` or `X-Request-Id` else a fresh
//! id, and the post-injection body digest).
//!
//! The loop runs on its own task: a client that goes away (the request
//! future is dropped) marks it aborted, and it stops at its next check,
//! before an execution or a follow-up leg, with the legacy 499
//! `client_closed_request` (legacy `abortSignal`), instead of being
//! cancelled in the middle of a fenced tool execution.
use crate::tool_loop::{self, Driver, Ending, Leg, Ownership, SourceFormat, Start};
use crate::{ProviderProtocol, ProxyState};
use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderMap, Method, StatusCode, Uri, Version},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Marks a follow-up leg: the connection and model it must use.
#[derive(Clone, Debug)]
pub(crate) struct FollowUpLeg {
    pub(crate) provider_id: Arc<str>,
    pub(crate) model: String,
}

/// A request armed for the loop (set by the pipeline after injection).
pub(crate) struct Armed {
    pub(crate) control: crate::control_plane::ControlPlane,
    pub(crate) format: SourceFormat,
    pub(crate) ownership: Ownership,
    pub(crate) tools: crate::control_plane::skill_registry::LoopTools,
    /// The request body after injection (legacy post-injection body).
    pub(crate) source_body: serde_json::Value,
}

/// What a follow-up leg is rebuilt from.
pub(crate) struct RequestShape {
    method: Method,
    uri: Uri,
    version: Version,
    headers: HeaderMap,
}

impl RequestShape {
    pub(crate) fn of(request: &Request) -> Self {
        Self {
            method: request.method().clone(),
            uri: request.uri().clone(),
            version: request.version(),
            headers: request.headers().clone(),
        }
    }
}

/// Legacy `getIdempotencyKey`.
pub(crate) fn stable_request_id(headers: &HeaderMap) -> Option<&str> {
    ["idempotency-key", "x-request-id"]
        .iter()
        .find_map(|name| headers.get(*name))
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
}

/// The longest answer the loop reads.
const MAX_ANSWER_BYTES: usize = 8 << 20;

/// A successful JSON answer's value, else the response back.
async fn read_json(
    response: Response,
) -> Result<(axum::http::response::Parts, serde_json::Value), Box<Response>> {
    let json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim_start().starts_with("application/json"));
    if response.status() != StatusCode::OK || !json {
        return Err(Box::new(response));
    }
    let (parts, body) = response.into_parts();
    let mut stream = body.into_data_stream();
    let mut buffered = Vec::new();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return Err(Box::new(crate::error(
                StatusCode::BAD_GATEWAY,
                "Invalid provider response",
            )));
        };
        buffered.extend_from_slice(&chunk);
        if buffered.len() > MAX_ANSWER_BYTES {
            let head = futures_util::stream::once(std::future::ready(Ok::<_, axum::Error>(
                axum::body::Bytes::from(buffered),
            )));
            return Err(Box::new(Response::from_parts(
                parts,
                Body::from_stream(head.chain(stream)),
            )));
        }
    }
    match serde_json::from_slice(&buffered) {
        Ok(value) => Ok((parts, value)),
        Err(_) => Err(Box::new(Response::from_parts(parts, Body::from(buffered)))),
    }
}

/// The usage an answer reports, in the loop's shape.
fn answer_usage(answer: &serde_json::Value) -> Option<tool_loop::Usage> {
    let usage = answer.get("usage")?;
    let field = |key: &str| usage.get(key).and_then(serde_json::Value::as_u64);
    Some(tool_loop::Usage {
        prompt_tokens: field("prompt_tokens").or_else(|| field("input_tokens"))?,
        completion_tokens: field("completion_tokens").or_else(|| field("output_tokens"))?,
        cached_tokens: usage
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(serde_json::Value::as_u64),
        cache_read_input_tokens: field("cache_read_input_tokens"),
        cache_creation_input_tokens: field("cache_creation_input_tokens"),
        reasoning_tokens: usage
            .pointer("/completion_tokens_details/reasoning_tokens")
            .and_then(serde_json::Value::as_u64),
    })
}

struct Pipeline<'a> {
    state: &'a ProxyState,
    protocol: ProviderProtocol,
    shape: &'a RequestShape,
    armed: &'a Armed,
    leg: FollowUpLeg,
    started: std::time::Instant,
    aborted: Arc<AtomicBool>,
}

/// Marks the loop aborted when the request future is dropped: the client
/// disconnected.
struct AbortOnDrop(Arc<AtomicBool>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Driver for Pipeline<'_> {
    type Failure = Response;

    fn execute(
        &self,
        calls: &[tool_loop::ToolCall],
    ) -> impl std::future::Future<Output = Result<Vec<tool_loop::Executed>, tool_loop::ExecutionError>>
           + Send {
        self.armed
            .control
            .run_loop_calls(self.state, &self.armed.tools, calls)
    }

    // The trait states the future is Send; keep that explicit here.
    #[allow(clippy::manual_async_fn)]
    fn resume(
        &self,
        body: serde_json::Value,
    ) -> impl std::future::Future<Output = Leg<Response>> + Send {
        async move {
            let bytes = serde_json::to_vec(&body).unwrap_or_default();
            let mut request = Request::new(Body::from(bytes));
            *request.method_mut() = self.shape.method.clone();
            *request.uri_mut() = self.shape.uri.clone();
            *request.version_mut() = self.shape.version;
            let mut headers = self.shape.headers.clone();
            // The follow-up is a new body: no stale length, and no replay of
            // the first leg from the idempotency layer.
            for name in ["content-length", "idempotency-key", "x-request-id"] {
                headers.remove(name);
            }
            *request.headers_mut() = headers;
            request.extensions_mut().insert(self.leg.clone());
            let pending = Arc::new(std::sync::Mutex::new(None));
            let hooks = Arc::new(crate::AnswerHooks::default());
            let extra = Arc::new(std::sync::Mutex::new(HeaderMap::new()));
            let response = Box::pin(crate::proxy_attempts(
                self.state.clone(),
                request,
                self.protocol,
                None,
                pending.clone(),
                hooks.clone(),
                extra,
            ))
            .await;
            let response = crate::observe_request_log(response, &pending);
            let answered_by = hooks.answered_by.lock().ok().and_then(|slot| slot.clone());
            match read_json(response).await {
                Ok((_, answer)) => Leg::Ok {
                    usage: answer_usage(&answer),
                    response: answer,
                    connection_id: answered_by
                        .map(|(provider_id, model)| format!("{provider_id}|{model}"))
                        .unwrap_or_default(),
                    cost: None,
                },
                Err(response) => Leg::Failed {
                    error: *response,
                    usage: None,
                    cost: None,
                },
            }
        }
    }

    fn aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// The loop's own error answer (legacy `createErrorResult`).
fn loop_error(error: &tool_loop::LoopError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = crate::public_error::build_error_body(
        error.status,
        &error.message,
        None,
        &crate::public_error::Classification {
            error_type: Some(error.kind),
            code: Some(error.code),
            reason: None,
            retry_at: None,
        },
    );
    (status, axum::Json(body)).into_response()
}

/// Legacy `applyServerOwnedToolLoopIfNeeded` on the first leg's answer.
pub(crate) async fn run(
    response: Response,
    armed: Option<Armed>,
    answered_by: Option<(Arc<str>, String)>,
    state: ProxyState,
    protocol: ProviderProtocol,
    shape: RequestShape,
) -> Response {
    let (Some(armed), Some((provider_id, model))) = (armed, answered_by) else {
        return response;
    };
    let (mut parts, answer) = match read_json(response).await {
        Ok(read) => read,
        Err(response) => return *response,
    };
    let aborted = Arc::new(AtomicBool::new(false));
    let _abort = AbortOnDrop(aborted.clone());
    let task = tokio::spawn(async move {
        let pipeline = Pipeline {
            state: &state,
            protocol,
            shape: &shape,
            armed: &armed,
            leg: FollowUpLeg {
                provider_id: provider_id.clone(),
                model: model.clone(),
            },
            started: std::time::Instant::now(),
            aborted,
        };
        let start = Start {
            usage: answer_usage(&answer),
            response: answer,
            connection_id: format!("{provider_id}|{model}"),
            cost: None,
            source_body: armed.source_body.clone(),
            format: armed.format,
            ownership: armed.ownership.clone(),
            deadline_ms: tool_loop::LOOP_BUDGET_MS,
        };
        tool_loop::run(&pipeline, start).await.ending
    });
    match task.await {
        Ok(Ending::Answer(answer)) => {
            parts.headers.remove(header::CONTENT_LENGTH);
            let body = serde_json::to_vec(&answer).unwrap_or_default();
            Response::from_parts(parts, Body::from(body))
        }
        Ok(Ending::Provider(response)) => response,
        Ok(Ending::Error(error)) => loop_error(&error),
        Err(_) => crate::error(StatusCode::INTERNAL_SERVER_ERROR, "Tool loop failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_dropped_request_marks_the_detached_loop_aborted() {
        let aborted = Arc::new(AtomicBool::new(false));
        let observed = aborted.clone();
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = wait.await;
            observed.load(Ordering::SeqCst)
        });
        let abort = AbortOnDrop(aborted);
        let request = async move {
            let _abort = abort;
            std::future::pending::<()>().await;
        };
        // The request future is dropped before it completes, as when the
        // client disconnects; the detached task keeps running and sees it.
        drop(Box::pin(request));
        let _ = release.send(());
        assert!(task.await.unwrap());
    }
}
