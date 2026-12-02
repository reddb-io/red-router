//! Live dashboard event bus and socket (legacy `src/lib/events/eventBus.ts`,
//! `src/lib/events/types.ts` and `src/server/ws/liveServer.ts`).
//!
//! The bus carries the legacy dashboard events: `request.started`,
//! `request.completed` and `request.failed` from the request logger (one per
//! upstream attempt, as the legacy chat core runs once per combo target),
//! `combo.target.attempt`, `combo.target.succeeded` and `combo.target.failed`
//! from the combo loop, `credential.health.changed` from the credential
//! health sweep and `agent.task.updated` from the A2A task store. The last
//! 500 events stay in a backlog for clients that subscribe late.
//!
//! The socket listens on its own port (`LIVE_WS_PORT`, 20132 by default) on
//! loopback unless `LIVE_WS_HOST` says otherwise, and starts unless
//! `OMNIROUTE_ENABLE_LIVE_WS` is set to something other than `1` or `true`.
//! It speaks the legacy protocol: `subscribe` answers `welcome` with the
//! backlog of the subscribed channels, `ping` answers `pong`, events reach
//! the clients subscribed to their channel, and errors are
//! `{type:"error",code,message}` frames (`FORBIDDEN_ORIGIN` then close 4003,
//! `SERVER_FULL` then 1013, `UNAUTHORIZED` then 4001, `RATE_LIMITED`,
//! `PARSE_ERROR`). An upgrade with an `Origin` must match the allow-list
//! (`LIVE_WS_ALLOWED_ORIGINS`, `LIVE_WS_ALLOWED_HOSTS`, the dashboard port
//! origins); one without is accepted only on a loopback host. Every 15
//! seconds a client gets a `pong` frame and a protocol ping, and one silent
//! for 35 seconds is dropped. `POST /__omniroute_event` from loopback
//! publishes an event from another process.
//!
//! Authentication takes the `Authorization: Bearer` or `X-Live-WS-Token`
//! credential: a management credential or a client key of the default
//! tenant, since the events cover every tenant's traffic. Divergences: the
//! legacy open mode (`requireLogin` false, or a fresh loopback install with
//! no password) is not ported because the native management surface always
//! authenticates, and the legacy dashboard `auth_token` cookie has no native
//! counterpart (the native admin session is bound to a CSRF header a browser
//! socket cannot send). Request events carry zero token counts (usage
//! settles after the response), and early frames are not capped at 32
//! because the socket is read only after authentication.
use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade},
        ConnectInfo, FromRequestParts, Request, State,
    },
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use futures_util::{stream::SplitSink, SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use std::collections::{HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const DEFAULT_HOST: &str = "127.0.0.1";
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(35);
const MAX_CLIENTS: usize = 500;
const MAX_EVENTS_PER_SECOND: u32 = 100;
/// Legacy `BACKLOG_MAX`.
const BACKLOG_MAX: usize = 500;
const INTERNAL_EVENT_MAX_BYTES: usize = 1_000_000;
const INTERNAL_EVENT_PATH: &str = "/__omniroute_event";
/// Legacy `DEFAULT_ALLOWED_ORIGINS`.
const DEFAULT_ALLOWED_ORIGINS: [&str; 4] = [
    "http://127.0.0.1:20128",
    "http://localhost:20128",
    "http://[::1]:20128",
    "http://0.0.0.0:20128",
];

/// Legacy `CHANNEL_EVENTS`.
const CHANNEL_EVENTS: [(&str, &[&str]); 6] = [
    (
        "requests",
        &[
            "request.started",
            "request.streaming",
            "request.completed",
            "request.failed",
        ],
    ),
    (
        "combo",
        &[
            "combo.target.attempt",
            "combo.target.failed",
            "combo.target.succeeded",
        ],
    ),
    ("credentials", &["credential.health.changed"]),
    ("proxy", &["proxy.set_aside", "proxy.pool.exhausted"]),
    (
        "compression",
        &["compression.completed", "compression.step"],
    ),
    ("agents", &["agent.task.updated"]),
];

/// Legacy `getChannelForEvent`.
pub(crate) fn channel_for_event(event: &str) -> Option<&'static str> {
    CHANNEL_EVENTS
        .iter()
        .find(|(_, events)| events.contains(&event))
        .map(|(channel, _)| *channel)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// One published event (legacy `HistoryEntry`). A missing payload leaves
/// `data` out of the frame, as `JSON.stringify` drops `undefined`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LiveEvent {
    pub(crate) event: String,
    pub(crate) channel: &'static str,
    pub(crate) payload: Option<Value>,
    pub(crate) timestamp: Value,
}

impl LiveEvent {
    /// The `event` frame a subscribed client receives.
    fn frame(&self) -> Value {
        let mut frame = Map::new();
        frame.insert("type".to_owned(), json!("event"));
        frame.insert("channel".to_owned(), json!(self.channel));
        frame.insert("event".to_owned(), json!(self.event));
        if let Some(payload) = &self.payload {
            frame.insert("data".to_owned(), payload.clone());
        }
        Value::Object(frame)
    }

    /// A backlog row of the `welcome` frame.
    fn history(&self) -> Value {
        let mut row = Map::new();
        row.insert("event".to_owned(), json!(self.event));
        row.insert("channel".to_owned(), json!(self.channel));
        if let Some(payload) = &self.payload {
            row.insert("data".to_owned(), payload.clone());
        }
        row.insert("timestamp".to_owned(), self.timestamp.clone());
        Value::Object(row)
    }
}

/// The in-process event bus with its backlog.
pub(crate) struct Bus {
    sender: broadcast::Sender<Arc<LiveEvent>>,
    backlog: Mutex<VecDeque<Arc<LiveEvent>>>,
}

impl Bus {
    pub(crate) fn new() -> Self {
        Self {
            sender: broadcast::channel(1024).0,
            backlog: Mutex::new(VecDeque::new()),
        }
    }

    /// Legacy `publishDashboardEvent`: false for an event outside every
    /// channel.
    pub(crate) fn publish(&self, event: &str, payload: Option<Value>, timestamp: Value) -> bool {
        let Some(channel) = channel_for_event(event) else {
            return false;
        };
        let event = Arc::new(LiveEvent {
            event: event.to_owned(),
            channel,
            payload,
            timestamp,
        });
        if let Ok(mut backlog) = self.backlog.lock() {
            backlog.push_back(event.clone());
            if backlog.len() > BACKLOG_MAX {
                backlog.pop_front();
            }
        }
        let _ = self.sender.send(event);
        true
    }

    fn subscribe(&self) -> broadcast::Receiver<Arc<LiveEvent>> {
        self.sender.subscribe()
    }

    /// The backlog of the given channels, oldest first.
    pub(crate) fn backlog(&self, channels: &HashSet<String>) -> Vec<Arc<LiveEvent>> {
        self.backlog
            .lock()
            .map(|backlog| {
                backlog
                    .iter()
                    .filter(|event| channels.contains(event.channel))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

static BUS: LazyLock<Bus> = LazyLock::new(Bus::new);

/// Publish a dashboard event now (legacy `emit`).
pub(crate) fn publish(event: &str, payload: Value) {
    BUS.publish(event, Some(payload), json!(now_ms()));
}

// ---- request and combo events ----------------------------------------------

/// An upstream attempt the dashboard shows in flight (legacy chat core
/// `traceId`).
#[derive(Clone, Debug)]
pub(crate) struct AttemptStart {
    pub(crate) id: String,
    pub(crate) target_index: usize,
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) started: Instant,
}

impl AttemptStart {
    /// Legacy combo `modelStr`: the target's `provider/model`.
    fn model_str(&self) -> String {
        if self.provider.is_empty() {
            self.model.clone()
        } else {
            format!("{}/{}", self.provider, self.model)
        }
    }
}

fn or_unknown(value: &str) -> &str {
    if value.is_empty() {
        "unknown"
    } else {
        value
    }
}

/// Legacy `request.started` payload.
pub(crate) fn started_payload(start: &AttemptStart, combo: Option<&str>, timestamp: i64) -> Value {
    let mut payload = json!({
        "id": start.id,
        "model": or_unknown(&start.model),
        "provider": or_unknown(&start.provider),
        "timestamp": timestamp,
    });
    if let Some(combo) = combo.filter(|combo| !combo.is_empty()) {
        payload["comboName"] = json!(combo);
    }
    payload
}

/// Legacy `resolveRequestLifecycleEvent`: the event name and payload of a
/// finished attempt.
pub(crate) fn finished_payload(
    start: &AttemptStart,
    status: Option<u16>,
    error: &str,
    combo: Option<&str>,
    latency_ms: u64,
) -> (&'static str, Value) {
    let succeeded = status.is_some_and(|status| (200..400).contains(&status)) && error.is_empty();
    let combo = combo.filter(|combo| !combo.is_empty());
    if succeeded {
        let mut payload = json!({
            "id": start.id,
            "status": "success",
            "model": or_unknown(&start.model),
            "provider": or_unknown(&start.provider),
            "tokensInput": 0,
            "tokensOutput": 0,
            "latencyMs": latency_ms,
        });
        if let Some(combo) = combo {
            payload["comboName"] = json!(combo);
        }
        return ("request.completed", payload);
    }
    let message = match (error.is_empty(), status) {
        (false, _) => error.to_owned(),
        (true, Some(status)) => format!("HTTP {status}"),
        (true, None) => "HTTP undefined".to_owned(),
    };
    let mut payload = Map::new();
    payload.insert("id".to_owned(), json!(start.id));
    payload.insert(
        "error".to_owned(),
        json!(crate::error_sanitization::sanitize_error_message(&message)),
    );
    if let Some(status) = status {
        payload.insert("statusCode".to_owned(), json!(status));
    }
    payload.insert("latencyMs".to_owned(), json!(latency_ms));
    if !start.model.is_empty() {
        payload.insert("model".to_owned(), json!(start.model));
    }
    if !start.provider.is_empty() {
        payload.insert("provider".to_owned(), json!(start.provider));
    }
    ("request.failed", Value::Object(payload))
}

/// Emit `request.started` and, inside a combo, `combo.target.attempt`.
pub(crate) fn attempt_started(start: &AttemptStart, combo: Option<&str>, strategy: &str) {
    let timestamp = now_ms();
    publish("request.started", started_payload(start, combo, timestamp));
    if let Some(combo) = combo {
        publish(
            "combo.target.attempt",
            json!({
                "comboName": combo,
                "targetIndex": start.target_index,
                "provider": start.provider,
                "model": start.model_str(),
                "timestamp": timestamp,
                "strategy": strategy,
            }),
        );
    }
}

/// Emit the terminal request event and, inside a combo, the target outcome.
/// `combo_elapsed_ms` is the time since the combo began (legacy
/// `Date.now() - deps.startTime`).
pub(crate) fn attempt_finished(
    start: &AttemptStart,
    status: Option<u16>,
    error: &str,
    combo: Option<&str>,
    combo_elapsed_ms: u64,
) {
    let (event, payload) = finished_payload(start, status, error, combo, elapsed_ms(start.started));
    let failure = payload.get("error").cloned();
    publish(event, payload);
    if let Some(combo) = combo {
        let mut outcome = json!({
            "comboName": combo,
            "targetIndex": start.target_index,
            "provider": start.provider,
            "model": start.model_str(),
            "latencyMs": combo_elapsed_ms,
        });
        let event = match failure {
            Some(error) => {
                outcome["error"] = error;
                "combo.target.failed"
            }
            None => "combo.target.succeeded",
        };
        publish(event, outcome);
    }
}

// ---- configuration -----------------------------------------------------------

fn csv(value: Option<&str>) -> HashSet<String> {
    value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "::1" | "localhost")
}

/// Legacy `isLiveWsEnabled`: on unless `OMNIROUTE_ENABLE_LIVE_WS` is set to
/// something other than `1` or `true`.
pub(crate) fn enabled(value: Option<&str>) -> bool {
    value.is_none_or(|value| value == "1" || value.to_lowercase() == "true")
}

/// The socket's host and origin policy (legacy `liveServerAllowList.ts`).
#[derive(Clone, Debug)]
pub(crate) struct LiveConfig {
    pub(crate) host: String,
    allowed_origins: HashSet<String>,
    allowed_hosts: HashSet<String>,
}

impl LiveConfig {
    pub(crate) fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let present = |name: &str| lookup(name).filter(|value| !value.is_empty());
        let mut allowed_origins: HashSet<String> = DEFAULT_ALLOWED_ORIGINS
            .iter()
            .map(|origin| (*origin).to_owned())
            .collect();
        if let Some(port) = present("PORT").or_else(|| present("DASHBOARD_PORT")) {
            if port != "20128" {
                for host in ["127.0.0.1", "localhost", "[::1]", "0.0.0.0"] {
                    allowed_origins.insert(format!("http://{host}:{port}"));
                }
            }
        }
        allowed_origins.extend(csv(lookup("LIVE_WS_ALLOWED_ORIGINS").as_deref()));
        Self {
            host: present("LIVE_WS_HOST").unwrap_or_else(|| DEFAULT_HOST.to_owned()),
            allowed_origins,
            allowed_hosts: csv(lookup("LIVE_WS_ALLOWED_HOSTS").as_deref()),
        }
    }

    /// Legacy `isOriginAllowed`.
    pub(crate) fn origin_allowed(&self, origin: Option<&str>) -> bool {
        let Some(origin) = origin.filter(|origin| !origin.is_empty()) else {
            return loopback_host(&self.host);
        };
        if self.allowed_origins.contains(origin) {
            return true;
        }
        if self.allowed_hosts.is_empty() {
            return false;
        }
        let Ok(url) = url::Url::parse(origin) else {
            return false;
        };
        let Some(hostname) = url.host_str() else {
            return false;
        };
        let host = match url.port() {
            Some(port) => format!("{hostname}:{port}"),
            None => hostname.to_owned(),
        };
        self.allowed_hosts.contains(&host) || self.allowed_hosts.contains(hostname)
    }
}

// ---- authentication -----------------------------------------------------------

/// Legacy `extractBearerToken` (`/^Bearer\s+(.+)$/i`), then
/// `extractAltTokenHeader`.
pub(crate) fn connection_token(headers: &HeaderMap) -> Option<String> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let scheme = value.get(..6)?;
            let rest = value.get(6..)?;
            (scheme.eq_ignore_ascii_case("bearer")
                && rest.starts_with(|character: char| character.is_ascii_whitespace()))
            .then(|| rest.trim_start().to_owned())
        })
        .filter(|token| !token.is_empty());
    bearer.or_else(|| {
        headers
            .get("x-live-ws-token")
            .and_then(|value| value.to_str().ok())
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
    })
}

