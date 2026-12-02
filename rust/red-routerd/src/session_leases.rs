//! Exclusive managed session leases (legacy `/v1/session-leases`,
//! `src/lib/db/exclusiveConnectionLeases.ts`,
//! `src/sse/services/leaseContext.ts` and
//! `src/sse/services/exclusiveConnectionLeasePolicy.ts`).
//!
//! A key holding the `lease:exclusive` scope (and an explicit list of allowed
//! accounts) binds one account to a client-chosen lease owner: the owner id is
//! `vlo_` followed by 43 base64url characters and only its SHA-256 is stored.
//! A lease lives 120 seconds unless renewed, carries a generation that grows
//! per owner, and is the fence every managed chat request presents through the
//! `X-OmniRoute-Lease-Owner` and `X-OmniRoute-Lease-Generation` headers. An
//! actively leased account serves only its owner: every other request skips
//! it, and the xAI video routes refuse it.
//!
//! A managed request binds through its attempt order (the combo strategy,
//! after the quota preflight and without accounts in their provider
//! cooldown): the owner's account when it is among them, else the first free
//! one. A failed attempt moves the lease, within its generation, to the next
//! free account the request may still use (legacy `excludeConnectionIds`
//! with `transitionExclusiveConnectionLease`). Divergence: the bound account
//! is preferred across the whole combo, where the legacy preferred it within
//! the combo step that lists it.
use super::*;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_session_leases (id INTEGER PRIMARY KEY AUTOINCREMENT, lease_owner_hash TEXT NOT NULL CHECK (length(lease_owner_hash) = 64 AND lease_owner_hash = lower(lease_owner_hash)), api_key_id TEXT NOT NULL, provider TEXT NOT NULL, connection_id TEXT NOT NULL, generation INTEGER NOT NULL CHECK (generation > 0), state TEXT NOT NULL CHECK (state IN ('ACTIVE', 'RELEASED', 'EXPIRED', 'INVALIDATED')), acquired_at TEXT NOT NULL, renewed_at TEXT NOT NULL, expires_at TEXT NOT NULL, ended_at TEXT, end_reason TEXT)";
pub(crate) const CREATE_ACTIVE_OWNER_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS redrouter_session_leases_active_owner ON redrouter_session_leases (lease_owner_hash) WHERE state = 'ACTIVE'";
pub(crate) const CREATE_ACTIVE_CONNECTION_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS redrouter_session_leases_active_connection ON redrouter_session_leases (connection_id) WHERE state = 'ACTIVE'";
pub(crate) const CREATE_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_session_leases_history ON redrouter_session_leases (lease_owner_hash, generation, id)";
pub(crate) const CREATE_EXPIRY_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_session_leases_expiry ON redrouter_session_leases (state, expires_at)";
/// The legacy lease states (the table's `CHECK` constraint).
pub(crate) const STATES: [&str; 4] = ["ACTIVE", "RELEASED", "EXPIRED", "INVALIDATED"];

/// Legacy `LEASE_EXCLUSIVE_SCOPE`.
pub(crate) const LEASE_SCOPE: &str = "lease:exclusive";
/// Legacy `LEASE_OWNER_HEADER` and `LEASE_GENERATION_HEADER`.
const OWNER_HEADER: &str = "x-omniroute-lease-owner";
const GENERATION_HEADER: &str = "x-omniroute-lease-generation";
/// Legacy `DEFAULT_EXCLUSIVE_LEASE_TTL_MS`, `MIN_…` and `MAX_…`.
const DEFAULT_TTL_MS: i64 = 120_000;
const MIN_TTL_MS: i64 = 1_000;
const MAX_TTL_MS: i64 = 1_800_000;
/// JavaScript `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const STORAGE_UNAVAILABLE: &str = "session lease storage unavailable";
const COLUMNS: &str = "id, lease_owner_hash, api_key_id, provider, connection_id, generation, state, acquired_at, renewed_at, expires_at";

type LeaseRow = (
    i64,
    String,
    String,
    String,
    String,
    i64,
    String,
    String,
    String,
    String,
);

/// One lease row, without its end bookkeeping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lease {
    id: i64,
    owner_hash: String,
    api_key_id: String,
    provider: String,
    pub(crate) connection_id: String,
    generation: i64,
    state: String,
    acquired_at: String,
    renewed_at: String,
    expires_at: String,
}

impl Lease {
    fn from_row(row: LeaseRow) -> Self {
        Self {
            id: row.0,
            owner_hash: row.1,
            api_key_id: row.2,
            provider: row.3,
            connection_id: row.4,
            generation: row.5,
            state: row.6,
            acquired_at: row.7,
            renewed_at: row.8,
            expires_at: row.9,
        }
    }

    /// The legacy route's `lifecycle` projection.
    fn lifecycle(&self) -> Map<String, Value> {
        let mut body = Map::new();
        body.insert("state".into(), json!(self.state));
        body.insert("generation".into(), json!(self.generation));
        body.insert("acquiredAt".into(), json!(self.acquired_at));
        body.insert("renewedAt".into(), json!(self.renewed_at));
        body.insert("expiresAt".into(), json!(self.expires_at));
        body
    }
}

/// Whether a request acquires a lease (the lifecycle route) or presents one
/// (a managed chat request).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Acquire,
    Request,
}

