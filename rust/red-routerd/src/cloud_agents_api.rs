//! Cloud agent tasks and credentials (legacy `src/lib/cloudAgent/{db,
//! credentials,api,registry}.ts` and the `/api/v1/agents/*` routes), on the
//! SQLite store like the A2A tasks.
//!
//! Instance admins create tasks on a remote coding agent (Jules, Devin,
//! Codex Cloud, Cursor Cloud), read them (a read syncs the remote status),
//! approve plans, send follow-up messages, cancel and delete them; every
//! stored change is broadcast as an `agent.task.updated` event with source
//! `cloud-agent`. Provider API keys live in `redrouter_cloud_agent_credentials`
//! encrypted under the native storage key and are only ever shown masked;
//! the health route probes each configured provider with a five-second
//! limit.
//!
//! Deliberate differences: the task routes read the same credential store
//! as the credentials and health routes (the legacy task routes read the
//! active provider connection named after the agent instead, while the
//! health route read this store), timestamps are ISO 8601 throughout, the
//! routes answer same-origin only (no CORS preflight), and remote calls
//! time out after 60 seconds with answers capped at 4 MiB.
use super::*;
use crate::cloud_agents::{self, Call, Credentials};
use axum::body::Bytes;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub(crate) const CREATE_TASKS: &str = "CREATE TABLE IF NOT EXISTS redrouter_cloud_agent_tasks (id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, external_id TEXT, status TEXT NOT NULL, prompt TEXT NOT NULL, source TEXT NOT NULL, options TEXT NOT NULL, result TEXT, activities TEXT NOT NULL, error TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, completed_at TEXT)";
pub(crate) const CREATE_TASKS_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_cloud_agent_tasks_created ON redrouter_cloud_agent_tasks (created_at)";
pub(crate) const CREATE_CREDENTIALS: &str = "CREATE TABLE IF NOT EXISTS redrouter_cloud_agent_credentials (provider_id TEXT PRIMARY KEY, api_key_encrypted TEXT NOT NULL, base_url TEXT, updated_at TEXT NOT NULL)";

const COLUMNS: &str = "id, provider_id, external_id, status, prompt, source, options, result, activities, error, created_at, updated_at, completed_at";
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// Legacy health probe timeout.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .unwrap_or_default()
});

/// The associated data of a provider's encrypted key.
pub(crate) fn credential_aad(provider: &str) -> String {
    format!("cloud-agent-credential:{provider}")
}

fn now_iso() -> String {
    memories::iso(memories::now_ms()).unwrap_or_default()
}

/// Legacy `generateTaskId` / `generateActivityId`: a prefix, the clock and
/// a random suffix.
fn generated_id(prefix: &str) -> String {
    let mut bytes = [0_u8; 8];
    let _ = getrandom::fill(&mut bytes);
    format!("{prefix}_{}_{}", memories::now_ms(), hex::encode(bytes))
}

/// A stored task row.
struct TaskRow {
    id: String,
    provider: String,
    external_id: Option<String>,
    status: String,
    prompt: String,
    source: String,
    options: String,
    result: Option<String>,
    activities: String,
    error: Option<String>,
    created_at: String,
    updated_at: String,
    completed_at: Option<String>,
}

fn read_row(row: &sqlx::any::AnyRow) -> Result<TaskRow, &'static str> {
    let invalid = |_| "cannot read cloud agent task";
    Ok(TaskRow {
        id: row.try_get("id").map_err(invalid)?,
        provider: row.try_get("provider_id").map_err(invalid)?,
        external_id: row.try_get("external_id").map_err(invalid)?,
        status: row.try_get("status").map_err(invalid)?,
        prompt: row.try_get("prompt").map_err(invalid)?,
        source: row.try_get("source").map_err(invalid)?,
        options: row.try_get("options").map_err(invalid)?,
        result: row.try_get("result").map_err(invalid)?,
        activities: row.try_get("activities").map_err(invalid)?,
        error: row.try_get("error").map_err(invalid)?,
        created_at: row.try_get("created_at").map_err(invalid)?,
        updated_at: row.try_get("updated_at").map_err(invalid)?,
        completed_at: row.try_get("completed_at").map_err(invalid)?,
    })
}

fn parse_or(text: Option<&str>, fallback: Value) -> Value {
    text.and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(fallback)
}

