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
use crate::usage_store::{transaction, Dialect, Query, Session, UsageRow};
use axum::body::Bytes;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_files (id TEXT PRIMARY KEY, owner TEXT NOT NULL, tenant_id TEXT NOT NULL, bytes BIGINT NOT NULL, created_at BIGINT NOT NULL, filename TEXT NOT NULL, purpose TEXT NOT NULL, content BLOB, mime_type TEXT, expires_at BIGINT, deleted_at BIGINT)";
pub(crate) const CREATE_OWNER_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_files_owner ON redrouter_files (owner, created_at)";

pub(crate) const CREATE_POSTGRES: &str = "CREATE TABLE IF NOT EXISTS redrouter_files (id TEXT PRIMARY KEY, owner TEXT NOT NULL, tenant_id TEXT NOT NULL, bytes BIGINT NOT NULL, created_at BIGINT NOT NULL, filename TEXT NOT NULL, purpose TEXT NOT NULL, content BYTEA, mime_type TEXT, expires_at BIGINT, deleted_at BIGINT)";
pub(crate) const REDDB_SCHEMA: [&str; 4] = [
    "CREATE TABLE IF NOT EXISTS redrouter_files (id TEXT PRIMARY KEY, owner TEXT NOT NULL, tenant_id TEXT NOT NULL, bytes BIGINT NOT NULL, uploaded_at TIMESTAMP_MS NOT NULL, filename TEXT NOT NULL, purpose TEXT NOT NULL, mime_type TEXT, expires_at TIMESTAMP_MS, deleted_at TIMESTAMP_MS)",
    "CREATE INDEX IF NOT EXISTS redrouter_files_owner ON redrouter_files (owner, uploaded_at, id)",
    "CREATE TABLE IF NOT EXISTS redrouter_file_chunks (id TEXT PRIMARY KEY, file_id TEXT NOT NULL, chunk_bytes BLOB NOT NULL)",
    "CREATE INDEX IF NOT EXISTS redrouter_file_chunks_parent ON redrouter_file_chunks (file_id)",
];

// RedWire returns BLOB values as hex. Bound each request and reply even
// when an upload reaches the public multipart limit.
const REDDB_CHUNK_BYTES: usize = 1024 * 1024;

fn created_column(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Red {
        "uploaded_at"
    } else {
        "created_at"
    }
}

fn file_columns(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Red {
        r#"id, owner, bytes, uploaded_at AS "created_at", filename, purpose, mime_type, expires_at"#
    } else {
        "id, owner, bytes, created_at, filename, purpose, mime_type, expires_at"
    }
}

fn stored_time(dialect: Dialect, seconds: i64) -> i64 {
    if dialect == Dialect::Red {
        seconds.saturating_mul(1000)
    } else {
        seconds
    }
}

fn public_time(dialect: Dialect, value: i64) -> i64 {
    if dialect == Dialect::Red {
        value.div_euclid(1000)
    } else {
        value
    }
}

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

impl StoredFile {
    fn from_row(row: UsageRow, dialect: Dialect) -> Result<Self, &'static str> {
        Ok(Self {
            id: row.get("id")?,
            owner: row.get("owner")?,
            bytes: row.get("bytes")?,
            created_at: public_time(dialect, row.get("created_at")?),
            filename: row.get("filename")?,
            purpose: row.get("purpose")?,
            mime_type: row.get("mime_type")?,
            expires_at: row
                .get::<Option<i64>>("expires_at")?
                .map(|time| public_time(dialect, time)),
        })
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
    async fn file_session(&self) -> Result<Session, FileRefusal> {
        Session::read(&self.0.database)
            .await
            .map_err(|_| unavailable())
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
        let mut db = self.file_session().await?;
        let dialect = db.dialect();
        Query::new(format!(
            "SELECT {} FROM redrouter_files WHERE id=$1 AND deleted_at IS NULL",
            file_columns(dialect)
        ))
        .bind(id)
        .fetch_optional(&mut db)
        .await
        .and_then(|row| {
            row.map(|row| StoredFile::from_row(row, dialect))
                .transpose()
        })
        .map_err(|_| unavailable())
    }

