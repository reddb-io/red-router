//! The Conductor bridge and its routes (legacy `src/lib/conductor/boot.ts`,
//! `bridge.ts`, `hubProxy.ts`, `fleetSkills.ts`, `faroProxy.ts`,
//! `src/lib/db/conductorBridge.ts`, the `/api/conductor/*` routes and the
//! delegation of `POST /api/a2a/tasks`).
//!
//! The OmniConductor hub is configured by the environment like the legacy:
//! `CONDUCTOR_HUB_URL` and `CONDUCTOR_HUB_TOKEN` (the bridge, the fleet
//! snapshot, the task detail and cancel and the fleet skills),
//! `CONDUCTOR_ORCHESTRATOR_TOKEN` (task creation, falling back to the hub
//! token) and `CONDUCTOR_SPOKESPERSON_URL` (Faro, default
//! `http://127.0.0.1:7920`). The tokens stay server-side: the browser only
//! sees the whitelisted shapes of `crate::conductor`.
//!
//! With a hub configured, the bridge follows its event feed
//! (`/v1/events?last_event_id=`) and mirrors each task into the A2A task
//! store as a `conductor` task (its hub id in `metadata.conductor.task_id`),
//! persisting the cursor after every event in `redrouter_conductor_state`
//! so a restart resumes where it stopped; it reconnects with exponential
//! backoff (1 s doubling to 30 s) and a hub outage never propagates.
//! Deliberate differences: mirrored tasks are exempt from the five-minute
//! A2A lifetime and the restart sweep (the hub owns their lifecycle; the
//! legacy lifetime failed every coding task after five minutes), the mirror
//! index is the durable task store instead of process memory, hub answers
//! are capped at 4 MiB and an event frame at 1 MiB, and hub calls other
//! than the event feed time out after 30 seconds.
use super::*;
use crate::conductor::{self, Delegation, SseParser};
use axum::body::Bytes;
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) const CREATE_STATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_conductor_state (name TEXT PRIMARY KEY, value TEXT NOT NULL)";
/// The hub event cursor (legacy `key_value` `conductor`/`last_event_id`).
pub(crate) const CURSOR: &str = "last_event_id";
/// Legacy `CACHE_TTL_MS` of the fleet skills.
const SKILLS_TTL: Duration = Duration::from_secs(60);
/// Legacy `BACKOFF_CAP_MS`.
const BACKOFF_CAP: Duration = Duration::from_secs(30);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
/// Legacy `DEFAULT_FARO_URL`.
const DEFAULT_FARO_URL: &str = "http://127.0.0.1:7920";
const HUB_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;
const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// The OmniConductor hub configuration.
#[derive(Clone, Debug, Default)]
pub struct ConductorHub {
    /// `CONDUCTOR_HUB_URL`; no hub when unset.
    pub url: Option<String>,
    /// `CONDUCTOR_HUB_TOKEN`.
    pub token: String,
    /// `CONDUCTOR_ORCHESTRATOR_TOKEN`.
    pub orchestrator_token: Option<String>,
    /// `CONDUCTOR_SPOKESPERSON_URL`.
    pub spokesperson_url: Option<String>,
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

impl ConductorHub {
    /// The legacy environment variables.
    pub fn from_env() -> Self {
        Self {
            url: env_value("CONDUCTOR_HUB_URL"),
            token: env_value("CONDUCTOR_HUB_TOKEN").unwrap_or_default(),
            orchestrator_token: env_value("CONDUCTOR_ORCHESTRATOR_TOKEN"),
            spokesperson_url: env_value("CONDUCTOR_SPOKESPERSON_URL"),
        }
    }
}

/// The bridge state of a control plane.
pub(crate) struct Bridge {
    hub: Mutex<ConductorHub>,
    client: reqwest::Client,
    skills: Mutex<Option<(Instant, Vec<Value>)>>,
    /// Legacy `lastFleetTaskStates`: `None` until a snapshot was seen.
    fleet_states: Mutex<Option<HashMap<String, String>>>,
    bridge_started: AtomicBool,
}

impl Bridge {
    pub(crate) fn from_env() -> Self {
        Self {
            hub: Mutex::new(ConductorHub::from_env()),
            client: reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_default(),
            skills: Mutex::new(None),
            fleet_states: Mutex::new(None),
            bridge_started: AtomicBool::new(false),
        }
    }
}

/// Why a hub call failed: the hub's status, or none (offline).
type HubResult<T> = Result<T, Option<u16>>;

async fn capped_body(response: reqwest::Response, cap: usize) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.ok()?;
        if body.len() + chunk.len() > cap {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

async fn json_answer(response: reqwest::Response) -> Option<Value> {
    serde_json::from_slice(&capped_body(response, MAX_ANSWER_BYTES).await?).ok()
}

impl ControlPlane {
    fn conductor_hub(&self) -> ConductorHub {
        match self.0.conductor.hub.lock() {
            Ok(hub) => hub.clone(),
            Err(_) => ConductorHub::default(),
        }
    }

    /// Replace the hub configuration (the environment by default).
    pub fn set_conductor_hub(&self, hub: ConductorHub) {
        if let Ok(mut current) = self.0.conductor.hub.lock() {
            *current = hub;
        }
        if let Ok(mut skills) = self.0.conductor.skills.lock() {
            *skills = None;
        }
    }

    /// Legacy `hubGet`: a hub JSON answer, `Err` when the hub is unset,
    /// unreachable or answers an error.
    async fn hub_get(&self, path: &str) -> HubResult<Value> {
        let hub = self.conductor_hub();
        let url = hub.url.ok_or(None)?;
        let response = self
            .0
            .conductor
            .client
            .get(format!("{url}{path}"))
            .bearer_auth(&hub.token)
            .timeout(HUB_TIMEOUT)
            .send()
            .await
            .map_err(|_| None)?;
        if !response.status().is_success() {
            return Err(Some(response.status().as_u16()));
        }
        json_answer(response).await.ok_or(None)
    }

    /// Legacy `getFleetSkills`: the fleet section of the Agent Cards,
    /// cached for 60 seconds, empty on any failure.
    pub(crate) async fn conductor_fleet_skills(&self) -> Vec<Value> {
        if self.conductor_hub().url.is_none() {
            return Vec::new();
        }
        if let Ok(cache) = self.0.conductor.skills.lock() {
            if let Some((at, skills)) = cache.as_ref() {
                if at.elapsed() < SKILLS_TTL {
                    return skills.clone();
                }
            }
        }
        let skills = self
            .hub_get("/v1/runners")
            .await
            .map(|runners| conductor::fleet_skills(&runners))
            .unwrap_or_default();
        if let Ok(mut cache) = self.0.conductor.skills.lock() {
            *cache = Some((Instant::now(), skills.clone()));
        }
        skills
    }

    /// Legacy `getFleetSnapshot`, broadcasting the task transitions seen
    /// since the previous snapshot (the first one only seeds).
    async fn conductor_fleet(&self) -> Value {
        let (runners, tasks) = tokio::join!(self.hub_get("/v1/runners"), self.hub_get("/v1/tasks"));
        let (Ok(runners), Ok(tasks)) = (runners, tasks) else {
            return conductor::offline_snapshot();
        };
        let Some((runners, tasks)) = conductor::fleet_snapshot(&runners, &tasks) else {
            return conductor::offline_snapshot();
        };
        let next: HashMap<String, String> = tasks
            .iter()
            .filter_map(|task| {
                Some((
                    task["id"].as_str()?.to_owned(),
                    task["status"].as_str()?.to_owned(),
                ))
            })
            .collect();
        if let Ok(mut last) = self.0.conductor.fleet_states.lock() {
            if let Some(previous) = last.as_ref() {
                for (id, status) in &next {
                    if previous.get(id) != Some(status) {
                        a2a_tasks::broadcast_update("conductor", id, status);
                    }
                }
            }
            *last = Some(next);
        }
        json!({"offline": false, "runners": runners, "tasks": tasks})
    }

    /// Legacy `createConductorTask`: the created hub task id, or the
    /// status to answer (503 when the hub is unset or unreachable).
    pub(crate) async fn create_conductor_task(&self, input: &Delegation) -> Result<String, u16> {
        let hub = self.conductor_hub();
        let url = hub.url.ok_or(503u16)?;
        let token = hub.orchestrator_token.as_deref().unwrap_or(&hub.token);
        let response = self
            .0
            .conductor
            .client
            .post(format!("{url}/v1/tasks"))
            .bearer_auth(token)
            .json(&conductor::create_body(input))
            .timeout(HUB_TIMEOUT)
            .send()
            .await
            .map_err(|_| 503u16)?;
        if !response.status().is_success() {
            return Err(response.status().as_u16());
        }
        json_answer(response)
            .await
            .as_ref()
            .and_then(conductor::created_id)
            .ok_or(503)
    }

    /// Legacy `cancelConductorTask`.
    async fn cancel_conductor_task(&self, id: &str) -> Result<(), u16> {
        let hub = self.conductor_hub();
        let url = hub.url.ok_or(503u16)?;
        let response = self
            .0
            .conductor
            .client
            .post(format!("{url}/v1/tasks/{}/cancel", encode_component(id)))
            .bearer_auth(&hub.token)
            .timeout(HUB_TIMEOUT)
            .send()
            .await
            .map_err(|_| 503u16)?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(response.status().as_u16())
        }
    }

    /// Legacy `askFaro`: `{text, pending}`, `None` when Faro is offline or
    /// refuses.
    async fn ask_faro(&self, message: &str) -> Option<Value> {
        let hub = self.conductor_hub();
        let base = hub.spokesperson_url.as_deref().unwrap_or(DEFAULT_FARO_URL);
        let response = self
            .0
            .conductor
            .client
            .post(format!("{base}/ask"))
            .bearer_auth(&hub.token)
            .json(&json!({ "message": message }))
            .timeout(HUB_TIMEOUT)
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        conductor::faro_answer(&json_answer(response).await?)
    }

    async fn conductor_cursor(&self) -> Result<Option<String>, &'static str> {
        UsageQuery::new("SELECT value FROM redrouter_conductor_state WHERE name = $1")
            .bind(CURSOR)
            .fetch_optional(&mut self.agent_session().await?)
            .await
            .map_err(|_| "cannot read the Conductor cursor")?
            .map(|row| row.get::<String>("value"))
            .transpose()
    }