/// The lease a managed request runs under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LeaseContext {
    owner_hash: String,
    generation: i64,
}

/// What selecting an account under a lease produced.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    Claimed(Lease),
    Required,
    Stale,
    Waiting {
        retry_after: Option<String>,
        eligible: usize,
    },
}

/// The legacy lease owner format: `vlo_` and 43 base64url characters.
pub(crate) fn valid_owner(value: &str) -> bool {
    value.len() == 47
        && value.starts_with("vlo_")
        && value[4..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Legacy `hashLeaseOwnerId`: the lowercase SHA-256 of a valid owner.
pub(crate) fn owner_hash(owner: &str) -> String {
    hex::encode(Sha256::digest(owner.as_bytes()))
}

/// Legacy `expiry`: the TTL clamped to 1 second through 30 minutes.
fn ttl_ms(requested: Option<i64>) -> i64 {
    requested
        .unwrap_or(DEFAULT_TTL_MS)
        .clamp(MIN_TTL_MS, MAX_TTL_MS)
}

/// A millisecond instant as JavaScript `toISOString` writes it.
fn iso(ms: i64) -> Result<String, &'static str> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .ok_or("invalid clock")
}

fn iso_ms(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// Legacy `buildErrorBody` with the `lease_error` classification.
fn lease_error(status: u16, code: &str, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
    (
        status,
        Json(json!({"error": {"message": message, "type": "lease_error", "code": code}})),
    )
        .into_response()
}

/// Legacy `buildManagedLeaseSelectionErrorResponse` for a fence failure: the
/// code is also the message, its underscores spaced.
fn selection_error(code: &str) -> Response {
    lease_error(409, code, &code.replace('_', " "))
}

/// Legacy `buildManagedLeaseSelectionErrorResponse` for missing capacity:
/// `Retry-After` is the earliest foreign lease expiry, 1 to 3600 seconds.
fn waiting_for_capacity(retry_after: Option<&str>, eligible: usize, now_ms: i64) -> Response {
    let seconds = retry_after.and_then(iso_ms).map_or(1, |expiry| {
        let remaining = expiry - now_ms;
        // Math.ceil of the remaining seconds.
        let ceil = remaining.div_euclid(1_000) + i64::from(remaining.rem_euclid(1_000) != 0);
        ceil.clamp(1, 3_600)
    });
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({
            "state": "WAITING_FOR_CAPACITY",
            "error": {
                "type": "lease_error",
                "code": "LEASE_CAPACITY_UNAVAILABLE",
                "message": "Exclusive managed session capacity is temporarily unavailable",
            },
            "reason": "NO_FREE_ELIGIBLE_CONNECTION",
            "retryAfter": seconds,
            "eligibleCount": eligible,
            "freeCount": 0,
        })),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    response
}

/// A boxed lease refusal (an axum response is too large for `Err`).
fn refuse(status: u16, code: &str, message: &str) -> Box<Response> {
    Box::new(lease_error(status, code, message))
}

/// Legacy `parseLeaseOwnerHeader`.
fn parse_owner(headers: &HeaderMap) -> Result<String, Box<Response>> {
    let owner = headers
        .get(OWNER_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or_default();
    if owner.is_empty() {
        return Err(refuse(
            400,
            "LEASE_CONTEXT_REQUIRED",
            "Explicit lease owner required",
        ));
    }
    if !valid_owner(owner) {
        return Err(refuse(
            400,
            "LEASE_CONTEXT_INVALID",
            "Malformed lease owner",
        ));
    }
    Ok(owner.to_owned())
}

/// Legacy `parseManagedLeaseRequestContext`.
fn parse_context(headers: &HeaderMap) -> Result<LeaseContext, Box<Response>> {
    let owner = parse_owner(headers)?;
    let raw = headers
        .get(GENERATION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or_default();
    let digits =
        !raw.is_empty() && !raw.starts_with('0') && raw.bytes().all(|byte| byte.is_ascii_digit());
    if !digits {
        return Err(refuse(
            400,
            "LEASE_CONTEXT_INVALID",
            "Positive lease generation required",
        ));
    }
    let generation = raw
        .parse::<i64>()
        .ok()
        .filter(|value| *value <= MAX_SAFE_INTEGER)
        .ok_or_else(|| {
            refuse(
                400,
                "LEASE_CONTEXT_INVALID",
                "The lease generation header is invalid",
            )
        })?;
    Ok(LeaseContext {
        owner_hash: owner_hash(&owner),
        generation,
    })
}

/// Legacy `isExclusiveLeaseManagedKey` and
/// `validateExclusiveLeaseKeyConfiguration`: none for an ordinary key.
fn managed_key(policy: &ClientPolicy) -> Option<Result<&str, Box<Response>>> {
    if !policy.has_scope(LEASE_SCOPE) {
        return None;
    }
    let identity = policy.identity()?;
    if policy.allowed_provider_ids().is_empty() {
        return Some(Err(refuse(
            403,
            "LEASE_KEY_CONFIGURATION_INVALID",
            "Exclusive lease keys require explicit allowed connections",
        )));
    }
    Some(Ok(identity.id.as_ref()))
}

/// Legacy `getProviderDisplayName` without a provider node: the generated
/// compatible-provider ids read as their family.
fn provider_display_name(provider: &str) -> String {
    let lower = provider.to_ascii_lowercase();
    let compatible = [
        "openai-compatible-chat-",
        "openai-compatible-responses-",
        "anthropic-compatible-",
    ]
    .iter()
    .filter_map(|prefix| lower.strip_prefix(prefix))
    .any(|tail| {
        !tail.is_empty()
            && tail
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    });
    if compatible {
        if provider.starts_with("anthropic-compatible-cc-") {
            return "CC Compatible".to_owned();
        }
        if provider.starts_with("openai-compatible-") {
            return "Compatible (openai)".to_owned();
        }
        if provider.starts_with("anthropic-compatible-") {
            return "Compatible (anthropic)".to_owned();
        }
    }
    provider.to_owned()
}

/// Legacy `configuredConnectionName`: an account name that is not an email
/// address, nor the generated email of an OAuth account.
fn connection_name(label: &str, email: Option<&str>, oauth: bool) -> Option<String> {
    let name = label.trim();
    if name.is_empty() || name.contains('@') {
        return None;
    }
    if oauth
        && email
            .map(str::trim)
            .is_some_and(|email| !email.is_empty() && email.to_lowercase() == name.to_lowercase())
    {
        return None;
    }
    Some(name.to_owned())
}

/// Serializes this instance's lease mutations; the unique active indexes
/// guard against other instances.
fn lease_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn expire(conn: &mut sqlx::AnyConnection, now: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE redrouter_session_leases SET state = 'EXPIRED', ended_at = $1, end_reason = 'TTL_EXPIRED' WHERE state = 'ACTIVE' AND expires_at <= $2")
        .bind(now)
        .bind(now)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

async fn active_by_owner(
    conn: &mut sqlx::AnyConnection,
    owner_hash: &str,
) -> Result<Option<Lease>, sqlx::Error> {
    sqlx::query_as::<_, LeaseRow>(&format!(
        "SELECT {COLUMNS} FROM redrouter_session_leases WHERE state = 'ACTIVE' AND lease_owner_hash = $1"
    ))
    .bind(owner_hash)
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(Lease::from_row))
}

async fn active_rows(conn: &mut sqlx::AnyConnection) -> Result<Vec<Lease>, sqlx::Error> {
    sqlx::query_as::<_, LeaseRow>(&format!(
        "SELECT {COLUMNS} FROM redrouter_session_leases WHERE state = 'ACTIVE'"
    ))
    .fetch_all(&mut *conn)
    .await
    .map(|rows| rows.into_iter().map(Lease::from_row).collect())
}

/// The latest row of an owner's generation (legacy `historical`).
async fn historical(
    conn: &mut sqlx::AnyConnection,
    owner_hash: &str,
    generation: i64,
) -> Result<Option<Lease>, sqlx::Error> {
    sqlx::query_as::<_, LeaseRow>(&format!(
        "SELECT {COLUMNS} FROM redrouter_session_leases WHERE lease_owner_hash = $1 AND generation = $2 ORDER BY id DESC LIMIT 1"
    ))
    .bind(owner_hash)
    .bind(generation)
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(Lease::from_row))
}

struct NewLease<'a> {
    owner_hash: &'a str,
    api_key_id: &'a str,
    provider: &'a str,
    connection_id: &'a str,
    generation: i64,
    now_ms: i64,
}

async fn insert(
    conn: &mut sqlx::AnyConnection,
    lease: &NewLease<'_>,
) -> Result<Lease, &'static str> {
    let now = iso(lease.now_ms)?;
    let expires = iso(lease.now_ms + ttl_ms(None))?;
    sqlx::query("INSERT INTO redrouter_session_leases (lease_owner_hash, api_key_id, provider, connection_id, generation, state, acquired_at, renewed_at, expires_at) VALUES ($1, $2, $3, $4, $5, 'ACTIVE', $6, $7, $8)")
        .bind(lease.owner_hash)
        .bind(lease.api_key_id)
        .bind(lease.provider)
        .bind(lease.connection_id)
        .bind(lease.generation)
        .bind(&now)
        .bind(&now)
        .bind(&expires)
        .execute(&mut *conn)
        .await
        .map_err(|_| "cannot write session lease")?;
    active_by_owner(conn, lease.owner_hash)
        .await
        .ok()
        .flatten()
        .ok_or(STORAGE_UNAVAILABLE)
}