/// Legacy `authorizeConnection`: a management credential or a client key of
/// the default tenant.
async fn authorize(state: &crate::ProxyState, headers: &HeaderMap) -> Result<(), &'static str> {
    let Some(token) = connection_token(headers) else {
        return Err("Missing token");
    };
    let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) else {
        return Err("Invalid API key");
    };
    let mut credential = HeaderMap::new();
    credential.insert(header::AUTHORIZATION, value);
    let admitted = match &state.control_plane {
        Some(control) => {
            crate::control_plane::registered_keys::instance_caller(control, state, &credential)
                .await
                .map_err(|_| "Auth system unavailable")?
        }
        None => state
            .clients
            .authenticate(&credential, crate::ProviderProtocol::OpenAi)
            .is_some(),
    };
    if admitted {
        Ok(())
    } else {
        Err("Invalid API key")
    }
}

// ---- protocol -------------------------------------------------------------------

fn error_frame(code: &str, message: &str) -> Value {
    json!({ "type": "error", "code": code, "message": message })
}

/// One authorized client's protocol state (legacy `ClientState`).
pub(crate) struct Client {
    session_id: String,
    subscribed: HashSet<String>,
    last_activity: Instant,
    counter: u32,
    counter_reset: Instant,
}

impl Client {
    pub(crate) fn new(session_id: String, now: Instant) -> Self {
        Self {
            session_id,
            subscribed: HashSet::new(),
            last_activity: now,
            counter: 0,
            counter_reset: now,
        }
    }

