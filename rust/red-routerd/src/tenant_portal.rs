//! The legacy tenant portal (`/api/tenant/*`, `src/server/authz/tenantRoutes.ts`)
//! for OIDC members of an organization.
//!
//! A legacy tenant user signs in with a password and a tenant session cookie.
//! The daemon has no tenant users: a member is an enabled identity binding of
//! a verified OIDC subject to an enabled tenant. The `user` binding role is
//! the legacy read-only member and grants no management route; `issuer` ranks
//! as a user here, `tenant-admin` and `admin` as a tenant admin. As in the
//! legacy router no management credential opens these routes: the bootstrap
//! key and management keys answer 401. A subject holds a single binding, so
//! a member belongs to one tenant, like a legacy tenant user.
use super::*;

struct PortalRoute {
    method: &'static str,
    path: &'static str,
    admin_only: bool,
    description: &'static str,
}

/// The portal routes the daemon serves, in legacy manifest order. The legacy
/// usage and routing rows are not ported yet.
const ROUTES: &[PortalRoute] = &[
    PortalRoute {
        method: "GET",
        path: "/api/tenant/me",
        admin_only: false,
        description: "Who am I, my tenant, and what I may call",
    },
    PortalRoute {
        method: "GET",
        path: "/api/tenant/users",
        admin_only: true,
        description: "Admins and users of my tenant",
    },
    PortalRoute {
        method: "GET",
        path: "/api/tenant/keys",
        admin_only: true,
        description: "API keys of my tenant (masked)",
    },
];

/// Legacy `TenantRouteRole`.
fn portal_role(binding_role: &str) -> &'static str {
    match binding_role {
        "admin" | "tenant-admin" => "admin",
        _ => "user",
    }
}

fn portal_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        Json(serde_json::json!({"error":{"code":code,"message":message}})),
    )
        .into_response()
}

struct Member {
    subject: String,
    binding_role: String,
    tenant: crate::storage::StoredTenant,
}

/// Why a request is refused before its handler runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Denial {
    SignedOut,
    Unavailable,
    RoleInsufficient,
}

impl Denial {
    fn response(self) -> Response {
        match self {
            Self::SignedOut => portal_error(
                StatusCode::UNAUTHORIZED,
                "TENANT_AUTH_REQUIRED",
                "Sign in to continue",
            ),
            Self::Unavailable => portal_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "TENANT_STORE_UNAVAILABLE",
                "Organization storage unavailable",
            ),
            Self::RoleInsufficient => portal_error(
                StatusCode::FORBIDDEN,
                "TENANT_ROLE_INSUFFICIENT",
                "Your role cannot use this endpoint",
            ),
        }
    }
}

impl ControlPlane {
    async fn tenant_member(&self, headers: &HeaderMap, admin_only: bool) -> Result<Member, Denial> {
        let actor = self
            .authorized_actor(headers)
            .await
            .ok_or(Denial::SignedOut)?;
        if actor.matches("bootstrap-admin") {
            return Err(Denial::SignedOut);
        }
        let bindings = self
            .0
            .database
            .identity_bindings()
            .await
            .map_err(|_| Denial::Unavailable)?;
        // A subject holds one binding; an actor's subjects are tried in
        // order (the stable issuer and subject pair before an e-mail alias),
        // as for the management routes.
        let binding = actor
            .subjects
            .iter()
            .find_map(|subject| {
                bindings
                    .iter()
                    .find(|binding| binding.enabled && &binding.subject == subject)
            })
            .ok_or(Denial::SignedOut)?;
        let tenant = self
            .0
            .database
            .tenants()
            .await
            .map_err(|_| Denial::Unavailable)?
            .into_iter()
            .find(|tenant| tenant.enabled && tenant.id == binding.tenant_id)
            .ok_or(Denial::SignedOut)?;
        if admin_only && portal_role(&binding.role) != "admin" {
            return Err(Denial::RoleInsufficient);
        }
        Ok(Member {
            subject: binding.subject.clone(),
            binding_role: binding.role.clone(),
            tenant,
        })
    }
}

fn disabled_portal() -> Response {
    api_error(StatusCode::NOT_FOUND, "Management API is disabled")
}

