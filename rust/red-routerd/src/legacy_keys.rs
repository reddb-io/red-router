//! Offline import of legacy client keys and supported access schedules.
//! Any policy we cannot faithfully translate makes the whole import fail.
use sha2::{Digest, Sha256};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::{collections::HashSet, path::Path};
use zeroize::Zeroizing;

const COLUMNS: &[&str] = &[
    "id",
    "name",
    "key",
    "machine_id",
    "created_at",
    "allowed_models",
    "model_access_mode",
    "blocked_models",
    "allowed_combos",
    "no_log",
    "allowed_connections",
    "auto_resolve",
    "is_active",
    "access_schedule",
    "max_requests_per_day",
    "max_requests_per_minute",
    "throttle_delay_ms",
    "max_sessions",
    "revoked_at",
    "expires_at",
    "last_used_at",
    "key_prefix",
    "ip_allowlist",
    "scopes",
    "rate_limits",
    "is_banned",
    "key_hash",
    "proxy_id",
    "allowed_endpoints",
    "allowed_quotas",
    "stream_default_mode",
    "cache_default_mode",
    "disable_non_public_models",
    "allow_usage_command",
    "usage_limit_enabled",
    "daily_usage_limit_usd",
    "weekly_usage_limit_usd",
    "chaos_mode_enabled",
    "compression_enabled",
    "allow_auto_combos",
    "catalog_scope",
    "tenant_id",
];

// Even disabled or unmatched rows are rejected: deleting a policy or changing
// a key later must not silently activate an incomplete migration.
const POLICY_TABLES: &[&str] = &[
    "domain_budgets",
    "budget_assignments",
    "api_key_context_sources",
    "model_combo_mappings",
];

const TOKEN_LIMIT_COLUMNS: &[&str] = &[
    "id",
    "api_key_id",
    "scope_type",
    "scope_value",
    "token_limit",
    "reset_interval",
    "reset_time",
    "enabled",
    "created_at",
    "updated_at",
];

#[derive(Debug, serde::Serialize)]
pub struct KeyImport {
    pub imported: u64,
    pub disabled: u64,
    pub source_enabled: u64,
}

