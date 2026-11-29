//! The legacy tenant portal (`/api/tenant/*`, `src/server/authz/tenantRoutes.ts`)
//! for OIDC members of an organization.
//!
//! A legacy tenant user signs in with a password and a tenant session cookie.
//! A member is either such a tenant user (`tenant_users.rs`, signed in with
//! a password and the sealed `rr_tenant` cookie) or an enabled identity
//! binding of a verified OIDC subject to an enabled tenant; `users` lists
//! both kinds. The `user` binding role is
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
/// routing rows are not ported yet.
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
        path: "/api/tenant/usage",
        admin_only: true,
        description: "Monthly recorded usage and cost for my tenant and its keys",
    },
    PortalRoute {
        method: "GET",
        path: "/api/tenant/keys",
        admin_only: true,
        description: "API keys of my tenant (masked)",
    },
    PortalRoute {
        method: "GET",
        path: "/api/tenant/routing",
        admin_only: true,
        description: "Model visibility and provider order for my tenant, and what the owner locked",
    },
    PortalRoute {
        method: "PUT",
        path: "/api/tenant/routing",
        admin_only: true,
        description:
            "Set my tenant's model visibility and provider order, where the owner allows it",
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
    /// A tenant user's address; an OIDC member has none.
    email: Option<String>,
    /// Who the audit log names.
    actor: String,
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
        // A tenant user's session (legacy `rr_tenant`) comes first.
        if let Some(signed_in) = self.tenant_session(headers).await {
            if admin_only && signed_in.user.role != "admin" {
                return Err(Denial::RoleInsufficient);
            }
            return Ok(Member {
                actor: format!("tenant:{}/{}", signed_in.tenant.slug, signed_in.user.email),
                subject: signed_in.user.id,
                binding_role: signed_in.user.role,
                email: Some(signed_in.user.email),
                tenant: signed_in.tenant,
            });
        }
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
            email: None,
            actor: binding.subject.clone(),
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
            "email": member.email,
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
    let Ok(people) = control.tenant_users(&member.tenant.id).await else {
        return Denial::Unavailable.response();
    };
    // Tenant users (legacy `toUser`, admins first, then by e-mail), then the
    // OIDC members.
    let mut users: Vec<serde_json::Value> = people.iter().map(|user| user.view()).collect();
    users.extend(bindings.iter().map(|binding| {
        serde_json::json!({
            "id": binding.id,
            "tenantId": binding.tenant_id,
            "subject": binding.subject,
            "role": portal_role(&binding.role),
            "bindingRole": binding.role,
            "disabled": !binding.enabled,
        })
    }));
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

/// What the monthly usage counts, in place of the legacy
/// `MONTHLY_USAGE_COVERAGE` (which describes `usage_history`).
const USAGE_COVERAGE: &str = "Retained request log attempts and recorded usage ledger entries of this tenant's keys, including failed calls. A request counts once however many attempts it took, and is an error when no attempt was served. Tokens and cost come from the usage ledger. No recorded entries means unknown cost, not free usage. Recorded amounts are estimates from the configured pricing; they are not provider invoices. Imported legacy history is archived and not included.";

/// Legacy `isReportingMonth` and `monthlyUsageWindow`: a `YYYY-MM` month of
/// the years 2000 to 9998, and its UTC window in milliseconds.
fn month_window(month: &str) -> Option<(i64, i64)> {
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if month.len() != 7 || !month.is_ascii() || &month[4..5] != "-" {
        return None;
    }
    if !digits(&month[..4]) || !digits(&month[5..]) {
        return None;
    }
    let year: i32 = month[..4].parse().ok()?;
    let index: u32 = month[5..].parse().ok()?;
    if !(2000..=9998).contains(&year) || !(1..=12).contains(&index) {
        return None;
    }
    let start = |year: i32, month: u32| {
        chrono::NaiveDate::from_ymd_opt(year, month, 1)
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map(|time| time.and_utc().timestamp_millis())
    };
    let (next_year, next_index) = if index == 12 {
        (year + 1, 1)
    } else {
        (year, index + 1)
    };
    Some((start(year, index)?, start(next_year, next_index)?))
}

#[derive(Default, Deserialize)]
pub struct UsageQuery {
    pub month: Option<String>,
}

#[derive(Default)]
struct UsageRow {
    key_id: String,
    name: String,
    current: bool,
    requests: i64,
    errors: i64,
    input_tokens: i64,
    output_tokens: i64,
    ledger_entries: i64,
    cost_microusd: Option<i64>,
    last_used_unix_ms: Option<i64>,
}

fn usd(microusd: i64) -> serde_json::Value {
    super::webhooks::js_number_value(microusd as f64 / 1_000_000.0)
}

fn usage_error(status: u16, message: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(crate::public_error::build_error_body(
            status,
            message,
            None,
            &crate::public_error::Classification::default(),
        )),
    )
        .into_response()
}