impl TaskRow {
    /// Legacy `serializeCloudAgentTask`.
    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "providerId": self.provider,
            "externalId": self.external_id,
            "status": self.status,
            "prompt": self.prompt,
            "source": parse_or(Some(&self.source), json!({})),
            "options": parse_or(Some(&self.options), json!({})),
            "result": self.result.as_deref().map(|result| parse_or(Some(result), json!({}))),
            "activities": parse_or(Some(&self.activities), json!([])),
            "error": self.error,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "completedAt": self.completed_at,
        })
    }
}

/// The columns an update may set (legacy `ALLOWED_UPDATE_COLUMNS`).
#[derive(Default)]
struct Update {
    status: Option<String>,
    result: Option<Option<String>>,
    activities: Option<String>,
    error: Option<Option<String>>,
    completed_at: Option<Option<String>>,
}

/// One remote answer: the status and body, `Err` when unreachable.
async fn send(call: &Call, timeout: Duration) -> Result<(u16, String), String> {
    let method = reqwest::Method::from_bytes(call.method.as_bytes()).map_err(|e| e.to_string())?;
    let mut request = CLIENT.request(method, &call.url).timeout(timeout);
    for (name, value) in &call.headers {
        request = request.header(*name, value);
    }
    if let Some(body) = &call.body {
        request = request.body(body.to_string());
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| error.to_string())?;
        if body.len() + chunk.len() > MAX_ANSWER_BYTES {
            return Err("answer too large".to_owned());
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// A successful JSON answer, or the legacy failure message.
async fn answer(provider: &str, operation: &str, call: &Call) -> Result<Value, String> {
    let (status, body) = send(call, CALL_TIMEOUT).await?;
    if !(200..300).contains(&status) {
        return Err(cloud_agents::failure(provider, operation, status, &body));
    }
    serde_json::from_str(&body).map_err(|error| error.to_string())
}

impl ControlPlane {
    async fn cloud_agent_pool(&self) -> Result<&sqlx::AnyPool, &'static str> {
        self.a2a_pool()
            .await
            .map_err(|_| "Cloud agent storage unavailable")
    }

    /// Legacy `getCloudAgentCredentialFromDb`: the decrypted credentials.
    async fn cloud_agent_credentials(
        &self,
        provider: &str,
    ) -> Result<Option<Credentials>, &'static str> {
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT api_key_encrypted, base_url FROM redrouter_cloud_agent_credentials WHERE provider_id = ?",
        )
        .bind(provider)
        .fetch_optional(self.cloud_agent_pool().await?)
        .await
        .map_err(|_| "cannot read cloud agent credentials")?;
        let Some((stored, base_url)) = row else {
            return Ok(None);
        };
        let key = credential_crypto::decrypt_async(
            &stored,
            &credential_aad(provider),
            self.0.encryption_key.as_str(),
        )
        .await?;
        Ok(Some(Credentials {
            api_key: key.as_str().to_owned(),
            base_url,
        }))
    }

    async fn cloud_agent_task(&self, id: &str) -> Result<Option<TaskRow>, &'static str> {
        sqlx::query(&format!(
            "SELECT {COLUMNS} FROM redrouter_cloud_agent_tasks WHERE id = ?"
        ))
        .bind(id)
        .fetch_optional(self.cloud_agent_pool().await?)
        .await
        .map_err(|_| "cannot read cloud agent task")?
        .as_ref()
        .map(read_row)
        .transpose()
    }

    /// Legacy `updateCloudAgentTask`, broadcasting the row's status.
    async fn update_cloud_agent_task(&self, id: &str, update: Update) -> Result<(), &'static str> {
        let mut sets = vec!["updated_at = ?".to_owned()];
        let mut values: Vec<Option<String>> = vec![Some(now_iso())];
        for (column, value) in [
            ("status", update.status.clone().map(Some)),
            ("result", update.result),
            ("activities", update.activities.map(Some)),
            ("error", update.error),
            ("completed_at", update.completed_at),
        ] {
            if let Some(value) = value {
                sets.push(format!("{column} = ?"));
                values.push(value);
            }
        }
        let sql = format!(
            "UPDATE redrouter_cloud_agent_tasks SET {} WHERE id = ?",
            sets.join(", ")
        );
        let mut query = sqlx::query(&sql);
        for value in values {
            query = query.bind(value);
        }
        query
            .bind(id)
            .execute(self.cloud_agent_pool().await?)
            .await
            .map_err(|_| "cannot write cloud agent task")?;
        let status = match update.status {
            Some(status) => Some(status),
            None => self.cloud_agent_task(id).await?.map(|row| row.status),
        };
        if let Some(status) = status {
            a2a_tasks::broadcast_update("cloud-agent", id, &status);
        }
        Ok(())
    }

    /// Legacy task read: sync the remote status first (failures are
    /// logged, never answered).
    async fn sync_cloud_agent_task(&self, row: &TaskRow) {
        let Some(external) = row.external_id.as_deref() else {
            return;
        };
        if cloud_agents::provider_name(&row.provider).is_none() {
            return;
        }
        let Ok(Some(credentials)) = self.cloud_agent_credentials(&row.provider).await else {
            return;
        };
        let calls = cloud_agents::status_calls(&row.provider, external, &credentials);
        let synced = async {
            let data = answer(&row.provider, "status", &calls[0]).await?;
            let extra = match calls.get(1) {
                Some(call) => match send(call, CALL_TIMEOUT).await {
                    Ok((status, body)) if (200..300).contains(&status) => {
                        serde_json::from_str::<Value>(&body).ok()
                    }
                    _ => None,
                },
                None => None,
            };
            let now = now_iso();
            cloud_agents::parse_status(
                &row.provider,
                &data,
                extra.as_ref(),
                &mut || generated_id("act"),
                &mut || random_uuid_v4().unwrap_or_default(),
                &now,
            )
        };
        match synced.await {
            Ok(status) => {
                let finished = matches!(status.status, "completed" | "failed");
                let update = Update {
                    status: Some(status.status.to_owned()),
                    result: Some(status.result.map(|result| result.to_string())),
                    activities: Some(Value::Array(status.activities).to_string()),
                    error: Some(status.error.filter(|error| !error.is_empty())),
                    completed_at: Some(finished.then(now_iso)),
                };
                if let Err(error) = self.update_cloud_agent_task(&row.id, update).await {
                    eprintln!("cloud agent task sync failed: {error}");
                }
            }
            Err(error) => eprintln!(
                "cloud agent task sync failed: {}",
                crate::error_sanitization::sanitize_error_message(&error)
            ),
        }
    }
}

