//! Quota pools: the quota sharing engine of the legacy router (`src/lib/quota`
//! with `db/quotaPools.ts`, `db/quotaGroups.ts`, `db/providerPlans.ts`,
//! `db/quotaConsumption.ts` and the `/api/quota/*` routes), on the SQLite
//! store like the usage ledger it settles beside.
//!
//! A pool shares one or more provider connections of a single provider among
//! client keys. Each key's allocation carries a weight (its fair share of the
//! pool), an optional absolute cap and a policy (`hard`, `soft`, `burst`). The
//! pool's limits are the provider plan of its primary connection (a manual
//! override, else the legacy plan catalog) multiplied by the number of member
//! connections. Before a chat attempt is sent to a pool member, the key's own
//! and the pool's consumption in each plan window (two-bucket sliding window
//! counters, legacy `SqliteQuotaStore`) go through the legacy fair-share
//! decision (`decideFairShare`, pinned to `quota_fair_share_oracle.json`); a
//! block answers 429 with the legacy message. Consumption is recorded when
//! the attempt settles (requests, prompt plus completion tokens, priced USD).
//!
//! Like the legacy engine every failure is open: a storage error never blocks
//! a request (B16) and a failed record is dropped (B29).
//!
//! The `percent` dimensions and the strict mode read the connection's
//! provider quota windows (legacy `getSaturation`), per-(key, model) caps
//! block one model over an hourly window, the pool's schedules (in
//! `quota_schedules`) close or limit it in time, and every refusal sends the
//! legacy `quota.exceeded` webhook.
//!
//! Quota-exclusive keys and the virtual `qtSd/` models are in `quota_share`.
//!
//! Not yet ported: the soft-policy deprioritization of a combo step (a soft
//! overage is admitted).

use super::quota_schedules;
use super::quota_share;
use super::*;
use crate::storage::Database;
use crate::usage_store::{Dialect, Query as DbQuery, Session, UsageRow};

pub(crate) const CREATE_GROUPS: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_groups (id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at TEXT NOT NULL)";
/// Legacy migration 088 seeds the default group every pool falls back to.
pub(crate) const SEED_GROUP: &str = "INSERT INTO redrouter_quota_groups (id, name, created_at) VALUES ('group-demo', 'GroupDemo', strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) ON CONFLICT (id) DO NOTHING";
pub(crate) const CREATE_POOLS: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_pools (id TEXT PRIMARY KEY, connection_id TEXT NOT NULL, name TEXT NOT NULL, group_id TEXT NOT NULL, created_at TEXT NOT NULL)";
pub(crate) const CREATE_POOL_CONNECTIONS: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_pool_connections (pool_id TEXT NOT NULL, connection_id TEXT NOT NULL, position BIGINT NOT NULL, PRIMARY KEY (pool_id, connection_id))";
pub(crate) const CREATE_ALLOCATIONS: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_allocations (pool_id TEXT NOT NULL, api_key_id TEXT NOT NULL, weight REAL NOT NULL, cap_value REAL, cap_unit TEXT, policy TEXT NOT NULL, PRIMARY KEY (pool_id, api_key_id))";
pub(crate) const CREATE_ALLOCATIONS_KEY_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_quota_allocations_key ON redrouter_quota_allocations (api_key_id)";
pub(crate) const CREATE_PLANS: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_plans (connection_id TEXT PRIMARY KEY, provider TEXT NOT NULL, dimensions_json TEXT NOT NULL, source TEXT NOT NULL, updated_at TEXT NOT NULL)";
pub(crate) const CREATE_CONSUMPTION: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_consumption (api_key_id TEXT NOT NULL, dimension_key TEXT NOT NULL, bucket_index BIGINT NOT NULL, consumed REAL NOT NULL, updated_at_unix_ms BIGINT NOT NULL, PRIMARY KEY (api_key_id, dimension_key, bucket_index))";
pub(crate) const CREATE_CONSUMPTION_DIMENSION_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_quota_consumption_dimension ON redrouter_quota_consumption (dimension_key, bucket_index)";
pub(crate) const CREATE_CONSUMPTION_TIME_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_quota_consumption_time ON redrouter_quota_consumption (updated_at_unix_ms)";
pub(crate) const CREATE_MODEL_CAPS: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_model_caps (pool_id TEXT NOT NULL, api_key_id TEXT NOT NULL, model TEXT NOT NULL, cap_value REAL NOT NULL, cap_unit TEXT NOT NULL, PRIMARY KEY (pool_id, api_key_id, model))";

/// Legacy default group (`group-demo`), protected from deletion.
// RedDB reserves created_at/updated_at and uses a single primary key.
// Keep the original SQLite schema readable by the legacy cutover import.
pub(crate) const REMOTE_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS redrouter_quota_groups (id TEXT PRIMARY KEY, name TEXT NOT NULL, created_stamp TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS redrouter_quota_pools (id TEXT PRIMARY KEY, connection_id TEXT NOT NULL, name TEXT NOT NULL, group_id TEXT NOT NULL, created_stamp TEXT NOT NULL, active BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS redrouter_quota_pool_connections (record_id TEXT PRIMARY KEY, pool_id TEXT NOT NULL, connection_id TEXT NOT NULL, position BIGINT NOT NULL, active BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS redrouter_quota_pool_connections_scope ON redrouter_quota_pool_connections (pool_id,active,position)",
    "CREATE TABLE IF NOT EXISTS redrouter_quota_allocations (record_id TEXT PRIMARY KEY, pool_id TEXT NOT NULL, api_key_id TEXT NOT NULL, allocation_weight REAL NOT NULL, cap_value REAL, cap_unit TEXT, allocation_policy TEXT NOT NULL, position BIGINT NOT NULL, assigned_stamp TEXT NOT NULL, active BIGINT NOT NULL)",
    CREATE_ALLOCATIONS_KEY_INDEX,
    "CREATE INDEX IF NOT EXISTS redrouter_quota_allocations_pool ON redrouter_quota_allocations (pool_id,active,position)",
    "CREATE TABLE IF NOT EXISTS redrouter_quota_plans (connection_id TEXT PRIMARY KEY, provider TEXT NOT NULL, dimensions_json TEXT NOT NULL, source TEXT NOT NULL, updated_stamp TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS redrouter_quota_consumption (record_id TEXT PRIMARY KEY, pool_id TEXT NOT NULL, api_key_id TEXT NOT NULL, dimension_key TEXT NOT NULL, bucket_index BIGINT NOT NULL, consumed REAL NOT NULL, updated_at_unix_ms BIGINT NOT NULL)",
    CREATE_CONSUMPTION_DIMENSION_INDEX,
    CREATE_CONSUMPTION_TIME_INDEX,
    "CREATE INDEX IF NOT EXISTS redrouter_quota_consumption_log ON redrouter_quota_consumption (pool_id,updated_at_unix_ms)",
    "CREATE TABLE IF NOT EXISTS redrouter_quota_model_caps (record_id TEXT PRIMARY KEY, pool_id TEXT NOT NULL, api_key_id TEXT NOT NULL, model TEXT NOT NULL, cap_value REAL NOT NULL, cap_unit TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS redrouter_quota_model_caps_scope ON redrouter_quota_model_caps (pool_id,api_key_id,model)",
    quota_schedules::CREATE_REMOTE,
    quota_schedules::CREATE_POOL_INDEX,
    quota_share::CREATE_KEY_SCOPES,
];

pub(crate) async fn seed_remote(db: &Database) -> Result<(), &'static str> {
    let mut session = Session::read(db).await?;
    DbQuery::new("INSERT INTO redrouter_quota_groups (id,name,created_stamp) VALUES ('group-demo','GroupDemo',$1) ON CONFLICT (id) DO NOTHING")
        .bind(now_iso()?)
        .execute(&mut session)
        .await?;
    Ok(())
}

fn created_column(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Sqlite {
        "created_at"
    } else {
        "created_stamp"
    }
}

fn active_filter(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Sqlite {
        "1 = 1"
    } else {
        "active = 1"
    }
}

fn stable_key(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|part| format!("{}:{part}", part.len()))
        .collect::<Vec<_>>()
        .join(":")
}

pub(crate) const DEFAULT_GROUP: &str = "group-demo";
const STORAGE: &str = "quota pool storage unavailable";
const MAX_NAME_CHARS: usize = 120;

// ---------------------------------------------------------------------------
// Dimensions (legacy `quota/dimensions.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaUnit {
    Percent,
    Requests,
    Tokens,
    Usd,
}