impl ControlPlane {
    fn lease_pool(&self) -> Result<&sqlx::AnyPool, &'static str> {
        self.0.database.sql_pool().ok_or(STORAGE_UNAVAILABLE)
    }

    /// The accounts some owner leases right now. A store without the lease
    /// table (a backend other than SQLite) has none.
    pub(crate) async fn leased_connections(&self) -> Result<HashSet<String>, &'static str> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(HashSet::new());
        };
        let now = iso(unix_time_ms()?)?;
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT connection_id FROM redrouter_session_leases WHERE state = 'ACTIVE' AND expires_at > $1",
        )
        .bind(&now)
        .fetch_all(pool)
        .await;
        match rows {
            Ok(rows) => Ok(rows.into_iter().collect()),
            Err(_) if !self.0.database.is_sqlite().await => Ok(HashSet::new()),
            Err(_) => Err(STORAGE_UNAVAILABLE),
        }
    }

    /// Legacy `getExclusiveConnectionLeaseStatus`: the owner's live lease of
    /// this generation and key.
    async fn lease_status(
        &self,
        owner_hash: &str,
        generation: i64,
        key_id: &str,
    ) -> Result<Option<Lease>, &'static str> {
        let _guard = lease_lock().lock().await;
        let now = iso(unix_time_ms()?)?;
        let mut transaction = self
            .lease_pool()?
            .begin()
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        expire(&mut transaction, &now)
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        let lease = active_by_owner(&mut transaction, owner_hash)
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?
            .filter(|lease| {
                lease.generation == generation
                    && lease.api_key_id == key_id
                    && lease.expires_at > now
            });
        transaction
            .commit()
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        Ok(lease)
    }

    /// Legacy `renewExclusiveConnectionLease` and
    /// `releaseExclusiveConnectionLease`: none when the fence is stale. A
    /// repeated release answers the released lease.
    async fn end_or_renew_lease(
        &self,
        owner_hash: &str,
        generation: i64,
        key_id: &str,
        release: Option<&str>,
    ) -> Result<Option<Lease>, &'static str> {
        let _guard = lease_lock().lock().await;
        let now_ms = unix_time_ms()?;
        let now = iso(now_ms)?;
        let mut transaction = self
            .lease_pool()?
            .begin()
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        expire(&mut transaction, &now)
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        let changed = match release {
            Some(reason) => sqlx::query("UPDATE redrouter_session_leases SET state = 'RELEASED', ended_at = $1, end_reason = $2 WHERE lease_owner_hash = $3 AND generation = $4 AND api_key_id = $5 AND state = 'ACTIVE' AND expires_at > $6")
                .bind(&now)
                .bind(reason)
                .bind(owner_hash)
                .bind(generation)
                .bind(key_id)
                .bind(&now)
                .execute(&mut *transaction)
                .await,
            None => sqlx::query("UPDATE redrouter_session_leases SET renewed_at = $1, expires_at = $2 WHERE lease_owner_hash = $3 AND generation = $4 AND api_key_id = $5 AND state = 'ACTIVE' AND expires_at > $6")
                .bind(&now)
                .bind(iso(now_ms + ttl_ms(None))?)
                .bind(owner_hash)
                .bind(generation)
                .bind(key_id)
                .bind(&now)
                .execute(&mut *transaction)
                .await,
        }
        .map_err(|_| STORAGE_UNAVAILABLE)?
        .rows_affected()
            == 1;
        let row = historical(&mut transaction, owner_hash, generation)
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        transaction
            .commit()
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        let accepted = changed
            || (release.is_some()
                && row
                    .as_ref()
                    .is_some_and(|row| row.state == "RELEASED" && row.api_key_id == key_id));
        Ok(row.filter(|_| accepted))
    }

    /// Legacy `applyExclusiveConnectionLeasePolicy` followed by
    /// `mutateExclusiveConnectionLease`: the owner's account among the
    /// candidates (`(account, provider)` in selection order), else the first
    /// free one, which the lease then binds (acquired, or moved there).
    pub(crate) async fn claim_lease(
        &self,
        context: &LeaseContext,
        key_id: &str,
        mode: Mode,
        candidates: &[(String, String)],
    ) -> Result<Claim, &'static str> {
        let _guard = lease_lock().lock().await;
        let now_ms = unix_time_ms()?;
        let now = iso(now_ms)?;
        let mut transaction = self
            .lease_pool()?
            .begin()
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        expire(&mut transaction, &now)
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        let active = active_by_owner(&mut transaction, &context.owner_hash)
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        let claim = match (&active, mode) {
            (None, Mode::Request) => Claim::Required,
            (Some(lease), Mode::Request) if lease.generation != context.generation => Claim::Stale,
            (Some(lease), _) if lease.api_key_id != key_id => Claim::Stale,
            _ => {
                let rows = active_rows(&mut transaction)
                    .await
                    .map_err(|_| STORAGE_UNAVAILABLE)?;
                let bound = active.as_ref().and_then(|lease| {
                    candidates
                        .iter()
                        .any(|(id, _)| *id == lease.connection_id)
                        .then_some(lease)
                });
                let foreign = |id: &str| {
                    rows.iter()
                        .any(|row| row.connection_id == id && row.owner_hash != context.owner_hash)
                };
                let free = candidates.iter().find(|(id, _)| !foreign(id));
                let retry_after = rows
                    .iter()
                    .filter(|row| row.owner_hash != context.owner_hash)
                    .map(|row| row.expires_at.clone())
                    .min();
                match (bound, free) {
                    (Some(lease), _) => {
                        if mode == Mode::Acquire {
                            // Legacy REUSED: acquiring again refreshes the lease.
                            sqlx::query("UPDATE redrouter_session_leases SET renewed_at = $1, expires_at = $2 WHERE id = $3 AND state = 'ACTIVE'")
                                .bind(&now)
                                .bind(iso(now_ms + ttl_ms(None))?)
                                .bind(lease.id)
                                .execute(&mut *transaction)
                                .await
                                .map_err(|_| STORAGE_UNAVAILABLE)?;
                        }
                        let current = active_by_owner(&mut transaction, &context.owner_hash)
                            .await
                            .map_err(|_| STORAGE_UNAVAILABLE)?
                            .ok_or(STORAGE_UNAVAILABLE)?;
                        Claim::Claimed(current)
                    }
                    (None, None) => {
                        if let (Some(lease), Mode::Request) = (&active, mode) {
                            invalidate(&mut transaction, lease.id, "CONNECTION_INELIGIBLE", &now)
                                .await?;
                        }
                        Claim::Waiting {
                            retry_after,
                            eligible: candidates.len(),
                        }
                    }
                    (None, Some((connection_id, provider))) => {
                        let generation = match &active {
                            // Legacy transition: the lease moves within its generation.
                            Some(lease) => {
                                invalidate(
                                    &mut transaction,
                                    lease.id,
                                    "CONNECTION_INELIGIBLE",
                                    &now,
                                )
                                .await?;
                                lease.generation
                            }
                            None => {
                                let latest: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(generation), 0) FROM redrouter_session_leases WHERE lease_owner_hash = $1")
                                    .bind(&context.owner_hash)
                                    .fetch_one(&mut *transaction)
                                    .await
                                    .map_err(|_| STORAGE_UNAVAILABLE)?;
                                latest
                                    .checked_add(1)
                                    .filter(|next| *next <= MAX_SAFE_INTEGER)
                                    .ok_or("lease generation exhausted")?
                            }
                        };
                        Claim::Claimed(
                            insert(
                                &mut transaction,
                                &NewLease {
                                    owner_hash: &context.owner_hash,
                                    api_key_id: key_id,
                                    provider,
                                    connection_id,
                                    generation,
                                    now_ms,
                                },
                            )
                            .await?,
                        )
                    }
                }
            }
        };
        transaction
            .commit()
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        Ok(claim)
    }
}