/// Legacy `GET /api/tenant/usage` (`getTenantMonthlyUsage` over
/// `getMonthlyCostReport`): a tenant admin's monthly usage per key of its own
/// tenant; the tenant comes from the member, never from the query. Requests,
/// errors and the last use come from the request log, tokens and cost from
/// the usage ledger; the current keys of the tenant are listed even unused,
/// and a key since deleted or moved keeps its recorded rows.
pub async fn tenant_usage(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<UsageQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return disabled_portal();
    };
    let member = match control.tenant_member(&headers, true).await {
        Ok(member) => member,
        Err(denial) => return denial.response(),
    };
    let month = query.month.unwrap_or_else(|| {
        let now = time::OffsetDateTime::now_utc();
        format!("{:04}-{:02}", now.year(), u8::from(now.month()))
    });
    let Some((since, until)) = month_window(&month) else {
        return usage_error(400, "Use a month in YYYY-MM format.");
    };
    let failed = || usage_error(500, "Unable to load tenant usage.");
    let Some(pool) = control.0.database.sql_pool() else {
        return failed();
    };
    let Ok(keys) = control.client_views(None).await else {
        return failed();
    };
    let Ok(requests) = sqlx::query_as::<_, (String, i64, i64, i64)>(
        "SELECT key_id, COUNT(*), COALESCE(SUM(1 - served), 0), MAX(last_unix_ms) FROM (SELECT key_id, request_id, MAX(CASE WHEN status >= 200 AND status < 300 AND error = '' THEN 1 ELSE 0 END) AS served, MAX(created_at_unix_ms) AS last_unix_ms FROM redrouter_request_log WHERE tenant_id = $1 AND created_at_unix_ms >= $2 AND created_at_unix_ms < $3 GROUP BY key_id, request_id) per_request GROUP BY key_id",
    )
    .bind(&member.tenant.id)
    .bind(since)
    .bind(until)
    .fetch_all(pool)
    .await
    else {
        return failed();
    };
    let Ok(costs) = sqlx::query_as::<_, (String, String, i64, i64, i64, i64)>(
        "SELECT key_id, MAX(key_name), COUNT(*), COALESCE(SUM(tokens_input), 0), COALESCE(SUM(tokens_output), 0), COALESCE(SUM(amount_microusd), 0) FROM redrouter_usage_ledger WHERE tenant_id = $1 AND created_at_unix_ms >= $2 AND created_at_unix_ms < $3 GROUP BY key_id",
    )
    .bind(&member.tenant.id)
    .bind(since)
    .bind(until)
    .fetch_all(pool)
    .await
    else {
        return failed();
    };
    let mut rows: Vec<UsageRow> = keys
        .iter()
        .filter(|key| key.tenant_id == member.tenant.id)
        .map(|key| UsageRow {
            key_id: key.id.clone(),
            name: key.label.clone(),
            current: true,
            ..UsageRow::default()
        })
        .collect();
    fn row_for<'a>(
        rows: &'a mut Vec<UsageRow>,
        keys: &[ClientKeyView],
        key_id: &str,
    ) -> &'a mut UsageRow {
        if let Some(index) = rows.iter().position(|row| row.key_id == key_id) {
            return &mut rows[index];
        }
        let name = match keys.iter().find(|key| key.id == key_id) {
            Some(key) => key.label.clone(),
            None if key_id.is_empty() => "Requests without a key".to_owned(),
            None => "Deleted key".to_owned(),
        };
        rows.push(UsageRow {
            key_id: key_id.to_owned(),
            name,
            ..UsageRow::default()
        });
        rows.last_mut().expect("a row was just pushed")
    }
    for (key_id, requests, errors, last_used) in requests {
        let row = row_for(&mut rows, &keys, &key_id);
        row.requests = requests;
        row.errors = errors;
        row.last_used_unix_ms = Some(last_used);
    }
    for (key_id, key_name, entries, input, output, amount) in costs {
        let row = row_for(&mut rows, &keys, &key_id);
        if !row.current && !key_name.is_empty() {
            row.name = key_name;
        }
        row.input_tokens = input;
        row.output_tokens = output;
        row.ledger_entries = entries;
        row.cost_microusd = Some(amount);
    }
    rows.sort_by(|left, right| {
        right
            .requests
            .cmp(&left.requests)
            .then_with(|| left.name.cmp(&right.name))
    });
    let mut total = UsageRow::default();
    for row in &rows {
        total.requests += row.requests;
        total.errors += row.errors;
        total.input_tokens += row.input_tokens;
        total.output_tokens += row.output_tokens;
        total.ledger_entries += row.ledger_entries;
        if let Some(cost) = row.cost_microusd {
            total.cost_microusd = Some(total.cost_microusd.unwrap_or(0) + cost);
        }
    }
    let iso = super::webhooks::iso_timestamp;
    let key_id = |row: &UsageRow| (!row.key_id.is_empty()).then(|| row.key_id.clone());
    let legacy = |row: &UsageRow| {
        serde_json::json!({
            "requests": row.requests,
            "errors": row.errors,
            "inputTokens": row.input_tokens,
            "outputTokens": row.output_tokens,
            "recordedCostUsd": usd(row.cost_microusd.unwrap_or(0)),
            "pricedRequests": row.ledger_entries,
        })
    };
    let totals = |row: &UsageRow| {
        serde_json::json!({
            "requests": row.requests,
            "errors": row.errors,
            "inputTokens": row.input_tokens,
            "outputTokens": row.output_tokens,
            "ledgerEntries": row.ledger_entries,
            "recordedCostUsd": row.cost_microusd.map(usd),
        })
    };
    let summary_keys: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| {
            let mut value = legacy(row);
            value["apiKeyId"] = key_id(row).into();
            value["name"] = row.name.clone().into();
            value["current"] = row.current.into();
            value
        })
        .collect();
    let report_keys: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| {
            let mut value = totals(row);
            value["tenantId"] = member.tenant.id.clone().into();
            value["tenantName"] = member.tenant.name.clone().into();
            value["apiKeyId"] = key_id(row).into();
            value["name"] = row.name.clone().into();
            value["current"] = row.current.into();
            value["lastUsed"] = row.last_used_unix_ms.map(iso).into();
            value
        })
        .collect();
    let (since, until) = (iso(since), iso(until));
    Json(serde_json::json!({"usage": {
        "month": month,
        "timezone": "UTC",
        "since": since,
        "until": until,
        "total": legacy(&total),
        "keys": summary_keys,
        "coverage": USAGE_COVERAGE,
        "reconciliation": {
            "month": month,
            "timezone": "UTC",
            "since": since,
            "until": until,
            "keys": report_keys,
            "total": totals(&total),
            "sources": {"requests": "redrouter_request_log", "cost": "redrouter_usage_ledger"},
            "coverage": USAGE_COVERAGE,
        },
    }}))
    .into_response()
}

