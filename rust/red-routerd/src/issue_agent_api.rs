//! The Issue Agent routes (legacy `src/app/api/issue-agent/runs/route.ts`,
//! `src/lib/issueAgent/audit.ts` and `src/app/api/v1/issues/report/route.ts`).
//!
//! `GET /api/issue-agent/runs` reports whether execution is enabled
//! (`OMNIROUTE_ISSUE_AGENT_ENABLED`); `POST /api/issue-agent/runs` builds a
//! recorded triage run from an issue URL and recorded context (or a GitHub
//! export), appends it to `<DATA_DIR or ~/.omniroute>/issue-agent/audit.jsonl`
//! and, unless it is a dry run (the default), asks the chat completions
//! route in-process for a triage answer within the legacy timeout.
//! `POST /api/v1/issues/report` logs a key issuance event and, with
//! `GITHUB_ISSUES_REPO` and `GITHUB_ISSUES_TOKEN`, opens a GitHub issue for
//! it.
//!
//! Deliberate differences: both routes answer instance admins only (the
//! legacy run route relied on the loopback guard and the report route on
//! any dashboard authentication), the in-process chat request goes to
//! `/v1/chat/completions` with the client key named by
//! `OMNIROUTE_ISSUE_AGENT_API_KEY` and a non-dry run without one is refused
//! with `ISSUE_AGENT_API_KEY_REQUIRED` before it is audited (the legacy
//! request carried no credentials, so it only worked with
//! `REQUIRE_API_KEY` off), and GitHub calls time out after 30 seconds with
//! answers capped at 1 MiB.
use super::*;
use crate::issue_agent;
use axum::body::{Body, Bytes};
use serde_json::{json, Value};
use std::path::PathBuf;
use tower::ServiceExt;

const ENABLED_VALUES: [&str; 4] = ["1", "true", "yes", "on"];
const GITHUB_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_GITHUB_ANSWER: usize = 1024 * 1024;
const MAX_COMPLETION_BYTES: usize = 16 * 1024 * 1024;

/// What the Issue Agent routes read from the environment.
#[derive(Clone, Debug)]
pub struct IssueAgentConfig {
    /// `OMNIROUTE_ISSUE_AGENT_ENABLED`.
    pub enabled: bool,
    /// Where `issue-agent/audit.jsonl` lives (`DATA_DIR`, else
    /// `~/.omniroute`).
    pub data_dir: PathBuf,
    /// `GITHUB_ISSUES_REPO` (`owner/repo`).
    pub github_repo: Option<String>,
    /// `GITHUB_ISSUES_TOKEN`.
    pub github_token: Option<String>,
    /// The GitHub REST API origin.
    pub github_api: String,
    /// `OMNIROUTE_ISSUE_AGENT_API_KEY`: the client key non-dry runs call
    /// the chat route with.
    pub api_key: Option<String>,
}

impl IssueAgentConfig {
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        Self {
            enabled: var("OMNIROUTE_ISSUE_AGENT_ENABLED")
                .is_some_and(|value| ENABLED_VALUES.contains(&value.to_lowercase().as_str())),
            data_dir: var("DATA_DIR").map(PathBuf::from).unwrap_or_else(|| {
                crate::data_paths::legacy_dot_data_dir(
                    &crate::data_paths::DataDirEnv::from_process(),
                )
            }),
            github_repo: var("GITHUB_ISSUES_REPO"),
            github_token: var("GITHUB_ISSUES_TOKEN"),
            github_api: "https://api.github.com".to_owned(),
            api_key: var("OMNIROUTE_ISSUE_AGENT_API_KEY")
                .map(|key| key.trim().to_owned())
                .filter(|key| !key.is_empty()),
        }
    }
}

impl ControlPlane {
    fn issue_agent_config(&self) -> IssueAgentConfig {
        match self.0.issue_agent.lock() {
            Ok(config) => config.clone(),
            Err(_) => IssueAgentConfig::from_env(),
        }
    }

    /// Replace the Issue Agent configuration (the environment by default).
    pub fn set_issue_agent(&self, config: IssueAgentConfig) {
        if let Ok(mut current) = self.0.issue_agent.lock() {
            *current = config;
        }
    }
}

