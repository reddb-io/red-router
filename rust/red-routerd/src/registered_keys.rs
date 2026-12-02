//! Registered key provisioning (legacy `src/lib/db/registeredKeys.ts`,
//! migration `008_registered_keys.sql` and the routes `/v1/registered-keys`,
//! `/v1/registered-keys/{id}`, `/v1/registered-keys/{id}/revoke`,
//! `/v1/quotas/check`, `/v1/providers/{provider}/limits` and
//! `/v1/accounts/{id}/limits`).
//!
//! A registered key is an `ork_` secret shown once at issue; only its SHA-256
//! and a 12-character display prefix are stored. Issuing checks the issuance
//! limits of the key's provider and account first (hourly, then daily, then
//! the active key count) and counts the new key in their windows, which reset
//! when the UTC day or hour changes. The legacy request path never accepts
//! these keys as client credentials, so neither does this one: the store is a
//! provisioning ledger with its quota checks.
//!
//! Requests follow the legacy `isAuthenticated` for `/api/v1/*`: a management
//! credential, or a client key. The store is instance-wide, so a client key
//! must belong to the default tenant (the legacy store is single tenant); a
//! tenant key would otherwise read and revoke another tenant's keys. Bodies
//! follow the legacy zod schemas and their `validateBody` details (pinned by
//! `registered_keys_oracle.json`). Unlike the legacy rows, listed keys never
//! include the stored hash. Issuing is serialized in the process, as the
//! synchronous legacy store was, so two concurrent issues cannot both pass a
//! limit.
use super::*;
use axum::{body::Bytes, extract::RawQuery};
use serde_json::{json, Map, Value};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_registered_keys (id TEXT PRIMARY KEY, key_hash TEXT NOT NULL UNIQUE, key_prefix TEXT NOT NULL, name TEXT NOT NULL, provider TEXT NOT NULL DEFAULT '', account_id TEXT NOT NULL DEFAULT '', is_active INTEGER NOT NULL DEFAULT 1, revoked_at TEXT, expires_at TEXT, idempotency_key TEXT UNIQUE, daily_budget BIGINT, hourly_budget BIGINT, daily_used BIGINT NOT NULL DEFAULT 0, hourly_used BIGINT NOT NULL DEFAULT 0, last_reset_day TEXT NOT NULL DEFAULT '', last_reset_hour TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL, updated_at TEXT NOT NULL)";
pub(crate) const CREATE_PROVIDER_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_registered_keys_provider ON redrouter_registered_keys (provider, is_active)";
pub(crate) const CREATE_ACCOUNT_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_registered_keys_account ON redrouter_registered_keys (account_id, is_active)";
/// Legacy `provider_key_limits` and `account_key_limits`, told apart by
/// `scope` (`provider` or `account`).
pub(crate) const CREATE_LIMITS: &str = "CREATE TABLE IF NOT EXISTS redrouter_registered_key_limits (scope TEXT NOT NULL, subject TEXT NOT NULL, max_active_keys BIGINT, daily_issue_limit BIGINT, hourly_issue_limit BIGINT, daily_issued BIGINT NOT NULL DEFAULT 0, hourly_issued BIGINT NOT NULL DEFAULT 0, last_reset_day TEXT NOT NULL DEFAULT '', last_reset_hour TEXT NOT NULL DEFAULT '', updated_at TEXT NOT NULL, PRIMARY KEY (scope, subject))";

const KEY_COLUMNS: &str = "id, key_prefix, name, provider, account_id, is_active, revoked_at, expires_at, idempotency_key, daily_budget, hourly_budget, daily_used, hourly_used, last_reset_day, last_reset_hour, created_at, updated_at";
const LIMIT_COLUMNS: &str = "subject, max_active_keys, daily_issue_limit, hourly_issue_limit, daily_issued, hourly_issued, last_reset_day, last_reset_hour, updated_at";
/// Legacy `generateRawKey`: `ork_` and 24 random bytes in base64url.
const SECRET_PREFIX: &str = "ork_";
const DISPLAY_PREFIX_LEN: usize = 12;
/// Legacy `listRegisteredKeys` page.
const LIST_LIMIT: i64 = 500;
/// `Number.MAX_SAFE_INTEGER`, the zod `int()` bound.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

static ISSUE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The legacy issuance limit scopes.
#[derive(Clone, Copy)]
enum Scope {
    Provider,
    Account,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Account => "account",
        }
    }

    /// The key column the active count filters on.
    fn key_column(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Account => "account_id",
        }
    }

    /// The field naming the subject in a limits view.
    fn field(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Account => "accountId",
        }
    }

    fn quota_code(self) -> &'static str {
        match self {
            Self::Provider => "PROVIDER_QUOTA_EXCEEDED",
            Self::Account => "ACCOUNT_QUOTA_EXCEEDED",
        }
    }
}