async fn invalidate(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    reason: &str,
    now: &str,
) -> Result<(), &'static str> {
    sqlx::query("UPDATE redrouter_session_leases SET state = 'INVALIDATED', ended_at = $1, end_reason = $2 WHERE id = $3 AND state = 'ACTIVE'")
        .bind(now)
        .bind(reason)
        .bind(id)
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(|_| STORAGE_UNAVAILABLE)
}

/// The legacy lifecycle actions (`actionSchema`).
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Acquire(String),
    Status(i64),
    Renew(i64),
    Release(i64, &'static str),
}

fn parse_action(body: &Value) -> Option<Action> {
    let object = body.as_object()?;
    let generation = || {
        let value = object.get("generation")?;
        let number = value.as_f64()?;
        (number.fract() == 0.0 && number > 0.0 && number <= MAX_SAFE_INTEGER as f64)
            .then_some(number as i64)
    };
    match object.get("action")?.as_str()? {
        "acquire" => {
            let model = crate::audio_speech::js_trim(object.get("model")?.as_str()?);
            let length = model.encode_utf16().count();
            (1..=512)
                .contains(&length)
                .then(|| Action::Acquire(model.to_owned()))
        }
        "status" => generation().map(Action::Status),
        "renew" => generation().map(Action::Renew),
        "release" => {
            let generation = generation()?;
            let reason = match object.get("reason") {
                None => "OWNER_EXIT",
                Some(reason) => match reason.as_str()? {
                    "OWNER_EXIT" => "OWNER_EXIT",
                    "CLIENT_CANCELLED" => "CLIENT_CANCELLED",
                    _ => return None,
                },
            };
            Some(Action::Release(generation, reason))
        }
        _ => None,
    }
}

