//! The OpenAI Files API for batch input (legacy `src/lib/db/files.ts` and the
//! `/v1/files` routes).
//!
//! Files are kept in SQL storage with their content, like the legacy
//! `files` table, and belong to the client key that uploaded them (the
//! environment key is the legacy `env-key` owner); a key holding the
//! `manage` or `admin` scope sees every owner's files, as the legacy
//! `canAccessOwnedRecord` allows. A deleted or expired file keeps its row
//! and loses its content. The batches that read them come next.
use super::*;
use axum::body::Bytes;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_files (id TEXT PRIMARY KEY, owner TEXT NOT NULL, tenant_id TEXT NOT NULL, bytes BIGINT NOT NULL, created_at BIGINT NOT NULL, filename TEXT NOT NULL, purpose TEXT NOT NULL, content BLOB, mime_type TEXT, expires_at BIGINT, deleted_at BIGINT)";
pub(crate) const CREATE_OWNER_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_files_owner ON redrouter_files (owner, created_at)";

/// Legacy `DEFAULT_BATCH_EXPIRATION_SECONDS`: batch files expire after 30 days.
const DEFAULT_BATCH_EXPIRATION_SECONDS: i64 = 30 * 24 * 60 * 60;
/// Legacy `MAX_FILE_BYTES`.
const MAX_FILE_BYTES: usize = 512 * 1024 * 1024;
/// Legacy `MAX_BODY_BYTES_FILE`, plus room for the multipart envelope.
const MAX_UPLOAD_BYTES: usize = 500 * 1024 * 1024 + 64 * 1024;
const DEFAULT_LIST_LIMIT: u64 = 20;
const MAX_LIST_LIMIT: u64 = 10_000;
/// The legacy synthesized owner of the deployment environment key.
const ENV_KEY_OWNER: &str = "env-key";
/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
pub(crate) const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// A refusal in the OpenAI error shape (`{error:{message,type}}`).
#[derive(Debug)]
pub(crate) struct FileRefusal(pub(crate) StatusCode, pub(crate) &'static str);

impl FileRefusal {
    pub(crate) fn response(&self) -> Response {
        let kind = match self.0 {
            StatusCode::UNAUTHORIZED => "authentication_error",
            StatusCode::FORBIDDEN => "permission_error",
            status if status.is_server_error() => "server_error",
            _ => "invalid_request_error",
        };
        (
            self.0,
            Json(json!({"error": {"message": self.1, "type": kind}})),
        )
            .into_response()
    }
}

fn unavailable() -> FileRefusal {
    FileRefusal(StatusCode::SERVICE_UNAVAILABLE, "File storage unavailable")
}

/// Who is calling: the owner the files belong to, its tenant, and whether it
/// reads every owner (legacy `hasManageScope`).
pub(crate) struct Caller {
    pub(crate) owner: String,
    pub(crate) tenant_id: String,
    pub(crate) instance: bool,
}

impl Caller {
    pub(crate) fn can_access(&self, owner: &str) -> bool {
        self.instance || self.owner == owner
    }
}

/// A stored file without its content (legacy `FileRecord`).
pub(crate) struct StoredFile {
    pub(crate) id: String,
    pub(crate) owner: String,
    pub(crate) bytes: i64,
    pub(crate) created_at: i64,
    pub(crate) filename: String,
    pub(crate) purpose: String,
    pub(crate) mime_type: Option<String>,
    pub(crate) expires_at: Option<i64>,
}

type FileRow = (
    String,
    String,
    i64,
    i64,
    String,
    String,
    Option<String>,
    Option<i64>,
);

const FILE_COLUMNS: &str = "id, owner, bytes, created_at, filename, purpose, mime_type, expires_at";

impl StoredFile {
    fn from_row(row: FileRow) -> Self {
        Self {
            id: row.0,
            owner: row.1,
            bytes: row.2,
            created_at: row.3,
            filename: row.4,
            purpose: row.5,
            mime_type: row.6,
            expires_at: row.7,
        }
    }

    /// Legacy `formatFileResponse`.
    pub(crate) fn view(&self) -> Value {
        json!({
            "id": self.id,
            "bytes": self.bytes,
            "created_at": self.created_at,
            "filename": self.filename,
            "object": "file",
            "purpose": self.purpose,
            "expires_at": self.expires_at,
        })
    }
}

fn now_secs() -> Result<i64, FileRefusal> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .ok_or_else(unavailable)
}