/// The clock readings the legacy store writes: `datetime('now')`, the
/// `toISOString()` instant and the day and hour window keys.
struct Now {
    sql: String,
    iso: String,
    day: String,
    hour: String,
}

impl Now {
    fn at(unix_ms: i64) -> Self {
        let at = chrono::DateTime::from_timestamp_millis(unix_ms).unwrap_or_default();
        let iso = at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        Self {
            sql: at.format("%Y-%m-%d %H:%M:%S").to_string(),
            day: iso[..10].to_owned(),
            hour: iso[..13].to_owned(),
            iso,
        }
    }

    fn read() -> Result<Self, Failure> {
        unix_time_ms()
            .map(Self::at)
            .map_err(|_| failed("Clock unavailable"))
    }
}

fn flat(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

/// A refused request, in the legacy body shape of its route.
enum Failure {
    /// `{"error": message}`.
    Flat(StatusCode, &'static str),
    /// The native control-plane error.
    Native(StatusCode, &'static str),
    Unauthenticated,
}

impl Failure {
    fn response(self) -> Response {
        match self {
            Self::Flat(status, message) => flat(status, message),
            Self::Native(status, message) => api_error(status, message),
            Self::Unauthenticated => (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": {"message": "Authentication required"}})),
            )
                .into_response(),
        }
    }
}

fn failed(message: &'static str) -> Failure {
    Failure::Flat(StatusCode::INTERNAL_SERVER_ERROR, message)
}

/// A management credential, or a client key of the default tenant: the
/// legacy `/api/v1/*` credentials over instance-wide state, which a tenant
/// key must not read.
pub(crate) async fn instance_caller(
    control: &ControlPlane,
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<bool, &'static str> {
    if control.authorized_admin_actor(headers).await.is_some() {
        return Ok(true);
    }
    let policies = control.client_policies().await?;
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    Ok(clients
        .authenticate(headers, ProviderProtocol::OpenAi)
        .is_some_and(|policy| {
            policy
                .identity()
                .is_none_or(|identity| identity.tenant_id.as_ref() == "red")
        }))
}

/// Legacy `isAuthenticated` over `/api/v1/*`: a management credential, or a
/// client key of the default tenant.
async fn authorize(state: &ProxyState, headers: &HeaderMap) -> Result<sqlx::AnyPool, Failure> {
    let Some(control) = &state.control_plane else {
        return Err(Failure::Native(
            StatusCode::NOT_FOUND,
            "Management API is disabled",
        ));
    };
    let admitted = instance_caller(control, state, headers)
        .await
        .map_err(|_| failed("Authentication unavailable"))?;
    if !admitted {
        return Err(Failure::Unauthenticated);
    }
    control
        .0
        .database
        .sql_pool()
        .cloned()
        .ok_or(Failure::Native(
            StatusCode::SERVICE_UNAVAILABLE,
            "Registered keys require SQL storage",
        ))
}

// ---- validation (the legacy zod schemas) ----------------------------------

fn type_name(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

#[derive(Default)]
struct Issues(Vec<Value>);

impl Issues {
    fn push(&mut self, field: &str, message: String) {
        self.0.push(json!({"field": field, "message": message}));
    }

    fn into_result<T>(self, value: T) -> Result<T, Value> {
        if self.0.is_empty() {
            Ok(value)
        } else {
            Err(json!({"message": "Invalid request", "details": self.0}))
        }
    }
}

fn expected(kind: &str, value: Option<&Value>) -> String {
    format!(
        "Invalid input: expected {kind}, received {}",
        type_name(value)
    )
}

/// `z.string().min(min).max(max)`, lengths in code points as zod counts them.
fn string_field(
    object: &Map<String, Value>,
    field: &str,
    min: usize,
    max: Option<usize>,
    issues: &mut Issues,
) -> Option<String> {
    let value = object.get(field)?;
    let Value::String(text) = value else {
        issues.push(field, expected("string", Some(value)));
        return None;
    };
    let length = text.chars().count();
    if length < min {
        issues.push(
            field,
            format!("Too small: expected string to have >={min} characters"),
        );
        return None;
    }
    if let Some(max) = max.filter(|max| length > *max) {
        issues.push(
            field,
            format!("Too big: expected string to have <={max} characters"),
        );
        return None;
    }
    Some(text.clone())
}

/// `z.number().int().positive()`, optionally `.nullable()`: `Some(None)` is
/// an explicit null.
fn positive_int_field(
    object: &Map<String, Value>,
    field: &str,
    nullable: bool,
    issues: &mut Issues,
) -> Option<Option<i64>> {
    let value = object.get(field)?;
    if value.is_null() && nullable {
        return Some(None);
    }
    let Some(number) = value.as_f64() else {
        issues.push(field, expected("number", Some(value)));
        return None;
    };
    if number.fract() != 0.0 {
        issues.push(field, expected("int", Some(value)));
        return None;
    }
    if number > MAX_SAFE_INTEGER {
        issues.push(
            field,
            "Too big: expected int to be <=9007199254740991".to_owned(),
        );
        return None;
    }
    if number < -MAX_SAFE_INTEGER {
        issues.push(
            field,
            "Too small: expected int to be >=-9007199254740991".to_owned(),
        );
        return None;
    }
    if number <= 0.0 {
        issues.push(field, "Too small: expected number to be >0".to_owned());
        return None;
    }
    Some(Some(number as i64))
}

fn digits(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// zod v4 `z.string().datetime({ offset: true })`: a valid calendar date,
/// `T`, a time with seconds and optional fraction, and `Z` or `±HH:MM`.
fn iso_datetime(text: &str) -> bool {
    let bytes = text.as_bytes();
    if !text.is_ascii()
        || bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
    {
        return false;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (
        digits(&text[..4]),
        digits(&text[5..7]),
        digits(&text[8..10]),
    ) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if !(1..=days).contains(&day) {
        return false;
    }
    let (Some(hour), Some(minute), Some(second)) = (
        digits(&text[11..13]),
        digits(&text[14..16]),
        digits(&text[17..19]),
    ) else {
        return false;
    };
    if hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let end = fraction
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(fraction.len());
        if end == 0 {
            return false;
        }
        rest = &fraction[end..];
    }
    if rest == "Z" {
        return true;
    }
    let offset = rest.as_bytes();
    if offset.len() != 6 || !matches!(offset[0], b'+' | b'-') || offset[3] != b':' {
        return false;
    }
    matches!(
        (digits(&rest[1..3]), digits(&rest[4..6])),
        (Some(hours), Some(minutes)) if hours <= 23 && minutes <= 59
    )
}

fn body_object(value: &Value) -> Result<&Map<String, Value>, Value> {
    match value {
        Value::Object(object) => Ok(object),
        other => Err(json!({
            "message": "Invalid request",
            "details": [{"field": "", "message": expected("object", Some(other))}],
        })),
    }
}

/// Legacy `issueKeySchema`.
#[derive(Debug, PartialEq)]
struct IssueInput {
    name: String,
    provider: String,
    account_id: String,
    idempotency_key: Option<String>,
    expires_at: Option<String>,
    daily_budget: Option<i64>,
    hourly_budget: Option<i64>,
}

fn parse_issue(value: &Value) -> Result<IssueInput, Value> {
    let object = body_object(value)?;
    let mut issues = Issues::default();
    let name = match object.get("name") {
        None => {
            issues.push("name", expected("string", None));
            None
        }
        Some(_) => string_field(object, "name", 1, Some(120), &mut issues),
    };
    let provider = string_field(object, "provider", 0, Some(80), &mut issues);
    let account_id = string_field(object, "accountId", 0, Some(120), &mut issues);
    let idempotency_key = string_field(object, "idempotencyKey", 0, Some(256), &mut issues);
    let expires_at = string_field(object, "expiresAt", 0, None, &mut issues);
    let expires_at = match expires_at {
        Some(text) if !iso_datetime(&text) => {
            issues.push("expiresAt", "Invalid ISO datetime".to_owned());
            None
        }
        other => other,
    };
    let daily_budget = positive_int_field(object, "dailyBudget", false, &mut issues).flatten();
    let hourly_budget = positive_int_field(object, "hourlyBudget", false, &mut issues).flatten();
    let input = IssueInput {
        name: name.unwrap_or_default(),
        provider: provider.unwrap_or_default(),
        account_id: account_id.unwrap_or_default(),
        idempotency_key,
        expires_at,
        daily_budget,
        hourly_budget,
    };
    issues.into_result(input)
}

/// Legacy `limitsSchema`: an omitted field is stored as null.
#[derive(Debug, PartialEq)]
struct LimitsInput {
    max_active_keys: Option<i64>,
    daily_issue_limit: Option<i64>,
    hourly_issue_limit: Option<i64>,
}

fn parse_limits(value: &Value) -> Result<LimitsInput, Value> {
    let object = body_object(value)?;
    let mut issues = Issues::default();
    let mut field = |name: &str| positive_int_field(object, name, true, &mut issues).flatten();
    let input = LimitsInput {
        max_active_keys: field("maxActiveKeys"),
        daily_issue_limit: field("dailyIssueLimit"),
        hourly_issue_limit: field("hourlyIssueLimit"),
    };
    issues.into_result(input)
}

/// The JSON body, or the legacy 400 for an unreadable one.
fn json_body(body: &[u8]) -> Result<Value, Failure> {
    serde_json::from_slice(body)
        .map_err(|_| Failure::Flat(StatusCode::BAD_REQUEST, "Invalid JSON body"))
}

fn invalid(details: Value) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": details}))).into_response()
}

/// The first value of each query parameter, as `searchParams.get` reads it.
fn query_value(raw: Option<&str>, name: &str) -> Option<String> {
    url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

// ---- storage ----------------------------------------------------------------

type Tx<'a> = sqlx::Transaction<'a, sqlx::Any>;

fn key_view(row: &sqlx::any::AnyRow) -> Result<Value, sqlx::Error> {
    use sqlx::Row;
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "keyPrefix": row.try_get::<String, _>("key_prefix")?,
        "name": row.try_get::<String, _>("name")?,
        "provider": row.try_get::<String, _>("provider")?,
        "accountId": row.try_get::<String, _>("account_id")?,
        "isActive": row.try_get::<i64, _>("is_active")? == 1,
        "revokedAt": row.try_get::<Option<String>, _>("revoked_at")?,
        "expiresAt": row.try_get::<Option<String>, _>("expires_at")?,
        "idempotencyKey": row.try_get::<Option<String>, _>("idempotency_key")?,
        "dailyBudget": row.try_get::<Option<i64>, _>("daily_budget")?,
        "hourlyBudget": row.try_get::<Option<i64>, _>("hourly_budget")?,
        "dailyUsed": row.try_get::<i64, _>("daily_used")?,
        "hourlyUsed": row.try_get::<i64, _>("hourly_used")?,
        "lastResetDay": row.try_get::<String, _>("last_reset_day")?,
        "lastResetHour": row.try_get::<String, _>("last_reset_hour")?,
        "createdAt": row.try_get::<String, _>("created_at")?,
        "updatedAt": row.try_get::<String, _>("updated_at")?,
    }))
}

fn limits_view(scope: Scope, row: &sqlx::any::AnyRow) -> Result<Value, sqlx::Error> {
    use sqlx::Row;
    let mut view = json!({
        "maxActiveKeys": row.try_get::<Option<i64>, _>("max_active_keys")?,
        "dailyIssueLimit": row.try_get::<Option<i64>, _>("daily_issue_limit")?,
        "hourlyIssueLimit": row.try_get::<Option<i64>, _>("hourly_issue_limit")?,
        "dailyIssued": row.try_get::<i64, _>("daily_issued")?,
        "hourlyIssued": row.try_get::<i64, _>("hourly_issued")?,
        "lastResetDay": row.try_get::<String, _>("last_reset_day")?,
        "lastResetHour": row.try_get::<String, _>("last_reset_hour")?,
        "updatedAt": row.try_get::<String, _>("updated_at")?,
    });
    view[scope.field()] = json!(row.try_get::<String, _>("subject")?);
    Ok(view)
}

async fn limits_row(
    executor: impl sqlx::Executor<'_, Database = sqlx::Any>,
    scope: Scope,
    subject: &str,
) -> Result<Option<sqlx::any::AnyRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {LIMIT_COLUMNS} FROM redrouter_registered_key_limits WHERE scope = $1 AND subject = $2"
    ))
    .bind(scope.as_str())
    .bind(subject)
    .fetch_optional(executor)
    .await
}

