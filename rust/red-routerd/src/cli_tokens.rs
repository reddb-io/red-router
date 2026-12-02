//! Scoped CLI access tokens (legacy `cli_access_tokens`,
//! `src/lib/db/accessTokens.ts`, `src/lib/accessTokens/scopes.ts`,
//! `src/server/authz/accessTokenAuth.ts`, `src/server/authz/accessScopes.ts`
//! and the `/api/cli/*` routes).
//!
//! A token is an `oma_live_` secret shown once; only its SHA-256 is stored,
//! with a display prefix. It holds one scope, `read`, `write` or `admin`,
//! each including the lower ones, and authorizes the management API as an
//! instance-wide credential, alongside the bootstrap key, manage-scope client
//! keys and identity bindings.
//!
//! The scope is checked per route by [`gate`], a middleware in front of every
//! management route: it verifies an `oma_` bearer (401 when unknown, revoked
//! or expired), derives the scope the method and path need (403 when the
//! token's is lower) and replaces the bearer with a grant header the
//! management checks accept. The grant carries a per-process secret, so a
//! client cannot forge it and a route the gate does not cover accepts no
//! token at all. Required scopes follow the legacy `inferRequiredScope`:
//! safe methods need `read`, mutations `write`, and the sensitive surfaces
//! `admin`, the legacy ones (token management, OAuth, authentication and
//! provider changes) plus the native admin-only routes (instance settings,
//! client keys, identity and tenants, and legacy cutover adoption).
use super::routing_api::Refusal;
use super::*;
use axum::{body::Bytes, http::Method, middleware::Next};
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_cli_access_tokens (id TEXT PRIMARY KEY, token_hash TEXT NOT NULL UNIQUE, token_prefix TEXT NOT NULL, name TEXT NOT NULL, scope TEXT NOT NULL, created_at TEXT NOT NULL, last_used_at TEXT, expires_at TEXT, revoked_at TEXT)";

const COLUMNS: &str =
    "id, token_prefix, name, scope, created_at, last_used_at, expires_at, revoked_at";
/// Legacy `TOKEN_SECRET_PREFIX`.
const SECRET_PREFIX: &str = "oma_live_";
/// Legacy `ACCESS_TOKEN_PREFIX`: what tells a CLI token from other bearers.
const CREDENTIAL_PREFIX: &str = "oma_";
/// Legacy `DISPLAY_PREFIX_LEN`.
const DISPLAY_PREFIX_LEN: usize = SECRET_PREFIX.len() + 6;
const GRANT_HEADER: &str = "x-redrouter-cli-access-token";
const NOT_FOUND: &str = "Token not found or already revoked";
const TOO_MANY_ATTEMPTS: &str = "Too many failed attempts. Try again later.";

/// Legacy `AccessScope`, ordered by rank.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Scope {
    Read,
    Write,
    Admin,
}

impl Scope {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    /// Legacy `normalizeScope`: a stored scope never widens.
    pub(crate) fn normalize(value: &str) -> Self {
        Self::parse(value).unwrap_or(Self::Read)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Admin => "admin",
        }
    }
}

/// Surfaces that need `admin` for every method (legacy `ADMIN_SCOPE_PREFIXES`
/// that exist natively).
const ADMIN_PREFIXES: &[&str] = &["/api/cli/tokens", "/api/oauth", "/api/auth"];

/// Surfaces that need `admin` to change; reading them needs `read` (legacy
/// `ADMIN_MUTATION_PREFIXES` with the native provider routes, then the
/// native admin-only routes).
const ADMIN_MUTATION_PREFIXES: &[&str] = &[
    "/api/providers",
    "/api/admin/providers",
    "/api/admin/runtime-settings",
    "/api/admin/global-settings",
    "/api/admin/prometheus",
    "/api/admin/oidc",
    "/api/admin/client-keys",
    "/api/provision",
    "/api/admin/identity-bindings",
    "/api/admin/tenants",
    "/api/tenants",
    "/api/access",
    "/api/admin/proxy-settings",
    "/api/relay",
];

