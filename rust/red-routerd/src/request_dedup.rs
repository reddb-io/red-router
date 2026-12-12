//! In-flight request deduplication, ported from the legacy
//! `open-sse/services/requestDedup.ts` (on by default there, with no
//! setting): concurrent identical non-streaming upstream requests of one
//! client key share one upstream call. The first sends; the others wait for
//! its answer, and each continues with its own copy (usage, translation and
//! logging run per request, as in the legacy chatCore).
//!
//! A request is eligible with an explicit `temperature` of at most 0.1 (an
//! omitted one reads as 1.0, as the legacy check does) and no `stream`. The
//! key is the client key, the upstream URL and the SHA-256 of the translated
//! body without `stream`, `user` and `metadata`; the legacy hashed a
//! projection of the generation fields, so this shares only bodies that are
//! identical in every other field. In-memory and per process, like the
//! legacy map.

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use futures_util::future::{BoxFuture, FutureExt, Shared};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

/// Legacy `DEFAULT_DEDUP_CONFIG.maxTemperatureForDedup`.
const MAX_TEMPERATURE: f64 = 0.1;
/// Legacy `MAX_INFLIGHT`; beyond it a request goes alone.
const MAX_INFLIGHT: usize = 1_000;
/// The largest answer shared; a larger one fails the shared call.
pub(crate) const MAX_SHARED_BYTES: usize = 16 * 1024 * 1024;

/// An upstream answer, buffered so every waiter gets its own response.
pub(crate) struct Snapshot {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Snapshot {
    pub(crate) async fn read(response: reqwest::Response) -> Result<Self, ()> {
        let status = response.status();
        let headers = response.headers().clone();
        if response
            .content_length()
            .is_some_and(|length| length > MAX_SHARED_BYTES as u64)
        {
            return Err(());
        }
        let mut stream = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
            let chunk = chunk.map_err(|_| ())?;
            if body.len() + chunk.len() > MAX_SHARED_BYTES {
                return Err(());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Self {
            status,
            headers,
            body: Bytes::from(body),
        })
    }

