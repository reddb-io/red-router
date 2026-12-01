//! Tenant profiles and the owner guard (legacy `tenant_profiles`,
//! `src/lib/db/tenantProfiles.ts`, served by `/api/tenants/{id}/profile` and
//! `/api/access/users`).
//!
//! A profile holds a tenant's contacts, a description, free metadata and its
//! owner: an enabled admin of the same tenant. The owner designation never
//! grants instance-wide access; it only protects that user, who cannot be
//! demoted, disabled or removed until ownership is transferred. A tenant's
//! profile goes with the tenant when it is deleted (legacy `ON DELETE
//! CASCADE`).
use super::routing_api::Refusal;
use super::tenant_users::{js_whitespace, json_body, now_iso, utf16_len, TenantUser};
use super::*;
use axum::body::Bytes;
use serde_json::{json, Map, Value};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_tenant_profiles (tenant_id TEXT PRIMARY KEY, owner_user_id TEXT, owner_email TEXT NOT NULL, technical_email TEXT NOT NULL, billing_email TEXT NOT NULL, description TEXT NOT NULL, metadata TEXT NOT NULL, updated_at TEXT NOT NULL)";

const INVALID_PROFILE: &str = "Invalid tenant profile.";
const STORED_PROFILE_INVALID: &str = "Tenant profile is invalid.";
const OWNER_INVALID: &str = "The tenant owner must be an active admin of this tenant.";
pub(crate) const OWNER_DEMOTED: &str =
    "Transfer tenant ownership before disabling or demoting the owner.";
pub(crate) const OWNER_REMOVED: &str = "Transfer tenant ownership before removing the owner.";

/// A tenant profile (legacy `TenantProfile`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TenantProfile {
    pub(crate) owner_user_id: Option<String>,
    pub(crate) owner_email: String,
    pub(crate) technical_email: String,
    pub(crate) billing_email: String,
    pub(crate) description: String,
    pub(crate) metadata: Map<String, Value>,
}

impl TenantProfile {
    pub(crate) fn view(&self) -> Value {
        json!({
            "ownerUserId": self.owner_user_id,
            "ownerEmail": self.owner_email,
            "technicalEmail": self.technical_email,
            "billingEmail": self.billing_email,
            "description": self.description,
            "metadata": self.metadata,
        })
    }
}

/// zod's default e-mail pattern:
/// `^(?!\.)(?!.*\.\.)([A-Za-z0-9_'+\-\.]*)[A-Za-z0-9_+-]@([A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$`.
fn zod_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    let local_ok = !local.starts_with('.')
        && !value.contains("..")
        && local
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_'+-.".contains(&byte))
        && local
            .bytes()
            .last()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || b"_+-".contains(&byte));
    let mut labels: Vec<&str> = domain.split('.').collect();
    let top = labels.pop().unwrap_or_default();
    local_ok
        && !labels.is_empty()
        && top.len() >= 2
        && top.bytes().all(|byte| byte.is_ascii_alphabetic())
        && labels.iter().all(|label| {
            label
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_alphanumeric())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

/// `z.union([z.literal(""), z.string().trim().email().max(254)]).default("")`.
fn contact(body: &Map<String, Value>, key: &str) -> Option<String> {
    match body.get(key) {
        None => Some(String::new()),
        Some(Value::String(text)) if text.is_empty() => Some(String::new()),
        Some(Value::String(text)) => {
            let text = text.trim_matches(js_whitespace);
            (zod_email(text) && utf16_len(text) <= 254).then(|| text.to_owned())
        }
        Some(_) => None,
    }
}

/// The legacy `tenantProfileSchema`: unknown keys are dropped, absent ones
/// take their default, and metadata holds at most 20 fields.
pub(crate) fn parse_profile(body: &Value) -> Option<TenantProfile> {
    let body = body.as_object()?;
    let owner_user_id = match body.get("ownerUserId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if (1..=128).contains(&utf16_len(id)) => Some(id.clone()),
        Some(_) => return None,
    };
    let description = match body.get("description") {
        None => String::new(),
        Some(Value::String(text)) => text.trim_matches(js_whitespace).to_owned(),
        Some(_) => return None,
    };
    if utf16_len(&description) > 2000 {
        return None;
    }
    let mut metadata = Map::new();
    match body.get("metadata") {
        None => {}
        Some(Value::Object(fields)) => {
            for (name, value) in fields {
                let name = name.trim_matches(js_whitespace);
                let value = value.as_str()?;
                if !(1..=80).contains(&utf16_len(name)) || utf16_len(value) > 500 {
                    return None;
                }
                metadata.insert(name.to_owned(), Value::String(value.to_owned()));
            }
        }
        Some(_) => return None,
    }
    if metadata.len() > 20 {
        return None;
    }
    Some(TenantProfile {
        owner_user_id,
        owner_email: contact(body, "ownerEmail")?,
        technical_email: contact(body, "technicalEmail")?,
        billing_email: contact(body, "billingEmail")?,
        description,
        metadata,
    })
}

type ProfileRow = (Option<String>, String, String, String, String, String);

fn unavailable() -> Refusal {
    Refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        "Tenant profile storage unavailable",
    )
}

