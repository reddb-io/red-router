//! Offline import of the legacy quota pools (`quota_groups`, `quota_pools`,
//! `quota_pool_connections`, `quota_allocations`, `provider_plans`,
//! `quota_allocation_model_caps` and `quota_schedules`, from
//! `src/lib/db/quotaPools.ts`, `quotaGroups.ts`, `providerPlans.ts`,
//! `quotaModelCaps.ts` and `quotaSchedules.ts`). Caps and schedules of a
//! missing pool are skipped and counted like its allocations. A key's
//! `allowed_quotas` (the legacy key importer validates the list and leaves
//! it here) becomes its quota-exclusive scope.
//!
//! Pools keep their ids, connection ids and key ids (the provider and key
//! importers keep the legacy ids too), members keep their order, and a pool
//! without member rows gets its primary connection as its only member, as
//! the legacy read did. An unknown allocation policy imports as `hard`, the
//! legacy read normalization; an allocation of a missing pool, which the
//! legacy engine never read, is skipped. The live sliding-window counters
//! (`quota_consumption`) are dropped like the other runtime counters, so the
//! pools start their windows empty. Anything else out of range refuses the
//! cutover.
use crate::control_plane::quota_pools::{
    validate_dimensions, QuotaUnit, QuotaWindow, CREATE_ALLOCATIONS, CREATE_ALLOCATIONS_KEY_INDEX,
    CREATE_GROUPS, CREATE_MODEL_CAPS, CREATE_PLANS, CREATE_POOLS, CREATE_POOL_CONNECTIONS,
    DEFAULT_GROUP,
};
use crate::control_plane::quota_schedules;
use crate::control_plane::quota_share;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct QuotaPoolImport {
    pub groups: usize,
    pub pools: usize,
    pub allocations: usize,
    pub plans: usize,
    pub skipped_allocations: usize,
    pub model_caps: usize,
    pub skipped_model_caps: usize,
    pub schedules: usize,
    pub skipped_schedules: usize,
    pub exclusive_keys: usize,
}

pub async fn import(source: &Path, destination: &Path) -> Result<QuotaPoolImport, &'static str> {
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

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= 256 && !value.chars().any(char::is_control)
}

fn valid_name(value: &str) -> bool {
    (1..=120).contains(&value.chars().count()) && !value.chars().any(char::is_control)
}

async fn table_columns(
    input: &mut SqliteConnection,
    table: &str,
) -> Result<Vec<String>, &'static str> {
    let rows = sqlx::query(&format!("SELECT name FROM pragma_table_info('{table}')"))
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot inspect legacy quota pools")?;
    rows.iter()
        .map(|row| {
            row.try_get::<String, _>("name")
                .map_err(|_| "cannot inspect legacy quota pools")
        })
        .collect()
}

struct Pool {
    id: String,
    connection_id: String,
    name: String,
    group_id: String,
    created_at: String,
}

struct Allocation {
    pool_id: String,
    api_key_id: String,
    weight: f64,
    cap_value: Option<f64>,
    cap_unit: Option<String>,
    policy: &'static str,
}

struct ScheduleRow {
    id: String,
    pool_id: String,
    label: Option<String>,
    days: String,
    start_minute: i64,
    end_minute: i64,
    timezone: Option<String>,
    mode: String,
    reserves: Option<String>,
    budget_value: Option<f64>,
    budget_unit: Option<String>,
    budget_window: String,
    priority: i64,
    enabled: i64,
}

struct Plan {
    connection_id: String,
    provider: String,
    dimensions_json: String,
    source: &'static str,
    updated_at: String,
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<QuotaPoolImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = QuotaPoolImport::default();
    let invalid = |_| "invalid legacy quota pool";

    let mut groups: Vec<(String, String, String)> = Vec::new();
    if !table_columns(input, "quota_groups").await?.is_empty() {
        for row in sqlx::query("SELECT id, name, created_at FROM quota_groups ORDER BY rowid")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy quota groups")?
        {
            let id: String = row.try_get("id").map_err(invalid)?;
            let name: String = row.try_get("name").map_err(invalid)?;
            let created_at: Option<String> = row.try_get("created_at").map_err(invalid)?;
            if !valid_id(&id) || !valid_name(&name) {
                return Err("invalid legacy quota group");
            }
            groups.push((id, name, created_at.unwrap_or_default()));
        }
    }