impl QuotaUnit {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "percent" => Some(Self::Percent),
            "requests" => Some(Self::Requests),
            "tokens" => Some(Self::Tokens),
            "usd" => Some(Self::Usd),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Percent => "percent",
            Self::Requests => "requests",
            Self::Tokens => "tokens",
            Self::Usd => "usd",
        }
    }

    /// Legacy `COUNTABLE_UNITS`: the store sums them per pool; `percent` is
    /// an upstream signal.
    fn countable(self) -> bool {
        !matches!(self, Self::Percent)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QuotaWindow {
    #[serde(rename = "5h")]
    FiveHours,
    #[serde(rename = "hourly")]
    Hourly,
    #[serde(rename = "daily")]
    Daily,
    #[serde(rename = "weekly")]
    Weekly,
    #[serde(rename = "monthly")]
    Monthly,
}

impl QuotaWindow {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "5h" => Some(Self::FiveHours),
            "hourly" => Some(Self::Hourly),
            "daily" => Some(Self::Daily),
            "weekly" => Some(Self::Weekly),
            "monthly" => Some(Self::Monthly),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::FiveHours => "5h",
            Self::Hourly => "hourly",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
        }
    }

    /// Legacy `WINDOW_MS` (a month is 30 days).
    pub(crate) fn millis(self) -> i64 {
        const HOUR: i64 = 60 * 60 * 1000;
        match self {
            Self::Hourly => HOUR,
            Self::FiveHours => 5 * HOUR,
            Self::Daily => 24 * HOUR,
            Self::Weekly => 7 * 24 * HOUR,
            Self::Monthly => 30 * 24 * HOUR,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Hard,
    Soft,
    Burst,
}

impl Policy {
    /// Legacy `normalizePolicy`: an unknown policy is the most restrictive.
    pub(crate) fn parse_or_hard(value: &str) -> Self {
        match value {
            "soft" => Self::Soft,
            "burst" => Self::Burst,
            _ => Self::Hard,
        }
    }

    fn strict_parse(value: &str) -> Option<Self> {
        match value {
            "hard" => Some(Self::Hard),
            "soft" => Some(Self::Soft),
            "burst" => Some(Self::Burst),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Hard => "hard",
            Self::Soft => "soft",
            Self::Burst => "burst",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dimension {
    pub unit: QuotaUnit,
    pub window: QuotaWindow,
    pub limit: f64,
}

/// Legacy `dimensionKeyToString`: `<poolId>:<unit>:<window>`.
pub(crate) fn dimension_key(bucket: &str, unit: QuotaUnit, window: QuotaWindow) -> String {
    format!("{bucket}:{}:{}", unit.as_str(), window.as_str())
}

// ---------------------------------------------------------------------------
// Plans (legacy `quota/planRegistry.ts` and `planResolver.ts`)
// ---------------------------------------------------------------------------

/// Legacy `KNOWN_PLANS`, in its declaration order. `f64::EPSILON` is the
/// legacy `Number.EPSILON` placeholder: "set the real limit manually".
pub(crate) const KNOWN_PROVIDERS: [&str; 13] = [
    "codex",
    "claude",
    "glm",
    "minimax",
    "deepseek",
    "bailian",
    "kimi",
    "kimi-coding",
    "muse-code",
    "xiaomi-mimo",
    "xiaomi-mimo-token-plan",
    "alibaba",
    "grok-cli",
];

pub(crate) fn known_plan(provider: &str) -> Option<Vec<Dimension>> {
    use QuotaUnit::{Percent, Requests, Tokens, Usd};
    use QuotaWindow::{Daily, FiveHours, Hourly, Monthly, Weekly};
    let dim = |unit, window, limit| Dimension {
        unit,
        window,
        limit,
    };
    let unknown = f64::EPSILON;
    Some(match provider {
        "codex" | "claude" => vec![dim(Percent, FiveHours, 100.0), dim(Percent, Weekly, 100.0)],
        "glm" | "minimax" | "kimi-coding" => {
            vec![
                dim(Tokens, FiveHours, unknown),
                dim(Tokens, Weekly, unknown),
            ]
        }
        "deepseek" => vec![dim(Usd, Monthly, unknown)],
        "bailian" => vec![
            dim(Percent, FiveHours, 100.0),
            dim(Percent, Weekly, 100.0),
            dim(Percent, Monthly, 100.0),
        ],
        "kimi" => vec![dim(Requests, Hourly, 1500.0)],
        "muse-code" => vec![dim(Tokens, Weekly, unknown)],
        "xiaomi-mimo" | "xiaomi-mimo-token-plan" => vec![dim(Tokens, Monthly, 4_100_000_000.0)],
        "alibaba" => vec![dim(Requests, Monthly, 90_000.0)],
        "grok-cli" => vec![
            dim(Requests, Daily, 864.0),
            dim(Tokens, Daily, 18_000_000.0),
            dim(Requests, Weekly, 6048.0),
            dim(Tokens, Weekly, 126_000_000.0),
        ],
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    pub connection_id: Option<String>,
    pub provider: String,
    pub dimensions: Vec<Dimension>,
    pub source: &'static str,
}

fn catalog_plan(provider: &str) -> PlanView {
    match known_plan(provider) {
        Some(dimensions) => PlanView {
            connection_id: None,
            provider: provider.to_owned(),
            dimensions,
            source: "auto",
        },
        None => PlanView {
            connection_id: None,
            provider: provider.to_owned(),
            dimensions: Vec::new(),
            source: "manual",
        },
    }
}

/// Legacy `resolvePlan`: a stored override with dimensions, else the catalog,
/// else an empty manual plan.
fn resolve_plan(stored: Option<PlanView>, provider: &str) -> PlanView {
    match stored {
        Some(plan) if !plan.dimensions.is_empty() => plan,
        _ => catalog_plan(provider),
    }
}

/// Legacy `parseDimensions` on read: malformed JSON is an empty plan.
fn decode_dimensions(json: &str) -> Vec<Dimension> {
    serde_json::from_str(json).unwrap_or_default()
}

/// Legacy `QuotaDimensionSchema` (`limit` positive).
pub(crate) fn validate_dimensions(value: &serde_json::Value) -> Option<Vec<Dimension>> {
    let items = value.as_array()?;
    let mut dimensions = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object()?;
        let unit = QuotaUnit::parse(object.get("unit")?.as_str()?)?;
        let window = QuotaWindow::parse(object.get("window")?.as_str()?)?;
        let limit = object.get("limit")?.as_f64()?;
        if !limit.is_finite() || limit <= 0.0 {
            return None;
        }
        dimensions.push(Dimension {
            unit,
            window,
            limit,
        });
    }
    Some(dimensions)
}

// ---------------------------------------------------------------------------
// Fair share (legacy `quota/fairShare.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShareDimension {
    pub(crate) unit: QuotaUnit,
    /// Global pool limit for this dimension.
    pub(crate) limit: f64,
    /// Consumed by every key of the pool.
    pub(crate) consumed_total: f64,
    /// Upstream saturation, 0..1.
    pub(crate) global_used_percent: f64,
    /// Consumed by this key.
    pub(crate) consumed: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShareAllocation {
    pub(crate) weight: f64,
    pub(crate) cap_value: Option<f64>,
    pub(crate) cap_unit: Option<QuotaUnit>,
    pub(crate) policy: Policy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShareReason {
    Ok,
    FairShare,
    CapAbsolute,
    GlobalSaturated,
}

impl ShareReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::FairShare => "fair-share",
            Self::CapAbsolute => "cap-absolute",
            Self::GlobalSaturated => "global-saturated",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShareDecision {
    pub(crate) allowed: bool,
    pub(crate) reason: ShareReason,
    pub(crate) penalized: bool,
}

/// Legacy `decideFairShare`: the absolute cap and the global ceiling always
/// hold; above the saturation threshold (strict mode) a `hard` key stops at
/// its fair share, a `soft` one is penalised past it and a `burst` one runs
/// while the pool has room; below it (generous mode) keys may borrow up to
/// the global limit.
pub(crate) fn decide_fair_share(
    dimensions: &[ShareDimension],
    allocation: &ShareAllocation,
    saturation_threshold: f64,
) -> ShareDecision {
    let block = |reason| ShareDecision {
        allowed: false,
        reason,
        penalized: false,
    };
    let mut penalized = false;
    for dimension in dimensions {
        let consumed = dimension.consumed;
        let fair_share = (allocation.weight / 100.0) * dimension.limit;
        if let Some(cap) = allocation.cap_value {
            if allocation.cap_unit == Some(dimension.unit) && consumed >= cap {
                return block(ShareReason::CapAbsolute);
            }
        }
        if dimension.consumed_total >= dimension.limit {
            return block(ShareReason::GlobalSaturated);
        }
        let strict = dimension.global_used_percent >= saturation_threshold;
        match allocation.policy {
            Policy::Hard if strict && consumed >= fair_share => {
                return block(ShareReason::FairShare)
            }
            Policy::Hard if !strict && consumed >= dimension.limit => {
                return block(ShareReason::GlobalSaturated)
            }
            Policy::Soft if consumed >= fair_share => penalized = true,
            _ => {}
        }
    }
    ShareDecision {
        allowed: true,
        reason: ShareReason::Ok,
        penalized,
    }
}

/// Legacy `QUOTA_SATURATION_THRESHOLD` (`Number(env ?? "0.5")`).
fn saturation_threshold() -> f64 {
    match std::env::var("QUOTA_SATURATION_THRESHOLD") {
        Err(_) => 0.5,
        Ok(value) => {
            let value = value.trim();
            if value.is_empty() {
                0.0
            } else {
                value.parse().unwrap_or(f64::NAN)
            }
        }
    }
}

/// Legacy equal-split fallback: when every allocation of the pool has weight
/// 0, each key holds an equal share.
pub(crate) fn effective_weight(weight: f64, pool_weights: &[f64]) -> f64 {
    let total: f64 = pool_weights.iter().filter(|w| w.is_finite()).sum();
    if total > 0.0 {
        weight
    } else if !pool_weights.is_empty() {
        100.0 / pool_weights.len() as f64
    } else {
        0.0
    }
}

/// Legacy sliding window counter: `prev × (1 − elapsed/window) + curr`.
pub(crate) fn sliding_window(current: f64, previous: f64, now_ms: i64, window_ms: i64) -> f64 {
    let elapsed = now_ms.rem_euclid(window_ms);
    previous * (1.0 - elapsed as f64 / window_ms as f64) + current
}

fn block_message(reason: ShareReason, provider: &str) -> String {
    match reason {
        ShareReason::FairShare => {
            format!("Quota share limit reached for your API key on {provider}")
        }
        ShareReason::CapAbsolute => {
            format!("Absolute quota cap reached for your API key on {provider}")
        }
        ShareReason::GlobalSaturated => {
            format!("Provider {provider} quota window is saturated; no shared capacity available")
        }
        ShareReason::Ok => "Quota share enforcement blocked the request".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Stored records
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Allocation {
    pub api_key_id: String,
    pub weight: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap_unit: Option<QuotaUnit>,
    pub policy: Policy,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolView {
    pub id: String,
    pub connection_id: String,
    pub connection_ids: Vec<String>,
    pub name: String,
    pub group_id: String,
    pub created_at: String,
    pub allocations: Vec<Allocation>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupView {
    pub id: String,
    pub name: String,
    pub created_at: String,
}

/// A validated create (legacy `PoolCreateSchema`, `allocations` defaulting
/// to empty).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PoolCreate {
    connection_id: String,
    connection_ids: Option<Vec<String>>,
    name: String,
    allocations: Vec<Allocation>,
    group_id: Option<String>,
}

/// A validated update (legacy `PoolUpdateSchema`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PoolUpdate {
    name: Option<String>,
    allocations: Option<Vec<Allocation>>,
    /// Legacy `exclusive`: the allocated keys become quota-exclusive keys
    /// of this pool (or stop being so).
    exclusive: Option<bool>,
    group_id: Option<String>,
    connection_ids: Option<Vec<String>>,
}

fn name_field(value: Option<&serde_json::Value>) -> Result<Option<String>, ()> {
    match value {
        None => Ok(None),
        Some(value) => {
            let name = value.as_str().ok_or(())?;
            let length = name.chars().count();
            if length == 0 || length > MAX_NAME_CHARS {
                return Err(());
            }
            Ok(Some(name.to_owned()))
        }
    }
}

fn id_list(value: Option<&serde_json::Value>) -> Result<Option<Vec<String>>, ()> {
    match value {
        None => Ok(None),
        Some(value) => {
            let items = value.as_array().ok_or(())?;
            if items.is_empty() || items.len() > 200 {
                return Err(());
            }
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .filter(|id| !id.is_empty() && id.len() <= 256)
                        .map(str::to_owned)
                        .ok_or(())
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Some)
        }
    }
}

/// Legacy `PoolAllocationSchema`. Duplicate keys are refused (the legacy
/// insert failed on its primary key).
fn allocations_field(value: Option<&serde_json::Value>) -> Result<Option<Vec<Allocation>>, ()> {
    let Some(value) = value else {
        return Ok(None);
    };
    let items = value.as_array().ok_or(())?;
    if items.len() > 1000 {
        return Err(());
    }
    let mut seen = HashSet::new();
    let mut allocations = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object().ok_or(())?;
        let api_key_id = object
            .get("apiKeyId")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 256)
            .ok_or(())?;
        let weight = object
            .get("weight")
            .and_then(serde_json::Value::as_f64)
            .filter(|weight| (0.0..=100.0).contains(weight))
            .ok_or(())?;
        let cap_value = match object.get("capValue") {
            None => None,
            Some(value) => Some(
                value
                    .as_f64()
                    .filter(|cap| cap.is_finite() && *cap > 0.0)
                    .ok_or(())?,
            ),
        };
        let cap_unit = match object.get("capUnit") {
            None => None,
            Some(value) => Some(value.as_str().and_then(QuotaUnit::parse).ok_or(())?),
        };
        let policy = object
            .get("policy")
            .and_then(serde_json::Value::as_str)
            .and_then(Policy::strict_parse)
            .ok_or(())?;
        if !seen.insert(api_key_id.to_owned()) {
            return Err(());
        }
        allocations.push(Allocation {
            api_key_id: api_key_id.to_owned(),
            weight,
            cap_value,
            cap_unit,
            policy,
        });
    }
    Ok(Some(allocations))
}

pub(crate) fn parse_create(body: &[u8]) -> Result<PoolCreate, ()> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| ())?;
    let object = value.as_object().ok_or(())?;
    let connection_id = object
        .get("connectionId")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 256)
        .ok_or(())?
        .to_owned();
    let connection_ids = id_list(object.get("connectionIds"))?;
    if connection_ids
        .as_ref()
        .is_some_and(|ids| !ids.contains(&connection_id))
    {
        return Err(());
    }
    let group_id = match object.get("groupId") {
        None => None,
        Some(value) => Some(value.as_str().ok_or(())?.to_owned()),
    };
    Ok(PoolCreate {
        connection_id,
        connection_ids,
        name: name_field(object.get("name"))?.ok_or(())?,
        allocations: allocations_field(object.get("allocations"))?.unwrap_or_default(),
        group_id,
    })
}

pub(crate) fn parse_update(body: &[u8]) -> Result<PoolUpdate, ()> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| ())?;
    let object = value.as_object().ok_or(())?;
    let exclusive = match object.get("exclusive") {
        None => None,
        Some(value) => Some(value.as_bool().ok_or(())?),
    };
    let group_id = match object.get("groupId") {
        None => None,
        Some(value) => Some(value.as_str().ok_or(())?.to_owned()),
    };
    Ok(PoolUpdate {
        name: name_field(object.get("name"))?,
        allocations: allocations_field(object.get("allocations"))?,
        exclusive,
        group_id,
        connection_ids: id_list(object.get("connectionIds"))?,
    })
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

fn decode_allocation(row: &UsageRow) -> Result<(String, Allocation), &'static str> {
    let text = |name| row.get::<String>(name).map_err(|_| STORAGE);
    let cap_value: Option<f64> = row.get("cap_value").map_err(|_| STORAGE)?;
    let cap_unit: Option<String> = row.get("cap_unit").map_err(|_| STORAGE)?;
    Ok((
        text("pool_id")?,
        Allocation {
            api_key_id: text("api_key_id")?,
            weight: row.get("allocation_weight").map_err(|_| STORAGE)?,
            cap_value,
            cap_unit: cap_unit.as_deref().and_then(QuotaUnit::parse),
            policy: Policy::parse_or_hard(&text("allocation_policy")?),
        },
    ))
}

const POOL_COLUMNS: &str = "id, connection_id, name, group_id";

/// Legacy `batchBuildPools`.
async fn build_pools(pool: &Database, rows: Vec<UsageRow>) -> Result<Vec<PoolView>, &'static str> {
    let mut views = Vec::with_capacity(rows.len());
    for row in rows {
        let text = |name| row.get::<String>(name).map_err(|_| STORAGE);
        let id = text("id")?;
        let connection_id = text("connection_id")?;
        let group_id = text("group_id")?;
        let dialect = Dialect::of(pool)?;
        let active = active_filter(dialect);
        let member_tie = if dialect == Dialect::Sqlite {
            "rowid"
        } else {
            "connection_id"
        };
        let connections = DbQuery::new(format!("SELECT connection_id FROM redrouter_quota_pool_connections WHERE pool_id = $1 AND {active} ORDER BY position, {member_tie}"))
            .bind(&id)
            .fetch_all(&mut Session::read(pool).await?)
            .await?
            .iter()
            .map(|row| row.get::<String>("connection_id"))
            .collect::<Result<Vec<_>, _>>()?;
        let order = if dialect == Dialect::Sqlite {
            "rowid"
        } else {
            "position, api_key_id"
        };
        let policy = if dialect == Dialect::Sqlite {
            "policy AS allocation_policy"
        } else {
            "allocation_policy"
        };
        let weight = if dialect == Dialect::Sqlite {
            "weight AS allocation_weight"
        } else {
            "allocation_weight"
        };
        let allocations = DbQuery::new(format!("SELECT pool_id, api_key_id, {weight}, cap_value, cap_unit, {policy} FROM redrouter_quota_allocations WHERE pool_id = $1 AND {active} ORDER BY {order}"))
            .bind(&id)
            .fetch_all(&mut Session::read(pool).await?)
            .await
            .map_err(|_| STORAGE)?
            .iter()
            .map(|row| decode_allocation(row).map(|(_, allocation)| allocation))
            .collect::<Result<Vec<_>, _>>()?;
        views.push(PoolView {
            connection_ids: if connections.is_empty() {
                vec![connection_id.clone()]
            } else {
                connections
            },
            id,
            connection_id,
            name: text("name")?,
            group_id: if group_id.is_empty() {
                DEFAULT_GROUP.to_owned()
            } else {
                group_id
            },
            created_at: text("created_at")?,
            allocations,
        });
    }
    Ok(views)
}

pub(crate) async fn list_pools(
    pool: &Database,
    limit: Option<i64>,
    offset: i64,
) -> Result<(Vec<PoolView>, i64), &'static str> {
    let dialect = Dialect::of(pool)?;
    let created = created_column(dialect);
    let active = active_filter(dialect);
    let tie = if dialect == Dialect::Sqlite {
        "rowid"
    } else {
        "id"
    };
    let select = format!("SELECT {POOL_COLUMNS}, {created} AS created_at FROM redrouter_quota_pools WHERE {active} ORDER BY {created}, {tie}");
    let rows = match limit {
        Some(limit) => {
            DbQuery::new(format!("{select} LIMIT $1 OFFSET $2"))
                .bind(limit)
                .bind(offset.max(0))
                .fetch_all(&mut Session::read(pool).await?)
                .await
        }
        None => {
            DbQuery::new(select)
                .fetch_all(&mut Session::read(pool).await?)
                .await
        }
    }
    .map_err(|_| STORAGE)?;
    let total = DbQuery::new(format!(
        "SELECT COUNT(*) AS total FROM redrouter_quota_pools WHERE {active}"
    ))
    .fetch_one(&mut Session::read(pool).await?)
    .await?
    .get("total")?;
    Ok((build_pools(pool, rows).await?, total))
}

pub(crate) async fn get_pool(pool: &Database, id: &str) -> Result<Option<PoolView>, &'static str> {
    let dialect = Dialect::of(pool)?;
    let rows = DbQuery::new(format!(
        "SELECT {POOL_COLUMNS}, {} AS created_at FROM redrouter_quota_pools WHERE id = $1 AND {}",
        created_column(dialect),
        active_filter(dialect),
    ))
    .bind(id)
    .fetch_all(&mut Session::read(pool).await?)
    .await
    .map_err(|_| STORAGE)?;
    Ok(build_pools(pool, rows).await?.into_iter().next())
}