/// Legacy `maybeResetWindow`.
async fn reset_window(
    tx: &mut Tx<'_>,
    scope: Scope,
    subject: &str,
    now: &Now,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE redrouter_registered_key_limits SET daily_issued = CASE WHEN last_reset_day <> $1 THEN 0 ELSE daily_issued END, hourly_issued = CASE WHEN last_reset_hour <> $2 THEN 0 ELSE hourly_issued END, last_reset_day = $3, last_reset_hour = $4 WHERE scope = $5 AND subject = $6")
        .bind(&now.day)
        .bind(&now.hour)
        .bind(&now.day)
        .bind(&now.hour)
        .bind(scope.as_str())
        .bind(subject)
        .execute(&mut **tx)
        .await
        .map(|_| ())
}

/// A refused quota check: its code and message.
#[derive(Debug, PartialEq)]
struct Exceeded {
    code: &'static str,
    message: String,
}

/// Legacy `checkQuota` for one scope.
async fn check_scope(
    tx: &mut Tx<'_>,
    scope: Scope,
    subject: &str,
    now: &Now,
) -> Result<Option<Exceeded>, sqlx::Error> {
    use sqlx::Row;
    reset_window(tx, scope, subject, now).await?;
    let Some(row) = limits_row(&mut **tx, scope, subject).await? else {
        return Ok(None);
    };
    let label = scope.as_str();
    let issued = |limit: &str, count: &str| -> Result<Option<(i64, i64)>, sqlx::Error> {
        let limit: Option<i64> = row.try_get(limit)?;
        let count: i64 = row.try_get(count)?;
        Ok(limit.map(|limit| (limit, count)))
    };
    for (window, limit, count) in [
        ("Hourly", "hourly_issue_limit", "hourly_issued"),
        ("Daily", "daily_issue_limit", "daily_issued"),
    ] {
        if let Some((limit, count)) = issued(limit, count)? {
            if count >= limit {
                return Ok(Some(Exceeded {
                    code: scope.quota_code(),
                    message: format!(
                        "{window} issue limit ({limit}) reached for {label} '{subject}'"
                    ),
                }));
            }
        }
    }
    if let Some(maximum) = row.try_get::<Option<i64>, _>("max_active_keys")? {
        let active: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM redrouter_registered_keys WHERE {} = $1 AND is_active = 1",
            scope.key_column()
        ))
        .bind(subject)
        .fetch_one(&mut **tx)
        .await?;
        if active >= maximum {
            return Ok(Some(Exceeded {
                code: "MAX_ACTIVE_KEYS_EXCEEDED",
                message: format!("Max active keys ({maximum}) reached for {label} '{subject}'"),
            }));
        }
    }
    Ok(None)
}

