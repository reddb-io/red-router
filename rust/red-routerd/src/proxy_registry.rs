//! The outbound proxy registry (legacy `proxy_registry`, `proxy_assignments`
//! and `proxy_scope_rotation`, from `src/lib/db/proxies.ts`,
//! `src/lib/db/proxies/*` and the proxy resolution of `src/lib/db/settings.ts`).
//!
//! A registry entry is an HTTP, HTTPS or SOCKS5 proxy whose username and
//! password are encrypted with the native storage key. Entries are assigned
//! to scopes, `global`, `provider`, `account` or `combo` (`key` reads as
//! `account`), and the entries of one scope form a pool ordered by position
//! that rotates `round-robin` (a persisted cursor), `random` or `sticky` (the
//! same member for a window). On the request path an account's upstream
//! attempt goes through the first alive pool of its account, then of its
//! provider, then the global pool, like the legacy
//! `resolveProxyForConnection`; with none it goes direct, unless an assigned
//! pool is entirely dead, which skips the account (the legacy fail-closed
//! `hasBlockingProxyAssignment`). The instance switch (legacy
//! `settings.proxyEnabled`) and the accounts that opted out (legacy
//! `provider_connections.proxy_enabled = 0`) go direct.
//!
//! A pool pick skips and ranks members the refusal memory set aside or
//! whose probe failed, and the `latency` strategy reads the sends each
//! member served (`proxy_health`).
//!
//! Not ported here: edge relays (`vercel`, `deno`, `cloudflare`), combo pools
//! on the request path and per-key proxies.
use super::proxy_health::{self, MemberSignals, Outcome, ProxyEgress, RefusalKind};
use super::routing_api::Refusal;
use super::*;
use crate::usage_store::{transaction, Dialect, Query as DbQuery, Session, UsageRow};
use axum::body::Bytes;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::sync::OnceLock;

pub(crate) const CREATE_REGISTRY: &str = "CREATE TABLE IF NOT EXISTS redrouter_proxy_registry (id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL, host TEXT NOT NULL, port BIGINT NOT NULL, username_ciphertext TEXT NOT NULL, password_ciphertext TEXT NOT NULL, region TEXT, notes TEXT, status TEXT NOT NULL, source TEXT NOT NULL, family TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)";
pub(crate) const CREATE_ASSIGNMENTS: &str = "CREATE TABLE IF NOT EXISTS redrouter_proxy_assignments (id INTEGER PRIMARY KEY AUTOINCREMENT, proxy_id TEXT NOT NULL, scope TEXT NOT NULL, scope_id TEXT NOT NULL, position BIGINT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, UNIQUE (scope, scope_id, proxy_id))";
pub(crate) const CREATE_ROTATION: &str = "CREATE TABLE IF NOT EXISTS redrouter_proxy_scope_rotation (scope TEXT NOT NULL, scope_id TEXT NOT NULL, strategy TEXT NOT NULL, cursor BIGINT NOT NULL, sticky_window_minutes BIGINT NOT NULL, rotated_at TEXT, updated_at TEXT NOT NULL, PRIMARY KEY (scope, scope_id))";
pub(crate) const CREATE_SETTINGS: &str = "CREATE TABLE IF NOT EXISTS redrouter_proxy_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)";
pub(crate) const CREATE_DIRECT_ACCOUNTS: &str =
    "CREATE TABLE IF NOT EXISTS redrouter_proxy_direct_accounts (account_id TEXT PRIMARY KEY)";

// Remote stores use explicit keys for scope membership and rotation. RedDB
// reserves created_at, updated_at, key and strategy in its wire SQL dialect.
pub(crate) const REMOTE_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS redrouter_proxy_registry (id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL, host TEXT NOT NULL, port BIGINT NOT NULL, username_ciphertext TEXT NOT NULL, password_ciphertext TEXT NOT NULL, region TEXT, notes TEXT, status TEXT NOT NULL, source TEXT NOT NULL, family TEXT NOT NULL, created_stamp TEXT NOT NULL, updated_stamp TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS redrouter_proxy_assignments (record_id TEXT PRIMARY KEY, id BIGINT NOT NULL, proxy_id TEXT NOT NULL, scope TEXT NOT NULL, scope_id TEXT NOT NULL, position BIGINT NOT NULL, created_stamp TEXT NOT NULL, updated_stamp TEXT NOT NULL, active BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS redrouter_proxy_assignments_scope ON redrouter_proxy_assignments (scope,scope_id,position)",
    "CREATE INDEX IF NOT EXISTS redrouter_proxy_assignments_proxy ON redrouter_proxy_assignments (proxy_id)",
    "CREATE TABLE IF NOT EXISTS redrouter_proxy_scope_rotation (record_id TEXT PRIMARY KEY, scope TEXT NOT NULL, scope_id TEXT NOT NULL, rotation_mode TEXT NOT NULL, cursor BIGINT NOT NULL, sticky_window_minutes BIGINT NOT NULL, rotated_at TEXT, updated_stamp TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS redrouter_proxy_settings (setting_name TEXT PRIMARY KEY, setting_value TEXT NOT NULL)",
];

struct ProxySwitches {
    enabled: bool,
    skip: Option<bool>,
    direct_accounts: Vec<String>,
}

#[derive(Clone, Copy)]
pub(super) struct ProxyColumns {
    pub(super) created: &'static str,
    pub(super) updated: &'static str,
    strategy: &'static str,
    pub(super) setting_name: &'static str,
    pub(super) setting_value: &'static str,
    pub(super) visible_proxy: &'static str,
    pub(super) active_member: &'static str,
}

impl ProxyColumns {
    pub(super) fn for_session(db: &Session) -> Self {
        if db.dialect() == Dialect::Sqlite {
            Self {
                created: "created_at",
                updated: "updated_at",
                strategy: "strategy",
                setting_name: "key",
                setting_value: "value",
                visible_proxy: "1 = 1",
                active_member: "1 = 1",
            }
        } else {
            Self {
                created: "created_stamp",
                updated: "updated_stamp",
                strategy: "rotation_mode",
                setting_name: "setting_name",
                setting_value: "setting_value",
                visible_proxy: "status <> 'archived'",
                active_member: "active = 1",
            }
        }
    }

    fn registry(self) -> String {
        format!("{REGISTRY_FIELDS}, {}, {}", self.created, self.updated)
    }

    fn assignments(self) -> String {
        format!("{ASSIGNMENT_FIELDS}, {}, {}", self.created, self.updated)
    }
}

/// The legacy global scope id.
pub(crate) const GLOBAL_SCOPE_ID: &str = "__global__";
const REGISTRY_FIELDS: &str = "id, name, type, host, port, username_ciphertext, password_ciphertext, region, notes, status, source, family";
const ASSIGNMENT_FIELDS: &str = "id, proxy_id, scope, scope_id, position";
pub(crate) const TYPES: [&str; 3] = ["http", "https", "socks5"];
pub(crate) const STATUSES: [&str; 3] = ["active", "inactive", "dead"];
pub(crate) const SOURCES: [&str; 3] = ["manual", "oneproxy", "dashboard-custom"];
pub(crate) const FAMILIES: [&str; 3] = ["auto", "ipv4", "ipv6"];
pub(crate) const STRATEGIES: [&str; 4] = ["round-robin", "random", "sticky", "latency"];
const RELAY_TYPES: [&str; 3] = ["vercel", "deno", "cloudflare"];
const DEFAULT_STICKY_MINUTES: i64 = 30;

/// Legacy `PROXY_ALIVE_PREDICATE`.
pub(crate) fn alive(status: &str) -> bool {
    !matches!(
        status.to_ascii_lowercase().as_str(),
        "inactive" | "error" | "disabled" | "dead" | "down"
    )
}

/// Legacy `normalizeScope`: `key` is `account`, anything unknown `global`.
pub(crate) fn normalize_scope(scope: &str) -> &'static str {
    match scope.to_ascii_lowercase().as_str() {
        "key" | "account" => "account",
        "provider" => "provider",
        "combo" => "combo",
        _ => "global",
    }
}

/// Legacy `normalizeRotationStrategy`.
pub(crate) fn normalize_strategy(strategy: &str) -> &'static str {
    STRATEGIES
        .iter()
        .find(|known| **known == strategy)
        .copied()
        .unwrap_or("round-robin")
}

pub(crate) fn username_aad(id: &str) -> String {
    format!("proxy-registry:{id}:username")
}

pub(crate) fn password_aad(id: &str) -> String {
    format!("proxy-registry:{id}:password")
}

/// The rotation a pool pick reads (legacy `getOrCreateRotationRow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RotationState {
    pub(crate) strategy: String,
    pub(crate) cursor: i64,
    pub(crate) sticky_window_minutes: i64,
    pub(crate) rotated_at_ms: Option<i64>,
}

/// What a pick changes in the stored rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RotationWrite {
    None,
    Cursor(i64),
    CursorAndRotated(i64),
}

/// Legacy `isStickyExpired`.
fn sticky_expired(state: &RotationState, now_ms: i64) -> bool {
    state
        .rotated_at_ms
        .is_none_or(|at| now_ms - at >= state.sticky_window_minutes * 60_000)
}

/// Legacy `pickFromCandidates`: the member index and the rotation write.
/// With `skip` (legacy `PROXY_SKIP_RECENTLY_FAILED`) a held sticky member
/// set aside is replaced for this pick only; otherwise the members are
/// ranked (set aside last, then failed probes), a set-aside member is
/// skipped while another is eligible, and the round-robin cursor advances
/// past the member served. `random` draws from `random`.
pub(crate) fn pick(
    state: &RotationState,
    members: &[MemberSignals],
    skip: bool,
    now_ms: i64,
    random: u64,
) -> (usize, RotationWrite) {
    let size = members.len();
    if size <= 1 {
        return (0, RotationWrite::None);
    }
    let n = size as i64;
    let at = |cursor: i64| cursor.rem_euclid(n) as usize;
    let identity: Vec<usize> = (0..size).collect();
    if state.strategy == "sticky" && !sticky_expired(state, now_ms) {
        let index = at(state.cursor);
        let served = proxy_health::eligible_positions(&identity, members, skip)
            .map_or(index, |eligible| {
                proxy_health::first_eligible_from(index, &eligible, size)
            });
        return (served, RotationWrite::None);
    }
    let order = if skip {
        proxy_health::rank(members)
    } else {
        identity
    };
    let eligible = proxy_health::eligible_positions(&order, members, skip);
    let from = |index: usize| {
        eligible.as_deref().map_or(index, |eligible| {
            proxy_health::first_eligible_from(index, eligible, size)
        })
    };
    match state.strategy.as_str() {
        "sticky" => {
            let cursor = state.cursor + 1;
            (
                order[from(at(cursor))],
                RotationWrite::CursorAndRotated(cursor),
            )
        }
        "random" => {
            let position = match &eligible {
                Some(eligible) => eligible[(random % eligible.len() as u64) as usize],
                None => (random % size as u64) as usize,
            };
            (order[position], RotationWrite::None)
        }
        "latency" => {
            let candidates: Vec<usize> = match &eligible {
                Some(eligible) => eligible.iter().map(|position| order[*position]).collect(),
                None => order.clone(),
            };
            (
                proxy_health::lowest_latency(&candidates, members),
                RotationWrite::None,
            )
        }
        _ => {
            let index = at(state.cursor);
            let served = from(index);
            let skipped = (served + size - index) % size;
            (
                order[served],
                RotationWrite::Cursor(state.cursor.saturating_add(skipped as i64 + 1)),
            )
        }
    }
}

/// A stored registry entry, credentials still encrypted.
#[derive(Clone, Debug)]
pub(crate) struct StoredProxy {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) host: String,
    pub(crate) port: i64,
    username_ciphertext: String,
    password_ciphertext: String,
    pub(crate) region: Option<String>,
    pub(crate) notes: Option<String>,
    pub(crate) status: String,
    pub(crate) source: String,
    pub(crate) family: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