    let mut pools: Vec<Pool> = Vec::new();
    let pool_columns = table_columns(input, "quota_pools").await?;
    if !pool_columns.is_empty() {
        let group = if pool_columns.iter().any(|column| column == "group_id") {
            "group_id"
        } else {
            "NULL AS group_id"
        };
        for row in sqlx::query(&format!(
            "SELECT id, connection_id, name, {group}, created_at FROM quota_pools ORDER BY rowid"
        ))
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy quota pools")?
        {
            let id: String = row.try_get("id").map_err(invalid)?;
            let connection_id: String = row.try_get("connection_id").map_err(invalid)?;
            let name: String = row.try_get("name").map_err(invalid)?;
            let group_id: Option<String> = row.try_get("group_id").map_err(invalid)?;
            let created_at: Option<String> = row.try_get("created_at").map_err(invalid)?;
            if !valid_id(&id) || !valid_id(&connection_id) || !valid_name(&name) {
                return Err("invalid legacy quota pool");
            }
            let group_id = group_id
                .filter(|group| !group.is_empty())
                .unwrap_or_else(|| DEFAULT_GROUP.to_owned());
            if !valid_id(&group_id) {
                return Err("invalid legacy quota pool group");
            }
            pools.push(Pool {
                id,
                connection_id,
                name,
                group_id,
                created_at: created_at.unwrap_or_default(),
            });
        }
    }
    let pool_ids: HashSet<&str> = pools.iter().map(|pool| pool.id.as_str()).collect();

    let mut members: HashMap<String, Vec<String>> = HashMap::new();
    if !table_columns(input, "quota_pool_connections")
        .await?
        .is_empty()
    {
        for row in sqlx::query("SELECT pool_id, connection_id FROM quota_pool_connections ORDER BY pool_id, created_at, rowid")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy quota pool connections")?
        {
            let pool_id: String = row.try_get("pool_id").map_err(invalid)?;
            let connection_id: String = row.try_get("connection_id").map_err(invalid)?;
            if !valid_id(&connection_id) {
                return Err("invalid legacy quota pool connection");
            }
            // Members of a deleted pool were never read.
            if pool_ids.contains(pool_id.as_str()) {
                members.entry(pool_id).or_default().push(connection_id);
            }
        }
    }

    let mut allocations: Vec<Allocation> = Vec::new();
    if !table_columns(input, "quota_allocations").await?.is_empty() {
        for row in sqlx::query("SELECT pool_id, api_key_id, CAST(weight AS REAL) AS weight, CAST(cap_value AS REAL) AS cap_value, cap_unit, policy FROM quota_allocations ORDER BY rowid")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy quota allocations")?
        {
            let pool_id: String = row.try_get("pool_id").map_err(invalid)?;
            if !pool_ids.contains(pool_id.as_str()) {
                report.skipped_allocations += 1;
                continue;
            }
            let api_key_id: String = row.try_get("api_key_id").map_err(invalid)?;
            let weight: f64 = row.try_get("weight").map_err(invalid)?;
            let cap_value: Option<f64> = row.try_get("cap_value").map_err(invalid)?;
            let cap_unit: Option<String> = row.try_get("cap_unit").map_err(invalid)?;
            let policy: Option<String> = row.try_get("policy").map_err(invalid)?;
            if !valid_id(&api_key_id)
                || !(0.0..=100.0).contains(&weight)
                || cap_value.is_some_and(|cap| !cap.is_finite() || cap <= 0.0)
                || cap_unit
                    .as_deref()
                    .is_some_and(|unit| QuotaUnit::parse(unit).is_none())
            {
                return Err("invalid legacy quota allocation");
            }
            allocations.push(Allocation {
                pool_id,
                api_key_id,
                weight,
                cap_value,
                cap_unit,
                policy: match policy.as_deref() {
                    Some("soft") => "soft",
                    Some("burst") => "burst",
                    _ => "hard",
                },
            });
        }
    }