    /// Legacy `getFileContent`.
    pub(crate) async fn stored_file_content(
        &self,
        id: &str,
    ) -> Result<Option<Vec<u8>>, FileRefusal> {
        if matches!(
            self.0.database.as_ref(),
            crate::storage::Database::Remote(_)
        ) {
            // Read the manifest and chunks in one database transaction.
            return transaction!(&self.0.database, async |db| {
                let Some(row) = Query::new(
                    "SELECT bytes FROM redrouter_files WHERE id=$1 AND deleted_at IS NULL",
                )
                .bind(id)
                .fetch_optional(db)
                .await?
                else {
                    return Ok(None);
                };
                let bytes =
                    usize::try_from(row.get::<i64>("bytes")?).map_err(|_| "invalid file length")?;
                if bytes == 0 {
                    return Ok(None);
                }
                let mut contents = Vec::new();
                contents
                    .try_reserve_exact(bytes)
                    .map_err(|_| "cannot allocate file content")?;
                for offset in 0..bytes.div_ceil(REDDB_CHUNK_BYTES) {
                    let chunk: Vec<u8> =
                        Query::new("SELECT chunk_bytes FROM redrouter_file_chunks WHERE id=$1")
                            .bind(format!("{id}:{offset}"))
                            .fetch_one(db)
                            .await?
                            .get("chunk_bytes")?;
                    if chunk.len() != REDDB_CHUNK_BYTES.min(bytes - contents.len()) {
                        return Err("invalid file chunk length");
                    }
                    contents.extend(chunk);
                }
                Ok(Some(contents))
            })
            .await
            .map_err(|_| unavailable());
        }
        let mut db = self.file_session().await?;
        Query::new("SELECT content FROM redrouter_files WHERE id=$1 AND deleted_at IS NULL")
            .bind(id)
            .fetch_optional(&mut db)
            .await
            .and_then(|row| {
                row.map(|row| row.get::<Option<Vec<u8>>>("content"))
                    .transpose()
            })
            .map(|content| content.flatten().filter(|bytes| !bytes.is_empty()))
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
        if matches!(
            self.0.database.as_ref(),
            crate::storage::Database::Remote(_)
        ) {
            transaction!(&self.0.database, async |db| {
                Query::new("INSERT INTO redrouter_files (id,owner,tenant_id,bytes,uploaded_at,filename,purpose,mime_type,expires_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                    .bind(&id).bind(&caller.owner).bind(&caller.tenant_id).bind(bytes)
                    .bind(stored_time(Dialect::Red, created_at)).bind(filename).bind(purpose).bind(mime_type)
                    .bind(expires_at.map(|time| stored_time(Dialect::Red, time))).execute(db).await?;
                for (index, chunk) in content.chunks(REDDB_CHUNK_BYTES).enumerate() {
                    Query::new("INSERT INTO redrouter_file_chunks (id,file_id,chunk_bytes) VALUES ($1,$2,$3)")
                        .bind(format!("{id}:{index}")).bind(&id).bind(chunk).execute(db).await?;
                }
                Ok(())
            }).await.map_err(|_| unavailable())?;
        } else {
            let mut db = self.file_session().await?;
            Query::new("INSERT INTO redrouter_files (id,owner,tenant_id,bytes,created_at,filename,purpose,content,mime_type,expires_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                .bind(&id).bind(&caller.owner).bind(&caller.tenant_id).bind(bytes)
                .bind(created_at).bind(filename).bind(purpose).bind(content).bind(mime_type).bind(expires_at)
                .execute(&mut db).await.map_err(|_| unavailable())?;
        }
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

    /// Retire a file and its bytes, optionally restricting the write to its owner.
    pub(crate) async fn retire_stored_file(
        &self,
        id: &str,
        owner: Option<&str>,
    ) -> Result<bool, FileRefusal> {
        let now = now_secs()?;
        let update = |dialect| {
            let sql = if dialect == Dialect::Red {
                "UPDATE redrouter_files SET deleted_at=$1 WHERE id=$2 AND deleted_at IS NULL"
            } else {
                "UPDATE redrouter_files SET deleted_at=$1,content=NULL WHERE id=$2 AND deleted_at IS NULL"
            };
            let mut query = Query::new(sql).bind(stored_time(dialect, now)).bind(id);
            if let Some(owner) = owner {
                query.push(" AND owner=").push_bind(owner);
            }
            query
        };
        if matches!(
            self.0.database.as_ref(),
            crate::storage::Database::Remote(_)
        ) {
            return transaction!(&self.0.database, async |db| {
                let updated = update(Dialect::Red).execute(db).await? > 0;
                if updated {
                    Query::new("DELETE FROM redrouter_file_chunks WHERE file_id=$1")
                        .bind(id)
                        .execute(db)
                        .await?;
                }
                Ok(updated)
            })
            .await
            .map_err(|_| unavailable());
        }
        let mut db = self.file_session().await?;
        update(db.dialect())
            .execute(&mut db)
            .await
            .map(|rows| rows > 0)
            .map_err(|_| unavailable())
    }

    pub(crate) async fn delete_stored_file(&self, id: &str) -> Result<(), FileRefusal> {
        self.retire_stored_file(id, None).await.map(|_| ())
    }

    pub(crate) async fn stale_file_candidates(&self) -> Result<Vec<StoredFile>, FileRefusal> {
        let mut db = self.file_session().await?;
        let dialect = db.dialect();
        Query::new(format!(
            "SELECT {} FROM redrouter_files WHERE deleted_at IS NULL ORDER BY {},id LIMIT 100",
            file_columns(dialect),
            created_column(dialect)
        ))
        .fetch_all(&mut db)
        .await
        .and_then(|rows| {
            rows.into_iter()
                .map(|row| StoredFile::from_row(row, dialect))
                .collect()
        })
        .map_err(|_| unavailable())
    }

    /// Legacy `listFiles` and `countFiles`: a foreign cursor is ignored.
    async fn list_stored_files(
        &self,
        caller: &Caller,
        query: &ListQuery,
    ) -> Result<(Vec<StoredFile>, i64), FileRefusal> {
        let owner = (!caller.instance).then_some(caller.owner.as_str());
        let cursor = if let Some(after) = &query.after {
            self.stored_file(after)
                .await?
                .filter(|file| owner.is_none_or(|owner| file.owner == owner))
        } else {
            None
        };
        let mut db = self.file_session().await?;
        let dialect = db.dialect();
        let filters = |mut sql: Query| {
            sql.push(" FROM redrouter_files WHERE deleted_at IS NULL");
            if let Some(owner) = owner {
                sql.push(" AND owner=").push_bind(owner);
            }
            if let Some(purpose) = &query.purpose {
                sql.push(" AND purpose=").push_bind(purpose);
            }
            sql
        };
        let result = async {
            let total = filters(Query::new("SELECT COUNT(*) AS total"))
                .fetch_one(&mut db)
                .await?
                .get("total")?;
            let mut list = filters(Query::new(format!("SELECT {}", file_columns(dialect))));
            let time = created_column(dialect);
            if let Some(cursor) = cursor {
                let operator = if query.ascending { ">" } else { "<" };
                let value = stored_time(dialect, cursor.created_at);
                list.push(&format!(" AND ({time} {operator} "))
                    .push_bind(value)
                    .push(&format!(" OR ({time} = "))
                    .push_bind(value)
                    .push(&format!(" AND id {operator} "))
                    .push_bind(cursor.id)
                    .push("))");
            }
            let direction = if query.ascending { "ASC" } else { "DESC" };
            list.push(&format!(
                " ORDER BY {time} {direction},id {direction} LIMIT {}",
                query.limit + 1
            ));
            let files = list
                .fetch_all(&mut db)
                .await?
                .into_iter()
                .map(|row| StoredFile::from_row(row, dialect))
                .collect::<Result<_, _>>()?;
            Ok((files, total))
        }
        .await;
        result.map_err(|_: &'static str| unavailable())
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