impl StoredProxy {
    fn from_row(row: UsageRow, columns: ProxyColumns) -> Result<Self, &'static str> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            kind: row.get("type")?,
            host: row.get("host")?,
            port: row.get("port")?,
            username_ciphertext: row.get("username_ciphertext")?,
            password_ciphertext: row.get("password_ciphertext")?,
            region: row.get("region")?,
            notes: row.get("notes")?,
            status: row.get("status")?,
            source: row.get("source")?,
            family: row.get("family")?,
            created_at: row.get(columns.created)?,
            updated_at: row.get(columns.updated)?,
        })
    }

    /// Legacy `redactProxySecrets` over `mapProxyRow`.
    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "type": self.kind,
            "host": self.host,
            "port": self.port,
            "username": if self.username_ciphertext.is_empty() { "" } else { "***" },
            "password": if self.password_ciphertext.is_empty() { "" } else { "***" },
            "region": self.region,
            "notes": self.notes,
            "status": self.status,
            "source": self.source,
            "family": self.family,
            "subscriptionId": null,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }
}

type AssignmentRow = (i64, String, String, String, i64, String, String);

fn read_assignment(row: UsageRow, columns: ProxyColumns) -> Result<AssignmentRow, &'static str> {
    Ok((
        row.get("id")?,
        row.get("proxy_id")?,
        row.get("scope")?,
        row.get("scope_id")?,
        row.get("position")?,
        row.get(columns.created)?,
        row.get(columns.updated)?,
    ))
}

async fn read_proxy(db: &mut Session, id: &str) -> Result<Option<StoredProxy>, &'static str> {
    let columns = ProxyColumns::for_session(db);
    DbQuery::new(format!(
        "SELECT {} FROM redrouter_proxy_registry WHERE id = $1 AND {}",
        columns.registry(),
        columns.visible_proxy
    ))
    .bind(id)
    .fetch_optional(db)
    .await?
    .map(|row| StoredProxy::from_row(row, columns))
    .transpose()
}

pub(super) async fn fence_proxy(db: &mut Session, id: &str) -> Result<bool, &'static str> {
    let columns = ProxyColumns::for_session(db);
    let matched = DbQuery::new(format!(
        "UPDATE redrouter_proxy_registry SET status = status WHERE id = $1 AND {}",
        columns.visible_proxy,
    ))
    .bind(id)
    .execute(db)
    .await?;
    Ok(matched == 1)
}

pub(super) async fn detach_proxy(db: &mut Session, id: &str) -> Result<(), &'static str> {
    let sql = if db.dialect() == Dialect::Sqlite {
        "DELETE FROM redrouter_proxy_assignments WHERE proxy_id = $1"
    } else {
        "UPDATE redrouter_proxy_assignments SET active = 0 WHERE proxy_id = $1 AND active = 1"
    };
    DbQuery::new(sql).bind(id).execute(db).await?;
    Ok(())
}

pub(super) async fn retire_proxy(db: &mut Session, id: &str) -> Result<(), &'static str> {
    detach_proxy(db, id).await?;
    let sql = if db.dialect() == Dialect::Sqlite {
        "DELETE FROM redrouter_proxy_registry WHERE id = $1"
    } else {
        "UPDATE redrouter_proxy_registry SET status = 'archived', username_ciphertext = '', password_ciphertext = '', region = NULL, notes = NULL WHERE id = $1"
    };
    DbQuery::new(sql).bind(id).execute(db).await?;
    Ok(())
}

pub(super) async fn insert_assignment(
    db: &mut Session,
    assignment: &Assignment,
    proxy_id: &str,
    position: i64,
    stamp: &str,
) -> Result<(), &'static str> {
    let columns = ProxyColumns::for_session(db);
    let sql = format!(
        "INSERT INTO redrouter_proxy_assignments (proxy_id, scope, scope_id, position, {}, {}",
        columns.created, columns.updated
    );
    let (sql, remote) = if db.dialect() == Dialect::Sqlite {
        (format!("{sql}) VALUES ($1,$2,$3,$4,$5,$5) ON CONFLICT (scope, scope_id, proxy_id) DO NOTHING"), false)
    } else {
        (format!("{sql}, record_id, id, active) VALUES ($1,$2,$3,$4,$5,$5,$6,$7,1) ON CONFLICT (record_id) DO UPDATE SET id=$7, position=$4, created_stamp=$5, updated_stamp=$5, active=1"), true)
    };
    let mut query = DbQuery::new(sql)
        .bind(proxy_id)
        .bind(assignment.scope)
        .bind(&assignment.scope_id)
        .bind(position)
        .bind(stamp);
    if remote {
        // Preserve the numeric public ID within the JavaScript integer range.
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).map_err(|_| "cannot generate proxy assignment ID")?;
        let id = (u64::from_le_bytes(nonce) >> 12) as i64 + 1;
        let key = format!(
            "{}:{}:{}:{proxy_id}",
            assignment.scope,
            assignment.scope_id.len(),
            assignment.scope_id
        );
        query = query.bind(key).bind(id);
    }
    query.execute(db).await?;
    Ok(())
}

async fn clear_scope_members(
    db: &mut Session,
    assignment: &Assignment,
) -> Result<(), &'static str> {
    let statement = if db.dialect() == Dialect::Sqlite {
        "DELETE FROM redrouter_proxy_assignments WHERE scope = $1 AND scope_id = $2"
    } else {
        // Keep the previous membership rows out of the RedDB delete path
        // while concurrent replacements contend on the rotation row.
        "UPDATE redrouter_proxy_assignments SET active = 0 WHERE scope = $1 AND scope_id = $2 AND active = 1"
    };
    DbQuery::new(statement)
        .bind(assignment.scope)
        .bind(&assignment.scope_id)
        .execute(db)
        .await?;
    Ok(())
}

async fn ensure_rotation(
    db: &mut Session,
    scope: &str,
    scope_id: &str,
    stamp: &str,
) -> Result<(), &'static str> {
    let columns = ProxyColumns::for_session(db);
    let sql = format!("INSERT INTO redrouter_proxy_scope_rotation (scope, scope_id, {}, cursor, sticky_window_minutes, rotated_at, {}", columns.strategy, columns.updated);
    let (sql, remote) = if db.dialect() == Dialect::Sqlite {
        (format!("{sql}) VALUES ($1,$2,'round-robin',0,$3,NULL,$4) ON CONFLICT (scope, scope_id) DO NOTHING"), false)
    } else {
        (format!("{sql}, record_id) VALUES ($1,$2,'round-robin',0,$3,NULL,$4,$5) ON CONFLICT (record_id) DO NOTHING"), true)
    };
    let mut query = DbQuery::new(sql)
        .bind(scope)
        .bind(scope_id)
        .bind(DEFAULT_STICKY_MINUTES)
        .bind(stamp);
    if remote {
        query = query.bind(format!("{scope}:{scope_id}"));
    }
    query.execute(db).await?;
    Ok(())
}

pub(super) async fn fence_scope(
    db: &mut Session,
    assignment: &Assignment,
    stamp: &str,
) -> Result<(), &'static str> {
    ensure_rotation(db, assignment.scope, &assignment.scope_id, stamp).await?;
    let changed = DbQuery::new("UPDATE redrouter_proxy_scope_rotation SET cursor = cursor WHERE scope = $1 AND scope_id = $2")
        .bind(assignment.scope)
        .bind(&assignment.scope_id)
        .execute(db)
        .await?;
    if changed != 1 {
        return Err("cannot lock proxy pool");
    }
    Ok(())
}

fn assignment_view(row: &AssignmentRow) -> Value {
    json!({
        "id": row.0,
        "proxyId": row.1,
        "scope": row.2,
        "scopeId": if row.2 == "global" && row.3 == GLOBAL_SCOPE_ID { None } else { Some(&row.3) },
        "position": row.4,
        "createdAt": row.5,
        "updatedAt": row.6,
    })
}

/// A refusal with a message that may name what was not found, and the
/// legacy error code when one exists.
pub(crate) struct Fail(StatusCode, Cow<'static, str>, Option<&'static str>);

impl Fail {
    pub(super) fn new(status: StatusCode, message: &'static str) -> Self {
        Self(status, Cow::Borrowed(message), None)
    }

    pub(super) fn is_conflict(&self) -> bool {
        self.0 == StatusCode::CONFLICT
    }

    pub(crate) fn response(&self) -> Response {
        let kind = match self.0 {
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::CONFLICT => "conflict",
            status if status.is_server_error() => "server_error",
            _ => "invalid_request",
        };
        let mut error = json!({"message": self.1, "type": kind});
        if let Some(code) = self.2 {
            error["code"] = json!(code);
        }
        (self.0, Json(json!({ "error": error }))).into_response()
    }
}

impl From<Refusal> for Fail {
    fn from(refusal: Refusal) -> Self {
        Self::new(refusal.0, refusal.1)
    }
}

pub(crate) fn unavailable() -> Fail {
    Fail::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "Proxy registry storage unavailable",
    )
}

fn proxy_not_found(id: &str) -> Fail {
    Fail(
        StatusCode::NOT_FOUND,
        Cow::Owned(format!("Proxy not found: {id}")),
        None,
    )
}

pub(crate) fn iso(unix_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn now() -> Result<(i64, String), Fail> {
    let ms = unix_time_ms().map_err(|_| unavailable())?;
    Ok((ms, iso(ms)))
}

fn parse_ms(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// The validated fields of a create or update body (legacy
/// `proxyRegistryFieldsSchema`, strict).
#[derive(Default)]
struct Fields {
    name: Option<String>,
    kind: Option<String>,
    host: Option<String>,
    port: Option<i64>,
    username: Option<String>,
    password: Option<String>,
    region: Option<Option<String>>,
    notes: Option<Option<String>>,
    status: Option<String>,
    source: Option<String>,
    family: Option<String>,
}

pub(super) struct Assignment {
    pub(super) scope: &'static str,
    pub(super) scope_id: String,
}

fn field_error(message: &'static str) -> Fail {
    Fail::new(StatusCode::BAD_REQUEST, message)
}

fn optional_text(
    body: &Map<String, Value>,
    key: &str,
    maximum: usize,
    message: &'static str,
) -> Result<Option<Option<String>>, Fail> {
    match body.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.chars().count() > maximum {
                return Err(field_error(message));
            }
            Ok(Some(Some(text.to_owned())))
        }
        Some(_) => Err(field_error(message)),
    }
}

fn enum_field(
    body: &Map<String, Value>,
    key: &str,
    allowed: &[&'static str],
    lowercase: bool,
    message: &'static str,
) -> Result<Option<String>, Fail> {
    match body.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => {
            let text = if lowercase {
                text.trim().to_ascii_lowercase()
            } else {
                text.clone()
            };
            if allowed.contains(&text.as_str()) {
                Ok(Some(text))
            } else if lowercase && RELAY_TYPES.contains(&text.as_str()) {
                Err(field_error("Edge relay proxies are not supported"))
            } else {
                Err(field_error(message))
            }
        }
        Some(_) => Err(field_error(message)),
    }
}

/// zod `z.coerce.number().int().min(1).max(65535)`.
fn port_field(value: &Value) -> Option<i64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().ok()?
            }
        }
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null => 0.0,
        _ => return None,
    };
    (number.fract() == 0.0 && (1.0..=65535.0).contains(&number)).then_some(number as i64)
}

const FIELD_KEYS: [&str; 11] = [
    "name", "type", "host", "port", "username", "password", "region", "notes", "status", "source",
    "family",
];

