//! Offline import of the legacy routing policy tables
//! (`src/lib/db/migrations/217_tenant_routing_policy.sql` and
//! `223_routing_profiles.sql`): routing profiles, their bindings to the
//! instance or a tenant, and the per-tenant owner pins and tenant choices.
//! The instance settings (`transparentModels`, `providerPriority`,
//! `delegateRoutingToTenants`) are imported by the settings slice.
//!
//! Each row is checked like the admin API would: a profile needs a name of 1
//! to 100 characters, flags are 0, 1 or null, a provider order is a JSON
//! list, a binding scope is `instance` or `tenant:<id>` and names an imported
//! profile, and every tenant must already exist in the destination.
use crate::control_plane::routing_api;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct RoutingImport {
    pub profiles: usize,
    pub bindings: usize,
    pub tenant_policies: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<RoutingImport, &'static str> {
    let source = std::fs::canonicalize(source).map_err(|_| "legacy database does not exist")?;
    let destination =
        std::fs::canonicalize(destination).map_err(|_| "destination database does not exist")?;
    if source == destination {
        return Err("legacy and destination databases must be different files");
    }
    let mut input = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(source).read_only(true),
    )
    .await
    .map_err(|_| "cannot open legacy database read-only")?;
    let mut output = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(destination)
            .busy_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .map_err(|_| "cannot open destination database")?;
    let result = copy(&mut input, &mut output).await;
    let _ = input.close().await;
    let _ = output.close().await;
    result
}

async fn table_present(input: &mut SqliteConnection, name: &str) -> Result<bool, &'static str> {
    let present: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(name)
            .fetch_one(&mut *input)
            .await
            .map_err(|_| "cannot inspect legacy routing tables")?;
    Ok(present > 0)
}

/// A nullable 0/1 flag column (the legacy CHECK constraint).
fn flag(row: &sqlx::sqlite::SqliteRow, column: &str) -> Result<Option<i64>, &'static str> {
    match row
        .try_get::<Option<i64>, _>(column)
        .map_err(|_| "invalid legacy routing flag")?
    {
        value @ (None | Some(0) | Some(1)) => Ok(value),
        Some(_) => Err("invalid legacy routing flag"),
    }
}

