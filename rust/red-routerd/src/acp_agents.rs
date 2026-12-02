//! ACP agent detection and its management route (legacy
//! `src/app/api/acp/agents/route.ts` over `src/lib/acp/registry.ts`).
//!
//! `GET /api/acp/agents` lists the built-in and custom CLI agents with the
//! version each one's probe reports (cached for 60 seconds, like the legacy
//! detection cache; a custom agent change or a refresh probes again).
//! `POST` adds a custom agent (or, with `{"action":"refresh"}`, probes
//! again) and `DELETE ?id=` removes one; custom agents are the
//! `acp_custom_agents` global setting. Instance admins only. Probes run the
//! agent's binary directly with a five-second timeout and no shell (the
//! legacy used a shell on Windows to find `.cmd` shims).
use super::*;
use crate::acp::{self, AgentDef};
use axum::body::Bytes;
use serde_json::{json, Value};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Legacy `execFileSync` probe timeout.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Legacy `CACHE_TTL_MS`.
const CACHE_TTL: Duration = Duration::from_secs(60);

struct Detection {
    at: Instant,
    custom: Vec<AgentDef>,
    agents: Vec<Value>,
}

static DETECTED: LazyLock<Mutex<Option<Detection>>> = LazyLock::new(|| Mutex::new(None));

/// Legacy `detectAgent`: the version the agent's command prints, `None`
/// when it is not installed (no probe, a failed start or exit, a timeout).
async fn probe(agent: &AgentDef, strict: bool) -> Option<String> {
    let (command, args) = acp::resolve_probe(&agent.binary, &agent.version_command, strict)?;
    let child = tokio::process::Command::new(command)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let output = tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    output
        .status
        .success()
        .then(|| acp::parse_version(&String::from_utf8_lossy(&output.stdout)))
}

/// Legacy `CliAgentInfo`.
fn agent_view(agent: &AgentDef, version: Option<String>, custom: bool) -> Value {
    json!({
        "id": agent.id,
        "name": agent.name,
        "binary": agent.binary,
        "versionCommand": agent.version_command,
        "providerAlias": agent.provider_alias,
        "spawnArgs": agent.spawn_args,
        "protocol": agent.protocol,
        "installed": version.is_some(),
        "version": version,
        "isCustom": custom,
    })
}

/// The cached detection for these custom agents, while fresh.
fn cached(custom: &[AgentDef]) -> Option<Vec<Value>> {
    let detected = DETECTED.lock().ok()?;
    detected
        .as_ref()
        .filter(|detection| detection.at.elapsed() < CACHE_TTL && detection.custom == custom)
        .map(|detection| detection.agents.clone())
}

fn remember(custom: &[AgentDef], agents: &[Value]) {
    if let Ok(mut detected) = DETECTED.lock() {
        *detected = Some(Detection {
            at: Instant::now(),
            custom: custom.to_vec(),
            agents: agents.to_vec(),
        });
    }
}

/// Legacy `detectInstalledAgents` (`refreshAgentCache` with `refresh`).
async fn detect(custom: &[AgentDef], refresh: bool) -> Vec<Value> {
    if !refresh {
        if let Some(agents) = cached(custom) {
            return agents;
        }
    }
    let built_in = acp::built_in();
    let probes = built_in
        .iter()
        .map(|agent| (agent, false))
        .chain(custom.iter().map(|agent| (agent, true)))
        .map(
            |(agent, strict)| async move { agent_view(agent, probe(agent, strict).await, strict) },
        );
    let agents = futures_util::future::join_all(probes).await;
    remember(custom, &agents);
    agents
}

fn summary(agents: &[Value]) -> Value {
    let count = |predicate: &dyn Fn(&Value) -> bool| agents.iter().filter(|a| predicate(a)).count();
    let installed = count(&|agent| agent["installed"] == true);
    let custom = count(&|agent| agent["isCustom"] == true);
    json!({
        "total": agents.len(),
        "installed": installed,
        "notFound": agents.len() - installed,
        "builtIn": agents.len() - custom,
        "custom": custom,
    })
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

macro_rules! acp_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = $state.control_plane.clone() else {
            return error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        let Some(actor) = control.authorized_admin_actor(&$headers).await else {
            return error(StatusCode::UNAUTHORIZED, "Unauthorized");
        };
        (control, actor)
    }};
}

impl ControlPlane {
    /// The custom ACP agents (legacy `customAgents`).
    pub(crate) async fn acp_custom_agents(&self) -> Vec<AgentDef> {
        self.0
            .global_settings
            .read()
            .await
            .acp_custom_agents()
            .to_vec()
    }
}

/// `GET /api/acp/agents`.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = acp_admin!(state, headers);
    let agents = detect(&control.acp_custom_agents().await, false).await;
    Json(json!({"summary": summary(&agents), "agents": agents})).into_response()
}