fn parse_fields(body: &Map<String, Value>, extra: &[&str]) -> Result<Fields, Fail> {
    if body
        .keys()
        .any(|key| !FIELD_KEYS.contains(&key.as_str()) && !extra.contains(&key.as_str()))
    {
        return Err(field_error("Unrecognized key in request body"));
    }
    let mut fields = Fields::default();
    match body.get("name") {
        None => {}
        Some(Value::String(name)) if (1..=120).contains(&name.trim().chars().count()) => {
            fields.name = Some(name.trim().to_owned())
        }
        Some(_) => return Err(field_error("name is required")),
    }
    fields.kind = enum_field(body, "type", &TYPES, true, "Invalid proxy type")?;
    match body.get("host") {
        None => {}
        Some(Value::String(host)) if (1..=255).contains(&host.trim().chars().count()) => {
            fields.host = Some(host.trim().to_owned())
        }
        Some(_) => return Err(field_error("host is required")),
    }
    if let Some(port) = body.get("port") {
        fields.port = Some(port_field(port).ok_or(field_error("Invalid port"))?);
    }
    for (key, slot) in [
        ("username", &mut fields.username),
        ("password", &mut fields.password),
    ] {
        match body.get(key) {
            None => {}
            Some(Value::String(value)) => *slot = Some(value.clone()),
            Some(_) => return Err(field_error("Credentials must be strings")),
        }
    }
    fields.region = optional_text(body, "region", 64, "Invalid region")?;
    fields.notes = optional_text(body, "notes", 1000, "Invalid notes")?;
    fields.status = enum_field(body, "status", &STATUSES, false, "Invalid status")?;
    fields.source = enum_field(body, "source", &SOURCES, false, "Invalid source")?;
    fields.family = enum_field(body, "family", &FAMILIES, false, "Invalid family")?;
    Ok(fields)
}

/// Legacy `inlineProxyAssignmentSchema` / the scope of `proxyAssignmentSchema`.
fn parse_scope(
    body: &Map<String, Value>,
    id_key: &str,
    message: &'static str,
) -> Result<Assignment, Fail> {
    let scope = match body.get("scope") {
        Some(Value::String(scope))
            if matches!(
                scope.as_str(),
                "global" | "provider" | "account" | "combo" | "key"
            ) =>
        {
            scope.as_str()
        }
        _ => return Err(field_error("Invalid scope")),
    };
    let scope_id = match body.get(id_key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(id)) => id.trim().to_owned(),
        Some(_) => return Err(field_error(message)),
    };
    if scope != "global" && scope_id.is_empty() {
        return Err(field_error(message));
    }
    let scope = normalize_scope(scope);
    Ok(Assignment {
        scope,
        scope_id: if scope == "global" {
            GLOBAL_SCOPE_ID.to_owned()
        } else {
            scope_id
        },
    })
}

fn parse_inline_assignment(body: &Map<String, Value>) -> Result<Option<Assignment>, Fail> {
    match body.get("assignment") {
        None => Ok(None),
        Some(Value::Object(assignment)) => {
            if assignment
                .keys()
                .any(|key| !matches!(key.as_str(), "scope" | "scopeId"))
            {
                return Err(field_error("Unrecognized key in assignment"));
            }
            parse_scope(
                assignment,
                "scopeId",
                "scopeId is required for non-global scope",
            )
            .map(Some)
        }
        Some(_) => Err(field_error("Invalid assignment")),
    }
}

fn object(body: &[u8]) -> Result<Map<String, Value>, Fail> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(_) => Err(field_error("Expected object")),
        Err(_) => Err(field_error("Invalid JSON body")),
    }
}

/// The registry decision for an account, before any client is built.
enum Resolution {
    Direct,
    /// The picked entry, its scope and its scope id.
    Via(Box<StoredProxy>, &'static str, String),
    Blocked,
}

/// How an account's upstream attempt leaves the daemon.
pub(crate) enum AccountProxy {
    Direct,
    /// Through a registry proxy, whose outcome the attempt reports.
    Via(Proxied, ProxyEgress),
    /// An assigned pool is entirely dead: the account is skipped.
    Blocked,
}

/// The picked entry, for transports that dial the proxy themselves (the
/// Cursor HTTP/2 stream's CONNECT tunnel).
pub(crate) struct ProxyEndpoint {
    /// `http`, `https` or `socks5`.
    pub(crate) kind: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: zeroize::Zeroizing<String>,
    pub(crate) password: zeroize::Zeroizing<String>,
    /// `auto`, `ipv4` or `ipv6`.
    pub(crate) family: String,
}

/// A proxied client and the entry it goes through.
#[derive(Clone)]
pub(crate) struct Proxied {
    pub(crate) client: reqwest::Client,
    pub(crate) endpoint: Arc<ProxyEndpoint>,
}

/// Proxied clients by proxy URL and family, rebuilt every five minutes.
type ClientCache = StdMutex<HashMap<String, (Instant, Proxied)>>;

fn client_cache() -> &'static ClientCache {
    static CACHE: OnceLock<ClientCache> = OnceLock::new();
    CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

const CLIENT_TTL: Duration = Duration::from_secs(300);
const CLIENT_CACHE_LIMIT: usize = 256;

/// Legacy `proxyConfigToUrl` plus `createProxyDispatcher` for the three
/// supported types; the address family pins the proxy host's addresses.
async fn build_client(
    kind: &str,
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    family: &str,
) -> Result<reqwest::Client, ()> {
    let scheme = match kind {
        "http" => "http",
        "https" => "https",
        "socks5" => "socks5h",
        _ => return Err(()),
    };
    let bare = crate::proxy_family::strip_ipv6_brackets(host);
    let authority = if bare.contains(':') {
        format!("[{bare}]")
    } else {
        bare.to_owned()
    };
    let mut url = reqwest::Url::parse(&format!("{scheme}://{authority}:{port}")).map_err(|_| ())?;
    if !username.is_empty() {
        url.set_username(username).map_err(|_| ())?;
    }
    if !password.is_empty() {
        url.set_password(Some(password)).map_err(|_| ())?;
    }
    let proxy = reqwest::Proxy::all(url.as_str()).map_err(|_| ())?;
    let mut builder = reqwest::Client::builder()
        .proxy(proxy)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .pool_max_idle_per_host(16);
    let wanted = match family {
        "ipv4" => Some(4),
        "ipv6" => Some(6),
        _ => None,
    };
    if let Some(wanted) = wanted {
        match crate::proxy_family::detect_ip_literal_family(bare) {
            // Legacy `resolveDispatcherFamily`: a contradicting literal fails closed.
            Some(found) if found != wanted => return Err(()),
            Some(_) => {}
            None => {
                let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((bare, port))
                    .await
                    .map_err(|_| ())?
                    .filter(|address| {
                        (address.is_ipv4() && wanted == 4) || (address.is_ipv6() && wanted == 6)
                    })
                    .collect();
                if addresses.is_empty() {
                    return Err(());
                }
                builder = builder.resolve_to_addrs(bare, &addresses);
            }
        }
    }
    builder.build().map_err(|_| ())
}

/// A stored entry's client cache key: its id and every field the client is
/// built from (the credential ciphertexts change with the credentials), so
/// credentials are decrypted only when the client is built.
fn client_key(proxy: &StoredProxy) -> String {
    let mut digest = Sha256::new();
    for part in [
        proxy.id.as_str(),
        proxy.kind.as_str(),
        proxy.host.as_str(),
        proxy.family.as_str(),
        proxy.username_ciphertext.as_str(),
        proxy.password_ciphertext.as_str(),
    ] {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    digest.update(proxy.port.to_le_bytes());
    hex::encode(digest.finalize())
}

fn cached_client(key: &str) -> Option<Proxied> {
    let cache = client_cache().lock().ok()?;
    cache
        .get(key)
        .filter(|(built, _)| built.elapsed() < CLIENT_TTL)
        .map(|(_, client)| client.clone())
}

fn cache_client(key: String, client: &Proxied) {
    if let Ok(mut cache) = client_cache().lock() {
        if cache.len() >= CLIENT_CACHE_LIMIT {
            cache.retain(|_, (built, _)| built.elapsed() < CLIENT_TTL);
            if cache.len() >= CLIENT_CACHE_LIMIT {
                cache.clear();
            }
        }
        cache.insert(key, (Instant::now(), client.clone()));
    }
}

/// Egress keys by client cache key, so a username is decrypted once.
type EgressKeyCache = StdMutex<HashMap<String, Option<String>>>;

fn egress_key_cache() -> &'static EgressKeyCache {
    static CACHE: OnceLock<EgressKeyCache> = OnceLock::new();
    CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// A JSON number the way `JSON.stringify` writes it (integers without a
/// fraction); non-finite numbers are null.
fn js_number(value: f64) -> Value {
    if !value.is_finite() {
        Value::Null
    } else if value.fract() == 0.0 && value.abs() < 9e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// Legacy `Math.round(part / whole * 10000) / 100`.
fn percent(part: u64, whole: u64) -> Value {
    if whole == 0 {
        return Value::Null;
    }
    js_number((part as f64 / whole as f64 * 10_000.0).round() / 100.0)
}

fn random_u64() -> u64 {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 0;
    }
    u64::from_le_bytes(bytes)
}

impl ControlPlane {
    pub(super) async fn proxy_session(&self) -> Result<Session, Fail> {
        Session::read(&self.0.database)
            .await
            .map_err(|_| unavailable())
    }

    async fn stored_proxy(&self, id: &str) -> Result<Option<StoredProxy>, Fail> {
        read_proxy(&mut self.proxy_session().await?, id)
            .await
            .map_err(|_| unavailable())
    }

    /// Legacy `listProxies`: newest first, then by name.
    async fn stored_proxies(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<StoredProxy>, i64), Fail> {
        let mut db = self.proxy_session().await?;
        let columns = ProxyColumns::for_session(&db);
        let rows = DbQuery::new(format!(
            "SELECT {} FROM redrouter_proxy_registry WHERE {} ORDER BY {} DESC, name ASC LIMIT $1 OFFSET $2",
            columns.registry(), columns.visible_proxy, columns.updated,
        ))
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut db)
        .await
        .map_err(|_| unavailable())?
        .into_iter()
        .map(|row| StoredProxy::from_row(row, columns))
        .collect::<Result<_, _>>()
        .map_err(|_| unavailable())?;
        let total = DbQuery::new(format!(
            "SELECT COUNT(*) AS total FROM redrouter_proxy_registry WHERE {}",
            columns.visible_proxy
        ))
        .fetch_one(&mut db)
        .await
        .and_then(|row| row.get("total"))
        .map_err(|_| unavailable())?;
        Ok((rows, total))
    }

    pub(crate) async fn encrypt_credential(&self, value: &str, aad: &str) -> Result<String, Fail> {
        if value.is_empty() {
            return Ok(String::new());
        }
        encrypt_async(value, aad, self.0.encryption_key.as_str())
            .await
            .map_err(|_| unavailable())
    }

    pub(crate) async fn decrypt_credential(
        &self,
        stored: &str,
        aad: &str,
    ) -> Result<Zeroizing<String>, ()> {
        if stored.is_empty() {
            return Ok(Zeroizing::new(String::new()));
        }
        decrypt_async(stored, aad, self.0.encryption_key.as_str())
            .await
            .map_err(|_| ())
    }

    pub(crate) async fn audit_proxy(
        &self,
        action: &str,
        actor: &str,
        target: &str,
        after: Option<&Value>,
    ) {
        self.record_audit_event(
            AuditContext {
                action,
                actor,
                tenant_id: "red",
                target,
                resource_type: "proxy",
            },
            None,
            after,
        )
        .await;
    }

    /// Legacy `createProxy` (`createProxyAndAssign` with an assignment).
    async fn create_proxy(
        &self,
        fields: Fields,
        assignment: Option<Assignment>,
        actor: &str,
    ) -> Result<(StoredProxy, Option<AssignmentRow>), Fail> {
        let (Some(name), Some(host), Some(port)) = (fields.name, fields.host, fields.port) else {
            return Err(field_error("name, host and port are required"));
        };
        let id = random_uuid_v4().map_err(|_| unavailable())?;
        let username = self
            .encrypt_credential(fields.username.as_deref().unwrap_or(""), &username_aad(&id))
            .await?;
        let password = self
            .encrypt_credential(fields.password.as_deref().unwrap_or(""), &password_aad(&id))
            .await?;
        let (_, stamp) = now()?;
        let _mutation = self.0.mutation.lock().await;
        let assignment = transaction!(&self.0.database, async |db| {
            let columns = ProxyColumns::for_session(db);
            DbQuery::new(format!("INSERT INTO redrouter_proxy_registry ({}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)", columns.registry()))
                .bind(&id)
                .bind(&name)
                .bind(fields.kind.as_deref().unwrap_or("http"))
                .bind(&host)
                .bind(port)
                .bind(&username)
                .bind(&password)
                .bind(fields.region.flatten().filter(|value| !value.is_empty()))
                .bind(fields.notes.flatten().filter(|value| !value.is_empty()))
                .bind(fields.status.as_deref().unwrap_or("active"))
                .bind(fields.source.as_deref().unwrap_or("manual"))
                .bind(fields.family.as_deref().unwrap_or("auto"))
                .bind(&stamp)
                .bind(&stamp)
                .execute(db)
                .await?;
            match assignment {
                Some(assignment) => self.replace_scope(db, &assignment, &id, &stamp).await.map(Some),
                None => Ok(None),
            }
        })
        .await
        .map_err(|_| unavailable())?;
        drop(_mutation);
        let proxy = self.stored_proxy(&id).await?.ok_or_else(unavailable)?;
        self.audit_proxy("proxy.create", actor, &id, Some(&proxy.view()))
            .await;
        Ok((proxy, assignment))
    }

    /// Legacy `updateProxy` (`updateProxyAndAssign` with an assignment):
    /// omitted credentials are kept, provided ones are trimmed and a blank
    /// one clears.
    async fn update_proxy(
        &self,
        id: &str,
        fields: Fields,
        assignment: Option<Assignment>,
        actor: &str,
    ) -> Result<Option<(StoredProxy, Option<AssignmentRow>)>, Fail> {
        let _mutation = self.0.mutation.lock().await;
        let Some(existing) = self.stored_proxy(id).await? else {
            return Ok(None);
        };
        let username = match fields.username.as_deref() {
            Some(value) => {
                self.encrypt_credential(value.trim(), &username_aad(id))
                    .await?
            }
            None => existing.username_ciphertext.clone(),
        };
        let password = match fields.password.as_deref() {
            Some(value) => {
                self.encrypt_credential(value.trim(), &password_aad(id))
                    .await?
            }
            None => existing.password_ciphertext.clone(),
        };
        let now_ms = unix_time_ms().map_err(|_| unavailable())?;
        let last_update = parse_ms(&existing.updated_at).unwrap_or_default();
        let stamp = iso(now_ms.max(last_update.saturating_add(1)));
        let assignment = transaction!(&self.0.database, async |db| {
            let columns = ProxyColumns::for_session(db);
            let updated = DbQuery::new(format!("UPDATE redrouter_proxy_registry SET name = $1, type = $2, host = $3, port = $4, username_ciphertext = $5, password_ciphertext = $6, region = $7, notes = $8, status = $9, source = $10, family = $11, {} = $12 WHERE id = $13 AND {} = $14 AND {}", columns.updated, columns.updated, columns.visible_proxy))
                .bind(fields.name.unwrap_or(existing.name))
                .bind(fields.kind.unwrap_or(existing.kind))
                .bind(fields.host.unwrap_or(existing.host))
                .bind(fields.port.unwrap_or(existing.port))
                .bind(&username)
                .bind(&password)
                .bind(fields.region.unwrap_or(existing.region).filter(|value| !value.is_empty()))
                .bind(fields.notes.unwrap_or(existing.notes).filter(|value| !value.is_empty()))
                .bind(fields.status.unwrap_or(existing.status))
                .bind(fields.source.unwrap_or(existing.source))
                .bind(fields.family.unwrap_or(existing.family))
                .bind(&stamp)
                .bind(id)
                .bind(&existing.updated_at)
                .execute(db)
                .await?;
            if updated != 1 {
                return Err("proxy changed while updating");
            }
            match assignment {
                Some(assignment) => self.replace_scope(db, &assignment, id, &stamp).await.map(Some),
                None => Ok(None),
            }
        })
        .await
        .map_err(|_| unavailable())?;
        drop(_mutation);
        let proxy = self.stored_proxy(id).await?.ok_or_else(unavailable)?;
        self.audit_proxy("proxy.update", actor, id, Some(&proxy.view()))
            .await;
        Ok(Some((proxy, assignment)))
    }

    /// Legacy `deleteProxyById`: an assigned proxy is 409 `proxy_in_use`
    /// unless forced, which removes its assignments.
    async fn delete_proxy(&self, id: &str, force: bool, actor: &str) -> Result<bool, Fail> {
        let mutation = self.0.mutation.lock().await;
        let deleted = transaction!(&self.0.database, async |db| {
            if !fence_proxy(db, id).await? {
                return Ok(Some(false));
            }
            let columns = ProxyColumns::for_session(db);
            if !force
                && DbQuery::new(format!(
                    "SELECT proxy_id FROM redrouter_proxy_assignments WHERE proxy_id = $1 AND {} LIMIT 1",
                    columns.active_member,
                ))
                .bind(id)
                .fetch_optional(db)
                .await?
                .is_some()
            {
                return Ok(None);
            }
            retire_proxy(db, id).await?;
            Ok(Some(true))
        })
        .await
        .map_err(|_| unavailable())?;
        drop(mutation);
        let Some(deleted) = deleted else {
            return Err(Fail(
                StatusCode::CONFLICT,
                Cow::Borrowed(
                    "Proxy is still assigned. Remove assignments first or use force=true",
                ),
                Some("proxy_in_use"),
            ));
        };
        if deleted {
            self.audit_proxy("proxy.delete", actor, id, None).await;
        }
        Ok(deleted)
    }

    async fn assignment(
        &self,
        db: &mut Session,
        scope: &str,
        scope_id: &str,
        proxy_id: &str,
    ) -> Result<Option<AssignmentRow>, &'static str> {
        let columns = ProxyColumns::for_session(db);
        DbQuery::new(format!(
            "SELECT {} FROM redrouter_proxy_assignments WHERE scope = $1 AND scope_id = $2 AND proxy_id = $3 AND {}",
            columns.assignments(), columns.active_member,
        ))
        .bind(scope)
        .bind(scope_id)
        .bind(proxy_id)
        .fetch_optional(db)
        .await?
        .map(|row| read_assignment(row, columns))
        .transpose()
    }