/// A nullable JSON list of provider ids, stored back as the list of its
/// strings.
fn priority(row: &sqlx::sqlite::SqliteRow, column: &str) -> Result<Option<String>, &'static str> {
    let Some(raw) = row
        .try_get::<Option<String>, _>(column)
        .map_err(|_| "invalid legacy provider order")?
    else {
        return Ok(None);
    };
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|_| "invalid legacy provider order")?;
    let items = parsed.as_array().ok_or("invalid legacy provider order")?;
    let ids: Vec<String> = items
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect();
    Ok(Some(serde_json::Value::from(ids).to_string()))
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= 128 && !value.chars().any(char::is_control)
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<RoutingImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = RoutingImport::default();
    let profiles = if table_present(input, "routing_profiles").await? {
        sqlx::query(
            "SELECT id, name, transparent, priority, updated_at FROM routing_profiles ORDER BY id",
        )
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy routing profiles")?
    } else {
        Vec::new()
    };
    let bindings = if table_present(input, "routing_profile_bindings").await? {
        sqlx::query("SELECT scope, tenant_id, profile_id, transparent_override, priority_override FROM routing_profile_bindings ORDER BY scope")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy routing profile bindings")?
    } else {
        Vec::new()
    };
    let tenant_rows = if table_present(input, "tenant_routing_policy").await? {
        sqlx::query("SELECT tenant_id, owner_transparent, owner_priority, tenant_transparent, tenant_priority, updated_at FROM tenant_routing_policy ORDER BY tenant_id")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy tenant routing policy")?
    } else {
        Vec::new()
    };
    if profiles.is_empty() && bindings.is_empty() && tenant_rows.is_empty() {
        return Ok(report);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "system clock is before the Unix epoch")?
        .as_millis();
    let now = i64::try_from(now).map_err(|_| "system clock is out of range")?;
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start routing policy import")?;
    for statement in [
        routing_api::CREATE_PROFILES,
        routing_api::CREATE_BINDINGS,
        routing_api::CREATE_TENANT_POLICIES,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination routing policy")?;
    }
    for table in [
        "redrouter_routing_profiles",
        "redrouter_routing_profile_bindings",
        "redrouter_tenant_routing_policy",
    ] {
        let existing: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&mut *target)
            .await
            .map_err(|_| "destination routing policy unavailable")?;
        if existing != 0 {
            return Err("destination routing policy is already configured");
        }
    }
    let tenants: HashSet<String> = sqlx::query_scalar("SELECT id FROM redrouter_control_tenants")
        .fetch_all(&mut *target)
        .await
        .map_err(|_| "destination tenants unavailable")?
        .into_iter()
        .collect();
    let mut imported_profiles = HashSet::new();
    for row in &profiles {
        let invalid = |_| "invalid legacy routing profile";
        let id: String = row.try_get("id").map_err(invalid)?;
        if !valid_id(&id) || id.encode_utf16().count() > 100 {
            return Err("invalid legacy routing profile id");
        }
        let name: String = row.try_get("name").map_err(invalid)?;
        let name = name.trim().to_owned();
        if !(1..=100).contains(&name.encode_utf16().count()) {
            return Err("invalid legacy routing profile name");
        }
        let updated_at =
            crate::legacy_webhooks::optional_time(row.try_get("updated_at").map_err(invalid)?)?
                .unwrap_or(now);
        sqlx::query("INSERT INTO redrouter_routing_profiles (id, name, transparent, priority_json, updated_at_unix_ms) VALUES (?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&name)
            .bind(flag(row, "transparent")?)
            .bind(priority(row, "priority")?)
            .bind(updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination routing profile")?;
        imported_profiles.insert(id);
        report.profiles += 1;
    }
    for row in &bindings {
        let invalid = |_| "invalid legacy routing profile binding";
        let scope: String = row.try_get("scope").map_err(invalid)?;
        let tenant: Option<String> = row.try_get("tenant_id").map_err(invalid)?;
        match (scope.as_str(), tenant.as_deref()) {
            ("instance", None) => {}
            (scope, Some(tenant))
                if scope.strip_prefix("tenant:") == Some(tenant) && tenants.contains(tenant) => {}
            (_, Some(tenant)) if !tenants.contains(tenant) => {
                return Err(
                    "legacy routing profile binding names a tenant the destination does not have",
                );
            }
            _ => return Err("invalid legacy routing profile binding scope"),
        }
        let profile: String = row.try_get("profile_id").map_err(invalid)?;
        if !imported_profiles.contains(&profile) {
            return Err("legacy routing profile binding names a missing profile");
        }
        sqlx::query("INSERT INTO redrouter_routing_profile_bindings (scope, tenant_id, profile_id, transparent_override, priority_override_json) VALUES (?, ?, ?, ?, ?)")
            .bind(&scope)
            .bind(tenant.as_deref())
            .bind(&profile)
            .bind(flag(row, "transparent_override")?)
            .bind(priority(row, "priority_override")?)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination routing profile binding")?;
        report.bindings += 1;
    }
    for row in &tenant_rows {
        let invalid = |_| "invalid legacy tenant routing policy";
        let tenant: String = row.try_get("tenant_id").map_err(invalid)?;
        if !tenants.contains(&tenant) {
            return Err(
                "legacy tenant routing policy names a tenant the destination does not have",
            );
        }
        let updated_at =
            crate::legacy_webhooks::optional_time(row.try_get("updated_at").map_err(invalid)?)?
                .unwrap_or(now);
        // Legacy `toBool`: any non-null value other than 1 reads as false.
        let lenient = |column: &str| -> Result<Option<i64>, &'static str> {
            Ok(row
                .try_get::<Option<i64>, _>(column)
                .map_err(|_| "invalid legacy tenant routing policy")?
                .map(|value| i64::from(value == 1)))
        };
        sqlx::query("INSERT INTO redrouter_tenant_routing_policy (tenant_id, owner_transparent, owner_priority_json, tenant_transparent, tenant_priority_json, updated_at_unix_ms) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&tenant)
            .bind(lenient("owner_transparent")?)
            .bind(priority(row, "owner_priority")?)
            .bind(lenient("tenant_transparent")?)
            .bind(priority(row, "tenant_priority")?)
            .bind(updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination tenant routing policy")?;
        report.tenant_policies += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit routing policy import")?;
    Ok(report)
}