fn from_row(row: ProfileRow) -> Result<TenantProfile, Refusal> {
    let metadata: Value = serde_json::from_str(&row.5)
        .map_err(|_| Refusal(StatusCode::BAD_REQUEST, STORED_PROFILE_INVALID))?;
    parse_profile(&json!({
        "ownerUserId": row.0,
        "ownerEmail": row.1,
        "technicalEmail": row.2,
        "billingEmail": row.3,
        "description": row.4,
        "metadata": metadata,
    }))
    .ok_or(Refusal(StatusCode::BAD_REQUEST, STORED_PROFILE_INVALID))
}

/// Legacy `AccessUser`: a tenant user with its tenant and whether it owns it.
fn access_user(user: &TenantUser, tenant: &StoredTenant, owner: Option<&str>) -> Value {
    json!({
        "id": user.id,
        "tenantId": user.tenant_id,
        "email": user.email,
        "displayName": user.display_name,
        "role": user.role,
        "disabled": user.disabled,
        "lastLoginAt": user.last_login_at,
        "tenantName": tenant.name,
        "tenantSlug": tenant.slug,
        "isOwner": owner == Some(user.id.as_str()),
    })
}

impl ControlPlane {
    /// The owner of a tenant, if its profile names one.
    pub(crate) async fn tenant_owner(&self, tenant_id: &str) -> Result<Option<String>, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(None);
        };
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT owner_user_id FROM redrouter_tenant_profiles WHERE tenant_id = $1",
        )
        .bind(tenant_id)
        .fetch_optional(pool)
        .await
        .map(Option::flatten)
        .map_err(|_| unavailable())
    }

    /// Legacy `getTenantProfile`: the defaults when the tenant has none.
    async fn tenant_profile(&self, tenant_id: &str) -> Result<TenantProfile, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(TenantProfile::default());
        };
        let row = sqlx::query_as::<_, ProfileRow>(
            "SELECT owner_user_id, owner_email, technical_email, billing_email, description, metadata FROM redrouter_tenant_profiles WHERE tenant_id = $1",
        )
        .bind(tenant_id)
        .fetch_optional(pool)
        .await
        .map_err(|_| unavailable())?;
        row.map_or_else(|| Ok(TenantProfile::default()), from_row)
    }

    /// Legacy `saveTenantProfile`: the owner must be an enabled admin of the
    /// same tenant.
    async fn save_tenant_profile(
        &self,
        tenant_id: &str,
        profile: &TenantProfile,
        actor: &str,
    ) -> Result<(), Refusal> {
        let pool = self.0.database.sql_pool().ok_or(Refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "Tenant profiles require SQL storage",
        ))?;
        let _mutation = self.0.mutation.lock().await;
        self.existing_tenant(tenant_id).await?;
        if let Some(owner) = &profile.owner_user_id {
            let eligible = self.tenant_user(owner).await?.is_some_and(|user| {
                user.tenant_id == tenant_id && !user.disabled && user.role == "admin"
            });
            if !eligible {
                return Err(Refusal(StatusCode::BAD_REQUEST, OWNER_INVALID));
            }
        }
        let metadata = serde_json::to_string(&profile.metadata).map_err(|_| unavailable())?;
        sqlx::query("INSERT INTO redrouter_tenant_profiles (tenant_id, owner_user_id, owner_email, technical_email, billing_email, description, metadata, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (tenant_id) DO UPDATE SET owner_user_id = $2, owner_email = $3, technical_email = $4, billing_email = $5, description = $6, metadata = $7, updated_at = $8")
            .bind(tenant_id)
            .bind(&profile.owner_user_id)
            .bind(&profile.owner_email)
            .bind(&profile.technical_email)
            .bind(&profile.billing_email)
            .bind(&profile.description)
            .bind(&metadata)
            .bind(now_iso()?)
            .execute(pool)
            .await
            .map_err(|_| unavailable())?;
        self.record_audit_event(
            AuditContext {
                action: "tenant.profile.updated",
                actor,
                tenant_id,
                target: tenant_id,
                resource_type: "tenant",
            },
            None,
            Some(&json!({"ownerUserId": profile.owner_user_id})),
        )
        .await;
        Ok(())
    }

    /// Legacy `listAccessUsers`: every tenant user, or one tenant's, by
    /// tenant name then e-mail.
    async fn access_users(&self, tenant: Option<&str>) -> Result<Vec<Value>, Refusal> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(Vec::new());
        };
        let tenants = self.0.database.tenants().await.map_err(|_| unavailable())?;
        let owners: HashMap<String, String> = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT tenant_id, owner_user_id FROM redrouter_tenant_profiles",
        )
        .fetch_all(pool)
        .await
        .map_err(|_| unavailable())?
        .into_iter()
        .filter_map(|(tenant, owner)| owner.map(|owner| (tenant, owner)))
        .collect();
        let mut rows = Vec::new();
        for stored in tenants
            .iter()
            .filter(|stored| tenant.is_none_or(|id| id == stored.id))
        {
            let owner = owners.get(&stored.id).map(String::as_str);
            for user in self.tenant_users(&stored.id).await? {
                rows.push((
                    stored.name.clone(),
                    user.email.clone(),
                    access_user(&user, stored, owner),
                ));
            }
        }
        rows.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
        Ok(rows.into_iter().map(|(_, _, row)| row).collect())
    }
}