/// Source and destination must be offline for cutover. Only current-schema keys
/// with supported schedules are accepted. Other restrictions still require a
/// faithful translation; quotas/history use the separate adoption pipeline.
pub async fn import(source: &Path, destination: &Path) -> Result<KeyImport, &'static str> {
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
    .map_err(|_| "cannot open legacy SQLite database read-only")?;
    sqlx::query("PRAGMA query_only = ON")
        .execute(&mut input)
        .await
        .map_err(|_| "cannot initialize legacy database")?;
    let mut output =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(destination))
            .await
            .map_err(|_| "cannot open destination SQLite database")?;
    let result = async {
    sqlx::query("PRAGMA busy_timeout = 5000")
        .execute(&mut output)
        .await
        .map_err(|_| "cannot initialize destination database")?;
    let mut snapshot = input
        .begin()
        .await
        .map_err(|_| "cannot start legacy snapshot")?;
    let mut target = output
        .begin()
        .await
        .map_err(|_| "cannot start key import")?;
    let result: Result<KeyImport, &'static str> = async {
        // A separate Rust database must not contain the legacy table. This also
        // prevents a hard link to the source from bypassing the path check.
        let legacy_in_destination: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='api_keys'")
            .fetch_one(&mut *target).await.map_err(|_| "cannot inspect destination schema")?;
        if legacy_in_destination != 0 { return Err("destination contains legacy tables; use a separate Rust database"); }
        let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('api_keys')")
            .fetch_all(&mut *snapshot).await.map_err(|_| "cannot inspect legacy key schema")?;
        if columns.len() != COLUMNS.len() || COLUMNS.iter().any(|column| !columns.iter().any(|found| found == column)) {
            return Err("unsupported legacy key schema; no keys imported");
        }
        for table in POLICY_TABLES {
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?")
                .bind(table).fetch_one(&mut *snapshot).await.map_err(|_| "cannot inspect legacy policy schema")?;
            if exists != 1 { return Err("legacy policy schema incomplete; no keys imported"); }
            let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM \"{table}\""))
                .fetch_one(&mut *snapshot).await.map_err(|_| "cannot inspect legacy policies")?;
            if count != 0 { return Err("legacy policy, quota or reservation requires migration; no keys imported"); }
        }
        // Key groups import as each key's group list (import_key_groups); a
        // schema without the group and permission tables must have no members.
        let group_tables: Vec<String> = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type='table' AND name IN ('key_groups','key_group_members','group_model_permissions')")
            .fetch_all(&mut *snapshot).await.map_err(|_| "cannot inspect legacy policy schema")?;
        if !group_tables.iter().any(|table| table == "key_group_members") { return Err("legacy policy schema incomplete; no keys imported"); }
        let key_groups = group_tables.len() == 3;
        if !key_groups {
            let members: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM key_group_members")
                .fetch_one(&mut *snapshot).await.map_err(|_| "cannot inspect legacy policies")?;
            if members != 0 { return Err("legacy policy, quota or reservation requires migration; no keys imported"); }
        }
        // Model token limits have a native adoption path. Refuse older or
        // unknown table shapes and provider/global scopes instead of silently
        // weakening their semantics. Imported keys still remain disabled until
        // `legacy-quota-adopt` copies limits and the active-window counters.
        let token_columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('api_key_token_limits')")
            .fetch_all(&mut *snapshot).await.map_err(|_| "cannot inspect legacy token limit schema")?;
        if token_columns.len() != TOKEN_LIMIT_COLUMNS.len()
            || TOKEN_LIMIT_COLUMNS.iter().any(|column| !token_columns.iter().any(|found| found == column))
        {
            return Err("unsupported legacy token limit schema; no keys imported");
        }
        let unsupported_token_limits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM api_key_token_limits WHERE scope_type <> 'model' OR enabled NOT IN (0,1) OR reset_interval NOT IN ('daily','weekly','monthly')")
            .fetch_one(&mut *snapshot).await.map_err(|_| "cannot inspect legacy token limits")?;
        if unsupported_token_limits != 0 {
            return Err("provider or global token limits require migration; no keys imported");
        }
        let settings: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM key_value WHERE (namespace='settings' AND ((key IN ('disabledModels','modelVisibilityAllowlist','modelVisibilityDenylist') AND COALESCE(trim(value),'') NOT IN ('[]','null')) OR (key='excludeTosAvoid' AND COALESCE(trim(value),'') NOT IN ('false','null')) OR (key='freeAccessPolicy' AND COALESCE(trim(value),'') NOT IN ('\"off\"','null'))))")
            .fetch_one(&mut *snapshot).await.map_err(|_| "cannot inspect legacy settings")?;
        if settings != 0 { return Err("legacy model policy requires migration; no keys imported"); }
        // Importing keys is a separate cutover step. Never enable access
        // before the destination enforces the source catalog restrictions.
        let visibility: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT key,value FROM key_value WHERE namespace='settings' AND key IN ('hidePaidModels','hideAutoCombos','blockedProviders')"
        ).fetch_all(&mut *snapshot).await.map_err(|_| "cannot inspect legacy catalog visibility")?;
        for (key, value) in visibility {
            let Some((native, required)) = crate::catalog_visibility::legacy(&key, value.as_deref().unwrap_or("null"))? else {
                continue;
            };
            let current: Option<String> = sqlx::query_scalar(
                "SELECT value_json FROM redrouter_control_global_settings WHERE setting_key=?"
            ).bind(native).fetch_optional(&mut *target).await.map_err(|_| "cannot verify destination catalog visibility")?;
            if current.as_deref().and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok()).as_ref() != Some(&required) {
                return Err("import legacy catalog visibility settings first; no keys imported");
            }
        }
        let prefer_claude: Option<String> = sqlx::query_scalar("SELECT value FROM key_value WHERE namespace='settings' AND key='preferClaudeCodeForUnprefixedClaudeModels'")
            .fetch_optional(&mut *snapshot).await.map_err(|_| "cannot inspect legacy Claude routing setting")?;
        let prefer_claude_code = match prefer_claude.as_deref() {
            Some("true") => true,
            Some("false") => false,
            None | Some("null") => std::env::var("OMNIROUTE_PREFER_CLAUDE_CODE_FOR_UNPREFIXED_CLAUDE_MODELS")
                .is_ok_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")),
            _ => return Err("invalid legacy Claude routing setting; no keys imported"),
        };
        for table in ["redrouter_control_client_keys", "redrouter_control_client_key_preferences", "redrouter_control_client_key_schedules", "redrouter_control_client_key_model_access", "redrouter_control_client_key_combo_access", "redrouter_control_client_key_catalog", "redrouter_control_client_key_limits", "redrouter_control_client_key_ownership", "redrouter_control_client_key_quotas", "redrouter_control_key_groups"] {
            let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM \"{table}\""))
                .fetch_one(&mut *target).await.map_err(|_| "destination key schema unavailable")?;
            if count != 0 { return Err("destination key tables must be empty; no keys imported"); }
        }
        let rows = sqlx::query("SELECT k.*, unixepoch(k.expires_at) AS __expiry, (SELECT value FROM key_value WHERE namespace='api_key_id_format' AND key=k.id) AS __format, (SELECT value FROM key_value WHERE namespace='api_key_usage_attributes' AND key=k.id) AS __attributes, (SELECT value FROM key_value WHERE namespace='api_key_tags' AND key=k.id) AS __tags FROM api_keys k ORDER BY k.id LIMIT 10001")
            .fetch_all(&mut *snapshot).await.map_err(|_| "cannot read legacy keys")?;
        if rows.len() > 10_000 { return Err("too many legacy keys; no keys imported"); }
        sqlx::query("CREATE TABLE IF NOT EXISTS redrouter_legacy_key_migration (key_id TEXT PRIMARY KEY, source_is_active BIGINT NOT NULL, source_is_banned BIGINT NOT NULL, source_revoked_at TEXT)")
            .execute(&mut *target).await.map_err(|_| "cannot initialize key migration state")?;
        let migration_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_legacy_key_migration")
            .fetch_one(&mut *target).await.map_err(|_| "cannot inspect key migration state")?;
        if migration_rows != 0 { return Err("destination key migration state must be empty; no keys imported"); }
        let mut hashes = HashSet::new();
        let mut source_enabled = 0u64;
        for row in &rows {
            let get = |name: &str| row.try_get::<Option<String>, _>(name).map_err(|_| "invalid legacy key");
            let number = |name: &str| row.try_get::<Option<i64>, _>(name).map_err(|_| "invalid legacy key");
            let id = get("id")?.ok_or("invalid legacy key")?;
            let label = get("name")?.ok_or("invalid legacy key")?;
            let tenant = get("tenant_id")?.ok_or("invalid legacy key")?;
            if !valid_id(&id) || !valid_id(&tenant) || label.trim().is_empty() || label.len() > 128 || label.chars().any(char::is_control) {
                return Err("invalid legacy key identity; no keys imported");
            }
            let tenant_enabled: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_control_tenants WHERE id=? AND enabled=1")
                .bind(&tenant).fetch_one(&mut *target).await.map_err(|_| "destination tenant schema unavailable")?;
            if tenant_enabled != 1 { return Err("legacy key tenant is unavailable; no keys imported"); }
            // no_log only kept request/response bodies out of the legacy call
            // and detail logs. The native gateway persists no payload for any
            // key, so the opt-out already holds; only a boolean is accepted.
            if !matches!(number("no_log")?, None | Some(0 | 1)) { return Err("invalid legacy key logging policy; no keys imported"); }
            // auto_resolve is stored and shown by the legacy dashboard, but no
            // legacy routing path reads the key's value; only a boolean imports.
            if !matches!(number("auto_resolve")?, None | Some(0 | 1)) { return Err("invalid legacy key resolution flag; no keys imported"); }
            // The active-session cap and throttle delay become the key's runtime
            // limits; the legacy throttle is applied up to five minutes.
            let limits = crate::client_key_limits::KeyRuntimeLimits {
                // Zero or negative means unlimited, as the legacy check does.
                max_sessions: match number("max_sessions")? {
                    None => 0,
                    Some(value) if value <= 0 => 0,
                    Some(value) => u32::try_from(value).ok().filter(|value| *value <= crate::client_key_limits::MAX_KEY_SESSIONS).ok_or("unsupported legacy session cap; no keys imported")?,
                },
                throttle_delay_ms: match number("throttle_delay_ms")? {
                    None => 0,
                    Some(value) => u64::try_from(value).unwrap_or(0).min(crate::client_key_limits::MAX_THROTTLE_DELAY_MS),
                },
                // Legacy cache_default_mode='bypass' opts the key out of the
                // response cache.
                response_cache_bypass: get("cache_default_mode")?.as_deref() == Some("bypass"),
                // Legacy compression_enabled=0 opts the key out of prompt
                // compression.
                compression_disabled: number("compression_enabled")? == Some(0),
                rate_windows: Vec::new(),
                daily_spend_limit_microusd: None,
                weekly_spend_limit_microusd: None,
                groups: Vec::new(),
                tags: Vec::new(),
                created_at: None,
            };
            if number("chaos_mode_enabled")?.unwrap_or(0) != 0 { return Err("legacy key policy is unsupported; no keys imported"); }
            let usage_limit_enabled = match number("usage_limit_enabled")?.unwrap_or(0) {
                0 => false,
                1 => true,
                _ => return Err("legacy key policy is unsupported; no keys imported"),
            };
            // Legacy request limits (fixed 60-second and one-day windows, used
            // while the key has no custom rate rules) become the native per-key
            // limits, whose sliding windows never admit more requests.
            let request_limit = |name: &str, max: i64| -> Result<i64, &'static str> {
                match number(name)? {
                    None => Ok(0),
                    Some(value) if (0..=max).contains(&value) => Ok(value),
                    Some(_) => Err("unsupported legacy request limit; no keys imported"),
                }
            };
            let max_rpm = request_limit("max_requests_per_minute", 10_000)?;
            let max_rpd = request_limit("max_requests_per_day", 10_000_000)?;
            // Custom rate rules replace those columns (legacy buildRateLimitRules).
            let (max_rpm, max_rpd, rate_windows) = import_rate_rules(get("rate_limits")?.as_deref())?
                .unwrap_or((max_rpm, max_rpd, Vec::new()));
            // Legacy getApiKeyUsageLimitStatus enforces the daily and weekly USD
            // limits only while usage_limit_enabled is set, and only a positive
            // amount is a limit (normalizeLimitUsd); those become the key's
            // spend windows (spend_windows). Otherwise they are stored and
            // never read on a request, so they import as nothing. The request
            // path passes neither allowed_connections nor a preferred provider
            // (validateKeyScheduleAndUsage), so the week is anchored on every
            // active connection there too and nothing else needs mapping.
            let spend_limit = |field: &str| -> Result<Option<u64>, &'static str> {
                let limit = row.try_get::<Option<f64>, _>(field).map_err(|_| "invalid legacy key")?;
                import_spend_limit(usage_limit_enabled, limit)
            };
            let groups = if key_groups { import_key_groups(&mut snapshot, &id).await? } else { Vec::new() };
            let limits = crate::client_key_limits::KeyRuntimeLimits {
                rate_windows,
                daily_spend_limit_microusd: spend_limit("daily_usage_limit_usd")?,
                weekly_spend_limit_microusd: spend_limit("weekly_usage_limit_usd")?,
                groups,
                // Legacy getApiKeyTags: a stored list that does not parse
                // reads as no tags.
                tags: get("__tags")?
                    .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                    .map(|tags| crate::client_key_limits::normalize_tags(tags.iter().map(String::as_str)))
                    .unwrap_or_default(),
                // The legacy timestamp is display metadata; it imports
                // verbatim when present.
                created_at: get("created_at")?.filter(|created| !created.is_empty()),
                ..limits
            };
            limits.validate().map_err(|_| "unsupported legacy key limits; no keys imported")?;
            let limits = limits.encode();
            // The prompt compression and response cache opt-outs are imported
            // above; anything other than 0 or 1 is refused.
            if !matches!(number("compression_enabled")?, Some(0 | 1)) {
                return Err("legacy key behavior is unsupported; no keys imported");
            }
            // The legacy router stores and returns ip_allowlist but never
            // enforces it (no request path reads it), so a valid list of
            // address strings imports without granting or removing access.
            if let Some(raw) = get("ip_allowlist")?.filter(|raw| !raw.trim().is_empty()) {
                let entries: Vec<String> = serde_json::from_str(&raw).map_err(|_| "invalid legacy key IP allowlist; no keys imported")?;
                if entries.len() > 1_000 || entries.iter().any(|entry| entry.is_empty() || entry.len() > 128 || entry.chars().any(char::is_control)) {
                    return Err("invalid legacy key IP allowlist; no keys imported");
                }
            }
            // A quota-exclusive key's pools import with the quota pools
            // (legacy_quota_pools); the list only has to be valid here.
            empty_list(get("allowed_quotas")?.as_deref())?;
            // The self-service and management scopes import; any other
            // legacy scope has no native client-key equivalent yet.
            let scopes = import_self_service_scopes(
                get("scopes")?.as_deref(),
                number("allow_usage_command")?.unwrap_or(0) != 0,
            )?;
            // stream_default_mode=json only changes the legacy stream default for
            // source formats other than Chat Completions, Messages and Responses,
            // where an omitted `stream` is already non-streaming unless SSE is
            // explicitly accepted. The native Gemini surface takes streaming from
            // the method in the URL, so both modes import with the same behavior.
            let allowed_endpoints = import_endpoint_grants(get("allowed_endpoints")?.as_deref())?;
            if !matches!(get("model_access_mode")?.as_deref(), Some("all" | "restricted")) || !matches!(get("stream_default_mode")?.as_deref(), Some("legacy" | "json")) || !matches!(get("cache_default_mode")?.as_deref(), Some("legacy" | "bypass")) {
                return Err("legacy key behavior is unsupported; no keys imported");
            }
            // The catalog scope and auto-combo listing shape what the key
            // lists in /v1/models (client_key_catalog).
            let catalog = crate::client_key_catalog::CatalogPolicy {
                catalog_scope: get("catalog_scope")?
                    .as_deref()
                    .and_then(crate::client_key_catalog::CatalogScope::parse_legacy)
                    .ok_or("unsupported legacy catalog scope; no keys imported")?,
                list_auto_combos: match number("allow_auto_combos")? {
                    Some(1) => true,
                    Some(0) => false,
                    _ => return Err("invalid legacy auto-combo listing flag; no keys imported"),
                },
                public_models_only: match number("disable_non_public_models")? {
                    None | Some(0) => false,
                    Some(1) => true,
                    _ => return Err("invalid legacy public-model restriction; no keys imported"),
                },
            }
            .encode();
            let raw_combos = get("allowed_combos")?;
            let allowed_connections = import_connection_grants(get("allowed_connections")?.as_deref())?;
            let allowed_models = import_model_patterns(get("allowed_models")?.as_deref())?;
            let blocked_models = import_model_patterns(get("blocked_models")?.as_deref())?;
            // Empty policies also retain the source semantics: adding patterns
            // later must not reinterpret '*' or turn inherited combo access into
            // an explicit grant that bypasses newly added model restrictions.
            let matching = crate::model_permissions::ModelMatching::Legacy { prefer_claude_code };
            let allowed_models = crate::model_permissions::encode(allowed_models, matching)?;
            let blocked_models = serde_json::to_string(&blocked_models).map_err(|_| "invalid legacy model patterns")?;
            if raw_combos.as_ref().is_some_and(|value| value.len() > 65_536) { return Err("legacy combo policy is too large"); }
            let combos: Option<Vec<String>> = match raw_combos.as_deref() {
                None => None,
                Some(value) => serde_json::from_str(value).map_err(|_| "invalid legacy combo grants")?,
            };
            // Null remains distinct from explicit all, including on initially
            // unrestricted keys. Future edits must retain the same target checks.
            if let Some(combos) = &combos { crate::policy::validate_combo_grants(combos)?; }
            let combos = serde_json::to_string(&combos).map_err(|_| "invalid legacy combo grants")?;
            let model_access_mode = get("model_access_mode")?.ok_or("invalid legacy model access mode")?;
            let schedule = import_schedule(get("access_schedule")?.as_deref())?;
            if get("proxy_id")?.is_some_and(|value| !value.trim().is_empty()) { return Err("legacy key policy is unsupported; no keys imported"); }
            if get("__attributes")?.is_some_and(|value| serde_json::from_str::<serde_json::Value>(&value).ok() != Some(serde_json::json!({}))) {
                return Err("legacy usage attributes require migration; no keys imported");
            }
            let format = get("__format")?.unwrap_or_else(|| "prefixed".to_owned());
            if !matches!(format.as_str(), "prefixed" | "flat") { return Err("invalid legacy key format"); }
            let active = number("is_active")?;
            let banned = number("is_banned")?;
            if !matches!(active, Some(0 | 1)) || !matches!(banned, Some(0 | 1)) { return Err("invalid legacy key status"); }
            let revoked = get("revoked_at")?;
            let enabled = active == Some(1) && banned == Some(0) && revoked.is_none();
            if enabled { source_enabled += 1; }
            let expiry = match get("expires_at")? {
                None => 0,
                Some(value) if value.trim().is_empty() => 0,
                Some(_) => row.try_get::<Option<i64>, _>("__expiry").map_err(|_| "invalid legacy expiry")?.filter(|value| *value > 0).ok_or("invalid legacy expiry")?,
            };
            let key = Zeroizing::new(get("key")?.ok_or("invalid legacy key")?);
            if !(16..=512).contains(&key.len()) { return Err("invalid legacy key credential"); }
            let hash = hex::encode(Sha256::digest(key.as_bytes()));
            if get("key_hash")?.is_some_and(|existing| !existing.is_empty() && existing != hash) || !hashes.insert(hash.clone()) {
                return Err("legacy key digest mismatch or duplicate; no keys imported");
            }
            sqlx::query("INSERT INTO redrouter_control_client_keys (id,label,key_hash,enabled,expiry_unix,scopes_json,allowed_endpoints_json,allowed_models_json,blocked_models_json,allowed_provider_ids_json,max_concurrent,max_rpm,max_rpd,revision) VALUES (?,?,?,?,?,?,?,?,?,?,0,?,?,1)")
                .bind(&id).bind(&label).bind(&hash).bind(0_i64).bind(expiry).bind(&scopes).bind(allowed_endpoints).bind(allowed_models).bind(blocked_models).bind(allowed_connections).bind(max_rpm).bind(max_rpd).execute(&mut *target).await.map_err(|_| "cannot write destination key")?;
            sqlx::query("INSERT INTO redrouter_legacy_key_migration (key_id,source_is_active,source_is_banned,source_revoked_at) VALUES (?,?,?,?)")
                .bind(&id).bind(active).bind(banned).bind(revoked).execute(&mut *target).await.map_err(|_| "cannot record source key status")?;
            sqlx::query("INSERT INTO redrouter_control_client_key_preferences (key_id,model_id_format,revision) VALUES (?,?,1)").bind(&id).bind(format).execute(&mut *target).await.map_err(|_| "cannot write key format")?;
            sqlx::query("INSERT INTO redrouter_control_client_key_combo_access (key_id,allowed_combos_json,revision) VALUES (?,?,1)").bind(&id).bind(combos).execute(&mut *target).await.map_err(|_| "cannot write key combo grants")?;
            sqlx::query("INSERT INTO redrouter_control_client_key_catalog (key_id,catalog_policy_json,revision) VALUES (?,?,1)").bind(&id).bind(&catalog).execute(&mut *target).await.map_err(|_| "cannot write key catalog policy")?;
            sqlx::query("INSERT INTO redrouter_control_client_key_limits (key_id,limits_json,revision) VALUES (?,?,1)").bind(&id).bind(&limits).execute(&mut *target).await.map_err(|_| "cannot write key runtime limits")?;
            sqlx::query("INSERT INTO redrouter_control_client_key_model_access (key_id,model_access_mode,revision) VALUES (?,?,1)").bind(&id).bind(model_access_mode).execute(&mut *target).await.map_err(|_| "cannot write key model access mode")?;
            sqlx::query("INSERT INTO redrouter_control_client_key_schedules (key_id,schedule_json,revision) VALUES (?,?,1)").bind(&id).bind(schedule).execute(&mut *target).await.map_err(|_| "cannot write key schedule")?;
            sqlx::query("INSERT INTO redrouter_control_client_key_ownership (key_id,tenant_id,created_by,revision) VALUES (?,?,'legacy-migration',1)").bind(&id).bind(&tenant).execute(&mut *target).await.map_err(|_| "cannot write key ownership")?;
            sqlx::query("INSERT INTO redrouter_control_client_key_quotas (key_id,max_tokens_per_minute,max_tokens_per_day,max_monthly_microusd,reservation_tokens,reservation_microusd,revision) VALUES (?,0,0,0,0,0,1)").bind(&id).execute(&mut *target).await.map_err(|_| "cannot write key quota")?;
        }
        if key_groups { import_group_entities(&mut snapshot, &mut target).await?; }
        Ok(KeyImport { imported: rows.len() as u64, disabled: rows.len() as u64, source_enabled })
    }.await;
    match result {
        Ok(report) => {
            snapshot
                .commit()
                .await
                .map_err(|_| "cannot finish legacy snapshot")?;
            target
                .commit()
                .await
                .map_err(|_| "cannot commit key import")?;
            Ok(report)
        }
        Err(error) => {
            let _ = target.rollback().await;
            let _ = snapshot.rollback().await;
            Err(error)
        }
    }
    }.await;
    let output_close = output.close().await;
    let input_close = input.close().await;
    if output_close.is_err() || input_close.is_err() {
        return Err("cannot close migration database");
    }
    result
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn import_model_patterns(raw: Option<&str>) -> Result<Vec<String>, &'static str> {
    if raw.is_some_and(|value| value.len() > 65_536) {
        return Err("legacy model policy is too large");
    }
    let patterns: Option<Vec<String>> = match raw.filter(|value| !value.trim().is_empty()) {
        Some(value) => serde_json::from_str(value).map_err(|_| "invalid legacy model patterns")?,
        None => None,
    };
    let patterns = patterns.unwrap_or_default();
    crate::model_permissions::ModelMatching::Legacy {
        prefer_claude_code: false,
    }
    .validate(&patterns)?;
    Ok(patterns)
}