    let mut plans: Vec<Plan> = Vec::new();
    if !table_columns(input, "provider_plans").await?.is_empty() {
        for row in sqlx::query("SELECT connection_id, provider, dimensions_json, source, updated_at FROM provider_plans ORDER BY connection_id")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy provider plans")?
        {
            let connection_id: String = row.try_get("connection_id").map_err(invalid)?;
            let provider: String = row.try_get("provider").map_err(invalid)?;
            let raw: String = row.try_get("dimensions_json").map_err(invalid)?;
            let source: Option<String> = row.try_get("source").map_err(invalid)?;
            let updated_at: Option<String> = row.try_get("updated_at").map_err(invalid)?;
            if !valid_id(&connection_id) || !valid_id(&provider) {
                return Err("invalid legacy provider plan");
            }
            // The legacy read treats malformed JSON as an empty plan.
            let dimensions = match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(value) => validate_dimensions(&value).ok_or("invalid legacy provider plan")?,
                Err(_) => Vec::new(),
            };
            plans.push(Plan {
                connection_id,
                provider,
                dimensions_json: serde_json::to_string(&dimensions)
                    .map_err(|_| "invalid legacy provider plan")?,
                source: if source.as_deref() == Some("auto") {
                    "auto"
                } else {
                    "manual"
                },
                updated_at: updated_at.unwrap_or_default(),
            });
        }
    }

    // Per-(pool, key, model) caps (legacy `quota_allocation_model_caps`);
    // the caps of a deleted pool were never read.
    let mut caps: Vec<(String, String, String, f64, String)> = Vec::new();
    if !table_columns(input, "quota_allocation_model_caps")
        .await?
        .is_empty()
    {
        for row in sqlx::query("SELECT pool_id, api_key_id, model, CAST(cap_value AS REAL) AS cap_value, cap_unit FROM quota_allocation_model_caps ORDER BY rowid")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy quota model caps")?
        {
            let pool_id: String = row.try_get("pool_id").map_err(invalid)?;
            if !pool_ids.contains(pool_id.as_str()) {
                report.skipped_model_caps += 1;
                continue;
            }
            let api_key_id: String = row.try_get("api_key_id").map_err(invalid)?;
            let model: String = row.try_get("model").map_err(invalid)?;
            let cap_value: f64 = row.try_get("cap_value").map_err(invalid)?;
            let cap_unit: String = row.try_get("cap_unit").map_err(invalid)?;
            if !valid_id(&api_key_id)
                || !valid_id(&model)
                || !cap_value.is_finite()
                || cap_value <= 0.0
                || QuotaUnit::parse(&cap_unit).is_none()
            {
                return Err("invalid legacy quota model cap");
            }
            caps.push((pool_id, api_key_id, model, cap_value, cap_unit));
        }
    }

    // Time-aware windows (legacy `quota_schedules`), with the legacy read
    // normalization of their day lists and reserves.
    let mut schedules: Vec<ScheduleRow> = Vec::new();
    if !table_columns(input, "quota_schedules").await?.is_empty() {
        for row in sqlx::query("SELECT id, pool_id, label, days, start_minute, end_minute, timezone, mode, reserves, CAST(budget_value AS REAL) AS budget_value, budget_unit, budget_window, priority, enabled FROM quota_schedules ORDER BY rowid")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy quota schedules")?
        {
            let pool_id: String = row.try_get("pool_id").map_err(invalid)?;
            if !pool_ids.contains(pool_id.as_str()) {
                report.skipped_schedules += 1;
                continue;
            }
            let id: String = row.try_get("id").map_err(invalid)?;
            let label: Option<String> = row.try_get("label").map_err(invalid)?;
            let days: String = row.try_get("days").map_err(invalid)?;
            let start_minute: i64 = row.try_get("start_minute").map_err(invalid)?;
            let end_minute: i64 = row.try_get("end_minute").map_err(invalid)?;
            let timezone: Option<String> = row.try_get("timezone").map_err(invalid)?;
            let mode: String = row.try_get("mode").map_err(invalid)?;
            let reserves: Option<String> = row.try_get("reserves").map_err(invalid)?;
            let budget_value: Option<f64> = row.try_get("budget_value").map_err(invalid)?;
            let budget_unit: Option<String> = row.try_get("budget_unit").map_err(invalid)?;
            let budget_window: String = row.try_get("budget_window").map_err(invalid)?;
            let priority: i64 = row.try_get("priority").map_err(invalid)?;
            let enabled: i64 = row.try_get("enabled").map_err(invalid)?;
            if !valid_id(&id)
                || label.as_ref().is_some_and(|label| label.chars().count() > 120)
                || !(0..1440).contains(&start_minute)
                || !(1..=1440).contains(&end_minute)
                || timezone.as_ref().is_some_and(|zone| zone.chars().count() > 64)
                || !matches!(mode.as_str(), "allow" | "block")
                || budget_value.is_some_and(|value| !value.is_finite() || value <= 0.0)
                || budget_unit
                    .as_deref()
                    .is_some_and(|unit| !matches!(unit, "requests" | "tokens" | "usd"))
                || QuotaWindow::parse(&budget_window).is_none()
                || !matches!(enabled, 0 | 1)
            {
                return Err("invalid legacy quota schedule");
            }
            // The legacy read keeps a budget only with both its parts.
            let (budget_value, budget_unit) = match (budget_value, budget_unit) {
                (Some(value), Some(unit)) => (Some(value), Some(unit)),
                _ => (None, None),
            };
            schedules.push(ScheduleRow {
                id,
                pool_id,
                label,
                days: quota_schedules::normalize_days(&days),
                start_minute,
                end_minute,
                timezone,
                mode,
                reserves: quota_schedules::normalize_reserves(reserves.as_deref()),
                budget_value,
                budget_unit,
                budget_window,
                priority,
                enabled,
            });
        }
    }

    // Quota-exclusive keys (legacy `api_keys.allowed_quotas`): the pools a
    // key is confined to; ids of missing pools are dropped, as the legacy
    // scope resolution skipped them.
    let mut scopes: Vec<(String, Vec<String>)> = Vec::new();
    if table_columns(input, "api_keys")
        .await?
        .iter()
        .any(|column| column == "allowed_quotas")
    {
        for row in sqlx::query("SELECT id, allowed_quotas FROM api_keys WHERE allowed_quotas IS NOT NULL AND allowed_quotas NOT IN ('', '[]') ORDER BY rowid")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy key quota scopes")?
        {
            let id: String = row.try_get("id").map_err(invalid)?;
            let raw: String = row.try_get("allowed_quotas").map_err(invalid)?;
            let listed: Vec<String> = serde_json::from_str(&raw)
                .map_err(|_| "invalid legacy key quota scope")?;
            if !valid_id(&id) || listed.len() > 1_000 || listed.iter().any(|pool| !valid_id(pool)) {
                return Err("invalid legacy key quota scope");
            }
            let mut kept: Vec<String> = Vec::new();
            for pool_id in listed {
                if pool_ids.contains(pool_id.as_str()) && !kept.contains(&pool_id) {
                    kept.push(pool_id);
                }
            }
            if !kept.is_empty() {
                scopes.push((id, kept));
            }
        }
    }

    if groups.is_empty() && pools.is_empty() && plans.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start quota pool import")?;
    for statement in [
        CREATE_GROUPS,
        CREATE_POOLS,
        CREATE_POOL_CONNECTIONS,
        CREATE_ALLOCATIONS,
        CREATE_ALLOCATIONS_KEY_INDEX,
        CREATE_PLANS,
        CREATE_MODEL_CAPS,
        quota_schedules::CREATE,
        quota_schedules::CREATE_POOL_INDEX,
        quota_share::CREATE_KEY_SCOPES,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination quota pools")?;
    }
    for (id, name, created_at) in &groups {
        // The seed group may already be in a fresh native store.
        sqlx::query("INSERT INTO redrouter_quota_groups (id, name, created_at) VALUES (?, ?, ?) ON CONFLICT (id) DO UPDATE SET name = excluded.name, created_at = excluded.created_at")
            .bind(id)
            .bind(name)
            .bind(created_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write quota group")?;
        report.groups += 1;
    }
    for pool in &pools {
        sqlx::query("INSERT INTO redrouter_quota_pools (id, connection_id, name, group_id, created_at) VALUES (?, ?, ?, ?, ?)")
            .bind(&pool.id)
            .bind(&pool.connection_id)
            .bind(&pool.name)
            .bind(&pool.group_id)
            .bind(&pool.created_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "quota pool already exists")?;
        let fallback = vec![pool.connection_id.clone()];
        let list = members.get(&pool.id).unwrap_or(&fallback);
        for (position, connection_id) in list.iter().enumerate() {
            sqlx::query("INSERT INTO redrouter_quota_pool_connections (pool_id, connection_id, position) VALUES (?, ?, ?) ON CONFLICT (pool_id, connection_id) DO NOTHING")
                .bind(&pool.id)
                .bind(connection_id)
                .bind(i64::try_from(position).map_err(|_| "invalid legacy quota pool")?)
                .execute(&mut *target)
                .await
                .map_err(|_| "cannot write quota pool connection")?;
        }
        report.pools += 1;
    }
    for allocation in &allocations {
        sqlx::query("INSERT INTO redrouter_quota_allocations (pool_id, api_key_id, weight, cap_value, cap_unit, policy) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&allocation.pool_id)
            .bind(&allocation.api_key_id)
            .bind(allocation.weight)
            .bind(allocation.cap_value)
            .bind(allocation.cap_unit.as_deref())
            .bind(allocation.policy)
            .execute(&mut *target)
            .await
            .map_err(|_| "quota allocation already exists")?;
        report.allocations += 1;
    }
    for plan in &plans {
        sqlx::query("INSERT INTO redrouter_quota_plans (connection_id, provider, dimensions_json, source, updated_at) VALUES (?, ?, ?, ?, ?)")
            .bind(&plan.connection_id)
            .bind(&plan.provider)
            .bind(&plan.dimensions_json)
            .bind(plan.source)
            .bind(&plan.updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "provider plan already exists")?;
        report.plans += 1;
    }
    for (pool_id, api_key_id, model, cap_value, cap_unit) in &caps {
        sqlx::query("INSERT INTO redrouter_quota_model_caps (pool_id, api_key_id, model, cap_value, cap_unit) VALUES (?, ?, ?, ?, ?)")
            .bind(pool_id)
            .bind(api_key_id)
            .bind(model)
            .bind(cap_value)
            .bind(cap_unit)
            .execute(&mut *target)
            .await
            .map_err(|_| "quota model cap already exists")?;
        report.model_caps += 1;
    }
    let now = crate::control_plane::webhooks::iso_timestamp(
        i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| "system clock is before the Unix epoch")?
                .as_millis(),
        )
        .map_err(|_| "system clock is out of range")?,
    );
    for schedule in &schedules {
        sqlx::query("INSERT INTO redrouter_quota_schedules (id, pool_id, label, days, start_minute, end_minute, timezone, mode, reserves, budget_value, budget_unit, budget_window, priority, enabled, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&schedule.id)
            .bind(&schedule.pool_id)
            .bind(schedule.label.as_deref())
            .bind(&schedule.days)
            .bind(schedule.start_minute)
            .bind(schedule.end_minute)
            .bind(schedule.timezone.as_deref())
            .bind(&schedule.mode)
            .bind(schedule.reserves.as_deref())
            .bind(schedule.budget_value)
            .bind(schedule.budget_unit.as_deref())
            .bind(&schedule.budget_window)
            .bind(schedule.priority)
            .bind(schedule.enabled)
            .bind(&now)
            .execute(&mut *target)
            .await
            .map_err(|_| "quota schedule already exists")?;
        report.schedules += 1;
    }
    for (key_id, pools) in &scopes {
        let json = serde_json::to_string(pools).map_err(|_| "invalid legacy key quota scope")?;
        sqlx::query("INSERT INTO redrouter_quota_key_scopes (api_key_id, pool_ids_json) VALUES (?, ?) ON CONFLICT (api_key_id) DO UPDATE SET pool_ids_json = excluded.pool_ids_json")
            .bind(key_id)
            .bind(json)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write key quota scope")?;
        report.exclusive_keys += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit quota pool import")?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Backend, Database};

    #[tokio::test]
    async fn quota_exclusive_keys_import_with_their_pools() {
        let folder = tempfile::TempDir::new().unwrap();
        let source = folder.path().join("legacy.sqlite");
        let destination = folder.path().join("native.sqlite");
        let mut legacy = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&source)
                .create_if_missing(true),
        )
        .await
        .unwrap();
        sqlx::raw_sql(
            r#"
            CREATE TABLE quota_pools (id TEXT PRIMARY KEY, connection_id TEXT NOT NULL, name TEXT NOT NULL, created_at TEXT NOT NULL, group_id TEXT);
            INSERT INTO quota_pools VALUES ('pool-1', 'conn-a', 'Shared', '2026-01-02 03:04:05', NULL);
            CREATE TABLE api_keys (id TEXT PRIMARY KEY, allowed_quotas TEXT NOT NULL DEFAULT '[]');
            INSERT INTO api_keys VALUES ('exclusive', '["pool-1","pool-gone","pool-1"]'), ('gone-only', '["pool-gone"]'), ('plain', '[]');
            "#,
        )
        .execute(&mut legacy)
        .await
        .unwrap();
        legacy.close().await.unwrap();
        let file = url::Url::from_file_path(&destination).unwrap();
        let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
        let database = Database::connect(Backend::Sqlite, &url).await.unwrap();
        let report = import(&source, &destination).await.unwrap();
        assert_eq!((report.pools, report.exclusive_keys), (1, 1));
        let pool = database.sql_pool().unwrap();
        assert_eq!(
            quota_share::allowed_quotas(pool, "exclusive")
                .await
                .unwrap(),
            ["pool-1"]
        );
        assert!(quota_share::allowed_quotas(pool, "gone-only")
            .await
            .unwrap()
            .is_empty());
        database.close().await.unwrap();
    }
}