/// Legacy `checkQuota`: the provider first, then the account; an empty
/// subject is not checked.
async fn check_quota(
    tx: &mut Tx<'_>,
    provider: &str,
    account_id: &str,
    now: &Now,
) -> Result<Option<Exceeded>, sqlx::Error> {
    for (scope, subject) in [(Scope::Provider, provider), (Scope::Account, account_id)] {
        if subject.is_empty() {
            continue;
        }
        if let Some(exceeded) = check_scope(tx, scope, subject, now).await? {
            return Ok(Some(exceeded));
        }
    }
    Ok(None)
}

/// Legacy issuance counter increment.
async fn count_issue(
    tx: &mut Tx<'_>,
    scope: Scope,
    subject: &str,
    now: &Now,
) -> Result<(), sqlx::Error> {
    reset_window(tx, scope, subject, now).await?;
    sqlx::query("INSERT INTO redrouter_registered_key_limits (scope, subject, daily_issued, hourly_issued, last_reset_day, last_reset_hour, updated_at) VALUES ($1, $2, 1, 1, $3, $4, $5) ON CONFLICT (scope, subject) DO UPDATE SET daily_issued = redrouter_registered_key_limits.daily_issued + 1, hourly_issued = redrouter_registered_key_limits.hourly_issued + 1, updated_at = $6")
        .bind(scope.as_str())
        .bind(subject)
        .bind(&now.day)
        .bind(&now.hour)
        .bind(&now.sql)
        .bind(&now.sql)
        .execute(&mut **tx)
        .await
        .map(|_| ())
}