fn matches_prefix(path: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|prefix| {
        path == *prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Legacy cutover staging and adoption (`/api/admin/legacy-*` and the
/// `adopt-legacy` / `adopt` actions).
fn adoption_path(path: &str) -> bool {
    path.starts_with("/api/admin/legacy-")
        || path
            .split('/')
            .any(|segment| matches!(segment, "adopt" | "adopt-legacy"))
}

/// A provider credential export reveals secrets, so even reading it needs
/// `admin`.
fn credential_export(path: &str) -> bool {
    path.starts_with("/api/providers/") && path.ends_with("/export")
}

/// Legacy `inferRequiredScope` over the native management routes.
pub(crate) fn required_scope(method: &Method, path: &str) -> Scope {
    let path = if path.is_empty() { "/" } else { path };
    if matches_prefix(path, ADMIN_PREFIXES) || credential_export(path) {
        return Scope::Admin;
    }
    let mutation = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if !mutation {
        return Scope::Read;
    }
    if matches_prefix(path, ADMIN_MUTATION_PREFIXES) || adoption_path(path) {
        Scope::Admin
    } else {
        Scope::Write
    }
}

/// Management routes a token may reach: the `/api` surface apart from the
/// inference aliases under `/api/v1` (its `management` routes included)
/// and the public token exchange.
fn governed(path: &str) -> bool {
    let inference = (path == "/api/v1" || path.starts_with("/api/v1/"))
        && !path.starts_with("/api/v1/management/");
    path.starts_with("/api/") && !inference && path != "/api/cli/connect"
}

fn token_digest(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// The per-process secret that makes a grant header unforgeable.
fn grant_secret() -> Option<&'static str> {
    static SECRET: OnceLock<Option<String>> = OnceLock::new();
    SECRET
        .get_or_init(|| {
            let mut bytes = [0_u8; 32];
            getrandom::fill(&mut bytes).ok()?;
            Some(hex::encode(bytes))
        })
        .as_deref()
}

/// The token a request was granted by [`gate`], if any.
pub(crate) fn granted_token(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(GRANT_HEADER).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let (secret, id) = value.to_str().ok()?.split_once(':')?;
    let expected = grant_secret()?;
    (secret.len() == expected.len()
        && bool::from(secret.as_bytes().ct_eq(expected.as_bytes()))
        && !id.is_empty())
    .then(|| id.to_owned())
}

/// Legacy `extractBearer`: header-only, case-insensitive scheme.
fn bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, rest) = value.split_at_checked(6)?;
    if !scheme.eq_ignore_ascii_case("bearer") || !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let token = rest.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

/// The legacy authz pipeline's rejection body.
fn gate_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"error": {"code": code, "message": message}})),
    )
        .into_response()
}

/// The access-token half of the legacy `managementPolicy`.
pub(crate) async fn gate(
    State(state): State<ProxyState>,
    mut request: Request,
    next: Next,
) -> Response {
    request.headers_mut().remove(GRANT_HEADER);
    if !governed(request.uri().path()) {
        return next.run(request).await;
    }
    let Some(secret) =
        bearer(request.headers()).filter(|bearer| bearer.starts_with(CREDENTIAL_PREFIX))
    else {
        return next.run(request).await;
    };
    let Some(control) = &state.control_plane else {
        return next.run(request).await;
    };
    let token = match control.verify_cli_token(&secret).await {
        Ok(Some(token)) => token,
        Ok(None) => {
            return gate_error(
                StatusCode::UNAUTHORIZED,
                "AUTH_001",
                "Invalid or expired access token",
            )
        }
        Err(_) => {
            return gate_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "AUTH_BACKEND_UNAVAILABLE",
                "Service temporarily unavailable",
            )
        }
    };
    let need = required_scope(request.method(), request.uri().path());
    if token.scope < need {
        return gate_error(
            StatusCode::FORBIDDEN,
            "AUTH_SCOPE",
            &format!(
                "Access token scope '{}' is insufficient; '{}' required.",
                token.scope.as_str(),
                need.as_str()
            ),
        );
    }
    let grant = grant_secret()
        .and_then(|secret| HeaderValue::from_str(&format!("{secret}:{}", token.id)).ok());
    let Some(mut grant) = grant else {
        return gate_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "AUTH_BACKEND_UNAVAILABLE",
            "Service temporarily unavailable",
        );
    };
    grant.set_sensitive(true);
    let headers = request.headers_mut();
    headers.remove(header::AUTHORIZATION);
    headers.insert(GRANT_HEADER, grant);
    next.run(request).await
}