async fn write_members(
    db: &mut Session,
    pool_id: &str,
    members: &[String],
) -> Result<(), &'static str> {
    for (position, connection_id) in members.iter().enumerate() {
        let position = i64::try_from(position).map_err(|_| STORAGE)?;
        if db.dialect() == Dialect::Sqlite {
            DbQuery::new("INSERT INTO redrouter_quota_pool_connections (pool_id,connection_id,position) VALUES ($1,$2,$3) ON CONFLICT (pool_id,connection_id) DO NOTHING")
                .bind(pool_id).bind(connection_id).bind(position).execute(db).await?;
        } else {
            DbQuery::new("INSERT INTO redrouter_quota_pool_connections (record_id,pool_id,connection_id,position,active) VALUES ($1,$2,$3,$4,1) ON CONFLICT (record_id) DO UPDATE SET position=$4,active=1")
                .bind(stable_key(&[pool_id,connection_id])).bind(pool_id).bind(connection_id).bind(position).execute(db).await?;
        }
    }
    Ok(())
}

async fn write_allocations(
    db: &mut Session,
    pool_id: &str,
    allocations: &[Allocation],
    stamp: &str,
) -> Result<(), &'static str> {
    for (position, allocation) in allocations.iter().enumerate() {
        let base = |sql| {
            DbQuery::new(sql)
                .bind(pool_id)
                .bind(&allocation.api_key_id)
                .bind(allocation.weight)
                .bind(allocation.cap_value)
                .bind(allocation.cap_unit.map(QuotaUnit::as_str))
                .bind(allocation.policy.as_str())
        };
        let query = if db.dialect() == Dialect::Sqlite {
            base("INSERT INTO redrouter_quota_allocations (pool_id,api_key_id,weight,cap_value,cap_unit,policy) VALUES ($1,$2,$3,$4,$5,$6)")
        } else {
            base("INSERT INTO redrouter_quota_allocations (pool_id,api_key_id,allocation_weight,cap_value,cap_unit,allocation_policy,record_id,position,assigned_stamp,active) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,1) ON CONFLICT (record_id) DO UPDATE SET allocation_weight=$3,cap_value=$4,cap_unit=$5,allocation_policy=$6,position=$8,assigned_stamp=$9,active=1")
                .bind(stable_key(&[pool_id,&allocation.api_key_id]))
                .bind(i64::try_from(position).map_err(|_| STORAGE)?)
                .bind(stamp)
        };
        query.execute(db).await?;
    }
    Ok(())
}

pub(crate) async fn begin(pool: &Database) -> Result<Session, &'static str> {
    Session::begin_unlocked(pool).await.map_err(|_| STORAGE)
}

pub(crate) async fn fence_pool(db: &mut Session, id: &str) -> Result<bool, &'static str> {
    let filter = active_filter(db.dialect());
    let matched = DbQuery::new(format!(
        "UPDATE redrouter_quota_pools SET name=name WHERE id=$1 AND {filter}"
    ))
    .bind(id)
    .execute(db)
    .await?;
    Ok(matched == 1)
}

async fn clear_rows(
    db: &mut Session,
    table: &'static str,
    pool_id: &str,
) -> Result<(), &'static str> {
    let sql = if db.dialect() == Dialect::Sqlite {
        format!("DELETE FROM {table} WHERE pool_id=$1")
    } else {
        format!("UPDATE {table} SET active=0 WHERE pool_id=$1 AND active=1")
    };
    DbQuery::new(sql).bind(pool_id).execute(db).await?;
    Ok(())
}

/// A pool write the caller may answer as a client error.
#[derive(Debug, PartialEq)]
pub(crate) enum PoolError {
    NotFound,
    /// Legacy `assertSingleProvider`.
    MixedProviders(String),
    Storage(&'static str),
}

impl From<&'static str> for PoolError {
    fn from(error: &'static str) -> Self {
        Self::Storage(error)
    }
}

/// Legacy `assertSingleProvider`: the member connections' distinct providers
/// (unknown connections contribute nothing).
fn assert_single_provider(
    members: &[String],
    providers: &HashMap<String, String>,
) -> Result<(), PoolError> {
    if members.len() <= 1 {
        return Ok(());
    }
    let mut distinct: Vec<&str> = Vec::new();
    for member in members {
        if let Some(provider) = providers.get(member).filter(|p| !p.is_empty()) {
            if !distinct.contains(&provider.as_str()) {
                distinct.push(provider);
            }
        }
    }
    if distinct.len() > 1 {
        return Err(PoolError::MixedProviders(format!(
            "A quota pool must use a single provider (got: {})",
            distinct.join(", ")
        )));
    }
    Ok(())
}

/// Legacy `createPool`: the first member is the primary connection.
pub(crate) async fn create_pool(
    pool: &Database,
    input: &PoolCreate,
    providers: &HashMap<String, String>,
    id: &str,
    created_at: &str,
) -> Result<PoolView, PoolError> {
    let members = match &input.connection_ids {
        Some(ids) if !ids.is_empty() => ids.clone(),
        _ => vec![input.connection_id.clone()],
    };
    if input
        .connection_ids
        .as_ref()
        .is_some_and(|ids| ids.len() > 1)
    {
        assert_single_provider(&members, providers)?;
    }
    let group_id = input
        .group_id
        .clone()
        .filter(|group| !group.is_empty())
        .unwrap_or_else(|| DEFAULT_GROUP.to_owned());
    let mut transaction = begin(pool).await?;
    let sql = if transaction.dialect() == Dialect::Sqlite {
        "INSERT INTO redrouter_quota_pools (id,connection_id,name,group_id,created_at) VALUES ($1,$2,$3,$4,$5)"
    } else {
        "INSERT INTO redrouter_quota_pools (id,connection_id,name,group_id,created_stamp,active) VALUES ($1,$2,$3,$4,$5,1)"
    };
    DbQuery::new(sql)
        .bind(id)
        .bind(&members[0])
        .bind(&input.name)
        .bind(&group_id)
        .bind(created_at)
        .execute(&mut transaction)
        .await
        .map_err(|_| STORAGE)?;
    write_members(&mut transaction, id, &members).await?;
    write_allocations(&mut transaction, id, &input.allocations, created_at).await?;
    transaction.finish(true).await.map_err(|_| STORAGE)?;
    get_pool(pool, id).await?.ok_or(PoolError::Storage(STORAGE))
}

/// Legacy `updatePool`: present fields replace the stored ones; new members
/// replace the membership and move the primary to the first of them.
pub(crate) async fn update_pool(
    pool: &Database,
    id: &str,
    input: &PoolUpdate,
    providers: &HashMap<String, String>,
) -> Result<PoolView, PoolError> {
    if let Some(members) = input.connection_ids.as_ref().filter(|ids| ids.len() > 1) {
        assert_single_provider(members, providers)?;
    }
    let mut transaction = begin(pool).await?;
    if !fence_pool(&mut transaction, id).await? {
        return Err(PoolError::NotFound);
    }
    let previous = if input.exclusive.is_some() {
        let active = active_filter(transaction.dialect());
        DbQuery::new(format!(
            "SELECT api_key_id FROM redrouter_quota_allocations WHERE pool_id=$1 AND {active}"
        ))
        .bind(id)
        .fetch_all(&mut transaction)
        .await?
        .iter()
        .map(|row| row.get::<String>("api_key_id"))
        .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    if let Some(name) = &input.name {
        DbQuery::new("UPDATE redrouter_quota_pools SET name = $1 WHERE id = $2")
            .bind(name)
            .bind(id)
            .execute(&mut transaction)
            .await
            .map_err(|_| STORAGE)?;
    }
    if let Some(group_id) = &input.group_id {
        DbQuery::new("UPDATE redrouter_quota_pools SET group_id = $1 WHERE id = $2")
            .bind(group_id)
            .bind(id)
            .execute(&mut transaction)
            .await
            .map_err(|_| STORAGE)?;
    }
    if let Some(members) = input.connection_ids.as_ref().filter(|ids| !ids.is_empty()) {
        clear_rows(&mut transaction, "redrouter_quota_pool_connections", id).await?;
        // Legacy `updatePool`: new members drop the pool's schedules.
        quota_schedules::delete_for_pool(&mut transaction, id).await?;
        write_members(&mut transaction, id, members).await?;
        DbQuery::new("UPDATE redrouter_quota_pools SET connection_id = $1 WHERE id = $2")
            .bind(&members[0])
            .bind(id)
            .execute(&mut transaction)
            .await
            .map_err(|_| STORAGE)?;
    }
    if let Some(allocations) = &input.allocations {
        clear_rows(&mut transaction, "redrouter_quota_allocations", id).await?;
        write_allocations(&mut transaction, id, allocations, &now_iso()?).await?;
    }
    if let Some(exclusive) = input.exclusive {
        let next: Vec<String> = input
            .allocations
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|allocation| allocation.api_key_id.clone())
            .collect();
        quota_share::reconcile_exclusivity(&mut transaction, id, &previous, &next, exclusive)
            .await?;
    }
    transaction.finish(true).await.map_err(|_| STORAGE)?;
    get_pool(pool, id).await?.ok_or(PoolError::NotFound)
}

/// Legacy `allocationFingerprint`: allocations compared regardless of order.
fn allocation_fingerprint(allocations: &[Allocation]) -> Vec<Allocation> {
    let mut sorted = allocations.to_vec();
    sorted.sort_by(|left, right| left.api_key_id.cmp(&right.api_key_id));
    sorted
}

/// Legacy `ensurePool`: the pool with this name in this group, created or
/// brought to the given members and allocations. Answers the pool and
/// whether it was created or updated.
pub(crate) async fn ensure_pool(
    pool: &Database,
    input: &PoolCreate,
    providers: &HashMap<String, String>,
    id: &str,
    created_at: &str,
) -> Result<(PoolView, bool, bool), PoolError> {
    let members = match &input.connection_ids {
        Some(ids) if !ids.is_empty() => ids.clone(),
        _ => vec![input.connection_id.clone()],
    };
    let group_id = input
        .group_id
        .clone()
        .filter(|group| !group.is_empty())
        .unwrap_or_else(|| DEFAULT_GROUP.to_owned());
    let (pools, _) = list_pools(pool, None, 0).await?;
    let Some(existing) = pools
        .into_iter()
        .find(|existing| existing.name == input.name && existing.group_id == group_id)
    else {
        return Ok((
            create_pool(pool, input, providers, id, created_at).await?,
            true,
            false,
        ));
    };
    let allocations_changed =
        allocation_fingerprint(&existing.allocations) != allocation_fingerprint(&input.allocations);
    let members_changed = existing.connection_ids.len() != members.len()
        || existing
            .connection_ids
            .iter()
            .any(|member| !members.contains(member));
    if !allocations_changed && !members_changed {
        return Ok((existing, false, false));
    }
    let update = PoolUpdate {
        connection_ids: Some(members),
        allocations: Some(input.allocations.clone()),
        group_id: input.group_id.clone(),
        ..PoolUpdate::default()
    };
    let updated = update_pool(pool, &existing.id, &update, providers).await?;
    Ok((updated, false, true))
}

/// Legacy `deletePool`: the pool, its members and its allocations.
pub(crate) async fn delete_pool(pool: &Database, id: &str) -> Result<bool, &'static str> {
    let mut transaction = begin(pool).await?;
    if !fence_pool(&mut transaction, id).await? {
        transaction.finish(true).await?;
        return Ok(false);
    }
    for table in [
        "redrouter_quota_pool_connections",
        "redrouter_quota_allocations",
    ] {
        clear_rows(&mut transaction, table, id).await?;
    }
    quota_schedules::delete_for_pool(&mut transaction, id).await?;
    quota_share::prune_pool(&mut transaction, id).await?;
    let sql = if transaction.dialect() == Dialect::Sqlite {
        DbQuery::new("DELETE FROM redrouter_quota_model_caps WHERE pool_id=$1")
            .bind(id)
            .execute(&mut transaction)
            .await?;
        "DELETE FROM redrouter_quota_pools WHERE id=$1"
    } else {
        // The archived pool id is never reused. Histories remain queryable.
        "UPDATE redrouter_quota_pools SET active=0 WHERE id=$1 AND active=1"
    };
    let deleted = DbQuery::new(sql).bind(id).execute(&mut transaction).await?;
    transaction.finish(true).await?;
    Ok(deleted == 1)
}

/// Legacy `listAllocationsForApiKey`.
pub(crate) async fn allocations_for_key(
    pool: &Database,
    api_key_id: &str,
) -> Result<Vec<(String, Allocation)>, &'static str> {
    let dialect = Dialect::of(pool)?;
    let filter = active_filter(dialect);
    let order = if dialect == Dialect::Sqlite {
        "rowid"
    } else {
        "assigned_stamp, pool_id"
    };
    let policy = if dialect == Dialect::Sqlite {
        "policy AS allocation_policy"
    } else {
        "allocation_policy"
    };
    let weight = if dialect == Dialect::Sqlite {
        "weight AS allocation_weight"
    } else {
        "allocation_weight"
    };
    DbQuery::new(format!("SELECT pool_id, api_key_id, {weight}, cap_value, cap_unit, {policy} FROM redrouter_quota_allocations WHERE api_key_id = $1 AND {filter} ORDER BY {order}"))
        .bind(api_key_id)
        .fetch_all(&mut Session::read(pool).await?)
        .await
        .map_err(|_| STORAGE)?
        .iter()
        .map(decode_allocation)
        .collect()
}

// Groups (legacy `db/quotaGroups.ts`).

fn decode_group(row: &UsageRow) -> Result<GroupView, &'static str> {
    let text = |name| row.get::<String>(name).map_err(|_| STORAGE);
    Ok(GroupView {
        id: text("id")?,
        name: text("name")?,
        created_at: text("created_at")?,
    })
}

pub(crate) async fn list_groups(pool: &Database) -> Result<Vec<GroupView>, &'static str> {
    let dialect = Dialect::of(pool)?;
    let created = created_column(dialect);
    let tie = if dialect == Dialect::Sqlite {
        "rowid"
    } else {
        "id"
    };
    DbQuery::new(format!("SELECT id, name, {created} AS created_at FROM redrouter_quota_groups ORDER BY {created}, {tie}"))
    .fetch_all(&mut Session::read(pool).await?)
    .await
    .map_err(|_| STORAGE)?
    .iter()
    .map(decode_group)
    .collect()
}