fn import_connection_grants(raw: Option<&str>) -> Result<String, &'static str> {
    if raw.is_some_and(|value| value.len() > 65_536) {
        return Err("legacy provider connection grants are too large");
    }
    let grants: Option<Vec<String>> = match raw.filter(|value| !value.trim().is_empty()) {
        Some(value) => {
            serde_json::from_str(value).map_err(|_| "invalid legacy provider connection grants")?
        }
        None => None,
    };
    let grants = grants.unwrap_or_default();
    if grants.len() > 128 || grants.iter().any(|id| !valid_id(id)) {
        return Err("invalid legacy provider connection grants");
    }
    // Provider adoption preserves connection IDs. Keep even dangling grants:
    // dropping them could turn a restricted key into an unrestricted empty list.
    // These are connection IDs, never provider family names or wildcard scopes.
    serde_json::to_string(&grants).map_err(|_| "invalid legacy provider connection grants")
}

fn import_schedule(raw: Option<&str>) -> Result<String, &'static str> {
    let Some(raw) = raw.filter(|value| !value.trim().is_empty()) else {
        return Ok(String::new());
    };
    if raw.len() > 4096 {
        return Err("legacy access schedule is too large; no keys imported");
    }
    let schedule: Option<crate::policy::AccessScheduleConfig> = serde_json::from_str(raw)
        .map_err(|_| "invalid legacy access schedule; no keys imported")?;
    let Some(schedule) = schedule else {
        return Ok(String::new());
    };
    schedule.validate()?;
    serde_json::to_string(&schedule).map_err(|_| "cannot encode legacy access schedule")
}
/// Legacy endpoint categories as native grants. The native router gates
/// `chat`, `embeddings`, `images` and `rerank`; the legacy `models` category has no
/// native gate (listing stays available). A list that keeps no native
/// category cannot be expressed, since an empty native list allows all.
fn import_endpoint_grants(value: Option<&str>) -> Result<String, &'static str> {
    let categories = match value {
        None | Some("") => Vec::new(),
        Some(raw) => {
            serde_json::from_str::<Vec<String>>(raw).map_err(|_| "invalid legacy key policy")?
        }
    };
    if categories.len() > 20 {
        return Err("legacy key policy is unsupported; no keys imported");
    }
    let mut grants: Vec<String> = Vec::new();
    for category in &categories {
        match category.as_str() {
            "chat" | "embeddings" | "images" | "audio" | "moderations" | "rerank" | "video"
            | "music" | "files" | "batches" | "web-fetch" | "search" => {
                if !grants.contains(category) {
                    grants.push(category.clone());
                }
            }
            "models" => {}
            _ => return Err("legacy key policy is unsupported; no keys imported"),
        }
    }
    if !categories.is_empty() && grants.is_empty() {
        return Err("legacy key policy is unsupported; no keys imported");
    }
    serde_json::to_string(&grants).map_err(|_| "invalid legacy key policy")
}

