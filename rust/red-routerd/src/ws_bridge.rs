//! The `/v1/ws` WebSocket surface (legacy `src/app/api/v1/ws/route.ts`,
//! `src/lib/ws/handshake.ts`, `src/shared/utils/wsPath.ts` and the session
//! bridge `scripts/dev/v1-ws-bridge.mjs`).
//!
//! A plain `GET` answers the handshake contract: with `handshake=1` the
//! session path, the caller's authentication and the protocol (the request
//! and cancel envelopes and the live dashboard socket the dashboard dials),
//! otherwise `426 Upgrade Required` with the same protocol. A WebSocket
//! upgrade opens a session: the server greets with `session.ready`, answers
//! `ping` with `pong`, and runs each `request` envelope through the ordinary
//! chat routes of this daemon with the session's credentials (the
//! `Authorization` header, or an `api_key`, `token` or `access_token` query
//! parameter), streaming `response.start`, `response.chunk` per body chunk
//! of an event stream (or one `response.output` for another body) and
//! `response.completed` or `response.error`; `cancel` aborts an envelope in
//! flight with `response.cancelled`. Malformed envelopes answer
//! `protocol.error` with the legacy codes. The server pings every 25 seconds
//! and closes a session idle for 90 seconds.
//!
//! The legacy `wsAuth` setting (the `ws_auth` global setting, off by
//! default) decides the handshake: off, every session is admitted and the
//! chat routes check each request's credentials; on, a handshake or upgrade
//! without a valid client key answers `401 ws_auth_required` (no
//! credential) or `403 ws_auth_invalid`. The legacy dashboard session
//! cookie (`authType: "session"`) has no native counterpart. Requests run
//! in-process instead of through a loopback HTTP call, with the client
//! address of the upgrade request.
use crate::{ProviderProtocol, ProxyState};
use axum::{
    body::Body,
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        FromRequestParts, Request, State,
    },
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tower::ServiceExt;

/// Legacy `DEFAULT_WS_PATH`.
const WS_PATH: &str = "/v1/ws";
const WS_QUERY_TOKEN_KEYS: [&str; 3] = ["api_key", "token", "access_token"];
/// Legacy `WS_ALLOWED_ENDPOINTS`.
const ALLOWED_ENDPOINTS: [&str; 8] = [
    "/v1/chat/completions",
    "/api/v1/chat/completions",
    "/v1/messages",
    "/api/v1/messages",
    "/v1/responses",
    "/api/v1/responses",
    "/v1/completions",
    "/api/v1/completions",
];
/// Request headers a session forwards to its envelopes (legacy
/// `getForwardHeaders`), after the credentials.
const FORWARDED_HEADERS: [&str; 9] = [
    "cookie",
    "origin",
    "session-id",
    "session_id",
    "x-codex-installation-id",
    "x-codex-window-id",
    "x-codex-turn-metadata",
    "originator",
    "user-agent",
];
const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(25);
const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);
/// Largest non-streamed envelope answer relayed.
const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
const ABORTED: &str = "This operation was aborted";

/// The credential of a handshake: the bearer token, else the first
/// non-empty token query parameter.
fn credential(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| value.len() > 7 && value[..7].eq_ignore_ascii_case("bearer "))
        .map(|value| value[7..].trim().to_owned())
        .filter(|token| !token.is_empty());
    bearer.or_else(|| query_token(query))
}

fn query_token(query: Option<&str>) -> Option<String> {
    let pairs: Vec<(String, String)> =
        url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
    WS_QUERY_TOKEN_KEYS.iter().find_map(|name| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    })
}

fn query_flag(query: Option<&str>, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// Whether a credential is a valid client key (legacy `validateApiKey`).
async fn valid_key(state: &ProxyState, token: &str) -> bool {
    let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) else {
        return false;
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, value);
    let policies = match &state.control_plane {
        Some(control) => control.client_policies().await.ok().flatten(),
        None => None,
    };
    policies
        .as_deref()
        .unwrap_or(state.clients.as_ref())
        .authenticate(&headers, ProviderProtocol::OpenAi)
        .is_some()
}

/// JavaScript `parseInt(value, 10)`: leading digits after optional space and
/// sign, or null.
fn parse_int(value: &str) -> Option<i64> {
    let trimmed = value.trim_start();
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let end = digits
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end]
        .parse::<i64>()
        .ok()
        .map(|number| sign * number)
}