macro_rules! cloud_admin {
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

fn plain(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// Legacy error answer: the sanitized message, else a generic one.
fn internal(message: &str) -> Response {
    let sanitized = crate::error_sanitization::sanitize_error_message(message);
    let message = if sanitized.is_empty() {
        "Internal server error"
    } else {
        sanitized.as_str()
    };
    plain(StatusCode::INTERNAL_SERVER_ERROR, message)
}

fn missing_credentials(provider: &str) -> Response {
    plain(
        StatusCode::BAD_REQUEST,
        &format!("No active credentials configured for cloud agent provider: {provider}"),
    )
}

#[derive(Default, Deserialize)]
pub struct TaskQuery {
    pub provider: Option<String>,
    pub status: Option<String>,
    pub limit: Option<String>,
    pub id: Option<String>,
}

/// Legacy `getLimit`: 1 to 500, default 50.
fn limit(raw: Option<&str>) -> i64 {
    let text = raw.unwrap_or("50");
    let digits: String = {
        let trimmed = text.trim_start();
        let (sign, rest) = match trimmed.strip_prefix('-') {
            Some(rest) => ("-", rest),
            None => ("", trimmed.strip_prefix('+').unwrap_or(trimmed)),
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            String::new()
        } else {
            format!("{sign}{digits}")
        }
    };
    digits
        .parse::<i64>()
        .map_or(50, |value| value.clamp(1, 500))
}

/// `GET /api/v1/agents/tasks`: the newest tasks, by provider or status.
pub async fn list_tasks(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<TaskQuery>,
) -> Response {
    let control = cloud_admin!(state, headers);
    let pool = match control.cloud_agent_pool().await {
        Ok(pool) => pool,
        Err(error) => return internal(error),
    };
    let (clause, value) = match (&query.provider, &query.status) {
        (Some(provider), _) if !provider.is_empty() => (" WHERE provider_id = ?", Some(provider)),
        (_, Some(status)) if !status.is_empty() => (" WHERE status = ?", Some(status)),
        _ => ("", None),
    };
    let sql = format!(
        "SELECT {COLUMNS} FROM redrouter_cloud_agent_tasks{clause} ORDER BY created_at DESC LIMIT ?"
    );
    let mut select = sqlx::query(&sql);
    if let Some(value) = value {
        select = select.bind(value);
    }
    let rows = match select
        .bind(limit(query.limit.as_deref()))
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(_) => return internal("cannot read cloud agent tasks"),
    };
    let tasks: Result<Vec<Value>, _> = rows
        .iter()
        .map(|row| read_row(row).map(|row| row.view()))
        .collect();
    match tasks {
        Ok(tasks) => Json(json!({ "data": tasks })).into_response(),
        Err(error) => internal(error),
    }
}

/// `POST /api/v1/agents/tasks`: create a task on the remote agent.
pub async fn create_task(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let control = cloud_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return internal("Invalid JSON body");
    };
    if !cloud_agents::valid_task(&body) {
        return plain(StatusCode::BAD_REQUEST, "Validation failed");
    }
    let provider = body["providerId"].as_str().unwrap_or_default().to_owned();
    let prompt = body["prompt"].as_str().unwrap_or_default().to_owned();
    let source = body["source"].clone();
    let options = body.get("options").cloned().unwrap_or_else(|| json!({}));
    let credentials = match control.cloud_agent_credentials(&provider).await {
        Ok(Some(credentials)) => credentials,
        Ok(None) => return missing_credentials(&provider),
        Err(error) => return internal(error),
    };
    let task_id = generated_id("task");
    let call = cloud_agents::create_call(&provider, &prompt, &source, &options, &credentials);
    let data = match answer(&provider, "create", &call).await {
        Ok(data) => data,
        Err(error) => return internal(&error),
    };
    let (external_id, status) = cloud_agents::created(&provider, &data, &task_id);
    let now = now_iso();
    let pool = match control.cloud_agent_pool().await {
        Ok(pool) => pool,
        Err(error) => return internal(error),
    };
    let inserted = sqlx::query(&format!("INSERT INTO redrouter_cloud_agent_tasks ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, NULL, '[]', NULL, ?, ?, NULL)"))
        .bind(&task_id)
        .bind(&provider)
        .bind(&external_id)
        .bind(status)
        .bind(&prompt)
        .bind(source.to_string())
        .bind(options.to_string())
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await;
    if inserted.is_err() {
        return internal("cannot write cloud agent task");
    }
    a2a_tasks::broadcast_update("cloud-agent", &task_id, status);
    let mut data = json!({
        "id": task_id,
        "providerId": provider,
        "status": status,
        "prompt": prompt,
        "source": source,
        "options": options,
        "createdAt": now,
    });
    if let Some(external_id) = external_id {
        data["externalId"] = json!(external_id);
    }
    (StatusCode::CREATED, Json(json!({ "data": data }))).into_response()
}

