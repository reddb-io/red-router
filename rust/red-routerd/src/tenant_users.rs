//! Tenant users (legacy `tenant_users`, the user functions of
//! `src/lib/db/tenants.ts` and `bumpTenantUserSessionVersion`, served by
//! `/api/tenants/{id}/users`).
//!
//! A tenant user is a person of one tenant, an `admin` or a `user`, who signs
//! in to the tenant portal. An invitation (legacy `createTenantInvite`) lets
//! the user set a password through `/api/auth/tenant/accept-invite`, and
//! `/api/auth/tenant/login` signs the user in with a sealed `rr_tenant`
//! session cookie that only the tenant portal reads. As in
//! the legacy router a tenant user is not a management identity: identity
//! bindings only take `oidc:` subjects, so no binding can name a tenant user,
//! and the portal is the only surface a tenant user reaches. The rows live in
//! SQL storage; e-mail addresses are unique across tenants, as in the legacy
//! table, and a tenant's users go with the tenant when it is deleted.
use super::routing_api::Refusal;
use super::*;
use axum::body::Bytes;
use serde_json::{json, Map, Value};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_tenant_users (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, email TEXT NOT NULL UNIQUE, display_name TEXT, role TEXT NOT NULL, password_hash TEXT, disabled BIGINT NOT NULL, session_version BIGINT NOT NULL, last_login_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)";
pub(crate) const CREATE_TENANT_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_tenant_users_tenant ON redrouter_tenant_users (tenant_id)";
pub(crate) const CREATE_INVITES: &str = "CREATE TABLE IF NOT EXISTS redrouter_tenant_invites (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, user_id TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE, expires_at TEXT NOT NULL, accepted_at TEXT, created_by TEXT NOT NULL, created_at TEXT NOT NULL)";
pub(crate) const CREATE_INVITES_USER_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_tenant_invites_user ON redrouter_tenant_invites (user_id)";

const COLUMNS: &str = "id, tenant_id, email, display_name, role, password_hash, disabled, session_version, last_login_at, created_at, updated_at";
const EMAIL_INVALID: &str = "A valid e-mail address is required.";
const NAME_INVALID: &str = "Name must be at most 80 characters.";
const ROLE_INVALID: &str = "Role must be 'admin' or 'user'.";

type Row = (
    String,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    i64,
    i64,
    Option<String>,
    String,
    String,
);

/// A stored tenant user (legacy `TenantUser` plus its session version).
#[derive(Clone, Debug)]
pub(crate) struct TenantUser {
    pub(crate) id: String,
    pub(crate) tenant_id: String,
    pub(crate) email: String,
    pub(crate) display_name: Option<String>,
    pub(crate) role: String,
    pub(crate) has_password: bool,
    pub(crate) disabled: bool,
    pub(crate) session_version: i64,
    pub(crate) last_login_at: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

impl TenantUser {
    fn from_row(row: Row) -> Self {
        Self {
            id: row.0,
            tenant_id: row.1,
            email: row.2,
            display_name: row.3,
            role: if row.4 == "admin" { "admin" } else { "user" }.to_owned(),
            has_password: row.5.is_some_and(|hash| !hash.is_empty()),
            disabled: row.6 == 1,
            session_version: row.7,
            last_login_at: row.8,
            created_at: row.9,
            updated_at: row.10,
        }
    }

    /// Legacy `toUser`.
    pub(crate) fn view(&self) -> Value {
        json!({
            "id": self.id,
            "tenantId": self.tenant_id,
            "email": self.email,
            "displayName": self.display_name,
            "role": self.role,
            "hasPassword": self.has_password,
            "disabled": self.disabled,
            "lastLoginAt": self.last_login_at,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }
}

/// JavaScript `\s`.
pub(crate) fn js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Legacy `normalizeTenantEmail`: trimmed and lower-cased, then
/// `^[^\s@]{1,64}@[^\s@]{1,190}\.[^\s@]{2,}$` (lengths in UTF-16 units).
pub(crate) fn normalize_email(value: &str) -> Result<String, &'static str> {
    let email = value.trim_matches(js_whitespace).to_lowercase();
    let (local, domain) = email.split_once('@').ok_or(EMAIL_INVALID)?;
    let domain_units: Vec<u16> = domain.encode_utf16().collect();
    let valid = !email.chars().any(js_whitespace)
        && !domain.contains('@')
        && (1..=64).contains(&utf16_len(local))
        && domain_units.iter().enumerate().any(|(index, unit)| {
            *unit == u16::from(b'.') && (1..=190).contains(&index) && domain_units.len() - index > 2
        });
    if valid {
        Ok(email)
    } else {
        Err(EMAIL_INVALID)
    }
}

/// Legacy `normalizeName` with an empty fallback: trimmed, at most 80
/// characters, empty as absent.
fn normalize_name(value: &str) -> Result<Option<String>, &'static str> {
    let name = value.trim_matches(js_whitespace);
    if utf16_len(name) > 80 {
        return Err(NAME_INVALID);
    }
    Ok((!name.is_empty()).then(|| name.to_owned()))
}

pub(crate) fn now_iso() -> Result<String, Refusal> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .ok_or(Refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "System clock is out of range",
        ))?;
    Ok(chrono::DateTime::from_timestamp_millis(millis)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn unavailable() -> Refusal {
    Refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        "Tenant user storage unavailable",
    )
}