/// `POST /v1/session-leases` (legacy `src/app/api/v1/session-leases/route.ts`).
pub async fn lifecycle(State(state): State<ProxyState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let Some(control) = state.control_plane.clone() else {
        return crate::error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if crate::policy::extract_candidate(&headers, ProviderProtocol::OpenAi).is_none() {
        return lease_error(
            401,
            "LEASE_AUTHENTICATION_REQUIRED",
            "Authentication required",
        );
    }
    let policies = match control.client_policies().await {
        Ok(policies) => policies,
        Err(_) => {
            return lease_error(
                503,
                "LEASE_SERVICE_UNAVAILABLE",
                "Lease service unavailable",
            )
        }
    };
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let Some(policy) = clients.authenticate(&headers, ProviderProtocol::OpenAi) else {
        return lease_error(401, "LEASE_API_KEY_INVALID", "Invalid API key");
    };
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase());
    if content_type.as_deref() != Some("application/json") {
        return lease_error(
            415,
            "LEASE_CONTENT_TYPE_REQUIRED",
            "Content-Type must be application/json",
        );
    }
    let action = to_bytes(body, 64 * 1024)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .as_ref()
        .and_then(parse_action);
    let Some(action) = action else {
        return lease_error(
            400,
            "LEASE_ACTION_INVALID",
            "Invalid lease lifecycle action",
        );
    };
    // Legacy enforceApiKeyPolicy: the model must be one the key may use.
    if let Action::Acquire(model) = &action {
        if !policy.route_allowed(model) {
            return crate::error(StatusCode::FORBIDDEN, "Model is not allowed");
        }
    }
    let key_id = match managed_key(policy) {
        None => {
            return lease_error(
                403,
                "LEASE_SCOPE_REQUIRED",
                "The lease:exclusive scope is required",
            )
        }
        Some(Err(refusal)) => return *refusal,
        Some(Ok(key_id)) => key_id.to_owned(),
    };
    let owner = match parse_owner(&headers) {
        Ok(owner) => owner_hash(&owner),
        Err(refusal) => return *refusal,
    };
    let unavailable = || {
        lease_error(
            503,
            "LEASE_SERVICE_UNAVAILABLE",
            "Lease service unavailable",
        )
    };
    let stale = || lease_error(409, "LEASE_FENCE_STALE", "The lease generation is stale");
    match action {
        Action::Status(generation) => {
            let lease = match control.lease_status(&owner, generation, &key_id).await {
                Ok(Some(lease)) => lease,
                Ok(None) => return stale(),
                Err(_) => return unavailable(),
            };
            let tenant = policy
                .identity()
                .map_or("red", |identity| identity.tenant_id.as_ref());
            let display_name = match control.views(Some(tenant)).await {
                Ok(views) => views
                    .iter()
                    .find(|view| view.id == lease.connection_id)
                    .and_then(|view| {
                        connection_name(
                            &view.label,
                            view.account_email.as_deref(),
                            view.oauth_provider.is_some(),
                        )
                    }),
                Err(_) => return unavailable(),
            };
            let mut body = lease.lifecycle();
            body.insert(
                "connection".into(),
                json!({
                    "displayName": display_name,
                    "provider": provider_display_name(&lease.provider),
                }),
            );
            Json(Value::Object(body)).into_response()
        }
        Action::Renew(generation) | Action::Release(generation, _) => {
            let release = match action {
                Action::Release(_, reason) => Some(reason),
                _ => None,
            };
            match control
                .end_or_renew_lease(&owner, generation, &key_id, release)
                .await
            {
                Ok(Some(lease)) => Json(Value::Object(lease.lifecycle())).into_response(),
                Ok(None) => stale(),
                Err(_) => unavailable(),
            }
        }
        Action::Acquire(model) => {
            let tenant = policy
                .identity()
                .map_or("red", |identity| identity.tenant_id.as_ref());
            let targets = match control
                .direct_provider_targets(tenant, &model, ProviderProtocol::OpenAi, policy)
                .await
            {
                Ok(Some(targets)) => targets,
                Ok(None) | Err("invalid provider model") => {
                    return lease_error(400, "LEASE_MODEL_INVALID", "The model is unavailable")
                }
                Err("provider route forbidden") => {
                    return crate::error(StatusCode::FORBIDDEN, "Provider route is not allowed")
                }
                Err("provider route has no available accounts") => Vec::new(),
                Err(_) => return unavailable(),
            };
            let candidates = account_candidates(targets.iter());
            if candidates.is_empty() {
                return lease_error(
                    409,
                    "LEASE_NO_ELIGIBLE_CONNECTION",
                    "No eligible connection satisfies the managed key policy",
                );
            }
            let context = LeaseContext {
                owner_hash: owner,
                generation: 1,
            };
            match control
                .claim_lease(&context, &key_id, Mode::Acquire, &candidates)
                .await
            {
                Ok(Claim::Claimed(lease)) => Json(Value::Object(lease.lifecycle())).into_response(),
                Ok(Claim::Required) => selection_error("LEASE_REQUIRED"),
                Ok(Claim::Stale) => selection_error("LEASE_FENCE_STALE"),
                Ok(Claim::Waiting {
                    retry_after,
                    eligible,
                }) => waiting_for_capacity(
                    retry_after.as_deref(),
                    eligible,
                    unix_time_ms().unwrap_or_default(),
                ),
                Err(_) => unavailable(),
            }
        }
    }
}

