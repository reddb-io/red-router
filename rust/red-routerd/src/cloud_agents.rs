//! The cloud agent adapters (legacy `src/lib/cloudAgent/baseAgent.ts`,
//! `agents/{jules,devin,codex,cursor}.ts`, `julesApi.ts`, `types.ts` and
//! the key mask of `credentials.ts`), pinned to `cloud_agents_oracle.json`.
//!
//! Each provider is a remote coding agent driven over its REST API with the
//! operator's API key: this module builds the requests the legacy adapters
//! send and reads their answers the same way (status mapping, activities,
//! results and errors). `cloud_agents_api` performs the calls and stores
//! the tasks.
use crate::a2a::js_truthy;
use serde_json::{json, Map, Value};

/// The cloud agent providers and their display names (legacy `AGENTS` and
/// `PROVIDER_NAMES`).
pub(crate) const PROVIDERS: [(&str, &str); 4] = [
    ("jules", "Jules"),
    ("devin", "Devin"),
    ("codex-cloud", "Codex Cloud"),
    ("cursor-cloud", "Cursor Cloud"),
];

const JULES_BASE: &str = "https://jules.googleapis.com/v1alpha";
const DEVIN_BASE: &str = "https://api.devin.ai/v1";
const CODEX_BASE: &str = "https://api.openai.com/v1";
const CURSOR_BASE: &str = "https://api.cursor.com/v0";

pub(crate) fn provider_name(provider: &str) -> Option<&'static str> {
    PROVIDERS
        .iter()
        .find(|(id, _)| *id == provider)
        .map(|(_, name)| *name)
}

/// The name a provider's errors carry (legacy messages).
fn error_label(provider: &str) -> &'static str {
    match provider {
        "jules" => "Jules",
        "devin" => "Devin",
        "codex-cloud" => "Codex Cloud",
        _ => "Cursor",
    }
}

/// Legacy `mapStatus`: substring matching in a fixed order.
pub(crate) fn map_status(raw: &str) -> &'static str {
    let lower = raw.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    if has(&["completed", "done"]) {
        "completed"
    } else if has(&["failed", "error"]) {
        "failed"
    } else if has(&["cancelled", "canceled"]) {
        "cancelled"
    } else if has(&["running", "active", "executing"]) {
        "running"
    } else if has(&["pending", "queued", "waiting"]) {
        "queued"
    } else if has(&["approval", "plan"]) {
        "awaiting_approval"
    } else {
        "queued"
    }
}

/// Legacy `mapCursorStatus`: Cursor's upper-case enums, else the matcher.
fn cursor_status(raw: Option<&Value>) -> &'static str {
    let Some(raw) = raw.and_then(Value::as_str).filter(|raw| !raw.is_empty()) else {
        return "queued";
    };
    match raw.to_uppercase().as_str() {
        "CREATING" | "PENDING" | "QUEUED" => "queued",
        "RUNNING" => "running",
        "FINISHED" | "COMPLETED" => "completed",
        "ERROR" | "FAILED" | "EXPIRED" => "failed",
        "CANCELLED" => "cancelled",
        _ => map_status(raw),
    }
}

/// `data.status || fallback` through the matcher.
fn status_or(data: &Value, fallback: &str) -> &'static str {
    map_status(
        data.get("status")
            .and_then(Value::as_str)
            .filter(|status| !status.is_empty())
            .unwrap_or(fallback),
    )
}

/// JavaScript string conversion of a JSON value (template literals, `join`).
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Number(number)) => number
            .as_f64()
            .map_or_else(|| number.to_string(), crate::a2a::js_number),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => js_string(Some(item)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// `a || b`: the first truthy value, else the second (possibly absent).
fn or<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    if js_truthy(first) {
        first
    } else {
        second
    }
}

/// An object with the keys whose values are defined (`JSON.stringify`
/// drops `undefined`).
fn defined(fields: &[(&str, Option<&Value>)]) -> Value {
    Value::Object(
        fields
            .iter()
            .filter_map(|(key, value)| value.map(|value| ((*key).to_owned(), value.clone())))
            .collect(),
    )
}