/// `Number.parseInt` of a decimal string: optional whitespace and sign, then
/// the leading digits; `None` for NaN.
pub(crate) fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim_start();
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let end = digits
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(digits.len());
    let value: i64 = digits[..end].parse().ok()?;
    Some(if negative { -value } else { value })
}

/// Legacy download name: characters outside `[\w.\-()\[\] ]` become `_`
/// (per UTF-16 unit, as the legacy regular expression reads them), then the
/// first 255 units.
fn sanitized_filename(name: &str) -> String {
    let units: Vec<u16> = name
        .encode_utf16()
        .map(|unit| {
            let allowed = u8::try_from(unit)
                .is_ok_and(|byte| byte.is_ascii_alphanumeric() || b"_.-()[] ".contains(&byte));
            if allowed {
                unit
            } else {
                u16::from(b'_')
            }
        })
        .take(255)
        .collect();
    String::from_utf16_lossy(&units)
}

impl ControlPlane {
    fn file_pool(&self) -> Result<&sqlx::AnyPool, FileRefusal> {
        self.0.database.sql_pool().ok_or(FileRefusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "Files require SQL storage",
        ))
    }

    /// The client key of a request, with the legacy endpoint allowlist of
    /// its category (`files` or `batches`).
    pub(crate) async fn file_caller(
        &self,
        state: &ProxyState,
        headers: &HeaderMap,
        category: &'static str,
        denied: &'static str,
    ) -> Result<Caller, FileRefusal> {
        let policies = self.client_policies().await.map_err(|_| unavailable())?;
        let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
        let policy = clients
            .authenticate(headers, ProviderProtocol::OpenAi)
            .ok_or(FileRefusal(StatusCode::UNAUTHORIZED, "Invalid API key"))?;
        if !policy.endpoint_category_allowed(category) {
            return Err(FileRefusal(StatusCode::FORBIDDEN, denied));
        }
        let (owner, tenant_id) = match policy.identity() {
            Some(identity) => (identity.id.to_string(), identity.tenant_id.to_string()),
            None => (ENV_KEY_OWNER.to_owned(), "red".to_owned()),
        };
        Ok(Caller {
            owner,
            tenant_id,
            instance: policy.has_scope(crate::self_service::MANAGE_SCOPE)
                || policy.has_scope(crate::self_service::ADMIN_SCOPE),
        })
    }

    /// Legacy `getFile`: a file that is not deleted.
    pub(crate) async fn stored_file(&self, id: &str) -> Result<Option<StoredFile>, FileRefusal> {
        let pool = self.file_pool()?;
        sqlx::query_as::<_, FileRow>(&format!(
            "SELECT {FILE_COLUMNS} FROM redrouter_files WHERE id = $1 AND deleted_at IS NULL"
        ))
        .bind(id)
        .fetch_optional(pool)
        .await
        .map(|row| row.map(StoredFile::from_row))
        .map_err(|_| unavailable())
    }

    /// Legacy `getFileContent`.
    pub(crate) async fn stored_file_content(
        &self,
        id: &str,
    ) -> Result<Option<Vec<u8>>, FileRefusal> {
        let pool = self.file_pool()?;
        sqlx::query_scalar::<_, Option<Vec<u8>>>(
            "SELECT content FROM redrouter_files WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map(|content| content.flatten().filter(|content| !content.is_empty()))
        .map_err(|_| unavailable())
    }

    /// Legacy `createFile`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_file(
        &self,
        caller: &Caller,
        filename: &str,
        purpose: &str,
        mime_type: &str,
        content: &[u8],
        expires_at: Option<i64>,
    ) -> Result<StoredFile, FileRefusal> {
        let pool = self.file_pool()?;
        let created_at = now_secs()?;
        let id = format!(
            "file-{}",
            &random_uuid_v4()
                .map_err(|_| unavailable())?
                .replace('-', "")[..24]
        );
        let expires_at = expires_at.or_else(|| {
            (purpose == "batch").then_some(created_at + DEFAULT_BATCH_EXPIRATION_SECONDS)
        });
        let bytes = i64::try_from(content.len()).map_err(|_| unavailable())?;
        sqlx::query("INSERT INTO redrouter_files (id, owner, tenant_id, bytes, created_at, filename, purpose, content, mime_type, expires_at, deleted_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NULL)")
            .bind(&id)
            .bind(&caller.owner)
            .bind(&caller.tenant_id)
            .bind(bytes)
            .bind(created_at)
            .bind(filename)
            .bind(purpose)
            .bind(content)
            .bind(mime_type)
            .bind(expires_at)
            .execute(pool)
            .await
            .map_err(|_| unavailable())?;
        Ok(StoredFile {
            id,
            owner: caller.owner.clone(),
            bytes,
            created_at,
            filename: filename.to_owned(),
            purpose: purpose.to_owned(),
            mime_type: Some(mime_type.to_owned()),
            expires_at,
        })
    }

    /// Legacy `deleteFile`: the row stays, its content goes.
    pub(crate) async fn delete_stored_file(&self, id: &str) -> Result<(), FileRefusal> {
        let pool = self.file_pool()?;
        sqlx::query("UPDATE redrouter_files SET deleted_at = $1, content = NULL WHERE id = $2")
            .bind(now_secs()?)
            .bind(id)
            .execute(pool)
            .await
            .map(|_| ())
            .map_err(|_| unavailable())
    }

    /// Legacy `listFiles` and `countFiles`: newest first by default, keyset
    /// paging after a file of the same owner (a foreign cursor is ignored).
    async fn list_stored_files(
        &self,
        caller: &Caller,
        query: &ListQuery,
    ) -> Result<(Vec<StoredFile>, i64), FileRefusal> {
        let pool = self.file_pool()?;
        let owner = (!caller.instance).then_some(caller.owner.as_str());
        let mut filters = String::from("deleted_at IS NULL");
        let mut binds: Vec<Value> = Vec::new();
        if let Some(owner) = owner {
            binds.push(json!(owner));
            filters.push_str(&format!(" AND owner = ${}", binds.len()));
        }
        if let Some(purpose) = &query.purpose {
            binds.push(json!(purpose));
            filters.push_str(&format!(" AND purpose = ${}", binds.len()));
        }
        let count_sql = format!("SELECT COUNT(*) FROM redrouter_files WHERE {filters}");
        let mut count = sqlx::query_scalar::<_, i64>(&count_sql);
        for bind in &binds {
            count = count.bind(bind.as_str().unwrap_or_default().to_owned());
        }
        let total = count.fetch_one(pool).await.map_err(|_| unavailable())?;
        let mut list_filters = filters.clone();
        let mut list_binds: Vec<Value> = binds.clone();
        if let Some(after) = &query.after {
            let cursor = self
                .stored_file(after)
                .await?
                .filter(|file| owner.is_none_or(|owner| file.owner == owner));
            if let Some(cursor) = cursor {
                let (time, id) = (list_binds.len() + 1, list_binds.len() + 2);
                let operator = if query.ascending { ">" } else { "<" };
                list_filters.push_str(&format!(
                    " AND (created_at {operator} ${time} OR (created_at = ${time} AND id {operator} ${id}))"
                ));
                list_binds.push(json!(cursor.created_at));
                list_binds.push(json!(cursor.id));
            }
        }
        let direction = if query.ascending { "ASC" } else { "DESC" };
        let list_sql = format!(
            "SELECT {FILE_COLUMNS} FROM redrouter_files WHERE {list_filters} ORDER BY created_at {direction}, id {direction} LIMIT {}",
            query.limit + 1
        );
        let mut list = sqlx::query_as::<_, FileRow>(&list_sql);
        for bind in &list_binds {
            list = match bind {
                Value::Number(number) => list.bind(number.as_i64().unwrap_or_default()),
                other => list.bind(other.as_str().unwrap_or_default().to_owned()),
            };
        }
        let rows = list.fetch_all(pool).await.map_err(|_| unavailable())?;
        Ok((rows.into_iter().map(StoredFile::from_row).collect(), total))
    }
}

