//! Offline staging and adoption of legacy provider accounts. Unsupported
//! routing metadata is intentionally refused rather than silently discarded.
use crate::storage::StoredProviderNode;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;
use zeroize::Zeroizing;

pub(crate) mod keyless;

/// The native terminal availability status (the HTTP status the Rust
/// availability record keeps) for a terminal legacy `test_status`; transient
/// health states import with fresh availability.
fn terminal_status_code(status: Option<&str>) -> Result<Option<i64>, &'static str> {
    match status.map(str::trim) {
        None
        | Some(
            "" | "untested" | "success" | "active" | "unknown" | "unavailable" | "degraded"
            | "error" | "refreshing",
        ) => Ok(None),
        Some("expired") => Ok(Some(401)),
        Some("credits_exhausted") => Ok(Some(402)),
        Some("banned" | "deactivated") => Ok(Some(403)),
        Some(_) => Err("legacy provider health requires migration"),
    }
}

/// A legacy connection's `global_priority` is validated and dropped: the
/// legacy dashboard shows it as an "auto priority" badge, but no legacy
/// routing, selection or fallback path ever reads it (account order comes
/// from `priority`, which imports).
fn legacy_global_priority(value: Option<i64>) -> Result<(), &'static str> {
    match value {
        None | Some(0) => Ok(()),
        Some(priority) if (1..=100_000).contains(&priority) => Ok(()),
        Some(_) => Err("invalid legacy provider global priority"),
    }
}

/// A legacy connection's `max_concurrent`: zero or unset means no cap.
fn legacy_concurrency(value: Option<i64>) -> Result<Option<u32>, &'static str> {
    match value {
        None | Some(0) => Ok(None),
        Some(cap) => u32::try_from(cap)
            .ok()
            .filter(|cap| (1..=crate::storage::MAX_PROVIDER_CONCURRENCY).contains(cap))
            .map(Some)
            .ok_or("unsupported legacy provider concurrency"),
    }
}

/// A legacy connection's `healthCheckInterval` (legacy `getConnIntervalMs`):
/// 0 or less never probes the account, a positive value is its cadence in
/// minutes (the legacy API caps it at a day).
fn legacy_health_check_interval(minutes: i64) -> Result<Option<u32>, &'static str> {
    if minutes <= 0 {
        return Ok(Some(0));
    }
    u32::try_from(minutes)
        .ok()
        .filter(|minutes| *minutes <= crate::storage::MAX_PROVIDER_HEALTH_INTERVAL_MINUTES)
        .map(Some)
        .ok_or("unsupported legacy provider health check interval")
}

/// A legacy connection's `group` (legacy `data.group || null`) as the
/// account's group label.
fn legacy_group(value: Option<&str>) -> Result<Option<String>, &'static str> {
    match value.filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some(group) => {
            crate::control_plane::provider_groups::validate_group(group)
                .map_err(|_| "invalid legacy provider group")?;
            Ok(Some(group.to_owned()))
        }
    }
}

async fn record_imported_group(
    db: &mut SqliteConnection,
    id: &str,
    tenant: &str,
    group: Option<&str>,
) -> Result<(), &'static str> {
    let Some(group) = group else {
        return Ok(());
    };
    sqlx::query(crate::control_plane::provider_groups::CREATE)
        .execute(&mut *db)
        .await
        .map_err(|_| "cannot write provider group")?;
    sqlx::query("INSERT INTO redrouter_provider_groups (provider_id, tenant_id, group_name) VALUES (?, ?, ?)")
        .bind(id)
        .bind(tenant)
        .bind(group)
        .execute(&mut *db)
        .await
        .map_err(|_| "cannot write provider group")?;
    Ok(())
}

async fn record_imported_health_interval(
    db: &mut SqliteConnection,
    id: &str,
    minutes: Option<u32>,
) -> Result<(), &'static str> {
    let Some(minutes) = minutes else {
        return Ok(());
    };
    sqlx::query("INSERT INTO redrouter_control_provider_health_intervals (record_id,provider_id,interval_minutes,revision) VALUES (?,?,?,1)")
        .bind(format!("{id}:1"))
        .bind(id)
        .bind(i64::from(minutes))
        .execute(&mut *db)
        .await
        .map_err(|_| "cannot write provider health interval")?;
    Ok(())
}

/// Write an imported connection's concurrency cap for its first revision.
/// Legacy `rateLimitProtection` and `rateLimitOverrides` of a connection as
/// its native request queue policy, none when neither is set. Only positive
/// overrides count (legacy `resolveOverride`). An `executionMaxWaitMs` is
/// inert on the request path: the legacy limiter raises the backstop to the
/// upstream timeout, which the executor call already enforces.
fn legacy_queue_policy(
    protection: bool,
    overrides: Option<&str>,
) -> Result<Option<crate::request_queue::ConnectionQueuePolicy>, &'static str> {
    let record = match overrides.map(str::trim) {
        None | Some("" | "null" | "{}" | "[]") => serde_json::Map::new(),
        Some(text) => match serde_json::from_str::<serde_json::Value>(text) {
            Ok(serde_json::Value::Object(record)) => record,
            _ => return Err("invalid legacy provider rate limit overrides"),
        },
    };
    let positive = |name: &str| {
        record
            .get(name)
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 1.0)
            .map(|value| value.floor() as u64)
    };
    let policy = crate::request_queue::ConnectionQueuePolicy {
        protection,
        requests_per_minute: positive("rpm").map(|rpm| u32::try_from(rpm).unwrap_or(u32::MAX)),
        min_time_between_requests_ms: positive("minTime"),
        concurrent_requests: positive("maxConcurrent")
            .map(|count| u32::try_from(count).unwrap_or(u32::MAX)),
        max_wait_ms: positive("maxWaitMs"),
    };
    if !policy.valid() {
        return Err("invalid legacy provider rate limit overrides");
    }
    Ok((policy != crate::request_queue::ConnectionQueuePolicy::default()).then_some(policy))
}

/// Merge a connection's queue policy into the destination's global
/// `request_queue_connections` setting.
async fn record_imported_queue_policy(
    db: &mut SqliteConnection,
    id: &str,
    policy: Option<crate::request_queue::ConnectionQueuePolicy>,
) -> Result<(), &'static str> {
    let Some(policy) = policy else {
        return Ok(());
    };
    let key = crate::global_settings::REQUEST_QUEUE_CONNECTIONS;
    let stored: Option<(String, i64)> = sqlx::query_as(
        "SELECT value_json,revision FROM redrouter_control_global_settings WHERE setting_key=?",
    )
    .bind(key)
    .fetch_optional(&mut *db)
    .await
    .map_err(|_| "cannot read destination request queue policies")?;
    let (mut policies, revision) = match stored {
        Some((json, revision)) => (
            serde_json::from_str::<
                std::collections::BTreeMap<String, crate::request_queue::ConnectionQueuePolicy>,
            >(&json)
            .map_err(|_| "invalid destination request queue policies")?,
            revision,
        ),
        None => (std::collections::BTreeMap::new(), 0),
    };
    policies.insert(id.to_owned(), policy);
    let value = crate::global_settings::validate(
        key,
        serde_json::to_value(&policies).map_err(|_| "invalid request queue policies")?,
    )?;
    sqlx::query("INSERT INTO redrouter_control_global_settings (setting_key,value_json,revision) VALUES (?,?,?) ON CONFLICT(setting_key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision")
        .bind(key)
        .bind(serde_json::to_string(&value).map_err(|_| "invalid request queue policies")?)
        .bind(revision + 1)
        .execute(&mut *db)
        .await
        .map_err(|_| "cannot write request queue policies")?;
    Ok(())
}

/// Add an imported provider to the native model auto-sync list (legacy
/// per-connection `autoSync`).
async fn record_model_auto_sync(db: &mut SqliteConnection, id: &str) -> Result<(), &'static str> {
    let key = crate::global_settings::MODEL_AUTO_SYNC_PROVIDERS;
    let stored: Option<(String, i64)> = sqlx::query_as(
        "SELECT value_json,revision FROM redrouter_control_global_settings WHERE setting_key=?",
    )
    .bind(key)
    .fetch_optional(&mut *db)
    .await
    .map_err(|_| "cannot read destination model auto-sync providers")?;
    let (mut ids, revision) = match stored {
        Some((json, revision)) => (
            serde_json::from_str::<Vec<String>>(&json)
                .map_err(|_| "invalid destination model auto-sync providers")?,
            revision,
        ),
        None => (Vec::new(), 0),
    };
    if !ids.iter().any(|existing| existing == id) {
        ids.push(id.to_owned());
    }
    let value = crate::global_settings::validate(
        key,
        serde_json::to_value(&ids).map_err(|_| "invalid model auto-sync providers")?,
    )?;
    sqlx::query("INSERT INTO redrouter_control_global_settings (setting_key,value_json,revision) VALUES (?,?,?) ON CONFLICT(setting_key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision")
        .bind(key)
        .bind(serde_json::to_string(&value).map_err(|_| "invalid model auto-sync providers")?)
        .bind(revision + 1)
        .execute(&mut *db)
        .await
        .map_err(|_| "cannot write model auto-sync providers")?;
    Ok(())
}

async fn record_imported_concurrency(
    db: &mut SqliteConnection,
    id: &str,
    max_concurrent: Option<u32>,
) -> Result<(), &'static str> {
    let Some(cap) = max_concurrent else {
        return Ok(());
    };
    sqlx::query("INSERT INTO redrouter_control_provider_concurrency (record_id,provider_id,max_concurrent,revision) VALUES (?,?,?,1)")
        .bind(format!("{id}:1"))
        .bind(id)
        .bind(i64::from(cap))
        .execute(&mut *db)
        .await
        .map_err(|_| "cannot write provider concurrency")?;
    Ok(())
}

/// A legacy `rate_limited_until` still ahead of `now_ms`, as epoch
/// milliseconds. A past or unparseable value is cleared, as the legacy
/// startup sweep (`clearStaleCrashCooldowns`) does; a future one is kept,
/// since it can be a multi-day quota cooldown.
fn pending_cooldown_ms(value: Option<&str>, now_ms: i64) -> Option<i64> {
    let parsed = time::OffsetDateTime::parse(
        value?.trim(),
        &time::format_description::well_known::Rfc3339,
    )
    .ok()?;
    let until = i64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).ok()?;
    (until > now_ms).then_some(until)
}

fn unix_now_ms() -> Result<i64, &'static str> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .ok_or("invalid system clock")
}

/// Carry a connection's legacy health over as its native availability: a
/// terminal state, which only an operator reset clears, or else a pending
/// cooldown with the legacy backoff level.
async fn record_imported_availability(
    db: &mut SqliteConnection,
    id: &str,
    terminal: Option<i64>,
    cooldown_until_ms: Option<i64>,
    backoff_level: i64,
) -> Result<(), &'static str> {
    let (until, backoff, status) = match (terminal, cooldown_until_ms) {
        (Some(status), _) => (i64::MAX, 1, status),
        (None, Some(until)) => (until, backoff_level.clamp(1, 16), 429),
        (None, None) => return Ok(()),
    };
    sqlx::query("CREATE TABLE IF NOT EXISTS redrouter_provider_availability (provider_id TEXT PRIMARY KEY, cooldown_until_unix_ms BIGINT NOT NULL, backoff_level BIGINT NOT NULL, last_status BIGINT NOT NULL, model_lockouts_json TEXT NOT NULL, revision BIGINT NOT NULL)")
        .execute(&mut *db)
        .await
        .map_err(|_| "cannot initialize provider availability")?;
    sqlx::query("INSERT INTO redrouter_provider_availability (provider_id,cooldown_until_unix_ms,backoff_level,last_status,model_lockouts_json,revision) VALUES (?,?,?,?,'[]',1)")
        .bind(id)
        .bind(until)
        .bind(backoff)
        .bind(status)
        .execute(&mut *db)
        .await
        .map_err(|_| "cannot write provider availability")?;
    Ok(())
}

fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

pub(crate) fn legacy_node_type(id: &str) -> &str {
    let Some((prefix, suffix)) = id.rsplit_once('-') else {
        return id;
    };
    if suffix.len() != 12 || !suffix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return id;
    }
    let Some((prefix, group)) = prefix.rsplit_once('-') else {
        return id;
    };
    if group.len() != 4 || !group.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return id;
    }
    let Some((prefix, group)) = prefix.rsplit_once('-') else {
        return id;
    };
    if group.len() != 4 || !group.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return id;
    }
    let Some((prefix, group)) = prefix.rsplit_once('-') else {
        return id;
    };
    if group.len() != 4 || !group.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return id;
    }
    let Some((prefix, group)) = prefix.rsplit_once('-') else {
        return id;
    };
    if group.len() == 8 && group.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        prefix
    } else {
        id
    }
}

async fn compatible_node(
    target: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    legacy_provider: &str,
    tenant: &str,
) -> Result<StoredProviderNode, &'static str> {
    let rows = sqlx::query_scalar::<_, String>(
        "SELECT config_json FROM redrouter_control_provider_nodes ORDER BY id",
    )
    .fetch_all(&mut **target)
    .await
    .map_err(|_| "destination provider definition schema unavailable")?;
    let mut candidates = Vec::new();
    for document in rows {
        let node: StoredProviderNode = serde_json::from_str(&document)
            .map_err(|_| "invalid destination provider definition")?;
        if node.tenant_id == tenant
            && (node.id == legacy_provider || legacy_node_type(&node.id) == legacy_provider)
        {
            candidates.push(node);
        }
    }
    if let Some(exact) = candidates.iter().find(|node| node.id == legacy_provider) {
        return Ok((*exact).clone());
    }
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err("legacy provider transport is unsupported"),
        _ => Err("legacy provider definition is ambiguous"),
    }
}

