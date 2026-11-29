//! The legacy tenant portal (`/api/tenant/*`, `src/server/authz/tenantRoutes.ts`)
//! for OIDC members of an organization.
//!
//! A legacy tenant user signs in with a password and a tenant session cookie.
//! The daemon has no tenant users: a member is an enabled identity binding of
//! a verified OIDC subject to an enabled tenant. The `user` binding role is
//! the legacy read-only member and grants no management route; `issuer` ranks
//! as a user here, `tenant-admin` and `admin` as a tenant admin. As in the
//! legacy router no management credential opens these routes: the bootstrap
//! key and management keys answer 401.
use super::*;

struct PortalRoute {
    method: &'static str,
    path: &'static str,
    admin_only: bool,
    description: &'static str,
}

/// The portal routes the daemon serves, in legacy manifest order. The legacy
/// usage, keys and routing rows are not ported yet.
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
];

/// Binding roles from the most to the least privileged; a subject bound to a
/// tenant more than once acts with the first.
fn binding_rank(role: &str) -> usize {
    match role {
        "admin" => 0,
        "tenant-admin" => 1,
        "issuer" => 2,
        _ => 3,
    }
}

/// Legacy `TenantRouteRole`.
fn portal_role(binding_role: &str) -> &'static str {
    if binding_rank(binding_role) <= 1 {
        "admin"
    } else {
        "user"
    }
}

fn portal_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        Json(serde_json::json!({"error":{"code":code,"message":message}})),
    )
        .into_response()
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortalQuery {
    /// The tenant id or slug, required when the subject belongs to several.
    pub tenant: Option<String>,
}

struct Member {
    subject: String,
    binding_role: String,
    tenant: crate::storage::StoredTenant,
}

impl ControlPlane {
    async fn tenant_member(
        &self,
        headers: &HeaderMap,
        wanted: Option<&str>,
        admin_only: bool,
    ) -> Result<Member, Response> {
        let signed_out = || {
            portal_error(
                StatusCode::UNAUTHORIZED,
                "TENANT_AUTH_REQUIRED",
                "Sign in to continue",
            )
        };
        let unavailable = || {
            portal_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "TENANT_STORE_UNAVAILABLE",
                "Organization storage unavailable",
            )
        };
        let actor = self
            .authorized_actor(headers)
            .await
            .ok_or_else(signed_out)?;
        if actor.matches("bootstrap-admin") {
            return Err(signed_out());
        }
        let bindings = self
            .0
            .database
            .identity_bindings()
            .await
            .map_err(|_| unavailable())?;
        let tenants = self.0.database.tenants().await.map_err(|_| unavailable())?;
        let mut members: Vec<Member> = Vec::new();
        for binding in bindings
            .iter()
            .filter(|binding| binding.enabled && actor.matches(&binding.subject))
        {
            let Some(tenant) = tenants
                .iter()
                .find(|tenant| tenant.enabled && tenant.id == binding.tenant_id)
            else {
                continue;
            };
            match members
                .iter_mut()
                .find(|member| member.tenant.id == tenant.id)
            {
                Some(member) => {
                    if binding_rank(&binding.role) < binding_rank(&member.binding_role) {
                        member.subject = binding.subject.clone();
                        member.binding_role = binding.role.clone();
                    }
                }
                None => members.push(Member {
                    subject: binding.subject.clone(),
                    binding_role: binding.role.clone(),
                    tenant: tenant.clone(),
                }),
            }
        }
        if members.is_empty() {
            return Err(signed_out());
        }
        let member = match wanted {
            Some(wanted) => members
                .into_iter()
                .find(|member| member.tenant.id == wanted || member.tenant.slug == wanted)
                .ok_or_else(|| {
                    portal_error(
                        StatusCode::FORBIDDEN,
                        "TENANT_NOT_A_MEMBER",
                        "You are not a member of this tenant",
                    )
                })?,
            None if members.len() == 1 => members.remove(0),
            None => {
                return Err(portal_error(
                    StatusCode::CONFLICT,
                    "TENANT_SELECTION_REQUIRED",
                    "Choose a tenant with ?tenant=<id or slug>",
                ))
            }
        };
        if admin_only && portal_role(&member.binding_role) != "admin" {
            return Err(portal_error(
                StatusCode::FORBIDDEN,
                "TENANT_ROLE_INSUFFICIENT",
                "Your role cannot use this endpoint",
            ));
        }
        Ok(member)
    }
}

fn disabled_portal() -> Response {
    api_error(StatusCode::NOT_FOUND, "Management API is disabled")
}

/// Legacy `GET /api/tenant/me`: who I am, my tenant, and what my role may
/// call. `email` stays null: a binding subject is not an e-mail address.
pub async fn tenant_me(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<PortalQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return disabled_portal();
    };
    let member = match control
        .tenant_member(&headers, query.tenant.as_deref(), false)
        .await
    {
        Ok(member) => member,
        Err(response) => return response,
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
pub async fn tenant_users(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<PortalQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return disabled_portal();
    };
    let member = match control
        .tenant_member(&headers, query.tenant.as_deref(), true)
        .await
    {
        Ok(member) => member,
        Err(response) => return response,
    };
    let Ok(bindings) = control.0.database.identity_bindings().await else {
        return portal_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "TENANT_STORE_UNAVAILABLE",
            "Organization storage unavailable",
        );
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
        assert_eq!(paths, ["/api/tenant/me", "/api/tenant/users"]);
    }
}