/// The credentials of one provider (legacy `AgentCredentials`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Credentials {
    pub(crate) api_key: String,
    pub(crate) base_url: Option<String>,
}

/// One HTTP call to a provider.
#[derive(Debug, PartialEq)]
pub(crate) struct Call {
    pub(crate) method: &'static str,
    pub(crate) url: String,
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) body: Option<Value>,
}

fn call(
    method: &'static str,
    url: String,
    provider: &str,
    credentials: &Credentials,
    body: Option<Value>,
) -> Call {
    let mut headers = if provider == "jules" {
        vec![("X-Goog-Api-Key", credentials.api_key.clone())]
    } else {
        vec![("Authorization", format!("Bearer {}", credentials.api_key))]
    };
    if body.is_some() {
        headers.push(("Content-Type", "application/json".to_owned()));
    }
    Call {
        method,
        url,
        headers,
        body,
    }
}

/// Legacy `resolveBaseUrl` (Cursor only: a credential may override it).
fn base(provider: &str, credentials: &Credentials) -> String {
    match provider {
        "jules" => JULES_BASE.to_owned(),
        "devin" => DEVIN_BASE.to_owned(),
        "codex-cloud" => CODEX_BASE.to_owned(),
        _ => {
            let base = credentials
                .base_url
                .as_deref()
                .filter(|base| !base.is_empty())
                .unwrap_or(CURSOR_BASE);
            base.strip_suffix('/').unwrap_or(base).to_owned()
        }
    }
}

/// JavaScript `encodeURIComponent` (Cursor agent ids).
fn encode(value: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    percent_encoding::utf8_percent_encode(value, SET).to_string()
}

/// Legacy `normalizeJulesSessionId`.
fn jules_session(external_id: &str) -> &str {
    let trimmed = external_id.trim();
    trimmed.strip_prefix("sessions/").unwrap_or(trimmed)
}

fn strip_git(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".git") {
        name[..name.len() - 4].to_owned()
    } else {
        name.to_owned()
    }
}

/// Legacy `parseGithubOwnerRepo`.
pub(crate) fn github_owner_repo(repo_url: &str, repo_name: &str) -> (String, String) {
    let normalized = if repo_url.contains("://") {
        repo_url.to_owned()
    } else {
        format!("https://{repo_url}")
    };
    if let Ok(url) = url::Url::parse(&normalized) {
        let parts: Vec<&str> = url
            .path()
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        if parts.len() >= 2 {
            return (parts[0].to_owned(), strip_git(parts[1]));
        }
    }
    let parts: Vec<&str> = repo_url
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let name = repo_name.trim();
    if parts.len() >= 2 {
        let repo = strip_git(parts[parts.len() - 1]);
        let repo = if repo.is_empty() {
            name.to_owned()
        } else {
            repo
        };
        (parts[parts.len() - 2].to_owned(), repo)
    } else {
        (String::new(), name.to_owned())
    }
}

/// The task source (legacy `CloudAgentSource`) fields the adapters read.
fn text<'a>(object: &'a Value, key: &str) -> &'a str {
    object.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Legacy `createTask`: the request.