type Row = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Legacy `AccessTokenRecord`.
#[derive(Clone, Debug)]
pub(crate) struct CliToken {
    pub(crate) id: String,
    pub(crate) token_prefix: String,
    pub(crate) name: String,
    pub(crate) scope: Scope,
    pub(crate) created_at: String,
    pub(crate) last_used_at: Option<String>,
    pub(crate) expires_at: Option<String>,
    pub(crate) revoked_at: Option<String>,
}

impl CliToken {
    fn from_row(row: Row) -> Self {
        Self {
            id: row.0,
            token_prefix: row.1,
            name: row.2,
            scope: Scope::normalize(&row.3),
            created_at: row.4,
            last_used_at: row.5,
            expires_at: row.6,
            revoked_at: row.7,
        }
    }

    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "scope": self.scope.as_str(),
            "tokenPrefix": self.token_prefix,
            "createdAt": self.created_at,
            "lastUsedAt": self.last_used_at,
            "expiresAt": self.expires_at,
            "revokedAt": self.revoked_at,
        })
    }
}

/// Legacy `isExpired`: an unreadable date never expires a token.
fn expired(expires_at: Option<&str>, now_ms: i64) -> bool {
    expires_at
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .is_some_and(|at| at.timestamp_millis() <= now_ms)
}

fn iso(unix_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn unavailable() -> Refusal {
    Refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        "Access token storage unavailable",
    )
}