async fn delete_row(control: &ControlPlane, id: &str) -> Result<(), &'static str> {
    sqlx::query("DELETE FROM redrouter_cloud_agent_tasks WHERE id = ?")
        .bind(id)
        .execute(control.cloud_agent_pool().await?)
        .await
        .map(|_| ())
        .map_err(|_| "cannot delete cloud agent task")
}

/// `DELETE /api/v1/agents/tasks?id=`.
pub async fn delete_task_by_query(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<TaskQuery>,
) -> Response {
    let control = cloud_admin!(state, headers);
    let Some(id) = query.id.filter(|id| !id.is_empty()) else {
        return plain(StatusCode::BAD_REQUEST, "Task ID required");
    };
    match delete_row(&control, &id).await {
        Ok(()) => Json(json!({"success": true})).into_response(),
        Err(error) => internal(error),
    }
}

/// `GET /api/v1/agents/tasks/{id}`: the task after a remote status sync.
pub async fn get_task(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let control = cloud_admin!(state, headers);
    let row = match control.cloud_agent_task(&id).await {
        Ok(Some(row)) => row,
        Ok(None) => return plain(StatusCode::NOT_FOUND, "Task not found"),
        Err(error) => return internal(error),
    };
    control.sync_cloud_agent_task(&row).await;
    match control.cloud_agent_task(&id).await {
        Ok(Some(row)) => Json(json!({"data": row.view()})).into_response(),
        Ok(None) => plain(StatusCode::NOT_FOUND, "Task not found"),
        Err(error) => internal(error),
    }
}

/// Legacy `TaskActionSchema`.
enum Action {
    Approve,
    Message(String),
    Cancel,
}