pub(crate) fn create_call(
    provider: &str,
    prompt: &str,
    source: &Value,
    options: &Value,
    credentials: &Credentials,
) -> Call {
    let repo_url = text(source, "repoUrl");
    let branch = Some(text(source, "branch")).filter(|branch| !branch.is_empty());
    let flag = |key: &str| options.get(key).and_then(Value::as_bool) == Some(true);
    let base = base(provider, credentials);
    let (path, body) = match provider {
        "jules" => {
            let repo_name = text(source, "repoName");
            let (owner, repo) = github_owner_repo(repo_url, repo_name);
            let title = if repo_name.is_empty() {
                repo.as_str()
            } else {
                repo_name
            };
            let mut body = json!({
                "prompt": prompt,
                "title": title,
                "sourceContext": {
                    "source": format!("sources/github/{owner}/{repo}"),
                    "githubRepoContext": {"startingBranch": branch.unwrap_or("main")},
                },
            });
            if flag("autoCreatePr") {
                body["automationMode"] = json!("AUTO_CREATE_PR");
            }
            if flag("planApprovalRequired") {
                body["requirePlanApproval"] = json!(true);
            }
            ("/sessions", body)
        }
        "devin" => {
            let mut body = json!({"prompt": prompt, "repo_url": repo_url});
            if let Some(branch) = branch {
                body["branch"] = json!(branch);
            }
            ("/sessions", body)
        }
        "codex-cloud" => {
            let mut body = json!({"prompt": prompt, "repository_context": repo_url});
            if let Some(branch) = branch {
                body["branch"] = json!(branch);
            }
            if let Some(environment) = options.get("environment").filter(|e| js_truthy(Some(*e))) {
                body["environment"] = json!({ "setup": environment });
            }
            ("/codex/cloud/tasks", body)
        }
        _ => {
            let mut source = json!({ "repository": repo_url });
            if let Some(branch) = branch {
                source["ref"] = json!(branch);
            }
            let mut body = json!({"prompt": {"text": prompt}, "source": source});
            if flag("autoCreatePr") {
                body["autoCreatePr"] = json!(true);
            }
            ("/agents", body)
        }
    };
    call(
        "POST",
        format!("{base}{path}"),
        provider,
        credentials,
        Some(body),
    )
}

/// The external id a creation answer names, as stored text.
fn id_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Legacy `createTask`: the external id and status of a created task.
pub(crate) fn created(
    provider: &str,
    data: &Value,
    task_id: &str,
) -> (Option<String>, &'static str) {
    match provider {
        "jules" => {
            let id = data
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    data.get("name")
                        .and_then(Value::as_str)
                        .map(|name| jules_session(name).to_owned())
                        .filter(|id| !id.is_empty())
                })
                .unwrap_or_else(|| task_id.to_owned());
            (Some(id), "queued")
        }
        "devin" => (id_text(data.get("id")), status_or(data, "created")),
        "codex-cloud" => (id_text(data.get("id")), status_or(data, "pending")),
        _ => (id_text(data.get("id")), cursor_status(data.get("status"))),
    }
}

/// Legacy `getStatus`: the requests (Jules also reads the activities).
pub(crate) fn status_calls(
    provider: &str,
    external_id: &str,
    credentials: &Credentials,
) -> Vec<Call> {
    let base = base(provider, credentials);
    let get = |url: String| call("GET", url, provider, credentials, None);
    match provider {
        "jules" => {
            let session = jules_session(external_id);
            vec![
                get(format!("{base}/sessions/{session}")),
                get(format!("{base}/sessions/{session}/activities?pageSize=30")),
            ]
        }
        "devin" => vec![get(format!("{base}/sessions/{external_id}"))],
        "codex-cloud" => vec![get(format!("{base}/codex/cloud/tasks/{external_id}"))],
        _ => vec![get(format!("{base}/agents/{}", encode(external_id)))],
    }
}

/// A synced task status (legacy `GetStatusResult`).
#[derive(Debug, Default)]
pub(crate) struct Status {
    pub(crate) status: &'static str,
    pub(crate) external_id: String,
    pub(crate) result: Option<Value>,
    pub(crate) activities: Vec<Value>,
    pub(crate) error: Option<String>,
}

fn activity(id: String, kind: &str, content: Value, timestamp: Value) -> Value {
    json!({"id": id, "type": kind, "content": content, "timestamp": timestamp})
}

/// `value || fallback` for activity fields.
fn truthy_or(value: Option<&Value>, fallback: &str) -> Value {
    value
        .filter(|value| js_truthy(Some(*value)))
        .cloned()
        .unwrap_or_else(|| json!(fallback))
}

