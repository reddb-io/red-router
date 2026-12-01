//! Offline import of the legacy outbound proxy registry (`proxy_registry`,
//! `proxy_assignments`, `proxy_scope_rotation`, migrations 004, 040, 099, 117
//! and 131), the instance switch `settings.proxyEnabled` and the connections
//! that opted out of proxying (`provider_connections.proxy_enabled = 0`).
//!
//! Entries keep their ids, names, addresses, status, source and family; the
//! username and password (legacy `enc:v1` or plaintext) are re-encrypted
//! under the native storage key. Assignments keep their scope, scope id and
//! position (`key` reads as `account`; every global row joins the one global
//! pool, as the legacy global lookup matched any scope id), and rotation rows
//! keep their strategy, cursor, window and last rotation. Refused with a
//! named reason: edge relays (`vercel`, `deno`, `cloudflare`), entries owned
//! by another subsystem (`wireguard-egress`), an assignment of a missing
//! entry or without a scope id, and a destination that already has a
//! registry. Proxy subscriptions (`proxy_subscriptions`) import with their
//! URL encrypted, their state and last nodes, and the entries they synced
//! stay theirs; a subscription with a local core endpoint or the Clash
//! selector control is refused.
use crate::control_plane::proxy_registry::{
    self, CREATE_ASSIGNMENTS, CREATE_DIRECT_ACCOUNTS, CREATE_REGISTRY, CREATE_ROTATION,
    CREATE_SETTINGS, GLOBAL_SCOPE_ID,
};
use crate::control_plane::proxy_subscriptions::{
    self, CREATE as CREATE_SUBSCRIPTIONS, CREATE_MEMBERS as CREATE_SUBSCRIPTION_MEMBERS,
};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::HashSet;
use std::path::Path;
use zeroize::Zeroizing;

#[derive(Debug, Default, serde::Serialize)]
pub struct ProxyRegistryImport {
    pub proxies: usize,
    pub assignments: usize,
    pub rotations: usize,
    /// Combo-scope assignments: stored, not yet applied on the request path.
    pub combo_assignments: usize,
    /// Accounts imported as going direct (legacy `proxy_enabled = 0`).
    pub direct_accounts: usize,
    /// Whether the legacy instance switch turned proxying off.
    pub disabled: bool,
    /// Proxy subscriptions, whose synced entries stay theirs.
    pub subscriptions: usize,
    /// The legacy `PROXY_SKIP_RECENTLY_FAILED` override, when one was stored.
    pub skip_recently_failed: Option<bool>,
}

pub async fn import(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<ProxyRegistryImport, &'static str> {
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
    let result = copy(&mut input, &mut output, storage_key).await;
    let _ = input.close().await;
    let _ = output.close().await;
    result
}

async fn columns(input: &mut SqliteConnection, table: &str) -> Result<Vec<String>, &'static str> {
    sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot inspect legacy proxy registry")
}

fn valid_text(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.chars().count() <= maximum && !value.chars().any(char::is_control)
}