fn action(body: &Value) -> Option<Action> {
    match body.get("action")?.as_str()? {
        "approve" => Some(Action::Approve),
        "cancel" => Some(Action::Cancel),
        "message" => body
            .get("message")?
            .as_str()
            .filter(|message| !message.is_empty())
            .map(|message| Action::Message(message.to_owned())),
        _ => None,
    }
}

/// `POST /api/v1/agents/tasks/{id}`: approve, message or cancel.
pub async fn task_action(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let control = cloud_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return internal("Invalid JSON body");
    };
    let Some(action) = action(&body) else {
        return plain(StatusCode::BAD_REQUEST, "Validation failed");
    };
    let row = match control.cloud_agent_task(&id).await {
        Ok(Some(row)) => row,
        Ok(None) => return plain(StatusCode::NOT_FOUND, "Task not found"),
        Err(error) => return internal(error),
    };
    if cloud_agents::provider_name(&row.provider).is_none() {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "Agent not found");
    }
    let update = match action {
        Action::Cancel => Update {
            status: Some("cancelled".to_owned()),
            ..Update::default()
        },
        Action::Approve | Action::Message(_) => {
            let message = matches!(action, Action::Message(_));
            let Some(external) = row.external_id.as_deref() else {
                let what = if message { "message" } else { "approve" };
                return plain(
                    StatusCode::BAD_REQUEST,
                    &format!("No external task to {what}"),
                );
            };
            let credentials = match control.cloud_agent_credentials(&row.provider).await {
                Ok(Some(credentials)) => credentials,
                Ok(None) => return missing_credentials(&row.provider),
                Err(error) => return internal(error),
            };
            if let Action::Message(text) = &action {
                let call = cloud_agents::message_call(&row.provider, external, text, &credentials);
                if let Err(error) = send_expecting_success(&row.provider, "message", &call).await {
                    return internal(&error);
                }
                let mut activities = parse_or(Some(&row.activities), json!([]));
                if let Value::Array(items) = &mut activities {
                    items.push(cloud_agents::message_activity(
                        generated_id("act"),
                        text,
                        &now_iso(),
                    ));
                } else {
                    activities = json!([cloud_agents::message_activity(
                        generated_id("act"),
                        text,
                        &now_iso()
                    )]);
                }
                Update {
                    activities: Some(activities.to_string()),
                    ..Update::default()
                }
            } else {
                let call = match cloud_agents::approve_call(&row.provider, external, &credentials) {
                    Ok(call) => call,
                    Err(message) => return internal(message),
                };
                if let Err(error) = send_expecting_success(&row.provider, "approve", &call).await {
                    return internal(&error);
                }
                Update {
                    status: Some("running".to_owned()),
                    ..Update::default()
                }
            }
        }
    };
    if let Err(error) = control.update_cloud_agent_task(&id, update).await {
        return internal(error);
    }
    match control.cloud_agent_task(&id).await {
        Ok(row) => {
            Json(json!({"success": true, "data": row.map(|row| row.view())})).into_response()
        }
        Err(error) => internal(error),
    }
}

async fn send_expecting_success(
    provider: &str,
    operation: &str,
    call: &Call,
) -> Result<(), String> {
    let (status, body) = send(call, CALL_TIMEOUT).await?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(cloud_agents::failure(provider, operation, status, &body))
    }
}

/// `DELETE /api/v1/agents/tasks/{id}`.
pub async fn delete_task(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let control = cloud_admin!(state, headers);
    match control.cloud_agent_task(&id).await {
        Ok(Some(_)) => {}
        Ok(None) => return plain(StatusCode::NOT_FOUND, "Task not found"),
        Err(error) => return internal(error),
    }
    match delete_row(&control, &id).await {
        Ok(()) => Json(json!({"success": true})).into_response(),
        Err(error) => internal(error),
    }
}

/// `GET /api/v1/agents/credentials`: every stored credential, masked.
pub async fn list_credentials(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = cloud_admin!(state, headers);
    let pool = match control.cloud_agent_pool().await {
        Ok(pool) => pool,
        Err(error) => return internal(error),
    };
    let rows: Vec<(String, String, Option<String>, String)> = match sqlx::query_as(
        "SELECT provider_id, api_key_encrypted, base_url, updated_at FROM redrouter_cloud_agent_credentials ORDER BY provider_id",
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return internal("cannot read cloud agent credentials"),
    };
    let mut data = Vec::new();
    for (provider, stored, base_url, updated_at) in rows {
        let key = credential_crypto::decrypt_async(
            &stored,
            &credential_aad(&provider),
            control.0.encryption_key.as_str(),
        )
        .await
        .map(|key| key.as_str().to_owned())
        .unwrap_or_default();
        data.push(json!({
            "providerId": provider,
            "apiKey": cloud_agents::mask_api_key(&key),
            "baseUrl": base_url,
            "updatedAt": updated_at,
        }));
    }
    Json(json!({ "data": data })).into_response()
}