/// Legacy `parseFilesListQuery`.
pub(crate) struct ListQuery {
    pub(crate) limit: u64,
    pub(crate) after: Option<String>,
    pub(crate) ascending: bool,
    pub(crate) purpose: Option<String>,
}

pub(crate) fn parse_list_query(raw: Option<&str>) -> Result<ListQuery, FileRefusal> {
    let mut first: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        first
            .entry(key.into_owned())
            .or_insert_with(|| value.into_owned());
    }
    let limit = match first.get("limit") {
        None => DEFAULT_LIST_LIMIT,
        Some(raw) => {
            if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(FileRefusal(
                    StatusCode::BAD_REQUEST,
                    "limit must be a positive integer",
                ));
            }
            match raw.parse::<u64>() {
                Ok(limit) if (1..=MAX_LIST_LIMIT).contains(&limit) => limit,
                _ => {
                    return Err(FileRefusal(
                        StatusCode::BAD_REQUEST,
                        "limit must be between 1 and 10000",
                    ))
                }
            }
        }
    };
    let non_empty = |key: &str| first.get(key).filter(|value| !value.is_empty()).cloned();
    Ok(ListQuery {
        limit,
        after: non_empty("after"),
        ascending: first.get("order").map(String::as_str) == Some("asc"),
        purpose: non_empty("purpose"),
    })
}