    pub(crate) fn subscribed(&self, channel: &str) -> bool {
        self.subscribed.contains(channel)
    }

    /// Legacy `handleMessage`: the frame to answer, if any. A `channels` that
    /// is not an array subscribes to nothing.
    pub(crate) fn handle(
        &mut self,
        raw: &str,
        now: Instant,
        server_time_ms: i64,
        bus: &Bus,
    ) -> Option<Value> {
        if now.duration_since(self.counter_reset) > Duration::from_secs(1) {
            self.counter = 0;
            self.counter_reset = now;
        }
        self.counter = self.counter.saturating_add(1);
        if self.counter > MAX_EVENTS_PER_SECOND {
            return Some(error_frame("RATE_LIMITED", "Too many messages"));
        }
        let Ok(message) = serde_json::from_str::<Value>(raw) else {
            return Some(error_frame("PARSE_ERROR", "Invalid JSON"));
        };
        self.last_activity = now;
        match message.get("type").and_then(Value::as_str) {
            Some("subscribe") => {
                let channels = message.get("channels");
                self.subscribed = channels
                    .and_then(Value::as_array)
                    .map(|channels| {
                        channels
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let history = bus.backlog(&self.subscribed);
                let mut welcome = Map::new();
                welcome.insert("type".to_owned(), json!("welcome"));
                welcome.insert("version".to_owned(), json!("1.0.0"));
                welcome.insert("sessionId".to_owned(), json!(self.session_id));
                welcome.insert("serverTime".to_owned(), json!(server_time_ms));
                if let Some(channels) = channels {
                    welcome.insert("channels".to_owned(), channels.clone());
                }
                welcome.insert("backlog".to_owned(), json!(history.len()));
                welcome.insert(
                    "data".to_owned(),
                    Value::Array(history.iter().map(|event| event.history()).collect()),
                );
                Some(Value::Object(welcome))
            }
            Some("ping") => Some(json!({ "type": "pong" })),
            _ => None,
        }
    }
}

/// Legacy `randomUUID().slice(0, 8)`.
fn session_id() -> String {
    let mut value = [0_u8; 4];
    if getrandom::fill(&mut value).is_err() {
        return "session0".to_owned();
    }
    hex::encode(value)
}

// ---- server ---------------------------------------------------------------------

struct LiveServer {
    config: LiveConfig,
    state: RwLock<crate::ProxyState>,
    clients: AtomicUsize,
}

impl LiveServer {
    fn current_state(&self) -> Option<crate::ProxyState> {
        self.state.read().ok().map(|state| state.clone())
    }
}

type Shared = Arc<LiveServer>;

/// Releases a client slot when its connection ends.
struct Slot(Shared);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.clients.fetch_sub(1, Ordering::SeqCst);
    }
}