async fn key_row(
    executor: impl sqlx::Executor<'_, Database = sqlx::Any>,
    column: &str,
    value: &str,
) -> Result<Option<sqlx::any::AnyRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {KEY_COLUMNS} FROM redrouter_registered_keys WHERE {column} = $1"
    ))
    .bind(value)
    .fetch_optional(executor)
    .await
}

enum Issued {
    Refused(Exceeded),
    Conflict(Value),
    Created { view: Value, secret: String },
}

async fn issue(pool: &sqlx::AnyPool, input: &IssueInput, now: &Now) -> Result<Issued, Failure> {
    let storage = |_| failed("Failed to issue key");
    let _serial = ISSUE_LOCK.lock().await;
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| failed("Quota check failed"))?;
    let exceeded = check_quota(&mut tx, &input.provider, &input.account_id, now)
        .await
        .map_err(|_| failed("Quota check failed"))?;
    if let Some(exceeded) = exceeded {
        tx.commit()
            .await
            .map_err(|_| failed("Quota check failed"))?;
        return Ok(Issued::Refused(exceeded));
    }
    if let Some(idempotency_key) = input
        .idempotency_key
        .as_deref()
        .filter(|key| !key.is_empty())
    {
        if let Some(existing) = key_row(&mut *tx, "idempotency_key", idempotency_key)
            .await
            .map_err(storage)?
        {
            let view = key_view(&existing).map_err(storage)?;
            tx.commit().await.map_err(storage)?;
            return Ok(Issued::Conflict(view));
        }
    }
    let secret = format!(
        "{SECRET_PREFIX}{}",
        random_token(24).map_err(|_| failed("Failed to issue key"))?
    );
    let id = random_uuid_v4().map_err(|_| failed("Failed to issue key"))?;
    sqlx::query("INSERT INTO redrouter_registered_keys (id, key_hash, key_prefix, name, provider, account_id, idempotency_key, expires_at, daily_budget, hourly_budget, last_reset_day, last_reset_hour, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)")
        .bind(&id)
        .bind(hex::encode(Sha256::digest(secret.as_bytes())))
        .bind(&secret[..DISPLAY_PREFIX_LEN])
        .bind(&input.name)
        .bind(&input.provider)
        .bind(&input.account_id)
        .bind(&input.idempotency_key)
        .bind(&input.expires_at)
        .bind(input.daily_budget)
        .bind(input.hourly_budget)
        .bind(&now.day)
        .bind(&now.hour)
        .bind(&now.sql)
        .bind(&now.sql)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    for (scope, subject) in [
        (Scope::Provider, &input.provider),
        (Scope::Account, &input.account_id),
    ] {
        if !subject.is_empty() {
            count_issue(&mut tx, scope, subject, now)
                .await
                .map_err(storage)?;
        }
    }
    let created = key_row(&mut *tx, "id", &id)
        .await
        .map_err(storage)?
        .ok_or_else(|| failed("Failed to issue key"))?;
    let view = key_view(&created).map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    Ok(Issued::Created { view, secret })
}