    /// A fresh response with the shared status, headers and body.
    pub(crate) fn response(&self) -> reqwest::Response {
        let mut response = axum::http::Response::new(self.body.clone());
        *response.status_mut() = self.status;
        *response.headers_mut() = self.headers.clone();
        reqwest::Response::from(response)
    }
}

/// The outcome of a shared send: the answer, or whether it timed out.
pub(crate) type Outcome = Result<Arc<Snapshot>, bool>;
type InFlight = Shared<BoxFuture<'static, Outcome>>;

/// Initial attempts and corrected validation retries share exactly the same
/// deadline and in-flight coalescing policy. A retry supplies its *new* key.
pub(crate) async fn send(
    key: Option<String>,
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, bool> {
    let send = async move {
        tokio::time::timeout(crate::HEADER_TIMEOUT, request.send())
            .await
            .map_err(|_| true)?
            .map_err(|_| false)
    };
    let Some(key) = key else { return send.await };
    let call = async move {
        Snapshot::read(send.await?)
            .await
            .map(Arc::new)
            .map_err(|()| false)
    }
    .boxed();
    deduplicate(key, call)
        .await
        .0
        .map(|shared| shared.response())
}

static INFLIGHT: LazyLock<Mutex<HashMap<String, InFlight>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Legacy `shouldDeduplicate` and `computeRequestHash`: the key of an
/// eligible request, `None` otherwise.
pub(crate) fn key(
    client_key: Option<&str>,
    upstream: &str,
    stream: bool,
    payload: &[u8],
) -> Option<String> {
    if stream {
        return None;
    }
    let Ok(Value::Object(mut body)) = serde_json::from_slice::<Value>(payload) else {
        return None;
    };
    if body.get("stream").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let temperature = body
        .get("temperature")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    if temperature > MAX_TEMPERATURE {
        return None;
    }
    for ignored in ["stream", "user", "metadata"] {
        body.remove(ignored);
    }
    let digest = hex::encode(Sha256::digest(Value::Object(body).to_string().as_bytes()));
    Some(format!("{}|{upstream}|{digest}", client_key.unwrap_or("")))
}

/// Legacy `deduplicate`: join the in-flight call of `key`, or send with
/// `send` and let later identical requests join it. `true` when joined.
pub(crate) async fn deduplicate(key: String, send: BoxFuture<'static, Outcome>) -> (Outcome, bool) {
    // Decide under the lock, await after it: no guard (not even a poisoned
    // one) may live across an await of the request future.
    let plan = match INFLIGHT.lock() {
        Ok(mut inflight) => match inflight.get(&key) {
            Some(call) => Plan::Join(call.clone()),
            None if inflight.len() >= MAX_INFLIGHT => Plan::Alone(send),
            None => {
                let call = send.shared();
                inflight.insert(key.clone(), call.clone());
                Plan::Lead(call)
            }
        },
        Err(_) => Plan::Alone(send),
    };
    let (call, joined) = match plan {
        Plan::Alone(send) => return (send.await, false),
        Plan::Join(call) => (call, true),
        Plan::Lead(call) => (call, false),
    };
    let outcome = call.clone().await;
    // Whoever finishes first forgets the call; later requests send anew.
    if let Ok(mut inflight) = INFLIGHT.lock() {
        if inflight
            .get(&key)
            .is_some_and(|current| current.ptr_eq(&call))
        {
            inflight.remove(&key);
        }
    }
    (outcome, joined)
}

enum Plan {
    Join(InFlight),
    Lead(InFlight),
    Alone(BoxFuture<'static, Outcome>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_deterministic_non_streaming_bodies_are_shared() {
        let body = |value: Value| value.to_string().into_bytes();
        let cold = body(serde_json::json!({"model":"m","temperature":0,"messages":[]}));
        assert!(key(Some("k"), "u", false, &cold).is_some());
        assert!(key(Some("k"), "u", true, &cold).is_none());
        for refused in [
            serde_json::json!({"model":"m","messages":[]}),
            serde_json::json!({"model":"m","temperature":0.2,"messages":[]}),
            serde_json::json!({"model":"m","temperature":0,"stream":true}),
        ] {
            assert!(
                key(Some("k"), "u", false, &body(refused.clone())).is_none(),
                "{refused}"
            );
        }
        assert!(key(Some("k"), "u", false, b"not json").is_none());
        // `user` and `metadata` do not change the answer; the client key and
        // the upstream do.
        let tagged = body(serde_json::json!({
            "model":"m","temperature":0,"messages":[],"user":"alice","metadata":{"a":1}
        }));
        assert_eq!(
            key(Some("k"), "u", false, &cold),
            key(Some("k"), "u", false, &tagged)
        );
        assert_ne!(
            key(Some("k"), "u", false, &cold),
            key(Some("j"), "u", false, &cold)
        );
        assert_ne!(
            key(Some("k"), "u", false, &cold),
            key(Some("k"), "v", false, &cold)
        );
    }

    #[tokio::test]
    async fn concurrent_identical_calls_share_one_send() {
        let sends = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let call = |sends: Arc<std::sync::atomic::AtomicUsize>| {
            async move {
                sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                Ok(Arc::new(Snapshot {
                    status: StatusCode::OK,
                    headers: HeaderMap::new(),
                    body: Bytes::from_static(b"{}"),
                }))
            }
            .boxed()
        };
        let key = "test|concurrent|shared".to_owned();
        let (first, second) = tokio::join!(
            deduplicate(key.clone(), call(sends.clone())),
            deduplicate(key.clone(), call(sends.clone()))
        );
        assert_eq!(sends.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(first.0.is_ok() && second.0.is_ok());
        assert_ne!(first.1, second.1);
        // Once done, the next identical call sends again.
        let (third, joined) = deduplicate(key, call(sends.clone())).await;
        assert!(third.is_ok() && !joined);
        assert_eq!(sends.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}