impl ControlPlane {
    /// Legacy `verifyAccessToken`: the token behind a secret, when it is
    /// neither revoked nor expired; its last use is stamped best-effort.
    pub(crate) async fn verify_cli_token(&self, secret: &str) -> Result<Option<CliToken>, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(None);
        };
        if secret.len() > 1024 {
            return Ok(None);
        }
        let row = sqlx::query_as::<_, Row>(&format!(
            "SELECT {COLUMNS} FROM redrouter_cli_access_tokens WHERE token_hash = $1"
        ))
        .bind(token_digest(secret))
        .fetch_optional(pool)
        .await
        .map_err(|_| unavailable())?;
        let Some(token) = row.map(CliToken::from_row) else {
            return Ok(None);
        };
        let now = unix_time_ms().map_err(|_| unavailable())?;
        if token.revoked_at.is_some() || expired(token.expires_at.as_deref(), now) {
            return Ok(None);
        }
        let _ =
            sqlx::query("UPDATE redrouter_cli_access_tokens SET last_used_at = $1 WHERE id = $2")
                .bind(iso(now))
                .bind(&token.id)
                .execute(pool)
                .await;
        Ok(Some(token))
    }

    async fn cli_token(&self, id: &str) -> Result<Option<CliToken>, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(None);
        };
        sqlx::query_as::<_, Row>(&format!(
            "SELECT {COLUMNS} FROM redrouter_cli_access_tokens WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(pool)
        .await
        .map(|row| row.map(CliToken::from_row))
        .map_err(|_| unavailable())
    }

    /// Legacy `listAccessTokens`: newest first, never the secret or its hash.
    async fn cli_tokens(&self) -> Result<Vec<CliToken>, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(Vec::new());
        };
        sqlx::query_as::<_, Row>(&format!(
            "SELECT {COLUMNS} FROM redrouter_cli_access_tokens ORDER BY created_at DESC, id ASC"
        ))
        .fetch_all(pool)
        .await
        .map(|rows| rows.into_iter().map(CliToken::from_row).collect())
        .map_err(|_| unavailable())
    }

    /// Legacy `createAccessToken`: the record and the secret, which is
    /// available only here.
    async fn create_cli_token(
        &self,
        input: NewToken,
        actor: &str,
    ) -> Result<(CliToken, String), Refusal> {
        let pool = self.0.database.sql_pool().ok_or(Refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "Access tokens require SQL storage",
        ))?;
        let secret = format!(
            "{SECRET_PREFIX}{}",
            random_token(32).map_err(|_| unavailable())?
        );
        let now = unix_time_ms().map_err(|_| unavailable())?;
        let token = CliToken {
            id: format!("tok_{}", random_uuid_v4().map_err(|_| unavailable())?),
            token_prefix: secret[..DISPLAY_PREFIX_LEN].to_owned(),
            name: input.name,
            scope: input.scope,
            created_at: iso(now),
            last_used_at: None,
            expires_at: input
                .expires_in_days
                .map(|days| iso(now.saturating_add(days.saturating_mul(86_400_000)))),
            revoked_at: None,
        };
        sqlx::query("INSERT INTO redrouter_cli_access_tokens (id, token_hash, token_prefix, name, scope, created_at, last_used_at, expires_at, revoked_at) VALUES ($1, $2, $3, $4, $5, $6, NULL, $7, NULL)")
            .bind(&token.id)
            .bind(token_digest(&secret))
            .bind(&token.token_prefix)
            .bind(&token.name)
            .bind(token.scope.as_str())
            .bind(&token.created_at)
            .bind(&token.expires_at)
            .execute(pool)
            .await
            .map_err(|_| unavailable())?;
        let view = token.view();
        self.record_audit_event(
            AuditContext {
                action: "cli_token.create",
                actor,
                tenant_id: "red",
                target: &token.id,
                resource_type: "cli_access_token",
            },
            None,
            Some(&view),
        )
        .await;
        Ok((token, secret))
    }

    /// Legacy `revokeAccessToken`: by id or display prefix, once.
    async fn revoke_cli_token(&self, id_or_prefix: &str, actor: &str) -> Result<bool, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(false);
        };
        if id_or_prefix.is_empty() {
            return Ok(false);
        }
        let now = iso(unix_time_ms().map_err(|_| unavailable())?);
        let revoked = sqlx::query(
            "UPDATE redrouter_cli_access_tokens SET revoked_at = $1 WHERE (id = $2 OR token_prefix = $3) AND revoked_at IS NULL",
        )
        .bind(&now)
        .bind(id_or_prefix)
        .bind(id_or_prefix)
        .execute(pool)
        .await
        .map_err(|_| unavailable())?
        .rows_affected();
        if revoked > 0 {
            self.record_audit_event::<Value>(
                AuditContext {
                    action: "cli_token.revoke",
                    actor,
                    tenant_id: "red",
                    target: id_or_prefix,
                    resource_type: "cli_access_token",
                },
                None,
                None,
            )
            .await;
        }
        Ok(revoked > 0)
    }
}

struct NewToken {
    name: String,
    scope: Scope,
    expires_in_days: Option<i64>,
}

/// Why a request was turned away before reaching the store.
enum Failure {
    /// The legacy `validateBody` 400: the field and its issue.
    Field(&'static str, &'static str),
    /// A legacy `{ "error": message }` body.
    Flat(StatusCode, &'static str),
    /// The control plane's own error body.
    Api(StatusCode, &'static str),
}

impl Failure {
    fn response(&self) -> Response {
        match *self {
            Self::Field(field, message) => (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": {
                    "message": "Invalid request",
                    "details": [{"field": field, "message": message}],
                }})),
            )
                .into_response(),
            Self::Flat(status, message) => flat_error(status, message),
            Self::Api(status, message) => api_error(status, message),
        }
    }
}

fn flat_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