pub(crate) async fn get_group(
    pool: &Database,
    id: &str,
) -> Result<Option<GroupView>, &'static str> {
    DbQuery::new(format!(
        "SELECT id, name, {} AS created_at FROM redrouter_quota_groups WHERE id = $1",
        created_column(Dialect::of(pool)?)
    ))
    .bind(id)
    .fetch_optional(&mut Session::read(pool).await?)
    .await
    .map_err(|_| STORAGE)?
    .as_ref()
    .map(decode_group)
    .transpose()
}

pub(crate) async fn create_group(
    pool: &Database,
    id: &str,
    name: &str,
    created_at: &str,
) -> Result<GroupView, &'static str> {
    DbQuery::new(format!(
        "INSERT INTO redrouter_quota_groups (id, name, {}) VALUES ($1, $2, $3)",
        created_column(Dialect::of(pool)?)
    ))
    .bind(id)
    .bind(name)
    .bind(created_at)
    .execute(&mut Session::read(pool).await?)
    .await
    .map_err(|_| STORAGE)?;
    Ok(GroupView {
        id: id.to_owned(),
        name: name.to_owned(),
        created_at: created_at.to_owned(),
    })
}

pub(crate) async fn rename_group(
    pool: &Database,
    id: &str,
    name: &str,
) -> Result<bool, &'static str> {
    Ok(
        DbQuery::new("UPDATE redrouter_quota_groups SET name = $1 WHERE id = $2")
            .bind(name)
            .bind(id)
            .execute(&mut Session::read(pool).await?)
            .await
            .map_err(|_| STORAGE)?
            > 0,
    )
}

#[derive(Debug, PartialEq)]
pub(crate) enum GroupDelete {
    Deleted,
    NotFound,
    /// Legacy 409: the seed group, or a group that still has pools.
    Conflict(String),
}

/// Legacy `deleteGroup`.
pub(crate) async fn delete_group(pool: &Database, id: &str) -> Result<GroupDelete, &'static str> {
    if id == DEFAULT_GROUP {
        return Ok(GroupDelete::Conflict("Cannot delete the protected seed group 'group-demo'. Reassign its pools to another group first.".to_owned()));
    }
    let pools: i64 = DbQuery::new(format!(
        "SELECT COUNT(*) AS total FROM redrouter_quota_pools WHERE group_id = $1 AND {}",
        active_filter(Dialect::of(pool)?),
    ))
    .bind(id)
    .fetch_one(&mut Session::read(pool).await?)
    .await?
    .get("total")?;
    if pools > 0 {
        return Ok(GroupDelete::Conflict(format!(
            "Group '{id}' has pools; reassign or delete them first."
        )));
    }
    let deleted = DbQuery::new("DELETE FROM redrouter_quota_groups WHERE id = $1")
        .bind(id)
        .execute(&mut Session::read(pool).await?)
        .await
        .map_err(|_| STORAGE)?;
    Ok(if deleted > 0 {
        GroupDelete::Deleted
    } else {
        GroupDelete::NotFound
    })
}

// Plans (legacy `db/providerPlans.ts`).

fn decode_plan(row: &UsageRow) -> Result<PlanView, &'static str> {
    let text = |name| row.get::<String>(name).map_err(|_| STORAGE);
    Ok(PlanView {
        connection_id: Some(text("connection_id")?),
        provider: text("provider")?,
        dimensions: decode_dimensions(&text("dimensions_json")?),
        source: if text("source")? == "auto" {
            "auto"
        } else {
            "manual"
        },
    })
}

pub(crate) async fn get_plan(
    pool: &Database,
    connection_id: &str,
) -> Result<Option<PlanView>, &'static str> {
    DbQuery::new("SELECT connection_id, provider, dimensions_json, source FROM redrouter_quota_plans WHERE connection_id = $1")
        .bind(connection_id)
        .fetch_optional(&mut Session::read(pool).await?)
        .await
        .map_err(|_| STORAGE)?
        .as_ref()
        .map(decode_plan)
        .transpose()
}

pub(crate) async fn list_plans(pool: &Database) -> Result<Vec<PlanView>, &'static str> {
    DbQuery::new("SELECT connection_id, provider, dimensions_json, source FROM redrouter_quota_plans ORDER BY provider, connection_id")
        .fetch_all(&mut Session::read(pool).await?)
        .await
        .map_err(|_| STORAGE)?
        .iter()
        .map(decode_plan)
        .collect()
}

pub(crate) async fn upsert_plan(
    pool: &Database,
    connection_id: &str,
    provider: &str,
    dimensions: &[Dimension],
    updated_at: &str,
) -> Result<(), &'static str> {
    let json = serde_json::to_string(dimensions).map_err(|_| STORAGE)?;
    let updated = if Dialect::of(pool)? == Dialect::Sqlite {
        "updated_at"
    } else {
        "updated_stamp"
    };
    DbQuery::new(format!("INSERT INTO redrouter_quota_plans (connection_id,provider,dimensions_json,source,{updated}) VALUES ($1,$2,$3,'manual',$4) ON CONFLICT (connection_id) DO UPDATE SET provider=$2,dimensions_json=$3,source='manual',{updated}=$4"))
        .bind(connection_id)
        .bind(provider)
        .bind(json)
        .bind(updated_at)
        .execute(&mut Session::read(pool).await?)
        .await
        .map_err(|_| STORAGE)?;
    Ok(())
}

pub(crate) async fn delete_plan(pool: &Database, connection_id: &str) -> Result<(), &'static str> {
    DbQuery::new("DELETE FROM redrouter_quota_plans WHERE connection_id = $1")
        .bind(connection_id)
        .execute(&mut Session::read(pool).await?)
        .await
        .map_err(|_| STORAGE)?;
    Ok(())
}

/// Legacy `GET /api/quota/plans`: the catalog, each provider replaced by a
/// stored override of that provider (the last one wins, as in the legacy
/// map), then the stored plans of other providers.
pub(crate) fn merge_plans(stored: Vec<PlanView>) -> Vec<PlanView> {
    let mut by_provider: Vec<(String, PlanView)> = Vec::new();
    for plan in stored {
        match by_provider
            .iter_mut()
            .find(|(provider, _)| *provider == plan.provider)
        {
            Some(entry) => entry.1 = plan,
            None => by_provider.push((plan.provider.clone(), plan)),
        }
    }
    let mut merged = Vec::new();
    for provider in KNOWN_PROVIDERS {
        match by_provider.iter().position(|(name, _)| name == provider) {
            Some(index) => merged.push(by_provider.remove(index).1),
            None => merged.push(catalog_plan(provider)),
        }
    }
    merged.extend(by_provider.into_iter().map(|(_, plan)| plan));
    merged
}

// Consumption (legacy `db/quotaConsumption.ts` and `SqliteQuotaStore`).

/// The current and previous bucket of one counter, for one key or (without
/// a key) summed over the pool.
async fn bucket_pair(
    pool: &Database,
    api_key_id: Option<&str>,
    dimension: &str,
    bucket: i64,
) -> Result<(f64, f64), &'static str> {
    let filter = if api_key_id.is_some() {
        " AND api_key_id = $4"
    } else {
        ""
    };
    let mut query = DbQuery::new(format!(
        "SELECT bucket_index,SUM(consumed) AS total FROM redrouter_quota_consumption WHERE dimension_key=$1 AND (bucket_index=$2 OR bucket_index=$3){filter} GROUP BY bucket_index"
    ))
    .bind(dimension)
    .bind(bucket)
    .bind(bucket.saturating_sub(1));
    if let Some(key) = api_key_id {
        query = query.bind(key);
    }
    let rows = query.fetch_all(&mut Session::read(pool).await?).await?;
    let mut pair = (0.0, 0.0);
    for row in rows {
        // RedDB's typed aggregate path can return the expression name.
        let total: f64 = row.get("total").or_else(|_| row.get("SUM(consumed)"))?;
        if row.get::<i64>("bucket_index")? == bucket {
            pair.0 = total;
        } else {
            pair.1 = total;
        }
    }
    Ok(pair)
}

/// Legacy `peek`: this key's sliding-window consumption.
pub(crate) async fn peek(
    pool: &Database,
    api_key_id: &str,
    dimension: &str,
    window: QuotaWindow,
    now_ms: i64,
) -> Result<f64, &'static str> {
    let window_ms = window.millis();
    let (current, previous) = bucket_pair(
        pool,
        Some(api_key_id),
        dimension,
        now_ms.div_euclid(window_ms),
    )
    .await?;
    Ok(sliding_window(current, previous, now_ms, window_ms))
}

/// Legacy `poolConsumedTotal`: every key's consumption, one sliding window
/// over the summed buckets.
pub(crate) async fn pool_total(
    pool: &Database,
    dimension: &str,
    window: QuotaWindow,
    now_ms: i64,
) -> Result<f64, &'static str> {
    let window_ms = window.millis();
    let (current, previous) =
        bucket_pair(pool, None, dimension, now_ms.div_euclid(window_ms)).await?;
    Ok(sliding_window(current, previous, now_ms, window_ms))
}

/// Legacy `consume`: add to the current bucket. Buckets older than the
/// previous one no longer count and are pruned.
async fn consume(
    pool: &Database,
    pool_id: &str,
    api_key_id: &str,
    dimension: &str,
    window: QuotaWindow,
    cost: f64,
    now_ms: i64,
) -> Result<(), &'static str> {
    let bucket = now_ms.div_euclid(window.millis());
    let mut db = Session::read(pool).await?;
    if db.dialect() == Dialect::Sqlite {
        DbQuery::new("INSERT INTO redrouter_quota_consumption (api_key_id, dimension_key, bucket_index, consumed, updated_at_unix_ms) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (api_key_id, dimension_key, bucket_index) DO UPDATE SET consumed = redrouter_quota_consumption.consumed + $4, updated_at_unix_ms = $5")
            .bind(api_key_id).bind(dimension).bind(bucket).bind(cost).bind(now_ms).execute(&mut db).await?;
    } else {
        let key = stable_key(&[api_key_id, dimension, &bucket.to_string()]);
        let inserted = DbQuery::new("INSERT INTO redrouter_quota_consumption (record_id,pool_id,api_key_id,dimension_key,bucket_index,consumed,updated_at_unix_ms) VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (record_id) DO NOTHING")
            .bind(&key).bind(pool_id).bind(api_key_id).bind(dimension).bind(bucket).bind(cost).bind(now_ms).execute(&mut db).await?;
        if inserted == 0 {
            // The database increments the current value. Concurrent replicas
            // never read, add and overwrite the same counter in Rust.
            let updated = DbQuery::new("UPDATE redrouter_quota_consumption SET consumed=consumed+$2,updated_at_unix_ms=$3 WHERE record_id=$1")
                .bind(key).bind(cost).bind(now_ms).execute(&mut db).await?;
            if updated != 1 {
                return Err(STORAGE);
            }
        }
    }
    DbQuery::new("DELETE FROM redrouter_quota_consumption WHERE api_key_id = $1 AND dimension_key = $2 AND bucket_index < $3")
        .bind(api_key_id).bind(dimension).bind(bucket.saturating_sub(1)).execute(&mut db).await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsumptionEvent {
    pub api_key_id: String,
    pub dimension_key: String,
    pub unit: String,
    pub window: String,
    pub bucket_index: i64,
    pub consumed: f64,
    pub updated_at: i64,
}

/// Legacy `listConsumptionForPool`: the newest counters under the pool's
/// dimension keys.
pub(crate) async fn pool_log(
    pool: &Database,
    pool_id: &str,
    limit: i64,
) -> Result<Vec<ConsumptionEvent>, &'static str> {
    let mut db = Session::read(pool).await?;
    let (predicate, bound) = if db.dialect() == Dialect::Sqlite {
        let mut prefix = String::with_capacity(pool_id.len() + 2);
        for character in pool_id.chars() {
            if matches!(character, '%' | '_' | '\\') {
                prefix.push('\\');
            }
            prefix.push(character);
        }
        prefix.push_str(":%");
        ("dimension_key LIKE $1 ESCAPE '\\'", prefix)
    } else {
        ("pool_id = $1", pool_id.to_owned())
    };
    let rows = DbQuery::new(format!("SELECT api_key_id,dimension_key,bucket_index,consumed,updated_at_unix_ms FROM redrouter_quota_consumption WHERE {predicate} ORDER BY updated_at_unix_ms DESC LIMIT $2"))
        .bind(bound)
        .bind(limit.clamp(1, 500))
        .fetch_all(&mut db)
        .await?;
    rows.iter()
        .map(|row| {
            let dimension_key: String = row.get("dimension_key").map_err(|_| STORAGE)?;
            let parts: Vec<&str> = dimension_key.split(':').collect();
            Ok(ConsumptionEvent {
                api_key_id: row.get("api_key_id").map_err(|_| STORAGE)?,
                unit: parts.get(1).copied().unwrap_or_default().to_owned(),
                window: parts
                    .get(2..)
                    .map(|rest| rest.join(":"))
                    .unwrap_or_default(),
                dimension_key,
                bucket_index: row.get("bucket_index").map_err(|_| STORAGE)?,
                consumed: row.get("consumed").map_err(|_| STORAGE)?,
                updated_at: row.get("updated_at_unix_ms").map_err(|_| STORAGE)?,
            })
        })
        .collect()
}