async fn caller(
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<(ControlPlane, Caller), FileRefusal> {
    let control = state.control_plane.clone().ok_or(FileRefusal(
        StatusCode::NOT_FOUND,
        "Management API is disabled",
    ))?;
    let caller = control
        .file_caller(
            state,
            headers,
            "files",
            "Endpoint category \"files\" is not allowed for this API key",
        )
        .await?;
    Ok((control, caller))
}

/// Legacy `POST /v1/files`: a multipart upload with `file` and `purpose`.
pub async fn upload_file(State(state): State<ProxyState>, request: Request) -> Response {
    let (control, caller) = match caller(&state, request.headers()).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    let missing = || FileRefusal(StatusCode::BAD_REQUEST, "Missing file or purpose").response();
    let Some(boundary) = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(crate::audio_transcription::boundary)
    else {
        return missing();
    };
    let Ok(body) = to_bytes(request.into_body(), MAX_UPLOAD_BYTES).await else {
        return FileRefusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            "File exceeds maximum allowed size of 512 MB",
        )
        .response();
    };
    let Ok(form) = crate::audio_transcription::parse_form(&body, &boundary) else {
        return missing();
    };
    let (Some(file), Some(purpose)) = (
        form.first_file("file"),
        form.first_text("purpose")
            .filter(|purpose| !purpose.is_empty()),
    ) else {
        return missing();
    };
    if file.bytes().len() > MAX_FILE_BYTES {
        return FileRefusal(
            StatusCode::BAD_REQUEST,
            "File exceeds maximum allowed size of 512 MB",
        )
        .response();
    }
    let expires_at = match (
        form.first_text("expires_after[anchor]"),
        form.first_text("expires_after[seconds]")
            .filter(|seconds| !seconds.is_empty())
            .and_then(parse_int),
    ) {
        (Some("created_at"), Some(seconds)) => match now_secs() {
            Ok(now) => Some(now.saturating_add(seconds)),
            Err(refusal) => return refusal.response(),
        },
        _ => None,
    };
    match control
        .create_file(
            &caller,
            file.file_name().unwrap_or_default(),
            purpose,
            file.content_type().unwrap_or_default(),
            file.bytes(),
            expires_at,
        )
        .await
    {
        Ok(stored) => Json(stored.view()).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `GET /v1/files`.
pub async fn list_files(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> Response {
    let (control, caller) = match caller(&state, &headers).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    let query = match parse_list_query(raw.as_deref()) {
        Ok(query) => query,
        Err(refusal) => return refusal.response(),
    };
    let (mut files, total) = match control.list_stored_files(&caller, &query).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    let has_more = files.len() as u64 > query.limit;
    files.truncate(query.limit as usize);
    Json(json!({
        "object": "list",
        "data": files.iter().map(StoredFile::view).collect::<Vec<_>>(),
        "first_id": files.first().map(|file| file.id.clone()),
        "last_id": files.last().map(|file| file.id.clone()),
        "has_more": has_more,
        "total_count": total,
    }))
    .into_response()
}

fn not_found() -> FileRefusal {
    FileRefusal(StatusCode::NOT_FOUND, "File not found")
}

async fn owned_file(
    state: &ProxyState,
    headers: &HeaderMap,
    id: &str,
) -> Result<(ControlPlane, StoredFile), FileRefusal> {
    let (control, caller) = caller(state, headers).await?;
    let file = control
        .stored_file(id)
        .await?
        .filter(|file| caller.can_access(&file.owner))
        .ok_or_else(not_found)?;
    Ok((control, file))
}

/// Legacy `GET /v1/files/{id}`.
pub async fn get_file(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    match owned_file(&state, &headers, &id).await {
        Ok((_, file)) => Json(file.view()).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `DELETE /v1/files/{id}`.
pub async fn delete_file(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, file) = match owned_file(&state, &headers, &id).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    match control.delete_stored_file(&file.id).await {
        Ok(()) => Json(json!({"id": file.id, "object": "file", "deleted": true})).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `GET /v1/files/{id}/content`: the bytes as an attachment.
pub async fn file_content(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, file) = match owned_file(&state, &headers, &id).await {
        Ok(found) => found,
        Err(refusal) => return refusal.response(),
    };
    let content = match control.stored_file_content(&file.id).await {
        Ok(Some(content)) => content,
        Ok(None) => return FileRefusal(StatusCode::NOT_FOUND, "File content not found").response(),
        Err(refusal) => return refusal.response(),
    };
    let disposition = format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{}",
        sanitized_filename(&file.filename),
        utf8_percent_encode(&file.filename, URI_COMPONENT)
    );
    let mut response = Bytes::from(content).into_response();
    let content_type = file
        .mime_type
        .filter(|mime| !mime.is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    for (name, value) in [
        (header::CONTENT_TYPE, content_type),
        (header::CONTENT_DISPOSITION, disposition),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_queries_and_names_follow_the_legacy_helpers() {
        let query =
            parse_list_query(Some("limit=5&order=asc&after=file-1&purpose=batch&limit=9")).unwrap();
        assert_eq!(
            (
                query.limit,
                query.ascending,
                query.after.as_deref(),
                query.purpose.as_deref()
            ),
            (5, true, Some("file-1"), Some("batch"))
        );
        let defaults = parse_list_query(None).unwrap();
        assert_eq!((defaults.limit, defaults.ascending), (20, false));
        for (raw, message) in [
            ("limit=-1", "limit must be a positive integer"),
            ("limit=1.5", "limit must be a positive integer"),
            ("limit=0", "limit must be between 1 and 10000"),
            ("limit=10001", "limit must be between 1 and 10000"),
        ] {
            assert_eq!(
                parse_list_query(Some(raw)).err().map(|refusal| refusal.1),
                Some(message)
            );
        }
        assert_eq!(parse_int(" 3600s"), Some(3600));
        assert_eq!(parse_int("-60"), Some(-60));
        assert_eq!(parse_int("abc"), None);
        assert_eq!(sanitized_filename("my file (1).jsonl"), "my file (1).jsonl");
        assert_eq!(sanitized_filename("a/b\"c😀.txt"), "a_b_c__.txt");
        assert_eq!(
            utf8_percent_encode("a b/é(1)", URI_COMPONENT).to_string(),
            "a%20b%2F%C3%A9(1)"
        );
    }
}