#[derive(serde::Serialize)]
pub struct ProviderImport {
    pub imported: u64,
    pub enabled: bool,
    pub source_enabled: bool,
}

#[derive(Default, serde::Serialize)]
pub struct ProviderStage {
    pub staged: u64,
    /// Native accounts created disabled, separate from the encrypted archive.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keyless_disabled: Vec<String>,
    #[serde(skip_serializing_if = "KeylessReview::is_empty")]
    pub keyless_review: KeylessReview,
}

#[derive(Default, serde::Serialize)]
pub struct KeylessReview {
    /// Successful calls whose API key can no longer be linked to a tenant.
    pub unassigned_speech_calls: i64,
    /// Candidate tenant/provider pairs already covered by explicit connections.
    pub skipped_source: u64,
    pub skipped_destination: u64,
}

impl KeylessReview {
    pub(crate) fn is_empty(&self) -> bool {
        self.unassigned_speech_calls == 0
            && self.skipped_source == 0
            && self.skipped_destination == 0
    }
}

/// Convert a staged Codex OAuth record into Rust-owned encrypted credentials.
/// It remains disabled, does not refresh tokens, and refuses routing settings
/// that have not yet been translated.
pub async fn adopt_codex(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "codex").await
}

/// Convert a staged Antigravity OAuth record without refreshing credentials.
pub async fn adopt_antigravity(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "agy").await
}

/// Convert a staged Claude Code OAuth record while preserving its persisted
/// device and account identity. The connection remains disabled until the
/// operator verifies it and explicitly enables it.
pub async fn adopt_claude(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "claude").await
}

/// Preserve a staged xAI OAuth session without contacting the provider.
pub async fn adopt_xai(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "xai-oauth").await
}

/// Preserve a staged Openference OAuth session without contacting the provider.
pub async fn adopt_openference(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "openference").await
}

/// Preserve a staged Cline (cline.bot) OAuth session without contacting the provider.
pub async fn adopt_cline(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "cline").await
}

/// Preserve a staged Kiro (Amazon Q Developer / CodeWhisperer) OAuth session,
/// or a long-lived Kiro API key login, without contacting the provider.
pub async fn adopt_kiro(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "kiro").await
}

/// Preserve a staged Cursor IDE session (provider `cursor`) or Cursor user API
/// key (`cursor-api`, `crsr_…`) without contacting the provider.
pub async fn adopt_cursor(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "cursor").await
}

/// Preserve a staged Tencent CodeBuddy CN (`codebuddy-cn`, alias `cbcn`) device
/// session without contacting the provider.
pub async fn adopt_codebuddy_cn(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "codebuddy-cn").await
}

/// Preserve a staged CodeBuddy international (`codebuddy-intl`, alias `cbai`)
/// device session without contacting the provider.
pub async fn adopt_codebuddy_intl(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "codebuddy-intl").await
}

/// Preserve a staged Muse Code (Meta) device login, whose `dca:` device token
/// remints the inference key, or a pasted META_API_KEY, without contacting
/// the provider.
pub async fn adopt_muse_code(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "muse-code").await
}

/// Preserve a staged Kimi Coding OAuth session (provider `kimi-coding`) or
/// Kimi Coding API key (`kimi-coding-apikey`) without contacting the provider.
pub async fn adopt_kimi_coding(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "kimi-coding").await
}

/// Preserve a staged GitLab Duo OAuth session (provider `gitlab-duo`) or GitLab
/// personal access token (`gitlab`) without contacting the instance.
pub async fn adopt_gitlab_duo(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "gitlab-duo").await
}

/// Preserve a staged global Qoder account (a DashScope key, or a browser OAuth
/// login that carries one) without contacting the provider.
pub async fn adopt_qoder(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "qoder").await
}

/// Preserve a staged Qoder China account (provider `qoder-cn`/`qdcn`: a device
/// login, a job token or a personal access token) without contacting the provider.
pub async fn adopt_qoder_cn(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "qoder-cn").await
}

/// Adopt GitHub sessions only when the GitHub token can refresh Copilot directly.
/// Adopt a staged Vertex AI connection (`vertex` or `vertex-partner`, an
/// API key connection holding a service-account key file) without
/// contacting Google: the key file becomes the refresh credential and the
/// first bearer is minted at the first refresh.
pub async fn adopt_vertex(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "vertex").await
}

pub async fn adopt_github(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
) -> Result<ProviderImport, &'static str> {
    adopt_oauth(destination, id, storage_key, legacy_key, "github").await
}