type Sink = SplitSink<WebSocket, Message>;

async fn send(sink: &mut Sink, frame: &Value) -> bool {
    sink.send(Message::Text(frame.to_string().into()))
        .await
        .is_ok()
}

async fn refuse(sink: &mut Sink, code: &str, message: &str, close: u16, reason: &'static str) {
    let _ = send(sink, &error_frame(code, message)).await;
    let _ = sink
        .send(Message::Close(Some(CloseFrame {
            code: close,
            reason: Utf8Bytes::from_static(reason),
        })))
        .await;
}

async fn connection(socket: WebSocket, server: Shared, headers: HeaderMap) {
    let (mut sink, mut stream) = socket.split();
    let origin_allowed = match headers.get(header::ORIGIN) {
        None => server.config.origin_allowed(None),
        Some(origin) => origin
            .to_str()
            .is_ok_and(|origin| server.config.origin_allowed(Some(origin))),
    };
    if !origin_allowed {
        refuse(
            &mut sink,
            "FORBIDDEN_ORIGIN",
            "Origin not allowed",
            4003,
            "Forbidden origin",
        )
        .await;
        return;
    }
    if server.clients.load(Ordering::SeqCst) >= MAX_CLIENTS {
        refuse(
            &mut sink,
            "SERVER_FULL",
            "Max clients reached",
            1013,
            "Server full",
        )
        .await;
        return;
    }
    let authorized = match server.current_state() {
        Some(state) => authorize(&state, &headers).await,
        None => Err("Auth system unavailable"),
    };
    if let Err(message) = authorized {
        refuse(&mut sink, "UNAUTHORIZED", message, 4001, "Unauthorized").await;
        return;
    }
    server.clients.fetch_add(1, Ordering::SeqCst);
    let _slot = Slot(server.clone());
    let mut client = Client::new(session_id(), Instant::now());
    let mut events = BUS.subscribe();
    let mut heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + HEARTBEAT_INTERVAL,
        HEARTBEAT_INTERVAL,
    );
    loop {
        tokio::select! {
            frame = stream.next() => {
                let raw = match frame {
                    Some(Ok(Message::Text(text))) => text.as_str().to_owned(),
                    Some(Ok(Message::Binary(bytes))) => String::from_utf8_lossy(&bytes).into_owned(),
                    Some(Ok(Message::Pong(_))) => {
                        client.last_activity = Instant::now();
                        continue;
                    }
                    Some(Ok(Message::Ping(_))) => continue,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                };
                if let Some(reply) = client.handle(&raw, Instant::now(), now_ms(), &BUS) {
                    if !send(&mut sink, &reply).await {
                        return;
                    }
                }
            }
            event = events.recv() => match event {
                Ok(event) => {
                    if client.subscribed(event.channel) && !send(&mut sink, &event.frame()).await {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            },
            _ = heartbeat.tick() => {
                if client.last_activity.elapsed() > HEARTBEAT_TIMEOUT {
                    return;
                }
                if !send(&mut sink, &json!({ "type": "pong" })).await
                    || sink.send(Message::Ping(Bytes::new())).await.is_err()
                {
                    return;
                }
            }
        }
    }
}

/// Legacy `isLoopbackRequest`.
fn loopback_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip == Ipv4Addr::LOCALHOST,
        IpAddr::V6(ip) => {
            ip == Ipv6Addr::LOCALHOST || ip.to_ipv4_mapped() == Some(Ipv4Addr::LOCALHOST)
        }
    }
}