/// Legacy `revokeRegisteredKey`: only an active key is revoked.
async fn revoke(pool: &sqlx::AnyPool, id: &str, now: &Now) -> Result<bool, sqlx::Error> {
    sqlx::query("UPDATE redrouter_registered_keys SET is_active = 0, revoked_at = $1, updated_at = $2 WHERE id = $3 AND is_active = 1")
        .bind(&now.sql)
        .bind(&now.sql)
        .bind(id)
        .execute(pool)
        .await
        .map(|result| result.rows_affected() > 0)
}

// ---- routes -------------------------------------------------------------------

/// Legacy `GET /v1/registered-keys`: newest first, at most 500, optionally
/// by `provider` and `accountId`.
pub async fn list(
    State(state): State<ProxyState>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let pool = match authorize(&state, &headers).await {
        Ok(pool) => pool,
        Err(failure) => return failure.response(),
    };
    let provider = query_value(query.as_deref(), "provider").filter(|value| !value.is_empty());
    let account_id = query_value(query.as_deref(), "accountId").filter(|value| !value.is_empty());
    let mut sql = format!("SELECT {KEY_COLUMNS} FROM redrouter_registered_keys WHERE 1 = 1");
    let mut arguments = Vec::new();
    for (column, value) in [("provider", provider), ("account_id", account_id)] {
        if let Some(value) = value {
            arguments.push(value);
            sql.push_str(&format!(" AND {column} = ${}", arguments.len()));
        }
    }
    sql.push_str(&format!(
        " ORDER BY created_at DESC, rowid ASC LIMIT {LIST_LIMIT}"
    ));
    let mut statement = sqlx::query(&sql);
    for argument in &arguments {
        statement = statement.bind(argument);
    }
    let keys = statement
        .fetch_all(&pool)
        .await
        .and_then(|rows| rows.iter().map(key_view).collect::<Result<Vec<_>, _>>());
    match keys {
        Ok(keys) => Json(json!({"total": keys.len(), "keys": keys})).into_response(),
        Err(_) => failed("Failed to list registered keys").response(),
    }
}

/// Legacy `POST /v1/registered-keys`: checks the quotas, then issues the
/// key and shows its secret once.
pub async fn create(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let pool = match authorize(&state, &headers).await {
        Ok(pool) => pool,
        Err(failure) => return failure.response(),
    };
    let input = match json_body(&body).map(|value| parse_issue(&value)) {
        Ok(Ok(input)) => input,
        Ok(Err(details)) => return invalid(details),
        Err(failure) => return failure.response(),
    };
    let now = match Now::read() {
        Ok(now) => now,
        Err(failure) => return failure.response(),
    };
    match issue(&pool, &input, &now).await {
        Ok(Issued::Refused(exceeded)) => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": exceeded.message, "errorCode": exceeded.code})),
        )
            .into_response(),
        Ok(Issued::Conflict(existing)) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "Idempotency key already used",
                "errorCode": "IDEMPOTENCY_CONFLICT",
                "existing": existing,
            })),
        )
            .into_response(),
        Ok(Issued::Created { view, secret }) => {
            let mut response = (
                StatusCode::CREATED,
                Json(json!({
                    "key": secret,
                    "keyId": view["id"],
                    "keyPrefix": view["keyPrefix"],
                    "name": view["name"],
                    "provider": view["provider"],
                    "accountId": view["accountId"],
                    "expiresAt": view["expiresAt"],
                    "createdAt": view["createdAt"],
                    "warning": "Store this key securely — it will not be shown again.",
                })),
            )
                .into_response();
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(failure) => failure.response(),
    }
}