/// The distinct accounts of the targets, in order, with their providers.
fn account_candidates<'a>(
    targets: impl Iterator<Item = &'a crate::ModelTarget>,
) -> Vec<(String, String)> {
    let mut candidates: Vec<(String, String)> = Vec::new();
    for target in targets {
        let Some(id) = target.provider_id.as_deref() else {
            continue;
        };
        if candidates.iter().any(|(seen, _)| seen == id) {
            continue;
        }
        let provider = target.provider_name.as_deref().unwrap_or_default();
        candidates.push((id.to_owned(), provider.to_owned()));
    }
    candidates
}

/// A managed request whose lease is claimed once its attempt order is
/// known.
pub(crate) struct PendingLease {
    context: LeaseContext,
    key_id: String,
}

/// A managed request's lease across its attempts (legacy
/// `getProviderCredentials` with the lease context, attempt by attempt).
pub(crate) struct ManagedLease {
    context: LeaseContext,
    key_id: String,
    /// The account the lease binds now.
    account: String,
    /// An attempt ran on that account since it was bound.
    tried: bool,
    /// The accounts attempts failed on (legacy `excludeConnectionIds`).
    failed: Vec<String>,
}

/// One lease claim of a managed request: the lease, else the legacy refusal.
async fn claim_for_request(
    control: &ControlPlane,
    context: &LeaseContext,
    key_id: &str,
    candidates: &[(String, String)],
) -> Result<Lease, Box<Response>> {
    let claim = control
        .claim_lease(context, key_id, Mode::Request, candidates)
        .await
        .map_err(|_| {
            refuse(
                503,
                "LEASE_SERVICE_UNAVAILABLE",
                "Lease service unavailable",
            )
        })?;
    match claim {
        Claim::Claimed(lease) => Ok(lease),
        Claim::Required => Err(Box::new(selection_error("LEASE_REQUIRED"))),
        Claim::Stale => Err(Box::new(selection_error("LEASE_FENCE_STALE"))),
        Claim::Waiting {
            retry_after,
            eligible: count,
        } => Err(Box::new(waiting_for_capacity(
            retry_after.as_deref(),
            count,
            unix_time_ms().unwrap_or_default(),
        ))),
    }
}