/// Legacy `LIVE_WS_PORT || 20132`.
pub(crate) fn live_port() -> Option<i64> {
    let configured = std::env::var("LIVE_WS_PORT").unwrap_or_default();
    parse_int(if configured.is_empty() {
        "20132"
    } else {
        &configured
    })
}

/// Legacy `resolveLiveWsPublicUrl`: the first `ws://` or `wss://` URL of
/// `LIVE_WS_PUBLIC_URL` and `NEXT_PUBLIC_LIVE_WS_PUBLIC_URL`.
fn live_public_url() -> Option<String> {
    ["LIVE_WS_PUBLIC_URL", "NEXT_PUBLIC_LIVE_WS_PUBLIC_URL"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|value| value.trim().to_owned())
        .find(|value| value.starts_with("ws://") || value.starts_with("wss://"))
}

/// Legacy `deriveLiveWsPath`.
fn live_path(public_url: Option<&str>) -> String {
    public_url
        .and_then(|url| url::Url::parse(url).ok())
        .map(|url| url.path().to_owned())
        .filter(|path| !path.is_empty() && path != "/")
        .unwrap_or_else(|| "/live-ws".to_owned())
}

const LIVE_CHANNELS: [&str; 3] = ["requests", "combo", "credentials"];

/// Legacy `getWsProtocol`.
fn protocol() -> Value {
    let public_url = live_public_url();
    json!({
        "request": {
            "type": "request",
            "id": "req-1",
            "payload": {"model": "openai/gpt-4.1-mini", "messages": []},
        },
        "cancel": {"type": "cancel", "id": "req-1"},
        "live": {
            "port": live_port(),
            "publicUrl": public_url,
            "path": live_path(public_url.as_deref()),
            "protocol": "json",
            "channels": LIVE_CHANNELS,
            "auth": "api-key",
            "heartbeatMs": 15000,
        },
    })
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The session's handshake verdict (legacy `authorizeWebSocketHandshake`).
struct Handshake {
    authenticated: bool,
    ws_auth: bool,
    has_credential: bool,
}

impl Handshake {
    fn authorized(&self) -> bool {
        !self.ws_auth || self.authenticated
    }

    /// Legacy refusal of an unauthorized handshake.
    fn refusal(&self) -> Response {
        let (status, code, message) = if self.has_credential {
            (
                StatusCode::FORBIDDEN,
                "ws_auth_invalid",
                "Invalid WebSocket credential",
            )
        } else {
            (
                StatusCode::UNAUTHORIZED,
                "ws_auth_required",
                "WebSocket auth required",
            )
        };
        no_store(
            (
                status,
                Json(json!({
                    "error": {"message": message, "type": "invalid_request", "code": code},
                    "wsAuth": self.ws_auth,
                    "path": WS_PATH,
                })),
            )
                .into_response(),
        )
    }

    fn auth_type(&self) -> &'static str {
        if self.authenticated {
            "api_key"
        } else {
            "none"
        }
    }
}

/// Legacy `GET /v1/ws`: the handshake, the upgrade or `426`.
pub(crate) async fn ws_route(State(state): State<ProxyState>, request: Request) -> Response {
    let (mut parts, _) = request.into_parts();
    let query = parts.uri.query().map(str::to_owned);
    let token = credential(&parts.headers, query.as_deref());
    let handshake = Handshake {
        authenticated: match &token {
            Some(token) => valid_key(&state, token).await,
            None => false,
        },
        ws_auth: match &state.control_plane {
            Some(control) => control.ws_auth().await,
            None => false,
        },
        has_credential: token.is_some(),
    };
    let upgrade = parts
        .headers
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if upgrade {
        if !handshake.authorized() {
            return handshake.refusal();
        }
        if parts.headers.get(header::SEC_WEBSOCKET_KEY).is_none() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": {
                    "message": "Missing sec-websocket-key header",
                    "code": "bad_websocket_handshake",
                }})),
            )
                .into_response();
        }
        let connect = parts
            .extensions
            .get::<axum::extract::ConnectInfo<SocketAddr>>()
            .cloned();
        let forwarded = forward_headers(&parts.headers, token.as_deref());
        let upgraded = WebSocketUpgrade::from_request_parts(&mut parts, &state).await;
        return match upgraded {
            Ok(upgrade) => upgrade.on_upgrade(move |socket| {
                Session::run(socket, state, forwarded, connect, handshake)
            }),
            Err(rejection) => rejection.into_response(),
        };
    }
    if query_flag(query.as_deref(), "handshake").as_deref() == Some("1") {
        if !handshake.authorized() {
            return handshake.refusal();
        }
        let public_url = live_public_url();
        return no_store(
            Json(json!({
                "ok": true,
                "path": WS_PATH,
                "wsAuth": handshake.ws_auth,
                "authenticated": handshake.authenticated,
                "authType": handshake.auth_type(),
                "protocol": protocol(),
                "live": {
                    "port": live_port(),
                    "publicUrl": public_url,
                    "path": live_path(public_url.as_deref()),
                    "protocol": "json",
                    "channels": LIVE_CHANNELS,
                    "auth": "api-key",
                    "description": "Real-time dashboard events via WebSocket",
                },
            }))
            .into_response(),
        );
    }
    let mut response = no_store(
        (
            StatusCode::UPGRADE_REQUIRED,
            Json(json!({
                "error": {
                    "message": "Upgrade Required",
                    "type": "invalid_request",
                    "code": "upgrade_required",
                },
                "path": WS_PATH,
                "wsAuth": handshake.ws_auth,
                "protocol": protocol(),
            })),
        )
            .into_response(),
    );
    response
        .headers_mut()
        .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    response
}