/// Legacy `GET /api/tenant/routing`: my tenant's policy, and which parts
/// the owner has locked.
pub async fn get_tenant_routing(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return disabled_portal();
    };
    let member = match control.tenant_member(&headers, true).await {
        Ok(member) => member,
        Err(denial) => return denial.response(),
    };
    match control.tenant_routing_view(&member.tenant.id).await {
        Ok(view) => Json(view).into_response(),
        Err(_) => Denial::Unavailable.response(),
    }
}

/// Legacy `PUT /api/tenant/routing`: the tenant's admin sets the mode and
/// provider order, where the owner delegated and did not pin them. Only
/// providers the tenant has accounts for may be ordered.
pub async fn put_tenant_routing(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    use super::routing_api::{parse_flag, parse_priority, Field};
    let Some(control) = &state.control_plane else {
        return disabled_portal();
    };
    let member = match control.tenant_member(&headers, true).await {
        Ok(member) => member,
        Err(denial) => return denial.response(),
    };
    let invalid = |message: &str| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": {"message": message}})),
        )
            .into_response()
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return invalid("Invalid JSON body");
    };
    let Some(object) = body.as_object() else {
        return invalid("Invalid request body");
    };
    let transparent = match parse_flag(
        object.get("transparent"),
        "transparent must be a boolean or null",
    ) {
        Ok(field) => field,
        Err(message) => return invalid(message),
    };
    let priority = match parse_priority(object.get("priority")) {
        Ok(field) => field,
        Err(message) => return invalid(message),
    };
    if matches!(transparent, Field::Absent) && matches!(priority, Field::Absent) {
        return invalid("Nothing to update");
    }
    let tenant = member.tenant.id.clone();
    let _mutation = control.0.mutation.lock().await;
    let Ok(before) = control.tenant_routing_view(&tenant).await else {
        return Denial::Unavailable.response();
    };
    let locked = |name: &str| before["locked"][name].as_bool().unwrap_or(true);
    if (!matches!(transparent, Field::Absent) && locked("transparent"))
        || (!matches!(priority, Field::Absent) && locked("priority"))
    {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": {
                "code": "routing_locked",
                "message": "The owner controls this setting for your tenant.",
            }})),
        )
            .into_response();
    }
    if let Field::Set(ids) = &priority {
        let usable: std::collections::HashSet<String> = before["providers"]
            .as_array()
            .map(|providers| {
                providers
                    .iter()
                    .filter_map(|provider| provider["id"].as_str())
                    .map(str::to_lowercase)
                    .collect()
            })
            .unwrap_or_default();
        let unknown: Vec<&String> = ids
            .iter()
            .filter(|id| !usable.contains(&id.to_lowercase()))
            .collect();
        if !unknown.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": {
                    "code": "unknown_providers",
                    "message": "Some providers are not available to your tenant.",
                    "providers": unknown,
                }})),
            )
                .into_response();
        }
    }
    if let Err(refusal) = control
        .set_tenant_routing_side(&tenant, false, transparent, priority)
        .await
    {
        return refusal.response();
    }
    let Ok(after) = control.tenant_routing_view(&tenant).await else {
        return Denial::Unavailable.response();
    };
    control
        .record_audit_event(
            AuditContext {
                action: "routing.tenant.updated",
                actor: &member.actor,
                tenant_id: &tenant,
                target: &tenant,
                resource_type: "tenant",
            },
            Some(&before["choice"]),
            Some(&after["choice"]),
        )
        .await;
    Json(after).into_response()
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
            [
                "/api/tenant/me",
                "/api/tenant/users",
                "/api/tenant/usage",
                "/api/tenant/keys",
                "/api/tenant/routing",
                "/api/tenant/routing"
            ]
        );
    }

    #[test]
    fn a_reporting_month_is_validated_like_the_legacy_one() {
        assert_eq!(
            month_window("2026-01"),
            Some((1_767_225_600_000, 1_769_904_000_000))
        );
        assert_eq!(
            month_window("2025-12"),
            Some((1_764_547_200_000, 1_767_225_600_000))
        );
        for month in [
            "2026-00",
            "2026-13",
            "2026-1",
            "1999-12",
            "9999-01",
            "２０２６-01",
            "2026/01",
            "",
        ] {
            assert_eq!(month_window(month), None, "{month}");
        }
    }
}