fn ok_response(status: StatusCode, ok: bool) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        json!({ "ok": ok }).to_string(),
    )
        .into_response()
}

/// JavaScript `Number(value)` for the JSON values an event body carries.
fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(value)) => f64::from(u8::from(*value)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let text = text.trim();
            match text {
                "" => 0.0,
                "Infinity" | "+Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ => text
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite())
                    .unwrap_or(f64::NAN),
            }
        }
        Some(_) => f64::NAN,
    }
}

fn number_value(number: f64) -> Value {
    if number.is_finite() && number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        json!(number as i64)
    } else {
        serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number)
    }
}

/// Legacy `handleInternalEventRequest`: the status and `ok` of an event
/// body from a loopback peer.
pub(crate) fn internal_event(bus: &Bus, body: &[u8]) -> (StatusCode, bool) {
    let text = String::from_utf8_lossy(body);
    let parsed = if text.is_empty() {
        json!({})
    } else {
        match serde_json::from_str::<Value>(&text) {
            Ok(parsed) => parsed,
            Err(_) => return (StatusCode::BAD_REQUEST, false),
        }
    };
    let Some(event) = parsed
        .get("event")
        .and_then(Value::as_str)
        .filter(|event| channel_for_event(event).is_some())
    else {
        return (StatusCode::BAD_REQUEST, false);
    };
    let timestamp = js_number(parsed.get("timestamp"));
    let timestamp = if timestamp.is_nan() || timestamp == 0.0 {
        json!(now_ms())
    } else {
        number_value(timestamp)
    };
    let ok = bus.publish(event, parsed.get("payload").cloned(), timestamp);
    (
        if ok {
            StatusCode::ACCEPTED
        } else {
            StatusCode::BAD_REQUEST
        },
        ok,
    )
}