fn user_not_found() -> Refusal {
    Refusal(StatusCode::NOT_FOUND, "User not found.")
}

fn text_field<'a>(
    body: &'a Map<String, Value>,
    key: &str,
    message: &'static str,
) -> Result<Option<&'a str>, Refusal> {
    match body.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(Refusal(StatusCode::BAD_REQUEST, message)),
    }
}

fn role_field(body: &Map<String, Value>) -> Result<Option<&'static str>, Refusal> {
    match body.get("role") {
        None => Ok(None),
        Some(Value::String(role)) if role == "admin" => Ok(Some("admin")),
        Some(Value::String(role)) if role == "user" => Ok(Some("user")),
        Some(_) => Err(Refusal(StatusCode::BAD_REQUEST, ROLE_INVALID)),
    }
}

/// The legacy `createTenantUserSchema` and `createTenantUser` checks.
struct NewUser {
    email: String,
    display_name: Option<String>,
    role: &'static str,
}

fn parse_new_user(body: &Value) -> Result<NewUser, Refusal> {
    let body = body
        .as_object()
        .ok_or(Refusal(StatusCode::BAD_REQUEST, "Invalid JSON body"))?;
    let email = text_field(body, "email", EMAIL_INVALID)?
        .filter(|email| (3..=254).contains(&utf16_len(email.trim_matches(js_whitespace))))
        .ok_or(Refusal(StatusCode::BAD_REQUEST, EMAIL_INVALID))?;
    Ok(NewUser {
        email: normalize_email(email)
            .map_err(|message| Refusal(StatusCode::BAD_REQUEST, message))?,
        display_name: match text_field(body, "displayName", NAME_INVALID)? {
            Some(name) => {
                normalize_name(name).map_err(|message| Refusal(StatusCode::BAD_REQUEST, message))?
            }
            None => None,
        },
        role: role_field(body)?.unwrap_or("user"),
    })
}

/// The legacy `updateTenantUserSchema`: at least one known field.
struct UserPatch {
    display_name: Option<Option<String>>,
    role: Option<&'static str>,
    disabled: Option<bool>,
}

fn parse_patch(body: &Value) -> Result<UserPatch, Refusal> {
    let body = body
        .as_object()
        .ok_or(Refusal(StatusCode::BAD_REQUEST, "Invalid JSON body"))?;
    let display_name = text_field(body, "displayName", NAME_INVALID)?
        .map(normalize_name)
        .transpose()
        .map_err(|message| Refusal(StatusCode::BAD_REQUEST, message))?;
    let disabled = match body.get("disabled") {
        None => None,
        Some(Value::Bool(disabled)) => Some(*disabled),
        Some(_) => {
            return Err(Refusal(
                StatusCode::BAD_REQUEST,
                "disabled must be a boolean",
            ))
        }
    };
    let patch = UserPatch {
        display_name,
        role: role_field(body)?,
        disabled,
    };
    if patch.display_name.is_none() && patch.role.is_none() && patch.disabled.is_none() {
        return Err(Refusal(StatusCode::BAD_REQUEST, "Nothing to update"));
    }
    Ok(patch)
}