/// Legacy `customAgentBodySchema` (unknown fields are ignored).
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentBody {
    action: Option<String>,
    id: Option<String>,
    name: Option<String>,
    binary: Option<String>,
    version_command: Option<String>,
    provider_alias: Option<String>,
    spawn_args: Option<Vec<String>>,
    protocol: Option<String>,
}

fn filled(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

/// `POST /api/acp/agents`: add a custom agent, or probe again.
pub async fn add(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let (control, actor) = acp_admin!(state, headers);
    let Ok(raw) = serde_json::from_slice::<Value>(&body) else {
        return error(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let Ok(body) = serde_json::from_value::<AgentBody>(raw) else {
        return error(StatusCode::BAD_REQUEST, "Invalid request body");
    };
    if body
        .protocol
        .as_deref()
        .is_some_and(|protocol| !matches!(protocol, "stdio" | "http"))
    {
        return error(StatusCode::BAD_REQUEST, "Invalid request body");
    }
    let custom = control.acp_custom_agents().await;
    if body.action.as_deref() == Some("refresh") {
        let agents = detect(&custom, true).await;
        return Json(json!({"agents": agents, "refreshed": true})).into_response();
    }
    let (Some(id), Some(name), Some(binary), Some(version_command)) = (
        filled(body.id),
        filled(body.name),
        filled(body.binary),
        filled(body.version_command),
    ) else {
        return error(
            StatusCode::BAD_REQUEST,
            "Missing required fields: id, name, binary, versionCommand",
        );
    };
    let agent = AgentDef {
        id: acp::normalize_id(&id),
        name,
        provider_alias: filled(body.provider_alias).unwrap_or(id),
        spawn_args: body.spawn_args.unwrap_or_default(),
        protocol: body.protocol.unwrap_or_else(|| "stdio".to_owned()),
        binary,
        version_command,
    };
    if acp::resolve_probe(&agent.binary, &agent.version_command, true).is_none() {
        return error(
            StatusCode::BAD_REQUEST,
            "Invalid versionCommand: use the configured binary with plain arguments only",
        );
    }
    if agent.validate_custom().is_err() {
        return error(StatusCode::BAD_REQUEST, "Invalid custom agent");
    }
    if custom.iter().any(|existing| existing.id == agent.id) {
        return error(
            StatusCode::CONFLICT,
            &format!("Agent with id '{}' already exists", agent.id),
        );
    }
    let mut updated = custom;
    updated.push(agent.clone());
    let Ok(value) = serde_json::to_value(&updated) else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to add agent");
    };
    if control
        .configure_global_setting_as(crate::global_settings::ACP_CUSTOM_AGENTS, value, &actor)
        .await
        .is_err()
    {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to add agent");
    }
    let agents = detect(&updated, true).await;
    Json(json!({"agents": agents, "added": agent})).into_response()
}

#[derive(Default, Deserialize)]
pub struct RemoveQuery {
    pub id: Option<String>,
}

/// `DELETE /api/acp/agents?id=`: remove a custom agent.
pub async fn remove(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<RemoveQuery>,
) -> Response {
    let (control, actor) = acp_admin!(state, headers);
    let Some(id) = filled(query.id) else {
        return error(StatusCode::BAD_REQUEST, "Missing agent id");
    };
    let custom = control.acp_custom_agents().await;
    let updated: Vec<AgentDef> = custom
        .iter()
        .filter(|agent| agent.id != id)
        .cloned()
        .collect();
    if updated.len() == custom.len() {
        return error(
            StatusCode::NOT_FOUND,
            &format!("Agent '{id}' not found in custom agents"),
        );
    }
    let Ok(value) = serde_json::to_value(&updated) else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to remove agent");
    };
    if control
        .configure_global_setting_as(crate::global_settings::ACP_CUSTOM_AGENTS, value, &actor)
        .await
        .is_err()
    {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to remove agent");
    }
    let agents = detect(&updated, true).await;
    Json(json!({"agents": agents, "removed": id})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_count_installed_and_custom_agents() {
        let built = acp::built_in();
        let agents = vec![
            agent_view(&built[0], Some("1.0.0".into()), false),
            agent_view(&built[1], None, false),
            agent_view(&built[2], Some(String::new()), true),
        ];
        assert_eq!(
            summary(&agents),
            json!({"total": 3, "installed": 2, "notFound": 1, "builtIn": 2, "custom": 1})
        );
        assert_eq!(agents[1]["version"], Value::Null);
        assert_eq!(agents[0]["versionCommand"], "codex --version");
    }

    #[tokio::test]
    async fn a_missing_binary_is_not_installed() {
        let agent = AgentDef {
            id: "missing".into(),
            name: "Missing".into(),
            binary: "red-router-no-such-binary".into(),
            version_command: "red-router-no-such-binary --version".into(),
            provider_alias: "missing".into(),
            spawn_args: Vec::new(),
            protocol: "stdio".into(),
        };
        assert_eq!(probe(&agent, true).await, None);
    }
}