impl PendingLease {
    /// The first claim over the accounts in attempt order: the owner's
    /// account when it is among them, else the first free one.
    pub(crate) async fn bind<'a>(
        self,
        control: &ControlPlane,
        ordered: impl Iterator<Item = &'a crate::ModelTarget>,
    ) -> Result<ManagedLease, Box<Response>> {
        let candidates = account_candidates(ordered);
        if candidates.is_empty() {
            return Err(refuse(
                409,
                "LEASE_NO_ELIGIBLE_CONNECTION",
                "No eligible connection satisfies the managed key policy",
            ));
        }
        let lease = claim_for_request(control, &self.context, &self.key_id, &candidates).await?;
        Ok(ManagedLease {
            context: self.context,
            key_id: self.key_id,
            account: lease.connection_id,
            tried: false,
            failed: Vec::new(),
        })
    }
}

impl ManagedLease {
    /// The account the lease binds now.
    pub(crate) fn account(&self) -> &str {
        &self.account
    }

    /// Whether an attempt on `target` runs. The leased account runs (again,
    /// for a step retry); an account an attempt failed on never does. Once
    /// an attempt on the leased account failed (the loop moved on), the
    /// lease moves to the first free account among this target and the
    /// `remaining` ones, in attempt order, and only that account runs.
    pub(crate) async fn admit(
        &mut self,
        control: &ControlPlane,
        target: &crate::ModelTarget,
        remaining: &[&crate::ModelTarget],
    ) -> Result<bool, Box<Response>> {
        let Some(account) = target.provider_id.as_deref() else {
            return Ok(false);
        };
        if self.failed.iter().any(|failed| failed == account) {
            return Ok(false);
        }
        if account == self.account {
            self.tried = true;
            return Ok(true);
        }
        if !self.tried {
            return Ok(false);
        }
        self.failed.push(self.account.clone());
        let candidates: Vec<(String, String)> =
            account_candidates(std::iter::once(target).chain(remaining.iter().copied()))
                .into_iter()
                .filter(|(id, _)| !self.failed.contains(id))
                .collect();
        let lease = claim_for_request(control, &self.context, &self.key_id, &candidates).await?;
        self.account = lease.connection_id;
        self.tried = account == self.account;
        Ok(self.tried)
    }
}