/// Legacy `GET /api/tenant/me`: who I am, my tenant, and what my role may
/// call. `email` stays null: a binding subject is not an e-mail address.
pub async fn tenant_me(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return disabled_portal();
    };
    let member = match control.tenant_member(&headers, false).await {
        Ok(member) => member,
        Err(denial) => return denial.response(),
    };
    let role = portal_role(&member.binding_role);
    let capabilities: Vec<serde_json::Value> = ROUTES
        .iter()
        .filter(|route| role == "admin" || !route.admin_only)
        .map(|route| {
            serde_json::json!({
                "method": route.method,
                "path": route.path,
                "description": route.description,
            })
        })
        .collect();
    Json(serde_json::json!({
        "user": {
            "id": member.subject,
            "email": null,
            "role": role,
            "bindingRole": member.binding_role,
        },
        "tenant": {
            "id": member.tenant.id,
            "slug": member.tenant.slug,
            "name": member.tenant.name,
        },
        "capabilities": capabilities,
    }))
    .into_response()
}

/// Legacy `GET /api/tenant/users`: the members of my tenant only, admins
/// first, disabled bindings included.
pub async fn tenant_users(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return disabled_portal();
    };
    let member = match control.tenant_member(&headers, true).await {
        Ok(member) => member,
        Err(denial) => return denial.response(),
    };
    let Ok(bindings) = control.0.database.identity_bindings().await else {
        return Denial::Unavailable.response();
    };
    let mut bindings: Vec<_> = bindings
        .into_iter()
        .filter(|binding| binding.tenant_id == member.tenant.id)
        .collect();
    bindings.sort_by(|left, right| {
        (portal_role(&left.role), &left.subject, &left.id).cmp(&(
            portal_role(&right.role),
            &right.subject,
            &right.id,
        ))
    });
    let users: Vec<serde_json::Value> = bindings
        .iter()
        .map(|binding| {
            serde_json::json!({
                "id": binding.id,
                "tenantId": binding.tenant_id,
                "subject": binding.subject,
                "role": portal_role(&binding.role),
                "bindingRole": binding.role,
                "disabled": !binding.enabled,
            })
        })
        .collect();
    Json(serde_json::json!({"users": users})).into_response()
}

/// Legacy `GET /api/tenant/keys`: the client keys of my tenant, never their
/// secret. Native keys keep no creation time or prefix, so `createdAt` and
/// `prefix` are null; `lastUsedAt` is the newest request log attempt of the
/// key, within the log's retention.
pub async fn tenant_keys(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return disabled_portal();
    };
    let member = match control.tenant_member(&headers, true).await {
        Ok(member) => member,
        Err(denial) => return denial.response(),
    };
    let Ok(mut keys) = control.client_views(Some(&member.tenant.id)).await else {
        return Denial::Unavailable.response();
    };
    keys.sort_by(|left, right| (&left.label, &left.id).cmp(&(&right.label, &right.id)));
    let mut last_used = std::collections::HashMap::new();
    if let Some(pool) = control.0.database.sql_pool() {
        let Ok(rows) = sqlx::query_as::<_, (String, i64)>(
            "SELECT key_id, MAX(created_at_unix_ms) FROM redrouter_request_log WHERE tenant_id = $1 GROUP BY key_id",
        )
        .bind(&member.tenant.id)
        .fetch_all(pool)
        .await
        else {
            return Denial::Unavailable.response();
        };
        last_used.extend(rows);
    }
    let iso = super::webhooks::iso_timestamp;
    let keys: Vec<serde_json::Value> = keys
        .iter()
        .map(|key| {
            let expires_at = key
                .expires_at_unix
                .and_then(|unix| i64::try_from(unix).ok())
                .map(|unix| iso(unix.saturating_mul(1000)));
            serde_json::json!({
                "id": key.id,
                "name": key.label,
                "prefix": null,
                "isActive": key.enabled,
                "createdAt": null,
                "expiresAt": expires_at,
                "lastUsedAt": last_used.get(&key.id).map(|unix_ms| iso(*unix_ms)),
            })
        })
        .collect();
    Json(serde_json::json!({"keys": keys})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_roles_map_to_the_two_legacy_portal_roles() {
        assert_eq!(portal_role("admin"), "admin");
        assert_eq!(portal_role("tenant-admin"), "admin");
        assert_eq!(portal_role("issuer"), "user");
        assert_eq!(portal_role("user"), "user");
    }

    #[test]
    fn the_route_manifest_lists_only_served_paths() {
        let paths: Vec<_> = ROUTES.iter().map(|route| route.path).collect();
        assert_eq!(
            paths,
            ["/api/tenant/me", "/api/tenant/users", "/api/tenant/keys"]
        );
    }
}