/// Legacy `getForwardHeaders`: the credential as a bearer token, then the
/// session headers the chat routes read.
fn forward_headers(headers: &HeaderMap, token: Option<&str>) -> HeaderMap {
    let mut forwarded = HeaderMap::new();
    let authorization = headers
        .get(header::AUTHORIZATION)
        .filter(|value| !value.is_empty())
        .cloned()
        .or_else(|| token.and_then(|token| HeaderValue::from_str(&format!("Bearer {token}")).ok()));
    if let Some(authorization) = authorization {
        forwarded.insert(header::AUTHORIZATION, authorization);
    }
    for name in FORWARDED_HEADERS {
        if let Some(value) = headers.get(name).filter(|value| !value.is_empty()) {
            forwarded.insert(HeaderName::from_static(name), value.clone());
        }
    }
    forwarded
}

/// Legacy `normalizeEndpoint`: a chat surface path of this server, with its
/// query, or none.
fn normalize_endpoint(raw: Option<&Value>) -> Option<String> {
    let endpoint = raw
        .and_then(Value::as_str)
        .filter(|endpoint| !endpoint.is_empty())
        .unwrap_or("/v1/chat/completions");
    let base = url::Url::parse("http://omniroute.local/").ok()?;
    let parsed = base.join(endpoint).ok()?;
    if parsed.origin() != base.origin() || !ALLOWED_ENDPOINTS.contains(&parsed.path()) {
        return None;
    }
    Some(match parsed.query().filter(|query| !query.is_empty()) {
        Some(query) => format!("{}?{query}", parsed.path()),
        None => parsed.path().to_owned(),
    })
}

fn random_session_id() -> String {
    let mut value = [0_u8; 16];
    if getrandom::fill(&mut value).is_err() {
        return "session".to_owned();
    }
    value[6] = (value[6] & 0x0f) | 0x40;
    value[8] = (value[8] & 0x3f) | 0x80;
    let hex = hex::encode(value);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Text from a byte stream, a chunk at a time, like a streaming
/// `TextDecoder`: an incomplete sequence waits for the next chunk and an
/// invalid one becomes U+FFFD.
#[derive(Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::new();
        let mut start = 0;
        loop {
            match std::str::from_utf8(&self.pending[start..]) {
                Ok(valid) => {
                    text.push_str(valid);
                    start = self.pending.len();
                    break;
                }
                Err(error) => {
                    let valid = start + error.valid_up_to();
                    text.push_str(&String::from_utf8_lossy(&self.pending[start..valid]));
                    match error.error_len() {
                        Some(length) => {
                            text.push('\u{FFFD}');
                            start = valid + length;
                        }
                        None => {
                            start = valid;
                            break;
                        }
                    }
                }
            }
        }
        self.pending.drain(..start);
        text
    }

    fn finish(&mut self) -> String {
        let tail = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        tail
    }
}

type Outbound = mpsc::UnboundedSender<Message>;
type Active = Arc<Mutex<HashMap<String, tokio::task::AbortHandle>>>;