// Usage snapshot (legacy `poolUsageWithDimensions`).

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyUsage {
    pub api_key_id: String,
    pub consumed: f64,
    pub fair_share: f64,
    pub deficit: f64,
    pub borrowing: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DimensionUsage {
    pub unit: QuotaUnit,
    pub window: QuotaWindow,
    pub limit: f64,
    pub consumed_total: f64,
    pub per_key: Vec<KeyUsage>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BurnRate {
    pub tokens_per_second: f64,
    pub time_to_exhaustion_ms: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolUsage {
    pub pool_id: String,
    pub generated_at: String,
    pub dimensions: Vec<DimensionUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burn_rate: Option<BurnRate>,
}

/// Legacy `computeBurnRateFromWindow`.
fn burn_rate(consumed_total: f64, window_ms: i64, remaining: f64, now_ms: i64) -> BurnRate {
    if consumed_total <= 0.0 || window_ms <= 0 {
        return BurnRate {
            tokens_per_second: 0.0,
            time_to_exhaustion_ms: None,
        };
    }
    let elapsed_ms = now_ms.rem_euclid(window_ms).max(1);
    let rate = consumed_total / (elapsed_ms as f64 / 1000.0);
    BurnRate {
        tokens_per_second: rate,
        time_to_exhaustion_ms: (rate > 0.0 && remaining >= 0.0)
            .then_some(remaining / rate * 1000.0),
    }
}

pub(crate) async fn pool_usage(
    pool: &Database,
    view: &PoolView,
    dimensions: &[Dimension],
    now_ms: i64,
) -> Result<PoolUsage, &'static str> {
    let weights: Vec<f64> = view.allocations.iter().map(|a| a.weight).collect();
    let total_weight: f64 = weights.iter().sum();
    let mut snapshots = Vec::with_capacity(dimensions.len());
    for dimension in dimensions {
        let key = dimension_key(&view.id, dimension.unit, dimension.window);
        let mut consumed_total = 0.0;
        let mut per_key = Vec::with_capacity(view.allocations.len());
        for allocation in &view.allocations {
            let consumed =
                peek(pool, &allocation.api_key_id, &key, dimension.window, now_ms).await?;
            consumed_total += consumed;
            let weight = if total_weight > 0.0 {
                allocation.weight
            } else {
                100.0 / weights.len() as f64
            };
            let fair_share = (weight / 100.0) * dimension.limit;
            per_key.push(KeyUsage {
                api_key_id: allocation.api_key_id.clone(),
                consumed,
                fair_share,
                deficit: consumed - fair_share,
                borrowing: consumed > fair_share,
            });
        }
        snapshots.push(DimensionUsage {
            unit: dimension.unit,
            window: dimension.window,
            limit: dimension.limit,
            consumed_total,
            per_key,
        });
    }
    let burn = snapshots
        .iter()
        .find(|dimension| dimension.unit == QuotaUnit::Tokens)
        .filter(|dimension| dimension.consumed_total > 0.0)
        .map(|dimension| {
            burn_rate(
                dimension.consumed_total,
                dimension.window.millis(),
                dimension.limit - dimension.consumed_total,
                now_ms,
            )
        });
    Ok(PoolUsage {
        pool_id: view.id.clone(),
        generated_at: webhooks::iso_timestamp(now_ms),
        dimensions: snapshots,
        burn_rate: burn,
    })
}

// ---------------------------------------------------------------------------
// Request path (legacy `quota/enforce.ts`)
// ---------------------------------------------------------------------------

/// A refused attempt: the legacy 429 message and its reason tag.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PoolBlock {
    pub(crate) message: String,
    /// The legacy reason tag (`fair-share`, `model-cap`, `blackout`, ...).
    pub(crate) reason: &'static str,
    pub(crate) retry_after_seconds: Option<u64>,
    /// The capped model of a `model-cap` refusal.
    pub(crate) model: Option<String>,
    /// The schedule that refused it.
    pub(crate) schedule_id: Option<String>,
}

/// Legacy `EnforceDecision`: no pool applies, the fair share admitted the
/// attempt (possibly over a soft share), or it is refused.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PoolDecision {
    Unrestricted,
    Allow { deprioritize: bool },
    Block(PoolBlock),
}

impl PoolDecision {
    fn view(&self) -> serde_json::Value {
        match self {
            Self::Unrestricted => serde_json::json!({"kind": "allow"}),
            Self::Allow { deprioritize } => {
                serde_json::json!({"kind": "allow", "deprioritize": deprioritize})
            }
            Self::Block(block) => {
                let mut view = serde_json::json!({
                    "kind": "block",
                    "reason": block.message,
                    "httpStatus": 429,
                });
                if let Some(seconds) = block.retry_after_seconds {
                    view["retryAfterSeconds"] = seconds.into();
                }
                view
            }
        }
    }
}

/// One attempt against a pool member (legacy `EnforceInput`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Attempt<'a> {
    pub(crate) api_key_id: &'a str,
    pub(crate) connection_id: &'a str,
    pub(crate) provider: &'a str,
    /// The resolved model id; per-model caps apply only with one.
    pub(crate) model: Option<&'a str>,
}

/// The account's own quota windows as the daemon last observed them (the
/// provider quota of the connection): used fractions, 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct AccountSaturation {
    pub(crate) session: Option<f64>,
    pub(crate) weekly: Option<f64>,
}

impl AccountSaturation {
    /// From the remaining parts per million of the provider quota (-1 is
    /// unknown).
    pub(crate) fn from_remaining_ppm(session: i64, weekly: i64) -> Self {
        let used =
            |ppm: i64| (ppm >= 0).then_some((1.0 - ppm as f64 / 1_000_000.0).clamp(0.0, 1.0));
        Self {
            session: used(session),
            weekly: used(weekly),
        }
    }

    fn worst(self) -> Option<f64> {
        match (self.session, self.weekly) {
            (Some(session), Some(weekly)) => Some(session.max(weekly)),
            (session, weekly) => session.or(weekly),
        }
    }
}

/// Legacy `getSaturation` for one plan window: Codex reads its session or
/// weekly window (the overall figure for a window it does not report),
/// Claude its five-hour or seven-day window, Bailian its five-hour or weekly
/// one, and any other provider its most consumed window. Unknown is 0, the
/// legacy fail-open (generous mode).
pub(crate) fn saturation_for(
    provider: &str,
    window: QuotaWindow,
    account: AccountSaturation,
) -> f64 {
    let value = match provider {
        "codex" => match window {
            QuotaWindow::Weekly => account.weekly,
            _ => account.session,
        }
        .or_else(|| account.worst()),
        "claude" | "anthropic" => match window {
            QuotaWindow::FiveHours => account.session,
            QuotaWindow::Weekly | QuotaWindow::Monthly => account.weekly,
            _ => None,
        },
        "bailian" => match window {
            QuotaWindow::FiveHours => account.session,
            QuotaWindow::Weekly => account.weekly,
            QuotaWindow::Monthly => None,
            _ => account.worst(),
        },
        _ => account.worst(),
    };
    value.filter(|used| used.is_finite()).unwrap_or(0.0)
}

/// Legacy per-(key, model) cap (`quota_allocation_model_caps`), counted
/// over an hourly window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ModelCap {
    pub(crate) value: f64,
    pub(crate) unit: QuotaUnit,
}

pub(crate) async fn get_model_cap(
    pool: &Database,
    pool_id: &str,
    api_key_id: &str,
    model: &str,
) -> Result<Option<ModelCap>, &'static str> {
    let Some(row) = DbQuery::new("SELECT cap_value, cap_unit FROM redrouter_quota_model_caps WHERE pool_id = $1 AND api_key_id = $2 AND model = $3")
        .bind(pool_id)
        .bind(api_key_id)
        .bind(model)
        .fetch_optional(&mut Session::read(pool).await?)
        .await
        .map_err(|_| STORAGE)?
    else {
        return Ok(None);
    };
    let unit: String = row.get("cap_unit").map_err(|_| STORAGE)?;
    Ok(QuotaUnit::parse(&unit).map(|unit| ModelCap {
        value: row.get("cap_value").unwrap_or(0.0),
        unit,
    }))
}

/// The counter of one key's use of one model in a pool (legacy
/// `<poolId>:model:<model>`, hourly).
fn model_bucket(pool_id: &str, model: &str, unit: QuotaUnit) -> String {
    dimension_key(
        &format!("{pool_id}:model:{model}"),
        unit,
        QuotaWindow::Hourly,
    )
}

/// What one settled attempt consumed (legacy `buildConsumptionCost`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PoolCost {
    pub(crate) tokens: f64,
    pub(crate) usd: f64,
    pub(crate) requests: f64,
}

impl PoolCost {
    fn for_unit(self, unit: QuotaUnit) -> f64 {
        match unit {
            QuotaUnit::Tokens => self.tokens,
            QuotaUnit::Usd => self.usd,
            QuotaUnit::Requests => self.requests,
            QuotaUnit::Percent => 0.0,
        }
    }
}

/// The key's pool that has this connection as a member, with the key's
/// allocation (legacy: the first allocation whose pool matches).
async fn matching_pool(
    pool: &Database,
    api_key_id: &str,
    connection_id: &str,
) -> Result<Option<(PoolView, Allocation)>, &'static str> {
    for (pool_id, allocation) in allocations_for_key(pool, api_key_id).await? {
        if let Some(view) = get_pool(pool, &pool_id).await? {
            if view.connection_ids.iter().any(|id| id == connection_id) {
                return Ok(Some((view, allocation)));
            }
        }
    }
    Ok(None)
}

/// Legacy `enforceQuotaShare` for one attempt.
pub(crate) async fn check(
    pool: &Database,
    attempt: Attempt<'_>,
    account: AccountSaturation,
    now_ms: i64,
) -> Result<PoolDecision, &'static str> {
    let Attempt {
        api_key_id,
        connection_id,
        provider,
        model,
    } = attempt;
    let Some((view, allocation)) = matching_pool(pool, api_key_id, connection_id).await? else {
        return Ok(PoolDecision::Unrestricted);
    };
    // The plan of the pool's primary connection, whichever member serves.
    let plan = resolve_plan(get_plan(pool, &view.connection_id).await?, provider);
    // A closed window is the cheapest refusal (legacy `checkSchedules`): a
    // pool without schedules is not affected.
    let schedules = quota_schedules::list_enabled(pool, &view.id)
        .await
        .unwrap_or_default();
    match quota_schedules::resolve(&schedules, now_ms) {
        quota_schedules::Verdict::Unscheduled => {}
        quota_schedules::Verdict::Closed {
            reason,
            schedule,
            retry_after_seconds,
        } => {
            return Ok(PoolDecision::Block(PoolBlock {
                message: if reason == "blackout" {
                    format!("Provider {provider} is in a scheduled blackout window [schedule]")
                } else {
                    format!("Provider {provider} is outside its permitted quota window [schedule]")
                },
                reason,
                retry_after_seconds,
                model: None,
                schedule_id: schedule.map(|schedule| schedule.id.clone()),
            }));
        }
        quota_schedules::Verdict::Active(schedule) => {
            // What must stay unspent, on the whole account's saturation, one
            // value per plan window the reserves name.
            if !schedule.reserves.is_empty() {
                let wanted = quota_schedules::reserved_windows(schedule);
                let every = wanted
                    .iter()
                    .any(|window| matches!(window, quota_schedules::ReserveWindow::Any(_)));
                let mut saturation: Vec<(QuotaWindow, f64)> = Vec::new();
                for dimension in &plan.dimensions {
                    if dimension.limit.is_nan() || dimension.limit <= f64::EPSILON {
                        continue;
                    }
                    if !every
                        && !wanted
                            .contains(&quota_schedules::ReserveWindow::Window(dimension.window))
                    {
                        continue;
                    }
                    let used = saturation_for(provider, dimension.window, account);
                    match saturation
                        .iter_mut()
                        .find(|(window, _)| *window == dimension.window)
                    {
                        Some(entry) => entry.1 = entry.1.max(used),
                        None => saturation.push((dimension.window, used)),
                    }
                }
                if let Some(rule) = quota_schedules::failing_reserve(schedule, &saturation) {
                    return Ok(PoolDecision::Block(PoolBlock {
                        message: quota_schedules::reserve_message(provider, &rule),
                        reason: "schedule-reserve",
                        retry_after_seconds: None,
                        model: None,
                        schedule_id: Some(schedule.id.clone()),
                    }));
                }
            }
            // What the gateway itself may use, on its own consumption only.
            if let Some((value, unit)) = schedule.budget() {
                let key = dimension_key(
                    &quota_schedules::bucket(&view.id, &schedule.id),
                    unit,
                    schedule.budget_window,
                );
                let consumed = pool_total(pool, &key, schedule.budget_window, now_ms)
                    .await
                    .unwrap_or(0.0);
                if consumed >= value {
                    return Ok(PoolDecision::Block(PoolBlock {
                        message: format!(
                            "Scheduled {} budget for {provider} is spent for this window [schedule-budget]",
                            unit.as_str()
                        ),
                        reason: "schedule-budget",
                        retry_after_seconds: None,
                        model: None,
                        schedule_id: Some(schedule.id.clone()),
                    }));
                }
            }
        }
    }
    // A cap on this key's use of one model blocks only that model.
    if let Some(model) = model {
        let cap = get_model_cap(pool, &view.id, api_key_id, model)
            .await
            .unwrap_or(None);
        if let Some(cap) = cap.filter(|cap| cap.value > f64::EPSILON) {
            let consumed = peek(
                pool,
                api_key_id,
                &model_bucket(&view.id, model, cap.unit),
                QuotaWindow::Hourly,
                now_ms,
            )
            .await
            .unwrap_or(0.0);
            if consumed >= cap.value {
                return Ok(PoolDecision::Block(PoolBlock {
                    message: format!(
                        "Model cap reached for your API key on {provider}/{model} [model-cap]"
                    ),
                    reason: "model-cap",
                    retry_after_seconds: None,
                    model: Some(model.to_owned()),
                    schedule_id: None,
                }));
            }
        }
    }
    if plan.dimensions.is_empty() {
        return Ok(PoolDecision::Unrestricted);
    }
    let accounts = view.connection_ids.len().max(1) as f64;
    let mut dimensions = Vec::with_capacity(plan.dimensions.len());
    for dimension in &plan.dimensions {
        // A placeholder limit is "configure manually", not a cap.
        if dimension.limit.is_nan() || dimension.limit <= f64::EPSILON {
            continue;
        }
        let key = dimension_key(&view.id, dimension.unit, dimension.window);
        let consumed = peek(pool, api_key_id, &key, dimension.window, now_ms)
            .await
            .unwrap_or(0.0);
        let global_used_percent = saturation_for(provider, dimension.window, account);
        let limit = dimension.limit * accounts;
        let consumed_total = if dimension.unit.countable() {
            pool_total(pool, &key, dimension.window, now_ms)
                .await
                .unwrap_or(0.0)
        } else {
            global_used_percent * limit
        };
        dimensions.push(ShareDimension {
            unit: dimension.unit,
            limit,
            consumed_total,
            global_used_percent,
            consumed,
        });
    }
    let weights: Vec<f64> = view.allocations.iter().map(|a| a.weight).collect();
    let decision = decide_fair_share(
        &dimensions,
        &ShareAllocation {
            weight: effective_weight(allocation.weight, &weights),
            cap_value: allocation.cap_value,
            cap_unit: allocation.cap_unit,
            policy: allocation.policy,
        },
        saturation_threshold(),
    );
    Ok(if decision.allowed {
        PoolDecision::Allow {
            deprioritize: decision.penalized,
        }
    } else {
        PoolDecision::Block(PoolBlock {
            message: block_message(decision.reason, provider),
            reason: decision.reason.as_str(),
            retry_after_seconds: None,
            model: None,
            schedule_id: None,
        })
    })
}