    async fn set_conductor_cursor(&self, value: &str) -> Result<(), &'static str> {
        UsageQuery::new("INSERT INTO redrouter_conductor_state (name, value) VALUES ($1, $2) ON CONFLICT (name) DO UPDATE SET value = $2")
            .bind(CURSOR)
            .bind(value)
            .execute(&mut self.agent_session().await?)
            .await
            .map(|_| ())
            .map_err(|_| "cannot write the Conductor cursor")
    }

    /// Legacy `applyConductorEvent`: mirror one hub event into the task
    /// store. Metadata updates apply even to finished tasks; transitions a
    /// finished task cannot take are ignored.
    pub(crate) async fn apply_conductor_event(
        &self,
        event_type: &str,
        payload: &Map<String, Value>,
    ) -> Result<(), &'static str> {
        let Some(step) = conductor::mirror_step(event_type, payload) else {
            return Ok(());
        };
        let mut task = match self.conductor_mirror_task(&step.conductor_id).await? {
            Some(task) => task,
            None => {
                let (message, metadata) = conductor::mirror_task(&step.conductor_id, payload);
                self.create_a2a_task(conductor::SKILL, &[message], Some(&metadata), None)
                    .await?
            }
        };
        if !step.updates.is_empty() {
            if !task.metadata.is_object() {
                task.metadata = json!({});
            }
            if !task.metadata["conductor"].is_object() {
                // An imported legacy task kept its hub fields in its input.
                let seed = &task.input["metadata"]["conductor"];
                task.metadata["conductor"] = if seed.is_object() {
                    seed.clone()
                } else {
                    json!({})
                };
            }
            for (field, value) in step.updates {
                task.metadata["conductor"][field] = value;
            }
            self.store_a2a_metadata(&task).await?;
        }
        for state in conductor::climb(&task.state, step.target) {
            match self.transition_a2a_task(&task.id, state, None, None).await {
                Ok(_) => {}
                Err(a2a_tasks::TransitionError::Storage(error)) => return Err(error),
                // A rejected transition never takes the bridge down; the hub
                // replay converges the mirror on the next connection.
                Err(_) => break,
            }
        }
        Ok(())
    }

    /// One connection to the hub feed; returns when it ends.
    async fn follow_conductor_feed(
        weak: &std::sync::Weak<Inner>,
        attempt: &mut u32,
    ) -> Result<(), String> {
        let (request, since) = {
            let plane = ControlPlane(weak.upgrade().ok_or("stopped")?);
            let hub = plane.conductor_hub();
            let url = hub.url.clone().ok_or("hub unset")?;
            let since = plane
                .conductor_cursor()
                .await
                .map_err(str::to_owned)?
                .unwrap_or_else(|| "0".to_owned());
            let request = plane
                .0
                .conductor
                .client
                .get(format!(
                    "{url}/v1/events?last_event_id={}",
                    encode_component(&since)
                ))
                .bearer_auth(&hub.token)
                .header(header::ACCEPT, "text/event-stream");
            (request, since)
        };
        let response = request.send().await.map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("hub answered HTTP {}", response.status().as_u16()));
        }
        *attempt = 0;
        eprintln!("[conductor-bridge] connected to the hub (last_event_id={since})");
        let mut parser = SseParser::default();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| error.to_string())?;
            let frames = parser.push(&chunk);
            if parser.pending() > MAX_FRAME_BYTES {
                return Err("event frame too large".to_owned());
            }
            for frame in frames {
                let (Some(id), Some(event)) = (frame.id, frame.event) else {
                    continue;
                };
                let Some(payload) = conductor::frame_payload(&frame.data) else {
                    eprintln!("[conductor-bridge] malformed event ignored (id={id})");
                    continue;
                };
                let plane = ControlPlane(weak.upgrade().ok_or("stopped")?);
                if let Err(error) = plane.apply_conductor_event(&event, &payload).await {
                    eprintln!("[conductor-bridge] event {id} not mirrored: {error}");
                }
                plane
                    .set_conductor_cursor(&id)
                    .await
                    .map_err(str::to_owned)?;
            }
        }
        Err("stream closed by the hub".to_owned())
    }

    /// Legacy `initConductorBridge`: follow the hub feed while a hub is
    /// configured (once per control plane).
    pub fn spawn_conductor_bridge(&self) {
        if self.conductor_hub().url.is_none()
            || self.0.conductor.bridge_started.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            let mut attempt = 0u32;
            loop {
                let error = match Self::follow_conductor_feed(&weak, &mut attempt).await {
                    Ok(()) => return,
                    Err(error) => error,
                };
                if weak.strong_count() == 0 {
                    return;
                }
                let wait = BACKOFF_BASE
                    .saturating_mul(2u32.saturating_pow(attempt))
                    .min(BACKOFF_CAP);
                attempt = attempt.saturating_add(1);
                eprintln!(
                    "[conductor-bridge] connection lost ({error}); reconnecting in {}ms",
                    wait.as_millis()
                );
                tokio::time::sleep(wait).await;
            }
        });
    }
}