async fn adopt_oauth(
    destination: &Path,
    id: &str,
    storage_key: &str,
    legacy_key: &str,
    provider: &str,
) -> Result<ProviderImport, &'static str> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err("invalid provider identifier");
    }
    if !(16..=512).contains(&storage_key.len()) || !(16..=512).contains(&legacy_key.len()) {
        return Err("invalid storage encryption key");
    }
    let path =
        std::fs::canonicalize(destination).map_err(|_| "destination database does not exist")?;
    let mut db = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path))
        .await
        .map_err(|_| "cannot open destination database")?;
    sqlx::query("PRAGMA busy_timeout = 5000")
        .execute(&mut db)
        .await
        .map_err(|_| "cannot initialize destination database")?;
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut db)
        .await
        .map_err(|_| "cannot start OAuth adoption")?;
    let result: Result<ProviderImport, &'static str> = async {
        let ciphertext: String = sqlx::query_scalar("SELECT encrypted_record FROM redrouter_legacy_provider_records WHERE provider_id=?")
            .bind(id).fetch_optional(&mut db).await.map_err(|_| "staged provider unavailable")?.ok_or("staged provider unavailable")?;
        let plaintext = crate::control_plane::decrypt(&ciphertext, &format!("legacy-provider-stage:{id}"), storage_key)?;
        let record: serde_json::Value = serde_json::from_str(&plaintext).map_err(|_| "invalid staged provider")?;
        let object = record.as_object().ok_or("invalid staged provider")?;
        let text = |name: &str| -> Result<Option<&str>, &'static str> {
            match object.get(name) { Some(serde_json::Value::Null) => Ok(None), Some(serde_json::Value::String(value)) => Ok(Some(value)), _ => Err("unsupported staged provider schema") }
        };
        // The legacy IDE profile is stored as provider `antigravity` and the CLI profile as `agy`;
        // both adopt as the one native `agy` provider and differ by the session client profile.
        let staged_provider = text("provider")?;
        // A Cursor user API key connection is the legacy `cursor-api` provider.
        let cursor_api_key = provider == "cursor" && staged_provider == Some("cursor-api");
        // A Vertex connection (legacy `vertex` or `vertex-partner`) is an API key
        // connection whose key is a service-account key file.
        let vertex = provider == "vertex";
        // A Qoder account authenticates with its key or token and never refreshes natively.
        let qoder_family = matches!(provider, "qoder" | "qoder-cn");
        // A GitLab personal access token connection is the legacy `gitlab` provider.
        let gitlab_pat = provider == "gitlab-duo" && staged_provider == Some("gitlab");
        // A Kimi Coding API key connection is the legacy `kimi-coding-apikey` provider.
        let kimi_api_key = provider == "kimi-coding" && staged_provider == Some(crate::kimi_coding::API_KEY_PROVIDER);
        let provider_matches = staged_provider == Some(provider) || (provider == "agy" && staged_provider == Some("antigravity")) || cursor_api_key || kimi_api_key || gitlab_pat || (provider == "qoder-cn" && staged_provider == Some("qdcn")) || (vertex && staged_provider == Some("vertex-partner"));
        let ide_profile = provider == "agy" && staged_provider == Some("antigravity");
        // A Kiro API key login (legacy /api/oauth/kiro/api-key) is stored as an API key
        // connection, or as an OAuth one by older imports, with authMethod "api_key".
        let kiro_api_key = provider == "kiro"
            && text("provider_specific_data")?
                .and_then(|data| serde_json::from_str::<serde_json::Value>(data).ok())
                .is_some_and(|data| data.get("authMethod").and_then(serde_json::Value::as_str) == Some("api_key"));
        // A Muse Code connection is a device login (oauth) or a pasted META_API_KEY (apikey).
        let muse_api_key = provider == "muse-code" && text("auth_type")? == Some("apikey");
        let auth_type_matches = if cursor_api_key || kimi_api_key || gitlab_pat || vertex { text("auth_type")? == Some("apikey") } else if qoder_family { matches!(text("auth_type")?, Some("oauth" | "apikey")) } else { text("auth_type")? == Some("oauth") || (kiro_api_key && text("auth_type")? == Some("apikey")) || muse_api_key };
        if text("id")? != Some(id) || !provider_matches || !auth_type_matches { return Err("staged provider is not the expected OAuth session"); }
        let active = match object.get("is_active").and_then(serde_json::Value::as_i64) { Some(0) => false, Some(1) => true, _ => return Err("invalid staged provider status") };
        let priority = match object.get("priority") {
            Some(serde_json::Value::Null) => 0,
            Some(value) => value.as_i64().filter(|value| crate::control_plane::valid_provider_priority(*value)).ok_or("invalid legacy provider priority")?,
            None => return Err("unsupported staged provider schema"),
        };
        legacy_global_priority(match object.get("global_priority") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(value.as_i64().ok_or("invalid legacy provider global priority")?),
        })?;
        // proxy_enabled = 0 imports as a direct account with the proxy
        // registry (`legacy_proxy_registry`). A per-key proxy has no native
        // equivalent.
        match object.get("per_key_proxy_enabled") { None | Some(serde_json::Value::Null) => {}, Some(value) if value.as_i64() == Some(0) => {}, _ => return Err("legacy provider policy requires migration") }
        match object.get("proxy_enabled") { None | Some(serde_json::Value::Null) => {}, Some(value) if matches!(value.as_i64(), Some(0 | 1)) => {}, _ => return Err("invalid legacy provider proxy setting") }
        // Request queue protection imports onto the connection queue policy.
        let rate_limit_protection = match object.get("rate_limit_protection") {
            Some(serde_json::Value::Null) => false,
            Some(value) => value.as_i64().ok_or("legacy provider policy requires migration")? != 0,
            None => return Err("legacy provider policy requires migration"),
        };
        let max_concurrent = legacy_concurrency(match object.get("max_concurrent") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(value.as_i64().ok_or("invalid legacy provider concurrency")?),
        })?;
        let health_check_interval = match object.get("health_check_interval") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => legacy_health_check_interval(value.as_i64().ok_or("invalid legacy provider health check interval")?)?,
        };
        // The backoff level and a pending cooldown are runtime health; a
        // future cooldown carries over (see pending_cooldown_ms).
        let backoff_level = match object.get("backoff_level") {
            None | Some(serde_json::Value::Null) => 0,
            Some(value) => value.as_i64().filter(|level| *level >= 0).ok_or("invalid legacy provider backoff")?,
        };
        let cooldown_until = pending_cooldown_ms(text("rate_limited_until")?, unix_now_ms()?);
        if text("quota_window_thresholds_json")?.is_some_and(|value| !matches!(value.trim(), "" | "null" | "{}" | "[]")) { return Err("legacy provider policy requires migration"); }
        let queue_policy = legacy_queue_policy(rate_limit_protection, text("rate_limit_overrides_json")?)?;
        let default_model = text("default_model")?.filter(|value| !value.is_empty());
        if default_model.is_some_and(|value| !crate::control_plane::model_aliases::valid_model_name(value)) { return Err("invalid legacy provider default model"); }
        // A transient cooldown (rate_limited_until) and the last error's
        // diagnostics are runtime health, not configuration: the adopted
        // connection starts with fresh availability state.
        if !kiro_api_key && !cursor_api_key && !qoder_family && !gitlab_pat && !kimi_api_key && !muse_api_key && !vertex && text("api_key")?.is_some_and(|value| !value.trim().is_empty()) { return Err("legacy provider configuration requires migration"); }
        // The account group is a label with no routing effect (provider_groups).
        let group = legacy_group(text("group")?)?;
        let terminal = terminal_status_code(text("test_status")?)?;
        let tenant = text("tenant_id")?.ok_or("legacy provider tenant is missing")?;
        let tenant_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_control_tenants WHERE id=? AND enabled=1").bind(tenant).fetch_one(&mut db).await.map_err(|_| "destination tenant unavailable")?;
        if tenant_exists != 1 { return Err("legacy provider tenant is unavailable"); }
        for table in ["redrouter_control_providers", "redrouter_control_provider_ownership", "redrouter_control_provider_auth", "redrouter_control_provider_oauth", "redrouter_control_provider_sessions", "redrouter_control_provider_priorities", "redrouter_control_provider_defaults", "redrouter_control_provider_oauth_status", "redrouter_provider_resilience", "redrouter_provider_quotas", "redrouter_provider_model_quotas", "redrouter_provider_breakers", "redrouter_provider_breaker_overrides", "redrouter_provider_availability", "redrouter_provider_model_rules"] {
            let column = if table == "redrouter_control_providers" { "id" } else { "provider_id" };
            let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM \"{table}\" WHERE \"{column}\"=?")).bind(id).fetch_one(&mut db).await.map_err(|_| "destination provider schema unavailable")?;
            if count != 0 { return Err("destination provider already exists"); }
        }
        let token = |name| -> Result<Zeroizing<String>, &'static str> {
            let stored = text(name)?.filter(|value| !value.is_empty()).ok_or("legacy OAuth token is missing")?;
            crate::product::decrypt(stored, Some(legacy_key))
        };
        // A Kiro API key authenticates with the key (legacy `apiKey || accessToken`) and
        // never refreshes.
        // A Cursor API key is exchanged for its session token at every refresh
        // (legacy `exchangeCursorApiKey`): the key is the refresh credential.
        // A GitLab personal access token authenticates as itself and never refreshes.
        let access = if gitlab_pat {
            let stored = text("api_key")?.filter(|value| !value.is_empty()).ok_or("legacy GitLab access token is missing")?;
            crate::product::decrypt(stored, Some(legacy_key))?
        } else if cursor_api_key {
            let stored = text("api_key")?.filter(|value| !value.is_empty()).ok_or("legacy Cursor API key is missing")?;
            crate::product::decrypt(stored, Some(legacy_key))?
        } else if kimi_api_key {
            let stored = text("api_key")?.filter(|value| !value.is_empty()).ok_or("legacy Kimi Coding API key is missing")?;
            crate::product::decrypt(stored, Some(legacy_key))?
        } else if vertex {
            let stored = text("api_key")?.filter(|value| !value.trim().is_empty()).ok_or("legacy Vertex credential is missing")?;
            crate::product::decrypt(stored, Some(legacy_key))?
        } else if kiro_api_key || qoder_family {
            match text("api_key")?.filter(|value| !value.is_empty()) {
                Some(stored) => crate::product::decrypt(stored, Some(legacy_key))?,
                None => token("access_token")?,
            }
        } else if muse_api_key {
            let stored = text("api_key")?.filter(|value| !value.trim().is_empty()).ok_or("legacy Muse Code API key is missing")?;
            crate::product::decrypt(stored, Some(legacy_key))?
        } else {
            token("access_token")?
        };
        // A GitHub account renews its Copilot token with the GitHub token; an
        // expiring GitHub user token also carries its own refresh token (legacy
        // refreshGitHubToken), kept in the session.
        let github_refresh = if provider == "github" {
            match text("refresh_token")?.filter(|value| !value.is_empty()) {
                Some(stored) => Some(crate::product::decrypt(stored, Some(legacy_key))?),
                None => None,
            }
        } else {
            None
        };
        // A Cursor IDE session staged without a refresh token stays an expiring bearer
        // that cannot refresh (the legacy asks for re-authentication when it expires).
        let cursor_bearer_only = provider == "cursor" && !cursor_api_key && text("refresh_token")?.filter(|value| !value.is_empty()).is_none();
        let refresh = if provider == "github" {
            Zeroizing::new(access.to_string())
        } else if kiro_api_key || qoder_family || gitlab_pat || kimi_api_key || vertex {
            // A Vertex key file is read beside the metadata below.
            Zeroizing::new(String::new())
        } else if cursor_api_key {
            Zeroizing::new(access.to_string())
        } else if cursor_bearer_only {
            Zeroizing::new(String::new())
        } else if provider == "muse-code" {
            // The device token is read beside the metadata below.
            Zeroizing::new(String::new())
        } else {
            token("refresh_token")?
        };
        let mut specific: serde_json::Value = match text("provider_specific_data")? {
            None | Some("") => serde_json::json!({}),
            Some(value) => serde_json::from_str(value).map_err(|_| "invalid legacy OAuth metadata")?,
        };
        let specific = specific.as_object_mut().ok_or("invalid legacy OAuth metadata")?;
        let model_rules = crate::control_plane::provider_rules::take_legacy(specific)?;
        let auto_sync = crate::control_plane::provider_rules::take_model_sync_flags(specific)?;
        // A Kiro account's runtime host follows its profile region.
        let mut kiro_upstream: Option<String> = None;
        // A Muse Code account calls the Responses path of its base URL; one without a
        // device token is a static bearer.
        let mut muse_upstream: Option<String> = None;
        let mut muse_static = false;
        // A GitLab account's completions endpoint follows its instance.
        let mut gitlab_upstream: Option<String> = None;
        // A Vertex account's Gemini endpoint follows its project and region.
        let mut vertex_upstream: Option<String> = None;
        // A Vertex Express-mode API key authenticates as itself in the query and never refreshes.
        let mut vertex_express = false;
        let (access, refresh, session, parsed_expiry, parsed_email, upstream) = if provider == "codex" {
            let id_token = token("id_token")?;
            let parsed = crate::control_plane::parse_codex_auth(serde_json::json!({"auth_mode":"chatgpt", "tokens": {"access_token":access.as_str(),"refresh_token":refresh.as_str(),"id_token":id_token.as_str()}}))?;
            if specific.keys().any(|key| !matches!(key.as_str(), "workspaceId" | "workspacePlanType" | "chatgptUserId" | "organizations" | "autoSync" | "requestDefaults" | "chatgptPlanType" | "codexQuotaState" | "codexQuotaStateByScope" | "codexExhaustedWindow" | "codexExhaustedWindowByScope" | "codexScopeRateLimitedUntil" | "codexScopeRateLimitSource" | "openaiStoreEnabled" | "codexFingerprintMode" | "codex_fingerprint_mode" | "codexFingerprintSeed" | "codexInstallationId" | "codexTransport")) { return Err("legacy Codex configuration requires migration"); }
            // The fingerprint convergence inputs are read by codex_identity and the
            // WebSocket transport by codex_websocket from the imported record; the
            // app-server transport has no native equivalent.
            if specific.get("codexTransport").and_then(serde_json::Value::as_str) == Some("app-server") { return Err("legacy Codex app-server transport has no native equivalent yet"); }
            // Legacy Codex account-pool runtime state: quota snapshots and exhausted
            // windows are re-read by the native quota collector, and an expired scope
            // cooldown is inert (legacy parseFutureTimestamp). Only a scope cooldown
            // still pending would be lost.
            if let Some(serde_json::Value::Object(cooldowns)) = specific.get("codexScopeRateLimitedUntil") {
                let now = unix_now_ms()?;
                if cooldowns.values().any(|until| pending_cooldown_ms(until.as_str(), now).is_some()) { return Err("legacy Codex scope cooldown is still pending"); }
            }
            for key in ["codexQuotaState", "codexQuotaStateByScope", "codexExhaustedWindow", "codexExhaustedWindowByScope", "codexScopeRateLimitedUntil", "codexScopeRateLimitSource"] { specific.remove(key); }
            // The request path reads requestDefaults (reasoningEffort, serviceTier)
            // from the imported session; legacy ignores a non-object value.
            match specific.get("autoSync") {
                None | Some(serde_json::Value::Null) | Some(serde_json::Value::Bool(false)) => {},
                Some(serde_json::Value::Bool(true)) => return Err("legacy model auto-sync requires migration"),
                _ => return Err("invalid legacy model auto-sync setting"),
            }
            if let Some(workspace) = specific.get("workspaceId").filter(|value| !value.is_null()) {
                if workspace.as_str() != Some(parsed.account_id.as_str()) { return Err("legacy Codex workspace requires reconciliation"); }
            }
            if let Some(user) = specific.get("chatgptUserId").filter(|value| !value.is_null()) {
                if user.as_str() != parsed.user_id.as_deref() { return Err("legacy Codex user requires reconciliation"); }
            }
            let mut session: serde_json::Value = serde_json::from_str(parsed.session_metadata.as_str()).map_err(|_| "invalid Codex metadata")?;
            session["legacyCodex"] = serde_json::Value::Object(specific.clone());
            let session = Zeroizing::new(session.to_string());
            if session.len() > 65_536 { return Err("legacy Codex identity is too large"); }
            (parsed.access_token, parsed.refresh_token, session, parsed.expires_at_unix, parsed.email, crate::control_plane::CODEX_PROVIDER_URL)
        } else if provider == "claude" {
            if text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy Claude identity token requires migration"); }
            // organizationRateLimitTier is the organization metadata of the CLI bootstrap, kept beside
            // organizationName and organizationType; expiredRetry is the token health check's own
            // bookkeeping ({count, at}). Both stay in the retained legacy record below.
            let allowed = ["accountUUID", "organizationUUID", "organizationName", "organizationType", "organizationRateLimitTier", "rateLimitTier", "scopes", "subscriptionType", "bootstrapEmail", "importedAt", "cliUserID", "userID", "expiredRetry"];
            if specific.keys().any(|key| !allowed.contains(&key.as_str())) { return Err("legacy Claude configuration requires migration"); }
            match specific.get("expiredRetry") {
                None | Some(serde_json::Value::Null) => {},
                Some(serde_json::Value::Object(retry)) if retry.keys().all(|key| matches!(key.as_str(), "count" | "at")) && retry.get("count").is_none_or(serde_json::Value::is_number) => {},
                Some(_) => return Err("invalid legacy Claude retry bookkeeping"),
            }
            let account = specific.get("accountUUID").and_then(serde_json::Value::as_str).filter(|value| valid_uuid(value)).ok_or("legacy Claude account identity is missing")?;
            // The legacy executor draws a random device id per process when the record has none, so an
            // absent one is generated here once and kept; a present one must be 64 hex characters.
            let device_field = |name: &str| specific.get(name).filter(|value| !value.is_null());
            let device = match device_field("cliUserID").or_else(|| device_field("userID")) {
                Some(value) => value.as_str()
                    .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    .map(str::to_owned)
                    .ok_or("invalid legacy Claude device identity")?,
                None => {
                    let mut random = [0_u8; 32];
                    getrandom::fill(&mut random).map_err(|_| "cannot generate a Claude device identity")?;
                    random.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
                }
            };
            let expiry = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())).ok_or("legacy OAuth expiry is missing")?;
            let scopes = match specific.get("scopes") {
                None | Some(serde_json::Value::Null) => text("scope")?.map(|scope| scope.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).unwrap_or_default(),
                Some(serde_json::Value::Array(values)) => values.iter().map(|value| value.as_str().map(str::to_owned).ok_or("invalid legacy Claude scopes")).collect::<Result<Vec<_>, _>>()?,
                Some(_) => return Err("invalid legacy Claude scopes"),
            };
            let parsed = crate::control_plane::parse_claude_auth(serde_json::json!({"claudeAiOauth":{
                "accessToken":access.as_str(),"refreshToken":refresh.as_str(),"expiresAt":expiry,"scopes":scopes,
                "subscriptionType":specific.get("subscriptionType"),"rateLimitTier":specific.get("rateLimitTier")
            }}))?;
            let mut metadata: serde_json::Value = serde_json::from_str(parsed.session_metadata.as_str()).map_err(|_| "invalid Claude metadata")?;
            metadata["accountUUID"] = serde_json::Value::String(account.to_ascii_lowercase());
            metadata["cliUserID"] = serde_json::Value::String(device.to_ascii_lowercase());
            metadata["legacyClaude"] = serde_json::Value::Object(specific.clone());
            let session = Zeroizing::new(metadata.to_string());
            if session.len() > 65_536 { return Err("legacy Claude identity is too large"); }
            let email = specific.get("bootstrapEmail").and_then(serde_json::Value::as_str).filter(|value| !value.trim().is_empty()).map(str::to_owned);
            (parsed.access_token, parsed.refresh_token, session, parsed.expires_at_unix, email, crate::control_plane::CLAUDE_PROVIDER_URL)
        } else if provider == "github" {
            if text("id_token")?.is_some_and(|value| !value.is_empty()) || text("project_id")?.is_some_and(|value| !value.trim().is_empty()) { return Err("legacy GitHub identity requires migration"); }
            if text("token_type")?.is_some_and(|value| !value.is_empty() && !value.eq_ignore_ascii_case("bearer")) { return Err("unsupported legacy GitHub token type"); }
            if specific.keys().any(|key| !matches!(key.as_str(), "autoSync" | "copilotToken" | "copilotTokenExpiresAt" | "githubUserId" | "githubLogin" | "githubName" | "githubEmail")) { return Err("legacy GitHub configuration requires migration"); }
            match specific.get("autoSync") {
                None | Some(serde_json::Value::Null) | Some(serde_json::Value::Bool(false)) => {},
                Some(serde_json::Value::Bool(true)) => return Err("legacy model auto-sync requires migration"),
                _ => return Err("invalid legacy model auto-sync setting"),
            }
            let github_token = refresh;
            if !(1..=8192).contains(&github_token.len()) || reqwest::header::HeaderValue::from_str(github_token.as_str()).is_err() { return Err("invalid legacy GitHub token"); }
            let stored_copilot = specific.remove("copilotToken").and_then(|value| value.as_str().map(str::to_owned)).filter(|value| !value.is_empty()).ok_or("legacy Copilot token is missing")?;
            let copilot = crate::product::decrypt(&Zeroizing::new(stored_copilot), Some(legacy_key))?;
            if !(1..=8192).contains(&copilot.len()) || reqwest::header::HeaderValue::from_str(copilot.as_str()).is_err() { return Err("invalid legacy Copilot token"); }
            let expiry = match specific.get("copilotTokenExpiresAt") {
                Some(serde_json::Value::Number(value)) => {
                    let value = value.as_u64().filter(|value| *value > 0).ok_or("invalid legacy Copilot expiry")?;
                    if value < 1_000_000_000_000 { value } else { value / 1000 }
                }
                Some(serde_json::Value::String(value)) => {
                    let value = time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy Copilot expiry")?.unix_timestamp();
                    u64::try_from(value).map_err(|_| "invalid legacy Copilot expiry")?
                }
                _ => return Err("legacy Copilot expiry is missing"),
            };
            let scope = text("scope")?.filter(|value| !value.is_empty());
            if scope.is_some_and(|value| value.len() > 4096 || value.chars().any(char::is_control)) { return Err("invalid legacy GitHub scope"); }
            let mut session = serde_json::json!({"scope":scope,"github":specific});
            if let Some(github_refresh) = github_refresh.as_ref() {
                if !(1..=8192).contains(&github_refresh.len()) || reqwest::header::HeaderValue::from_str(github_refresh.as_str()).is_err() { return Err("invalid legacy GitHub refresh token"); }
                session["githubRefreshToken"] = serde_json::json!(github_refresh.as_str());
                // The GitHub token's own expiry, when the legacy row records one.
                if let Some(value) = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())) {
                    let expiry = time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy GitHub token expiry")?.unix_timestamp();
                    session["githubTokenExpiresAt"] = serde_json::json!(expiry);
                }
            }
            let session = Zeroizing::new(session.to_string());
            if session.len() > 65_536 { return Err("legacy GitHub identity is too large"); }
            (copilot, github_token, session, expiry, None, "https://api.githubcopilot.com/chat/completions")
        } else if provider == "cline" {
            // Legacy Cline mapTokens keeps the account's name parts beside the WorkOS session;
            // the access token is stored with the workos: prefix every request sends.
            if !(1..=8192).contains(&refresh.len()) { return Err("invalid legacy OAuth credentials"); }
            if specific.keys().any(|key| !matches!(key.as_str(), "firstName" | "lastName")) { return Err("legacy Cline configuration requires migration"); }
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) || text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy Cline identity requires migration"); }
            let access = Zeroizing::new(crate::cline::access_token(access.as_str()));
            if !(1..=8192).contains(&access.len()) || reqwest::header::HeaderValue::from_str(access.as_str()).is_err() { return Err("invalid legacy OAuth credentials"); }
            let expiry = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())).ok_or("legacy OAuth expiry is missing")?;
            let expiry = time::OffsetDateTime::parse(expiry, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy OAuth expiry")?.unix_timestamp();
            let expiry = u64::try_from(expiry).map_err(|_| "invalid legacy OAuth expiry")?;
            let session = Zeroizing::new(serde_json::json!({"cline":specific}).to_string());
            if session.len() > 65_536 { return Err("legacy Cline identity is too large"); }
            (access, refresh, session, expiry, None, crate::cline::PROVIDER_URL)
        } else if provider == "cursor" {
            // Legacy Cursor mapTokens keeps the machine id and login kind beside the session;
            // an IDE token may carry a `<user>::` prefix the legacy strips on every request.
            if specific.keys().any(|key| !matches!(key.as_str(), "machineId" | "authMethod" | "ghostMode")) { return Err("legacy Cursor configuration requires migration"); }
            // Privacy (ghost) mode off is kept in the session: its turns use the account's
            // non-privacy agent host, as the legacy does.
            if specific.get("ghostMode").is_some_and(|value| !value.is_null() && !value.is_boolean()) { return Err("invalid legacy Cursor metadata"); }
            for key in ["machineId", "authMethod"] {
                if specific.get(key).is_some_and(|value| !value.is_null() && !value.as_str().is_some_and(|value| value.len() <= 512 && !value.chars().any(char::is_control))) { return Err("invalid legacy Cursor metadata"); }
            }
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) || text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy Cursor identity requires migration"); }
            if cursor_api_key && !crate::cursor::is_api_key(access.as_str()) { return Err("legacy Cursor API key is invalid"); }
            let access = Zeroizing::new(crate::cursor::strip_token_prefix(access.as_str()).to_owned());
            if !(1..=8192).contains(&access.len()) || !(cursor_bearer_only || (1..=8192).contains(&refresh.len())) || reqwest::header::HeaderValue::from_str(access.as_str()).is_err() { return Err("invalid legacy OAuth credentials"); }
            // An API key has no session token yet: it is due for the exchange at once.
            let expiry = if cursor_api_key {
                1
            } else {
                match text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())) {
                    Some(expiry) => {
                        let expiry = time::OffsetDateTime::parse(expiry, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy OAuth expiry")?.unix_timestamp();
                        u64::try_from(expiry).map_err(|_| "invalid legacy OAuth expiry")?
                    }
                    None => crate::cursor::access_token_expiry(access.as_str()).ok_or("legacy OAuth expiry is missing")?,
                }
            };
            let session = Zeroizing::new(serde_json::json!({"cursor":specific,"apiKey":cursor_api_key}).to_string());
            if session.len() > 65_536 { return Err("legacy Cursor identity is too large"); }
            (access, refresh, session, expiry, None, crate::cursor::API_URL)
        } else if vertex {
            // Legacy VertexExecutor: the key file mints the bearer, its project_id wins
            // over the connection's project, and the region defaults to us-central1.
            for column in ["access_token", "refresh_token", "id_token"] {
                if text(column)?.is_some_and(|value| !value.is_empty()) { return Err("legacy Vertex identity requires migration"); }
            }
            if crate::google_service_account::is_express_api_key(access.as_str()) {
                let adopted = crate::vertex::adopt_express(access.as_str(), text("project_id")?.map(str::trim), specific)?;
                vertex_upstream = Some(adopted.base_url);
                vertex_express = true;
                (adopted.key, Zeroizing::new(String::new()), Zeroizing::new(adopted.session.to_string()), 1, None, crate::google_service_account::TOKEN_URI)
            } else {
                let adopted = crate::vertex::adopt(access.as_str(), text("project_id")?.map(str::trim), specific)?;
                let session = Zeroizing::new(adopted.session().to_string());
                vertex_upstream = Some(crate::vertex::gemini_base_url(&adopted.project, &adopted.region));
                // No bearer yet: it is due for the mint at once.
                (Zeroizing::new(crate::vertex::PENDING_ACCESS_TOKEN.to_owned()), adopted.service_account, session, 1, Some(adopted.client_email), crate::google_service_account::TOKEN_URI)
            }
        } else if provider == "gitlab-duo" {
            // Legacy gitlab-duo mapTokens keeps the instance, the GitLab user and the cached
            // direct-access grant; refreshGitLabDuoToken reads the instance and an optional
            // client id. A personal access token (`gitlab`) keeps its instance only.
            if !(1..=8192).contains(&access.len()) || !(gitlab_pat || (1..=8192).contains(&refresh.len())) || reqwest::header::HeaderValue::from_str(access.as_str()).is_err() { return Err("invalid legacy OAuth credentials"); }
            if specific.keys().any(|key| !matches!(key.as_str(), "baseUrl" | "gitlabUserId" | "gitlabUsername" | "gitlabName" | "gitlabDirectAccess" | "directAccessCache" | "clientId" | "projectPath" | "fileName")) { return Err("legacy GitLab Duo configuration requires migration"); }
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) || text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy GitLab Duo identity requires migration"); }
            // The Code Suggestions file context (project path, file name) has no native carrier.
            let file_context = |key: &str, default: &str| specific.get(key).and_then(serde_json::Value::as_str).is_some_and(|value| !value.trim().is_empty() && value.trim() != default);
            if file_context("projectPath", "") || file_context("fileName", "snippet.txt") { return Err("legacy GitLab Duo file context requires migration"); }
            for key in ["baseUrl", "gitlabUsername", "gitlabName", "clientId"] {
                if specific.get(key).is_some_and(|value| !value.is_null() && !value.as_str().is_some_and(|value| value.len() <= 2048 && !value.chars().any(char::is_control))) { return Err("invalid legacy GitLab Duo metadata"); }
            }
            if specific.get("gitlabUserId").is_some_and(|value| !value.is_null() && !value.is_number() && !value.as_str().is_some_and(|value| value.len() <= 256 && !value.chars().any(char::is_control))) { return Err("invalid legacy GitLab Duo metadata"); }
            // The direct AI-gateway grant is a short-lived cache the native requests do not use.
            specific.remove("gitlabDirectAccess");
            specific.remove("directAccessCache");
            // The instance is resolved once (legacy GITLAB_DUO_BASE_URL default) and kept.
            let root = crate::gitlab_duo::normalize_base_url(specific.get("baseUrl"), &crate::gitlab_duo::default_base_url());
            crate::gitlab_duo::validate_base_url(&root)?;
            specific.insert("baseUrl".to_owned(), serde_json::Value::String(root.clone()));
            // A personal access token does not expire.
            let expiry = if gitlab_pat {
                1
            } else {
                let expiry = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())).ok_or("legacy OAuth expiry is missing")?;
                let expiry = time::OffsetDateTime::parse(expiry, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy OAuth expiry")?.unix_timestamp();
                u64::try_from(expiry).map_err(|_| "invalid legacy OAuth expiry")?
            };
            let session = Zeroizing::new(serde_json::json!({"gitlab":specific,"pat":gitlab_pat}).to_string());
            if session.len() > 65_536 { return Err("legacy GitLab Duo identity is too large"); }
            gitlab_upstream = Some(crate::gitlab_duo::completions_url(&root));
            (access, refresh, session, expiry, None, crate::gitlab_duo::GITLAB_COM_COMPLETIONS_URL)
        } else if provider == "kiro" {
            // Legacy Kiro providerSpecificData: the login kind, the Q Developer profile and the
            // OIDC client or External IdP settings its refresh needs (an API key login has no
            // refresh); an unlisted key needs review.
            if !(1..=8192).contains(&access.len()) || !(kiro_api_key || (1..=8192).contains(&refresh.len())) || reqwest::header::HeaderValue::from_str(access.as_str()).is_err() { return Err("invalid legacy OAuth credentials"); }
            if specific.keys().any(|key| !matches!(key.as_str(), "authMethod" | "provider" | "profileArn" | "region" | "clientId" | "clientSecret" | "clientSecretExpiresAt" | "tokenEndpoint" | "scope" | "scopes" | "issuerUrl")) { return Err("legacy Kiro configuration requires migration"); }
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) || text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy Kiro identity requires migration"); }
            let short_text = |key: &str, limit: usize| -> Result<Option<&str>, &'static str> {
                match specific.get(key) {
                    None | Some(serde_json::Value::Null) => Ok(None),
                    Some(serde_json::Value::String(value)) if value.len() <= limit && !value.chars().any(char::is_control) => Ok(Some(value.as_str()).filter(|value| !value.is_empty())),
                    _ => Err("invalid legacy Kiro metadata"),
                }
            };
            short_text("authMethod", 64)?;
            if kiro_api_key && specific.keys().any(|key| !matches!(key.as_str(), "authMethod" | "provider" | "profileArn" | "region")) { return Err("legacy Kiro API key configuration requires migration"); }
            for key in ["provider", "profileArn", "clientId", "issuerUrl"] { short_text(key, 2048)?; }
            short_text("clientSecret", 8192)?;
            if short_text("region", 64)?.is_some_and(|region| !crate::kiro::valid_region(region)) { return Err("invalid legacy Kiro region"); }
            if specific.get("clientSecretExpiresAt").is_some_and(|value| !value.is_null() && !value.is_number()) { return Err("invalid legacy Kiro metadata"); }
            if crate::kiro::is_external_idp(specific.get("authMethod")) {
                // The refresh grant posts the refresh token to the IdP endpoint: it must be an
                // allow-listed identity provider, with the client id and scope the grant sends.
                if crate::kiro::external_idp_refresh(refresh.as_str(), specific).is_err() { return Err("legacy Kiro External IdP configuration requires migration"); }
            } else if specific.contains_key("tokenEndpoint") || specific.contains_key("scope") || specific.contains_key("scopes") {
                return Err("legacy Kiro configuration requires migration");
            }
            // A Kiro API key does not expire (the legacy stamps a cosmetic expiry a year out).
            let expiry = if kiro_api_key {
                1
            } else {
                let expiry = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())).ok_or("legacy OAuth expiry is missing")?;
                let expiry = time::OffsetDateTime::parse(expiry, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy OAuth expiry")?.unix_timestamp();
                u64::try_from(expiry).map_err(|_| "invalid legacy OAuth expiry")?
            };
            let region = crate::kiro::resolve_runtime_region(specific.get("profileArn"), specific.get("region"));
            let upstream = format!("{}/generateAssistantResponse", crate::kiro::runtime_host(&region));
            let session = Zeroizing::new(serde_json::json!({"kiro":specific}).to_string());
            if session.len() > 65_536 { return Err("legacy Kiro identity is too large"); }
            kiro_upstream = Some(upstream);
            (access, refresh, session, expiry, None, crate::kiro::US_EAST_1_URL)
        } else if let Some(edition) = crate::codebuddy::Edition::of(Some(provider)) {
            // Legacy CodeBuddy mapTokens keeps no metadata beside the device session; the token
            // health check's retry bookkeeping (expiredRetry) is runtime state. The refresh token
            // travels in a header, so both tokens must be header values.
            if !(1..=8192).contains(&access.len()) || !(1..=8192).contains(&refresh.len()) || reqwest::header::HeaderValue::from_str(access.as_str()).is_err() || reqwest::header::HeaderValue::from_str(refresh.as_str()).is_err() { return Err("invalid legacy OAuth credentials"); }
            specific.remove("expiredRetry");
            if !specific.is_empty() { return Err("legacy CodeBuddy configuration requires migration"); }
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) || text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy CodeBuddy identity requires migration"); }
            let expiry = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())).ok_or("legacy OAuth expiry is missing")?;
            let expiry = time::OffsetDateTime::parse(expiry, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy OAuth expiry")?.unix_timestamp();
            let expiry = u64::try_from(expiry).map_err(|_| "invalid legacy OAuth expiry")?;
            let session = Zeroizing::new(serde_json::json!({"codebuddy":{}}).to_string());
            (access, refresh, session, expiry, None, edition.provider_url())
        } else if provider == "muse-code" {
            // Legacy Muse Code mapTokens and CLIProxyAPI import metadata: the login kind, the
            // mint's base URL, identity and subscription tier, the device token (legacy
            // `dcaToken`, else a `dca:` refresh token) and its expiry; an unlisted key needs review.
            if specific.keys().any(|key| !matches!(key.as_str(), "dcaToken" | "authKind" | "baseUrl" | "email" | "name" | "subsTierName" | "subsTierId" | "isSubsActive" | "hasPaymentMethod" | "requirePayment" | "canSubscribe" | "dcaExpiresAt" | "lastRefresh" | "importedFrom")) { return Err("legacy Muse Code configuration requires migration"); }
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) || text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy Muse Code identity requires migration"); }
            for key in ["authKind", "baseUrl", "email", "name", "subsTierName", "subsTierId", "dcaExpiresAt", "lastRefresh", "importedFrom"] {
                if specific.get(key).is_some_and(|value| !value.is_null() && !value.as_str().is_some_and(|value| value.len() <= 2048 && !value.chars().any(char::is_control))) { return Err("invalid legacy Muse Code metadata"); }
            }
            for key in ["isSubsActive", "hasPaymentMethod", "requirePayment", "canSubscribe"] {
                if specific.get(key).is_some_and(|value| !value.is_null() && !value.is_boolean()) { return Err("invalid legacy Muse Code metadata"); }
            }
            let nested_dca = match specific.remove("dcaToken") {
                Some(serde_json::Value::String(value)) if !value.trim().is_empty() => Some(crate::product::decrypt(value.trim(), Some(legacy_key))?),
                None | Some(serde_json::Value::Null) | Some(serde_json::Value::String(_)) => None,
                Some(_) => return Err("invalid legacy Muse Code metadata"),
            };
            if muse_api_key && nested_dca.is_some() { return Err("legacy Muse Code API key configuration requires migration"); }
            let stored_refresh = match text("refresh_token")?.filter(|value| !value.is_empty() && !muse_api_key) {
                Some(stored) => Some(crate::product::decrypt(stored, Some(legacy_key))?),
                None => None,
            };
            // Legacy refreshMuseCodeToken reads the device token from the metadata first.
            let dca = nested_dca.filter(|value| crate::muse_code::is_dca_token(value)).or(stored_refresh.filter(|value| crate::muse_code::is_dca_token(value)));
            let refresh = Zeroizing::new(dca.as_ref().map_or("", |value| value.trim()).to_owned());
            let access = Zeroizing::new(access.trim().to_owned());
            if !(1..=8192).contains(&access.len()) || (dca.is_some() && !(1..=8192).contains(&refresh.len())) || reqwest::header::HeaderValue::from_str(access.as_str()).is_err() { return Err("invalid legacy OAuth credentials"); }
            let endpoint = crate::muse_code::responses_url(specific.get("baseUrl").and_then(serde_json::Value::as_str)).ok_or("legacy Muse Code base URL requires migration")?;
            // A bearer that is still the device token (the mint at login failed) is due for the
            // mint at once; a minted key is reminted on the native cadence; a pasted key or a key
            // imported without its device token never refreshes.
            let expiry = if dca.is_none() || crate::muse_code::is_dca_token(&access) {
                1
            } else {
                let now = unix_now_ms()? / 1000;
                u64::try_from(now.saturating_add(crate::muse_code::MINTED_KEY_LIFETIME_SECONDS)).map_err(|_| "invalid system clock")?
            };
            let email = specific.get("email").and_then(serde_json::Value::as_str).filter(|value| !value.trim().is_empty()).map(str::to_owned);
            let session = Zeroizing::new(serde_json::json!({"museCode":specific,"apiKey":muse_api_key}).to_string());
            if session.len() > 65_536 { return Err("legacy Muse Code identity is too large"); }
            muse_upstream = Some(endpoint);
            muse_static = dca.is_none();
            (access, refresh, session, expiry, email, crate::muse_code::PROVIDER_URL)
        } else if provider == "kimi-coding" {
            // Legacy Kimi Coding mapTokens keeps the Kimi Code device identity its refresh and
            // every request send; an API key connection carries no session data and never
            // refreshes.
            if specific.keys().any(|key| kimi_api_key || !matches!(key.as_str(), "deviceId" | "deviceName" | "deviceModel" | "osVersion")) { return Err("legacy Kimi Coding configuration requires migration"); }
            if specific.values().any(|value| !value.is_null() && !value.as_str().is_some_and(|value| value.len() <= 512 && !value.chars().any(char::is_control))) { return Err("invalid legacy Kimi Coding metadata"); }
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) || text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy Kimi Coding identity requires migration"); }
            if !(1..=8192).contains(&access.len()) || !(kimi_api_key || (1..=8192).contains(&refresh.len())) || reqwest::header::HeaderValue::from_str(access.as_str()).is_err() { return Err("invalid legacy OAuth credentials"); }
            let expiry = if kimi_api_key {
                1
            } else {
                let expiry = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())).ok_or("legacy OAuth expiry is missing")?;
                let expiry = time::OffsetDateTime::parse(expiry, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy OAuth expiry")?.unix_timestamp();
                u64::try_from(expiry).map_err(|_| "invalid legacy OAuth expiry")?
            };
            let session = Zeroizing::new(serde_json::json!({"kimiCoding":specific}).to_string());
            if session.len() > 65_536 { return Err("legacy Kimi Coding identity is too large"); }
            (access, refresh, session, expiry, None, crate::kimi_coding::MESSAGES_URL)
        } else if qoder_family {
            // Legacy getAuthToken / QoderCnExecutor: the API key, else the access token. CN
            // device and job tokens have no refresh grant; the global browser OAuth refresh is
            // experimental and environment-configured, so a login without its DashScope key is
            // refused. A global personal access token only works through qodercli.
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) || text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy Qoder identity requires migration"); }
            let bearer = Zeroizing::new(access.trim().to_owned());
            if !(1..=16_384).contains(&bearer.len()) || reqwest::header::HeaderValue::from_str(bearer.as_str()).is_err() { return Err("invalid legacy Qoder credentials"); }
            let session = if provider == "qoder" {
                if crate::qoder::is_personal_access_token(bearer.as_str()) { return Err("legacy Qoder personal access token runs through qodercli, which has no native equivalent"); }
                if text("auth_type")? == Some("oauth") && text("api_key")?.is_none_or(|value| value.is_empty()) { return Err("legacy Qoder browser OAuth without a DashScope key requires migration"); }
                if !specific.is_empty() { return Err("legacy Qoder configuration requires migration"); }
                serde_json::json!({"qoder":{}})
            } else {
                // Legacy qoder-cn mapTokens: the login kind, user id, machine id and region.
                if specific.keys().any(|key| !matches!(key.as_str(), "authMethod" | "userId" | "machineId" | "region")) { return Err("legacy Qoder CN configuration requires migration"); }
                let field = |key: &str, limit: usize| -> Result<Option<&str>, &'static str> {
                    match specific.get(key) {
                        None | Some(serde_json::Value::Null) => Ok(None),
                        Some(serde_json::Value::String(value)) if value.len() <= limit && !value.chars().any(char::is_control) => Ok(Some(value.as_str()).filter(|value| !value.is_empty())),
                        _ => Err("invalid legacy Qoder CN metadata"),
                    }
                };
                let user = field("userId", 256)?;
                let machine = field("machineId", 64)?;
                let method = field("authMethod", 64)?;
                if field("region", 16)?.is_some_and(|region| region != "cn") { return Err("legacy Qoder CN region requires migration"); }
                if machine.is_some_and(|machine| !valid_uuid(machine)) { return Err("invalid legacy Qoder CN machine id"); }
                let token_kind = ["pt-", "dt-", "jt-"].iter().any(|prefix| bearer.starts_with(prefix));
                if !token_kind || bearer.len() <= 3 || !bearer.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) { return Err("invalid legacy Qoder CN credentials"); }
                if !bearer.starts_with("pt-") && user.is_none() { return Err("legacy Qoder CN account is missing its user id"); }
                let email = text("email")?.map(str::trim).filter(|value| !value.is_empty());
                serde_json::json!({"qoderCn":{"userId":user,"machineId":machine,"email":email,"authMethod":method}})
            };
            let session = Zeroizing::new(session.to_string());
            if session.len() > 65_536 { return Err("legacy Qoder identity is too large"); }
            let upstream = if provider == "qoder" { crate::qoder::PROVIDER_URL } else { crate::qoder_cn::CHAT_URL };
            (bearer, refresh, session, 1, None, upstream)
        } else if matches!(provider, "xai-oauth" | "openference") {
            if !(1..=8192).contains(&access.len()) || !(1..=8192).contains(&refresh.len()) || reqwest::header::HeaderValue::from_str(access.as_str()).is_err() { return Err("invalid legacy OAuth credentials"); }
            if specific.keys().any(|key| !matches!(key.as_str(), "scope" | "tokenType")) { return Err("legacy OAuth configuration requires migration"); }
            if text("project_id")?.is_some_and(|value| !value.trim().is_empty()) { return Err("legacy OAuth project requires migration"); }
            let optional_metadata = |key: &str| -> Result<Option<&str>, &'static str> {
                match specific.get(key) {
                    None | Some(serde_json::Value::Null) => Ok(None),
                    Some(serde_json::Value::String(value)) if value.len() <= 4096 && !value.chars().any(char::is_control) => Ok(Some(value)),
                    _ => Err("invalid legacy OAuth metadata"),
                }
            };
            let nested_scope = optional_metadata("scope")?.filter(|value| !value.is_empty());
            let direct_scope = text("scope")?.filter(|value| !value.is_empty());
            if direct_scope.is_some_and(|value| value.len() > 4096 || value.chars().any(char::is_control)) { return Err("invalid legacy OAuth scope"); }
            if direct_scope.is_some() && nested_scope.is_some() && direct_scope != nested_scope { return Err("legacy OAuth scope requires reconciliation"); }
            let nested_type = optional_metadata("tokenType")?.filter(|value| !value.is_empty());
            let direct_type = text("token_type")?.filter(|value| !value.is_empty());
            if direct_type.is_some_and(|value| !value.eq_ignore_ascii_case("bearer")) || nested_type.is_some_and(|value| !value.eq_ignore_ascii_case("bearer")) { return Err("unsupported legacy OAuth token type"); }
            let id_token = match text("id_token")?.filter(|value| !value.is_empty()) {
                Some(value) => Some(crate::product::decrypt(value, Some(legacy_key))?),
                None => None,
            };
            if id_token.as_ref().is_some_and(|value| value.len() > 8192 || value.chars().any(char::is_control)) { return Err("invalid legacy OAuth identity token"); }
            let expiry = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())).ok_or("legacy OAuth expiry is missing")?;
            let expiry = time::OffsetDateTime::parse(expiry, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy OAuth expiry")?.unix_timestamp();
            let expiry = u64::try_from(expiry).map_err(|_| "invalid legacy OAuth expiry")?;
            let session = Zeroizing::new(serde_json::json!({"scope":direct_scope.or(nested_scope),"tokenType":"Bearer","idToken":id_token.as_deref().map(|value| value.as_str())}).to_string());
            let upstream = if provider == "xai-oauth" { crate::control_plane::XAI_PROVIDER_URL } else { crate::control_plane::OPENFERENCE_PROVIDER_URL };
            (access, refresh, session, expiry, None, upstream)
        } else {
            if text("id_token")?.is_some_and(|value| !value.is_empty()) { return Err("legacy Antigravity identity token requires migration"); }
            // The IDE account's granted scope list is informational (the refresh grant does not send
            // it), so it is kept beside the session; the CLI account never carried one.
            let granted_scope = text("scope")?.filter(|value| !value.trim().is_empty());
            if granted_scope.is_some_and(|value| !ide_profile || value.len() > 4096 || value.chars().any(char::is_control)) { return Err("legacy Antigravity OAuth scope requires migration"); }
            if specific.keys().any(|key| !matches!(key.as_str(), "projectId" | "clientProfile" | "authMethod" | "tokenType" | "email" | "accountId") && !(ide_profile && matches!(key.as_str(), "tier" | "subscriptionTier" | "plan" | "autoFetchModels"))) { return Err("legacy Antigravity configuration requires migration"); }
            // Legacy normalizeAntigravityClientProfile: the IDE account defaults to ide, and the
            // harness and sdk spellings read as cli; the CLI account is always cli.
            let profile = if ide_profile {
                crate::antigravity_headers::ClientProfile::normalize(specific.get("clientProfile"))
            } else if specific.get("clientProfile").is_some_and(|value| !value.is_null() && value.as_str() != Some("cli")) {
                return Err("legacy Antigravity client profile requires migration");
            } else {
                crate::antigravity_headers::ClientProfile::Cli
            };
            let direct = text("project_id")?.filter(|value| !value.trim().is_empty());
            let nested = match specific.get("projectId") { None | Some(serde_json::Value::Null) => None, Some(value) => Some(value.as_str().ok_or("invalid Antigravity project")?).filter(|value| !value.trim().is_empty()) };
            if direct.is_some() && nested.is_some() && direct != nested { return Err("legacy Antigravity project requires reconciliation"); }
            let project = direct.or(nested).filter(|value| value.len() <= 256 && value.trim() == *value && *value != "__REQUIRES_GCP_PROJECT__" && !value.chars().any(char::is_control)).ok_or("legacy Antigravity project is missing")?;
            let expiry = text("token_expires_at")?.filter(|value| !value.is_empty()).or(text("expires_at")?.filter(|value| !value.is_empty())).ok_or("legacy OAuth expiry is missing")?;
            let token_type = text("token_type")?.filter(|value| !value.is_empty()).unwrap_or("Bearer");
            if let Some(value) = specific.get("tokenType").filter(|value| !value.is_null()) {
                if !value.as_str().is_some_and(|value| value.eq_ignore_ascii_case(token_type)) { return Err("legacy Antigravity token type requires reconciliation"); }
            }
            let parsed = crate::control_plane::parse_agy_auth(serde_json::json!({"access_token":access.as_str(),"refresh_token":refresh.as_str(),"expiry":expiry,"token_type":token_type,"auth_method":specific.get("authMethod")}))?;
            let metadata: serde_json::Value = serde_json::from_str(parsed.session_metadata.as_str()).map_err(|_| "invalid Antigravity metadata")?;
            let mut session = serde_json::json!({"clientProfile":profile.as_str(),"tokenType":metadata["tokenType"],"authMethod":metadata["authMethod"],"projectId":project});
            if let Some(hash) = crate::antigravity_translation::AccountSession::imported_key(specific)? {
                session["legacyAccountSession"] = serde_json::Value::from(hash);
            }
            if ide_profile {
                // Plan labels are informational; they stay beside the session for the operator.
                let plan: serde_json::Map<String, serde_json::Value> = ["tier", "subscriptionTier", "plan"].iter().filter_map(|key| specific.get(*key).filter(|value| value.is_string()).map(|value| ((*key).to_owned(), value.clone()))).collect();
                let mut plan = plan;
                if let Some(scope) = granted_scope { plan.insert("scope".to_owned(), serde_json::Value::String(scope.to_owned())); }
                session["legacyAntigravity"] = serde_json::Value::Object(plan);
            }
            let session = Zeroizing::new(session.to_string());
            (parsed.access_token, parsed.refresh_token, session, parsed.expires_at_unix, None, crate::control_plane::AGY_PROVIDER_URL)
        };
        let mut expires = i64::try_from(parsed_expiry).map_err(|_| "invalid legacy OAuth expiry")?;
        if expires <= 0 { return Err("invalid legacy OAuth expiry"); }
        for field in ["expires_at", "token_expires_at"] {
            if kiro_api_key || cursor_api_key || qoder_family || gitlab_pat || kimi_api_key || muse_static || vertex { break; }
            if let Some(value) = text(field)?.filter(|value| !value.trim().is_empty()) {
                let parsed = time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).map_err(|_| "invalid legacy OAuth expiry")?;
                let candidate = parsed.unix_timestamp();
                if candidate <= 0 { return Err("invalid legacy OAuth expiry"); }
                expires = expires.min(candidate);
            }
        }
        // A Kiro API key's bearer never expires (0) and has no refresh token.
        // A Kimi Coding API key does not expire either and has no refresh token.
        if kiro_api_key || muse_static || kimi_api_key || gitlab_pat || qoder_family || vertex_express { expires = 0; }
        let label = text("display_name")?.filter(|value| !value.trim().is_empty()).or(text("name")?.filter(|value| !value.trim().is_empty())).unwrap_or(id).trim();
        let email = text("email")?.filter(|value| !value.trim().is_empty()).or(parsed_email.as_deref()).unwrap_or("").trim();
        if crate::control_plane::validate_provider_label(label).is_err() || email.len() > 320 || email.chars().any(char::is_control) { return Err("invalid legacy provider identity"); }
        let access_cipher = crate::control_plane::encrypt(access.as_str(), id, storage_key)?;
        let refresh_cipher = crate::control_plane::encrypt(refresh.as_str(), &format!("{id}:oauth-refresh"), storage_key)?;
        let session_cipher = crate::control_plane::encrypt(session.as_str(), &format!("{id}:oauth-session"), storage_key)?;
        sqlx::query("CREATE TABLE IF NOT EXISTS redrouter_legacy_provider_migration (provider_id TEXT PRIMARY KEY,source_enabled BIGINT NOT NULL)").execute(&mut db).await.map_err(|_| "cannot initialize provider migration state")?;
        sqlx::query("INSERT INTO redrouter_legacy_provider_migration VALUES (?,?)").bind(id).bind(i64::from(active)).execute(&mut db).await.map_err(|_| "provider migration state already exists")?;
        let upstream = kiro_upstream.as_deref().or(muse_upstream.as_deref()).or(gitlab_upstream.as_deref()).or(vertex_upstream.as_deref()).unwrap_or(upstream);
        let native_provider = if kimi_api_key { crate::kimi_coding::API_KEY_PROVIDER } else if gitlab_pat { "gitlab" } else if vertex { staged_provider.unwrap_or(provider) } else { provider };
        sqlx::query("INSERT INTO redrouter_control_providers VALUES (?,?,?,?,0,1)").bind(id).bind(native_provider).bind(upstream).bind(access_cipher).execute(&mut db).await.map_err(|_| "cannot write OAuth provider")?;
        if matches!(provider, "kiro" | "cursor" | "gitlab-duo" | "qoder-cn") {
            // generateAssistantResponse, the Cursor API host, GitLab Code Suggestions and the Qoder
            // CN gateway are not OpenAI paths: the chat protocol is explicit.
            sqlx::query("INSERT INTO redrouter_control_provider_protocols (record_id,provider_id,protocol,revision) VALUES (?,?,'openai',1)").bind(format!("{id}:1")).bind(id).execute(&mut db).await.map_err(|_| "cannot write provider protocol")?;
        }
        if vertex {
            // The legacy registry format is Gemini (generateContent on the publisher endpoint).
            sqlx::query("INSERT INTO redrouter_control_provider_protocols (record_id,provider_id,protocol,revision) VALUES (?,?,'gemini',1)").bind(format!("{id}:1")).bind(id).execute(&mut db).await.map_err(|_| "cannot write provider protocol")?;
        }
        if provider == "kimi-coding" {
            // The legacy Kimi registry format is Claude: Messages requests pass through and chat
            // requests are translated (`KimiExecutor` Claude protocol).
            sqlx::query("INSERT INTO redrouter_control_provider_protocols (record_id,provider_id,protocol,revision) VALUES (?,?,'anthropic',1)").bind(format!("{id}:1")).bind(id).execute(&mut db).await.map_err(|_| "cannot write provider protocol")?;
        }
        record_imported_availability(&mut db, id, terminal, cooldown_until, backoff_level).await?;
        record_imported_concurrency(&mut db, id, max_concurrent).await?;
        record_imported_health_interval(&mut db, id, health_check_interval).await?;
        record_imported_group(&mut db, id, tenant, group.as_deref()).await?;
        if auto_sync {
            record_model_auto_sync(&mut db, id).await?;
        }
        record_imported_queue_policy(&mut db, id, queue_policy).await?;
        if priority != 0 {
            sqlx::query("INSERT INTO redrouter_control_provider_priorities (record_id,provider_id,account_rank,revision) VALUES (?,?,?,1)").bind(format!("{id}:1")).bind(id).bind(priority).execute(&mut db).await.map_err(|_| "cannot write provider priority")?;
        }
        if let Some(model) = default_model {
            sqlx::query("INSERT INTO redrouter_control_provider_defaults (record_id,provider_id,model_name,revision) VALUES (?,?,?,1)").bind(format!("{id}:1")).bind(id).bind(model).execute(&mut db).await.map_err(|_| "cannot write provider default model")?;
        }
        sqlx::query("INSERT INTO redrouter_control_provider_ownership VALUES (?,?,1)").bind(id).bind(tenant).execute(&mut db).await.map_err(|_| "cannot write provider ownership")?;
        if !model_rules.is_empty() {
            let json = serde_json::to_string(&model_rules).map_err(|_| "invalid legacy model exclusions")?;
            sqlx::query("INSERT INTO redrouter_provider_model_rules(provider_id,tenant_id,patterns_json,revision) VALUES (?,?,?,1)")
                .bind(id).bind(tenant).bind(json).execute(&mut db).await.map_err(|_| "cannot preserve legacy model exclusions")?;
        }
        // Legacy buildUrl: an Express key is the `key` query parameter.
        let auth_scheme = if vertex_express { "query-key" } else { "bearer" };
        sqlx::query("INSERT INTO redrouter_control_provider_auth VALUES (?,?,?,?,?,?,1)").bind(format!("{id}:1")).bind(id).bind(auth_scheme).bind(label).bind(email).bind(expires).execute(&mut db).await.map_err(|_| "cannot write provider identity")?;
        if !kiro_api_key && !qoder_family && !gitlab_pat && !kimi_api_key && !muse_static && !cursor_bearer_only && !vertex_express {
            sqlx::query("INSERT INTO redrouter_control_provider_oauth VALUES (?,?,?,0,1)").bind(id).bind(provider).bind(refresh_cipher).execute(&mut db).await.map_err(|_| "cannot write OAuth refresh token")?;
        }
        if !kimi_api_key {
            sqlx::query("INSERT INTO redrouter_control_provider_sessions VALUES (?,?,?,1)").bind(id).bind(native_provider).bind(session_cipher).execute(&mut db).await.map_err(|_| "cannot write OAuth session")?;
        }
        let scope = if matches!(provider, "github" | "xai-oauth" | "openference" | "cline" | "kiro" | "cursor" | "muse-code" | "codebuddy-cn" | "codebuddy-intl" | "gitlab-duo") { "model" } else { "connection" };
        sqlx::query("INSERT INTO redrouter_provider_resilience VALUES (?,?,?,1)").bind(format!("{id}:1")).bind(id).bind(scope).execute(&mut db).await.map_err(|_| "cannot write provider resilience")?;
        Ok(ProviderImport { imported: 1, enabled: false, source_enabled: active })
    }.await;
    match result {
        Ok(report) => {
            sqlx::query("COMMIT")
                .execute(&mut db)
                .await
                .map_err(|_| "cannot commit OAuth adoption")?;
            Ok(report)
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut db).await;
            Err(error)
        }
    }
}