/// A legacy daily or weekly USD limit as the key's spend limit in micro-USD,
/// or none when it is never enforced: the key's usage limits are off, or the
/// amount is not positive (legacy `normalizeLimitUsd` turns those into "no
/// limit").
fn import_spend_limit(enabled: bool, limit: Option<f64>) -> Result<Option<u64>, &'static str> {
    match limit.filter(|limit| enabled && *limit > 0.0) {
        None => Ok(None),
        Some(limit) => crate::spend_windows::limit_micros(limit)
            .map_err(|_| "unsupported legacy spending limit; no keys imported"),
    }
}

/// A legacy key's group memberships (`key_group_members`), active or not,
/// as its group list in the legacy lookup order (`ORDER BY g.name`). Only
/// active groups resolve and gate its models natively (`key_groups::resolve`),
/// as `getKeyGroupsForApiKey` reads only active groups; an inactive
/// membership is kept so reactivating the group restores it.
async fn import_key_groups(
    snapshot: &mut SqliteConnection,
    key: &str,
) -> Result<Vec<String>, &'static str> {
    sqlx::query_scalar("SELECT g.id FROM key_groups g INNER JOIN key_group_members m ON g.id = m.group_id WHERE m.key_id = ? ORDER BY g.name ASC, g.id ASC")
        .bind(key)
        .fetch_all(&mut *snapshot)
        .await
        .map_err(|_| "cannot read legacy key groups")
}