fn parse_object(body: &[u8]) -> Result<Map<String, Value>, Failure> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(_) => Err(Failure::Field("", "Expected object")),
        Err(_) => Err(Failure::Flat(StatusCode::BAD_REQUEST, "Invalid JSON body")),
    }
}

const SCOPE_INVALID: &str = "Scope must be 'read', 'write' or 'admin'";

/// The zod `name`, `scope` and `expiresInDays` fields both creation routes
/// share; `required_name` is false for `/api/cli/connect`.
fn parse_token_fields(
    object: &Map<String, Value>,
    required_name: bool,
    default_name: &str,
    default_scope: Scope,
) -> Result<NewToken, Failure> {
    let name = match object.get("name") {
        None if !required_name => default_name.to_owned(),
        Some(Value::String(name)) if (1..=100).contains(&name.encode_utf16().count()) => {
            name.clone()
        }
        _ => return Err(Failure::Field("name", "Name must be 1 to 100 characters")),
    };
    let name = name.trim().to_owned();
    let name = match (name.is_empty(), required_name) {
        (false, _) => name,
        (true, false) => default_name.to_owned(),
        (true, true) => {
            return Err(Failure::Flat(
                StatusCode::BAD_REQUEST,
                "Access token name is required",
            ))
        }
    };
    let scope = match object.get("scope") {
        None => default_scope,
        Some(Value::String(scope)) => {
            Scope::parse(scope).ok_or(Failure::Field("scope", SCOPE_INVALID))?
        }
        Some(_) => return Err(Failure::Field("scope", SCOPE_INVALID)),
    };
    let expires_in_days = match object.get("expiresInDays") {
        None => None,
        Some(value) => match value.as_f64() {
            Some(days) if days.fract() == 0.0 && (1.0..=3650.0).contains(&days) => {
                Some(days as i64)
            }
            _ => {
                return Err(Failure::Field(
                    "expiresInDays",
                    "expiresInDays must be a whole number of days from 1 to 3650",
                ))
            }
        },
    };
    Ok(NewToken {
        name,
        scope,
        expires_in_days,
    })
}

async fn admin_actor(
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<(ControlPlane, String), Failure> {
    let Some(control) = &state.control_plane else {
        return Err(Failure::Api(
            StatusCode::NOT_FOUND,
            "Management API is disabled",
        ));
    };
    match control.authorized_admin_actor(headers).await {
        Some(actor) => Ok((control.clone(), actor)),
        None => Err(Failure::Api(StatusCode::UNAUTHORIZED, "Invalid admin key")),
    }
}

/// Legacy `GET /api/cli/tokens`.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = match admin_actor(&state, &headers).await {
        Ok(found) => found,
        Err(failure) => return failure.response(),
    };
    match control.cli_tokens().await {
        Ok(tokens) => {
            Json(json!({"tokens": tokens.iter().map(CliToken::view).collect::<Vec<_>>()}))
                .into_response()
        }
        Err(refusal) => refusal.response(),
    }
}