    /// Replace the scope's pool and reset the cursor within the same transaction.
    async fn replace_scope(
        &self,
        db: &mut Session,
        assignment: &Assignment,
        proxy_id: &str,
        stamp: &str,
    ) -> Result<AssignmentRow, &'static str> {
        fence_scope(db, assignment, stamp).await?;
        let columns = ProxyColumns::for_session(db);
        clear_scope_members(db, assignment).await?;
        DbQuery::new(format!("UPDATE redrouter_proxy_scope_rotation SET cursor = 0, rotated_at = NULL, {} = $3 WHERE scope = $1 AND scope_id = $2", columns.updated))
            .bind(assignment.scope)
            .bind(&assignment.scope_id)
            .bind(stamp)
            .execute(db)
            .await?;
        insert_assignment(db, assignment, proxy_id, 0, stamp).await?;
        self.assignment(db, assignment.scope, &assignment.scope_id, proxy_id)
            .await?
            .ok_or("proxy assignment missing")
    }

    /// Legacy `assignProxyToScope`: one proxy replaces the scope's pool, no
    /// proxy clears it and its rotation.
    async fn assign_proxy(
        &self,
        assignment: &Assignment,
        proxy_id: Option<&str>,
        actor: &str,
    ) -> Result<Option<AssignmentRow>, Fail> {
        let (_, stamp) = now()?;
        let mutation = self.0.mutation.lock().await;
        let result = transaction!(&self.0.database, async |db| {
            if let Some(proxy_id) = proxy_id {
                if !fence_proxy(db, proxy_id).await? {
                    return Ok(None);
                }
                return self
                    .replace_scope(db, assignment, proxy_id, &stamp)
                    .await
                    .map(Some);
            }
            fence_scope(db, assignment, &stamp).await?;
            clear_scope_members(db, assignment).await?;
            let statement = if db.dialect() == Dialect::Sqlite {
                "DELETE FROM redrouter_proxy_scope_rotation WHERE scope = $1 AND scope_id = $2"
            } else {
                "UPDATE redrouter_proxy_scope_rotation SET cursor = 0, rotation_mode = 'round-robin', sticky_window_minutes = 30, rotated_at = NULL WHERE scope = $1 AND scope_id = $2"
            };
            DbQuery::new(statement)
                .bind(assignment.scope)
                .bind(&assignment.scope_id)
                .execute(db)
                .await?;
            Ok(None)
        })
        .await
        .map_err(|_| unavailable())?;
        drop(mutation);
        if let Some(proxy_id) = proxy_id.filter(|_| result.is_none()) {
            return Err(proxy_not_found(proxy_id));
        }
        self.audit_proxy(
            "proxy.assign",
            actor,
            &format!("{}:{}", assignment.scope, assignment.scope_id),
            Some(&json!({"proxyId": proxy_id})),
        )
        .await;
        Ok(result)
    }

    async fn scope_members(
        &self,
        db: &mut Session,
        scope: &str,
        scope_id: &str,
    ) -> Result<Vec<AssignmentRow>, &'static str> {
        let columns = ProxyColumns::for_session(db);
        DbQuery::new(format!(
            "SELECT {} FROM redrouter_proxy_assignments WHERE scope = $1 AND scope_id = $2 AND {} ORDER BY position ASC, {} ASC, id ASC",
            columns.assignments(), columns.active_member, columns.created,
        ))
        .bind(scope)
        .bind(scope_id)
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|row| read_assignment(row, columns))
        .collect()
    }

    async fn rotation_state(
        &self,
        db: &mut Session,
        scope: &str,
        scope_id: &str,
    ) -> Result<Option<RotationState>, &'static str> {
        let columns = ProxyColumns::for_session(db);
        DbQuery::new(format!(
            "SELECT {}, cursor, sticky_window_minutes, rotated_at FROM redrouter_proxy_scope_rotation WHERE scope = $1 AND scope_id = $2",
            columns.strategy,
        ))
        .bind(scope)
        .bind(scope_id)
        .fetch_optional(db)
        .await?
        .map(|row| {
            let strategy: String = row.get(columns.strategy)?;
            let sticky = row.get("sticky_window_minutes")?;
            let rotated_at: Option<String> = row.get("rotated_at")?;
            Ok(RotationState {
                strategy: normalize_strategy(&strategy).to_owned(),
                cursor: row.get("cursor")?,
                sticky_window_minutes: if sticky == 0 { DEFAULT_STICKY_MINUTES } else { sticky },
                rotated_at_ms: rotated_at.as_deref().and_then(parse_ms),
            })
        })
        .transpose()
    }

    /// Legacy `addProxyToScopePool`: appended after the highest position,
    /// once per proxy.
    async fn add_pool_member(
        &self,
        assignment: &Assignment,
        proxy_id: &str,
        actor: &str,
    ) -> Result<Option<AssignmentRow>, Fail> {
        let (_, stamp) = now()?;
        let mutation = self.0.mutation.lock().await;
        let (member, inserted) = transaction!(&self.0.database, async |db| {
            if !fence_proxy(db, proxy_id).await? {
                return Ok((None, false));
            }
            fence_scope(db, assignment, &stamp).await?;
            let scope = assignment.scope;
            let scope_id = &assignment.scope_id;
            if let Some(existing) = self.assignment(db, scope, scope_id, proxy_id).await? {
                return Ok((Some(existing), false));
            }
            let columns = ProxyColumns::for_session(db);
            let last: Option<i64> = DbQuery::new(format!(
                "SELECT MAX(position) AS last_position FROM redrouter_proxy_assignments WHERE scope = $1 AND scope_id = $2 AND {}",
                columns.active_member,
            ))
            .bind(scope)
            .bind(scope_id)
            .fetch_one(db)
            .await?
            .get("last_position")?;
            let position = last.map_or(0, |position| position.saturating_add(1));
            insert_assignment(db, assignment, proxy_id, position, &stamp).await?;
            Ok((self.assignment(db, scope, scope_id, proxy_id).await?, true))
        })
        .await
        .map_err(|_| unavailable())?;
        drop(mutation);
        if member.is_none() {
            return Err(proxy_not_found(proxy_id));
        }
        if inserted {
            self.audit_proxy(
                "proxy.pool.add",
                actor,
                &format!("{}:{}", assignment.scope, assignment.scope_id),
                Some(&json!({"proxyId": proxy_id})),
            )
            .await;
        }
        Ok(member)
    }

    /// Legacy `removeProxyFromScopePool`.
    async fn remove_pool_member(
        &self,
        assignment: &Assignment,
        proxy_id: &str,
        actor: &str,
    ) -> Result<bool, Fail> {
        let mut db = self.proxy_session().await?;
        let statement = if db.dialect() == Dialect::Sqlite {
            "DELETE FROM redrouter_proxy_assignments WHERE scope = $1 AND scope_id = $2 AND proxy_id = $3"
        } else {
            "UPDATE redrouter_proxy_assignments SET active = 0 WHERE scope = $1 AND scope_id = $2 AND proxy_id = $3 AND active = 1"
        };
        let removed = DbQuery::new(statement)
            .bind(assignment.scope)
            .bind(&assignment.scope_id)
            .bind(proxy_id)
            .execute(&mut db)
            .await
            .map_err(|_| unavailable())?
            > 0;
        if removed {
            self.audit_proxy(
                "proxy.pool.remove",
                actor,
                &format!("{}:{}", assignment.scope, assignment.scope_id),
                Some(&json!({"proxyId": proxy_id})),
            )
            .await;
        }
        Ok(removed)
    }

    /// Legacy `setScopeRotationStrategy`: the cursor is kept.
    async fn set_rotation_strategy(
        &self,
        assignment: &Assignment,
        strategy: &'static str,
        sticky_window_minutes: Option<i64>,
        actor: &str,
    ) -> Result<(), Fail> {
        let (_, stamp) = now()?;
        transaction!(&self.0.database, async |db| {
            ensure_rotation(db, assignment.scope, &assignment.scope_id, &stamp).await?;
            let columns = ProxyColumns::for_session(db);
            DbQuery::new(format!(
                "UPDATE redrouter_proxy_scope_rotation SET {} = $1, sticky_window_minutes = COALESCE($2, sticky_window_minutes), {} = $3 WHERE scope = $4 AND scope_id = $5",
                columns.strategy, columns.updated,
            ))
            .bind(strategy)
            .bind(sticky_window_minutes)
            .bind(&stamp)
            .bind(assignment.scope)
            .bind(&assignment.scope_id)
            .execute(db)
            .await?;
            Ok(())
        })
        .await
        .map_err(|_| unavailable())?;
        self.audit_proxy(
            "proxy.pool.strategy",
            actor,
            &format!("{}:{}", assignment.scope, assignment.scope_id),
            Some(&json!({"strategy": strategy, "stickyWindowMinutes": sticky_window_minutes})),
        )
        .await;
        Ok(())
    }

    async fn read_proxy_switches(db: &mut Session) -> Result<ProxySwitches, &'static str> {
        let columns = ProxyColumns::for_session(db);
        let rows = DbQuery::new(format!(
            "SELECT {}, {} FROM redrouter_proxy_settings",
            columns.setting_name, columns.setting_value,
        ))
        .fetch_all(db)
        .await?;
        let mut switches = ProxySwitches {
            enabled: true,
            skip: None,
            direct_accounts: Vec::new(),
        };
        for row in rows {
            let name: String = row.get(columns.setting_name)?;
            let value: String = row.get(columns.setting_value)?;
            match name.as_str() {
                "enabled" => switches.enabled = value != "false",
                "skip_recently_failed" => {
                    switches.skip = match value.as_str() {
                        "true" => Some(true),
                        "false" => Some(false),
                        _ => None,
                    }
                }
                "direct_accounts" if db.dialect() != Dialect::Sqlite => {
                    switches.direct_accounts = serde_json::from_str(&value)
                        .map_err(|_| "invalid direct proxy accounts")?;
                }
                _ => {}
            }
        }
        Ok(switches)
    }

    async fn proxy_settings(&self) -> Result<Value, Fail> {
        let mut db = self.proxy_session().await?;
        let mut switches = Self::read_proxy_switches(&mut db)
            .await
            .map_err(|_| unavailable())?;
        if db.dialect() == Dialect::Sqlite {
            switches.direct_accounts = DbQuery::new(
                "SELECT account_id FROM redrouter_proxy_direct_accounts ORDER BY account_id",
            )
            .fetch_all(&mut db)
            .await
            .map_err(|_| unavailable())?
            .into_iter()
            .map(|row| row.get::<String>("account_id"))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| unavailable())?;
        }
        Ok(
            json!({"enabled": switches.enabled, "directAccounts": switches.direct_accounts, "skipRecentlyFailed": switches.skip}),
        )
    }

    async fn save_proxy_settings(
        &self,
        enabled: Option<bool>,
        accounts: Option<Vec<String>>,
        skip: Option<Option<bool>>,
        actor: &str,
    ) -> Result<(), Fail> {
        let mutation = self.0.mutation.lock().await;
        transaction!(&self.0.database, async |db| {
            let columns = ProxyColumns::for_session(db);
            let name = columns.setting_name;
            let value = columns.setting_value;
            let upsert = format!("INSERT INTO redrouter_proxy_settings ({name}, {value}) VALUES ($1,$2) ON CONFLICT ({name}) DO UPDATE SET {value} = $2");
            for (key, setting) in [("enabled", enabled.map(Some)), ("skip_recently_failed", skip)] {
                match setting {
                    Some(Some(flag)) => {
                        DbQuery::new(&upsert).bind(key).bind(if flag { "true" } else { "false" }).execute(db).await?;
                    }
                    Some(None) if db.dialect() == Dialect::Sqlite => {
                        DbQuery::new(format!("DELETE FROM redrouter_proxy_settings WHERE {name} = $1"))
                            .bind(key)
                            .execute(db)
                            .await?;
                    }
                    Some(None) => {
                        DbQuery::new(&upsert).bind(key).bind("inherit").execute(db).await?;
                    }
                    None => {}
                }
            }
            if let Some(accounts) = &accounts {
                if db.dialect() == Dialect::Sqlite {
                    DbQuery::new("DELETE FROM redrouter_proxy_direct_accounts").execute(db).await?;
                    for account in accounts {
                        DbQuery::new("INSERT INTO redrouter_proxy_direct_accounts (account_id) VALUES ($1) ON CONFLICT (account_id) DO NOTHING")
                            .bind(account)
                            .execute(db)
                            .await?;
                    }
                } else {
                    // Replace the whole set with one write across replicas.
                    let mut accounts = accounts.clone();
                    accounts.sort_unstable();
                    accounts.dedup();
                    let json = serde_json::to_string(&accounts).map_err(|_| "invalid direct proxy accounts")?;
                    DbQuery::new(&upsert).bind("direct_accounts").bind(json).execute(db).await?;
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| unavailable())?;
        drop(mutation);
        self.audit_proxy(
            "proxy.settings",
            actor,
            "proxy-settings",
            Some(&json!({"enabled": enabled, "directAccounts": accounts, "skipRecentlyFailed": skip})),
        )
        .await;
        Ok(())
    }

    /// Legacy `proxyEgressKey` of a registry entry, cached by its client
    /// key; none when its username cannot be decrypted.
    async fn egress_key(&self, proxy: &StoredProxy) -> Option<String> {
        let cache_key = client_key(proxy);
        let cached = egress_key_cache()
            .lock()
            .ok()
            .and_then(|cache| cache.get(&cache_key).cloned());
        if let Some(found) = cached {
            return found;
        }
        let username = self
            .decrypt_credential(&proxy.username_ciphertext, &username_aad(&proxy.id))
            .await
            .ok()?;
        let key = proxy_health::egress_key(&proxy.kind, username.as_str(), &proxy.host, proxy.port);
        if let Ok(mut cache) = egress_key_cache().lock() {
            if cache.len() >= CLIENT_CACHE_LIMIT {
                cache.clear();
            }
            cache.insert(cache_key, key.clone());
        }
        key
    }

    /// Deliver a proxy webhook event without holding the request.
    fn emit_proxy_event(&self, event: &'static str, data: String) {
        let control = self.clone();
        tokio::spawn(async move {
            control.dispatch_webhook_event(event, data).await;
        });
    }

    /// Legacy `emitSetAside`: one `proxy.set_aside` per egress key per
    /// rebound window.
    fn note_set_aside(&self, key: &str, kind: RefusalKind, period: i64, now: i64) {
        let admitted = proxy_health::throttles()
            .0
            .admit(key, now, proxy_health::rebound_ms());
        if !admitted {
            return;
        }
        let data = super::webhooks::ordered_object(&[
            ("reason", Value::from(kind.name())),
            (
                "setAsideUntil",
                Value::from(iso(now.saturating_add(period))),
            ),
            ("durationMs", Value::from(period)),
            (
                "egressKeyMasked",
                Value::from(proxy_health::mask_egress_key(key)),
            ),
            ("timestamp", Value::from(now)),
        ]);
        self.emit_proxy_event("proxy.set_aside", data);
    }

    /// Legacy `noteProxyOutcome` with the proxy dispatcher's transport
    /// hooks: the attempt counts in the proxy's health, a 429 from an
    /// egress-bucketed provider sets it aside, a success clears it, and
    /// repeated transport failures set it aside once another egress reached
    /// the same destination.
    pub(crate) fn note_proxy_outcome(
        &self,
        egress: &ProxyEgress,
        provider: Option<&str>,
        destination_host: Option<&str>,
        outcome: Outcome,
        latency_ms: f64,
    ) {
        let now = unix_time_ms().unwrap_or_default();
        let latency = matches!(outcome, Outcome::Status(_)).then_some(latency_ms);
        proxy_health::stats().record(&egress.endpoint, outcome, latency, now);
        let Some(key) = egress.key.as_deref() else {
            return;
        };
        let destination = proxy_health::destination_key(destination_host);
        let started = proxy_health::apply_outcome(
            &mut proxy_health::memory(),
            key,
            destination.as_deref(),
            crate::provider_error_rules::is_egress_bucketed_lock_scope(provider),
            outcome,
            proxy_health::skip_recently_failed(),
            now,
        );
        if let Some((kind, period)) = started {
            self.note_set_aside(key, kind, period, now);
        }
    }

    /// Legacy fast-fail probe: a TCP connect to an HTTP or HTTPS proxy,
    /// fired without holding the attempt; a refused connect sets the proxy
    /// aside, an answered one ends its unreachable period.
    fn probe_proxy(&self, proxy: &StoredProxy, egress: &ProxyEgress) {
        if proxy.kind == "socks5" {
            return;
        }
        let Ok(port) = u16::try_from(proxy.port) else {
            return;
        };
        let started =
            proxy_health::probes().begin(&egress.endpoint, unix_time_ms().unwrap_or_default());
        if !started {
            return;
        }
        let control = self.clone();
        let host = crate::proxy_family::strip_ipv6_brackets(&proxy.host).to_owned();
        let egress = egress.clone();
        tokio::spawn(async move {
            let timeout = Duration::from_millis(proxy_health::probe_timeout_ms());
            let healthy = matches!(
                tokio::time::timeout(
                    timeout,
                    tokio::net::TcpStream::connect((host.as_str(), port))
                )
                .await,
                Ok(Ok(_))
            );
            let now = unix_time_ms().unwrap_or_default();
            proxy_health::probes().finish(&egress.endpoint, healthy, now);
            let Some(key) = egress.key.as_deref() else {
                return;
            };
            let period = proxy_health::apply_probe(
                &mut proxy_health::memory(),
                key,
                healthy,
                proxy_health::skip_recently_failed(),
                now,
            );
            if let Some(period) = period {
                control.note_set_aside(key, RefusalKind::ProxyUnreachable, period, now);
            }
        });
    }

    /// Legacy `pickFromCandidates`: one member of the pool, with the
    /// rotation stored like the legacy cursor writes, after the
    /// `proxy.pool.exhausted` check.
    async fn pick_pool_member(
        &self,
        db: &mut Session,
        scope: &'static str,
        scope_id: &str,
        members: &[StoredProxy],
    ) -> Result<usize, &'static str> {
        let now_ms = unix_time_ms().unwrap_or_default();
        let skip = proxy_health::skip_recently_failed();
        let mut signals = vec![MemberSignals::default(); members.len()];
        let has_refusals = !proxy_health::memory().is_empty();
        if skip && has_refusals {
            let mut keys = Vec::with_capacity(members.len());
            for member in members {
                keys.push(self.egress_key(member).await);
            }
            let mut memory = proxy_health::memory();
            for (signal, key) in signals.iter_mut().zip(&keys) {
                signal.avoided = key
                    .as_deref()
                    .is_some_and(|key| memory.is_avoided(key, now_ms));
            }
        }
        if proxy_health::pool_exhausted(&signals, skip) {
            let admitted =
                proxy_health::throttles()
                    .1
                    .admit(scope, now_ms, proxy_health::rebound_ms());
            if admitted {
                let data = super::webhooks::ordered_object(&[
                    ("scope", Value::from(scope)),
                    ("poolSize", Value::from(members.len())),
                    ("setAsideCount", Value::from(members.len())),
                    ("fallback", Value::from("fail-closed-serve")),
                    ("timestamp", Value::from(now_ms)),
                ]);
                self.emit_proxy_event("proxy.pool.exhausted", data);
            }
        }
        if members.len() <= 1 {
            return Ok(0);
        }
        {
            let probes = proxy_health::probes();
            for (signal, member) in signals.iter_mut().zip(members) {
                signal.unhealthy = probes.cached(
                    &proxy_health::endpoint_key(&member.host, member.port),
                    now_ms,
                ) == Some(false);
            }
        }
        let columns = ProxyColumns::for_session(db);
        let stamp = iso(now_ms);
        for _ in 0..8 {
            let Some(state) = self.rotation_state(db, scope, scope_id).await? else {
                ensure_rotation(db, scope, scope_id, &stamp).await?;
                continue;
            };
            if state.strategy == "latency" {
                let stats = proxy_health::stats();
                let window_ms = proxy_health::latency_window_hours() * 3_600_000;
                for (signal, member) in signals.iter_mut().zip(members) {
                    signal.latency_ms = stats
                        .window(
                            &proxy_health::endpoint_key(&member.host, member.port),
                            now_ms,
                            window_ms,
                        )
                        .average_latency();
                }
            }
            let (index, write) = pick(&state, &signals, skip, now_ms, random_u64());
            let (cursor, rotated) = match write {
                RotationWrite::None => return Ok(index),
                RotationWrite::Cursor(cursor) => (cursor, false),
                RotationWrite::CursorAndRotated(cursor) => (cursor, true),
            };
            let rotated_at = if rotated { "rotated_at = $2, " } else { "" };
            let written = DbQuery::new(format!(
                "UPDATE redrouter_proxy_scope_rotation SET {rotated_at}cursor = $1, {} = $2 WHERE scope = $3 AND scope_id = $4 AND cursor = $5",
                columns.updated,
            ))
            .bind(cursor)
            .bind(&stamp)
            .bind(scope)
            .bind(scope_id)
            .bind(state.cursor)
            .execute(db)
            .await?;
            if written == 1 {
                return Ok(index);
            }
        }
        Err("proxy pool rotation busy")
    }

    /// The registry entry an account's attempt goes through (legacy
    /// `resolveProxyForConnection` over the registry), or why it goes direct
    /// or is skipped.
    async fn resolve_account_proxy(
        &self,
        account: &str,
        provider: Option<&str>,
    ) -> Result<Resolution, &'static str> {
        #[cfg(feature = "reddb-embedded")]
        if matches!(
            self.0.database.as_ref(),
            crate::storage::Database::Embedded { .. }
        ) {
            return Ok(Resolution::Direct);
        }
        let mut db = Session::read(&self.0.database).await?;
        let switches = Self::read_proxy_switches(&mut db).await?;
        proxy_health::set_skip_override(switches.skip);
        if !switches.enabled {
            return Ok(Resolution::Direct);
        }
        let direct = if db.dialect() == Dialect::Sqlite {
            DbQuery::new(
                "SELECT account_id FROM redrouter_proxy_direct_accounts WHERE account_id = $1",
            )
            .bind(account)
            .fetch_optional(&mut db)
            .await?
            .is_some()
        } else {
            switches.direct_accounts.iter().any(|id| id == account)
        };
        if direct {
            return Ok(Resolution::Direct);
        }
        let columns = ProxyColumns::for_session(&db);
        let rows = DbQuery::new(format!(
            "SELECT proxy_id, scope FROM redrouter_proxy_assignments WHERE {} AND (scope = 'global' OR (scope = 'account' AND scope_id = $1) OR (scope = 'provider' AND scope_id = $2)) ORDER BY position ASC, id ASC",
            columns.active_member,
        ))
        .bind(account)
        .bind(provider.unwrap_or_default())
        .fetch_all(&mut db)
        .await?;
        let mut pools: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            pools
                .entry(row.get("scope")?)
                .or_default()
                .push(row.get("proxy_id")?);
        }
        let mut blocked = false;
        for (scope, scope_id) in [
            ("account", Some(account)),
            ("provider", provider),
            ("global", Some(GLOBAL_SCOPE_ID)),
        ] {
            let (Some(scope_id), Some(ids)) = (scope_id, pools.remove(scope)) else {
                continue;
            };
            let mut members = Vec::new();
            for id in ids {
                if let Some(proxy) = read_proxy(&mut db, &id).await? {
                    if alive(&proxy.status) {
                        members.push(proxy);
                    } else {
                        blocked = true;
                    }
                }
            }
            if !members.is_empty() {
                let index = self
                    .pick_pool_member(&mut db, scope, scope_id, &members)
                    .await?;
                let proxy = members
                    .into_iter()
                    .nth(index)
                    .ok_or("proxy pool member missing")?;
                return Ok(Resolution::Via(Box::new(proxy), scope, scope_id.to_owned()));
            }
        }
        Ok(if blocked {
            Resolution::Blocked
        } else {
            Resolution::Direct
        })
    }

    /// Resolve the configured egress before sending any upstream traffic.
    pub(crate) async fn account_proxy(
        &self,
        account: &str,
        provider: Option<&str>,
    ) -> AccountProxy {
        let proxy = match self.resolve_account_proxy(account, provider).await {
            Ok(Resolution::Via(proxy, _, _)) => *proxy,
            Ok(Resolution::Direct) => return AccountProxy::Direct,
            Err(error) => {
                eprintln!("Outbound proxy resolution failed; the account was skipped: {error}");
                return AccountProxy::Blocked;
            }
            Ok(Resolution::Blocked) => return AccountProxy::Blocked,
        };
        let egress = ProxyEgress {
            key: self.egress_key(&proxy).await,
            endpoint: proxy_health::endpoint_key(&proxy.host, proxy.port),
        };
        self.probe_proxy(&proxy, &egress);
        let key = client_key(&proxy);
        if let Some(client) = cached_client(&key) {
            return AccountProxy::Via(client, egress);
        }
        let (Ok(username), Ok(password)) = (
            self.decrypt_credential(&proxy.username_ciphertext, &username_aad(&proxy.id))
                .await,
            self.decrypt_credential(&proxy.password_ciphertext, &password_aad(&proxy.id))
                .await,
        ) else {
            return AccountProxy::Blocked;
        };
        let Ok(port) = u16::try_from(proxy.port) else {
            return AccountProxy::Blocked;
        };
        match build_client(
            &proxy.kind,
            &proxy.host,
            port,
            username.as_str(),
            password.as_str(),
            &proxy.family,
        )
        .await
        {
            Ok(client) => {
                let proxied = Proxied {
                    client,
                    endpoint: Arc::new(ProxyEndpoint {
                        kind: proxy.kind.clone(),
                        host: proxy.host.clone(),
                        port,
                        username: zeroize::Zeroizing::new(username.as_str().to_owned()),
                        password: zeroize::Zeroizing::new(password.as_str().to_owned()),
                        family: proxy.family.clone(),
                    }),
                };
                cache_client(key, &proxied);
                AccountProxy::Via(proxied, egress)
            }
            Err(()) => AccountProxy::Blocked,
        }
    }
}