/// Stage every complete provider row, including OAuth tokens and provider-
/// specific metadata, in a Rust-encrypted envelope. No staged row is activated
/// or interpreted as a supported provider configuration.
pub async fn stage(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<ProviderStage, &'static str> {
    stage_inner(source, destination, storage_key, false).await
}

pub(crate) async fn stage_for_cutover(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<ProviderStage, &'static str> {
    stage_inner(source, destination, storage_key, true).await
}

async fn stage_inner(
    source: &Path,
    destination: &Path,
    storage_key: &str,
    cutover: bool,
) -> Result<ProviderStage, &'static str> {
    use futures_util::TryStreamExt;
    if !(16..=512).contains(&storage_key.len()) {
        return Err("invalid storage encryption key");
    }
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
    sqlx::query("PRAGMA query_only = ON")
        .execute(&mut input)
        .await
        .map_err(|_| "cannot initialize legacy database")?;
    sqlx::query("PRAGMA trusted_schema = OFF")
        .execute(&mut input)
        .await
        .map_err(|_| "cannot initialize legacy database")?;
    let mut output =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(destination))
            .await
            .map_err(|_| "cannot open destination database")?;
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
        .map_err(|_| "cannot start provider staging")?;
    let result: Result<ProviderStage, &'static str> = async {
        let mixed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='provider_connections'").fetch_one(&mut *target).await.map_err(|_| "cannot inspect destination schema")?;
        if mixed != 0 { return Err("destination contains legacy tables; use a separate Rust database"); }
        let definition: Option<String> = sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type='table' AND name='provider_connections'").fetch_optional(&mut *snapshot).await.map_err(|_| "cannot inspect legacy provider schema")?;
        let definition = definition.ok_or("legacy provider schema unavailable")?;
        if definition.to_ascii_uppercase().contains("VIRTUAL TABLE") { return Err("unsupported legacy provider schema"); }
        let columns = sqlx::query("PRAGMA table_xinfo('provider_connections')").fetch_all(&mut *snapshot).await.map_err(|_| "cannot inspect legacy provider schema")?;
        // SQLite builds can limit json_object to 127 arguments.
        if columns.is_empty() || columns.len() > 60 { return Err("unsupported legacy provider schema"); }
        let mut names = Vec::with_capacity(columns.len());
        for column in columns {
            let name: String = column.try_get("name").map_err(|_| "invalid legacy provider schema")?;
            let hidden: i64 = column.try_get("hidden").map_err(|_| "invalid legacy provider schema")?;
            if hidden != 0 || name.is_empty() || name.len() > 256 { return Err("unsupported legacy provider schema"); }
            names.push(name);
        }
        if !names.iter().any(|name| name == "id") { return Err("legacy provider identifier is missing"); }
        let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
        let invalid = names.iter().map(|name| format!("typeof({}) NOT IN ('null','integer','text')", quoted(name))).collect::<Vec<_>>().join(" OR ");
        let unsupported: i64 = sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM provider_connections WHERE {invalid} LIMIT 1)"))
            .fetch_one(&mut *snapshot).await.map_err(|_| "cannot inspect legacy provider values")?;
        if unsupported != 0 { return Err("unsupported legacy provider value type"); }
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name='redrouter_legacy_provider_records'").fetch_one(&mut *target).await.map_err(|_| "cannot inspect provider staging state")?;
        if exists != 0 { return Err("legacy provider staging already exists; nothing overwritten"); }
        sqlx::query("CREATE TABLE redrouter_legacy_provider_records (provider_id TEXT PRIMARY KEY, encrypted_record TEXT NOT NULL)")
            .execute(&mut *target).await.map_err(|_| "cannot initialize provider staging")?;
        let pairs = names.iter().map(|name| format!("?,{}", quoted(name))).collect::<Vec<_>>().join(",");
        let statement = format!("SELECT id,json_object({pairs}) AS record FROM provider_connections");
        let mut query = sqlx::query(&statement);
        for name in &names { query = query.bind(name); }
        let mut rows = query.fetch(&mut *snapshot);
        let mut staged = 0u64;
        while let Some(row) = rows.try_next().await.map_err(|_| "cannot read legacy provider records")? {
            if staged >= 10_000 { return Err("too many legacy provider records"); }
            let id: String = row.try_get("id").map_err(|_| "invalid legacy provider identifier")?;
            if id.is_empty() || id.len() > 256 || id.chars().any(char::is_control) { return Err("invalid legacy provider identifier"); }
            let record = Zeroizing::new(row.try_get::<String, _>("record").map_err(|_| "invalid legacy provider record")?);
            if record.len() > 1_048_576 { return Err("legacy provider record is too large"); }
            let ciphertext = crate::control_plane::encrypt(&record, &format!("legacy-provider-stage:{id}"), storage_key)?;
            sqlx::query("INSERT INTO redrouter_legacy_provider_records (provider_id,encrypted_record) VALUES (?,?)")
                .bind(&id).bind(ciphertext).execute(&mut *target).await.map_err(|_| "cannot stage legacy provider record")?;
            staged += 1;
        }
        drop(rows);
        let mut report = ProviderStage { staged, ..ProviderStage::default() };
        if cutover {
            keyless::materialize(&mut snapshot, &mut target, &names, storage_key, &mut report).await?;
        }
        Ok(report)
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
                .map_err(|_| "cannot commit provider staging")?;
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