fn credential(
    stored: Option<String>,
    storage_key: &str,
) -> Result<Zeroizing<String>, &'static str> {
    let stored = Zeroizing::new(stored.unwrap_or_default());
    if stored.is_empty() {
        return Ok(Zeroizing::new(String::new()));
    }
    crate::product::decrypt(&stored, Some(storage_key))
        .map_err(|_| "cannot decrypt legacy proxy credential")
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
    storage_key: &str,
) -> Result<ProxyRegistryImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = ProxyRegistryImport::default();
    let registry = columns(input, "proxy_registry").await?;
    let has = |name: &str| registry.iter().any(|column| column == name);
    let proxies = if registry.is_empty() {
        Vec::new()
    } else {
        let source = if has("source") {
            "source"
        } else {
            "'manual' AS source"
        };
        let family = if has("family") {
            "family"
        } else {
            "'auto' AS family"
        };
        let subscription = if has("subscription_id") {
            "subscription_id"
        } else {
            "NULL AS subscription_id"
        };
        sqlx::query(&format!("SELECT id, name, type, host, port, username, password, region, notes, status, created_at, updated_at, {source}, {family}, {subscription} FROM proxy_registry ORDER BY id"))
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy proxy registry")?
    };
    let assignments = if columns(input, "proxy_assignments").await?.is_empty() {
        Vec::new()
    } else {
        let assignment_columns = columns(input, "proxy_assignments").await?;
        let position = if assignment_columns.iter().any(|column| column == "position") {
            "position"
        } else {
            "0 AS position"
        };
        sqlx::query(&format!("SELECT proxy_id, scope, scope_id, {position}, created_at, updated_at FROM proxy_assignments ORDER BY {position}, id"))
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy proxy assignments")?
    };
    let subscription_columns = columns(input, "proxy_subscriptions").await?;
    let subscriptions = if subscription_columns.is_empty() {
        Vec::new()
    } else {
        let pick = |name: &str| {
            if subscription_columns.iter().any(|column| column == name) {
                name.to_owned()
            } else {
                format!("NULL AS {name}")
            }
        };
        sqlx::query(&format!(
            "SELECT id, name, url, enabled, mode, rule_providers, update_interval_minutes, status, error, last_nodes, last_fetched_at, created_at, updated_at, {}, {}, {}, {}, {} FROM proxy_subscriptions ORDER BY id",
            pick("local_core_endpoint"),
            pick("control_url"),
            pick("control_secret_enc"),
            pick("last_error_at"),
            pick("consecutive_failures"),
        ))
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy proxy subscriptions")?
    };
    let rotations = if columns(input, "proxy_scope_rotation").await?.is_empty() {
        Vec::new()
    } else {
        sqlx::query("SELECT scope, scope_id, strategy, cursor, sticky_window_minutes, rotated_at, updated_at FROM proxy_scope_rotation ORDER BY scope, scope_id")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy proxy rotation")?
    };
    let enabled: Option<String> = if columns(input, "key_value").await?.is_empty() {
        None
    } else {
        sqlx::query_scalar(
            "SELECT value FROM key_value WHERE namespace = 'settings' AND key = 'proxyEnabled'",
        )
        .fetch_optional(&mut *input)
        .await
        .map_err(|_| "cannot read legacy proxy setting")?
    };
    // Legacy `isFeatureFlagEnabled` over the stored override (the only
    // feature flag with a native setting; the inventory refuses the others).
    report.skip_recently_failed = if columns(input, "key_value").await?.is_empty() {
        None
    } else {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT value FROM key_value WHERE namespace = 'feature_flags' AND key = 'PROXY_SKIP_RECENTLY_FAILED'",
        )
        .fetch_optional(&mut *input)
        .await
        .map_err(|_| "cannot read legacy feature flags")?
        .map(|value| matches!(value.as_deref(), Some("true" | "1" | "yes")))
    };
    // Legacy `JSON.parse(value) !== false`.
    report.disabled = enabled
        .as_deref()
        .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
        == Some(serde_json::Value::Bool(false));
    let connection_columns = columns(input, "provider_connections").await?;
    let direct: Vec<String> = if connection_columns
        .iter()
        .any(|column| column == "proxy_enabled")
    {
        sqlx::query_scalar(
            "SELECT id FROM provider_connections WHERE proxy_enabled = 0 ORDER BY id",
        )
        .fetch_all(&mut *input)
        .await
        .map_err(|_| "cannot read legacy connection proxy settings")?
    } else {
        Vec::new()
    };
    if proxies.is_empty()
        && subscriptions.is_empty()
        && assignments.is_empty()
        && rotations.is_empty()
        && !report.disabled
        && report.skip_recently_failed.is_none()
        && direct.is_empty()
    {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start proxy registry import")?;
    for statement in [
        CREATE_REGISTRY,
        CREATE_ASSIGNMENTS,
        CREATE_ROTATION,
        CREATE_SETTINGS,
        CREATE_DIRECT_ACCOUNTS,
        CREATE_SUBSCRIPTIONS,
        CREATE_SUBSCRIPTION_MEMBERS,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination proxy registry")?;
    }
    for table in [
        "redrouter_proxy_registry",
        "redrouter_proxy_assignments",
        "redrouter_proxy_scope_rotation",
        "redrouter_proxy_settings",
        "redrouter_proxy_direct_accounts",
        "redrouter_proxy_subscriptions",
        "redrouter_proxy_subscription_members",
    ] {
        let existing: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&mut *target)
            .await
            .map_err(|_| "destination proxy registry unavailable")?;
        if existing != 0 {
            return Err("destination proxy registry is already configured");
        }
    }
    let mut imported_subscriptions = HashSet::new();
    for row in &subscriptions {
        let invalid = |_| "invalid legacy proxy subscription";
        let id: String = row.try_get("id").map_err(invalid)?;
        let name: String = row.try_get("name").map_err(invalid)?;
        let url: String = row.try_get("url").map_err(invalid)?;
        let enabled: Option<i64> = row.try_get("enabled").map_err(invalid)?;
        let mode: Option<String> = row.try_get("mode").map_err(invalid)?;
        let rule_providers: Option<String> = row.try_get("rule_providers").map_err(invalid)?;
        let interval: Option<i64> = row.try_get("update_interval_minutes").map_err(invalid)?;
        let status: Option<String> = row.try_get("status").map_err(invalid)?;
        let error: Option<String> = row.try_get("error").map_err(invalid)?;
        let last_nodes: Option<String> = row.try_get("last_nodes").map_err(invalid)?;
        let last_fetched_at: Option<String> = row.try_get("last_fetched_at").map_err(invalid)?;
        let last_error_at: Option<String> = row.try_get("last_error_at").map_err(invalid)?;
        let failures: Option<i64> = row.try_get("consecutive_failures").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        let filled = |column: &str| -> Result<bool, &'static str> {
            let value: Option<String> = row.try_get(column).map_err(invalid)?;
            Ok(value.is_some_and(|value| !value.trim().is_empty()))
        };
        if filled("local_core_endpoint")? {
            return Err("legacy proxy subscription local core endpoints are not supported");
        }
        if filled("control_url")? || filled("control_secret_enc")? {
            return Err("legacy proxy subscription selector control is not supported");
        }
        if !valid_text(&id, 128)
            || !valid_text(&name, 200)
            || !valid_text(&url, 4096)
            || !valid_text(&created_at, 64)
            || !valid_text(&updated_at, 64)
        {
            return Err("invalid legacy proxy subscription");
        }
        let rule_providers = rule_providers
            .as_deref()
            .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(text).ok())
            .map(|items| {
                serde_json::Value::from(
                    items
                        .into_iter()
                        .filter(serde_json::Value::is_string)
                        .collect::<Vec<_>>(),
                )
                .to_string()
            });
        let url = crate::control_plane::encrypt(
            url.trim(),
            &proxy_subscriptions::url_aad(&id),
            storage_key,
        )?;
        sqlx::query("INSERT INTO redrouter_proxy_subscriptions (id, name, url_ciphertext, enabled, mode, rule_providers, update_interval_minutes, last_fetched_at, status, error, last_nodes, last_error_at, consecutive_failures, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(name.trim())
            .bind(&url)
            .bind(i64::from(enabled == Some(1)))
            .bind(if mode.as_deref() == Some("rule") { "rule" } else { "global" })
            .bind(rule_providers)
            // Legacy `Number(update_interval_minutes) || 60`.
            .bind(interval.filter(|minutes| *minutes != 0).unwrap_or(60))
            .bind(&last_fetched_at)
            .bind(status.filter(|status| !status.is_empty()).unwrap_or_else(|| "empty".to_owned()))
            .bind(&error)
            .bind(&last_nodes)
            .bind(&last_error_at)
            .bind(failures.unwrap_or(0))
            .bind(&created_at)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination proxy subscription")?;
        imported_subscriptions.insert(id);
        report.subscriptions += 1;
    }
    let mut imported = HashSet::new();
    for row in &proxies {
        let invalid = |_| "invalid legacy proxy";
        let id: String = row.try_get("id").map_err(invalid)?;
        let name: String = row.try_get("name").map_err(invalid)?;
        let kind: String = row.try_get("type").map_err(invalid)?;
        let host: String = row.try_get("host").map_err(invalid)?;
        let port: i64 = row.try_get("port").map_err(invalid)?;
        let region: Option<String> = row.try_get("region").map_err(invalid)?;
        let notes: Option<String> = row.try_get("notes").map_err(invalid)?;
        let status: Option<String> = row.try_get("status").map_err(invalid)?;
        let source: Option<String> = row.try_get("source").map_err(invalid)?;
        let family: Option<String> = row.try_get("family").map_err(invalid)?;
        let subscription: Option<String> = row.try_get("subscription_id").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        if !valid_text(&id, 128) || !valid_text(&name, 200) {
            return Err("invalid legacy proxy");
        }
        let kind = kind.trim().to_ascii_lowercase();
        if matches!(kind.as_str(), "vercel" | "deno" | "cloudflare") {
            return Err("legacy edge relay proxies are not supported");
        }
        if !proxy_registry::TYPES.contains(&kind.as_str()) {
            return Err("invalid legacy proxy type");
        }
        let source = source.unwrap_or_else(|| "manual".to_owned());
        if source == "wireguard-egress" {
            return Err("legacy WireGuard egress proxies are not supported");
        }
        let subscription = subscription.filter(|owner| !owner.is_empty());
        if subscription
            .as_ref()
            .is_some_and(|owner| !imported_subscriptions.contains(owner))
        {
            return Err("legacy proxy names a subscription the import does not have");
        }
        if !valid_text(&source, 64) {
            return Err("invalid legacy proxy source");
        }
        let family = family.unwrap_or_else(|| "auto".to_owned());
        if !proxy_registry::FAMILIES.contains(&family.as_str()) {
            return Err("invalid legacy proxy family");
        }
        let host = host.trim().to_owned();
        if !valid_text(&host, 255) || !(1..=65_535).contains(&port) {
            return Err("invalid legacy proxy address");
        }
        let status = status.unwrap_or_else(|| "active".to_owned());
        if !valid_text(&status, 64) || !valid_text(&created_at, 64) || !valid_text(&updated_at, 64)
        {
            return Err("invalid legacy proxy");
        }
        let username = credential(row.try_get("username").map_err(invalid)?, storage_key)?;
        let password = credential(row.try_get("password").map_err(invalid)?, storage_key)?;
        let seal = |value: &str, aad: String| -> Result<String, &'static str> {
            if value.is_empty() {
                Ok(String::new())
            } else {
                crate::control_plane::encrypt(value, &aad, storage_key)
            }
        };
        let username = seal(username.as_str(), proxy_registry::username_aad(&id))?;
        let password = seal(password.as_str(), proxy_registry::password_aad(&id))?;
        sqlx::query("INSERT INTO redrouter_proxy_registry (id, name, type, host, port, username_ciphertext, password_ciphertext, region, notes, status, source, family, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(name.trim())
            .bind(&kind)
            .bind(&host)
            .bind(port)
            .bind(&username)
            .bind(&password)
            .bind(region.filter(|value| !value.trim().is_empty()))
            .bind(notes.filter(|value| !value.trim().is_empty()))
            .bind(&status)
            .bind(&source)
            .bind(&family)
            .bind(&created_at)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination proxy")?;
        if let Some(owner) = &subscription {
            sqlx::query("INSERT INTO redrouter_proxy_subscription_members (proxy_id, subscription_id) VALUES (?, ?)")
                .bind(&id)
                .bind(owner)
                .execute(&mut *target)
                .await
                .map_err(|_| "cannot write destination proxy subscription member")?;
        }
        imported.insert(id);
        report.proxies += 1;
    }
    let mut members = HashSet::new();
    for row in &assignments {
        let invalid = |_| "invalid legacy proxy assignment";
        let proxy_id: String = row.try_get("proxy_id").map_err(invalid)?;
        let scope: String = row.try_get("scope").map_err(invalid)?;
        let scope_id: Option<String> = row.try_get("scope_id").map_err(invalid)?;
        let position: i64 = row.try_get("position").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        if !imported.contains(&proxy_id) {
            return Err("legacy proxy assignment names a proxy the import does not have");
        }
        let scope = proxy_registry::normalize_scope(&scope);
        let scope_id = if scope == "global" {
            GLOBAL_SCOPE_ID.to_owned()
        } else {
            match scope_id.map(|id| id.trim().to_owned()) {
                Some(id) if valid_text(&id, 256) => id,
                _ => return Err("legacy proxy assignment has no scope id"),
            }
        };
        if !valid_text(&created_at, 64) || !valid_text(&updated_at, 64) {
            return Err("invalid legacy proxy assignment");
        }
        // Several global rows (any scope id) form one pool; a proxy joins it once.
        if !members.insert((scope, scope_id.clone(), proxy_id.clone())) {
            continue;
        }
        sqlx::query("INSERT INTO redrouter_proxy_assignments (proxy_id, scope, scope_id, position, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&proxy_id)
            .bind(scope)
            .bind(&scope_id)
            .bind(position)
            .bind(&created_at)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination proxy assignment")?;
        report.assignments += 1;
        report.combo_assignments += usize::from(scope == "combo");
    }
    let mut rotation_scopes = HashSet::new();
    for row in &rotations {
        let invalid = |_| "invalid legacy proxy rotation";
        let scope: String = row.try_get("scope").map_err(invalid)?;
        let scope_id: Option<String> = row.try_get("scope_id").map_err(invalid)?;
        let strategy: Option<String> = row.try_get("strategy").map_err(invalid)?;
        let cursor: Option<i64> = row.try_get("cursor").map_err(invalid)?;
        let sticky: Option<i64> = row.try_get("sticky_window_minutes").map_err(invalid)?;
        let rotated_at: Option<String> = row.try_get("rotated_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        let scope = proxy_registry::normalize_scope(&scope);
        let scope_id = if scope == "global" {
            GLOBAL_SCOPE_ID.to_owned()
        } else {
            match scope_id.filter(|id| valid_text(id, 256)) {
                Some(id) => id,
                // A rotation row without a pool is inert.
                None => continue,
            }
        };
        if !valid_text(&updated_at, 64)
            || rotated_at.as_deref().is_some_and(|at| !valid_text(at, 64))
        {
            return Err("invalid legacy proxy rotation");
        }
        if !rotation_scopes.insert((scope, scope_id.clone())) {
            continue;
        }
        sqlx::query("INSERT INTO redrouter_proxy_scope_rotation (scope, scope_id, strategy, cursor, sticky_window_minutes, rotated_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)")
            .bind(scope)
            .bind(&scope_id)
            .bind(proxy_registry::normalize_strategy(strategy.as_deref().unwrap_or_default()))
            .bind(cursor.unwrap_or(0))
            // Legacy `Number(sticky_window_minutes) || 30`.
            .bind(sticky.filter(|minutes| *minutes != 0).unwrap_or(30))
            .bind(&rotated_at)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination proxy rotation")?;
        report.rotations += 1;
    }
    if report.disabled {
        sqlx::query(
            "INSERT INTO redrouter_proxy_settings (key, value) VALUES ('enabled', 'false')",
        )
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot write destination proxy setting")?;
    }
    if let Some(skip) = report.skip_recently_failed {
        sqlx::query(
            "INSERT INTO redrouter_proxy_settings (key, value) VALUES ('skip_recently_failed', ?)",
        )
        .bind(if skip { "true" } else { "false" })
        .execute(&mut *target)
        .await
        .map_err(|_| "cannot write destination proxy setting")?;
    }
    for account in &direct {
        sqlx::query("INSERT INTO redrouter_proxy_direct_accounts (account_id) VALUES (?)")
            .bind(account)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination direct account")?;
        report.direct_accounts += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit proxy registry import")?;
    Ok(report)
}