/// Legacy `mapJulesActivity`.
fn jules_activity(act: &Value, uuid: &mut dyn FnMut() -> String, now: &str) -> Value {
    let truthy = |key: &str| js_truthy(act.get(key));
    let (kind, content) = if truthy("planGenerated") {
        let steps = act["planGenerated"]
            .get("plan")
            .and_then(|plan| plan.get("steps"))
            .and_then(Value::as_array);
        let titles: Vec<&str> = steps
            .into_iter()
            .flatten()
            .filter_map(|step| step.get("title").and_then(Value::as_str))
            .filter(|title| !title.is_empty())
            .collect();
        ("plan", titles.join("\n"))
    } else if truthy("sessionCompleted") {
        ("completion", "Session completed".to_owned())
    } else if truthy("planApproved") {
        ("message", "Plan approved".to_owned())
    } else if truthy("progressUpdated") {
        let progress = &act["progressUpdated"];
        let parts: Vec<String> = ["title", "description"]
            .iter()
            .filter(|key| js_truthy(progress.get(**key)))
            .map(|key| js_string(progress.get(*key)))
            .collect();
        ("command", parts.join(": "))
    } else {
        ("command", String::new())
    };
    let id = match act.get("id") {
        Some(id) if js_truthy(Some(id)) => js_string(Some(id)),
        _ => uuid(),
    };
    activity(
        id,
        kind,
        json!(content),
        truthy_or(act.get("createTime"), now),
    )
}

/// Legacy `extractJulesResult`.
fn jules_result(outputs: Option<&Value>) -> Option<Value> {
    outputs?.as_array()?.iter().find_map(|output| {
        let pull = output.get("pullRequest")?;
        let url = pull.get("url").filter(|url| js_truthy(Some(*url)))?;
        let string = |key: &str| pull.get(key).filter(|value| value.is_string());
        Some(defined(&[
            ("prUrl", Some(&json!(js_string(Some(url))))),
            ("commitMessage", string("description")),
            ("summary", string("title")),
        ]))
    })
}

/// Legacy `readJulesErrorMessage`.
fn jules_error(data: &Value) -> String {
    match data.get("error") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().to_owned(),
        Some(error @ (Value::Object(_) | Value::Array(_))) => error
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|message| !message.is_empty())
            .unwrap_or("")
            .to_owned(),
        _ => String::new(),
    }
}

/// Legacy `inferJulesStatus`.
fn jules_status(data: &Value, activities: &[Value]) -> &'static str {
    let any = |key: &str| activities.iter().any(|act| js_truthy(act.get(key)));
    if jules_result(data.get("outputs")).is_some() || any("sessionCompleted") {
        return "completed";
    }
    if any("planGenerated") && !any("planApproved") {
        return "awaiting_approval";
    }
    if !jules_error(data).is_empty() {
        return "failed";
    }
    let state = data
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| state.contains(word));
    if has(&["failed", "error"]) {
        "failed"
    } else if has(&["cancelled", "canceled"]) {
        "cancelled"
    } else if has(&["completed", "done"]) {
        "completed"
    } else if has(&["pending", "queued"]) {
        "queued"
    } else if has(&["running", "active"]) || any("progressUpdated") {
        "running"
    } else {
        "queued"
    }
}