/// `POST /api/v1/agents/credentials`: save (encrypted) or replace a key.
pub async fn save_credential(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let control = cloud_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return internal("Invalid JSON body");
    };
    let Some((provider, key, base_url)) = cloud_agents::credential_input(&body) else {
        return plain(StatusCode::BAD_REQUEST, "Validation failed");
    };
    let encrypted = match credential_crypto::encrypt_async(
        &key,
        &credential_aad(&provider),
        control.0.encryption_key.as_str(),
    )
    .await
    {
        Ok(encrypted) => encrypted,
        Err(_) => return internal("Failed to encrypt API key"),
    };
    let pool = match control.cloud_agent_pool().await {
        Ok(pool) => pool,
        Err(error) => return internal(error),
    };
    let saved = sqlx::query("INSERT INTO redrouter_cloud_agent_credentials (provider_id, api_key_encrypted, base_url, updated_at) VALUES (?, ?, ?, ?) ON CONFLICT (provider_id) DO UPDATE SET api_key_encrypted = excluded.api_key_encrypted, base_url = excluded.base_url, updated_at = excluded.updated_at")
        .bind(&provider)
        .bind(&encrypted)
        .bind(&base_url)
        .bind(now_iso())
        .execute(pool)
        .await;
    if saved.is_err() {
        return internal("cannot write cloud agent credentials");
    }
    (
        StatusCode::CREATED,
        Json(json!({"data": {
            "providerId": provider,
            "apiKey": cloud_agents::mask_api_key(&key),
            "baseUrl": base_url,
        }})),
    )
        .into_response()
}

/// Legacy `checkProviderHealth`: list the provider's sources within five
/// seconds with its stored credentials.
async fn provider_health(control: &ControlPlane, provider: &str, name: &str) -> Value {
    let health = |connected: bool, latency: Duration, error: Option<String>| {
        let latency = u64::try_from(latency.as_millis()).unwrap_or(u64::MAX);
        let mut value =
            json!({"id": provider, "name": name, "connected": connected, "latencyMs": latency});
        if let Some(error) = error {
            value["error"] = json!(error);
        }
        value
    };
    let credentials = match control.cloud_agent_credentials(provider).await {
        Ok(Some(credentials)) => credentials,
        _ => {
            return health(
                false,
                Duration::ZERO,
                Some("No credentials configured".to_owned()),
            )
        }
    };
    let start = Instant::now();
    let Some(call) = cloud_agents::sources_call(provider, &credentials) else {
        return health(true, start.elapsed(), None);
    };
    match send(&call, HEALTH_TIMEOUT).await {
        Ok((status, body)) if (200..300).contains(&status) => {
            // The legacy adapters read the listed sources; an unreadable
            // answer fails the probe.
            match serde_json::from_str::<Value>(&body) {
                Ok(data) => {
                    let _sources = cloud_agents::parse_sources(provider, &data);
                    health(true, start.elapsed(), None)
                }
                Err(error) => health(false, start.elapsed(), Some(error.to_string())),
            }
        }
        // Cursor answers no sources on failure instead of throwing.
        Ok(_) if provider == "cursor-cloud" => health(true, start.elapsed(), None),
        Ok((status, body)) => health(
            false,
            start.elapsed(),
            Some(cloud_agents::failure(provider, "sources", status, &body)),
        ),
        Err(error) => {
            let error = if error.contains("timed out") || error.contains("operation timed out") {
                "Connection timed out".to_owned()
            } else {
                error
            };
            health(false, start.elapsed(), Some(error))
        }
    }
}

/// `GET /api/v1/agents/health`.
pub async fn health(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = cloud_admin!(state, headers);
    let checks = cloud_agents::PROVIDERS
        .iter()
        .map(|(provider, name)| provider_health(&control, provider, name));
    let providers = futures_util::future::join_all(checks).await;
    Json(json!({ "providers": providers })).into_response()
}