async fn internal_event_request(parts: &Parts, body: Body) -> Response {
    let url = parts.uri.path_and_query().map_or("", |path| path.as_str());
    if parts.method != Method::POST || url != INTERNAL_EVENT_PATH {
        return StatusCode::NOT_FOUND.into_response();
    }
    let peer = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    if !peer.is_some_and(loopback_peer) {
        return ok_response(StatusCode::FORBIDDEN, false);
    }
    let Ok(bytes) = axum::body::to_bytes(body, INTERNAL_EVENT_MAX_BYTES).await else {
        return ok_response(StatusCode::BAD_REQUEST, false);
    };
    let (status, ok) = internal_event(&BUS, &bytes);
    ok_response(status, ok)
}

async fn entry(State(server): State<Shared>, request: Request) -> Response {
    let (mut parts, body) = request.into_parts();
    let upgrade = parts
        .headers
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if !upgrade {
        return internal_event_request(&parts, body).await;
    }
    let headers = parts.headers.clone();
    match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(upgrade) => upgrade.on_upgrade(move |socket| connection(socket, server, headers)),
        Err(rejection) => rejection.into_response(),
    }
}

async fn run(listener: tokio::net::TcpListener, server: Shared) -> std::io::Result<()> {
    let app = Router::new().fallback(entry).with_state(server);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// Serve the live dashboard socket on a bound listener with the
/// environment's origin policy.
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: crate::ProxyState,
) -> std::io::Result<()> {
    let server = Arc::new(LiveServer {
        config: LiveConfig::from_lookup(|name| std::env::var(name).ok()),
        state: RwLock::new(state),
        clients: AtomicUsize::new(0),
    });
    run(listener, server).await
}

static RUNNING: OnceLock<Shared> = OnceLock::new();