/// The characters `encodeURIComponent` escapes.
const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\x27')
    .remove(b'(')
    .remove(b')');

/// JavaScript `encodeURIComponent`.
fn encode_component(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// Legacy `createErrorResponse`.
fn error_response(status: u16, message: &str) -> Response {
    let kind = match status {
        500..=u16::MAX => "server_error",
        404 => "not_found",
        409 => "conflict",
        _ => "invalid_request",
    };
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let request_id = random_uuid_v4().unwrap_or_default();
    (
        status,
        Json(json!({"error": {"message": message, "type": kind}, "requestId": request_id})),
    )
        .into_response()
}

macro_rules! conductor_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = $state.control_plane.clone() else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        if control.authorized_admin_actor(&$headers).await.is_none() {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        }
        control
    }};
}

/// `GET /api/conductor/fleet`: the fleet snapshot (degraded, never an
/// error, when the hub is unset or offline).
pub async fn fleet(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = conductor_admin!(state, headers);
    Json(control.conductor_fleet().await).into_response()
}

/// `POST /api/conductor/tasks`: create a hub task.
pub async fn create_task(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let control = conductor_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return error_response(400, "Invalid JSON body");
    };
    let Some(input) = conductor::task_request(&body) else {
        return error_response(400, "Invalid request body");
    };
    match control.create_conductor_task(&input).await {
        Ok(task_id) => (StatusCode::CREATED, Json(json!({ "task_id": task_id }))).into_response(),
        Err(status) => error_response(
            conductor::clamp_error_status(status),
            &format!("Conductor hub refused the task creation (HTTP {status})"),
        ),
    }
}