fn send_json(outbound: &Outbound, payload: Value) {
    let _ = outbound.send(Message::Text(payload.to_string().into()));
}

fn protocol_error(outbound: &Outbound, code: &str, message: &str, id: Option<&str>) {
    send_json(
        outbound,
        json!({"type": "protocol.error", "code": code, "id": id, "message": message}),
    );
}

/// One upgraded `/v1/ws` connection.
struct Session {
    id: String,
    state: ProxyState,
    router: Option<Router>,
    headers: HeaderMap,
    connect: Option<axum::extract::ConnectInfo<SocketAddr>>,
    outbound: Outbound,
    active: Active,
}

impl Session {
    async fn run(
        socket: WebSocket,
        state: ProxyState,
        headers: HeaderMap,
        connect: Option<axum::extract::ConnectInfo<SocketAddr>>,
        handshake: Handshake,
    ) {
        let (mut sink, mut stream) = socket.split();
        let (outbound, mut queue) = mpsc::unbounded_channel::<Message>();
        let writer = tokio::spawn(async move {
            while let Some(message) = queue.recv().await {
                let closing = matches!(message, Message::Close(_));
                if sink.send(message).await.is_err() || closing {
                    break;
                }
            }
            let _ = sink.close().await;
        });
        let mut session = Session {
            id: random_session_id(),
            state,
            router: None,
            headers,
            connect,
            outbound,
            active: Arc::default(),
        };
        send_json(
            &session.outbound,
            json!({
                "type": "session.ready",
                "sessionId": session.id,
                "path": WS_PATH,
                "wsAuth": handshake.ws_auth,
                "authenticated": handshake.authenticated,
                "authType": handshake.auth_type(),
            }),
        );
        let mut last_seen = tokio::time::Instant::now();
        let mut ping = tokio::time::interval_at(last_seen + PING_INTERVAL, PING_INTERVAL);
        loop {
            tokio::select! {
                frame = stream.next() => {
                    let Some(Ok(frame)) = frame else {
                        break;
                    };
                    last_seen = tokio::time::Instant::now();
                    match frame {
                        Message::Text(text) => session.handle_text(text.as_str()),
                        Message::Binary(_) => protocol_error(
                            &session.outbound,
                            "unsupported_payload",
                            "Only UTF-8 text messages are supported",
                            None,
                        ),
                        Message::Close(_) => {
                            session.close(1000, "normal_closure");
                            break;
                        }
                        Message::Ping(_) | Message::Pong(_) => {}
                    }
                }
                _ = ping.tick() => {
                    if last_seen.elapsed() >= IDLE_TIMEOUT {
                        session.close(1001, "idle_timeout");
                        break;
                    }
                    let _ = session.outbound.send(Message::Ping(Default::default()));
                }
            }
        }
        session.abort_all();
        drop(session);
        let _ = writer.await;
    }

    fn abort_all(&self) {
        if let Ok(mut active) = self.active.lock() {
            for (_, handle) in active.drain() {
                handle.abort();
            }
        }
    }

    fn close(&self, code: u16, reason: &'static str) {
        self.abort_all();
        let _ = self.outbound.send(Message::Close(Some(CloseFrame {
            code,
            reason: axum::extract::ws::Utf8Bytes::from_static(reason),
        })));
    }

    /// Legacy `handleDataFrame` and `handleMessage`.
    fn handle_text(&mut self, raw: &str) {
        let Ok(message) = serde_json::from_str::<Value>(raw) else {
            protocol_error(
                &self.outbound,
                "invalid_json",
                "WebSocket message must be valid JSON",
                None,
            );
            return;
        };
        let Some(envelope) = message.as_object() else {
            protocol_error(
                &self.outbound,
                "invalid_envelope",
                "WebSocket message must be an object",
                None,
            );
            return;
        };
        let id = envelope
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        match envelope.get("type").and_then(Value::as_str) {
            Some("ping") => {
                send_json(
                    &self.outbound,
                    json!({"type": "pong", "sessionId": self.id}),
                );
            }
            Some("cancel") => self.cancel(id),
            Some("request") => self.request(id, envelope),
            _ => protocol_error(
                &self.outbound,
                "unsupported_type",
                "Supported message types are request, cancel, and ping",
                None,
            ),
        }
    }