/// The legacy key groups and their model permissions as the native key
/// groups document (`key_groups` and `group_model_permissions`), which the
/// native gate applies like `checkKeyModelAccess`.
async fn import_group_entities(
    snapshot: &mut SqliteConnection,
    target: &mut SqliteConnection,
) -> Result<(), &'static str> {
    use crate::control_plane::key_groups::{AccessType, GroupPermission, KeyGroup};
    const INVALID: &str = "invalid legacy key groups; no keys imported";
    let rows = sqlx::query("SELECT id, name, COALESCE(description, '') AS description, is_active, COALESCE(created_at, '') AS created_at, COALESCE(updated_at, '') AS updated_at FROM key_groups ORDER BY name ASC, id ASC")
        .fetch_all(&mut *snapshot)
        .await
        .map_err(|_| "cannot read legacy key groups")?;
    let mut groups = Vec::with_capacity(rows.len());
    for row in rows {
        let text = |name: &str| row.try_get::<String, _>(name).map_err(|_| INVALID);
        groups.push(KeyGroup {
            id: text("id")?,
            name: text("name")?,
            description: text("description")?,
            is_active: row.try_get::<i64, _>("is_active").map_err(|_| INVALID)? == 1,
            created_at: text("created_at")?,
            updated_at: text("updated_at")?,
            permissions: Vec::new(),
        });
    }
    let permissions = sqlx::query("SELECT id, group_id, model_pattern, provider, access_type, COALESCE(created_at, '') AS created_at FROM group_model_permissions ORDER BY access_type ASC, model_pattern ASC, id ASC")
        .fetch_all(&mut *snapshot)
        .await
        .map_err(|_| "cannot read legacy key group permissions")?;
    for row in permissions {
        let text = |name: &str| row.try_get::<String, _>(name).map_err(|_| INVALID);
        let group = text("group_id")?;
        // The legacy foreign key cascades a deleted group's permissions.
        let Some(owner) = groups.iter_mut().find(|candidate| candidate.id == group) else {
            continue;
        };
        owner.permissions.push(GroupPermission {
            id: text("id")?,
            model_pattern: text("model_pattern")?,
            provider: row
                .try_get::<Option<String>, _>("provider")
                .map_err(|_| INVALID)?
                .filter(|provider| !provider.is_empty()),
            access_type: match text("access_type")?.as_str() {
                "allow" => AccessType::Allow,
                "deny" => AccessType::Deny,
                _ => return Err(INVALID),
            },
            created_at: text("created_at")?,
        });
    }
    if groups.is_empty() {
        return Ok(());
    }
    let document = crate::control_plane::key_groups::encode(groups).map_err(|_| INVALID)?;
    sqlx::query(
        "INSERT INTO redrouter_control_key_groups (id,config_json,revision) VALUES ('global',?,1)",
    )
    .bind(document)
    .execute(&mut *target)
    .await
    .map_err(|_| "cannot write key groups")?;
    Ok(())
}