/// Legacy `getStatus` over the answers of `status_calls` (`None` for a
/// failed Jules activities read). `ids` generates activity ids; `uuid`
/// stands in for `randomUUID`.
pub(crate) fn parse_status(
    provider: &str,
    external_id: &str,
    data: &Value,
    extra: Option<&Value>,
    ids: &mut dyn FnMut() -> String,
    uuid: &mut dyn FnMut() -> String,
    now: &str,
) -> Result<Status, String> {
    let status = match provider {
        "jules" => {
            let raw: Vec<Value> = extra
                .and_then(|payload| payload.get("activities"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let error = jules_error(data);
            Status {
                status: jules_status(data, &raw),
                external_id: jules_session(external_id).to_owned(),
                result: jules_result(data.get("outputs")),
                activities: raw
                    .iter()
                    .map(|act| jules_activity(act, uuid, now))
                    .collect(),
                error: (!error.is_empty()).then_some(error),
            }
        }
        "devin" => {
            let status = status_or(data, "created");
            let messages = match data.get("messages") {
                Some(Value::Array(messages)) => messages.as_slice(),
                value if !js_truthy(value) => &[],
                _ => return Err("data.messages.map is not a function".to_owned()),
            };
            let activities = messages
                .iter()
                .map(|item| {
                    let content = truthy_or(item.get("content"), "");
                    activity(
                        ids(),
                        "message",
                        content,
                        truthy_or(item.get("created_at"), now),
                    )
                })
                .collect();
            let result = (status == "completed" && js_truthy(data.get("output"))).then(|| {
                defined(&[
                    ("prUrl", data.get("pr_url")),
                    ("summary", data.get("output")),
                    ("duration", data.get("duration")),
                ])
            });
            Status {
                status,
                external_id: external_id.to_owned(),
                result,
                activities,
                error: data.get("error").and_then(Value::as_str).map(str::to_owned),
            }
        }
        "codex-cloud" => {
            let status = status_or(data, "pending");
            let activities = data
                .get("subagents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|subagent| {
                    let content = format!(
                        "Subagent: {} - {}",
                        js_string(subagent.get("name")),
                        js_string(subagent.get("status"))
                    );
                    activity(ids(), "command", json!(content), json!(now))
                })
                .collect();
            let nested = |key: &str| data.get("result").and_then(|result| result.get(key));
            let result = (status == "completed"
                && (js_truthy(data.get("result")) || js_truthy(data.get("pr_url"))))
            .then(|| {
                defined(&[
                    ("prUrl", or(data.get("pr_url"), nested("pr_url"))),
                    ("commitMessage", nested("commit_message")),
                    ("summary", nested("summary")),
                    ("duration", data.get("elapsed_time")),
                ])
            });
            Status {
                status,
                external_id: external_id.to_owned(),
                result,
                activities,
                error: or(data.get("error"), data.get("error_message"))
                    .map(|error| js_string(Some(error))),
            }
        }
        _ => {
            let status = cursor_status(data.get("status"));
            let activities = data
                .get("conversation")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|item| {
                    let content = json!(item.get("text").and_then(Value::as_str).unwrap_or(""));
                    activity(
                        ids(),
                        "message",
                        content,
                        truthy_or(item.get("createdAt"), now),
                    )
                })
                .collect();
            let result = (status == "completed").then(|| {
                let target = data.get("target");
                let field = |key: &str| target.and_then(|target| target.get(key));
                let pr = or(field("prUrl"), field("url")).filter(|url| js_truthy(Some(*url)));
                defined(&[
                    ("prUrl", pr),
                    (
                        "summary",
                        data.get("summary").filter(|summary| summary.is_string()),
                    ),
                ])
            });
            Status {
                status,
                external_id: external_id.to_owned(),
                result,
                activities,
                error: data.get("error").and_then(Value::as_str).map(str::to_owned),
            }
        }
    };
    Ok(status)
}

/// Legacy `sendMessage`: the request.
pub(crate) fn message_call(
    provider: &str,
    external_id: &str,
    message: &str,
    credentials: &Credentials,
) -> Call {
    let base = base(provider, credentials);
    let (url, body) = match provider {
        "jules" => (
            format!("{base}/sessions/{}:sendMessage", jules_session(external_id)),
            json!({ "prompt": message }),
        ),
        "devin" => (
            format!("{base}/sessions/{external_id}/message"),
            json!({ "content": message }),
        ),
        "codex-cloud" => (
            format!("{base}/codex/cloud/tasks/{external_id}/followup"),
            json!({ "message": message }),
        ),
        _ => (
            format!("{base}/agents/{}/followup", encode(external_id)),
            json!({"prompt": {"text": message}}),
        ),
    };
    call("POST", url, provider, credentials, Some(body))
}

/// The activity a sent message records.
pub(crate) fn message_activity(id: String, message: &str, now: &str) -> Value {
    activity(id, "message", json!(message), json!(now))
}

/// Legacy `approvePlan`: the request, or the refusal of providers that
/// plan on their own.
pub(crate) fn approve_call(
    provider: &str,
    external_id: &str,
    credentials: &Credentials,
) -> Result<Call, &'static str> {
    match provider {
        "jules" => Ok(call(
            "POST",
            format!(
                "{}/sessions/{}:approvePlan",
                base(provider, credentials),
                jules_session(external_id)
            ),
            provider,
            credentials,
            Some(json!({})),
        )),
        "devin" => Err("Devin does not support plan approval - it auto-plans"),
        "codex-cloud" => Err("Codex Cloud does not support plan approval - it auto-plans"),
        _ => Err("Cursor Cloud Agents run autonomously and do not support plan approval"),
    }
}