impl ControlPlane {
    fn tenant_user_pool(&self) -> Result<&sqlx::AnyPool, Refusal> {
        self.0.database.sql_pool().ok_or(Refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "Tenant users require SQL storage",
        ))
    }

    pub(crate) async fn existing_tenant(&self, id: &str) -> Result<(), Refusal> {
        match self.0.database.tenants().await {
            Ok(tenants) if tenants.iter().any(|tenant| tenant.id == id) => Ok(()),
            Ok(_) => Err(Refusal(StatusCode::NOT_FOUND, "Tenant not found.")),
            Err(_) => Err(unavailable()),
        }
    }

    pub(crate) async fn tenant_user(&self, id: &str) -> Result<Option<TenantUser>, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(None);
        };
        sqlx::query_as::<_, Row>(&format!(
            "SELECT {COLUMNS} FROM redrouter_tenant_users WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(pool)
        .await
        .map(|row| row.map(TenantUser::from_row))
        .map_err(|_| unavailable())
    }

    /// Legacy `listTenantUsers`: admins first, then by e-mail.
    pub(crate) async fn tenant_users(&self, tenant_id: &str) -> Result<Vec<TenantUser>, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(Vec::new());
        };
        sqlx::query_as::<_, Row>(&format!(
            "SELECT {COLUMNS} FROM redrouter_tenant_users WHERE tenant_id = $1 ORDER BY role ASC, email ASC"
        ))
        .bind(tenant_id)
        .fetch_all(pool)
        .await
        .map(|rows| rows.into_iter().map(TenantUser::from_row).collect())
        .map_err(|_| unavailable())
    }

    /// The users and profile of a deleted tenant go with it (legacy `ON
    /// DELETE CASCADE`).
    pub(crate) async fn clear_tenant_users(&self, tenant_id: &str) -> Result<(), &'static str> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(());
        };
        for statement in [
            "DELETE FROM redrouter_tenant_invites WHERE tenant_id = $1",
            "DELETE FROM redrouter_tenant_profiles WHERE tenant_id = $1",
            "DELETE FROM redrouter_tenant_users WHERE tenant_id = $1",
        ] {
            sqlx::query(statement)
                .bind(tenant_id)
                .execute(pool)
                .await
                .map_err(|_| "tenant user storage unavailable")?;
        }
        Ok(())
    }

    async fn audit_tenant_user(
        &self,
        action: &str,
        actor: &str,
        tenant_id: &str,
        target: &str,
        before: Option<&Value>,
        after: Option<&Value>,
    ) {
        self.record_audit_event(
            AuditContext {
                action,
                actor,
                tenant_id,
                target,
                resource_type: "tenant_user",
            },
            before,
            after,
        )
        .await;
    }

    /// Legacy `createTenantUser`.
    async fn create_tenant_user(
        &self,
        tenant_id: &str,
        input: NewUser,
        actor: &str,
    ) -> Result<TenantUser, Refusal> {
        let pool = self.tenant_user_pool()?;
        let _mutation = self.0.mutation.lock().await;
        self.existing_tenant(tenant_id).await?;
        let taken = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM redrouter_tenant_users WHERE email = $1",
        )
        .bind(&input.email)
        .fetch_one(pool)
        .await
        .map_err(|_| unavailable())?;
        if taken > 0 {
            return Err(Refusal(
                StatusCode::CONFLICT,
                "A user with this e-mail already exists.",
            ));
        }
        let id = random_uuid_v4().map_err(|_| unavailable())?;
        let now = now_iso()?;
        sqlx::query(
            "INSERT INTO redrouter_tenant_users (id, tenant_id, email, display_name, role, password_hash, disabled, session_version, last_login_at, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, NULL, 0, 0, NULL, $6, $7)",
        )
        .bind(&id)
        .bind(tenant_id)
        .bind(&input.email)
        .bind(&input.display_name)
        .bind(input.role)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .map_err(|_| unavailable())?;
        let user = self.tenant_user(&id).await?.ok_or_else(unavailable)?;
        self.audit_tenant_user(
            "tenant.user.created",
            actor,
            tenant_id,
            &id,
            None,
            Some(&user.view()),
        )
        .await;
        Ok(user)
    }

    async fn tenant_user_in(&self, tenant_id: &str, user_id: &str) -> Result<TenantUser, Refusal> {
        self.tenant_user(user_id)
            .await?
            .filter(|user| user.tenant_id == tenant_id)
            .ok_or_else(user_not_found)
    }

    /// Legacy `updateTenantUser`: a role or status change ends the user's
    /// live sessions at once.
    async fn update_tenant_user(
        &self,
        tenant_id: &str,
        user_id: &str,
        patch: UserPatch,
        actor: &str,
    ) -> Result<TenantUser, Refusal> {
        let pool = self.tenant_user_pool()?;
        let _mutation = self.0.mutation.lock().await;
        let user = self.tenant_user_in(tenant_id, user_id).await?;
        // The owner guard (legacy `tenant_profiles.owner_user_id`).
        if (patch.role == Some("user") || patch.disabled == Some(true))
            && self.tenant_owner(tenant_id).await?.as_deref() == Some(user.id.as_str())
        {
            return Err(Refusal(
                StatusCode::FORBIDDEN,
                super::tenant_profiles::OWNER_DEMOTED,
            ));
        }
        let role = patch.role.unwrap_or(user.role.as_str()).to_owned();
        let disabled = patch.disabled.unwrap_or(user.disabled);
        let display_name = patch
            .display_name
            .unwrap_or_else(|| user.display_name.clone());
        let ends_sessions = role != user.role || disabled != user.disabled;
        sqlx::query(
            "UPDATE redrouter_tenant_users SET display_name = $1, role = $2, disabled = $3, session_version = session_version + $4, updated_at = $5 WHERE id = $6",
        )
        .bind(&display_name)
        .bind(&role)
        .bind(i64::from(disabled))
        .bind(i64::from(ends_sessions))
        .bind(now_iso()?)
        .bind(&user.id)
        .execute(pool)
        .await
        .map_err(|_| unavailable())?;
        let updated = self
            .tenant_user(&user.id)
            .await?
            .ok_or_else(user_not_found)?;
        self.audit_tenant_user(
            "tenant.user.updated",
            actor,
            tenant_id,
            &user.id,
            Some(&user.view()),
            Some(&updated.view()),
        )
        .await;
        Ok(updated)
    }

    /// Legacy `deleteTenantUser`.
    async fn delete_tenant_user(
        &self,
        tenant_id: &str,
        user_id: &str,
        actor: &str,
    ) -> Result<(), Refusal> {
        let pool = self.tenant_user_pool()?;
        let _mutation = self.0.mutation.lock().await;
        let user = self.tenant_user_in(tenant_id, user_id).await?;
        if self.tenant_owner(tenant_id).await?.as_deref() == Some(user.id.as_str()) {
            return Err(Refusal(
                StatusCode::FORBIDDEN,
                super::tenant_profiles::OWNER_REMOVED,
            ));
        }
        for statement in [
            "DELETE FROM redrouter_tenant_invites WHERE user_id = $1",
            "DELETE FROM redrouter_tenant_users WHERE id = $1",
        ] {
            sqlx::query(statement)
                .bind(&user.id)
                .execute(pool)
                .await
                .map_err(|_| unavailable())?;
        }
        self.audit_tenant_user(
            "tenant.user.deleted",
            actor,
            tenant_id,
            &user.id,
            Some(&user.view()),
            None,
        )
        .await;
        Ok(())
    }

    /// Legacy `bumpTenantUserSessionVersion`: sign the user out everywhere.
    async fn revoke_tenant_user_sessions(
        &self,
        tenant_id: &str,
        user_id: &str,
        actor: &str,
    ) -> Result<(), Refusal> {
        let pool = self.tenant_user_pool()?;
        let _mutation = self.0.mutation.lock().await;
        let user = self.tenant_user_in(tenant_id, user_id).await?;
        sqlx::query(
            "UPDATE redrouter_tenant_users SET session_version = session_version + 1, updated_at = $1 WHERE id = $2",
        )
        .bind(now_iso()?)
        .bind(&user.id)
        .execute(pool)
        .await
        .map_err(|_| unavailable())?;
        self.audit_tenant_user(
            "tenant.user.sessions_revoked",
            actor,
            tenant_id,
            &user.id,
            None,
            None,
        )
        .await;
        Ok(())
    }
}