/// A legacy key's custom rate rules (`{limit, window}` in seconds, fixed
/// windows) as native per-minute and per-day limits and the other windows as
/// custom rate windows, or `None` when it has none. Several rules on one
/// window keep the strictest; the native sliding windows never admit more
/// requests.
#[allow(clippy::type_complexity)]
fn import_rate_rules(
    value: Option<&str>,
) -> Result<Option<(i64, i64, Vec<crate::client_key_limits::RateWindow>)>, &'static str> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Rule {
        limit: i64,
        window: i64,
    }
    let rules: Vec<Rule> = match value.map(str::trim) {
        None | Some("" | "null") => return Ok(None),
        Some(raw) => serde_json::from_str(raw)
            .map_err(|_| "invalid legacy key rate rules; no keys imported")?,
    };
    if rules.is_empty() {
        return Ok(None);
    }
    let (mut rpm, mut rpd) = (0_i64, 0_i64);
    let mut windows: Vec<crate::client_key_limits::RateWindow> = Vec::new();
    for rule in rules {
        let (slot, max) = match rule.window {
            60 => (&mut rpm, 10_000),
            86_400 => (&mut rpd, 10_000_000),
            window => {
                let window = u64::try_from(window)
                    .ok()
                    .filter(|window| {
                        (1..=crate::client_key_limits::MAX_RATE_WINDOW_SECS).contains(window)
                    })
                    .ok_or("legacy key rate window requires migration; no keys imported")?;
                let limit = u32::try_from(rule.limit)
                    .ok()
                    .filter(|limit| {
                        (1..=crate::client_key_limits::MAX_RATE_WINDOW_LIMIT).contains(limit)
                    })
                    .ok_or("unsupported legacy request limit; no keys imported")?;
                match windows
                    .iter_mut()
                    .find(|existing| existing.window_secs == window)
                {
                    Some(existing) => existing.limit = existing.limit.min(limit),
                    None => windows.push(crate::client_key_limits::RateWindow {
                        window_secs: window,
                        limit,
                    }),
                }
                if windows.len() > crate::client_key_limits::MAX_RATE_WINDOWS {
                    return Err("legacy key rate window requires migration; no keys imported");
                }
                continue;
            }
        };
        if !(1..=max).contains(&rule.limit) {
            return Err("unsupported legacy request limit; no keys imported");
        }
        *slot = if *slot == 0 {
            rule.limit
        } else {
            (*slot).min(rule.limit)
        };
    }
    windows.sort_by_key(|window| window.window_secs);
    Ok(Some((rpm, rpd, windows)))
}