/// The lease step of the proxy path, on the targets a request may use.
/// A managed key on a chat route gets its pending lease, claimed once the
/// attempt order is known; every other request skips accounts other owners
/// lease.
pub(crate) async fn apply_to_targets(
    control: &ControlPlane,
    policy: &ClientPolicy,
    headers: &HeaderMap,
    route: Option<&ModelRoute>,
    chat_route: bool,
    eligible: &mut Vec<&crate::ModelTarget>,
) -> Result<Option<PendingLease>, Box<Response>> {
    let managed = if chat_route {
        managed_key(policy)
    } else {
        None
    };
    let Some(managed) = managed else {
        if eligible.iter().all(|target| target.provider_id.is_none()) {
            return Ok(None);
        }
        let leased = control.leased_connections().await.map_err(|_| {
            Box::new(crate::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Session lease state unavailable",
            ))
        })?;
        if leased.is_empty() {
            return Ok(None);
        }
        let before = eligible.len();
        eligible.retain(|target| {
            target
                .provider_id
                .as_deref()
                .is_none_or(|id| !leased.contains(id))
        });
        if before > 0 && eligible.is_empty() {
            return Err(Box::new(crate::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Every eligible account is leased",
            )));
        }
        return Ok(None);
    };
    let key_id = managed?;
    let context = parse_context(headers)?;
    // Legacy isManagedComboUnsupported: fusion and context relay cannot keep
    // a lease, nor can the pipeline strategy; a request no route claims has
    // no account to bind.
    let unsupported = route.is_none_or(|route| {
        matches!(
            route.strategy,
            RouteStrategy::Fusion | RouteStrategy::ContextRelay | RouteStrategy::Pipeline
        )
    });
    if unsupported {
        return Err(refuse(
            409,
            "LEASE_UNSUPPORTED_ROUTE",
            "Managed leases do not support this route",
        ));
    }
    if account_candidates(eligible.iter().copied()).is_empty() {
        return Err(refuse(
            409,
            "LEASE_NO_ELIGIBLE_CONNECTION",
            "No eligible connection satisfies the managed key policy",
        ));
    }
    Ok(Some(PendingLease {
        context,
        key_id: key_id.to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "vlo_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";

    #[test]
    fn owners_follow_the_legacy_pattern_and_hash_to_lowercase_hex() {
        assert_eq!(OWNER.len(), 47);
        assert!(valid_owner(OWNER));
        assert!(valid_owner(
            "vlo_-_0123456789abcdefghijklmnopqrstuvwxyzABCDE"
        ));
        assert!(!valid_owner("vlo_short"));
        assert!(!valid_owner(&format!("{OWNER}x")));
        assert!(!valid_owner(
            "xlo_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ"
        ));
        assert!(!valid_owner(
            "vlo_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNO+Q"
        ));
        let hash = owner_hash(OWNER);
        assert_eq!(hash.len(), 64);
        assert_eq!(hash, hash.to_lowercase());
    }

    #[test]
    fn the_ttl_is_clamped_like_the_legacy_expiry() {
        assert_eq!(ttl_ms(None), 120_000);
        assert_eq!(ttl_ms(Some(10)), 1_000);
        assert_eq!(ttl_ms(Some(60_000)), 60_000);
        assert_eq!(ttl_ms(Some(99_999_999)), 1_800_000);
        assert_eq!(iso(0).unwrap(), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_ms("1970-01-01T00:00:01.500Z"), Some(1_500));
    }

    #[test]
    fn lifecycle_actions_follow_the_legacy_schema() {
        let parse = |body: Value| parse_action(&body);
        assert_eq!(
            parse(json!({"action":"acquire","model":"  openai/gpt-4o "})),
            Some(Action::Acquire("openai/gpt-4o".into()))
        );
        assert_eq!(parse(json!({"action":"acquire","model":"   "})), None);
        assert_eq!(
            parse(json!({"action":"acquire","model":"m".repeat(513)})),
            None
        );
        assert_eq!(
            parse(json!({"action":"status","generation":3})),
            Some(Action::Status(3))
        );
        assert_eq!(
            parse(json!({"action":"renew","generation":2.0})),
            Some(Action::Renew(2))
        );
        assert_eq!(parse(json!({"action":"renew","generation":0})), None);
        assert_eq!(parse(json!({"action":"renew","generation":1.5})), None);
        assert_eq!(parse(json!({"action":"renew","generation":"1"})), None);
        assert_eq!(
            parse(json!({"action":"release","generation":1})),
            Some(Action::Release(1, "OWNER_EXIT"))
        );
        assert_eq!(
            parse(json!({"action":"release","generation":1,"reason":"CLIENT_CANCELLED"})),
            Some(Action::Release(1, "CLIENT_CANCELLED"))
        );
        assert_eq!(
            parse(json!({"action":"release","generation":1,"reason":"OTHER"})),
            None
        );
        assert_eq!(parse(json!({"action":"steal"})), None);
        assert_eq!(parse(json!([])), None);
    }

    #[test]
    fn request_headers_carry_the_owner_and_a_positive_generation() {
        let headers = |owner: Option<&str>, generation: Option<&str>| {
            let mut map = HeaderMap::new();
            if let Some(owner) = owner {
                map.insert(OWNER_HEADER, HeaderValue::from_str(owner).unwrap());
            }
            if let Some(generation) = generation {
                map.insert(
                    GENERATION_HEADER,
                    HeaderValue::from_str(generation).unwrap(),
                );
            }
            map
        };
        let code = |result: Result<LeaseContext, Box<Response>>| match result {
            Ok(context) => format!("ok:{}", context.generation),
            Err(response) => response.status().as_u16().to_string(),
        };
        assert_eq!(
            code(parse_context(&headers(Some(OWNER), Some("7")))),
            "ok:7"
        );
        assert_eq!(code(parse_context(&headers(None, Some("1")))), "400");
        assert_eq!(
            code(parse_context(&headers(Some("vlo_bad"), Some("1")))),
            "400"
        );
        assert_eq!(code(parse_context(&headers(Some(OWNER), Some("0")))), "400");
        assert_eq!(
            code(parse_context(&headers(Some(OWNER), Some("01")))),
            "400"
        );
        assert_eq!(code(parse_context(&headers(Some(OWNER), None))), "400");
        assert_eq!(
            code(parse_context(&headers(
                Some(OWNER),
                Some("9007199254740992")
            ))),
            "400"
        );
    }

    #[test]
    fn status_names_follow_the_legacy_display_rules() {
        assert_eq!(provider_display_name("openai"), "openai");
        assert_eq!(
            provider_display_name("openai-compatible-chat-0f3a-11"),
            "Compatible (openai)"
        );
        assert_eq!(
            provider_display_name("anthropic-compatible-cc-abc"),
            "CC Compatible"
        );
        assert_eq!(
            provider_display_name("anthropic-compatible-12ab"),
            "Compatible (anthropic)"
        );
        assert_eq!(
            provider_display_name("openai-compatible-chat-xyz"),
            "openai-compatible-chat-xyz"
        );
        assert_eq!(connection_name(" Work ", None, false), Some("Work".into()));
        assert_eq!(connection_name("me@example.com", None, false), None);
        assert_eq!(connection_name("", None, false), None);
        assert_eq!(connection_name("Alice", Some("alice"), true), None);
        assert_eq!(
            connection_name("Alice", Some("alice"), false),
            Some("Alice".into())
        );
    }

    #[test]
    fn capacity_answers_carry_the_legacy_retry_after() {
        let response = waiting_for_capacity(Some("1970-01-01T00:00:10.200Z"), 2, 1_000);
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "10");
        let response = waiting_for_capacity(None, 1, 0);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        let response = waiting_for_capacity(Some("1970-01-02T00:00:00.000Z"), 1, 0);
        assert_eq!(response.headers()[header::RETRY_AFTER], "3600");
    }
}
