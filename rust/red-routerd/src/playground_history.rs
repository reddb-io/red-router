//! Durable Playground conversations owned by the authenticated management principal.
use super::*;
use crate::storage::Database;
use crate::usage_store::{Query as DbQuery, Session, UsageRow};
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS redrouter_playground_sessions (record_id TEXT PRIMARY KEY, owner_scope TEXT NOT NULL, session_id TEXT NOT NULL, chat_title TEXT NOT NULL, model_id TEXT NOT NULL, created_unix_ms BIGINT NOT NULL, modified_unix_ms BIGINT NOT NULL, generation TEXT NOT NULL, transcript_json TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS redrouter_playground_owner ON redrouter_playground_sessions (owner_scope, modified_unix_ms, session_id)",
];
const SUMMARY: &str = "session_id,chat_title,model_id,created_unix_ms,modified_unix_ms,generation";
const MAX_BODY: usize = 12 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Turn {
    role: Role,
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    images: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metrics: Option<Metrics>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Metrics {
    model: String,
    latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_token_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completion_tokens: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Transcript {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    system: String,
    messages: Vec<Turn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    title: String,
    model: String,
    system: Option<String>,
    messages: Vec<Turn>,
    version: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    id: String,
    title: String,
    model: String,
    created_at: i64,
    updated_at: i64,
    version: String,
}

impl Summary {
    fn read(row: &UsageRow) -> Result<Self, &'static str> {
        Ok(Self {
            id: row.get("session_id")?,
            title: row.get("chat_title")?,
            model: row.get("model_id")?,
            created_at: row.get("created_unix_ms")?,
            updated_at: row.get("modified_unix_ms")?,
            version: row.get("generation")?,
        })
    }
}

#[derive(Serialize)]
struct Conversation {
    #[serde(flatten)]
    summary: Summary,
    #[serde(flatten)]
    transcript: Transcript,
}

#[derive(Deserialize)]
pub struct PageQuery {
    limit: Option<u16>,
    after: Option<String>,
}

#[derive(Deserialize)]
pub struct DeleteQuery {
    version: String,
}

fn failed(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": { "message": message } })),
    )
        .into_response()
}

fn unavailable() -> Response {
    failed(
        StatusCode::SERVICE_UNAVAILABLE,
        "Playground history storage unavailable",
    )
}

fn missing() -> Response {
    failed(StatusCode::NOT_FOUND, "Playground conversation not found")
}

fn conflict() -> Response {
    failed(
        StatusCode::CONFLICT,
        "Conversation changed. Reopen it before saving again.",
    )
}

fn private_json(value: impl Serialize, status: StatusCode) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

async fn principal<'a>(
    state: &'a ProxyState,
    headers: &HeaderMap,
) -> Result<(&'a Database, String), Response> {
    let control = state.control_plane.as_ref().ok_or_else(unavailable)?;
    let scope = control.management_scope(headers).await.ok_or_else(|| {
        failed(
            StatusCode::UNAUTHORIZED,
            "Management authentication required",
        )
    })?;
    // Management principal and tenant are server-derived. The inference key
    // and its permissions do not determine access to saved transcripts.
    let mut owner = Sha256::new();
    owner.update(scope.tenant_id.as_deref().unwrap_or("").as_bytes());
    owner.update([0]);
    owner.update(scope.actor.as_bytes());
    Ok((&control.0.database, hex::encode(owner.finalize())))
}

async fn store(state: &ProxyState, headers: &HeaderMap) -> Result<(Session, String), Response> {
    let (db, owner) = principal(state, headers).await?;
    Ok((Session::read(db).await.map_err(|_| unavailable())?, owner))
}

fn row_key(owner: &str, id: &str) -> String {
    format!("{owner}:{id}")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn valid_image(url: &str) -> bool {
    let Some((kind, base64)) = url
        .strip_prefix("data:image/")
        .and_then(|url| url.split_once(";base64,"))
    else {
        return false;
    };
    !kind.is_empty()
        && kind.len() <= 64
        && kind
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
        && !base64.is_empty()
        && base64
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
}

async fn read_row(
    session: &mut Session,
    key: &str,
    owner: &str,
    transcript: bool,
) -> Result<Option<UsageRow>, Response> {
    let content = if transcript { ",transcript_json" } else { "" };
    DbQuery::new(format!("SELECT {SUMMARY}{content} FROM redrouter_playground_sessions WHERE record_id=$1 AND owner_scope=$2"))
        .bind(key).bind(owner).fetch_optional(session).await.map_err(|_| unavailable())
}

pub async fn list(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(page): Query<PageQuery>,
) -> Response {
    let (mut db, owner) = match store(&state, &headers).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    let limit = page.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return failed(StatusCode::BAD_REQUEST, "limit must be between 1 and 100");
    }
    let mut query = DbQuery::new(format!(
        "SELECT {SUMMARY} FROM redrouter_playground_sessions WHERE owner_scope="
    ));
    query.push_bind(owner);
    if let Some(after) = page.after {
        let Some((time, id)) = after
            .split_once(':')
            .and_then(|(time, id)| Some((time.parse::<i64>().ok()?, id)))
            .filter(|(time, id)| *time > 0 && valid_id(id))
        else {
            return failed(StatusCode::BAD_REQUEST, "Invalid history cursor");
        };
        query
            .push(" AND (modified_unix_ms < ")
            .push_bind(time)
            .push(" OR (modified_unix_ms = ")
            .push_bind(time)
            .push(" AND session_id < ")
            .push_bind(id)
            .push("))");
    }
    query.push(&format!(
        " ORDER BY modified_unix_ms DESC,session_id DESC LIMIT {}",
        limit + 1
    ));
    let result = query.fetch_all(&mut db).await.and_then(|rows| {
        rows.iter()
            .map(Summary::read)
            .collect::<Result<Vec<_>, _>>()
    });
    let Ok(mut sessions) = result else {
        return unavailable();
    };
    let more = sessions.len() > usize::from(limit);
    sessions.truncate(usize::from(limit));
    let cursor = sessions
        .last()
        .filter(|_| more)
        .map(|last| format!("{}:{}", last.updated_at, last.id));
    private_json(
        serde_json::json!({"data": sessions, "nextCursor": cursor}),
        StatusCode::OK,
    )
}