/// `GET /api/conductor/tasks/{id}`: the whitelisted task detail.
pub async fn task(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let control = conductor_admin!(state, headers);
    let detail = control
        .hub_get(&format!("/v1/tasks/{}", encode_component(&id)))
        .await
        .ok()
        .and_then(|raw| conductor::task_detail(&raw));
    match detail {
        Some(detail) => Json(detail).into_response(),
        None => error_response(404, "Conductor task not found (or hub offline)"),
    }
}

/// `POST /api/conductor/tasks/{id}/cancel`.
pub async fn cancel_task(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let control = conductor_admin!(state, headers);
    match control.cancel_conductor_task(&id).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(status) => error_response(
            conductor::clamp_error_status(status),
            &format!("Conductor hub refused the cancellation (HTTP {status})"),
        ),
    }
}

/// `POST /api/conductor/ask`: ask Faro, the Conductor spokesperson. A
/// `pending` answer asks for confirmation; the gate lives in Faro.
pub async fn ask(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let control = conductor_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return error_response(400, "Invalid JSON body");
    };
    let Some(message) = conductor::ask_message(&body) else {
        return error_response(400, "Body must be { message: string (1-4000 chars) }");
    };
    match control.ask_faro(message).await {
        Some(answer) => Json(answer).into_response(),
        None => error_response(503, "Faro (spokesperson) is offline or refused the request"),
    }
}

/// The delegation of `POST /api/a2a/tasks` once the caller is admitted and
/// A2A is on: a hub task for a fleet skill.
pub(crate) async fn delegate(control: &ControlPlane, body: &[u8]) -> Response {
    let plain = |status: StatusCode, message: &str| {
        (status, Json(json!({ "error": message }))).into_response()
    };
    let Ok(body) = serde_json::from_slice::<Value>(body) else {
        return plain(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let input = match conductor::delegation(&body) {
        Ok(input) => input,
        Err(message) => return plain(StatusCode::BAD_REQUEST, message),
    };
    match control.create_conductor_task(&input).await {
        Ok(task_id) => (
            StatusCode::CREATED,
            Json(json!({
                "conductor_task_id": task_id,
                "state": "submitted",
                "note": "States flow back through the SSE→A2A mirror (GET /api/a2a/tasks, skill=conductor).",
            })),
        )
            .into_response(),
        Err(status) => plain(
            StatusCode::from_u16(status)
                .ok()
                .filter(|code| (200..=599).contains(&code.as_u16()))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &format!("Conductor hub refused the delegation (HTTP {status})"),
        ),
    }
}