/// The legacy key scopes as native scopes JSON: the self-service scopes
/// (`self:usage`, `self:account-quota`), the management scopes
/// (`manage`, `admin`), the management MCP scopes (`mcp:connect`, the
/// per-tool scopes and their `*` and `read:*` wildcards) and the exclusive
/// session lease scope (`lease:exclusive`, with the allowed connections) have
/// native equivalents.
fn import_self_service_scopes(
    value: Option<&str>,
    usage_command: bool,
) -> Result<String, &'static str> {
    let scopes: Vec<String> = match value {
        None | Some("") => Vec::new(),
        Some(raw) => serde_json::from_str(raw).map_err(|_| "invalid legacy key policy")?,
    };
    if scopes.iter().any(|scope| {
        !crate::control_plane::mcp_server::is_key_scope(scope)
            && !matches!(
                scope.as_str(),
                crate::self_service::SELF_USAGE_SCOPE
                    | crate::self_service::SELF_ACCOUNT_QUOTA_SCOPE
                    | crate::self_service::MANAGE_SCOPE
                    | crate::self_service::ADMIN_SCOPE
                    | crate::control_plane::session_leases::LEASE_SCOPE
            )
    }) {
        return Err("legacy key policy is unsupported; no keys imported");
    }
    let mut unique = scopes;
    // Legacy allow_usage_command opts the key into the in-chat usage command.
    if usage_command {
        unique.push(crate::usage_command::USAGE_COMMAND_SCOPE.to_owned());
    }
    unique.sort();
    unique.dedup();
    serde_json::to_string(&unique).map_err(|_| "invalid legacy key policy")
}