    fn cancel(&self, id: Option<&str>) {
        let Some(id) = id else {
            protocol_error(
                &self.outbound,
                "invalid_cancel",
                "cancel envelopes require a string id",
                None,
            );
            return;
        };
        let handle = self
            .active
            .lock()
            .ok()
            .and_then(|mut active| active.remove(id));
        let Some(handle) = handle else {
            protocol_error(
                &self.outbound,
                "unknown_request",
                "No active request matches the provided id",
                Some(id),
            );
            return;
        };
        handle.abort();
        send_json(
            &self.outbound,
            json!({
                "type": "response.cancelled",
                "id": id,
                "code": "client_cancelled",
                "message": ABORTED,
            }),
        );
    }

    fn request(&mut self, id: Option<&str>, envelope: &serde_json::Map<String, Value>) {
        let Some(id) = id else {
            protocol_error(
                &self.outbound,
                "invalid_request_id",
                "request envelopes require a non-empty id",
                None,
            );
            return;
        };
        if self
            .active
            .lock()
            .map(|active| active.contains_key(id))
            .unwrap_or(false)
        {
            protocol_error(
                &self.outbound,
                "duplicate_request",
                "A request with this id is already in flight",
                Some(id),
            );
            return;
        }
        let Some(payload) = envelope.get("payload").and_then(Value::as_object) else {
            protocol_error(
                &self.outbound,
                "invalid_payload",
                "request envelopes require an object payload",
                Some(id),
            );
            return;
        };
        let Some(endpoint) = normalize_endpoint(envelope.get("endpoint")) else {
            protocol_error(
                &self.outbound,
                "invalid_endpoint",
                "Endpoint must target a supported /v1 chat surface",
                Some(id),
            );
            return;
        };
        let mut payload = payload.clone();
        payload.entry("stream").or_insert(Value::Bool(true));
        let router = self
            .router
            .get_or_insert_with(|| crate::router(self.state.clone()))
            .clone();
        let mut headers = self.headers.clone();
        let streamed = payload.get("stream") != Some(&Value::Bool(false));
        headers.insert(
            header::ACCEPT,
            HeaderValue::from_static(if streamed {
                "text/event-stream"
            } else {
                "application/json"
            }),
        );
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if let Ok(value) = HeaderValue::from_str(&self.id) {
            headers.insert("x-omniroute-ws-session-id", value);
        }
        if let Ok(value) = HeaderValue::from_str(id) {
            headers.insert("x-omniroute-ws-request-id", value);
        }
        let envelope = Envelope {
            id: id.to_owned(),
            endpoint,
            body: Value::Object(payload).to_string(),
            headers,
            connect: self.connect,
        };
        let outbound = self.outbound.clone();
        let active = self.active.clone();
        // Registered before the task runs, so it cannot finish first.
        let Ok(mut registry) = self.active.lock() else {
            return;
        };
        let task = tokio::spawn(envelope.execute(router, outbound, active));
        registry.insert(id.to_owned(), task.abort_handle());
    }
}

/// One `request` envelope in flight.
struct Envelope {
    id: String,
    endpoint: String,
    body: String,
    headers: HeaderMap,
    connect: Option<axum::extract::ConnectInfo<SocketAddr>>,
}