/// The failure message of a provider call (legacy `... failed: <status>
/// <body>`).
pub(crate) fn failure(provider: &str, operation: &str, status: u16, body: &str) -> String {
    let label = error_label(provider);
    let operation = match (provider, operation) {
        ("cursor-cloud", "create") => "create agent",
        ("cursor-cloud", "status") => "get agent",
        ("cursor-cloud", "message") => return format!("Cursor follow-up failed: {status} {body}"),
        (_, "create") => "create task",
        (_, "status") => "get status",
        (_, "message") => "send message",
        (_, "approve") => "approve plan",
        _ => "list sources",
    };
    format!("{label} {operation} failed: {status} {body}")
}

/// Legacy `listSources`: the request (none for Devin and Codex Cloud,
/// which list nothing).
pub(crate) fn sources_call(provider: &str, credentials: &Credentials) -> Option<Call> {
    let base = base(provider, credentials);
    match provider {
        "jules" => Some(call(
            "GET",
            format!("{base}/sources"),
            provider,
            credentials,
            None,
        )),
        "cursor-cloud" => Some(call(
            "GET",
            format!("{base}/repositories"),
            provider,
            credentials,
            None,
        )),
        _ => None,
    }
}

/// Legacy `listSources` over the answer.
pub(crate) fn parse_sources(provider: &str, data: &Value) -> Vec<Value> {
    if provider == "jules" {
        let sources = data.get("sources").and_then(Value::as_array);
        return sources
            .into_iter()
            .flatten()
            .map(|source| {
                let repo = source.get("githubRepo");
                let field = |key: &str| {
                    repo.and_then(|repo| repo.get(key))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                };
                let (owner, name) = (field("owner"), field("repo"));
                let context = source.get("githubRepoContext");
                let branch = [
                    context.and_then(|context| context.get("startingBranch")),
                    context.and_then(|context| context.get("defaultBranch")),
                    repo.and_then(|repo| repo.get("defaultBranch")),
                    source.get("defaultBranch"),
                ]
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .find(|branch| !branch.is_empty());
                let mut entry = json!({
                    "name": source.get("name").and_then(Value::as_str).map_or_else(|| format!("{owner}/{name}"), str::to_owned),
                    "url": if owner.is_empty() || name.is_empty() { String::new() } else { format!("https://github.com/{owner}/{name}") },
                });
                if let Some(branch) = branch {
                    entry["branch"] = json!(branch);
                }
                entry
            })
            .collect();
    }
    let repos = data
        .get("repositories")
        .and_then(Value::as_array)
        .or_else(|| data.as_array());
    repos
        .into_iter()
        .flatten()
        .filter_map(|repo| {
            let url = [repo.get("url"), repo.get("repository")]
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .find(|url| !url.is_empty())?;
            let name = repo
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map_or_else(
                    || {
                        let parts: Vec<&str> = url.split('/').collect();
                        parts[parts.len().saturating_sub(2)..].join("/")
                    },
                    str::to_owned,
                );
            Some(json!({"name": name, "url": url}))
        })
        .collect()
}

/// Legacy `maskApiKey`.
pub(crate) fn mask_api_key(key: &str) -> String {
    let units: Vec<u16> = key.encode_utf16().collect();
    if units.len() <= 4 {
        return "****".to_owned();
    }
    format!(
        "****{}",
        String::from_utf16_lossy(&units[units.len() - 4..])
    )
}