fn empty_list(value: Option<&str>) -> Result<bool, &'static str> {
    match value {
        None | Some("") => Ok(true),
        Some(raw) => serde_json::from_str::<Vec<String>>(raw)
            .map(|list| list.is_empty())
            .map_err(|_| "invalid legacy key policy"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforced_spend_limits_import_and_dormant_ones_import_as_nothing() {
        assert_eq!(import_spend_limit(false, Some(5.0)), Ok(None));
        assert_eq!(import_spend_limit(true, None), Ok(None));
        assert_eq!(import_spend_limit(true, Some(0.0)), Ok(None));
        assert_eq!(import_spend_limit(true, Some(-1.0)), Ok(None));
        assert_eq!(import_spend_limit(true, Some(0.01)), Ok(Some(10_000)));
        assert_eq!(import_spend_limit(true, Some(25.5)), Ok(Some(25_500_000)));
        assert!(import_spend_limit(true, Some(f64::INFINITY)).is_err());
        assert!(import_spend_limit(true, Some(2_000_000.0)).is_err());
    }

    #[test]
    fn custom_rate_rules_map_to_native_minute_and_day_limits() {
        assert_eq!(import_rate_rules(None), Ok(None));
        assert_eq!(import_rate_rules(Some(" null ")), Ok(None));
        assert_eq!(import_rate_rules(Some("[]")), Ok(None));
        assert_eq!(
            import_rate_rules(Some(r#"[{"limit":9,"window":60},{"limit":4,"window":60}]"#)),
            Ok(Some((4, 0, Vec::new())))
        );
        assert_eq!(
            import_rate_rules(Some(r#"[{"limit":700,"window":86400}]"#)),
            Ok(Some((0, 700, Vec::new())))
        );
        // Other windows become custom rate windows, the strictest per window.
        let window =
            |window_secs, limit| crate::client_key_limits::RateWindow { window_secs, limit };
        assert_eq!(
            import_rate_rules(Some(
                r#"[{"limit":10,"window":3600},{"limit":50,"window":10},{"limit":8,"window":3600}]"#
            )),
            Ok(Some((0, 0, vec![window(10, 50), window(3600, 8)])))
        );
        assert_eq!(
            import_rate_rules(Some(r#"[{"limit":10,"window":0}]"#)),
            Err("legacy key rate window requires migration; no keys imported")
        );
        assert_eq!(
            import_rate_rules(Some(r#"[{"limit":0,"window":60}]"#)),
            Err("unsupported legacy request limit; no keys imported")
        );
        assert!(import_rate_rules(Some(r#"[{"limit":1}]"#)).is_err());
    }
}