/// Start the live dashboard socket once per process (the legacy auto-start),
/// or point the running one at a reloaded proxy state. A port that cannot
/// be bound is logged and the daemon keeps serving.
pub fn spawn(state: crate::ProxyState) {
    if let Some(server) = RUNNING.get() {
        if let Ok(mut current) = server.state.write() {
            *current = state;
        }
        return;
    }
    let lookup = |name: &str| std::env::var(name).ok();
    if !enabled(lookup("OMNIROUTE_ENABLE_LIVE_WS").as_deref()) {
        return;
    }
    let Some(port) = crate::ws_bridge::live_port().and_then(|port| u16::try_from(port).ok()) else {
        eprintln!("Live dashboard WebSocket not started: invalid LIVE_WS_PORT");
        return;
    };
    let server = Arc::new(LiveServer {
        config: LiveConfig::from_lookup(lookup),
        state: RwLock::new(state),
        clients: AtomicUsize::new(0),
    });
    if RUNNING.set(server.clone()).is_err() {
        return;
    }
    tokio::spawn(async move {
        let host = server.config.host.clone();
        match tokio::net::TcpListener::bind((host.as_str(), port)).await {
            Ok(listener) => {
                println!("Live dashboard WebSocket server listening on {host}:{port}");
                if let Err(error) = run(listener, server).await {
                    eprintln!("Live dashboard WebSocket stopped: {error}");
                }
            }
            Err(error) => eprintln!("Live dashboard WebSocket failed to start: {error}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> AttemptStart {
        AttemptStart {
            id: "req-0".to_owned(),
            target_index: 1,
            provider: "openai".to_owned(),
            model: "gpt-4o".to_owned(),
            started: Instant::now(),
        }
    }

    #[test]
    fn events_map_to_the_legacy_channels() {
        assert_eq!(channel_for_event("request.started"), Some("requests"));
        assert_eq!(channel_for_event("combo.target.failed"), Some("combo"));
        assert_eq!(
            channel_for_event("credential.health.changed"),
            Some("credentials")
        );
        assert_eq!(channel_for_event("proxy.set_aside"), Some("proxy"));
        assert_eq!(channel_for_event("compression.step"), Some("compression"));
        assert_eq!(channel_for_event("agent.task.updated"), Some("agents"));
        assert_eq!(channel_for_event("request"), None);
    }

    #[test]
    fn the_backlog_keeps_the_last_500_events_per_channel() {
        let bus = Bus::new();
        assert!(!bus.publish("nope", None, json!(1)));
        for index in 0..502 {
            assert!(bus.publish("request.started", Some(json!({"i": index})), json!(index)));
        }
        bus.publish("credential.health.changed", None, json!(7));
        let requests = bus.backlog(&HashSet::from(["requests".to_owned()]));
        assert_eq!(requests.len(), 499);
        assert_eq!(requests[0].payload, Some(json!({"i": 3})));
        let credentials = bus.backlog(&HashSet::from(["credentials".to_owned()]));
        assert_eq!(
            credentials[0].history(),
            json!({"event":"credential.health.changed","channel":"credentials","timestamp":7})
        );
        assert_eq!(
            requests[0].frame(),
            json!({"type":"event","channel":"requests","event":"request.started","data":{"i":3}})
        );
    }

    #[test]
    fn the_protocol_answers_subscribe_ping_and_bad_frames() {
        let bus = Bus::new();
        bus.publish("combo.target.attempt", Some(json!({"a": 1})), json!(5));
        bus.publish("request.started", Some(json!({"r": 1})), json!(6));
        let now = Instant::now();
        let mut client = Client::new("abcd1234".to_owned(), now);
        assert_eq!(
            client.handle("{", now, 9, &bus),
            Some(json!({"type":"error","code":"PARSE_ERROR","message":"Invalid JSON"}))
        );
        assert_eq!(
            client.handle(r#"{"type":"ping"}"#, now, 9, &bus),
            Some(json!({"type":"pong"}))
        );
        assert_eq!(client.handle(r#"{"type":"other"}"#, now, 9, &bus), None);
        let welcome = client
            .handle(
                r#"{"type":"subscribe","channels":["combo","agents"]}"#,
                now,
                9,
                &bus,
            )
            .unwrap();
        assert_eq!(
            welcome,
            json!({
                "type":"welcome","version":"1.0.0","sessionId":"abcd1234","serverTime":9,
                "channels":["combo","agents"],"backlog":1,
                "data":[{"event":"combo.target.attempt","channel":"combo","data":{"a":1},"timestamp":5}]
            })
        );
        assert!(client.subscribed("combo") && !client.subscribed("requests"));
        let welcome = client
            .handle(r#"{"type":"subscribe","channels":"combo"}"#, now, 9, &bus)
            .unwrap();
        assert_eq!(welcome["backlog"], 0);
        assert!(!client.subscribed("combo"));
        let mut limited = Client::new("x".to_owned(), now);
        for _ in 0..100 {
            assert_ne!(
                limited
                    .handle("1", now, 0, &bus)
                    .map(|frame| frame["code"].clone()),
                Some(json!("RATE_LIMITED"))
            );
        }
        assert_eq!(
            limited.handle("1", now, 0, &bus),
            Some(json!({"type":"error","code":"RATE_LIMITED","message":"Too many messages"}))
        );
        let later = now + Duration::from_millis(1_001);
        assert_eq!(limited.handle("1", later, 0, &bus), None);
    }

    #[test]
    fn origins_follow_the_legacy_allow_list() {
        let config = LiveConfig::from_lookup(|name| match name {
            "PORT" => Some("3000".to_owned()),
            "LIVE_WS_ALLOWED_ORIGINS" => Some(" https://dash.example , ".to_owned()),
            "LIVE_WS_ALLOWED_HOSTS" => Some("lan.example:8443,box.local".to_owned()),
            _ => None,
        });
        for origin in [
            "http://localhost:20128",
            "http://[::1]:3000",
            "https://dash.example",
            "https://lan.example:8443",
            "http://box.local:9999",
        ] {
            assert!(config.origin_allowed(Some(origin)), "{origin}");
        }
        for origin in ["https://evil.example", "https://lan.example", "null"] {
            assert!(!config.origin_allowed(Some(origin)), "{origin}");
        }
        assert!(config.origin_allowed(None) && config.origin_allowed(Some("")));
        let lan =
            LiveConfig::from_lookup(|name| (name == "LIVE_WS_HOST").then(|| "0.0.0.0".to_owned()));
        assert!(!lan.origin_allowed(None));
        assert!(enabled(None) && enabled(Some("TRUE")) && enabled(Some("1")));
        assert!(!enabled(Some("0")) && !enabled(Some("yes")));
    }

    #[test]
    fn tokens_come_from_the_bearer_or_the_live_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer   k-1"),
        );
        assert_eq!(connection_token(&headers).as_deref(), Some("k-1"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic k-1"));
        assert_eq!(connection_token(&headers), None);
        headers.insert("x-live-ws-token", HeaderValue::from_static("k-2"));
        assert_eq!(connection_token(&headers).as_deref(), Some("k-2"));
    }

    #[test]
    fn request_payloads_follow_the_lifecycle_resolver() {
        let attempt = start();
        assert_eq!(
            started_payload(&attempt, Some("my-combo"), 10),
            json!({"id":"req-0","model":"gpt-4o","provider":"openai","timestamp":10,"comboName":"my-combo"})
        );
        assert_eq!(
            finished_payload(&attempt, Some(200), "", None, 12),
            (
                "request.completed",
                json!({"id":"req-0","status":"success","model":"gpt-4o","provider":"openai","tokensInput":0,"tokensOutput":0,"latencyMs":12})
            )
        );
        assert_eq!(
            finished_payload(&attempt, Some(429), "", Some(""), 3),
            (
                "request.failed",
                json!({"id":"req-0","error":"HTTP 429","statusCode":429,"latencyMs":3,"model":"gpt-4o","provider":"openai"})
            )
        );
        let bare = AttemptStart {
            provider: String::new(),
            model: String::new(),
            ..start()
        };
        assert_eq!(
            finished_payload(&bare, Some(200), "stream_interrupted", None, 1).1,
            json!({"id":"req-0","error":"stream_interrupted","statusCode":200,"latencyMs":1})
        );
        assert_eq!(started_payload(&bare, None, 1)["model"], "unknown");
    }

    #[test]
    fn internal_events_validate_names_and_timestamps() {
        let bus = Bus::new();
        assert_eq!(internal_event(&bus, b"{"), (StatusCode::BAD_REQUEST, false));
        assert_eq!(
            internal_event(&bus, br#"{"event":"nope"}"#),
            (StatusCode::BAD_REQUEST, false)
        );
        assert_eq!(internal_event(&bus, b""), (StatusCode::BAD_REQUEST, false));
        assert_eq!(
            internal_event(
                &bus,
                br#"{"event":"credential.health.changed","payload":{"x":1},"timestamp":"42"}"#
            ),
            (StatusCode::ACCEPTED, true)
        );
        assert_eq!(
            internal_event(&bus, br#"{"event":"agent.task.updated","timestamp":0}"#),
            (StatusCode::ACCEPTED, true)
        );
        let credentials = bus.backlog(&HashSet::from(["credentials".to_owned()]));
        assert_eq!(credentials[0].timestamp, json!(42));
        assert_eq!(credentials[0].payload, Some(json!({"x":1})));
        let agents = bus.backlog(&HashSet::from(["agents".to_owned()]));
        assert!(agents[0].timestamp.as_i64().is_some_and(|at| at > 42));
        assert_eq!(agents[0].payload, None);
        assert!(loopback_peer("::ffff:127.0.0.1".parse().unwrap()));
        assert!(loopback_peer("::1".parse().unwrap()));
        assert!(!loopback_peer("127.0.0.2".parse().unwrap()));
    }
}