/// Zod `.url()`: what `new URL()` accepts.
fn valid_url(value: &str) -> bool {
    url::Url::parse(value).is_ok()
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// A Zod `.optional()` field check.
fn optional_ok(object: &Map<String, Value>, key: &str, check: impl Fn(&Value) -> bool) -> bool {
    object.get(key).is_none_or(check)
}

/// Legacy `CreateCloudAgentTaskSchema`.
pub(crate) fn valid_task(body: &Value) -> bool {
    let Some(body) = body.as_object() else {
        return false;
    };
    let provider_ok = body
        .get("providerId")
        .and_then(Value::as_str)
        .is_some_and(|provider| provider_name(provider).is_some());
    let prompt_ok = body
        .get("prompt")
        .and_then(Value::as_str)
        .is_some_and(|prompt| (1..=10_000).contains(&utf16_len(prompt)));
    let source_ok = body
        .get("source")
        .and_then(Value::as_object)
        .is_some_and(|source| {
            source
                .get("repoName")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.is_empty())
                && source
                    .get("repoUrl")
                    .and_then(Value::as_str)
                    .is_some_and(valid_url)
                && optional_ok(source, "branch", Value::is_string)
        });
    let options_ok = optional_ok(body, "options", |options| {
        options.as_object().is_some_and(|options| {
            optional_ok(options, "autoCreatePr", Value::is_boolean)
                && optional_ok(options, "planApprovalRequired", Value::is_boolean)
                && optional_ok(options, "environment", |environment| {
                    environment
                        .as_object()
                        .is_some_and(|environment| environment.values().all(Value::is_string))
                })
        })
    });
    provider_ok && prompt_ok && source_ok && options_ok
}