/// Legacy `GET /api/tenants/{id}/profile`.
pub async fn get_tenant_profile(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let profile = async {
        control.existing_tenant(&id).await?;
        control.tenant_profile(&id).await
    }
    .await;
    match profile {
        Ok(profile) => Json(json!({"profile": profile.view()})).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `PUT /api/tenants/{id}/profile`.
pub async fn put_tenant_profile(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let body = match json_body(&body) {
        Ok(body) => body,
        Err(refusal) => return refusal.response(),
    };
    let Some(profile) = parse_profile(&body) else {
        return Refusal(StatusCode::BAD_REQUEST, INVALID_PROFILE).response();
    };
    match control.save_tenant_profile(&id, &profile, &actor).await {
        Ok(()) => Json(json!({"profile": profile.view()})).into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// Legacy `GET /api/access/users?tenant=`.
pub async fn list_access_users(
    State(state): State<ProxyState>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let tenant = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "tenant")
        .map(|(_, value)| value.into_owned());
    if tenant
        .as_deref()
        .is_some_and(|tenant| !(1..=128).contains(&utf16_len(tenant)))
    {
        return Refusal(StatusCode::BAD_REQUEST, "Invalid tenant filter").response();
    }
    match control.access_users(tenant.as_deref()).await {
        Ok(users) => Json(json!({"users": users})).into_response(),
        Err(refusal) => refusal.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contacts_follow_the_zod_email_pattern() {
        for valid in [
            "a@b.co",
            "first.last+tag@sub.example.org",
            "o'neil_1-@x-y.io",
        ] {
            assert!(zod_email(valid), "{valid}");
        }
        for invalid in [
            ".a@b.co",
            "a..b@b.co",
            "a.@b.co",
            "a'@b.co",
            "a@b",
            "a@-b.co",
            "a@b.c",
            "a@b.c0",
            "a@@b.co",
            "a b@b.co",
            "a@b..co",
            "ä@b.co",
        ] {
            assert!(!zod_email(invalid), "{invalid}");
        }
    }

    #[test]
    fn profiles_follow_the_legacy_schema() {
        assert_eq!(parse_profile(&json!({})), Some(TenantProfile::default()));
        let profile = parse_profile(&json!({
            "ownerUserId": "u1",
            "ownerEmail": " owner@acme.example ",
            "technicalEmail": "",
            "description": "  Main  ",
            "metadata": {" region ": "eu"},
            "unknown": true,
        }))
        .unwrap();
        assert_eq!(profile.owner_email, "owner@acme.example");
        assert_eq!(profile.description, "Main");
        assert_eq!(profile.metadata.get("region"), Some(&json!("eu")));
        for invalid in [
            json!({"ownerUserId": ""}),
            json!({"ownerUserId": 3}),
            json!({"ownerEmail": "   "}),
            json!({"billingEmail": "nope"}),
            json!({"description": "x".repeat(2001)}),
            json!({"metadata": {" ": "x"}}),
            json!({"metadata": {"k": 1}}),
            json!({"metadata": {"k": "x".repeat(501)}}),
            json!({"metadata": (0..21).map(|n| (n.to_string(), json!("v"))).collect::<Map<_, _>>()}),
            json!([]),
        ] {
            assert_eq!(parse_profile(&invalid), None, "{invalid}");
        }
    }
}