macro_rules! issue_admin {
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

fn answer(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn invalid(issues: Vec<Value>) -> Response {
    answer(
        StatusCode::BAD_REQUEST,
        json!({ "error": { "message": "Invalid request", "details": issues } }),
    )
}

/// Legacy `appendIssueAgentAuditRecord`.
fn append_audit(data_dir: &std::path::Path, run: &Value) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let dir = data_dir.join("issue-agent");
    let path = dir.join("audit.jsonl");
    let row = json!({
        "ts": memories::iso(memories::now_ms()).unwrap_or_default(),
        "runId": run["runId"],
        "mode": run["mode"],
        "repository": run["repository"],
        "issueNumber": run["issueNumber"],
        "issueUrl": run["issueUrl"],
        "dryRun": run["dryRun"],
        "runner": run["runner"],
        "context": run["context"],
        "steps": run["steps"],
    });
    std::fs::create_dir_all(&dir)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    file.write_all(format!("{row}\n").as_bytes())?;
    Ok(path)
}

/// `GET /api/issue-agent/runs`.
pub async fn status(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = issue_admin!(state, headers);
    Json(json!({
        "ok": true,
        "enabled": control.issue_agent_config().enabled,
        "supportedModes": ["recorded-triage"],
        "execution": "disabled-by-default",
    }))
    .into_response()
}

/// `POST /api/issue-agent/runs`: a recorded triage run.
pub async fn run(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let control = issue_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON body" }),
        );
    };
    if let Err(issues) = issue_agent::validate_run(&body) {
        return invalid(issues);
    }
    if body.get("mode").and_then(Value::as_str) != Some("recorded-triage") {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Unsupported issue-agent mode", "supportedModes": ["recorded-triage"] }),
        );
    }
    let config = control.issue_agent_config();
    if !config.enabled {
        return answer(
            StatusCode::FORBIDDEN,
            json!({
                "error": "Issue Agent execution is disabled",
                "enabled": false,
                "requiredEnv": "OMNIROUTE_ISSUE_AGENT_ENABLED=true",
            }),
        );
    }
    let failed = |message: &str| {
        answer(
            StatusCode::BAD_REQUEST,
            json!({ "error": crate::error_sanitization::sanitize_error_message(message) }),
        )
    };
    let normalized = match body
        .get("githubExport")
        .filter(|export| crate::plugins::js_truthy(export))
    {
        Some(export) => match issue_agent::normalize_export(export) {
            Ok(normalized) => Some(normalized),
            Err(error) => return failed(&error),
        },
        None => None,
    };
    let present = |key: &str| body.get(key).filter(|value| !value.is_null());
    let export_url = normalized.as_ref().map(|(url, _)| json!(url));
    let export_context = normalized.as_ref().map(|(_, context)| context.clone());
    let run = match issue_agent::triage_run(
        present("issueUrl").or(export_url.as_ref()),
        body.get("dryRun"),
        present("recordedContext").or(export_context.as_ref()),
    ) {
        Ok(run) => run,
        Err(error) => return failed(&error),
    };
    let live = run["dryRun"] != true;
    if live && config.api_key.is_none() {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Issue Agent non-dry runs need a client key (OMNIROUTE_ISSUE_AGENT_API_KEY)",
                "code": "ISSUE_AGENT_API_KEY_REQUIRED",
            }),
        );
    }
    let data_dir = config.data_dir.clone();
    let audited = {
        let run = run.clone();
        tokio::task::spawn_blocking(move || append_audit(&data_dir, &run)).await
    };
    let audit_path = match audited {
        Ok(Ok(path)) => path.display().to_string(),
        _ => return failed("Issue Agent request failed due to an internal error"),
    };
    let mut view = run.clone();
    view["auditPath"] = json!(audit_path);
    let Some(api_key) = config.api_key.filter(|_| live) else {
        return Json(view).into_response();
    };
    let request =
        issue_agent::triage_request(&run, &body, &issue_agent::ExecutionEnv::from_process());
    let mut chat = match axum::http::Request::builder()
        .method(axum::http::Method::POST)
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {api_key}"))
        .body(Body::from(request.body.to_string()))
    {
        Ok(chat) => chat,
        Err(_) => return failed("Issue Agent request failed due to an internal error"),
    };
    if let Some(policy) = request
        .routing_policy
        .as_deref()
        .and_then(|policy| HeaderValue::from_str(policy).ok())
    {
        chat.headers_mut().insert("x-omniroute-mode", policy);
    }
    let router = crate::router(state.clone());
    let exchange = async move {
        let response = match router.oneshot(chat).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), MAX_COMPLETION_BYTES).await;
        (status, bytes)
    };
    let (status, bytes) = match tokio::time::timeout(request.timeout, exchange).await {
        Ok(result) => result,
        Err(_) => {
            let message = format!(
                "Issue Agent triage timed out after {}ms",
                request.timeout.as_millis()
            );
            return answer(
                StatusCode::GATEWAY_TIMEOUT,
                json!({
                    "error": crate::error_sanitization::sanitize_error_message(&message),
                    "code": "ISSUE_AGENT_TIMEOUT",
                }),
            );
        }
    };
    let Some(completion) = bytes
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return failed("Issue Agent chat completion answer is not JSON");
    };
    view["runner"] = json!("omniroute-chat-completions");
    view["completion"] = completion;
    answer(status, view)
}