/// Legacy `GET /v1/registered-keys/{id}`.
pub async fn get(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let pool = match authorize(&state, &headers).await {
        Ok(pool) => pool,
        Err(failure) => return failure.response(),
    };
    let found = key_row(&pool, "id", &id)
        .await
        .and_then(|row| row.as_ref().map(key_view).transpose());
    match found {
        Ok(Some(key)) => Json(json!({"key": key})).into_response(),
        Ok(None) => flat(StatusCode::NOT_FOUND, "Key not found"),
        Err(_) => failed("Failed to read registered key").response(),
    }
}

/// Legacy `DELETE /v1/registered-keys/{id}` and
/// `POST /v1/registered-keys/{id}/revoke`.
pub async fn revoke_key(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let pool = match authorize(&state, &headers).await {
        Ok(pool) => pool,
        Err(failure) => return failure.response(),
    };
    let now = match Now::read() {
        Ok(now) => now,
        Err(failure) => return failure.response(),
    };
    match revoke(&pool, &id, &now).await {
        Ok(true) => Json(json!({"success": true, "id": id, "revokedAt": now.iso})).into_response(),
        Ok(false) => flat(StatusCode::NOT_FOUND, "Key not found or already revoked"),
        Err(_) => failed("Failed to revoke registered key").response(),
    }
}

/// Legacy `GET /v1/quotas/check`: whether a key could be issued now.
pub async fn check(
    State(state): State<ProxyState>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let pool = match authorize(&state, &headers).await {
        Ok(pool) => pool,
        Err(failure) => return failure.response(),
    };
    let provider = query_value(query.as_deref(), "provider").unwrap_or_default();
    let account_id = query_value(query.as_deref(), "accountId").unwrap_or_default();
    let now = match Now::read() {
        Ok(now) => now,
        Err(failure) => return failure.response(),
    };
    let checked = async {
        let mut tx = pool.begin().await?;
        let exceeded = check_quota(&mut tx, &provider, &account_id, &now).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(exceeded)
    }
    .await;
    let exceeded = match checked {
        Ok(exceeded) => exceeded,
        Err(_) => return failed("Quota check failed").response(),
    };
    let mut body = json!({
        "allowed": exceeded.is_none(),
        "provider": (!provider.is_empty()).then_some(&provider),
        "accountId": (!account_id.is_empty()).then_some(&account_id),
        "checkedAt": now.iso,
    });
    if let Some(exceeded) = exceeded {
        body["errorCode"] = json!(exceeded.code);
        body["reason"] = json!(exceeded.message);
    }
    Json(body).into_response()
}

fn limits_response(scope: Scope, subject: String, limits: Option<Value>) -> Response {
    let mut body = json!({"limits": limits});
    body[scope.field()] = json!(subject);
    Json(body).into_response()
}

async fn read_limits(
    state: &ProxyState,
    headers: &HeaderMap,
    scope: Scope,
    subject: String,
) -> Response {
    let pool = match authorize(state, headers).await {
        Ok(pool) => pool,
        Err(failure) => return failure.response(),
    };
    let limits = limits_row(&pool, scope, &subject)
        .await
        .and_then(|row| row.as_ref().map(|row| limits_view(scope, row)).transpose());
    match limits {
        Ok(limits) => limits_response(scope, subject, limits),
        Err(_) => failed("Failed to read limits").response(),
    }
}

/// Legacy `setProviderKeyLimit` / `setAccountKeyLimit`: every limit is
/// replaced, an omitted one by null; the issuance counters are kept.
async fn write_limits(
    state: &ProxyState,
    headers: &HeaderMap,
    scope: Scope,
    subject: String,
    body: &[u8],
) -> Response {
    let pool = match authorize(state, headers).await {
        Ok(pool) => pool,
        Err(failure) => return failure.response(),
    };
    let input = match json_body(body).map(|value| parse_limits(&value)) {
        Ok(Ok(input)) => input,
        Ok(Err(details)) => return invalid(details),
        Err(failure) => return failure.response(),
    };
    let now = match Now::read() {
        Ok(now) => now,
        Err(failure) => return failure.response(),
    };
    let written = async {
        sqlx::query("INSERT INTO redrouter_registered_key_limits (scope, subject, max_active_keys, daily_issue_limit, hourly_issue_limit, last_reset_day, last_reset_hour, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (scope, subject) DO UPDATE SET max_active_keys = excluded.max_active_keys, daily_issue_limit = excluded.daily_issue_limit, hourly_issue_limit = excluded.hourly_issue_limit, updated_at = excluded.updated_at")
            .bind(scope.as_str())
            .bind(&subject)
            .bind(input.max_active_keys)
            .bind(input.daily_issue_limit)
            .bind(input.hourly_issue_limit)
            .bind(&now.day)
            .bind(&now.hour)
            .bind(&now.sql)
            .execute(&pool)
            .await?;
        limits_row(&pool, scope, &subject).await
    }
    .await
    .and_then(|row| row.as_ref().map(|row| limits_view(scope, row)).transpose());
    match written {
        Ok(limits) => limits_response(scope, subject, limits),
        Err(_) => failed("Failed to update limits").response(),
    }
}