impl Envelope {
    /// Legacy `executeRequest`.
    async fn execute(self, router: Router, outbound: Outbound, active: Active) {
        let finished = |active: &Active, id: &str| {
            if let Ok(mut active) = active.lock() {
                active.remove(id);
            }
        };
        let mut request = match axum::http::Request::builder()
            .method(Method::POST)
            .uri(&self.endpoint)
            .body(Body::from(self.body))
        {
            Ok(request) => request,
            Err(error) => {
                finished(&active, &self.id);
                send_json(
                    &outbound,
                    json!({
                        "type": "response.error",
                        "id": self.id,
                        "code": "request_failed",
                        "message": error.to_string(),
                    }),
                );
                return;
            }
        };
        *request.headers_mut() = self.headers;
        if let Some(connect) = self.connect {
            request.extensions_mut().insert(connect);
        }
        let response = match router.oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let status = response.status().as_u16();
        let ok = response.status().is_success();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        send_json(
            &outbound,
            json!({
                "type": "response.start",
                "id": self.id,
                "status": status,
                "ok": ok,
                "contentType": content_type,
                "endpoint": self.endpoint,
            }),
        );
        if content_type.contains("text/event-stream") {
            let mut body = response.into_body().into_data_stream();
            let mut decoder = Utf8Decoder::default();
            while let Some(chunk) = body.next().await {
                let Ok(chunk) = chunk else {
                    break;
                };
                let text = decoder.push(&chunk);
                if !text.is_empty() {
                    send_json(
                        &outbound,
                        json!({"type": "response.chunk", "id": self.id, "chunk": text}),
                    );
                }
            }
            let tail = decoder.finish();
            if !tail.is_empty() {
                send_json(
                    &outbound,
                    json!({"type": "response.chunk", "id": self.id, "chunk": tail}),
                );
            }
            finished(&active, &self.id);
            send_json(
                &outbound,
                json!({
                    "type": if ok { "response.completed" } else { "response.error" },
                    "id": self.id,
                    "status": status,
                    "ok": ok,
                }),
            );
            return;
        }
        let bytes = axum::body::to_bytes(response.into_body(), MAX_OUTPUT_BYTES)
            .await
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let body = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.into_owned()))
        };
        finished(&active, &self.id);
        send_json(
            &outbound,
            json!({
                "type": if ok { "response.output" } else { "response.error" },
                "id": self.id,
                "status": status,
                "ok": ok,
                "body": body,
            }),
        );
        send_json(
            &outbound,
            json!({"type": "response.completed", "id": self.id, "status": status, "ok": ok}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_limited_to_the_chat_surfaces() {
        for (raw, expected) in [
            (None, Some("/v1/chat/completions")),
            (Some(json!("")), Some("/v1/chat/completions")),
            (Some(json!(5)), Some("/v1/chat/completions")),
            (
                Some(json!("/v1/messages?beta=true")),
                Some("/v1/messages?beta=true"),
            ),
            (Some(json!("/v1/responses?")), Some("/v1/responses")),
            (
                Some(json!("v1/chat/completions")),
                Some("/v1/chat/completions"),
            ),
            (Some(json!("/v1/embeddings")), None),
            (Some(json!("http://evil.example/v1/chat/completions")), None),
            (Some(json!("//evil.example/v1/chat/completions")), None),
            (
                Some(json!("http://omniroute.local/api/v1/responses")),
                Some("/api/v1/responses"),
            ),
            (Some(json!("/v1/chat/../messages")), Some("/v1/messages")),
        ] {
            assert_eq!(
                normalize_endpoint(raw.as_ref()).as_deref(),
                expected,
                "{raw:?}"
            );
        }
    }

    #[test]
    fn credentials_come_from_the_bearer_or_the_query() {
        let mut headers = HeaderMap::new();
        assert_eq!(
            credential(&headers, Some("token=%20abc%20")),
            Some("abc".to_owned())
        );
        assert_eq!(
            credential(&headers, Some("api_key=&access_token=xyz")),
            Some("xyz".to_owned())
        );
        assert_eq!(credential(&headers, None), None);
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer  key-1 "),
        );
        assert_eq!(
            credential(&headers, Some("token=abc")),
            Some("key-1".to_owned())
        );
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(
            credential(&headers, Some("token=abc")),
            Some("abc".to_owned())
        );
    }

    #[test]
    fn the_live_socket_path_and_port_follow_the_legacy_parsing() {
        assert_eq!(live_path(None), "/live-ws");
        assert_eq!(live_path(Some("wss://live.example")), "/live-ws");
        assert_eq!(live_path(Some("wss://live.example/")), "/live-ws");
        assert_eq!(live_path(Some("wss://live.example/socket")), "/socket");
        assert_eq!(parse_int("20132"), Some(20132));
        assert_eq!(parse_int(" 8080abc"), Some(8080));
        assert_eq!(parse_int("-5"), Some(-5));
        assert_eq!(parse_int("abc"), None);
    }

    #[test]
    fn the_decoder_holds_split_sequences() {
        let mut decoder = Utf8Decoder::default();
        let bytes = "é😀".as_bytes();
        assert_eq!(decoder.push(&bytes[..1]), "");
        assert_eq!(decoder.push(&bytes[1..4]), "é");
        assert_eq!(decoder.push(&bytes[4..]), "😀");
        assert_eq!(decoder.push(b"a\xffb"), "a\u{FFFD}b");
        assert_eq!(decoder.push(b"\xe2\x82"), "");
        assert_eq!(decoder.finish(), "\u{FFFD}");
    }
}