fn created(token: &CliToken, secret: &str, with_prefix: bool) -> Response {
    let mut body = json!({
        "success": true,
        "token": secret,
        "id": token.id,
        "name": token.name,
        "scope": token.scope.as_str(),
    });
    if with_prefix {
        body["tokenPrefix"] = json!(token.token_prefix);
        body["createdAt"] = json!(token.created_at);
    }
    body["expiresAt"] = json!(token.expires_at);
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Legacy `POST /api/cli/tokens`: `read` unless a scope is given.
pub async fn create(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let (control, actor) = match admin_actor(&state, &headers).await {
        Ok(found) => found,
        Err(failure) => return failure.response(),
    };
    let input = match parse_object(&body)
        .and_then(|object| parse_token_fields(&object, true, "", Scope::Read))
    {
        Ok(input) => input,
        Err(failure) => return failure.response(),
    };
    match control.create_cli_token(input, &actor).await {
        Ok((token, secret)) => created(&token, &secret, true),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `DELETE /api/cli/tokens/{id}`: by id or display prefix.
pub async fn revoke(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, actor) = match admin_actor(&state, &headers).await {
        Ok(found) => found,
        Err(failure) => return failure.response(),
    };
    match control.revoke_cli_token(&id, &actor).await {
        Ok(true) => Json(json!({"success": true, "id": id})).into_response(),
        Ok(false) => flat_error(StatusCode::NOT_FOUND, NOT_FOUND),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `GET /api/cli/whoami`: any management credential; a CLI token
/// also reports its name, scope and dates.
pub async fn whoami(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.management_scope(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    if let Some(id) = granted_token(&headers) {
        match control.cli_token(&id).await {
            Ok(Some(token)) => {
                return Json(json!({
                    "authenticated": true,
                    "viaAccessToken": true,
                    "id": token.id,
                    "name": token.name,
                    "scope": token.scope.as_str(),
                    "createdAt": token.created_at,
                    "lastUsedAt": token.last_used_at,
                    "expiresAt": token.expires_at,
                }))
                .into_response()
            }
            Ok(None) => {}
            Err(refusal) => return refusal.response(),
        }
    }
    Json(json!({"authenticated": true, "viaAccessToken": false, "scope": null})).into_response()
}

fn locked_out(retry_after_seconds: Option<u64>) -> Response {
    let mut response = flat_error(StatusCode::TOO_MANY_REQUESTS, TOO_MANY_ATTEMPTS);
    if let Some(seconds) = retry_after_seconds {
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

impl ControlPlane {
    async fn audit_cli_connect(&self, action: &str, actor: &str, after: Option<&Value>) {
        self.record_audit_event(
            AuditContext {
                action,
                actor,
                tenant_id: "red",
                target: "cli-access-token",
                resource_type: "auth_session",
            },
            None,
            after,
        )
        .await;
    }
}

/// Legacy `POST /api/cli/connect`: exchange the instance credential for a
/// token, `admin` unless a scope is given, behind the sign-in brute-force
/// guard. The native instance credential is the bootstrap admin key (the
/// daemon keeps no management password).
pub async fn connect(State(state): State<ProxyState>, request: Request) -> Response {
    let Some(control) = state.control_plane.clone() else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let client = super::tenant_users::peer_key(&request);
    let Ok(body) = to_bytes(request.into_body(), 64 * 1024).await else {
        return flat_error(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let object = match parse_object(&body) {
        Ok(object) => object,
        Err(failure) => return failure.response(),
    };
    let password = match object.get("password") {
        Some(Value::String(password)) if !password.is_empty() => Zeroizing::new(password.clone()),
        _ => return Failure::Field("password", "Password is required").response(),
    };
    let input = match parse_token_fields(&object, false, "remote-cli", Scope::Admin) {
        Ok(input) => input,
        Err(failure) => return failure.response(),
    };
    let guard = &control.0.login_guard;
    let now = super::tenant_users::now_ms();
    let decision = guard.check(&client, now);
    if !decision.allowed {
        control
            .audit_cli_connect("cli.connect.locked", "anonymous", None)
            .await;
        return locked_out(decision.retry_after_seconds);
    }
    let digest: [u8; 32] = Sha256::digest(password.as_bytes()).into();
    if !bool::from(control.0.admin_hash.ct_eq(&digest)) {
        let failure = guard.record_failure(&client, now);
        control
            .audit_cli_connect("cli.connect.failed", "anonymous", None)
            .await;
        if !failure.allowed {
            return locked_out(failure.retry_after_seconds);
        }
        return flat_error(StatusCode::UNAUTHORIZED, "Invalid password");
    }
    guard.clear(&client);
    match control.create_cli_token(input, "bootstrap-admin").await {
        Ok((token, secret)) => {
            control
                .audit_cli_connect(
                    "cli.connect.success",
                    "bootstrap-admin",
                    Some(&json!({"tokenId": token.id, "scope": token.scope.as_str()})),
                )
                .await;
            created(&token, &secret, false)
        }
        Err(refusal) => refusal.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_scopes_follow_the_legacy_inference() {
        let cases = [
            (Method::GET, "/api/admin/providers", Scope::Read),
            (Method::HEAD, "/api/admin/usage", Scope::Read),
            (Method::POST, "/api/admin/webhooks", Scope::Write),
            (Method::PUT, "/api/admin/combos/main", Scope::Write),
            (Method::DELETE, "/api/cache", Scope::Write),
            (Method::GET, "/api/cli/tokens", Scope::Admin),
            (Method::DELETE, "/api/cli/tokens/tok_1", Scope::Admin),
            (Method::GET, "/api/auth/config", Scope::Admin),
            (Method::GET, "/api/oauth/codex/authorize", Scope::Admin),
            (Method::GET, "/api/authz-inventory", Scope::Read),
            (
                Method::POST,
                "/api/providers/codex-auth/import",
                Scope::Admin,
            ),
            (
                Method::GET,
                "/api/providers/acct/codex-auth/export",
                Scope::Admin,
            ),
            (Method::POST, "/api/admin/providers/acct/test", Scope::Admin),
            (Method::GET, "/api/admin/client-keys", Scope::Read),
            (Method::POST, "/api/admin/client-keys", Scope::Admin),
            (Method::PUT, "/api/admin/global-settings/x", Scope::Admin),
            (Method::PUT, "/api/admin/identity-bindings/a", Scope::Admin),
            (Method::POST, "/api/tenants/red/users", Scope::Admin),
            (Method::GET, "/api/admin/legacy-oidc", Scope::Read),
            (Method::POST, "/api/admin/legacy-oidc/adopt", Scope::Admin),
            (
                Method::POST,
                "/api/admin/legacy-combos/c/adopt",
                Scope::Admin,
            ),
            (
                Method::POST,
                "/api/admin/providers/p/discovery/adopt-legacy",
                Scope::Admin,
            ),
            (Method::POST, "/api/admin/provider-nodes", Scope::Write),
        ];
        for (method, path, expected) in cases {
            assert_eq!(required_scope(&method, path), expected, "{method} {path}");
        }
        assert!(Scope::Admin > Scope::Write && Scope::Write > Scope::Read);
        assert_eq!(Scope::normalize("root"), Scope::Read);
    }

    #[test]
    fn the_gate_governs_management_routes_only() {
        assert!(governed("/api/admin/providers"));
        assert!(governed("/api/cli/whoami"));
        assert!(!governed("/api/cli/connect"));
        assert!(!governed("/api/v1/models"));
        assert!(governed("/api/v1/management/proxies"));
        assert!(!governed("/v1/chat/completions"));
        assert!(governed("/api/v1x"));
    }

    #[test]
    fn bearers_are_read_like_the_legacy_extractor() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer   oma_live_abc  "),
        );
        assert_eq!(bearer(&headers).as_deref(), Some("oma_live_abc"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic x"));
        assert_eq!(bearer(&headers), None);
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer"));
        assert_eq!(bearer(&headers), None);
    }

    #[test]
    fn a_forged_grant_is_ignored() {
        let mut headers = HeaderMap::new();
        headers.insert(GRANT_HEADER, HeaderValue::from_static("00:tok_forged"));
        assert_eq!(granted_token(&headers), None);
        let real = format!("{}:tok_real", grant_secret().unwrap());
        headers.insert(GRANT_HEADER, HeaderValue::from_str(&real).unwrap());
        assert_eq!(granted_token(&headers).as_deref(), Some("tok_real"));
    }

    #[test]
    fn unreadable_expiry_dates_never_expire() {
        assert!(!expired(None, 0));
        assert!(!expired(Some("not a date"), i64::MAX));
        assert!(expired(Some("2026-01-01T00:00:00.000Z"), 1_767_225_600_000));
        assert!(!expired(
            Some("2026-01-01T00:00:00.000Z"),
            1_767_225_599_999
        ));
    }
}