pub(crate) async fn admin(
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<(ControlPlane, String), Fail> {
    let Some(control) = &state.control_plane else {
        return Err(Fail::new(
            StatusCode::NOT_FOUND,
            "Management API is disabled",
        ));
    };
    match control.authorized_admin_actor(headers).await {
        Some(actor) => Ok((control.clone(), actor)),
        None => Err(Fail::new(StatusCode::UNAUTHORIZED, "Invalid admin key")),
    }
}

/// Legacy `GET /api/v1/management/proxies/health` and
/// `/api/settings/proxies/health` (`getProxyHealthStats`): every registry
/// entry by name with the counters of the attempts it carried in the last
/// `hours` (default 24, 1 to 720), from this process's memory instead of
/// `proxy_logs`; the daemon adds the set-aside in force, if any. Connection
/// tests, sweep verdicts and the blocked history are not ported.
pub async fn health(
    State(state): State<ProxyState>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let requested = params
        .get("hours")
        .filter(|hours| !hours.is_empty())
        .map_or(24.0, |hours| {
            hours.trim().parse::<f64>().unwrap_or(f64::NAN)
        });
    let hours = if requested.is_nan() || requested == 0.0 {
        24.0
    } else {
        requested.clamp(1.0, proxy_health::MAX_WINDOW_HOURS as f64)
    };
    let mut db = match control.proxy_session().await {
        Ok(db) => db,
        Err(fail) => return fail.response(),
    };
    let columns = ProxyColumns::for_session(&db);
    let proxies = match DbQuery::new(format!(
        "SELECT {} FROM redrouter_proxy_registry WHERE {} ORDER BY name ASC, id ASC",
        columns.registry(),
        columns.visible_proxy,
    ))
    .fetch_all(&mut db)
    .await
    .and_then(|rows| {
        rows.into_iter()
            .map(|row| StoredProxy::from_row(row, columns))
            .collect::<Result<Vec<_>, _>>()
    }) {
        Ok(proxies) => proxies,
        Err(_) => return unavailable().response(),
    };
    drop(db);
    let mut keys = Vec::with_capacity(proxies.len());
    for proxy in &proxies {
        keys.push(control.egress_key(proxy).await);
    }
    let now = unix_time_ms().unwrap_or_default();
    let window_ms = (hours * 3_600_000.0) as i64;
    let items: Vec<Value> = {
        let stats = proxy_health::stats();
        let mut memory = proxy_health::memory();
        proxies
            .iter()
            .zip(&keys)
            .map(|(proxy, key)| {
                let counters = stats.window(
                    &proxy_health::endpoint_key(&proxy.host, proxy.port),
                    now,
                    window_ms,
                );
                let transport_rate = if counters.measured == 0 {
                    Value::Null
                } else {
                    percent(
                        counters.transport_ok,
                        counters.transport_ok + counters.transport_failures,
                    )
                };
                let status = if proxy.status.is_empty() {
                    "active"
                } else {
                    proxy.status.as_str()
                };
                let set_aside = key
                    .as_deref()
                    .and_then(|key| memory.snapshot(key, now))
                    .map(|snapshot| {
                        json!({
                            "kind": snapshot.kind.name(),
                            "setAsideAt": snapshot.set_aside_at,
                            "endsAt": snapshot.ends_at,
                            "streak": snapshot.streak,
                        })
                    });
                json!({
                    "proxyId": proxy.id,
                    "name": proxy.name,
                    "type": proxy.kind,
                    "host": proxy.host,
                    "port": proxy.port,
                    "status": status,
                    "totalRequests": counters.total,
                    "successCount": counters.success,
                    "errorCount": counters.error,
                    "timeoutCount": counters.timeout,
                    "successRate": percent(counters.success, counters.total),
                    "connectionTests": 0,
                    "connectionTestSuccess": 0,
                    "realRequests": counters.total,
                    "measuredRequests": counters.measured,
                    "measured": counters.measured > 0,
                    "transportOk": counters.transport_ok,
                    "transportFailures": counters.transport_failures,
                    "transportRate": transport_rate,
                    "upstream4xx": counters.upstream_4xx,
                    "upstream5xx": counters.upstream_5xx,
                    "avgLatencyMs": counters.average_latency().map(|latency| latency.round() as i64),
                    "lastSeenAt": counters.last_seen_ms.map(iso),
                    "setAside": set_aside,
                })
            })
            .collect()
    };
    Json(json!({
        "items": items,
        "total": items.len(),
        "windowHours": js_number(requested),
    }))
    .into_response()
}

fn pagination(params: &HashMap<String, String>, default: i64) -> (i64, i64) {
    let number = |key: &str| {
        params
            .get(key)
            .filter(|value| !value.is_empty())
            .and_then(|value| value.trim().parse::<f64>().ok())
    };
    let limit = number("limit").unwrap_or(default as f64);
    let limit = if limit.is_nan() {
        default
    } else {
        limit.clamp(1.0, 200.0) as i64
    };
    let offset = number("offset").unwrap_or(0.0);
    let offset = if offset.is_nan() {
        0
    } else {
        offset.max(0.0) as i64
    };
    (limit, offset)
}

/// Legacy `GET /api/v1/management/proxies` and `/api/settings/proxies`:
/// one entry by `id`, its assignments with `where_used=1` (or `whereUsed`),
/// or a page of entries.
pub async fn list(
    State(state): State<ProxyState>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let result = async {
        if let Some(id) = params.get("id").filter(|id| !id.is_empty()) {
            let where_used = params.get("where_used").or_else(|| params.get("whereUsed"));
            if where_used.map(String::as_str) == Some("1") {
                let mut db = control.proxy_session().await?;
                let columns = ProxyColumns::for_session(&db);
                let rows = DbQuery::new(format!(
                    "SELECT {} FROM redrouter_proxy_assignments WHERE proxy_id = $1 AND {} ORDER BY scope, scope_id",
                    columns.assignments(), columns.active_member,
                ))
                .bind(id)
                .fetch_all(&mut db)
                .await
                .and_then(|rows| rows.into_iter().map(|row| read_assignment(row, columns)).collect::<Result<Vec<_>, _>>())
                .map_err(|_| unavailable())?;
                return Ok(json!({
                    "count": rows.len(),
                    "assignments": rows.iter().map(assignment_view).collect::<Vec<_>>(),
                }));
            }
            return match control.stored_proxy(id).await? {
                Some(proxy) => Ok(proxy.view()),
                None => Err(Fail::new(StatusCode::NOT_FOUND, "Proxy not found")),
            };
        }
        let (limit, offset) = pagination(&params, 50);
        let (proxies, total) = control.stored_proxies(limit, offset).await?;
        Ok::<_, Fail>(json!({
            "items": proxies.iter().map(StoredProxy::view).collect::<Vec<_>>(),
            "page": {"limit": limit, "offset": offset, "total": total},
        }))
    }
    .await;
    match result {
        Ok(body) => Json(body).into_response(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `handleProxyCreate`: 201 with the redacted entry (and its
/// assignment when one was given).
pub async fn create(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let parsed = object(&body).and_then(|body| {
        let fields = parse_fields(&body, &["assignment"])?;
        Ok((fields, parse_inline_assignment(&body)?))
    });
    let (fields, assignment) = match parsed {
        Ok(parsed) => parsed,
        Err(fail) => return fail.response(),
    };
    let with_assignment = assignment.is_some();
    match control.create_proxy(fields, assignment, &actor).await {
        Ok((proxy, assigned)) => {
            let mut view = proxy.view();
            if with_assignment {
                view["assignment"] = assigned.as_ref().map_or(Value::Null, assignment_view);
            }
            (StatusCode::CREATED, Json(view)).into_response()
        }
        Err(fail) => fail.response(),
    }
}

/// Legacy `handleProxyUpdate`.
pub async fn update(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let parsed = object(&body).and_then(|body| {
        let id = match body.get("id") {
            Some(Value::String(id)) if !id.trim().is_empty() => id.trim().to_owned(),
            _ => return Err(field_error("id is required")),
        };
        let fields = parse_fields(&body, &["id", "assignment"])?;
        Ok((id, fields, parse_inline_assignment(&body)?))
    });
    let (id, fields, assignment) = match parsed {
        Ok(parsed) => parsed,
        Err(fail) => return fail.response(),
    };
    let with_assignment = assignment.is_some();
    match control.update_proxy(&id, fields, assignment, &actor).await {
        Ok(Some((proxy, assigned))) => {
            let mut view = proxy.view();
            if with_assignment {
                view["assignment"] = assigned.as_ref().map_or(Value::Null, assignment_view);
            }
            Json(view).into_response()
        }
        Ok(None) => Fail::new(StatusCode::NOT_FOUND, "Proxy not found").response(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `handleProxyDelete`: `?id=` and `force=1`.
pub async fn remove(
    State(state): State<ProxyState>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let Some(id) = params.get("id").filter(|id| !id.is_empty()) else {
        return Fail::new(StatusCode::BAD_REQUEST, "id is required").response();
    };
    let force = params.get("force").map(String::as_str) == Some("1");
    match control.delete_proxy(id, force, &actor).await {
        Ok(true) => Json(json!({"success": true})).into_response(),
        Ok(false) => Fail::new(StatusCode::NOT_FOUND, "Proxy not found").response(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `GET /api/v1/management/proxies/assignments`.
pub async fn list_assignments(
    State(state): State<ProxyState>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let result = async {
        if let Some(account) = params.get("resolve_connection_id").filter(|id| !id.is_empty()) {
            return Ok(match control
                .resolve_account_proxy(account, None)
                .await
                .map_err(|_| unavailable())?
            {
                Resolution::Via(proxy, level, level_id) => json!({
                    "proxy": {
                        "type": proxy.kind,
                        "host": proxy.host,
                        "port": proxy.port,
                        "username": if proxy.username_ciphertext.is_empty() { "" } else { "***" },
                        "password": if proxy.password_ciphertext.is_empty() { "" } else { "***" },
                        "family": proxy.family,
                        "name": proxy.name,
                    },
                    "level": level,
                    "levelId": if level == "global" { None } else { Some(level_id) },
                    "source": "registry",
                }),
                Resolution::Direct | Resolution::Blocked => {
                    json!({"proxy": null, "level": "direct", "levelId": null})
                }
            });
        }
        let mut db = control.proxy_session().await?;
        let columns = ProxyColumns::for_session(&db);
        let mut rows = DbQuery::new(format!(
            "SELECT {} FROM redrouter_proxy_assignments WHERE {} ORDER BY scope, scope_id",
            columns.assignments(), columns.active_member,
        ))
        .fetch_all(&mut db)
        .await
        .and_then(|rows| rows.into_iter().map(|row| read_assignment(row, columns)).collect::<Result<Vec<_>, _>>())
        .map_err(|_| unavailable())?;
        if let Some(proxy_id) = params.get("proxy_id").filter(|id| !id.is_empty()) {
            rows.retain(|row| &row.1 == proxy_id);
        } else if let Some(scope) = params.get("scope").filter(|scope| !scope.is_empty()) {
            let scope = normalize_scope(scope);
            rows.retain(|row| row.2 == scope);
        }
        if let Some(scope_id) = params.get("scope_id").filter(|id| !id.is_empty()) {
            rows.retain(|row| &row.3 == scope_id);
        }
        let (limit, offset) = pagination(&params, 100);
        let total = rows.len();
        let items: Vec<Value> = rows
            .iter()
            .skip(usize::try_from(offset).unwrap_or(usize::MAX))
            .take(usize::try_from(limit).unwrap_or(0))
            .map(assignment_view)
            .collect();
        Ok::<_, Fail>(json!({"items": items, "page": {"limit": limit, "offset": offset, "total": total}}))
    }
    .await;
    match result {
        Ok(body) => Json(body).into_response(),
        Err(fail) => fail.response(),
    }
}

fn proxy_id_field(body: &Map<String, Value>, required: bool) -> Result<Option<String>, Fail> {
    match body.get("proxyId") {
        None | Some(Value::Null) if !required => Ok(None),
        Some(Value::String(id)) if !id.trim().is_empty() => Ok(Some(id.trim().to_owned())),
        Some(Value::String(_)) if !required => Ok(None),
        _ => Err(field_error("proxyId is required")),
    }
}

fn strict_keys(body: &Map<String, Value>, allowed: &[&str]) -> Result<(), Fail> {
    if body.keys().any(|key| !allowed.contains(&key.as_str())) {
        Err(field_error("Unrecognized key in request body"))
    } else {
        Ok(())
    }
}

/// Legacy `PUT /api/v1/management/proxies/assignments`.
pub async fn put_assignment(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let parsed = object(&body).and_then(|body| {
        strict_keys(&body, &["scope", "scopeId", "proxyId"])?;
        Ok((
            parse_scope(
                &body,
                "scopeId",
                "scopeId is required for provider/account/combo/key scope",
            )?,
            proxy_id_field(&body, false)?,
        ))
    });
    let (assignment, proxy_id) = match parsed {
        Ok(parsed) => parsed,
        Err(fail) => return fail.response(),
    };
    match control
        .assign_proxy(&assignment, proxy_id.as_deref(), &actor)
        .await
    {
        Ok(assigned) => Json(json!({
            "success": true,
            "assignment": assigned.as_ref().map_or(Value::Null, assignment_view),
        }))
        .into_response(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `PUT /api/v1/management/proxies/bulk-assign`.
pub async fn bulk_assign(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let parsed = object(&body).and_then(|body| {
        strict_keys(&body, &["scope", "scopeIds", "proxyId"])?;
        let scope = match body.get("scope") {
            Some(Value::String(scope))
                if matches!(
                    scope.as_str(),
                    "global" | "provider" | "account" | "combo" | "key"
                ) =>
            {
                normalize_scope(scope)
            }
            _ => return Err(field_error("Invalid scope")),
        };
        let ids = match body.get("scopeIds") {
            None => Vec::new(),
            Some(Value::Array(ids)) => ids
                .iter()
                .map(|id| match id {
                    Value::String(id) if !id.trim().is_empty() => Ok(id.trim().to_owned()),
                    _ => Err(field_error("Invalid scopeIds")),
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(field_error("Invalid scopeIds")),
        };
        if scope != "global" && ids.is_empty() {
            return Err(field_error(
                "scopeIds is required for provider/account/combo/key scope",
            ));
        }
        Ok((scope, ids, proxy_id_field(&body, false)?))
    });
    let (scope, ids, proxy_id) = match parsed {
        Ok(parsed) => parsed,
        Err(fail) => return fail.response(),
    };
    let requested = if scope == "global" { 1 } else { ids.len() };
    let targets: Vec<String> = if scope == "global" {
        vec![GLOBAL_SCOPE_ID.to_owned()]
    } else {
        let mut seen = HashSet::new();
        ids.into_iter()
            .filter(|id| seen.insert(id.clone()))
            .collect()
    };
    let mut updated = 0;
    let mut failed = Vec::new();
    for scope_id in targets {
        let assignment = Assignment {
            scope,
            scope_id: scope_id.clone(),
        };
        match control
            .assign_proxy(&assignment, proxy_id.as_deref(), &actor)
            .await
        {
            Ok(_) => updated += 1,
            Err(fail) if fail.0.is_server_error() => return fail.response(),
            Err(fail) => failed.push(json!({"scopeId": scope_id, "reason": fail.1})),
        }
    }
    Json(json!({
        "success": true,
        "scope": scope,
        "requested": requested,
        "updated": updated,
        "failed": failed,
    }))
    .into_response()
}

/// Legacy `GET /api/settings/proxies/pool?scope=&scopeId=`.
pub async fn get_pool(
    State(state): State<ProxyState>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let Some(scope) = params.get("scope").filter(|scope| !scope.is_empty()) else {
        return Fail::new(StatusCode::BAD_REQUEST, "scope is required").response();
    };
    let mut query = Map::new();
    query.insert("scope".to_owned(), json!(scope));
    if let Some(id) = params.get("scopeId") {
        query.insert("scopeId".to_owned(), json!(id));
    }
    let assignment = match parse_scope(
        &query,
        "scopeId",
        "scopeId is required for provider/account/combo/key scope",
    ) {
        Ok(assignment) => assignment,
        Err(fail) => return fail.response(),
    };
    let result = async {
        let mut db = control.proxy_session().await?;
        let members = control
            .scope_members(&mut db, assignment.scope, &assignment.scope_id)
            .await
            .map_err(|_| unavailable())?;
        let strategy = control
            .rotation_state(&mut db, assignment.scope, &assignment.scope_id)
            .await
            .map_err(|_| unavailable())?
            .map_or_else(|| "round-robin".to_owned(), |state| state.strategy);
        Ok::<_, Fail>(json!({
            "members": members.iter().map(assignment_view).collect::<Vec<_>>(),
            "strategy": strategy,
            "total": members.len(),
        }))
    }
    .await;
    match result {
        Ok(body) => Json(body).into_response(),
        Err(fail) => fail.response(),
    }
}

fn pool_member_body(body: &[u8]) -> Result<(Assignment, String), Fail> {
    let body = object(body)?;
    strict_keys(&body, &["scope", "scopeId", "proxyId"])?;
    let assignment = parse_scope(
        &body,
        "scopeId",
        "scopeId is required for provider/account/combo/key scope",
    )?;
    let proxy_id = proxy_id_field(&body, true)?.ok_or(field_error("proxyId is required"))?;
    Ok((assignment, proxy_id))
}

/// Legacy `PUT /api/settings/proxies/pool`: add a member.
pub async fn put_pool_member(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let (assignment, proxy_id) = match pool_member_body(&body) {
        Ok(parsed) => parsed,
        Err(fail) => return fail.response(),
    };
    match control
        .add_pool_member(&assignment, &proxy_id, &actor)
        .await
    {
        Ok(member) => Json(json!({
            "success": true,
            "member": member.as_ref().map_or(Value::Null, assignment_view),
        }))
        .into_response(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `DELETE /api/settings/proxies/pool`: remove a member.
pub async fn delete_pool_member(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let (assignment, proxy_id) = match pool_member_body(&body) {
        Ok(parsed) => parsed,
        Err(fail) => return fail.response(),
    };
    match control
        .remove_pool_member(&assignment, &proxy_id, &actor)
        .await
    {
        Ok(removed) => Json(json!({"success": true, "removed": removed})).into_response(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `PATCH /api/settings/proxies/pool`: the rotation strategy.
pub async fn patch_pool_strategy(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let parsed = object(&body).and_then(|body| {
        strict_keys(
            &body,
            &["scope", "scopeId", "strategy", "stickyWindowMinutes"],
        )?;
        let assignment = parse_scope(
            &body,
            "scopeId",
            "scopeId is required for provider/account/combo/key scope",
        )?;
        let strategy = match body.get("strategy") {
            Some(Value::String(strategy)) if STRATEGIES.contains(&strategy.as_str()) => {
                normalize_strategy(strategy)
            }
            _ => return Err(field_error("Invalid strategy")),
        };
        let sticky = match body.get("stickyWindowMinutes") {
            None => None,
            Some(value) => match value.as_f64() {
                Some(minutes) if minutes.fract() == 0.0 && (1.0..=1440.0).contains(&minutes) => {
                    Some(minutes as i64)
                }
                _ => return Err(field_error("Invalid stickyWindowMinutes")),
            },
        };
        Ok((assignment, strategy, sticky))
    });
    let (assignment, strategy, sticky) = match parsed {
        Ok(parsed) => parsed,
        Err(fail) => return fail.response(),
    };
    match control
        .set_rotation_strategy(&assignment, strategy, sticky, &actor)
        .await
    {
        Ok(()) => Json(json!({"success": true, "strategy": strategy})).into_response(),
        Err(fail) => fail.response(),
    }
}

/// `GET /api/admin/proxy-settings`: the instance switch (legacy
/// `settings.proxyEnabled`) and the accounts that go direct (legacy
/// `provider_connections.proxy_enabled = 0`).
pub async fn get_settings(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    match control.proxy_settings().await {
        Ok(view) => Json(view).into_response(),
        Err(fail) => fail.response(),
    }
}

/// `PUT /api/admin/proxy-settings`.
pub async fn put_settings(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let parsed = object(&body).and_then(|body| {
        strict_keys(&body, &["enabled", "directAccounts", "skipRecentlyFailed"])?;
        let enabled = match body.get("enabled") {
            None => None,
            Some(Value::Bool(enabled)) => Some(*enabled),
            Some(_) => return Err(field_error("enabled must be a boolean")),
        };
        let accounts = match body.get("directAccounts") {
            None => None,
            Some(Value::Array(ids)) => Some(
                ids.iter()
                    .map(|id| match id {
                        Value::String(id) if (1..=256).contains(&id.trim().len()) => {
                            Ok(id.trim().to_owned())
                        }
                        _ => Err(field_error("directAccounts must list account ids")),
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Some(_) => return Err(field_error("directAccounts must list account ids")),
        };
        // Legacy PROXY_SKIP_RECENTLY_FAILED override: a boolean, or null to
        // fall back to the environment.
        let skip = match body.get("skipRecentlyFailed") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::Bool(skip)) => Some(Some(*skip)),
            Some(_) => return Err(field_error("skipRecentlyFailed must be a boolean or null")),
        };
        if enabled.is_none() && accounts.is_none() && skip.is_none() {
            return Err(field_error("No valid fields to update"));
        }
        Ok((enabled, accounts, skip))
    });
    let (enabled, accounts, skip) = match parsed {
        Ok(parsed) => parsed,
        Err(fail) => return fail.response(),
    };
    match control
        .save_proxy_settings(enabled, accounts, skip, &actor)
        .await
    {
        Ok(()) => match control.proxy_settings().await {
            Ok(view) => Json(view).into_response(),
            Err(fail) => fail.response(),
        },
        Err(fail) => fail.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(strategy: &str, cursor: i64, rotated_at_ms: Option<i64>) -> RotationState {
        RotationState {
            strategy: strategy.to_owned(),
            cursor,
            sticky_window_minutes: 30,
            rotated_at_ms,
        }
    }

    fn plain(size: usize) -> Vec<MemberSignals> {
        vec![MemberSignals::default(); size]
    }

    #[test]
    fn picks_follow_the_legacy_rotation() {
        // A single member is served without touching the rotation.
        assert_eq!(
            pick(&state("round-robin", 7, None), &plain(1), true, 0, 0),
            (0, RotationWrite::None)
        );
        // Round-robin serves the cursor and advances it.
        assert_eq!(
            pick(&state("round-robin", 4, None), &plain(3), true, 0, 0),
            (1, RotationWrite::Cursor(5))
        );
        assert_eq!(
            pick(&state("round-robin", -1, None), &plain(3), true, 0, 0),
            (2, RotationWrite::Cursor(0))
        );
        // Sticky holds the member inside the window and advances after it;
        // a never-rotated sticky pool advances on its first pick.
        let now = 10 * 60_000 * 60;
        assert_eq!(
            pick(
                &state("sticky", 2, Some(now - 60_000)),
                &plain(3),
                true,
                now,
                0
            ),
            (2, RotationWrite::None)
        );
        assert_eq!(
            pick(
                &state("sticky", 2, Some(now - 30 * 60_000)),
                &plain(3),
                true,
                now,
                0
            ),
            (0, RotationWrite::CursorAndRotated(3))
        );
        assert_eq!(
            pick(&state("sticky", 0, None), &plain(3), true, now, 0),
            (1, RotationWrite::CursorAndRotated(1))
        );
        // Random draws a member; latency without measurements keeps the first.
        assert_eq!(
            pick(&state("random", 0, None), &plain(3), true, 0, 11),
            (2, RotationWrite::None)
        );
        assert_eq!(
            pick(&state("latency", 5, None), &plain(3), true, 0, 0),
            (0, RotationWrite::None)
        );
        // Without skipping, a set-aside member is served like any other.
        let mut members = plain(3);
        members[1].avoided = true;
        assert_eq!(
            pick(&state("round-robin", 1, None), &members, false, 0, 0),
            (1, RotationWrite::Cursor(2))
        );
        assert_eq!(
            pick(&state("round-robin", 1, None), &members, true, 0, 0),
            (2, RotationWrite::Cursor(2))
        );
    }

    // Generated from the legacy pickFromCandidates over a fake db
    // (scripts/legacy-oracle/oracles/proxy-refusal-oracle.mjs).
    #[test]
    fn picks_replay_the_legacy_ranked_rotation() {
        let oracle: Value =
            serde_json::from_str(include_str!("proxy_refusal_oracle.json")).unwrap();
        let now = 1_700_000_000_000_i64;
        let indexes = |value: &Value| -> Vec<usize> {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|index| index.as_u64().unwrap() as usize)
                .collect()
        };
        for case in oracle["picks"].as_array().unwrap() {
            let mut members = plain(case[1].as_u64().unwrap() as usize);
            for index in indexes(&case[4]) {
                members[index].avoided = true;
            }
            for index in indexes(&case[5]) {
                members[index].unhealthy = true;
            }
            for pair in case[6].as_array().unwrap() {
                members[pair[0].as_u64().unwrap() as usize].latency_ms = pair[1].as_f64();
            }
            let rotation = RotationState {
                strategy: case[0].as_str().unwrap().to_owned(),
                cursor: case[2].as_i64().unwrap(),
                sticky_window_minutes: 30,
                rotated_at_ms: case[3].as_i64().map(|ago| now - ago),
            };
            let (index, write) = pick(&rotation, &members, true, now, case[7].as_u64().unwrap());
            assert_eq!(index as u64, case[8].as_u64().unwrap(), "{case}");
            let writes = match write {
                RotationWrite::None => json!([]),
                RotationWrite::Cursor(cursor) => json!([["cursor", cursor]]),
                RotationWrite::CursorAndRotated(cursor) => json!([["rotated", cursor]]),
            };
            assert_eq!(writes, case[9], "{case}");
            assert_eq!(
                u64::from(proxy_health::pool_exhausted(&members, true)),
                case[10].as_u64().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn scopes_strategies_and_statuses_normalize_like_the_legacy() {
        assert_eq!(normalize_scope("KEY"), "account");
        assert_eq!(normalize_scope("provider"), "provider");
        assert_eq!(normalize_scope("anything"), "global");
        assert_eq!(normalize_strategy("sticky"), "sticky");
        assert_eq!(normalize_strategy("fastest"), "round-robin");
        assert!(alive("active") && alive("") && alive("Error-ish"));
        assert!(!alive("DEAD") && !alive("inactive") && !alive("down"));
    }

    #[test]
    fn ports_coerce_like_zod() {
        assert_eq!(port_field(&json!(8080)), Some(8080));
        assert_eq!(port_field(&json!(" 3128 ")), Some(3128));
        assert_eq!(port_field(&json!("")), None);
        assert_eq!(port_field(&json!(0)), None);
        assert_eq!(port_field(&json!(65536)), None);
        assert_eq!(port_field(&json!(80.5)), None);
        assert_eq!(port_field(&json!([])), None);
    }
}
