//! Account groups, ported from the legacy `provider_connections.group`
//! column (`src/lib/db/providers.ts`: the connection update schema's
//! `group`, at most 100 characters or null, and `getDistinctGroups`).
//!
//! In the legacy router a group is a label an operator gives a connection:
//! it is stored, returned with the connection and listed as a distinct set,
//! and no routing, account selection or combo path reads it (checked against
//! the legacy sources: `getDistinctGroups` has no caller and no strategy
//! filters by group). The port keeps exactly that: a per-account label with
//! its admin API and the distinct listing, imported at cutover instead of
//! refused, with no routing effect.
use super::*;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_provider_groups (provider_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, group_name TEXT NOT NULL)";

/// Legacy `z.string().max(100)`, counted in UTF-16 units like the label.
pub(crate) fn validate_group(group: &str) -> Result<(), &'static str> {
    if group.trim().is_empty()
        || group.encode_utf16().count() > 100
        || group.chars().any(char::is_control)
    {
        return Err("account group must be 1-100 characters");
    }
    Ok(())
}

/// Drop a deleted account's group so an account later created under the
/// same id starts ungrouped.
pub(crate) async fn forget(
    database: &crate::storage::Database,
    id: &str,
) -> Result<(), &'static str> {
    let Some(pool) = database.sql_pool() else {
        return Ok(());
    };
    sqlx::query(CREATE)
        .execute(pool)
        .await
        .map_err(|_| "cannot delete provider configuration")?;
    sqlx::query("DELETE FROM redrouter_provider_groups WHERE provider_id=$1")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|_| "cannot delete provider configuration")?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupInput {
    /// The group, or null (or an empty string, legacy `group || null`) to
    /// clear it.
    group: Option<String>,
}

impl ControlPlane {
    async fn account_groups(
        &self,
        tenant: Option<&str>,
    ) -> Result<BTreeMap<String, String>, &'static str> {
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or("account groups unavailable")?;
        sqlx::query(CREATE)
            .execute(pool)
            .await
            .map_err(|_| "cannot read account groups")?;
        let rows =
            sqlx::query("SELECT provider_id, tenant_id, group_name FROM redrouter_provider_groups")
                .fetch_all(pool)
                .await
                .map_err(|_| "cannot read account groups")?;
        let providers = self.0.database.providers().await?;
        let mut groups = BTreeMap::new();
        for row in &rows {
            let id: String = row
                .try_get("provider_id")
                .map_err(|_| "cannot read account groups")?;
            let tenant_id: String = row
                .try_get("tenant_id")
                .map_err(|_| "cannot read account groups")?;
            let group: String = row
                .try_get("group_name")
                .map_err(|_| "cannot read account groups")?;
            // Only accounts that still exist, in the caller's organization.
            if tenant.is_some_and(|tenant| tenant != tenant_id)
                || !providers
                    .iter()
                    .any(|provider| provider.id == id && provider.tenant_id == tenant_id)
            {
                continue;
            }
            groups.insert(id, group);
        }
        Ok(groups)
    }

    async fn set_account_group(
        &self,
        id: &str,
        group: Option<String>,
        actor: &str,
        tenant: Option<&str>,
    ) -> Result<Option<String>, &'static str> {
        validate_id(id)?;
        let group = group.filter(|group| !group.is_empty());
        if let Some(group) = &group {
            validate_group(group)?;
        }
        let _mutation = self.0.mutation.lock().await;
        let provider = self
            .0
            .database
            .providers()
            .await?
            .into_iter()
            .find(|provider| {
                provider.id == id && tenant.is_none_or(|tenant| tenant == provider.tenant_id)
            })
            .ok_or("provider not found")?;
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or("account groups unavailable")?;
        sqlx::query(CREATE)
            .execute(pool)
            .await
            .map_err(|_| "cannot write account groups")?;
        let before: Option<String> = sqlx::query_scalar(
            "SELECT group_name FROM redrouter_provider_groups WHERE provider_id=$1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|_| "cannot write account groups")?;
        match &group {
            Some(group) => {
                sqlx::query("INSERT INTO redrouter_provider_groups (provider_id, tenant_id, group_name) VALUES ($1, $2, $3) ON CONFLICT (provider_id) DO UPDATE SET tenant_id = $2, group_name = $3")
                    .bind(id)
                    .bind(&provider.tenant_id)
                    .bind(group)
                    .execute(pool)
                    .await
                    .map_err(|_| "cannot write account groups")?;
            }
            None => {
                sqlx::query("DELETE FROM redrouter_provider_groups WHERE provider_id=$1")
                    .bind(id)
                    .execute(pool)
                    .await
                    .map_err(|_| "cannot write account groups")?;
            }
        }
        self.record_audit_event(
            AuditContext {
                action: "provider.group.update",
                actor,
                tenant_id: &provider.tenant_id,
                target: id,
                resource_type: "provider",
            },
            Some(&serde_json::json!({"group": before})),
            Some(&serde_json::json!({"group": group})),
        )
        .await;
        Ok(group)
    }
}

fn group_failure(error: &'static str) -> Response {
    match error {
        "provider not found" => api_error(StatusCode::NOT_FOUND, "Provider unavailable"),
        "account group must be 1-100 characters" | "invalid provider identifier" => api_error(
            StatusCode::BAD_REQUEST,
            "account group must be 1-100 characters",
        ),
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Account group storage unavailable",
        ),
    }
}

/// `GET /api/admin/provider-groups`: the distinct groups (legacy
/// `getDistinctGroups`) and each grouped account's group.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    match control.account_groups(scope.tenant_id.as_deref()).await {
        Ok(accounts) => {
            let groups: BTreeSet<&String> = accounts.values().collect();
            (
                [(header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({"groups": groups, "accounts": accounts})),
            )
                .into_response()
        }
        Err(error) => group_failure(error),
    }
}

/// `PUT /api/admin/providers/{id}/group`: set or clear an account's group.
pub async fn put(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<GroupInput>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    match control
        .set_account_group(&id, input.group, &scope.actor, scope.tenant_id.as_deref())
        .await
    {
        Ok(group) => Json(serde_json::json!({"provider_id": id, "group": group})).into_response(),
        Err(error) => group_failure(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_follow_the_legacy_length_limit() {
        assert!(validate_group("team-a").is_ok());
        assert!(validate_group(&"x".repeat(100)).is_ok());
        assert!(validate_group(&"x".repeat(101)).is_err());
        assert!(validate_group("  ").is_err());
        assert!(validate_group("a\nb").is_err());
    }
}