/// Legacy `GET /v1/providers/{provider}/limits`.
pub async fn get_provider_limits(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Response {
    read_limits(&state, &headers, Scope::Provider, provider).await
}

/// Legacy `PUT /v1/providers/{provider}/limits`.
pub async fn put_provider_limits(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    write_limits(&state, &headers, Scope::Provider, provider, &body).await
}

/// Legacy `GET /v1/accounts/{id}/limits`.
pub async fn get_account_limits(
    State(state): State<ProxyState>,
    Path(account_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    read_limits(&state, &headers, Scope::Account, account_id).await
}

/// Legacy `PUT /v1/accounts/{id}/limits`.
pub async fn put_account_limits(
    State(state): State<ProxyState>,
    Path(account_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    write_limits(&state, &headers, Scope::Account, account_id, &body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input_json(input: &IssueInput) -> Value {
        let mut data = json!({
            "name": input.name,
            "provider": input.provider,
            "accountId": input.account_id,
        });
        for (field, value) in [
            (
                "idempotencyKey",
                input.idempotency_key.as_ref().map(|v| json!(v)),
            ),
            ("expiresAt", input.expires_at.as_ref().map(|v| json!(v))),
            ("dailyBudget", input.daily_budget.map(|v| json!(v))),
            ("hourlyBudget", input.hourly_budget.map(|v| json!(v))),
        ] {
            if let Some(value) = value {
                data[field] = value;
            }
        }
        data
    }

    fn limits_json(body: &Value, input: &LimitsInput) -> Value {
        // The legacy data keeps the keys the body had (null or a number).
        let mut data = json!({});
        for (field, value) in [
            ("maxActiveKeys", input.max_active_keys),
            ("dailyIssueLimit", input.daily_issue_limit),
            ("hourlyIssueLimit", input.hourly_issue_limit),
        ] {
            if body.get(field).is_some() {
                data[field] = json!(value);
            }
        }
        data
    }

    #[test]
    fn request_validation_matches_the_legacy_schemas() {
        let oracle: Value =
            serde_json::from_str(include_str!("registered_keys_oracle.json")).unwrap();
        for case in oracle["cases"]["issue"].as_array().unwrap() {
            let result = &case["result"];
            let actual = match parse_issue(&case["body"]) {
                Ok(input) => json!({"success": true, "data": input_json(&input)}),
                Err(error) => json!({"success": false, "error": error}),
            };
            assert_eq!(&actual, result, "{}", case["body"]);
        }
        for case in oracle["cases"]["limits"].as_array().unwrap() {
            let result = &case["result"];
            let actual = match parse_limits(&case["body"]) {
                Ok(input) => json!({"success": true, "data": limits_json(&case["body"], &input)}),
                Err(error) => json!({"success": false, "error": error}),
            };
            assert_eq!(&actual, result, "{}", case["body"]);
        }
    }

    #[test]
    fn the_clock_writes_the_legacy_formats() {
        let now = Now::at(1_767_323_045_678);
        assert_eq!(now.sql, "2026-01-02 03:04:05");
        assert_eq!(now.iso, "2026-01-02T03:04:05.678Z");
        assert_eq!(now.day, "2026-01-02");
        assert_eq!(now.hour, "2026-01-02T03");
    }

    #[test]
    fn iso_datetimes_follow_zod() {
        for valid in [
            "2028-02-29T00:00:00Z",
            "2000-02-29T23:59:59.5+23:59",
            "0000-02-29T00:00:00Z",
        ] {
            assert!(iso_datetime(valid), "{valid}");
        }
        for invalid in [
            "1900-02-29T00:00:00Z",
            "2030-01-01T00:00:00+24:00",
            "2030-01-01T00:00:00+02:60",
            "2030-01-01T00:00:00Zx",
            "2030-01-01T00:00:00.5",
            "２０３０-01-01T00:00:00Z",
        ] {
            assert!(!iso_datetime(invalid), "{invalid}");
        }
    }
}