pub async fn import(
    source: &Path,
    destination: &Path,
    id: &str,
    storage_key: &str,
) -> Result<ProviderImport, &'static str> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err("invalid provider identifier");
    }
    if !(16..=512).contains(&storage_key.len()) {
        return Err("invalid storage encryption key");
    }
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
    sqlx::query("PRAGMA query_only = ON")
        .execute(&mut input)
        .await
        .map_err(|_| "cannot initialize legacy database")?;
    let mut output =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(destination))
            .await
            .map_err(|_| "cannot open destination database")?;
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
        .map_err(|_| "cannot start provider import")?;
    let result: Result<ProviderImport, &'static str> = async {
        // Prevent same-file hard links as well as intentionally mixed databases.
        let mixed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='provider_connections'").fetch_one(&mut *target).await.map_err(|_| "cannot inspect destination schema")?;
        if mixed != 0 { return Err("destination contains legacy tables; use a separate Rust database"); }
        let row = sqlx::query("SELECT * FROM provider_connections WHERE id=?")
            .bind(id).fetch_optional(&mut *snapshot).await.map_err(|_| "unsupported legacy provider schema")?.ok_or("legacy provider not found")?;
        let text = |field: &str| row.try_get::<Option<String>, _>(field).map_err(|_| "invalid legacy provider");
        let number = |field: &str| row.try_get::<Option<i64>, _>(field).map_err(|_| "invalid legacy provider");
        let provider = text("provider")?.ok_or("invalid legacy provider")?;
        let auth_type = text("auth_type")?;
        // SPEECH_PROVIDER_COMPATIBILITY_ALIASES in audioRegistry.ts. Never
        // reinterpret a keyed connection as an anonymous account by alias.
        let provider = if provider == "google-tts" && auth_type.as_deref() == Some("none") {
            crate::speech_providers::GTTS.to_owned()
        } else {
            provider
        };
        // A keyless speech engine (Coqui, Tortoise, gTTS, Edge TTS, the local
        // device) imports without a credential, whatever key it kept.
        let keyless = crate::speech_providers::keyless(&provider);
        if auth_type.as_deref() != Some("apikey") && !(keyless && auth_type.as_deref() == Some("none")) { return Err("legacy OAuth or provider authentication requires migration"); }
        let source_enabled = match number("is_active")? { Some(0) => false, Some(1) => true, _ => return Err("invalid legacy provider status") };
        // rate_limited_until is a transient cooldown; the imported (disabled)
        // connection starts with fresh availability state.
        let group = legacy_group(text("group")?.as_deref())?;
        for field in ["access_token", "refresh_token", "id_token", "expires_at", "token_expires_at", "scope", "project_id"] {
            if text(field)?.is_some_and(|value| !value.trim().is_empty()) { return Err("legacy provider metadata requires migration"); }
        }
        let default_model = text("default_model")?.filter(|value| !value.is_empty());
        if default_model.as_deref().is_some_and(|value| !crate::control_plane::model_aliases::valid_model_name(value)) { return Err("invalid legacy provider default model"); }
        // Cloudflare Workers AI keeps its account ID in the specific data;
        // it builds the transport URL and is not a routing rule.
        let mut specific_data = text("provider_specific_data")?;
        let mut fixed_url = None;
        if provider == "cloudflare-ai" {
            let mut value: serde_json::Value = serde_json::from_str(specific_data.as_deref().unwrap_or("{}")).map_err(|_| "invalid legacy provider configuration")?;
            let account = value.as_object_mut().and_then(|object| object.remove("accountId"));
            let account = account.as_ref().and_then(serde_json::Value::as_str).ok_or("legacy Cloudflare account ID is missing")?;
            fixed_url = Some(crate::product_provider::cloudflare_chat_url(account).ok_or("invalid legacy Cloudflare account ID")?);
            specific_data = Some(value.to_string());
        }
        // A speech-only account keeps the legacy registry's TTS endpoint
        // under the speech protocol, so only speech requests reach it.
        let speech_url = crate::speech_providers::tts_url(&provider);
        if let Some(url) = speech_url {
            fixed_url = Some(url.to_owned());
        }
        // An AWS Polly account keeps its regional endpoint and joins the
        // access key id and session token of the provider data to the secret.
        let mut polly = None;
        if provider == crate::speech_providers::AWS_POLLY {
            let value: serde_json::Value = serde_json::from_str(specific_data.as_deref().filter(|raw| !raw.trim().is_empty()).unwrap_or("{}")).map_err(|_| "invalid legacy provider configuration")?;
            let (base, access, token) = crate::speech_providers::legacy_polly(&value).ok_or("legacy AWS Polly configuration requires migration")?;
            fixed_url = Some(base);
            polly = Some((access, token));
        }
        // A self-hosted TTS connection names its server's root (or full
        // speech URL) in the provider data (`baseUrl`), as the legacy
        // `resolveSelfhostedSpeechUrl` reads it, else the registry's URL.
        // The base is a transport field, not a routing rule.
        if provider == crate::speech_providers::SELF_HOSTED_TTS {
            let mut value: serde_json::Value = serde_json::from_str(specific_data.as_deref().filter(|raw| !raw.trim().is_empty()).unwrap_or("{}")).map_err(|_| "invalid legacy provider configuration")?;
            let base = value.as_object_mut().and_then(|object| object.remove("baseUrl"));
            if let Some(base) = base.as_ref().and_then(serde_json::Value::as_str).and_then(crate::speech_providers::self_hosted_speech_url) {
                fixed_url = Some(crate::search_providers::normalize_base_url(&base).map_err(|_| "invalid legacy provider base URL")?);
            }
            specific_data = Some(value.to_string());
        }
        // A transcription-only account keeps the legacy registry's API base
        // under the transcription protocol.
        let transcription_url = crate::transcription_providers::transcription_only_url(&provider);
        if let Some(url) = transcription_url {
            fixed_url = Some(url.to_owned());
        }
        // A self-hosted STT connection names its server's full transcriptions
        // URL in the provider data (`baseUrl`), else the registry placeholder.
        if provider == crate::audio_transcription::SELF_HOSTED_STT {
            let mut value: serde_json::Value = serde_json::from_str(specific_data.as_deref().filter(|raw| !raw.trim().is_empty()).unwrap_or("{}")).map_err(|_| "invalid legacy provider configuration")?;
            let base = value.as_object_mut().and_then(|object| object.remove("baseUrl"));
            if let Some(base) = base.as_ref().and_then(serde_json::Value::as_str).map(str::trim).filter(|base| !base.is_empty()) {
                fixed_url = Some(crate::search_providers::normalize_base_url(base).map_err(|_| "invalid legacy provider base URL")?);
            }
            specific_data = Some(value.to_string());
        }
        // A web fetch or search account keeps its provider's API base; a
        // self-hosted Firecrawl base (`providerSpecificData.baseUrl`) carries
        // over, as the legacy firecrawl executor reads it.
        if crate::search_providers::is_search_only(&provider) {
            let mut value: serde_json::Value = serde_json::from_str(specific_data.as_deref().filter(|raw| !raw.trim().is_empty()).unwrap_or("{}")).map_err(|_| "invalid legacy provider configuration")?;
            let base = value.as_object_mut().and_then(|object| object.remove("baseUrl"));
            let base = match base.as_ref().and_then(serde_json::Value::as_str).map(str::trim) {
                Some(base) if provider == "firecrawl" && !base.is_empty() => crate::search_providers::normalize_base_url(base).map_err(|_| "invalid legacy provider base URL")?,
                _ => crate::search_providers::default_base_url(&provider).unwrap_or_default().to_owned(),
            };
            fixed_url = Some(base);
            specific_data = Some(value.to_string());
        }
        // A media-only account keeps its provider's media API base.
        if let Some(base) = crate::media_providers::default_base_url(&provider) {
            fixed_url = Some(base.to_owned());
        }
        // An Azure Document Intelligence connection keeps its resource
        // endpoint in the provider data (`baseUrl`, legacy withOcrBaseUrl).
        if provider == crate::media_providers::AZURE_DOCUMENT_INTELLIGENCE {
            let mut value: serde_json::Value = serde_json::from_str(specific_data.as_deref().filter(|raw| !raw.trim().is_empty()).unwrap_or("{}")).map_err(|_| "invalid legacy provider configuration")?;
            let base = value.as_object_mut().and_then(|object| object.remove("baseUrl"));
            let base = base.as_ref().and_then(serde_json::Value::as_str).map(str::trim).filter(|base| !base.is_empty()).ok_or("legacy Azure Document Intelligence endpoint is missing")?;
            fixed_url = Some(crate::search_providers::normalize_base_url(base).map_err(|_| "invalid legacy provider base URL")?);
            specific_data = Some(value.to_string());
        }
        // A Jina AI account keeps the legacy embeddings endpoint, beside
        // which it reranks, classifies and segments (the legacy routes use
        // the public API whatever the connection holds).
        let jina = provider == crate::jina_ai::PROVIDER;
        if jina {
            fixed_url = Some(crate::jina_ai::EMBEDDINGS_URL.to_owned());
        }
        // Legacy MuseSparkWebExecutor: a Meta AI web session may keep its
        // WebSocket token apart in the provider data; it joins the credential.
        let muse_spark = matches!(provider.as_str(), "muse-spark-web" | "ms-web");
        let mut muse_authorization = None;
        let mut muse_extra = Vec::new();
        if muse_spark {
            let mut value: serde_json::Value = serde_json::from_str(specific_data.as_deref().filter(|value| !value.trim().is_empty()).unwrap_or("{}")).map_err(|_| "invalid legacy provider configuration")?;
            if let Some(object) = value.as_object_mut() {
                match object.remove("authorization") {
                    None | Some(serde_json::Value::Null) => {}
                    Some(serde_json::Value::String(token)) => muse_authorization = Some(Zeroizing::new(token)),
                    Some(_) => return Err("invalid legacy Muse Spark authorization"),
                }
                // Legacy extraApiKeys: more cookies of the session, rotated.
                if let Some(serde_json::Value::Array(extra)) = object.remove("extraApiKeys") {
                    muse_extra = extra.into_iter().filter_map(|value| match value { serde_json::Value::String(value) if !value.trim().is_empty() => Some(value), _ => None }).collect();
                }
            }
            specific_data = Some(value.to_string());
        }
        let model_rules = crate::control_plane::provider_rules::parse_legacy(specific_data.as_deref())?;
        let auto_sync = crate::control_plane::provider_rules::legacy_auto_sync(specific_data.as_deref())?;
        if text("quota_window_thresholds_json")?.is_some_and(|value| !matches!(value.trim(), "" | "null" | "{}" | "[]")) { return Err("legacy provider configuration requires migration"); }
        let rate_limit_overrides = match row.try_get::<Option<String>, _>("rate_limit_overrides_json") {
            Ok(value) => value,
            Err(sqlx::Error::ColumnNotFound(_)) => None,
            Err(_) => return Err("invalid legacy provider"),
        };
        let max_concurrent = legacy_concurrency(number("max_concurrent")?)?;
        // proxy_enabled = 0 imports as a direct account with the proxy
        // registry (`legacy_proxy_registry`). A per-key proxy has no native
        // equivalent.
        if number("per_key_proxy_enabled")?.unwrap_or(0) != 0 { return Err("legacy provider policy requires migration"); }
        if !matches!(number("proxy_enabled")?, None | Some(0 | 1)) { return Err("invalid legacy provider proxy setting"); }
        let global_proxy: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM key_value WHERE namespace='proxyConfig'")
            .fetch_one(&mut *snapshot).await.unwrap_or(0);
        if global_proxy != 0 { return Err("legacy proxyConfig levels require migration to the proxy registry"); }
        // Older schemas omit these columns. When present, never silently drop
        // account selection/admission policy merely because the API key imports.
        let priority = match row.try_get::<Option<i64>, _>("priority") {
            Ok(value) => value.unwrap_or(0),
            Err(sqlx::Error::ColumnNotFound(_)) => 0,
            Err(_) => return Err("invalid legacy provider priority"),
        };
        if !crate::control_plane::valid_provider_priority(priority) { return Err("invalid legacy provider priority"); }
        // The backoff level and a pending cooldown are runtime health; a
        // future cooldown carries over (see pending_cooldown_ms).
        let backoff_level = match row.try_get::<Option<i64>, _>("backoff_level") {
            Ok(None) | Err(sqlx::Error::ColumnNotFound(_)) => 0,
            Ok(Some(level)) if level >= 0 => level,
            Ok(Some(_)) | Err(_) => return Err("invalid legacy provider backoff"),
        };
        let cooldown_until = pending_cooldown_ms(text("rate_limited_until")?.as_deref(), unix_now_ms()?);
        match row.try_get::<Option<i64>, _>("global_priority") {
            Ok(value) => legacy_global_priority(value)?,
            Err(sqlx::Error::ColumnNotFound(_)) => {}
            Err(_) => return Err("invalid legacy provider global priority"),
        }
        // The per-connection credential health cadence carries over (0 never probes).
        let health_check_interval = match row.try_get::<Option<i64>, _>("health_check_interval") {
            Ok(None) | Err(sqlx::Error::ColumnNotFound(_)) => None,
            Ok(Some(minutes)) => legacy_health_check_interval(minutes)?,
            Err(_) => return Err("invalid legacy provider policy"),
        };
        let rate_limit_protection = match row.try_get::<Option<i64>, _>("rate_limit_protection") {
            Ok(None | Some(0)) | Err(sqlx::Error::ColumnNotFound(_)) => false,
            // The legacy row mapping reads any other value as enabled.
            Ok(Some(_)) => true,
            Err(_) => return Err("invalid legacy provider policy"),
        };
        let queue_policy = legacy_queue_policy(rate_limit_protection, rate_limit_overrides.as_deref())?;
        let terminal = terminal_status_code(text("test_status")?.as_deref())?;
        let tenant = text("tenant_id")?.ok_or("legacy provider tenant is missing")?;
        let tenant_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_control_tenants WHERE id=? AND enabled=1").bind(&tenant).fetch_one(&mut *target).await.map_err(|_| "destination tenant schema unavailable")?;
        if tenant_exists != 1 { return Err("legacy provider tenant is unavailable"); }
        let node = if crate::product_provider::chat_url(&provider).is_some() || fixed_url.is_some() || muse_spark {
            None
        } else {
            Some(compatible_node(&mut target, &provider, &tenant).await?)
        };
        let (native_provider, upstream, protocol, node_id) = match node {
            Some(node) => (
                node.prefix,
                node.upstream_url,
                Some(node.protocol),
                Some(node.id),
            ),
            None if muse_spark => ("muse-spark-web".to_owned(), crate::muse_spark_web::GRAPHQL_URL.to_owned(), Some("openai".to_owned()), None),
            None => (
                provider.clone(),
                match fixed_url {
                    Some(url) => url,
                    None => crate::product_provider::chat_url(&provider)
                        .ok_or("legacy provider transport is unsupported")?
                        .to_owned(),
                },
                speech_url
                    .map(|_| "openai-speech".to_owned())
                    .or_else(|| transcription_url.map(|_| "openai-transcriptions".to_owned()))
                    .or_else(|| jina.then(|| "openai-embeddings".to_owned())),
                None,
            ),
        };
        let label = text("display_name")?.filter(|value| !value.trim().is_empty()).or(text("name")?.filter(|value| !value.trim().is_empty())).unwrap_or_else(|| id.to_owned());
        let label = label.trim();
        let email = text("email")?.unwrap_or_default();
        let email = email.trim();
        if crate::control_plane::validate_provider_label(label).is_err() || email.len() > 320 || email.chars().any(char::is_control) { return Err("invalid legacy provider identity"); }
        for table in ["redrouter_control_providers", "redrouter_control_provider_ownership", "redrouter_control_provider_auth", "redrouter_control_provider_oauth", "redrouter_control_provider_sessions", "redrouter_control_provider_protocols", "redrouter_control_provider_priorities", "redrouter_control_provider_defaults", "redrouter_control_provider_node_bindings", "redrouter_provider_model_rules"] {
            let column = if table == "redrouter_control_providers" { "id" } else { "provider_id" };
            let existing: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM \"{table}\" WHERE \"{column}\"=?")).bind(id).fetch_one(&mut *target).await.map_err(|_| "destination provider schema unavailable")?;
            if existing != 0 { return Err("destination provider already exists"); }
        }
        let credential = if keyless {
            Zeroizing::new(String::new())
        } else {
            let stored = Zeroizing::new(text("api_key")?.ok_or("legacy provider credential is missing")?);
            crate::product::decrypt(&stored, Some(storage_key))?
        };
        let credential = if muse_spark { Zeroizing::new(crate::muse_spark_web::adopted_credential(&credential, muse_authorization.as_deref().map(String::as_str), &muse_extra)) } else { credential };
        let credential = match &polly {
            Some((access, token)) => Zeroizing::new(match token {
                Some(token) => format!("{access}:{}:{token}", credential.trim()),
                None => format!("{access}:{}", credential.trim()),
            }),
            None => credential,
        };
        if (credential.is_empty() && !keyless) || credential.len() > 8192 { return Err("invalid legacy provider credential"); }
        // A UC connection imports only with a uc-direct key; the persona web
        // session (a Clerk credential) has no native equivalent.
        if provider == "uc" && !crate::media_providers::uc_direct_key(&credential) { return Err("legacy UC web session requires migration"); }
        let encrypted = crate::control_plane::encrypt(&credential, id, storage_key)?;
        sqlx::query("CREATE TABLE IF NOT EXISTS redrouter_legacy_provider_migration (provider_id TEXT PRIMARY KEY,source_enabled BIGINT NOT NULL)").execute(&mut *target).await.map_err(|_| "cannot initialize provider migration state")?;
        sqlx::query("INSERT INTO redrouter_legacy_provider_migration (provider_id,source_enabled) VALUES (?,?)").bind(id).bind(i64::from(source_enabled)).execute(&mut *target).await.map_err(|_| "provider migration state already exists")?;
        sqlx::query("INSERT INTO redrouter_control_providers (id,provider,upstream_url,credential_ciphertext,enabled,revision) VALUES (?,?,?,?,0,1)")
            .bind(id).bind(&native_provider).bind(&upstream).bind(&encrypted).execute(&mut *target).await.map_err(|_| "cannot write destination provider")?;
        record_imported_availability(&mut target, id, terminal, cooldown_until, backoff_level).await?;
        record_imported_concurrency(&mut target, id, max_concurrent).await?;
        record_imported_health_interval(&mut target, id, health_check_interval).await?;
        record_imported_group(&mut target, id, &tenant, group.as_deref()).await?;
        if auto_sync {
            record_model_auto_sync(&mut target, id).await?;
        }
        record_imported_queue_policy(&mut target, id, queue_policy).await?;
        if priority != 0 {
            sqlx::query("INSERT INTO redrouter_control_provider_priorities (record_id,provider_id,account_rank,revision) VALUES (?,?,?,1)").bind(format!("{id}:1")).bind(id).bind(priority).execute(&mut *target).await.map_err(|_| "cannot write provider priority")?;
        }
        if let Some(model) = default_model {
            sqlx::query("INSERT INTO redrouter_control_provider_defaults (record_id,provider_id,model_name,revision) VALUES (?,?,?,1)").bind(format!("{id}:1")).bind(id).bind(model).execute(&mut *target).await.map_err(|_| "cannot write provider default model")?;
        }
        sqlx::query("INSERT INTO redrouter_control_provider_ownership (provider_id,tenant_id,revision) VALUES (?,?,1)")
            .bind(id).bind(&tenant).execute(&mut *target).await.map_err(|_| "cannot write provider ownership")?;
        if !model_rules.is_empty() {
            let json = serde_json::to_string(&model_rules).map_err(|_| "invalid legacy model exclusions")?;
            sqlx::query("INSERT INTO redrouter_provider_model_rules(provider_id,tenant_id,patterns_json,revision) VALUES (?,?,?,1)")
                .bind(id).bind(&tenant).bind(json).execute(&mut *target).await.map_err(|_| "cannot preserve legacy model exclusions")?;
        }
        sqlx::query("INSERT INTO redrouter_control_provider_auth (record_id,provider_id,auth_scheme,label,account_email,expires_at_unix,revision) VALUES (?,?,?,?,?,0,1)")
            .bind(format!("{id}:1")).bind(id).bind(if keyless { "none" } else { "auto" }).bind(label).bind(email).execute(&mut *target).await.map_err(|_| "cannot write provider identity")?;
        if let Some(protocol) = protocol {
            sqlx::query("INSERT INTO redrouter_control_provider_protocols (record_id,provider_id,protocol,revision) VALUES (?,?,?,1)")
                .bind(format!("{id}:1")).bind(id).bind(protocol).execute(&mut *target).await.map_err(|_| "cannot write provider protocol")?;
        }
        if let Some(node_id) = node_id {
            sqlx::query("INSERT INTO redrouter_control_provider_node_bindings (record_id,provider_id,node_id,revision) VALUES (?,?,?,1)")
                .bind(format!("{id}:1")).bind(id).bind(node_id).execute(&mut *target).await.map_err(|_| "cannot bind provider definition")?;
        }
        Ok(ProviderImport { imported: 1, enabled: false, source_enabled })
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
                .map_err(|_| "cannot commit provider import")?;
            Ok(report)
        }
        Err(error) => {
            let _ = target.rollback().await;
            let _ = snapshot.rollback().await;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_rate_limit_overrides_become_the_queue_policy() {
        assert_eq!(legacy_queue_policy(false, None), Ok(None));
        assert_eq!(legacy_queue_policy(false, Some("{}")), Ok(None));
        // Non-positive overrides fall through, as legacy resolveOverride does.
        assert_eq!(legacy_queue_policy(false, Some(r#"{"rpm":0}"#)), Ok(None));
        assert_eq!(
            legacy_queue_policy(
                true,
                Some(r#"{"rpm":30,"minTime":250.7,"maxConcurrent":2,"maxWaitMs":9000,"tpm":1}"#)
            ),
            Ok(Some(crate::request_queue::ConnectionQueuePolicy {
                protection: true,
                requests_per_minute: Some(30),
                min_time_between_requests_ms: Some(250),
                concurrent_requests: Some(2),
                max_wait_ms: Some(9_000),
            }))
        );
        assert_eq!(
            legacy_queue_policy(false, Some(r#"{"executionMaxWaitMs":5}"#)),
            Ok(None)
        );
        assert!(legacy_queue_policy(false, Some("[1]")).is_err());
    }

    #[test]
    fn legacy_global_priority_is_validated_and_dropped() {
        for value in [None, Some(0), Some(1), Some(100_000)] {
            assert_eq!(legacy_global_priority(value), Ok(()));
        }
        for value in [Some(-1), Some(100_001)] {
            assert_eq!(
                legacy_global_priority(value),
                Err("invalid legacy provider global priority")
            );
        }
    }

    #[test]
    fn only_future_legacy_cooldowns_carry_over() {
        let now = 1_800_000_000_000;
        assert_eq!(
            pending_cooldown_ms(Some(" 2099-01-01T00:00:00.000Z "), now),
            Some(4_070_908_800_000)
        );
        assert_eq!(pending_cooldown_ms(Some("2020-01-01T00:00:00Z"), now), None);
        assert_eq!(pending_cooldown_ms(Some("not a date"), now), None);
        assert_eq!(pending_cooldown_ms(None, now), None);
    }

    #[test]
    fn legacy_health_states_map_to_native_terminal_statuses() {
        assert_eq!(terminal_status_code(Some("expired")), Ok(Some(401)));
        assert_eq!(
            terminal_status_code(Some("credits_exhausted")),
            Ok(Some(402))
        );
        assert_eq!(terminal_status_code(Some("deactivated")), Ok(Some(403)));
        assert_eq!(terminal_status_code(Some("degraded")), Ok(None));
        assert_eq!(terminal_status_code(None), Ok(None));
        assert!(terminal_status_code(Some("mystery")).is_err());
    }

    #[tokio::test]
    async fn a_terminal_state_wins_over_a_pending_cooldown() {
        let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        let future = 9_999_999_999_999;
        record_imported_availability(&mut db, "a", None, Some(future), 40)
            .await
            .unwrap();
        record_imported_availability(&mut db, "b", Some(403), Some(future), 2)
            .await
            .unwrap();
        record_imported_availability(&mut db, "c", None, None, 3)
            .await
            .unwrap();
        let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as("SELECT provider_id,cooldown_until_unix_ms,backoff_level,last_status FROM redrouter_provider_availability ORDER BY provider_id")
            .fetch_all(&mut db)
            .await
            .unwrap();
        assert_eq!(
            rows,
            vec![
                ("a".to_owned(), future, 16, 429),
                ("b".to_owned(), i64::MAX, 1, 403),
            ]
        );
    }
}