/// Legacy `recordConsumption`: every plan dimension of the key's pool for
/// this connection.
pub(crate) async fn record(
    pool: &Database,
    attempt: Attempt<'_>,
    cost: PoolCost,
    now_ms: i64,
) -> Result<(), &'static str> {
    let Attempt {
        api_key_id,
        connection_id,
        provider,
        model,
    } = attempt;
    let Some((view, _)) = matching_pool(pool, api_key_id, connection_id).await? else {
        return Ok(());
    };
    let plan = resolve_plan(get_plan(pool, &view.connection_id).await?, provider);
    for dimension in &plan.dimensions {
        let amount = cost.for_unit(dimension.unit);
        if amount > 0.0 {
            let key = dimension_key(&view.id, dimension.unit, dimension.window);
            consume(
                pool,
                &view.id,
                api_key_id,
                &key,
                dimension.window,
                amount,
                now_ms,
            )
            .await?;
        }
    }
    // The per-model counter is kept only while a cap exists.
    if let Some(model) = model {
        if let Some(cap) = get_model_cap(pool, &view.id, api_key_id, model)
            .await?
            .filter(|cap| cap.value > f64::EPSILON)
        {
            let amount = cost.for_unit(cap.unit);
            if amount > 0.0 {
                let key = model_bucket(&view.id, model, cap.unit);
                consume(
                    pool,
                    &view.id,
                    api_key_id,
                    &key,
                    QuotaWindow::Hourly,
                    amount,
                    now_ms,
                )
                .await?;
            }
        }
    }
    // The open window's own-consumption budget (legacy
    // `activeBudgetSchedule`).
    let schedules = quota_schedules::list_enabled(pool, &view.id).await?;
    if let quota_schedules::Verdict::Active(schedule) = quota_schedules::resolve(&schedules, now_ms)
    {
        if let Some((_, unit)) = schedule.budget() {
            let amount = cost.for_unit(unit);
            if amount > 0.0 {
                let key = dimension_key(
                    &quota_schedules::bucket(&view.id, &schedule.id),
                    unit,
                    schedule.budget_window,
                );
                consume(
                    pool,
                    &view.id,
                    api_key_id,
                    &key,
                    schedule.budget_window,
                    amount,
                    now_ms,
                )
                .await?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Control plane
// ---------------------------------------------------------------------------

impl ControlPlane {
    async fn quota_pool_store(&self) -> Result<&Database, &'static str> {
        if self.0.native_usage.read().await.is_none() {
            return Err(STORAGE);
        }
        Dialect::of(&self.0.database).map_err(|_| STORAGE)?;
        Ok(&self.0.database)
    }

    /// Connection id → provider, for the single-provider guard and plans.
    async fn quota_pool_providers(&self) -> Result<HashMap<String, String>, &'static str> {
        Ok(self
            .0
            .database
            .providers()
            .await?
            .into_iter()
            .map(|provider| (provider.id, provider.provider))
            .collect())
    }

    /// Legacy `resolveConnectionProvider` ("unknown" for a missing one).
    async fn quota_connection_provider(&self, connection_id: &str) -> Result<String, &'static str> {
        Ok(self
            .quota_pool_providers()
            .await?
            .remove(connection_id)
            .unwrap_or_else(|| "unknown".to_owned()))
    }

    /// The connection's provider quota as last observed (legacy saturation
    /// signal; unknown windows read as none).
    async fn quota_pool_saturation(&self, connection_id: &str, now_ms: i64) -> AccountSaturation {
        self.quota_state(connection_id)
            .await
            .snapshot(now_ms)
            .map_or_else(AccountSaturation::default, |snapshot| {
                AccountSaturation::from_remaining_ppm(
                    snapshot.session_remaining_ppm,
                    snapshot.weekly_remaining_ppm,
                )
            })
    }

    async fn quota_pool_decision(
        &self,
        attempt: Attempt<'_>,
    ) -> Result<PoolDecision, &'static str> {
        let pool = self.quota_pool_store().await?;
        let now_ms = unix_time_ms()?;
        let account = self
            .quota_pool_saturation(attempt.connection_id, now_ms)
            .await;
        check(pool, attempt, account, now_ms).await
    }

    /// The quota pool gate of one chat attempt (legacy `enforceQuotaShare`,
    /// fail-open).
    pub(crate) async fn quota_pool_check(&self, attempt: Attempt<'_>) -> Option<PoolBlock> {
        match self.quota_pool_decision(attempt).await {
            Ok(PoolDecision::Block(block)) => {
                self.notify_quota_exceeded(attempt, &block);
                Some(block)
            }
            _ => None,
        }
    }

    /// Legacy `recordConsumption` (a failure is dropped).
    pub(crate) async fn quota_pool_record(&self, attempt: Attempt<'_>, cost: PoolCost) {
        let Ok(pool) = self.quota_pool_store().await else {
            return;
        };
        let Ok(now_ms) = unix_time_ms() else {
            return;
        };
        if let Err(error) = record(pool, attempt, cost, now_ms).await {
            eprintln!("Quota pool settlement failed: {error}");
        }
    }
}

// ---------------------------------------------------------------------------
// Admin API (legacy `/api/quota/*`)
// ---------------------------------------------------------------------------

macro_rules! quota_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = &$state.control_plane else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        let Some(actor) = control.authorized_admin_actor(&$headers).await else {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        };
        let store = match control.quota_pool_store().await {
            Ok(store) => store,
            Err(_) => return storage_error(),
        };
        (control, actor, store)
    }};
}

fn storage_error() -> Response {
    api_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Quota pool storage unavailable",
    )
}

fn message_error(status: StatusCode, message: String) -> Response {
    (
        status,
        Json(serde_json::json!({"error":{"message":message,"type":"control_plane_error"}})),
    )
        .into_response()
}

fn pool_error(error: PoolError) -> Response {
    match error {
        PoolError::NotFound => api_error(StatusCode::NOT_FOUND, "Pool not found"),
        PoolError::MixedProviders(message) => message_error(StatusCode::BAD_REQUEST, message),
        PoolError::Storage(_) => storage_error(),
    }
}

fn now_iso() -> Result<String, &'static str> {
    Ok(webhooks::iso_timestamp(unix_time_ms()?))
}

impl ControlPlane {
    async fn quota_audit<T: Serialize>(
        &self,
        action: &str,
        actor: &str,
        target: &str,
        after: Option<&T>,
    ) {
        self.record_audit_event(
            AuditContext {
                action,
                actor,
                tenant_id: "red",
                target,
                resource_type: "quota_pool",
            },
            None::<&T>,
            after,
        )
        .await;
    }
}

/// `GET /api/quota/groups`.
pub async fn list_groups_route(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (_, _, store) = quota_admin!(state, headers);
    match list_groups(store).await {
        Ok(groups) => Json(serde_json::json!({"groups": groups})).into_response(),
        Err(_) => storage_error(),
    }
}

fn group_name(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    name_field(value.as_object()?.get("name")).ok().flatten()
}

/// `POST /api/quota/groups`.
pub async fn create_group_route(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    let Some(name) = group_name(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota group");
    };
    let (Ok(id), Ok(created_at)) = (random_uuid_v4(), now_iso()) else {
        return storage_error();
    };
    match create_group(store, &id, &name, &created_at).await {
        Ok(group) => {
            control
                .quota_audit("quota.group.created", &actor, &group.id, Some(&group))
                .await;
            (
                StatusCode::CREATED,
                Json(serde_json::json!({"group": group})),
            )
                .into_response()
        }
        Err(_) => storage_error(),
    }
}

/// `PATCH /api/quota/groups/{id}`.
pub async fn rename_group_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    let Some(name) = group_name(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota group");
    };
    match rename_group(store, &id, &name).await {
        Ok(false) => api_error(StatusCode::NOT_FOUND, "Group not found"),
        Ok(true) => match get_group(store, &id).await {
            Ok(group) => {
                control
                    .quota_audit("quota.group.renamed", &actor, &id, group.as_ref())
                    .await;
                Json(serde_json::json!({"group": group})).into_response()
            }
            Err(_) => storage_error(),
        },
        Err(_) => storage_error(),
    }
}

/// `DELETE /api/quota/groups/{id}`.
pub async fn delete_group_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    match delete_group(store, &id).await {
        Ok(GroupDelete::Deleted) => {
            control
                .quota_audit::<GroupView>("quota.group.deleted", &actor, &id, None)
                .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(GroupDelete::NotFound) => api_error(StatusCode::NOT_FOUND, "Group not found"),
        Ok(GroupDelete::Conflict(message)) => message_error(StatusCode::CONFLICT, message),
        Err(_) => storage_error(),
    }
}

/// `GET /api/quota/pools?limit=&offset=`.
pub async fn list_pools_route(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (_, _, store) = quota_admin!(state, headers);
    // Legacy `Number(limit)`: a positive limit pages, anything else lists all.
    let number = |name: &str| {
        query
            .get(name)
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|value| value.is_finite())
    };
    let limit = number("limit")
        .filter(|limit| *limit > 0.0)
        .map(|limit| limit as i64);
    let offset = number("offset").map_or(0, |offset| offset as i64);
    match list_pools(store, limit, offset).await {
        Ok((pools, total)) => {
            Json(serde_json::json!({"pools": pools, "total": total})).into_response()
        }
        Err(_) => storage_error(),
    }
}

/// `POST /api/quota/pools[?ensure=true]`.
pub async fn create_pool_route(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    let Ok(input) = parse_create(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota pool");
    };
    let (Ok(id), Ok(created_at)) = (random_uuid_v4(), now_iso()) else {
        return storage_error();
    };
    let Ok(providers) = control.quota_pool_providers().await else {
        return storage_error();
    };
    let ensure = query.get("ensure").map(String::as_str) == Some("true");
    let result = if ensure {
        ensure_pool(store, &input, &providers, &id, &created_at).await
    } else {
        create_pool(store, &input, &providers, &id, &created_at)
            .await
            .map(|pool| (pool, true, false))
    };
    match result {
        Ok((pool, created, updated)) => {
            let action = if updated {
                "quota.pool.updated"
            } else {
                "quota.pool.created"
            };
            if created || updated {
                control
                    .quota_audit(action, &actor, &pool.id, Some(&pool))
                    .await;
            }
            let body = if ensure {
                serde_json::json!({"pool": pool, "created": created, "updated": updated})
            } else {
                serde_json::json!({"pool": pool})
            };
            let status = if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(body)).into_response()
        }
        Err(error) => pool_error(error),
    }
}

/// `GET /api/quota/pools/{id}`.
pub async fn get_pool_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (_, _, store) = quota_admin!(state, headers);
    match get_pool(store, &id).await {
        Ok(Some(pool)) => Json(serde_json::json!({"pool": pool})).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, "Pool not found"),
        Err(_) => storage_error(),
    }
}

/// `PATCH /api/quota/pools/{id}`: update the pool and its exclusive keys.
pub async fn update_pool_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    let Ok(input) = parse_update(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota pool");
    };
    let Ok(providers) = control.quota_pool_providers().await else {
        return storage_error();
    };
    match update_pool(store, &id, &input, &providers).await {
        Ok(pool) => {
            control
                .quota_audit("quota.pool.updated", &actor, &id, Some(&pool))
                .await;
            Json(serde_json::json!({"pool": pool})).into_response()
        }
        Err(error) => pool_error(error),
    }
}

/// `DELETE /api/quota/pools/{id}`.
pub async fn delete_pool_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    match delete_pool(store, &id).await {
        Ok(true) => {
            control
                .quota_audit::<PoolView>("quota.pool.deleted", &actor, &id, None)
                .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => api_error(StatusCode::NOT_FOUND, "Pool not found"),
        Err(_) => storage_error(),
    }
}

/// `GET /api/quota/pools/{id}/usage`: the plan limits scaled by the number
/// of member connections.
pub async fn pool_usage_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _, store) = quota_admin!(state, headers);
    let view = match get_pool(store, &id).await {
        Ok(Some(view)) => view,
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "Pool not found"),
        Err(_) => return storage_error(),
    };
    let (Ok(provider), Ok(stored), Ok(now_ms)) = (
        control.quota_connection_provider(&view.connection_id).await,
        get_plan(store, &view.connection_id).await,
        unix_time_ms(),
    ) else {
        return storage_error();
    };
    let accounts = view.connection_ids.len().max(1) as f64;
    let dimensions: Vec<Dimension> = resolve_plan(stored, &provider)
        .dimensions
        .into_iter()
        .map(|dimension| Dimension {
            limit: dimension.limit * accounts,
            ..dimension
        })
        .collect();
    match pool_usage(store, &view, &dimensions, now_ms).await {
        Ok(usage) => Json(serde_json::json!({"usage": usage})).into_response(),
        Err(_) => storage_error(),
    }
}

/// `GET /api/quota/pools/{id}/log?limit=` (50 by default, at most 200).
pub async fn pool_log_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (_, _, store) = quota_admin!(state, headers);
    let limit = query
        .get("limit")
        .and_then(|value| leading_integer(value.as_str()))
        .filter(|limit| *limit > 0)
        .map_or(50, |limit| limit.min(200));
    match pool_log(store, &id, limit).await {
        Ok(events) => Json(serde_json::json!({"events": events})).into_response(),
        Err(_) => storage_error(),
    }
}

/// Legacy `parseInt(value, 10)`: the leading integer, if any.
fn leading_integer(value: &str) -> Option<i64> {
    let value = value.trim_start();
    let (sign, digits) = match value.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, value.strip_prefix('+').unwrap_or(value)),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end]
        .parse::<i64>()
        .ok()
        .map(|number| sign * number)
}

/// `GET /api/quota/plans`.
pub async fn list_plans_route(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (_, _, store) = quota_admin!(state, headers);
    match list_plans(store).await {
        Ok(stored) => Json(serde_json::json!({"plans": merge_plans(stored)})).into_response(),
        Err(_) => storage_error(),
    }
}

/// `GET /api/quota/plans/{connectionId}`: the stored plan, else the plan the
/// connection's provider resolves to.
pub async fn get_plan_route(
    State(state): State<ProxyState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _, store) = quota_admin!(state, headers);
    match get_plan(store, &connection_id).await {
        Ok(Some(plan)) => Json(serde_json::json!({"plan": plan})).into_response(),
        Ok(None) => match control.quota_connection_provider(&connection_id).await {
            Ok(provider) => {
                Json(serde_json::json!({"plan": catalog_plan(&provider)})).into_response()
            }
            Err(_) => storage_error(),
        },
        Err(_) => storage_error(),
    }
}