async fn admin(control: &ControlPlane, headers: &HeaderMap) -> Option<String> {
    control.authorized_admin_actor(headers).await
}

fn signed_out() -> Response {
    api_error(StatusCode::UNAUTHORIZED, "Invalid admin key")
}

pub(crate) fn json_body(body: &Bytes) -> Result<Value, Refusal> {
    serde_json::from_slice(body).map_err(|_| Refusal(StatusCode::BAD_REQUEST, "Invalid JSON body"))
}

/// Legacy `GET /api/tenants/{id}/users`.
pub async fn list_tenant_users(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if admin(control, &headers).await.is_none() {
        return signed_out();
    }
    if let Err(refusal) = control.existing_tenant(&id).await {
        return refusal.response();
    }
    match control.tenant_users(&id).await {
        Ok(users) => Json(json!({
            "users": users.iter().map(TenantUser::view).collect::<Vec<_>>()
        }))
        .into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `POST /api/tenants/{id}/users`.
pub async fn post_tenant_user(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = admin(control, &headers).await else {
        return signed_out();
    };
    let input = match json_body(&body).and_then(|body| parse_new_user(&body)) {
        Ok(input) => input,
        Err(refusal) => return refusal.response(),
    };
    match control.create_tenant_user(&id, input, &actor).await {
        Ok(user) => (StatusCode::CREATED, Json(json!({"user": user.view()}))).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `PATCH /api/tenants/{id}/users/{userId}`.
pub async fn patch_tenant_user(
    State(state): State<ProxyState>,
    Path((id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = admin(control, &headers).await else {
        return signed_out();
    };
    let patch = match json_body(&body).and_then(|body| parse_patch(&body)) {
        Ok(patch) => patch,
        Err(refusal) => return refusal.response(),
    };
    match control
        .update_tenant_user(&id, &user_id, patch, &actor)
        .await
    {
        Ok(user) => Json(json!({"user": user.view()})).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `DELETE /api/tenants/{id}/users/{userId}`.
pub async fn delete_tenant_user(
    State(state): State<ProxyState>,
    Path((id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = admin(control, &headers).await else {
        return signed_out();
    };
    match control.delete_tenant_user(&id, &user_id, &actor).await {
        Ok(()) => Json(json!({"success": true})).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `DELETE /api/tenants/{id}/users/{userId}/sessions`.
pub async fn delete_tenant_user_sessions(
    State(state): State<ProxyState>,
    Path((id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = admin(control, &headers).await else {
        return signed_out();
    };
    match control
        .revoke_tenant_user_sessions(&id, &user_id, &actor)
        .await
    {
        Ok(()) => Json(json!({"success": true})).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Seven days, as the legacy `INVITE_TTL_MS`.
const INVITE_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const INVALID_INVITE: &str = "This invitation is invalid or has expired.";
/// Legacy `requireLogin === false`: with no login on the dashboard there is
/// no boundary a tenant sign-in could respect.
const SIGN_IN_UNAVAILABLE: &str = "Tenant sign-in is unavailable";
const TOO_MANY_ATTEMPTS: &str = "Too many failed attempts. Try again later.";

fn iso(unix_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn token_digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

impl ControlPlane {
    /// Legacy `createTenantInvite`: a fresh single-use token for the user;
    /// earlier pending invitations stop working, and only the hash is kept.
    async fn create_tenant_invite(
        &self,
        tenant_id: &str,
        user_id: &str,
        actor: &str,
    ) -> Result<(String, String), Refusal> {
        let pool = self.tenant_user_pool()?;
        let _mutation = self.0.mutation.lock().await;
        self.existing_tenant(tenant_id)
            .await
            .map_err(|_| user_not_found())?;
        let user = self.tenant_user_in(tenant_id, user_id).await?;
        let token = format!("rri_{}", random_token(32).map_err(|_| unavailable())?);
        let now = unix_time_ms().map_err(|_| unavailable())?;
        let expires_at = iso(now + INVITE_TTL_MS);
        let mut transaction = pool.begin().await.map_err(|_| unavailable())?;
        sqlx::query(
            "UPDATE redrouter_tenant_invites SET expires_at = $1 WHERE user_id = $2 AND accepted_at IS NULL",
        )
        .bind(iso(0))
        .bind(&user.id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
        sqlx::query(
            "INSERT INTO redrouter_tenant_invites (id, tenant_id, user_id, token_hash, expires_at, accepted_at, created_by, created_at) VALUES ($1, $2, $3, $4, $5, NULL, $6, $7)",
        )
        .bind(random_uuid_v4().map_err(|_| unavailable())?)
        .bind(tenant_id)
        .bind(&user.id)
        .bind(token_digest(&token))
        .bind(&expires_at)
        .bind(actor)
        .bind(iso(now))
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
        transaction.commit().await.map_err(|_| unavailable())?;
        self.audit_tenant_user(
            "tenant.invite.created",
            actor,
            tenant_id,
            &user.id,
            None,
            None,
        )
        .await;
        Ok((token, expires_at))
    }

    /// Legacy `consumeTenantInvite`: a token works once, before it expires.
    async fn consume_tenant_invite(&self, token: &str) -> Result<Option<String>, Refusal> {
        let length = token.encode_utf16().count();
        if !(20..=200).contains(&length) {
            return Ok(None);
        }
        let pool = self.tenant_user_pool()?;
        let digest = token_digest(token);
        let now = iso(unix_time_ms().map_err(|_| unavailable())?);
        let spent = sqlx::query(
            "UPDATE redrouter_tenant_invites SET accepted_at = $1 WHERE token_hash = $2 AND accepted_at IS NULL AND expires_at > $3",
        )
        .bind(&now)
        .bind(&digest)
        .bind(&now)
        .execute(pool)
        .await
        .map_err(|_| unavailable())?;
        if spent.rows_affected() != 1 {
            return Ok(None);
        }
        sqlx::query_scalar::<_, String>(
            "SELECT user_id FROM redrouter_tenant_invites WHERE token_hash = $1",
        )
        .bind(&digest)
        .fetch_optional(pool)
        .await
        .map_err(|_| unavailable())
    }

    /// Legacy `setTenantUserPassword`: the new password ends every session.
    async fn set_tenant_user_password(&self, user_id: &str, hash: &str) -> Result<(), Refusal> {
        let pool = self.tenant_user_pool()?;
        sqlx::query(
            "UPDATE redrouter_tenant_users SET password_hash = $1, session_version = session_version + 1, updated_at = $2 WHERE id = $3",
        )
        .bind(hash)
        .bind(now_iso()?)
        .bind(user_id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|_| unavailable())
    }

    /// The enabled tenant a usable tenant user belongs to.
    async fn usable_tenant(&self, user: &TenantUser) -> Result<Option<StoredTenant>, Refusal> {
        if user.disabled {
            return Ok(None);
        }
        self.0
            .database
            .tenants()
            .await
            .map(|tenants| {
                tenants
                    .into_iter()
                    .find(|tenant| tenant.enabled && tenant.id == user.tenant_id)
            })
            .map_err(|_| unavailable())
    }
}

/// Legacy `POST /api/tenants/{id}/users/{userId}/invite`.
pub async fn post_tenant_user_invite(
    State(state): State<ProxyState>,
    Path((id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = admin(control, &headers).await else {
        return signed_out();
    };
    match control.create_tenant_invite(&id, &user_id, &actor).await {
        Ok((token, expires_at)) => (
            StatusCode::CREATED,
            Json(json!({"token": token, "expiresAt": expires_at})),
        )
            .into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// The legacy tenant sign-in answers: `{error}` with a plain message.
fn auth_failure(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

fn locked_out(retry_after_seconds: Option<u64>) -> Response {
    let mut response = auth_failure(StatusCode::TOO_MANY_REQUESTS, TOO_MANY_ATTEMPTS);
    if let Ok(value) = HeaderValue::from_str(&retry_after_seconds.unwrap_or(60).to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

/// The lockout key of a sign-in: the socket peer (legacy
/// `getLoginLockoutKey`), never a forwarded address the caller chooses.
pub(crate) fn peer_key(request: &Request) -> String {
    request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| format!("tenant-ip:{}", info.0.ip()))
        .unwrap_or_else(|| "tenant-ip:unknown".to_owned())
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// A JSON object with `token` (20 to 200 units) and `password` (1 to 200).
fn invite_acceptance(body: &[u8]) -> Option<(String, String)> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let token = body.get("token")?.as_str()?;
    let password = body.get("password")?.as_str()?;
    let token_units = token.encode_utf16().count();
    let password_units = password.encode_utf16().count();
    ((20..=200).contains(&token_units) && (1..=200).contains(&password_units))
        .then(|| (token.to_owned(), password.to_owned()))
}

/// Legacy `POST /api/auth/tenant/accept-invite`: the invited user sets a
/// password with the single-use token. A weak password is refused before
/// the token is spent; a bad token counts toward the client's lockout. It
/// does not sign the user in.
pub async fn accept_tenant_invite(State(state): State<ProxyState>, request: Request) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let client = peer_key(&request);
    let Ok(body) = to_bytes(request.into_body(), 64 * 1024).await else {
        return auth_failure(StatusCode::BAD_REQUEST, "Invalid request");
    };
    let Some((token, password)) = invite_acceptance(&body) else {
        return auth_failure(StatusCode::BAD_REQUEST, "Invalid request");
    };
    if !control.0.global_settings.read().await.require_login() {
        return auth_failure(StatusCode::FORBIDDEN, SIGN_IN_UNAVAILABLE);
    }
    let guard = &control.0.login_guard;
    let decision = guard.check(&client, now_ms());
    if !decision.allowed {
        return locked_out(decision.retry_after_seconds);
    }
    if let Some(problem) = crate::tenant_password::problem(&password) {
        return auth_failure(StatusCode::BAD_REQUEST, problem);
    }
    let accepted = async {
        let Some(user_id) = control.consume_tenant_invite(&token).await? else {
            return Ok(None);
        };
        let Some(user) = control.tenant_user(&user_id).await? else {
            return Ok(None);
        };
        Ok::<_, Refusal>(
            control
                .usable_tenant(&user)
                .await?
                .map(|tenant| (user, tenant)),
        )
    }
    .await;
    let (user, tenant) = match accepted {
        Ok(Some(found)) => found,
        Ok(None) => {
            guard.record_failure(&client, now_ms());
            return auth_failure(StatusCode::BAD_REQUEST, INVALID_INVITE);
        }
        Err(refusal) => return auth_failure(refusal.0, refusal.1),
    };
    let hash =
        match tokio::task::spawn_blocking(move || crate::tenant_password::hash(&password)).await {
            Ok(Ok(hash)) => hash,
            _ => return auth_failure(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error"),
        };
    if let Err(refusal) = control.set_tenant_user_password(&user.id, &hash).await {
        return auth_failure(refusal.0, refusal.1);
    }
    control
        .audit_tenant_user(
            "tenant.invite.accepted",
            &format!("tenant:{}/{}", tenant.slug, user.email),
            &tenant.id,
            &user.id,
            None,
            None,
        )
        .await;
    Json(json!({"success": true})).into_response()
}

/// Legacy `TENANT_SESSION_COOKIE` and `TENANT_SESSION_MAX_AGE_SECONDS`.
pub(crate) const TENANT_SESSION_COOKIE: &str = "rr_tenant";
const TENANT_SESSION_SECONDS: u64 = 12 * 60 * 60;
/// The session is sealed under its own label, so it never opens as a
/// dashboard session and a dashboard session never opens as this.
const TENANT_SESSION_LABEL: &str = "tenant-user-session";
const INVALID_LOGIN: &str = "Invalid email or password";

/// What a tenant session carries: a reference, not authority. The user, its
/// tenant and its role are loaded on every request, and the version must
/// match the user's.
#[derive(Deserialize, Serialize)]
struct TenantSession {
    user_id: String,
    tenant_id: String,
    session_version: i64,
    expires_at: u64,
}

/// A signed-in tenant user with its enabled tenant.
pub(crate) struct SignedInTenantUser {
    pub(crate) user: TenantUser,
    pub(crate) tenant: StoredTenant,
}

/// A user and its stored password hash.
type Credential = (TenantUser, Option<String>);

/// A real hash to compare against when the e-mail is unknown, so the time
/// taken does not tell.
fn dummy_hash() -> &'static str {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DUMMY.get_or_init(|| {
        crate::tenant_password::hash("not-a-real-tenant-password").unwrap_or_default()
    })
}

/// Legacy `isSecureRequest`: `AUTH_COOKIE_SECURE`, a forwarded `https`, or
/// an `https` origin.
fn secure_request(headers: &HeaderMap) -> bool {
    std::env::var("AUTH_COOKIE_SECURE").is_ok_and(|value| value == "true")
        || headers
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("https"))
        || headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("https://"))
}

impl ControlPlane {
    async fn tenant_user_by_email(&self, email: &str) -> Result<Option<Credential>, Refusal> {
        let pool = self.tenant_user_pool()?;
        let Some(row) = sqlx::query_as::<_, Row>(&format!(
            "SELECT {COLUMNS} FROM redrouter_tenant_users WHERE email = $1"
        ))
        .bind(email.trim_matches(js_whitespace).to_lowercase())
        .fetch_optional(pool)
        .await
        .map_err(|_| unavailable())?
        else {
            return Ok(None);
        };
        let hash = row.5.clone().filter(|hash| !hash.is_empty());
        Ok(Some((TenantUser::from_row(row), hash)))
    }

    /// The same password under a stronger hash: the sessions stay valid.
    async fn upgrade_tenant_user_hash(&self, user_id: &str, hash: &str) -> Result<(), Refusal> {
        let pool = self.tenant_user_pool()?;
        sqlx::query("UPDATE redrouter_tenant_users SET password_hash = $1 WHERE id = $2")
            .bind(hash)
            .bind(user_id)
            .execute(pool)
            .await
            .map(|_| ())
            .map_err(|_| unavailable())
    }

    async fn touch_tenant_user_login(&self, user_id: &str) -> Result<(), Refusal> {
        let pool = self.tenant_user_pool()?;
        sqlx::query("UPDATE redrouter_tenant_users SET last_login_at = $1 WHERE id = $2")
            .bind(now_iso()?)
            .bind(user_id)
            .execute(pool)
            .await
            .map(|_| ())
            .map_err(|_| unavailable())
    }

    async fn seal_tenant_session(&self, user: &TenantUser) -> Result<String, &'static str> {
        let session = TenantSession {
            user_id: user.id.clone(),
            tenant_id: user.tenant_id.clone(),
            session_version: user.session_version,
            expires_at: unix_time_seconds()?
                .checked_add(TENANT_SESSION_SECONDS)
                .ok_or("system clock is out of range")?,
        };
        let session =
            serde_json::to_string(&session).map_err(|_| "cannot encode tenant session")?;
        encrypt_async(
            &session,
            TENANT_SESSION_LABEL,
            self.0.encryption_key.as_str(),
        )
        .await
    }

    /// Legacy `authenticateTenantToken`: fails closed on every doubt.
    pub(crate) async fn tenant_session(&self, headers: &HeaderMap) -> Option<SignedInTenantUser> {
        let sealed = unique_cookie(headers, TENANT_SESSION_COOKIE)?;
        if sealed.is_empty() || sealed.len() > 4096 {
            return None;
        }
        let session = decrypt_async(
            &sealed,
            TENANT_SESSION_LABEL,
            self.0.encryption_key.as_str(),
        )
        .await
        .ok()?;
        let session: TenantSession = serde_json::from_str(&session).ok()?;
        if session.expires_at < unix_time_seconds().ok()? {
            return None;
        }
        let user = self.tenant_user(&session.user_id).await.ok()??;
        if user.tenant_id != session.tenant_id || user.session_version != session.session_version {
            return None;
        }
        let tenant = self.usable_tenant(&user).await.ok()??;
        Some(SignedInTenantUser { user, tenant })
    }
}

fn session_cookie(value: &str, max_age: u64, secure: bool) -> Option<HeaderValue> {
    HeaderValue::from_str(&cookie(
        TENANT_SESSION_COOKIE,
        value,
        max_age,
        true,
        secure,
        "Lax",
    ))
    .ok()
}

/// `{email (3 to 254 units, trimmed), password (1 to 200)}`.
fn login_input(body: &[u8]) -> Option<(String, String)> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let email = body.get("email")?.as_str()?.trim_matches(js_whitespace);
    let password = body.get("password")?.as_str()?;
    ((3..=254).contains(&utf16_len(email)) && (1..=200).contains(&utf16_len(password)))
        .then(|| (email.to_owned(), password.to_owned()))
}

/// Legacy `POST /api/auth/tenant/login`: a tenant admin or user signs in
/// with e-mail and password. One answer for every failure, so it never tells
/// whether an address exists, has a password, or is disabled; failures count
/// toward the client's lockout.
pub async fn tenant_login(State(state): State<ProxyState>, request: Request) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let client = peer_key(&request);
    let secure = secure_request(request.headers());
    let Ok(body) = to_bytes(request.into_body(), 64 * 1024).await else {
        return auth_failure(StatusCode::BAD_REQUEST, "Invalid request");
    };
    let Some((email, password)) = login_input(&body) else {
        return auth_failure(StatusCode::BAD_REQUEST, "Invalid request");
    };
    if !control.0.global_settings.read().await.require_login() {
        return auth_failure(StatusCode::FORBIDDEN, SIGN_IN_UNAVAILABLE);
    }
    let guard = &control.0.login_guard;
    let decision = guard.check(&client, now_ms());
    if !decision.allowed {
        control
            .audit_tenant_user(
                "tenant.login.locked",
                "anonymous",
                "red",
                "tenant-auth",
                None,
                None,
            )
            .await;
        return locked_out(decision.retry_after_seconds);
    }
    let found = match control.tenant_user_by_email(&email).await {
        Ok(found) => found,
        Err(refusal) => return auth_failure(refusal.0, refusal.1),
    };
    let tenant = match &found {
        Some((user, _)) => match control.usable_tenant(user).await {
            Ok(tenant) => tenant,
            Err(refusal) => return auth_failure(refusal.0, refusal.1),
        },
        None => None,
    };
    let stored = found
        .as_ref()
        .and_then(|(_, hash)| hash.clone())
        .unwrap_or_else(|| dummy_hash().to_owned());
    let legacy_hash = crate::tenant_password::is_legacy(&stored);
    // A matching imported bcrypt hash is replaced with scrypt.
    let (password_ok, rehashed) = tokio::task::spawn_blocking(move || {
        let matched = crate::tenant_password::verify(&password, &stored);
        let rehashed = (matched && legacy_hash)
            .then(|| crate::tenant_password::hash(&password).ok())
            .flatten();
        (matched, rehashed)
    })
    .await
    .unwrap_or((false, None));
    let signed_in = match (found, tenant) {
        (Some((user, Some(_))), Some(tenant)) if password_ok => Some((user, tenant)),
        _ => None,
    };
    let Some((user, tenant)) = signed_in else {
        let failure = guard.record_failure(&client, now_ms());
        control
            .audit_tenant_user(
                "tenant.login.failed",
                "anonymous",
                "red",
                "tenant-auth",
                None,
                None,
            )
            .await;
        if !failure.allowed {
            return locked_out(failure.retry_after_seconds);
        }
        return auth_failure(StatusCode::UNAUTHORIZED, INVALID_LOGIN);
    };
    let Ok(sealed) = control.seal_tenant_session(&user).await else {
        return auth_failure(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
    };
    let Some(cookie) = session_cookie(&sealed, TENANT_SESSION_SECONDS, secure) else {
        return auth_failure(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
    };
    if let Err(refusal) = control.touch_tenant_user_login(&user.id).await {
        return auth_failure(refusal.0, refusal.1);
    }
    if let Some(hash) = rehashed {
        if let Err(refusal) = control.upgrade_tenant_user_hash(&user.id, &hash).await {
            return auth_failure(refusal.0, refusal.1);
        }
    }
    guard.clear(&client);
    control
        .audit_tenant_user(
            "tenant.login.success",
            &format!("tenant:{}/{}", tenant.slug, user.email),
            &tenant.id,
            "tenant-auth",
            None,
            None,
        )
        .await;
    let mut response = Json(json!({"success": true})).into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Legacy `POST /api/auth/tenant/logout`: drop the tenant session cookie.
pub async fn tenant_logout(headers: HeaderMap) -> Response {
    let mut response = Json(json!({"success": true})).into_response();
    if let Some(cookie) = session_cookie("", 0, secure_request(&headers)) {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_normalize_like_the_legacy_pattern() {
        let oracle: Vec<Value> =
            serde_json::from_str(include_str!("tenant_email_oracle.json")).unwrap();
        for case in oracle {
            let value = case["value"].as_str().unwrap();
            assert_eq!(
                normalize_email(value).ok(),
                case["result"].as_str().map(str::to_owned),
                "{value:?}"
            );
        }
    }

    #[test]
    fn user_bodies_follow_the_legacy_schemas() {
        let refused = |body: Value| parse_new_user(&body).err().map(|refusal| refusal.1);
        assert_eq!(refused(json!({"email":"ab"})), Some(EMAIL_INVALID));
        assert_eq!(refused(json!({"email":3})), Some(EMAIL_INVALID));
        assert_eq!(
            refused(json!({"email":"a@b.co","role":"owner"})),
            Some(ROLE_INVALID)
        );
        assert_eq!(
            refused(json!({"email":"a@b.co","displayName":"x".repeat(81)})),
            Some(NAME_INVALID)
        );
        let user =
            parse_new_user(&json!({"email":" Ana@B.co ","displayName":"  ","extra":1})).unwrap();
        assert_eq!(
            (user.email.as_str(), user.display_name, user.role),
            ("ana@b.co", None, "user")
        );
        assert_eq!(
            parse_patch(&json!({"other":true}))
                .err()
                .map(|refusal| refusal.1),
            Some("Nothing to update")
        );
        let patch = parse_patch(&json!({"displayName":"","disabled":true})).unwrap();
        assert_eq!(
            (patch.display_name, patch.disabled, patch.role),
            (Some(None), Some(true), None)
        );
    }
}