/// `POST /api/v1/issues/report`: log a key issuance event, and open a
/// GitHub issue for it when the repository and token are configured.
pub async fn report(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let control = issue_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON body" }),
        );
    };
    if let Err(issues) = issue_agent::validate_report(&body) {
        return invalid(issues);
    }
    let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or("—");
    let title = body["title"].as_str().unwrap_or_default();
    eprintln!(
        "[issues/report] title=\"{title}\" errorCode={} provider={} accountId={}",
        text("errorCode"),
        text("provider"),
        text("accountId")
    );
    let config = control.issue_agent_config();
    let (Some(repo), Some(token)) = (
        config.github_repo.as_deref(),
        config.github_token.as_deref(),
    ) else {
        let reason = if config.github_repo.is_none() {
            "GITHUB_ISSUES_REPO not configured"
        } else {
            "GITHUB_ISSUES_TOKEN not configured"
        };
        return answer(
            StatusCode::ACCEPTED,
            json!({ "logged": true, "githubIssueCreated": false, "reason": reason }),
        );
    };
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or("undefined");
    let reported_at = memories::iso(memories::now_ms()).unwrap_or_default();
    let mut labels = vec![json!("key-issuer"), json!("automated")];
    if let Some(extra) = body.get("labels").and_then(Value::as_array) {
        labels.extend(extra.iter().cloned());
    }
    let payload = json!({
        "title": format!("[Key Issuer] {title}"),
        "body": issue_agent::report_body(&body, &reported_at),
        "labels": labels,
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_default();
    let sent = client
        .post(format!(
            "{}/repos/{owner}/{name}/issues",
            config.github_api.trim_end_matches('/')
        ))
        .bearer_auth(token)
        .header(header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header(header::USER_AGENT, "red-router")
        .json(&payload)
        .timeout(GITHUB_TIMEOUT)
        .send()
        .await;
    let failed = || {
        answer(
            StatusCode::MULTI_STATUS,
            json!({ "logged": true, "githubIssueCreated": false, "error": "GitHub request failed" }),
        )
    };
    let Ok(response) = sent else {
        eprintln!("[issues/report] GitHub fetch failed");
        return failed();
    };
    let status = response.status();
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return failed();
        };
        if bytes.len() + chunk.len() > MAX_GITHUB_ANSWER {
            return failed();
        }
        bytes.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        eprintln!("[issues/report] GitHub API error {}", status.as_u16());
        return answer(
            StatusCode::MULTI_STATUS,
            json!({ "logged": true, "githubIssueCreated": false, "githubError": status.as_u16() }),
        );
    }
    let Ok(created) = serde_json::from_slice::<Value>(&bytes) else {
        return failed();
    };
    Json(json!({
        "logged": true,
        "githubIssueCreated": true,
        "githubIssueUrl": created["html_url"],
        "githubIssueNumber": created["number"],
    }))
    .into_response()
}