/// `PUT /api/quota/plans/{connectionId}`: a manual override.
pub async fn put_plan_route(
    State(state): State<ProxyState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    let dimensions = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value.get("dimensions").and_then(validate_dimensions))
        .filter(|dimensions| !dimensions.is_empty() && dimensions.len() <= 32);
    let Some(dimensions) = dimensions else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota plan");
    };
    if connection_id.is_empty() || connection_id.len() > 256 {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota plan");
    }
    let (Ok(provider), Ok(updated_at)) = (
        control.quota_connection_provider(&connection_id).await,
        now_iso(),
    ) else {
        return storage_error();
    };
    if upsert_plan(store, &connection_id, &provider, &dimensions, &updated_at)
        .await
        .is_err()
    {
        return storage_error();
    }
    match get_plan(store, &connection_id).await {
        Ok(plan) => {
            control
                .quota_audit("quota.plan.updated", &actor, &connection_id, plan.as_ref())
                .await;
            Json(serde_json::json!({"plan": plan})).into_response()
        }
        Err(_) => storage_error(),
    }
}

/// `GET /api/quota/pools/{id}/schedules`.
pub async fn list_schedules_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (_, _, store) = quota_admin!(state, headers);
    match get_pool(store, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "Pool not found"),
        Err(_) => return storage_error(),
    }
    match quota_schedules::list(store, &id).await {
        Ok(schedules) => Json(serde_json::json!({"schedules": schedules})).into_response(),
        Err(_) => storage_error(),
    }
}

/// `PUT /api/quota/pools/{id}/schedules`: the pool's schedules, replaced.
pub async fn replace_schedules_route(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    match get_pool(store, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "Pool not found"),
        Err(_) => return storage_error(),
    }
    let Some(schedules) = quota_schedules::parse_replace(&body, &id) else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota schedules");
    };
    let Ok(now_ms) = unix_time_ms() else {
        return storage_error();
    };
    match quota_schedules::replace(store, &id, schedules, now_ms).await {
        Ok(schedules) => {
            control
                .quota_audit(
                    "quota.schedules.updated",
                    &actor,
                    &id,
                    Some(&serde_json::json!({"count": schedules.len()})),
                )
                .await;
            Json(serde_json::json!({"schedules": schedules})).into_response()
        }
        Err("quota schedule already exists") => {
            api_error(StatusCode::BAD_REQUEST, "Duplicate quota schedule id")
        }
        Err(_) => storage_error(),
    }
}

/// Legacy `QuotaPreviewQuerySchema` estimates: non-negative numbers, the
/// request count an integer. They are validated and, as in the legacy
/// route, do not change the decision.
fn valid_estimates(query: &HashMap<String, String>) -> bool {
    ["estimatedTokens", "estimatedUsd", "estimatedRequests"]
        .iter()
        .all(|name| match query.get(*name) {
            None => true,
            Some(value) => {
                let value = value.trim();
                let number = if value.is_empty() {
                    Some(0.0)
                } else {
                    value.parse::<f64>().ok()
                };
                number.is_some_and(|number| {
                    number.is_finite()
                        && number >= 0.0
                        && (*name != "estimatedRequests" || number.fract() == 0.0)
                })
            }
        })
}

/// `GET /api/quota/preview?apiKeyId=&poolId=`: the decision the gate would
/// take for this key on the pool's primary connection, without consuming
/// anything (legacy dry run, with an empty provider name).
pub async fn preview_route(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (control, _, store) = quota_admin!(state, headers);
    let field = |name: &str| query.get(name).filter(|value| !value.is_empty());
    let (Some(api_key_id), Some(pool_id)) = (field("apiKeyId"), field("poolId")) else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota preview");
    };
    if !valid_estimates(&query) {
        return api_error(StatusCode::BAD_REQUEST, "Invalid quota preview");
    }
    let view = match get_pool(store, pool_id).await {
        Ok(Some(view)) => view,
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "Pool not found"),
        Err(_) => return storage_error(),
    };
    let attempt = Attempt {
        api_key_id,
        connection_id: &view.connection_id,
        provider: "",
        model: None,
    };
    match control.quota_pool_decision(attempt).await {
        Ok(decision) => Json(serde_json::json!({"decision": decision.view()})).into_response(),
        Err(_) => storage_error(),
    }
}