/// Legacy `SaveCredentialSchema`: provider, key and optional base URL.
pub(crate) fn credential_input(body: &Value) -> Option<(String, String, Option<String>)> {
    let body = body.as_object()?;
    let provider = body
        .get("providerId")?
        .as_str()
        .filter(|p| provider_name(p).is_some())?;
    let key = body.get("apiKey")?.as_str().filter(|key| !key.is_empty())?;
    let base_url = match body.get("baseUrl") {
        None => None,
        Some(value) => Some(value.as_str().filter(|url| valid_url(url))?.to_owned()),
    };
    Some((provider.to_owned(), key.to_owned(), base_url))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("cloud_agents_oracle.json")).unwrap()
    }

    const NOW: &str = "2026-03-04T05:06:07.890Z";

    fn credentials(value: &Value) -> Credentials {
        Credentials {
            api_key: value["apiKey"].as_str().unwrap().to_owned(),
            base_url: value["baseUrl"].as_str().map(str::to_owned),
        }
    }

    fn request(call: &Call) -> Value {
        let headers: Map<String, Value> = call
            .headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), json!(value)))
            .collect();
        json!([
            call.url,
            call.method,
            headers,
            call.body.clone().unwrap_or(Value::Null)
        ])
    }

    #[test]
    fn statuses_map_like_the_legacy_matcher() {
        for case in oracle()["mapStatus"].as_array().unwrap() {
            assert_eq!(
                map_status(case[0].as_str().unwrap()),
                case[1],
                "{}",
                case[0]
            );
        }
    }

    #[test]
    fn creations_follow_the_legacy_adapters() {
        for case in oracle()["creates"].as_array().unwrap() {
            let provider = case[0].as_str().unwrap();
            let credentials = credentials(&case[3]);
            let expected = &case[5];
            let sent = &expected["requests"][0];
            let prompt = &sent[3]["prompt"];
            let prompt = prompt.as_str().or_else(|| prompt["text"].as_str()).unwrap();
            let call = create_call(provider, prompt, &case[1], &case[2], &credentials);
            assert_eq!(request(&call), *sent, "{case}");
            let answer = &case[4];
            match answer["status"].as_u64() {
                Some(status) if status >= 300 => {
                    let body = answer["body"].as_str().unwrap();
                    let status = u16::try_from(status).unwrap();
                    assert_eq!(failure(provider, "create", status, body), expected["error"]);
                }
                _ => {
                    let (external, status) = created(provider, &answer["body"], "TASK_ID");
                    assert_eq!(json!(external), expected["value"]["externalId"], "{case}");
                    assert_eq!(status, expected["value"]["status"], "{case}");
                }
            }
        }
    }

    fn generators() -> (impl FnMut() -> String, impl FnMut() -> String) {
        (|| "ACT_ID".to_owned(), || "UUID".to_owned())
    }

    #[test]
    fn status_answers_are_read_like_the_legacy_adapters() {
        let oracle = oracle();
        let cases = oracle["julesStatus"]
            .as_array()
            .unwrap()
            .iter()
            .map(|case| ("jules", case))
            .chain(
                oracle["otherStatus"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|case| (case[0].as_str().unwrap(), case)),
            );
        for (provider, case) in cases {
            let (data, extra, expected) = if provider == "jules" {
                (&case[0], &case[1], &case[2])
            } else {
                (&case[1], &Value::Null, &case[2])
            };
            if data.is_string() {
                continue; // a failed read, covered by `failure`
            }
            let external = if provider == "jules" {
                "sessions/abc "
            } else {
                "ext/1"
            };
            let credentials = Credentials {
                api_key: if provider == "cursor-cloud" {
                    "key-2"
                } else {
                    "key-1"
                }
                .to_owned(),
                base_url: (provider == "cursor-cloud")
                    .then(|| "https://cursor.example/v9/".to_owned()),
            };
            let calls: Vec<Value> = status_calls(provider, external, &credentials)
                .iter()
                .map(request)
                .collect();
            assert_eq!(json!(calls), expected["requests"], "{case}");
            let (mut ids, mut uuid) = generators();
            let parsed = parse_status(
                provider,
                external,
                data,
                (!extra.is_null()).then_some(extra),
                &mut ids,
                &mut uuid,
                NOW,
            );
            match parsed {
                Ok(status) => {
                    let mut actual = json!({
                        "status": status.status,
                        "externalId": status.external_id,
                        "activities": status.activities,
                    });
                    if let Some(result) = status.result {
                        actual["result"] = result;
                    }
                    if let Some(error) = status.error {
                        actual["error"] = json!(error);
                    }
                    assert_eq!(actual, expected["value"], "{case}");
                }
                Err(_) => assert!(expected.get("error").is_some(), "{case}"),
            }
        }
    }

    #[test]
    fn actions_and_sources_follow_the_legacy_adapters() {
        let oracle = oracle();
        let credentials = Credentials {
            api_key: "key-1".to_owned(),
            base_url: None,
        };
        for case in oracle["actions"].as_array().unwrap() {
            let provider = case[0].as_str().unwrap();
            let expected = &case[3];
            let call = if case[1] == "message" {
                Ok(message_call(
                    provider,
                    "sessions/e 1",
                    "hello",
                    &credentials,
                ))
            } else {
                approve_call(provider, "sessions/e 1", &credentials)
            };
            match call {
                Ok(call) => {
                    assert_eq!(json!([request(&call)]), expected["requests"], "{case}");
                    if case[2] == 500 {
                        let operation = case[1].as_str().unwrap();
                        assert_eq!(failure(provider, operation, 500, "nope"), expected["error"]);
                    }
                }
                Err(message) => assert_eq!(expected["error"], message, "{case}"),
            }
        }
        for case in oracle["listSources"].as_array().unwrap() {
            let provider = case[0].as_str().unwrap();
            let expected = &case[2];
            let calls: Vec<Value> = sources_call(provider, &credentials)
                .iter()
                .map(request)
                .collect();
            assert_eq!(json!(calls), expected["requests"], "{case}");
            if case[1] == "500" {
                continue;
            }
            assert_eq!(
                json!(parse_sources(provider, &case[1])),
                expected["value"],
                "{case}"
            );
        }
        assert_eq!(
            failure("jules", "sources", 500, "x"),
            "Jules list sources failed: 500 x"
        );
    }

    #[test]
    fn inputs_validate_like_the_legacy_schemas() {
        let oracle = oracle();
        for case in oracle["taskSchema"].as_array().unwrap() {
            assert_eq!(json!(valid_task(&case[0])), case[1], "{}", case[0]);
        }
        for case in oracle["masks"].as_array().unwrap() {
            assert_eq!(mask_api_key(case[0].as_str().unwrap()), case[1]);
        }
        assert!(credential_input(&json!({"providerId": "jules", "apiKey": "k"})).is_some());
        assert!(credential_input(&json!({"providerId": "jules", "apiKey": ""})).is_none());
        assert!(credential_input(&json!({"providerId": "x", "apiKey": "k"})).is_none());
        assert!(credential_input(
            &json!({"providerId": "cursor-cloud", "apiKey": "k", "baseUrl": "nope"})
        )
        .is_none());
        assert_eq!(
            github_owner_repo("https://github.com/a/b.GIT", "n"),
            ("a".to_owned(), "b".to_owned())
        );
    }
}