pub async fn get(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (mut db, owner) = match store(&state, &headers).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    if !valid_id(&id) {
        return missing();
    }
    match read_row(&mut db, &row_key(&owner, &id), &owner, true).await {
        Ok(Some(row)) => {
            let conversation = Summary::read(&row).and_then(|summary| {
                let data: String = row.get("transcript_json")?;
                let transcript = serde_json::from_str(&data).map_err(|_| "invalid conversation")?;
                Ok(Conversation {
                    summary,
                    transcript,
                })
            });
            match conversation {
                Ok(value) => private_json(value, StatusCode::OK),
                Err(_) => unavailable(),
            }
        }
        Ok(None) => missing(),
        Err(response) => response,
    }
}

pub async fn put(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (database, owner) = match principal(&state, request.headers()).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    if !valid_id(&id) {
        return failed(StatusCode::BAD_REQUEST, "Invalid conversation ID");
    }
    let Ok(body) = to_bytes(request.into_body(), MAX_BODY).await else {
        return failed(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Conversation exceeds the 12 MiB request limit",
        );
    };
    let Ok(input) = serde_json::from_slice::<Write>(&body) else {
        return failed(StatusCode::BAD_REQUEST, "Invalid conversation body");
    };
    let title = input.title.trim();
    let model = input.model.trim();
    if title.is_empty()
        || title.chars().count() > 256
        || model.len() > 512
        || input.messages.is_empty()
        || input
            .version
            .as_deref()
            .is_some_and(|version| !valid_id(version))
        || input.messages.iter().any(|turn| {
            turn.images.as_ref().is_some_and(|images| {
                turn.role != Role::User
                    || images.len() > 8
                    || images.iter().any(|image| !valid_image(image))
            })
        })
    {
        return failed(StatusCode::BAD_REQUEST, "Invalid conversation fields");
    }
    let transcript = Transcript {
        system: input.system.unwrap_or_default(),
        messages: input.messages,
    };
    let Ok(json) = serde_json::to_string(&transcript) else {
        return unavailable();
    };
    let Ok(now) = unix_time_ms() else {
        return unavailable();
    };
    let Ok(generation) = random_token(16) else {
        return unavailable();
    };
    let Ok(mut db) = Session::read(database).await else {
        return unavailable();
    };
    let key = row_key(&owner, &id);
    let (change, created, updated, status) = if let Some(version) = input.version {
        let current = match read_row(&mut db, &key, &owner, false).await {
            Ok(Some(row)) => match Summary::read(&row) {
                Ok(row) => row,
                Err(_) => return unavailable(),
            },
            Ok(None) => return missing(),
            Err(response) => return response,
        };
        if current.version != version {
            return conflict();
        }
        let updated = now.max(current.updated_at);
        let write = DbQuery::new("UPDATE redrouter_playground_sessions SET chat_title=$1,model_id=$2,modified_unix_ms=$3,transcript_json=$4,generation=$5 WHERE record_id=$6 AND owner_scope=$7 AND generation=$8")
            .bind(title).bind(model).bind(updated).bind(json).bind(&generation).bind(key).bind(owner).bind(version)
            .execute(&mut db).await;
        (write, current.created_at, updated, StatusCode::OK)
    } else {
        let write = DbQuery::new("INSERT INTO redrouter_playground_sessions (record_id,owner_scope,session_id,chat_title,model_id,created_unix_ms,modified_unix_ms,generation,transcript_json) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (record_id) DO NOTHING")
            .bind(key).bind(owner).bind(&id).bind(title).bind(model).bind(now).bind(now).bind(&generation).bind(json)
            .execute(&mut db).await;
        (write, now, now, StatusCode::CREATED)
    };
    match change {
        Ok(1) => private_json(
            Conversation {
                summary: Summary {
                    id,
                    title: title.to_owned(),
                    model: model.to_owned(),
                    created_at: created,
                    updated_at: updated,
                    version: generation,
                },
                transcript,
            },
            status,
        ),
        Ok(_) => conflict(),
        Err(_) => unavailable(),
    }
}

pub async fn delete(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<DeleteQuery>,
) -> Response {
    let (mut db, owner) = match store(&state, &headers).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    if !valid_id(&id) {
        return missing();
    }
    let key = row_key(&owner, &id);
    match DbQuery::new("DELETE FROM redrouter_playground_sessions WHERE record_id=$1 AND owner_scope=$2 AND generation=$3")
        .bind(&key).bind(&owner).bind(query.version).execute(&mut db).await {
        Ok(1) => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => match read_row(&mut db, &key, &owner, false).await {
            Ok(Some(_)) => conflict(),
            Ok(None) => missing(),
            Err(response) => response,
        },
        Err(_) => unavailable(),
    }
}