/// `DELETE /api/quota/plans/{connectionId}`: back to the catalog plan.
pub async fn delete_plan_route(
    State(state): State<ProxyState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, actor, store) = quota_admin!(state, headers);
    match delete_plan(store, &connection_id).await {
        Ok(()) => {
            control
                .quota_audit::<PlanView>("quota.plan.updated", &actor, &connection_id, None)
                .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(_) => storage_error(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Backend, Database};
    use tempfile::TempDir;

    /// policy, weight, capValue, capUnit, consumed, total, saturation, kind,
    /// reason, penalized.
    type SingleRow = (
        String,
        f64,
        Option<f64>,
        Option<String>,
        f64,
        f64,
        f64,
        String,
        String,
        bool,
    );

    #[derive(Deserialize)]
    struct Oracle {
        single: Vec<SingleRow>,
        cases: Vec<OracleCase>,
    }

    #[derive(Deserialize)]
    struct OracleCase {
        input: OracleInput,
        decision: OracleDecision,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OracleInput {
        dimensions: Vec<OracleDimension>,
        allocation: OracleAllocation,
        consumed_by_this_key: HashMap<String, f64>,
        saturation_threshold: f64,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OracleDimension {
        key: OracleKey,
        limit: f64,
        consumed_total: f64,
        global_used_percent: f64,
    }

    #[derive(Deserialize)]
    struct OracleKey {
        #[serde(rename = "poolId")]
        pool_id: String,
        unit: String,
        window: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OracleAllocation {
        weight: f64,
        cap_value: Option<f64>,
        cap_unit: Option<String>,
        policy: String,
    }

    #[derive(Deserialize)]
    struct OracleDecision {
        kind: String,
        reason: String,
        penalized: Option<bool>,
    }

    fn assert_decision(
        decision: ShareDecision,
        kind: &str,
        reason: &str,
        penalized: bool,
        case: &str,
    ) {
        assert_eq!(decision.allowed, kind == "allow", "{case}");
        assert_eq!(decision.reason.as_str(), reason, "{case}");
        assert_eq!(decision.penalized, penalized, "{case}");
    }

    #[test]
    fn fair_share_matches_the_legacy_decisions() {
        let oracle: Oracle =
            serde_json::from_str(include_str!("quota_fair_share_oracle.json")).unwrap();
        assert!(oracle.single.len() > 1000);
        for row in &oracle.single {
            let (
                policy,
                weight,
                cap_value,
                cap_unit,
                consumed,
                total,
                saturation,
                kind,
                reason,
                penalized,
            ) = row;
            let decision = decide_fair_share(
                &[ShareDimension {
                    unit: QuotaUnit::Requests,
                    limit: 100.0,
                    consumed_total: *total,
                    global_used_percent: *saturation,
                    consumed: *consumed,
                }],
                &ShareAllocation {
                    weight: *weight,
                    cap_value: *cap_value,
                    cap_unit: cap_unit.as_deref().and_then(QuotaUnit::parse),
                    policy: Policy::parse_or_hard(policy),
                },
                0.5,
            );
            assert_decision(decision, kind, reason, *penalized, &format!("{row:?}"));
        }
        for case in &oracle.cases {
            let dimensions: Vec<ShareDimension> = case
                .input
                .dimensions
                .iter()
                .map(|dimension| {
                    let unit = QuotaUnit::parse(&dimension.key.unit).unwrap();
                    let window = QuotaWindow::parse(&dimension.key.window).unwrap();
                    ShareDimension {
                        unit,
                        limit: dimension.limit,
                        consumed_total: dimension.consumed_total,
                        global_used_percent: dimension.global_used_percent,
                        consumed: case
                            .input
                            .consumed_by_this_key
                            .get(&dimension_key(&dimension.key.pool_id, unit, window))
                            .copied()
                            .unwrap_or(0.0),
                    }
                })
                .collect();
            let decision = decide_fair_share(
                &dimensions,
                &ShareAllocation {
                    weight: case.input.allocation.weight,
                    cap_value: case.input.allocation.cap_value,
                    cap_unit: case
                        .input
                        .allocation
                        .cap_unit
                        .as_deref()
                        .and_then(QuotaUnit::parse),
                    policy: Policy::parse_or_hard(&case.input.allocation.policy),
                },
                case.input.saturation_threshold,
            );
            assert_decision(
                decision,
                &case.decision.kind,
                &case.decision.reason,
                case.decision.penalized == Some(true),
                &format!("{:?}", case.input.allocation.policy),
            );
        }
    }

    #[test]
    fn the_sliding_window_decays_the_previous_bucket() {
        let hour = QuotaWindow::Hourly.millis();
        assert_eq!(sliding_window(5.0, 10.0, 7 * hour, hour), 15.0);
        assert_eq!(sliding_window(5.0, 10.0, 7 * hour + hour / 4, hour), 12.5);
        assert_eq!(sliding_window(0.0, 8.0, 7 * hour + hour / 2, hour), 4.0);
    }

    #[test]
    fn an_all_zero_pool_splits_equally() {
        assert_eq!(effective_weight(0.0, &[0.0, 0.0, 0.0, 0.0]), 25.0);
        assert_eq!(effective_weight(30.0, &[30.0, 70.0]), 30.0);
        assert_eq!(effective_weight(0.0, &[0.0, 70.0]), 0.0);
        assert_eq!(effective_weight(0.0, &[]), 0.0);
    }

    #[test]
    fn plans_merge_overrides_into_the_catalog() {
        let stored = vec![
            PlanView {
                connection_id: Some("c-a".into()),
                provider: "acme".into(),
                dimensions: vec![],
                source: "manual",
            },
            PlanView {
                connection_id: Some("c-k1".into()),
                provider: "kimi".into(),
                dimensions: vec![],
                source: "manual",
            },
            PlanView {
                connection_id: Some("c-k2".into()),
                provider: "kimi".into(),
                dimensions: vec![],
                source: "manual",
            },
        ];
        let merged = merge_plans(stored);
        assert_eq!(merged.len(), KNOWN_PROVIDERS.len() + 1);
        let kimi = merged.iter().find(|plan| plan.provider == "kimi").unwrap();
        assert_eq!(kimi.connection_id.as_deref(), Some("c-k2"));
        assert_eq!(merged.last().unwrap().provider, "acme");
        assert_eq!(merged[0].dimensions.len(), 2);
    }

    #[test]
    fn creates_are_checked_like_the_legacy_schema() {
        assert!(parse_create(br#"{"connectionId":"a","name":"Team"}"#).is_ok());
        assert!(parse_create(br#"{"connectionId":"a","connectionIds":["b"],"name":"x"}"#).is_err());
        assert!(parse_create(br#"{"connectionId":"a","name":""}"#).is_err());
        let bad_weight = br#"{"connectionId":"a","name":"x","allocations":[{"apiKeyId":"k","weight":101,"policy":"hard"}]}"#;
        assert!(parse_create(bad_weight).is_err());
        let no_policy =
            br#"{"connectionId":"a","name":"x","allocations":[{"apiKeyId":"k","weight":10}]}"#;
        assert!(parse_create(no_policy).is_err());
        let ok = parse_create(br#"{"connectionId":"b","connectionIds":["a","b"],"name":"x","allocations":[{"apiKeyId":"k","weight":10,"capValue":5,"capUnit":"tokens","policy":"soft","extra":1}]}"#).unwrap();
        assert_eq!(ok.allocations[0].cap_unit, Some(QuotaUnit::Tokens));
        assert!(parse_update(br#"{"exclusive":true,"connectionIds":[]}"#).is_err());
        assert_eq!(leading_integer("25abc"), Some(25));
        assert_eq!(leading_integer("x"), None);
    }

    #[test]
    fn the_saturation_signal_follows_the_legacy_provider_windows() {
        let account = AccountSaturation::from_remaining_ppm(250_000, 900_000);
        assert_eq!(account.session, Some(0.75));
        assert!((account.weekly.unwrap() - 0.1).abs() < 1e-9);
        assert_eq!(
            saturation_for("codex", QuotaWindow::FiveHours, account),
            0.75
        );
        assert!((saturation_for("codex", QuotaWindow::Weekly, account) - 0.1).abs() < 1e-9);
        assert_eq!(saturation_for("codex", QuotaWindow::Daily, account), 0.75);
        assert_eq!(saturation_for("claude", QuotaWindow::Hourly, account), 0.0);
        assert!((saturation_for("claude", QuotaWindow::Monthly, account) - 0.1).abs() < 1e-9);
        assert_eq!(
            saturation_for("bailian", QuotaWindow::Monthly, account),
            0.0
        );
        assert_eq!(
            saturation_for("openai", QuotaWindow::Monthly, account),
            0.75
        );
        let unknown = AccountSaturation::from_remaining_ppm(-1, -1);
        assert_eq!(saturation_for("codex", QuotaWindow::Weekly, unknown), 0.0);
        let weekly_only = AccountSaturation::from_remaining_ppm(-1, 0);
        assert_eq!(
            saturation_for("codex", QuotaWindow::FiveHours, weekly_only),
            1.0
        );
        assert_eq!(
            PoolDecision::Block(PoolBlock {
                message: "m".into(),
                reason: "fair-share",
                retry_after_seconds: Some(5),
                model: None,
                schedule_id: None,
            })
            .view(),
            serde_json::json!({"kind":"block","reason":"m","httpStatus":429,"retryAfterSeconds":5})
        );
        assert_eq!(
            PoolDecision::Unrestricted.view(),
            serde_json::json!({"kind":"allow"})
        );
        let mut query = HashMap::from([("estimatedRequests".to_owned(), "1.5".to_owned())]);
        assert!(!valid_estimates(&query));
        query.insert("estimatedRequests".to_owned(), "2".to_owned());
        assert!(valid_estimates(&query));
    }

    #[tokio::test]
    async fn strict_mode_and_model_caps_gate_like_the_legacy() {
        let folder = TempDir::new().unwrap();
        let database = store(&folder).await;
        let pool = database.as_ref();
        let providers = HashMap::from([("acct".to_owned(), "codex".to_owned())]);
        let input = parse_create(br#"{"connectionId":"acct","name":"Codex","allocations":[{"apiKeyId":"hard","weight":20,"policy":"hard"},{"apiKeyId":"soft","weight":20,"policy":"soft"},{"apiKeyId":"burst","weight":60,"policy":"burst"}]}"#).unwrap();
        create_pool(pool, &input, &providers, "p1", "t")
            .await
            .unwrap();
        let dims = [Dimension {
            unit: QuotaUnit::Requests,
            window: QuotaWindow::Hourly,
            limit: 10.0,
        }];
        upsert_plan(pool, "acct", "codex", &dims, "t")
            .await
            .unwrap();
        let now = 1_800_000_000_000_i64 - 1_800_000_000_000_i64 % QuotaWindow::Hourly.millis();
        let cost = PoolCost {
            tokens: 0.0,
            usd: 0.0,
            requests: 1.0,
        };
        for key in ["hard", "hard", "soft", "soft"] {
            spend(pool, key, "acct", "codex", cost, now).await;
        }
        fn attempt(key: &'static str) -> Attempt<'static> {
            Attempt {
                api_key_id: key,
                connection_id: "acct",
                provider: "codex",
                model: Some("gpt-5"),
            }
        }
        let calm = AccountSaturation::from_remaining_ppm(900_000, 900_000);
        let busy = AccountSaturation::from_remaining_ppm(400_000, 900_000);
        // Generous mode: everybody borrows.
        assert_eq!(
            check(pool, attempt("hard"), calm, now).await.unwrap(),
            PoolDecision::Allow {
                deprioritize: false
            }
        );
        assert_eq!(
            check(pool, attempt("soft"), calm, now).await.unwrap(),
            PoolDecision::Allow { deprioritize: true }
        );
        // Strict mode (60% of the session used): the hard key holds its 2.
        let PoolDecision::Block(block) = check(pool, attempt("hard"), busy, now).await.unwrap()
        else {
            panic!("a hard key over its share is refused in strict mode");
        };
        assert_eq!(block.reason, "fair-share");
        assert_eq!(
            block.message,
            "Quota share limit reached for your API key on codex"
        );
        assert_eq!(
            check(pool, attempt("burst"), busy, now).await.unwrap(),
            PoolDecision::Allow {
                deprioritize: false
            }
        );
        // A per-model cap blocks only that model, counted while it exists.
        sqlx::query("INSERT INTO redrouter_quota_model_caps (pool_id, api_key_id, model, cap_value, cap_unit) VALUES ('p1', 'burst', 'gpt-5', 2, 'requests')")
            .execute(pool.sql_pool().unwrap())
            .await
            .unwrap();
        for _ in 0..2 {
            record(pool, attempt("burst"), cost, now).await.unwrap();
        }
        let PoolDecision::Block(block) = check(pool, attempt("burst"), calm, now).await.unwrap()
        else {
            panic!("the model cap is reached");
        };
        assert_eq!(block.reason, "model-cap");
        assert_eq!(
            block.message,
            "Model cap reached for your API key on codex/gpt-5 [model-cap]"
        );
        let other = Attempt {
            model: Some("gpt-4"),
            ..attempt("burst")
        };
        assert!(matches!(
            check(pool, other, calm, now).await.unwrap(),
            PoolDecision::Allow { .. }
        ));
        assert!(delete_pool(pool, "p1").await.unwrap());
        assert_eq!(
            get_model_cap(pool, "p1", "burst", "gpt-5").await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn schedules_close_the_pool_and_count_their_budget() {
        let folder = TempDir::new().unwrap();
        let database = store(&folder).await;
        let pool = database.as_ref();
        let providers = HashMap::from([("acct".to_owned(), "codex".to_owned())]);
        let input = parse_create(br#"{"connectionId":"acct","name":"Codex","allocations":[{"apiKeyId":"k","weight":100,"policy":"burst"}]}"#).unwrap();
        create_pool(pool, &input, &providers, "p1", "t")
            .await
            .unwrap();
        let dims = [
            Dimension {
                unit: QuotaUnit::Requests,
                window: QuotaWindow::Hourly,
                limit: 100.0,
            },
            Dimension {
                unit: QuotaUnit::Percent,
                window: QuotaWindow::Weekly,
                limit: 100.0,
            },
        ];
        upsert_plan(pool, "acct", "codex", &dims, "t")
            .await
            .unwrap();
        let now = 1_800_000_000_000_i64 - 1_800_000_000_000_i64 % QuotaWindow::Hourly.millis();
        let attempt = Attempt {
            api_key_id: "k",
            connection_id: "acct",
            provider: "codex",
            model: None,
        };
        let calm = AccountSaturation::from_remaining_ppm(900_000, 900_000);
        let drained = AccountSaturation::from_remaining_ppm(900_000, 200_000);
        let set = |body: &str| quota_schedules::parse_replace(body.as_bytes(), "p1").unwrap();

        let blackout = set(
            r#"{"schedules":[{"id":"night","days":[0,1,2,3,4,5,6],"startMinute":0,"endMinute":1440,"mode":"block"}]}"#,
        );
        quota_schedules::replace(pool, "p1", blackout, now)
            .await
            .unwrap();
        let PoolDecision::Block(block) = check(pool, attempt, calm, now).await.unwrap() else {
            panic!("a blackout closes the pool");
        };
        assert_eq!(block.reason, "blackout");
        assert_eq!(
            block.message,
            "Provider codex is in a scheduled blackout window [schedule]"
        );

        let (today, minute) = quota_schedules::local_day_and_minute(now, None);
        let tomorrow = set(&format!(
            r#"{{"schedules":[{{"id":"later","days":[{}],"startMinute":0,"endMinute":60}}]}}"#,
            (today + 1) % 7
        ));
        quota_schedules::replace(pool, "p1", tomorrow, now)
            .await
            .unwrap();
        let PoolDecision::Block(block) = check(pool, attempt, calm, now).await.unwrap() else {
            panic!("outside every allow window the pool is closed");
        };
        assert_eq!(block.reason, "outside-window");
        assert_eq!(
            block.retry_after_seconds,
            Some(u64::try_from((1440 - minute) * 60).unwrap())
        );

        let budget = set(
            r#"{"schedules":[{"id":"day","days":[0,1,2,3,4,5,6],"startMinute":0,"endMinute":1440,"budgetValue":2,"budgetUnit":"requests","reserves":[{"window":"weekly","percent":30}]}]}"#,
        );
        quota_schedules::replace(pool, "p1", budget, now)
            .await
            .unwrap();
        let PoolDecision::Block(block) = check(pool, attempt, drained, now).await.unwrap() else {
            panic!("the weekly reserve is breached");
        };
        assert_eq!(block.reason, "schedule-reserve");
        assert_eq!(
            block.message,
            "Provider codex is below the 30% weekly quota reserve this window protects [schedule-reserve]"
        );
        let cost = PoolCost {
            tokens: 0.0,
            usd: 0.0,
            requests: 1.0,
        };
        for _ in 0..2 {
            assert!(matches!(
                check(pool, attempt, calm, now).await.unwrap(),
                PoolDecision::Allow { .. }
            ));
            record(pool, attempt, cost, now).await.unwrap();
        }
        let PoolDecision::Block(block) = check(pool, attempt, calm, now).await.unwrap() else {
            panic!("the window budget is spent");
        };
        assert_eq!(block.reason, "schedule-budget");
        assert_eq!(
            block.message,
            "Scheduled requests budget for codex is spent for this window [schedule-budget]"
        );
        // New members drop the schedules, like the legacy update.
        let grow = parse_update(br#"{"connectionIds":["acct"]}"#).unwrap();
        update_pool(pool, "p1", &grow, &providers).await.unwrap();
        assert!(quota_schedules::list(pool, "p1").await.unwrap().is_empty());
    }

    async fn store(folder: &TempDir) -> Arc<Database> {
        let file = url::Url::from_file_path(folder.path().join("quota.sqlite")).unwrap();
        let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
        Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap())
    }

    async fn gate(
        pool: &Database,
        api_key_id: &str,
        connection_id: &str,
        provider: &str,
        now: i64,
    ) -> Option<PoolBlock> {
        let attempt = Attempt {
            api_key_id,
            connection_id,
            provider,
            model: None,
        };
        match check(pool, attempt, AccountSaturation::default(), now)
            .await
            .unwrap()
        {
            PoolDecision::Block(block) => Some(block),
            _ => None,
        }
    }

    async fn spend(
        pool: &Database,
        api_key_id: &str,
        connection_id: &str,
        provider: &str,
        cost: PoolCost,
        now: i64,
    ) {
        let attempt = Attempt {
            api_key_id,
            connection_id,
            provider,
            model: None,
        };
        record(pool, attempt, cost, now).await.unwrap();
    }

    #[tokio::test]
    async fn a_hard_key_stops_when_the_pool_window_is_spent() {
        let folder = TempDir::new().unwrap();
        let database = store(&folder).await;
        let pool = database.as_ref();
        let providers = HashMap::from([
            ("conn-a".to_owned(), "kimi".to_owned()),
            ("conn-b".to_owned(), "kimi".to_owned()),
            ("conn-c".to_owned(), "glm".to_owned()),
        ]);
        let mixed = parse_create(
            br#"{"connectionId":"conn-a","connectionIds":["conn-a","conn-c"],"name":"Mixed"}"#,
        )
        .unwrap();
        assert!(matches!(
            create_pool(pool, &mixed, &providers, "p0", "2026-12-01T00:00:00.000Z").await,
            Err(PoolError::MixedProviders(_))
        ));
        let input = parse_create(br#"{"connectionId":"conn-a","name":"Team","allocations":[{"apiKeyId":"key-a","weight":50,"policy":"hard"},{"apiKeyId":"key-b","weight":50,"policy":"hard"}]}"#).unwrap();
        let view = create_pool(pool, &input, &providers, "p1", "2026-12-01T00:00:00.000Z")
            .await
            .unwrap();
        assert_eq!(view.group_id, DEFAULT_GROUP);
        assert_eq!(view.connection_ids, vec!["conn-a"]);
        let dims = [Dimension {
            unit: QuotaUnit::Requests,
            window: QuotaWindow::Hourly,
            limit: 4.0,
        }];
        upsert_plan(pool, "conn-a", "kimi", &dims, "now")
            .await
            .unwrap();
        let now = 1_800_000_000_000_i64 - 1_800_000_000_000_i64 % QuotaWindow::Hourly.millis();
        let cost = PoolCost {
            tokens: 10.0,
            usd: 0.0,
            requests: 1.0,
        };
        // Generous mode: a hard key may borrow up to the global limit.
        for _ in 0..3 {
            assert_eq!(gate(pool, "key-a", "conn-a", "kimi", now).await, None);
            spend(pool, "key-a", "conn-a", "kimi", cost, now).await;
        }
        assert_eq!(gate(pool, "key-b", "conn-a", "kimi", now).await, None);
        spend(pool, "key-b", "conn-a", "kimi", cost, now).await;
        let block = gate(pool, "key-a", "conn-a", "kimi", now).await.unwrap();
        assert_eq!(block.reason, "global-saturated");
        assert_eq!(
            block.message,
            "Provider kimi quota window is saturated; no shared capacity available"
        );
        // Another connection, or a key without an allocation, is not gated.
        assert_eq!(gate(pool, "key-a", "conn-b", "kimi", now).await, None);
        assert_eq!(gate(pool, "key-z", "conn-a", "kimi", now).await, None);
        // A second member doubles the budget.
        let grow = parse_update(br#"{"connectionIds":["conn-a","conn-b"]}"#).unwrap();
        update_pool(pool, "p1", &grow, &providers).await.unwrap();
        assert_eq!(gate(pool, "key-a", "conn-b", "kimi", now).await, None);
        let usage = pool_usage(
            pool,
            &get_pool(pool, "p1").await.unwrap().unwrap(),
            &[Dimension {
                limit: 8.0,
                ..dims[0]
            }],
            now,
        )
        .await
        .unwrap();
        assert_eq!(usage.dimensions[0].consumed_total, 4.0);
        assert_eq!(usage.dimensions[0].per_key[0].fair_share, 4.0);
        assert_eq!(usage.dimensions[0].per_key[1].consumed, 1.0);
        let log = pool_log(pool, "p1", 50).await.unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].unit, "requests");
        assert_eq!(log[0].window, "hourly");
        // An absolute cap holds even for a burst key with room in the pool.
        let capped = parse_update(br#"{"allocations":[{"apiKeyId":"key-a","weight":100,"capValue":3,"capUnit":"requests","policy":"burst"}]}"#).unwrap();
        update_pool(pool, "p1", &capped, &providers).await.unwrap();
        let block = gate(pool, "key-a", "conn-a", "kimi", now).await.unwrap();
        assert_eq!(block.reason, "cap-absolute");
        assert_eq!(
            block.message,
            "Absolute quota cap reached for your API key on kimi"
        );
        // A placeholder plan never gates.
        delete_plan(pool, "conn-a").await.unwrap();
        assert_eq!(gate(pool, "key-a", "conn-a", "glm", now).await, None);
        assert!(delete_pool(pool, "p1").await.unwrap());
        assert!(allocations_for_key(pool, "key-a").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn groups_and_ensure_follow_the_legacy_rules() {
        let folder = TempDir::new().unwrap();
        let database = store(&folder).await;
        let pool = database.as_ref();
        assert_eq!(list_groups(pool).await.unwrap()[0].id, DEFAULT_GROUP);
        assert!(matches!(
            delete_group(pool, DEFAULT_GROUP).await.unwrap(),
            GroupDelete::Conflict(_)
        ));
        create_group(pool, "g1", "Team", "2026-12-01T00:00:00.000Z")
            .await
            .unwrap();
        let providers = HashMap::new();
        let input = parse_create(br#"{"connectionId":"c","name":"P","groupId":"g1"}"#).unwrap();
        let (_, created, updated) = ensure_pool(pool, &input, &providers, "p1", "t")
            .await
            .unwrap();
        assert!(created && !updated);
        let (_, created, updated) = ensure_pool(pool, &input, &providers, "p2", "t")
            .await
            .unwrap();
        assert!(!created && !updated);
        let more = parse_create(br#"{"connectionId":"c","name":"P","groupId":"g1","allocations":[{"apiKeyId":"k","weight":1,"policy":"soft"}]}"#).unwrap();
        let (view, created, updated) = ensure_pool(pool, &more, &providers, "p3", "t")
            .await
            .unwrap();
        assert!(!created && updated);
        assert_eq!(view.id, "p1");
        assert!(matches!(
            delete_group(pool, "g1").await.unwrap(),
            GroupDelete::Conflict(_)
        ));
        assert!(rename_group(pool, "g1", "Renamed").await.unwrap());
        assert!(delete_pool(pool, "p1").await.unwrap());
        assert_eq!(
            delete_group(pool, "g1").await.unwrap(),
            GroupDelete::Deleted
        );
        assert_eq!(
            delete_group(pool, "g1").await.unwrap(),
            GroupDelete::NotFound
        );
    }
}
