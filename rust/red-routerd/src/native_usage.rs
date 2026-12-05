//! Durable reservations and usage ledger for native client keys.

use crate::accounting::{ChatUsage, TokenPrices};
use crate::usage_store::{transaction, Dialect, Query, Session, UsageRow};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::sync::Arc;
use time::OffsetDateTime;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
pub(crate) const MIN_USAGE_TIMESTAMP_MS: i64 = 946_684_800_000;
const MAX_USAGE_TIMESTAMP_MS: i64 = 4_102_444_800_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UsageAttribution {
    pub(crate) end_user: Option<String>,
    pub(crate) tags: Vec<String>,
    /// The service tier the attempt ran at (legacy `usage_history.service_tier`,
    /// `priority` or `flex` for Codex, standard when unset).
    pub(crate) service_tier: Option<&'static str>,
}

/// Legacy `resolveReportedServiceTier`: a Codex answer's own tier replaces
/// the one the request was sent at (other providers stay standard).
pub(crate) fn apply_reported_tier(
    attribution: &mut UsageAttribution,
    provider: &str,
    reported: Option<&'static str>,
) {
    if provider.trim() != "codex" {
        return;
    }
    if let Some(tier) = reported {
        attribution.service_tier = Some(service_tier(tier));
    }
}

impl UsageAttribution {
    fn validate(&self) -> Result<(), &'static str> {
        if self.end_user.as_ref().is_some_and(|value| {
            value.is_empty() || value.len() > 128 || value.chars().any(char::is_control)
        }) || self.tags.len() > 20
            || self.tags.iter().any(|value| {
                value.is_empty()
                    || value.len() > 32
                    || value.chars().any(char::is_control)
                    || value != &value.to_lowercase()
            })
        {
            return Err("invalid usage attribution");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeQuota {
    pub(crate) max_tokens_per_minute: i64,
    pub(crate) max_tokens_per_day: i64,
    pub(crate) max_monthly_microusd: i64,
    pub(crate) reservation_tokens: i64,
    pub(crate) reservation_microusd: i64,
}

impl NativeQuota {
    pub(crate) fn enabled(self) -> bool {
        self.max_tokens_per_minute > 0
            || self.max_tokens_per_day > 0
            || self.max_monthly_microusd > 0
    }

    pub(crate) fn validate(self) -> Result<Self, &'static str> {
        let values = [
            self.max_tokens_per_minute,
            self.max_tokens_per_day,
            self.max_monthly_microusd,
            self.reservation_tokens,
            self.reservation_microusd,
        ];
        if values
            .iter()
            .any(|value| !(0..=MAX_SAFE_INTEGER).contains(value))
        {
            return Err("invalid client usage quota");
        }
        if self.enabled()
            && (self.reservation_tokens == 0
                || (self.max_monthly_microusd > 0 && self.reservation_microusd == 0))
        {
            return Err("usage quotas require positive reservation bounds");
        }
        if (self.max_tokens_per_minute > 0 && self.reservation_tokens > self.max_tokens_per_minute)
            || (self.max_tokens_per_day > 0 && self.reservation_tokens > self.max_tokens_per_day)
            || (self.max_monthly_microusd > 0
                && self.reservation_microusd > self.max_monthly_microusd)
        {
            return Err("usage reservation exceeds its quota");
        }
        Ok(self)
    }
}

#[derive(Clone)]
pub(crate) struct NativeUsage {
    database: Arc<crate::storage::Database>,
}

pub(crate) struct Reservation<'a> {
    pub(crate) event_id: &'a str,
    pub(crate) key_id: &'a str,
    pub(crate) tenant_id: &'a str,
    pub(crate) provider: &'a str,
    pub(crate) model: &'a str,
    pub(crate) quota: NativeQuota,
    pub(crate) reserved_tokens: i64,
    pub(crate) reserved_microusd: i64,
    pub(crate) now_ms: i64,
}

pub(crate) struct UsageEvent<'a> {
    pub(crate) event_id: &'a str,
    pub(crate) key_id: &'a str,
    pub(crate) key_name: &'a str,
    pub(crate) tenant_id: &'a str,
    pub(crate) provider: &'a str,
    pub(crate) model: &'a str,
    pub(crate) usage: &'a ChatUsage,
    pub(crate) prices: Option<&'a TokenPrices>,
    pub(crate) kind: UsageKind,
    pub(crate) search_units: u64,
    pub(crate) unit_price: Option<&'a UnitPrice>,
    pub(crate) now_ms: i64,
    pub(crate) reserved: bool,
}

struct Settlement<'a> {
    attribution: &'a UsageAttribution,
    tokens: i64,
    search_units: i64,
    amount_microusd: i64,
    pricing_snapshot: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UsageKind {
    Tokens,
    Rerank,
    /// Generated or edited images; the image count is kept in `search_units`.
    Image,
    /// Text to speech; the UTF-16 input length is kept in `search_units`.
    Speech,
    /// Transcriptions and translations; the audio seconds are kept in
    /// `search_units`.
    Transcription,
    /// Generated videos; the requested video seconds, rounded up, are kept
    /// in `search_units`.
    Video,
    /// Web searches (`/v1/search`); the query count is kept in `search_units`.
    Search,
    /// Generated music (`/v1/music/generations`); the requested audio
    /// seconds, rounded up, are kept in `search_units`.
    Music,
}

/// The ledger kinds; a token row carries no units.
pub(crate) const USAGE_KINDS: [&str; 8] = [
    "tokens",
    "rerank",
    "image",
    "speech",
    "transcription",
    "video",
    "search",
    "music",
];

impl UsageKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Tokens => "tokens",
            Self::Rerank => "rerank",
            Self::Image => "image",
            Self::Speech => "speech",
            Self::Transcription => "transcription",
            Self::Video => "video",
            Self::Search => "search",
            Self::Music => "music",
        }
    }

    /// The unit a unit price is quoted in, for the pricing snapshot.
    fn unit(self) -> &'static str {
        match self {
            Self::Tokens => "million-tokens",
            Self::Rerank => "search-unit",
            Self::Image => "image",
            Self::Speech => "character",
            Self::Transcription => "second",
            Self::Video => "video-second",
            Self::Search => "query",
            Self::Music => "audio-second",
        }
    }
}

/// The legacy computeImageCost, computeAudioCost and computeRerankCost in
/// micro dollars: a unit price times the units, rounded to 10 decimals of a
/// dollar like the legacy audio cost (so binary floating point noise such as
/// 0.000015 * 15 never rounds a cost up a micro dollar), then up like every
/// native cost.
fn unit_cost_micros(price: &UnitPrice, units: u64) -> Result<i64, &'static str> {
    if !price.per_unit.is_finite() || price.per_unit < 0.0 {
        return Err("invalid unit price");
    }
    let micros = (price.per_unit * units as f64 * 1_000_000.0 * 10_000.0).round() / 10_000.0;
    if !micros.is_finite() || micros > MAX_SAFE_INTEGER as f64 {
        return Err("invalid usage cost");
    }
    Ok(micros.ceil() as i64)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UnitPrice {
    pub(crate) per_unit: f64,
    pub(crate) source: &'static str,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct UsageLedgerEntry {
    pub(crate) event_id: String,
    pub(crate) key_id: String,
    pub(crate) key_name: String,
    pub(crate) tenant_id: String,
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) usage_kind: String,
    pub(crate) search_units: i64,
    pub(crate) tokens_input: i64,
    pub(crate) tokens_output: i64,
    pub(crate) tokens_cache_read: i64,
    pub(crate) tokens_cache_creation: i64,
    pub(crate) tokens_reasoning: i64,
    pub(crate) amount_microusd: i64,
    pub(crate) pricing_known: bool,
    pub(crate) pricing_snapshot: Option<serde_json::Value>,
    pub(crate) created_at_unix_ms: i64,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct UsageReport {
    pub(crate) from_unix_ms: i64,
    pub(crate) to_unix_ms: i64,
    pub(crate) key_id: Option<String>,
    pub(crate) request_count: i64,
    pub(crate) priced_request_count: i64,
    pub(crate) tokens_input: i64,
    pub(crate) tokens_output: i64,
    pub(crate) tokens_cache_read: i64,
    pub(crate) tokens_cache_creation: i64,
    pub(crate) tokens_reasoning: i64,
    pub(crate) search_units: i64,
    pub(crate) amount_microusd: i64,
    pub(crate) pending_request_count: i64,
    pub(crate) pending_reserved_tokens: i64,
    pub(crate) pending_reserved_microusd: i64,
    pub(crate) next_cursor: Option<String>,
    pub(crate) entries: Vec<UsageLedgerEntry>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct UsageMaintenanceReport {
    pub(crate) usage_counters_deleted: u64,
    pub(crate) request_counters_deleted: u64,
    pub(crate) has_more: bool,
}

fn ledger_projection(dialect: Dialect) -> String {
    let mut columns = vec!["COUNT(*) AS request_count".to_owned()];
    for (name, expression) in [
        ("priced_request_count", "pricing_known"),
        ("tokens_input", "tokens_input"),
        ("tokens_output", "tokens_output"),
        ("tokens_cache_read", "tokens_cache_read"),
        ("tokens_cache_creation", "tokens_cache_creation"),
        ("tokens_reasoning", "tokens_reasoning"),
        (
            "search_units",
            "CASE WHEN usage_kind = 'rerank' THEN search_units ELSE 0 END",
        ),
        ("amount_microusd", "amount_microusd"),
    ] {
        columns.push(format!("{} AS {name}", dialect.sum(expression)));
    }
    columns.join(", ")
}

impl NativeUsage {
    pub(crate) fn new(database: Arc<crate::storage::Database>) -> Result<Self, &'static str> {
        Dialect::of(&database)?;
        Ok(Self { database })
    }

    pub(crate) async fn shared_budget_reservation(
        &self,
        tenant_id: &str,
        key_id: &str,
        attribution: &UsageAttribution,
    ) -> Result<Option<i64>, &'static str> {
        attribution.validate()?;
        crate::shared_budget::reservation_policy(&self.database, tenant_id, key_id, attribution)
            .await
            .map(|policy| policy.map(|policy| policy.microusd))
    }

    pub(crate) async fn prune_operational_state(
        &self,
        now_ms: i64,
        batch_size: i64,
    ) -> Result<UsageMaintenanceReport, &'static str> {
        if !(MIN_USAGE_TIMESTAMP_MS..MAX_USAGE_TIMESTAMP_MS).contains(&now_ms)
            || !(1..=10_000).contains(&batch_size)
        {
            return Err("invalid usage maintenance request");
        }
        transaction!(&self.database, "maintenance", async |db| {
            let minute = now_ms / 60_000 - 1;
            let day = now_ms / 86_400_000 - 1;
            let usage = Query::new("SELECT key_id,minute_bucket FROM redrouter_usage_counters WHERE minute_bucket < $1 ORDER BY minute_bucket LIMIT $2")
                .bind(minute).bind(batch_size).fetch_all(db).await?;
            let mut usage_counters_deleted = 0;
            for row in usage {
                usage_counters_deleted += Query::new("DELETE FROM redrouter_usage_counters WHERE key_id=$1 AND minute_bucket=$2")
                    .bind(row.get::<String>("key_id")?).bind(row.get::<i64>("minute_bucket")?).execute(db).await?;
            }
            let rates = Query::new("SELECT key_id,window_seconds,bucket_index FROM redrouter_request_rate_counters WHERE (window_seconds=60 AND bucket_index < $1) OR (window_seconds=86400 AND bucket_index < $2) OR (window_seconds<>60 AND window_seconds<>86400) ORDER BY updated_at_unix_ms LIMIT $3")
                .bind(minute).bind(day).bind(batch_size).fetch_all(db).await?;
            let mut request_counters_deleted = 0;
            for row in rates {
                request_counters_deleted += Query::new("DELETE FROM redrouter_request_rate_counters WHERE key_id=$1 AND window_seconds=$2 AND bucket_index=$3")
                    .bind(row.get::<String>("key_id")?).bind(row.get::<i64>("window_seconds")?).bind(row.get::<i64>("bucket_index")?).execute(db).await?;
            }
            Ok(UsageMaintenanceReport {usage_counters_deleted,request_counters_deleted,has_more:usage_counters_deleted==batch_size as u64 || request_counters_deleted==batch_size as u64})
        }).await
    }

    /// The key's ledger spend since `since_ms`, and whether any request
    /// in that window had no known price (the spend windows fail closed on
    /// those, as legacy `getApiKeyUsdSpendSince` reports them).
    pub(crate) async fn key_spend_since(
        &self,
        key_id: &str,
        since_ms: i64,
    ) -> Result<crate::spend_windows::WindowSpend, &'static str> {
        let mut session = Session::read(&self.database).await?;
        let row = Query::new(format!("SELECT {} AS spent, {} AS unpriced FROM redrouter_usage_ledger WHERE key_id = $1 AND created_at_unix_ms >= $2",session.dialect().sum("amount_microusd"),session.dialect().sum("CASE WHEN pricing_known = 0 THEN 1 ELSE 0 END")))
            .bind(key_id)
            .bind(since_ms)
            .fetch_one(&mut session)
            .await
            .map_err(|_| "usage ledger unavailable")?;
        let microusd: i64 = row.sum("spent").map_err(|_| "invalid usage ledger")?;
        let unpriced: i64 = row.sum("unpriced").map_err(|_| "invalid usage ledger")?;
        Ok(crate::spend_windows::WindowSpend {
            microusd,
            unpriced: unpriced > 0,
        })
    }

    pub(crate) async fn admit_request(
        &self,
        key_id: &str,
        max_requests_per_minute: i64,
        max_requests_per_day: i64,
        now_ms: i64,
    ) -> Result<bool, &'static str> {
        if key_id.is_empty()
            || key_id.len() > 128
            || !(0..=MAX_SAFE_INTEGER).contains(&max_requests_per_minute)
            || !(0..=MAX_SAFE_INTEGER).contains(&max_requests_per_day)
            || (max_requests_per_minute == 0 && max_requests_per_day == 0)
            || !(MIN_USAGE_TIMESTAMP_MS..MAX_USAGE_TIMESTAMP_MS).contains(&now_ms)
        {
            return Err("invalid request rate limit");
        }
        transaction!(
            &self.database,
            &format!("rate/{key_id}"),
            async |connection| {
                self.admit_request_in(
                    connection,
                    key_id,
                    max_requests_per_minute,
                    max_requests_per_day,
                    now_ms,
                )
                .await
            },
        )
        .await
    }

    async fn admit_request_in(
        &self,
        connection: &mut Session,
        key_id: &str,
        max_requests_per_minute: i64,
        max_requests_per_day: i64,
        now_ms: i64,
    ) -> Result<bool, &'static str> {
        let limits = [
            (60_i64, max_requests_per_minute),
            (86_400_i64, max_requests_per_day),
        ];
        let mut active_windows = [(0_i64, 0_i64, false); 2];
        for (index, (window_seconds, limit)) in limits
            .into_iter()
            .filter(|(_, limit)| *limit > 0)
            .enumerate()
        {
            let window_ms = window_seconds
                .checked_mul(1_000)
                .ok_or("request rate-limit overflow")?;
            let bucket = now_ms / window_ms;
            let counters = Query::new(format!("SELECT {} AS current_requests, {} AS previous_requests FROM redrouter_request_rate_counters WHERE key_id = $3 AND window_seconds = $4 AND (bucket_index=$1 OR bucket_index=$2)",connection.dialect().sum("CASE WHEN bucket_index = $1 THEN consumed_requests ELSE 0 END"),connection.dialect().sum("CASE WHEN bucket_index = $2 THEN consumed_requests ELSE 0 END")))
                .bind(bucket)
                .bind(bucket - 1)
                .bind(key_id)
                .bind(window_seconds)
                .fetch_one(connection)
                .await
                .map_err(|_| "request rate-limit counters unavailable")?;
            let current: i64 = counters
                .sum("current_requests")
                .map_err(|_| "invalid request rate-limit counter")?;
            let previous: i64 = counters
                .sum("previous_requests")
                .map_err(|_| "invalid request rate-limit counter")?;
            if current < 0 || previous < 0 {
                return Err("invalid request rate-limit counter");
            }
            let previous_weight = window_ms - now_ms.rem_euclid(window_ms);
            let weighted_previous = previous
                .checked_mul(previous_weight)
                .and_then(|value| value.checked_add(window_ms - 1))
                .map(|value| value / window_ms)
                .ok_or("request rate-limit overflow")?;
            let used = current
                .checked_add(weighted_previous)
                .ok_or("request rate-limit overflow")?;
            if used >= limit {
                return Ok(false);
            }
            active_windows[index] = (window_seconds, bucket, current == 0);
        }
        for (window_seconds, bucket, first_in_bucket) in active_windows
            .into_iter()
            .filter(|(window_seconds, _, _)| *window_seconds > 0)
        {
            let red = connection.dialect() == Dialect::Red;
            let query = Query::new(if red {"INSERT INTO redrouter_request_rate_counters (id,key_id,window_seconds,bucket_index,consumed_requests,updated_at_unix_ms) VALUES ($5,$1,$2,$3,1,$4) ON CONFLICT (id) DO UPDATE SET consumed_requests = redrouter_request_rate_counters.consumed_requests + 1, updated_at_unix_ms = $4"} else {"INSERT INTO redrouter_request_rate_counters (key_id,window_seconds,bucket_index,consumed_requests,updated_at_unix_ms) VALUES ($1,$2,$3,1,$4) ON CONFLICT (key_id,window_seconds,bucket_index) DO UPDATE SET consumed_requests = redrouter_request_rate_counters.consumed_requests + 1, updated_at_unix_ms = $4"})
                .bind(key_id)
                .bind(window_seconds)
                .bind(bucket)
                .bind(now_ms);
            let query = if red {
                query.bind(format!("{key_id}:{window_seconds}:{bucket}"))
            } else {
                query
            };
            query
                .execute(connection)
                .await
                .map_err(|_| "cannot update request rate-limit counter")?;
            if first_in_bucket {
                Query::new("DELETE FROM redrouter_request_rate_counters WHERE key_id = $1 AND window_seconds = $2 AND bucket_index < $3")
                    .bind(key_id)
                    .bind(window_seconds)
                    .bind(bucket - 1)
                    .execute(connection)
                    .await
                    .map_err(|_| "cannot prune request rate-limit counters")?;
            }
        }
        Ok(true)
    }

    pub(crate) async fn report(
        &self,
        tenant_id: Option<&str>,
        key_id: Option<&str>,
        from_unix_ms: i64,
        to_unix_ms: i64,
        limit: i64,
        cursor: Option<&str>,
    ) -> Result<UsageReport, &'static str> {
        if tenant_id.is_some_and(|value| value.is_empty() || value.len() > 128)
            || key_id.is_some_and(|value| value.is_empty() || value.len() > 128)
            || !(MIN_USAGE_TIMESTAMP_MS..MAX_USAGE_TIMESTAMP_MS).contains(&from_unix_ms)
            || !(MIN_USAGE_TIMESTAMP_MS + 1..=MAX_USAGE_TIMESTAMP_MS).contains(&to_unix_ms)
            || from_unix_ms >= to_unix_ms
            || !(1..=200).contains(&limit)
        {
            return Err("invalid usage report query");
        }
        let cursor = decode_cursor(cursor)?;
        if cursor
            .as_ref()
            .is_some_and(|(timestamp, _)| *timestamp < from_unix_ms || *timestamp >= to_unix_ms)
        {
            return Err("invalid usage report query");
        }
        let mut session = Session::read(&self.database).await?;
        let cursor_unix_ms = cursor
            .as_ref()
            .map_or(to_unix_ms, |(timestamp, _)| *timestamp);
        let cursor_event_id = cursor
            .as_ref()
            .map_or("", |(_, event_id)| event_id.as_str());
        let projection = ledger_projection(session.dialect());
        let mut totals = Query::new(format!(
            "SELECT {projection} FROM redrouter_usage_ledger WHERE created_at_unix_ms >= "
        ));
        totals
            .push_bind(from_unix_ms)
            .push(" AND created_at_unix_ms < ")
            .push_bind(to_unix_ms);
        push_usage_filters(&mut totals, tenant_id, key_id);
        let totals = totals
            .fetch_one(&mut session)
            .await
            .map_err(|_| "usage ledger unavailable")?;
        let mut pending = Query::new(format!("SELECT COUNT(*) AS request_count, {} AS reserved_tokens, {} AS reserved_microusd FROM redrouter_usage_reservations WHERE created_at_unix_ms >= ",session.dialect().sum("reserved_tokens"),session.dialect().sum("reserved_microusd")));
        pending
            .push_bind(from_unix_ms)
            .push(" AND created_at_unix_ms < ")
            .push_bind(to_unix_ms);
        push_usage_filters(&mut pending, tenant_id, key_id);
        let pending = pending
            .fetch_one(&mut session)
            .await
            .map_err(|_| "usage reservations unavailable")?;
        let mut rows = Query::new(format!("SELECT event_id,key_id,CASE WHEN key_name = '' THEN key_id ELSE key_name END AS key_name,tenant_id,provider,model,usage_kind,search_units,tokens_input,tokens_output,tokens_cache_read,tokens_cache_creation,tokens_reasoning,amount_microusd,pricing_known,{},created_at_unix_ms FROM redrouter_usage_ledger WHERE created_at_unix_ms >= ", session.dialect().json_column("pricing_snapshot")));
        rows.push_bind(from_unix_ms)
            .push(" AND created_at_unix_ms < ")
            .push_bind(to_unix_ms);
        push_usage_filters(&mut rows, tenant_id, key_id);
        rows.push(" AND (created_at_unix_ms < ")
            .push_bind(cursor_unix_ms)
            .push(" OR (created_at_unix_ms = ")
            .push_bind(cursor_unix_ms)
            .push(" AND event_id < ")
            .push_bind(cursor_event_id)
            .push(")) ORDER BY created_at_unix_ms DESC, event_id DESC LIMIT ")
            .push_bind(limit + 1);
        let mut rows = rows
            .fetch_all(&mut session)
            .await
            .map_err(|_| "usage ledger unavailable")?;
        let page_size = usize::try_from(limit).map_err(|_| "invalid usage report query")?;
        let has_more = rows.len() > page_size;
        rows.truncate(page_size);
        let integer =
            |row: &UsageRow, name| row.get::<i64>(name).map_err(|_| "invalid usage ledger");
        let text =
            |row: &UsageRow, name| row.get::<String>(name).map_err(|_| "invalid usage ledger");
        let optional_json = |row: &UsageRow, name| {
            row.get::<Option<String>>(name)
                .map_err(|_| "invalid usage ledger")?
                .map(|value| {
                    serde_json::from_str::<serde_json::Value>(&value)
                        .map_err(|_| "invalid usage ledger")
                })
                .transpose()
        };
        let entries = rows
            .iter()
            .map(|row| {
                let pricing_known = integer(row, "pricing_known")?;
                let (pricing_snapshot, _) = crate::accounting::split_supplier_snapshot(
                    optional_json(row, "pricing_snapshot")?,
                );
                if !matches!(pricing_known, 0 | 1)
                    || (pricing_known == 1) != pricing_snapshot.is_some()
                {
                    return Err("invalid usage ledger");
                }
                let usage_kind = text(row, "usage_kind")?;
                let search_units = integer(row, "search_units")?;
                if !USAGE_KINDS.contains(&usage_kind.as_str())
                    || search_units < 0
                    || (usage_kind == "tokens" && search_units != 0)
                {
                    return Err("invalid usage ledger");
                }
                Ok(UsageLedgerEntry {
                    event_id: text(row, "event_id")?,
                    key_id: text(row, "key_id")?,
                    key_name: text(row, "key_name")?,
                    tenant_id: text(row, "tenant_id")?,
                    provider: text(row, "provider")?,
                    model: text(row, "model")?,
                    usage_kind,
                    search_units,
                    tokens_input: integer(row, "tokens_input")?,
                    tokens_output: integer(row, "tokens_output")?,
                    tokens_cache_read: integer(row, "tokens_cache_read")?,
                    tokens_cache_creation: integer(row, "tokens_cache_creation")?,
                    tokens_reasoning: integer(row, "tokens_reasoning")?,
                    amount_microusd: integer(row, "amount_microusd")?,
                    pricing_known: pricing_known == 1,
                    pricing_snapshot,
                    created_at_unix_ms: integer(row, "created_at_unix_ms")?,
                })
            })
            .collect::<Result<Vec<_>, &'static str>>()?;
        let next_cursor = if has_more {
            entries.last().map(encode_cursor).transpose()?
        } else {
            None
        };
        Ok(UsageReport {
            from_unix_ms,
            to_unix_ms,
            key_id: key_id.map(str::to_owned),
            request_count: totals.sum("request_count")?,
            priced_request_count: totals.sum("priced_request_count")?,
            tokens_input: totals.sum("tokens_input")?,
            tokens_output: totals.sum("tokens_output")?,
            tokens_cache_read: totals.sum("tokens_cache_read")?,
            tokens_cache_creation: totals.sum("tokens_cache_creation")?,
            tokens_reasoning: totals.sum("tokens_reasoning")?,
            search_units: totals.sum("search_units")?,
            amount_microusd: totals.sum("amount_microusd")?,
            pending_request_count: pending.sum("request_count")?,
            pending_reserved_tokens: pending.sum("reserved_tokens")?,
            pending_reserved_microusd: pending.sum("reserved_microusd")?,
            next_cursor,
            entries,
        })
    }

    #[cfg(test)]
    pub(crate) async fn reserve(
        &self,
        reservation: &Reservation<'_>,
    ) -> Result<bool, &'static str> {
        self.reserve_attributed(reservation, &UsageAttribution::default())
            .await
    }

    pub(crate) async fn reserve_attributed(
        &self,
        reservation: &Reservation<'_>,
        attribution: &UsageAttribution,
    ) -> Result<bool, &'static str> {
        self.reserve_attributed_for_model(reservation, attribution, None)
            .await
    }

    pub(crate) async fn reserve_attributed_for_model(
        &self,
        reservation: &Reservation<'_>,
        attribution: &UsageAttribution,
        quota_model: Option<&str>,
    ) -> Result<bool, &'static str> {
        validate_identity(
            reservation.event_id,
            reservation.key_id,
            reservation.tenant_id,
        )?;
        validate_route(reservation.provider, reservation.model)?;
        if let Some(quota_model) = quota_model {
            validate_route(reservation.provider, quota_model)?;
        }
        attribution.validate()?;
        let quota = reservation.quota.validate()?;
        if !(0..=MAX_SAFE_INTEGER).contains(&reservation.reserved_tokens)
            || !(0..=MAX_SAFE_INTEGER).contains(&reservation.reserved_microusd)
            || (quota.max_tokens_per_minute > 0
                && reservation.reserved_tokens > quota.max_tokens_per_minute)
            || (quota.max_tokens_per_day > 0
                && reservation.reserved_tokens > quota.max_tokens_per_day)
            || (quota.max_monthly_microusd > 0
                && (reservation.reserved_microusd == 0
                    || reservation.reserved_microusd > quota.max_monthly_microusd))
        {
            return Err("invalid usage reservation bounds");
        }
        if !(MIN_USAGE_TIMESTAMP_MS..MAX_USAGE_TIMESTAMP_MS).contains(&reservation.now_ms) {
            return Err("invalid usage reservation");
        }
        transaction!(&self.database, reservation.tenant_id, async |connection| {
            self.reserve_in(
                connection,
                reservation,
                attribution,
                quota_model.filter(|model| *model != reservation.model),
            )
            .await
        })
        .await
    }

    async fn reserve_in(
        &self,
        connection: &mut Session,
        reservation: &Reservation<'_>,
        attribution: &UsageAttribution,
        quota_model: Option<&str>,
    ) -> Result<bool, &'static str> {
        let quota = reservation.quota;
        let Some(reserved_microusd) = crate::shared_budget::admit_in(
            connection,
            reservation.tenant_id,
            reservation.key_id,
            attribution,
            reservation.reserved_microusd,
            quota.enabled(),
            reservation.now_ms,
        )
        .await?
        else {
            return Ok(false);
        };
        let bucket = reservation.now_ms / 60_000;
        let pending = Query::new(format!("SELECT COUNT(*) AS count, {} AS tokens, {} AS microusd FROM redrouter_usage_reservations WHERE key_id = $1",connection.dialect().sum("reserved_tokens"),connection.dialect().sum("reserved_microusd")))
            .bind(reservation.key_id)
            .fetch_one(connection)
            .await
            .map_err(|_| "usage reservations unavailable")?;
        let pending_tokens: i64 = pending
            .sum("tokens")
            .map_err(|_| "invalid usage reservation state")?;
        let pending_microusd: i64 = pending
            .sum("microusd")
            .map_err(|_| "invalid usage reservation state")?;
        let counters = Query::new(format!("SELECT {} AS current_tokens, {} AS previous_tokens FROM redrouter_usage_counters WHERE key_id = $3 AND (minute_bucket=$1 OR minute_bucket=$2)",connection.dialect().sum("CASE WHEN minute_bucket = $1 THEN consumed_tokens ELSE 0 END"),connection.dialect().sum("CASE WHEN minute_bucket = $2 THEN consumed_tokens ELSE 0 END")))
            .bind(bucket)
            .bind(bucket - 1)
            .bind(reservation.key_id)
            .fetch_one(connection)
            .await
            .map_err(|_| "usage counters unavailable")?;
        let current: i64 = counters
            .sum("current_tokens")
            .map_err(|_| "invalid usage counter")?;
        let previous: i64 = counters
            .sum("previous_tokens")
            .map_err(|_| "invalid usage counter")?;
        let previous_weight = 60_000 - reservation.now_ms.rem_euclid(60_000);
        let weighted_previous = previous
            .checked_mul(previous_weight)
            .and_then(|value| value.checked_add(59_999))
            .map(|value| value / 60_000)
            .ok_or("usage counter overflow")?;
        let used_minute = current
            .checked_add(weighted_previous)
            .ok_or("usage counter overflow")?;
        let (day_start, month_start) = boundaries(reservation.now_ms)?;
        // The legacy daily quota counts input + output. Reasoning is already a
        // detail of output, while the separate TPM policy deliberately retains
        // its existing product-specific accounting formula.
        let dialect = connection.dialect();
        let day_field = if dialect == Dialect::Red {
            "utc_day"
        } else {
            "created_at_unix_ms"
        };
        let input = dialect.sum(&format!(
            "CASE WHEN {day_field} >= $1 THEN tokens_input ELSE 0 END"
        ));
        let output = dialect.sum(&format!(
            "CASE WHEN {day_field} >= $1 THEN tokens_output ELSE 0 END"
        ));
        let month_spend = dialect.sum("amount_microusd");
        let ledger=Query::new(format!("SELECT {input} AS sum_input,{output} AS sum_output,{month_spend} AS monthly_microusd FROM redrouter_usage_ledger WHERE key_id=$3 AND created_at_unix_ms >= $2"))
            .bind(if dialect==Dialect::Red {day_start/DAY_MS} else {day_start})
            .bind(month_start).bind(reservation.key_id).fetch_one(connection).await.map_err(|_|"usage ledger unavailable")?;
        let mut used_day = ledger.token_total(false)?;
        let mut used_month: i64 = ledger
            .sum("monthly_microusd")
            .map_err(|_| "invalid usage ledger")?;
        if let Some(baseline) = Query::new("SELECT tenant_id,day_start_unix_ms,daily_tokens,month_start_unix_ms,monthly_microusd FROM redrouter_legacy_quota_baselines WHERE key_id = $1")
            .bind(reservation.key_id)
            .fetch_optional(connection)
            .await
            .map_err(|_| "legacy quota baseline unavailable")?
        {
            let tenant: String = baseline.get("tenant_id").map_err(|_| "invalid legacy quota baseline")?;
            let legacy_day: i64 = baseline.get("day_start_unix_ms").map_err(|_| "invalid legacy quota baseline")?;
            let daily: i64 = baseline.get("daily_tokens").map_err(|_| "invalid legacy quota baseline")?;
            let legacy_month: i64 = baseline.get("month_start_unix_ms").map_err(|_| "invalid legacy quota baseline")?;
            let monthly: i64 = baseline.get("monthly_microusd").map_err(|_| "invalid legacy quota baseline")?;
            if tenant != reservation.tenant_id || daily < 0 || monthly < 0 || legacy_day > day_start || legacy_month > month_start {
                return Err("invalid legacy quota baseline");
            }
            if legacy_day == day_start { used_day = used_day.checked_add(daily).ok_or("usage counter overflow")?; }
            if legacy_month == month_start { used_month = used_month.checked_add(monthly).ok_or("usage counter overflow")?; }
        }
        let token_total = |used: i64| {
            used.checked_add(pending_tokens)
                .and_then(|value| value.checked_add(reservation.reserved_tokens))
        };
        let spend_total = used_month
            .checked_add(pending_microusd)
            .and_then(|value| value.checked_add(reserved_microusd));
        let denied = (quota.max_tokens_per_minute > 0
            && token_total(used_minute).is_none_or(|value| value > quota.max_tokens_per_minute))
            || (quota.max_tokens_per_day > 0
                && token_total(used_day).is_none_or(|value| value > quota.max_tokens_per_day))
            || (quota.max_monthly_microusd > 0
                && spend_total.is_none_or(|value| value > quota.max_monthly_microusd));
        if denied {
            return Ok(false);
        }
        // Enforce both the actual upstream model and the public alias used by
        // the client. Keeping them separate preserves truthful accounting while
        // preventing an alias-specific quota from being bypassed by resolution.
        for model in std::iter::once(reservation.model).chain(quota_model) {
            if !self
                .model_quota_allows(connection, reservation, model)
                .await?
            {
                return Ok(false);
            }
        }
        let tags_json =
            serde_json::to_string(&attribution.tags).map_err(|_| "invalid usage attribution")?;
        let inserted = Query::new(format!("INSERT INTO redrouter_usage_reservations (event_id,key_id,tenant_id,provider,model,quota_model,reserved_tokens,reserved_microusd,created_at_unix_ms,state,end_user,tags_json) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'dispatched',$10,{tags}) ON CONFLICT (event_id) DO NOTHING",tags=connection.dialect().json("$11")))
            .bind(reservation.event_id)
            .bind(reservation.key_id)
            .bind(reservation.tenant_id)
            .bind(reservation.provider)
            .bind(reservation.model)
            .bind(quota_model.unwrap_or(""))
            .bind(reservation.reserved_tokens)
            .bind(reserved_microusd)
            .bind(reservation.now_ms)
            .bind(attribution.end_user.as_deref())
            .bind(tags_json)
            .execute(connection)
            .await
            .map_err(|_| "cannot create usage reservation")?;
        if inserted != 1 {
            return Err("usage reservation collision");
        }
        Ok(true)
    }

    async fn model_quota_allows(
        &self,
        connection: &mut Session,
        reservation: &Reservation<'_>,
        model: &str,
    ) -> Result<bool, &'static str> {
        // Each matching model window is checked while the same SQLite write
        // lock protects both the completed ledger and all outstanding holds.
        let model_limits = Query::new("SELECT reset_interval,reset_minutes,token_limit FROM redrouter_client_model_token_limits WHERE key_id=$1 AND model=$2")
            .bind(reservation.key_id).bind(model).fetch_all(connection)
            .await.map_err(|_| "model quota unavailable")?;
        for limit in model_limits {
            let interval: String = limit
                .get("reset_interval")
                .map_err(|_| "invalid model quota")?;
            let reset: i64 = limit
                .get("reset_minutes")
                .map_err(|_| "invalid model quota")?;
            let maximum: i64 = limit
                .get("token_limit")
                .map_err(|_| "invalid model quota")?;
            if !(1..=MAX_SAFE_INTEGER).contains(&maximum) {
                return Err("invalid model quota");
            }
            let window = model_window_start(reservation.now_ms, &interval, reset)?;
            // A quota is keyed by name, regardless of whether a previous
            // request used that name as the public or actual model. OR counts
            // each event once even when both fields match.
            let mut consumed: i64 = Query::new(format!("SELECT {} FROM redrouter_usage_ledger WHERE key_id=$1 AND (model=$2 OR quota_model=$2) AND created_at_unix_ms >= $3",connection.dialect().token_sums(true)))
                .bind(reservation.key_id).bind(model).bind(window).fetch_one(connection)
                .await.map_err(|_| "model quota ledger unavailable")?.token_total(true)?;
            if let Some(baseline) = Query::new("SELECT window_start_unix_ms,tokens_used FROM redrouter_legacy_model_token_baselines WHERE key_id=$1 AND model=$2 AND reset_interval=$3")
                .bind(reservation.key_id).bind(model).bind(&interval).fetch_optional(connection)
                .await.map_err(|_| "legacy model quota baseline unavailable")?
            {
                let baseline_window: i64 = baseline.get("window_start_unix_ms").map_err(|_| "invalid legacy model quota baseline")?;
                let baseline_tokens: i64 = baseline.get("tokens_used").map_err(|_| "invalid legacy model quota baseline")?;
                if baseline_window > window || baseline_tokens < 0 {
                    return Err("invalid legacy model quota baseline");
                }
                if baseline_window == window {
                    consumed = consumed.checked_add(baseline_tokens).ok_or("usage counter overflow")?;
                }
            }
            let held: i64 = Query::new(format!("SELECT {} AS total FROM redrouter_usage_reservations WHERE key_id=$1 AND (model=$2 OR quota_model=$2)",connection.dialect().sum("reserved_tokens")))
                .bind(reservation.key_id).bind(model).fetch_one(connection)
                .await.map_err(|_| "model quota reservations unavailable")?.sum("total")?;
            if consumed < 0 || held < 0 {
                return Err("invalid model quota state");
            }
            if consumed
                .checked_add(held)
                .and_then(|n| n.checked_add(reservation.reserved_tokens))
                .is_none_or(|n| n > maximum)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) async fn settle(&self, event: &UsageEvent<'_>) -> Result<bool, &'static str> {
        self.settle_attributed(event, &UsageAttribution::default())
            .await
    }

    pub(crate) async fn settle_attributed(
        &self,
        event: &UsageEvent<'_>,
        attribution: &UsageAttribution,
    ) -> Result<bool, &'static str> {
        validate_identity(event.event_id, event.key_id, event.tenant_id)?;
        if event.key_name.is_empty() || event.key_name.len() > 256 {
            return Err("invalid usage event");
        }
        validate_route(event.provider, event.model)?;
        attribution.validate()?;
        if !(MIN_USAGE_TIMESTAMP_MS..MAX_USAGE_TIMESTAMP_MS).contains(&event.now_ms) {
            return Err("invalid usage event");
        }
        let tokens = match event.kind {
            UsageKind::Tokens => {
                if event.search_units != 0 || event.unit_price.is_some() {
                    return Err("invalid token usage event");
                }
                i64::try_from(event.usage.billable_tokens()?).map_err(|_| "invalid token usage")?
            }
            UsageKind::Rerank
            | UsageKind::Image
            | UsageKind::Speech
            | UsageKind::Transcription
            | UsageKind::Video
            | UsageKind::Search
            | UsageKind::Music => {
                if event.usage.billable_tokens()? != 0 || event.prices.is_some() {
                    return Err("invalid unit usage event");
                }
                0
            }
        };
        let search_units = i64::try_from(event.search_units).map_err(|_| "invalid unit usage")?;
        let amount_microusd = match (event.kind, event.prices, event.unit_price) {
            (UsageKind::Tokens, Some(prices), None) => {
                // Legacy calculateCost: the Codex tier multiplier applies to
                // the catalog price (flex half price, fast up to 2.5 times).
                let factor = codex_tier_multiplier(
                    event.provider,
                    event.model,
                    attribution.service_tier.unwrap_or("standard"),
                );
                usd_to_micros(prices.cost_usd(event.usage)? * factor)?
            }
            (_, None, None) => 0,
            (UsageKind::Tokens, _, _) | (_, Some(_), _) => return Err("invalid usage pricing"),
            (_, None, Some(price)) => unit_cost_micros(price, event.search_units)?,
        };
        let pricing_snapshot = event.usage.attach_supplier_charge(
            event.provider,
            native_pricing_snapshot(event.kind, event.prices, event.unit_price, event.now_ms)?,
        )?;
        transaction!(&self.database, event.tenant_id, async |connection| {
            self.settle_in(
                connection,
                event,
                Settlement {
                    attribution,
                    tokens,
                    search_units,
                    amount_microusd,
                    pricing_snapshot: pricing_snapshot.as_deref(),
                },
            )
            .await
        })
        .await
    }

    async fn settle_in(
        &self,
        connection: &mut Session,
        event: &UsageEvent<'_>,
        settlement: Settlement<'_>,
    ) -> Result<bool, &'static str> {
        // Shared budgets reserve even when this key has no individual quota.
        // Detect the durable hold instead of trusting the caller's legacy
        // per-key `reserved` hint.
        let reservation = Query::new(format!("SELECT key_id,tenant_id,provider,model,quota_model,reserved_tokens,reserved_microusd,state,end_user,{} FROM redrouter_usage_reservations WHERE event_id = $1", connection.dialect().json_column("tags_json")))
            .bind(event.event_id)
            .fetch_optional(connection)
            .await
            .map_err(|_| "usage reservation unavailable")?;
        let had_reservation = reservation.is_some();
        let mut quota_model = String::new();
        if let Some(reservation) = reservation {
            let text = |name| reservation.get::<String>(name).ok();
            let reserved_tokens = reservation
                .get::<i64>("reserved_tokens")
                .map_err(|_| "invalid usage reservation")?;
            let reserved_microusd = reservation
                .get::<i64>("reserved_microusd")
                .map_err(|_| "invalid usage reservation")?;
            let reserved_end_user = reservation
                .get::<Option<String>>("end_user")
                .map_err(|_| "invalid usage reservation")?;
            let reserved_tags = reservation
                .get::<String>("tags_json")
                .ok()
                .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok());
            quota_model = reservation
                .get::<String>("quota_model")
                .map_err(|_| "invalid usage reservation")?;
            if text("key_id").as_deref() != Some(event.key_id)
                || text("tenant_id").as_deref() != Some(event.tenant_id)
                || text("provider").as_deref() != Some(event.provider)
                || text("model").as_deref() != Some(event.model)
                || text("state").as_deref() != Some("dispatched")
                || reserved_end_user != settlement.attribution.end_user
                || reserved_tags.as_ref() != Some(&settlement.attribution.tags)
                || (!quota_model.is_empty()
                    && validate_route(event.provider, &quota_model).is_err())
                || reserved_tokens < 0
                || reserved_microusd < 0
            {
                return Err("invalid usage reservation");
            }
            if settlement.tokens > reserved_tokens
                || (reserved_microusd > 0 && settlement.amount_microusd > reserved_microusd)
            {
                Query::new("UPDATE redrouter_usage_reservations SET reserved_tokens = $2, reserved_microusd = $2 WHERE event_id = $1")
                    .bind(event.event_id)
                    .bind(MAX_SAFE_INTEGER)
                    .execute(connection)
                    .await
                    .map_err(|_| "usage reservation unavailable")?;
                return Err(crate::usage_store::QUARANTINE);
            }
        } else {
            let exists: i64 = Query::new(
                "SELECT COUNT(*) AS count FROM redrouter_usage_ledger WHERE event_id = $1",
            )
            .bind(event.event_id)
            .fetch_one(connection)
            .await
            .map_err(|_| "usage ledger unavailable")?
            .get("count")?;
            if exists == 1 {
                return Ok(false);
            }
            if event.reserved {
                return Err("usage reservation unavailable");
            }
        }
        let input = i64::try_from(event.usage.input).map_err(|_| "invalid token usage")?;
        let output = i64::try_from(event.usage.output).map_err(|_| "invalid token usage")?;
        let cache_read =
            i64::try_from(event.usage.cache_read).map_err(|_| "invalid token usage")?;
        let cache_creation =
            i64::try_from(event.usage.cache_creation).map_err(|_| "invalid token usage")?;
        let reasoning = i64::try_from(event.usage.reasoning).map_err(|_| "invalid token usage")?;
        let tags_json = serde_json::to_string(&settlement.attribution.tags)
            .map_err(|_| "invalid usage attribution")?;
        let red = connection.dialect() == Dialect::Red;
        let query = Query::new(format!("INSERT INTO redrouter_usage_ledger (event_id,key_id,key_name,tenant_id,provider,model,quota_model,usage_kind,search_units,tokens_input,tokens_output,tokens_cache_read,tokens_cache_creation,tokens_reasoning,amount_microusd,pricing_known,pricing_snapshot,created_at_unix_ms,end_user,tags_json,service_tier{day_column}) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,{price},$18,$19,{tags},$21{day_param})",tags=connection.dialect().json("$20"),day_column=if red {",utc_day"}else{""},day_param=if red {",$22"}else{""},price=if !red || settlement.pricing_snapshot.is_some(){connection.dialect().json("$17")}else{"$17".to_owned()}))
            .bind(event.event_id)
            .bind(event.key_id)
            .bind(event.key_name)
            .bind(event.tenant_id)
            .bind(event.provider)
            .bind(event.model)
            .bind(quota_model)
            .bind(event.kind.as_str())
            .bind(settlement.search_units)
            .bind(input)
            .bind(output)
            .bind(cache_read)
            .bind(cache_creation)
            .bind(reasoning)
            .bind(settlement.amount_microusd)
            .bind(i64::from(event.prices.is_some() || event.unit_price.is_some()))
            .bind(settlement.pricing_snapshot)
            .bind(event.now_ms)
            .bind(settlement.attribution.end_user.as_deref())
            .bind(tags_json)
            .bind(settlement.attribution.service_tier.unwrap_or("standard"));
        let query = if red {
            query.bind(event.now_ms / DAY_MS)
        } else {
            query
        };
        query
            .execute(connection)
            .await
            .map_err(|_| "cannot record usage ledger")?;
        if settlement.tokens > 0 {
            let red = connection.dialect() == Dialect::Red;
            let query = Query::new(if red {"INSERT INTO redrouter_usage_counters (id,key_id,minute_bucket,consumed_tokens,updated_at_unix_ms) VALUES ($5,$1,$2,$3,$4) ON CONFLICT (id) DO UPDATE SET consumed_tokens = redrouter_usage_counters.consumed_tokens + excluded.consumed_tokens, updated_at_unix_ms = excluded.updated_at_unix_ms"} else {"INSERT INTO redrouter_usage_counters (key_id,minute_bucket,consumed_tokens,updated_at_unix_ms) VALUES ($1,$2,$3,$4) ON CONFLICT (key_id,minute_bucket) DO UPDATE SET consumed_tokens = redrouter_usage_counters.consumed_tokens + excluded.consumed_tokens, updated_at_unix_ms = excluded.updated_at_unix_ms"})
                .bind(event.key_id)
                .bind(event.now_ms / 60_000)
                .bind(settlement.tokens)
                .bind(event.now_ms);
            let query = if red {
                query.bind(format!("{}:{}", event.key_id, event.now_ms / 60_000))
            } else {
                query
            };
            query
                .execute(connection)
                .await
                .map_err(|_| "cannot update usage counter")?;
        }
        if had_reservation {
            Query::new("DELETE FROM redrouter_usage_reservations WHERE event_id = $1")
                .bind(event.event_id)
                .execute(connection)
                .await
                .map_err(|_| "cannot settle usage reservation")?;
        }
        Ok(true)
    }
}

/// How `GET /api/admin/usage/breakdown` groups the ledger (legacy
/// `/api/usage/analytics` breakdowns by model, provider, API key and day).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Breakdown {
    Model,
    Provider,
    Key,
    Day,
}

impl Breakdown {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "model" => Some(Self::Model),
            "provider" => Some(Self::Provider),
            "key" => Some(Self::Key),
            "day" => Some(Self::Day),
            _ => None,
        }
    }
}

/// One group of the breakdown. For `day` the group is the UTC date.
#[derive(Debug, serde::Serialize, PartialEq)]
pub(crate) struct BreakdownRow {
    pub group: String,
    pub label: String,
    pub request_count: i64,
    pub priced_request_count: i64,
    pub tokens_input: i64,
    pub tokens_output: i64,
    pub tokens_cache_read: i64,
    pub tokens_cache_creation: i64,
    pub tokens_reasoning: i64,
    pub search_units: i64,
    pub amount_microusd: i64,
}

/// Most groups a breakdown returns.
const MAX_BREAKDOWN_GROUPS: i64 = 500;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

impl NativeUsage {
    /// Ledger totals per group in `[from, to)`: by spend for model, provider
    /// and key (then by requests), chronologically for days.
    pub(crate) async fn breakdown(
        &self,
        tenant_id: Option<&str>,
        key_id: Option<&str>,
        from_unix_ms: i64,
        to_unix_ms: i64,
        by: Breakdown,
    ) -> Result<Vec<BreakdownRow>, &'static str> {
        if tenant_id.is_some_and(|value| value.is_empty() || value.len() > 128)
            || key_id.is_some_and(|value| value.is_empty() || value.len() > 128)
            || !(MIN_USAGE_TIMESTAMP_MS..MAX_USAGE_TIMESTAMP_MS).contains(&from_unix_ms)
            || !(MIN_USAGE_TIMESTAMP_MS + 1..=MAX_USAGE_TIMESTAMP_MS).contains(&to_unix_ms)
            || from_unix_ms >= to_unix_ms
        {
            return Err("invalid usage report query");
        }
        let mut session = Session::read(&self.database).await?;
        let group = match by {
            Breakdown::Model => "model",
            Breakdown::Provider => "provider",
            Breakdown::Key => "key_id",
            Breakdown::Day => session.dialect().day_bucket(),
        };
        let label = if by == Breakdown::Key {
            "MAX(CASE WHEN key_name = '' THEN key_id ELSE key_name END) AS label,"
        } else {
            ""
        };
        let projection = ledger_projection(session.dialect());
        let mut rows=Query::new(format!("SELECT {group} AS bucket, {label} {projection} FROM redrouter_usage_ledger WHERE created_at_unix_ms >= "));
        rows.push_bind(from_unix_ms)
            .push(" AND created_at_unix_ms < ")
            .push_bind(to_unix_ms);
        push_usage_filters(&mut rows, tenant_id, key_id);
        rows.push(
            if by == Breakdown::Day && session.dialect() == Dialect::Red {
                " GROUP BY utc_day ORDER BY "
            } else {
                " GROUP BY bucket ORDER BY "
            },
        );
        rows.push(if by == Breakdown::Day {
            "bucket ASC"
        } else {
            "amount_microusd DESC, request_count DESC, bucket ASC"
        });
        rows.push(" LIMIT ").push_bind(MAX_BREAKDOWN_GROUPS);
        let rows = rows
            .fetch_all(&mut session)
            .await
            .map_err(|_| "usage ledger unavailable")?;
        let invalid = "invalid usage ledger";
        rows.iter()
            .map(|row| {
                let integer = |name: &str| row.get::<i64>(name).map_err(|_| invalid);
                let label = if by == Breakdown::Key {
                    row.get::<String>("label").map_err(|_| invalid)?
                } else {
                    String::new()
                };
                let group = if by == Breakdown::Day {
                    let day = session.dialect().read_day(row)?;
                    chrono::DateTime::from_timestamp_millis(day.saturating_mul(DAY_MS))
                        .ok_or(invalid)?
                        .format("%Y-%m-%d")
                        .to_string()
                } else {
                    row.get::<String>("bucket")?
                };
                Ok(BreakdownRow {
                    label: if label.is_empty() {
                        group.clone()
                    } else {
                        label
                    },
                    group,
                    request_count: integer("request_count")?,
                    priced_request_count: integer("priced_request_count")?,
                    tokens_input: integer("tokens_input")?,
                    tokens_output: integer("tokens_output")?,
                    tokens_cache_read: integer("tokens_cache_read")?,
                    tokens_cache_creation: integer("tokens_cache_creation")?,
                    tokens_reasoning: integer("tokens_reasoning")?,
                    search_units: integer("search_units")?,
                    amount_microusd: integer("amount_microusd")?,
                })
            })
            .collect()
    }
}

/// One service tier of the usage analytics (legacy `byServiceTier`).
/// The ledger amounts carry the legacy Codex tier multiplier; the standard
/// cost divides it back out.
#[derive(Debug, serde::Serialize, PartialEq)]
pub(crate) struct ServiceTierRow {
    pub service_tier: &'static str,
    pub request_count: i64,
    pub tokens_input: i64,
    pub tokens_output: i64,
    /// At the tier's rates (the ledger amounts).
    pub amount_microusd: i64,
    /// The same in dollars.
    pub cost_usd: f64,
    /// Flex only: the standard cost less the tier's.
    pub savings_usd: f64,
    /// Flex only: the tokens the discount is worth.
    pub usage_savings_tokens: f64,
}

/// One weekday of the usage analytics (legacy `weeklyPattern`): the UTC days
/// on that weekday with usage, and their requests and input plus output tokens.
#[derive(Debug, serde::Serialize, PartialEq)]
pub(crate) struct WeekdayRow {
    pub day: &'static str,
    pub active_days: i64,
    pub request_count: i64,
    pub total_tokens: i64,
}

/// The legacy `/api/usage/analytics` service tier and weekly aggregates.
#[derive(Debug, serde::Serialize, PartialEq)]
pub(crate) struct UsageAnalytics {
    pub request_count: i64,
    pub tokens_input: i64,
    pub tokens_output: i64,
    pub amount_microusd: i64,
    /// Present tiers, priority then flex then standard.
    pub by_service_tier: Vec<ServiceTierRow>,
    /// Sunday first, always seven days.
    pub weekly_pattern: Vec<WeekdayRow>,
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const SERVICE_TIERS: [&str; 3] = ["priority", "flex", "standard"];
/// Most API keys one analytics query filters on.
pub(crate) const MAX_ANALYTICS_KEYS: usize = 50;

/// Legacy `normalizeServiceTier`: fast is priority, anything but priority or
/// flex is standard.
pub(crate) fn service_tier(value: &str) -> &'static str {
    match value.trim().to_ascii_lowercase().as_str() {
        "priority" | "fast" => "priority",
        "flex" => "flex",
        _ => "standard",
    }
}

/// Legacy `getCodexFastCostMultiplier`: the price factor of a Codex tier
/// over the standard rates (flex half price, fast up to 2.5 times).
pub(crate) fn codex_tier_multiplier(provider: &str, model: &str, tier: &str) -> f64 {
    let provider = provider.trim().to_lowercase();
    let tier = tier.trim().to_lowercase();
    if provider != "codex" && provider != "cx" {
        return 1.0;
    }
    if tier == "flex" {
        return 0.5;
    }
    if tier != "priority" && tier != "fast" {
        return 1.0;
    }
    let model = model.rsplit('/').next().unwrap_or(model).to_lowercase();
    let model = [
        "-ultra", "-max", "-xhigh", "-high", "-medium", "-low", "-none",
    ]
    .iter()
    .find_map(|suffix| model.strip_suffix(suffix))
    .unwrap_or(&model)
    .to_owned();
    let compact = model.replace('-', "");
    let family = |prefix: &str, compact_prefix: &str, names: &[&str]| {
        names.iter().any(|name| {
            model == format!("{prefix}{name}") || compact == format!("{compact_prefix}{name}")
        })
    };
    if family("gpt-6-", "gpt6", &["astra", "sol", "luna"]) {
        2.5
    } else if family("gpt-5.6-", "gpt5.6", &["sol", "terra", "luna"]) {
        1.5
    } else if model == "gpt-5.5" || compact == "gpt5.5" {
        2.5
    } else if model == "gpt-5.4" || compact == "gpt5.4" {
        2.0
    } else {
        1.0
    }
}

/// The weekday (Sunday 0) of a UTC day counted from the epoch, a Thursday.
fn weekday(epoch_day: i64) -> usize {
    (epoch_day + 4).rem_euclid(7) as usize
}

impl NativeUsage {
    /// Ledger totals per service tier and per weekday in `[from, to)`, for a
    /// tenant and any of `key_ids` (every key when empty).
    pub(crate) async fn analytics(
        &self,
        tenant_id: Option<&str>,
        key_ids: &[String],
        from_unix_ms: i64,
        to_unix_ms: i64,
    ) -> Result<UsageAnalytics, &'static str> {
        if tenant_id.is_some_and(|value| value.is_empty() || value.len() > 128)
            || key_ids.len() > MAX_ANALYTICS_KEYS
            || key_ids
                .iter()
                .any(|value| value.is_empty() || value.len() > 128)
            || !(MIN_USAGE_TIMESTAMP_MS..MAX_USAGE_TIMESTAMP_MS).contains(&from_unix_ms)
            || !(MIN_USAGE_TIMESTAMP_MS + 1..=MAX_USAGE_TIMESTAMP_MS).contains(&to_unix_ms)
            || from_unix_ms >= to_unix_ms
        {
            return Err("invalid usage report query");
        }
        let mut session = Session::read(&self.database).await?;
        let invalid = "invalid usage ledger";
        let mut tiers = Query::new(format!("SELECT service_tier AS tier, LOWER(provider) AS provider, LOWER(model) AS model, COUNT(*) AS request_count, {} AS tokens_input, {} AS tokens_output, {} AS amount_microusd FROM redrouter_usage_ledger WHERE created_at_unix_ms >= ",session.dialect().sum("tokens_input"),session.dialect().sum("tokens_output"),session.dialect().sum("amount_microusd")),
        );
        push_analytics_filters(&mut tiers, from_unix_ms, to_unix_ms, tenant_id, key_ids);
        tiers.push(" GROUP BY service_tier, LOWER(provider), LOWER(model)");
        let tier_rows = tiers
            .fetch_all(&mut session)
            .await
            .map_err(|_| "usage ledger unavailable")?;
        let mut by_tier = SERVICE_TIERS.map(|tier| ServiceTierRow {
            service_tier: tier,
            request_count: 0,
            tokens_input: 0,
            tokens_output: 0,
            amount_microusd: 0,
            cost_usd: 0.0,
            savings_usd: 0.0,
            usage_savings_tokens: 0.0,
        });
        for row in &tier_rows {
            let integer = |name: &str| row.get::<i64>(name).map_err(|_| invalid);
            let text = |name: &str| row.get::<String>(name).map_err(|_| invalid);
            let tier = service_tier(&text("tier")?);
            let (provider, model) = (text("provider")?, text("model")?);
            let amount = integer("amount_microusd")?;
            let cost = amount as f64 / 1_000_000.0;
            let multiplier = codex_tier_multiplier(&provider, &model, tier);
            let standard = if multiplier > 0.0 {
                cost / multiplier
            } else {
                cost
            };
            let tokens = integer("tokens_input")?.saturating_add(integer("tokens_output")?);
            let entry = by_tier
                .iter_mut()
                .find(|entry| entry.service_tier == tier)
                .ok_or(invalid)?;
            entry.request_count = entry
                .request_count
                .saturating_add(integer("request_count")?);
            entry.tokens_input = entry.tokens_input.saturating_add(integer("tokens_input")?);
            entry.tokens_output = entry
                .tokens_output
                .saturating_add(integer("tokens_output")?);
            entry.amount_microusd = entry.amount_microusd.saturating_add(amount);
            entry.cost_usd += cost;
            if tier == "flex" {
                // Legacy computeUsageRowStandardCost and
                // computeUsageSavingsTokens: the standard tier's multiplier is 1.
                entry.savings_usd += (standard - cost).max(0.0);
                if tokens > 0 {
                    entry.usage_savings_tokens += tokens as f64 * (1.0 - multiplier).max(0.0);
                }
            }
        }
        let mut days = Query::new(format!("SELECT {day} AS bucket, COUNT(*) AS request_count, {} FROM redrouter_usage_ledger WHERE created_at_unix_ms >= ",session.dialect().token_sums(false),day=session.dialect().day_bucket()),
        );
        push_analytics_filters(&mut days, from_unix_ms, to_unix_ms, tenant_id, key_ids);
        days.push(if session.dialect() == Dialect::Red {
            " GROUP BY utc_day"
        } else {
            " GROUP BY bucket"
        });
        let day_rows = days
            .fetch_all(&mut session)
            .await
            .map_err(|_| "usage ledger unavailable")?;
        let mut weekly_pattern = WEEKDAYS.map(|day| WeekdayRow {
            day,
            active_days: 0,
            request_count: 0,
            total_tokens: 0,
        });
        for row in &day_rows {
            let integer = |name: &str| row.get::<i64>(name).map_err(|_| invalid);
            let day = session.dialect().read_day(row)?;
            let entry = &mut weekly_pattern[weekday(day)];
            entry.active_days += 1;
            entry.request_count = entry
                .request_count
                .saturating_add(integer("request_count")?);
            entry.total_tokens = entry.total_tokens.saturating_add(row.token_total(false)?);
        }
        let sum = |field: fn(&ServiceTierRow) -> i64| {
            by_tier
                .iter()
                .fold(0_i64, |total, row| total.saturating_add(field(row)))
        };
        Ok(UsageAnalytics {
            request_count: sum(|row| row.request_count),
            tokens_input: sum(|row| row.tokens_input),
            tokens_output: sum(|row| row.tokens_output),
            amount_microusd: sum(|row| row.amount_microusd),
            by_service_tier: by_tier
                .into_iter()
                .filter(|row| row.request_count > 0)
                .collect(),
            weekly_pattern: weekly_pattern.into_iter().collect(),
        })
    }
}

#[cfg(test)]
mod tier_tests {
    use super::{apply_reported_tier, codex_tier_multiplier, UsageAttribution};

    #[test]
    fn a_codex_answer_reports_its_own_tier() {
        let reported =
            |value: serde_json::Value| crate::codex_request::reported_service_tier(&value);
        let mut attribution = UsageAttribution {
            service_tier: Some("standard"),
            ..UsageAttribution::default()
        };
        apply_reported_tier(
            &mut attribution,
            "codex",
            reported(serde_json::json!({"response": {"service_tier": "Flex"}})),
        );
        assert_eq!(attribution.service_tier, Some("flex"));
        apply_reported_tier(&mut attribution, "openai", Some("priority"));
        assert_eq!(attribution.service_tier, Some("flex"));
        apply_reported_tier(
            &mut attribution,
            "codex",
            reported(serde_json::json!({"id": 1})),
        );
        assert_eq!(attribution.service_tier, Some("flex"));
        apply_reported_tier(
            &mut attribution,
            "codex",
            reported(serde_json::json!({"service_tier": "default"})),
        );
        assert_eq!(attribution.service_tier, Some("standard"));
    }

    #[test]
    fn codex_tiers_price_like_the_legacy_multiplier() {
        for (provider, model, tier, factor) in [
            ("codex", "gpt-5.5", "flex", 0.5),
            ("Codex", "gpt-5.5", " Priority ", 2.5),
            ("cx", "openai/gpt-5.5-high", "fast", 2.5),
            ("codex", "gpt-5.4", "priority", 2.0),
            ("codex", "gpt-6-sol", "priority", 2.5),
            ("codex", "gpt6luna", "priority", 2.5),
            ("codex", "gpt-5.6-terra-xhigh", "priority", 1.5),
            ("codex", "gpt-5.3", "priority", 1.0),
            ("codex", "gpt-5.5", "standard", 1.0),
            ("openai", "gpt-5.5", "flex", 1.0),
        ] {
            assert_eq!(
                codex_tier_multiplier(provider, model, tier),
                factor,
                "{provider} {model} {tier}"
            );
        }
    }
}

fn push_analytics_filters<'a>(
    query: &mut Query,
    from_unix_ms: i64,
    to_unix_ms: i64,
    tenant_id: Option<&'a str>,
    key_ids: &'a [String],
) {
    query
        .push_bind(from_unix_ms)
        .push(" AND created_at_unix_ms < ")
        .push_bind(to_unix_ms);
    push_usage_filters(query, tenant_id, None);
    if !key_ids.is_empty() {
        // Legacy `apiKeyIds`: a key's id or its name.
        query.push(" AND (");
        for (i, key) in key_ids.iter().enumerate() {
            if i > 0 {
                query.push(" OR ");
            }
            query
                .push("key_id=")
                .push_bind(key)
                .push(" OR key_name=")
                .push_bind(key);
        }
        query.push(")");
    }
}

/// One key's usage of one provider model in a window.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ModelUsage {
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) requests: i64,
    pub(crate) tokens_input: i64,
    pub(crate) tokens_output: i64,
    pub(crate) amount_microusd: i64,
}

impl NativeUsage {
    /// The key's twenty costliest provider models in `[from, to)` (legacy
    /// `getKeyLedgerUsage` `by_model`, for the MCP `get_usage` tool).
    pub(crate) async fn key_usage_by_model(
        &self,
        tenant_id: &str,
        key_id: &str,
        from_unix_ms: i64,
        to_unix_ms: i64,
    ) -> Result<Vec<ModelUsage>, &'static str> {
        if from_unix_ms >= to_unix_ms {
            return Err("invalid usage report query");
        }
        let mut session = Session::read(&self.database).await?;
        let rows = Query::new(format!("SELECT provider, model, COUNT(*) AS request_count, {} AS input_tokens, {} AS output_tokens, {} AS cost_microusd FROM redrouter_usage_ledger WHERE tenant_id = $1 AND key_id = $2 AND created_at_unix_ms >= $3 AND created_at_unix_ms < $4 GROUP BY provider, model ORDER BY cost_microusd DESC, request_count DESC, provider ASC, model ASC LIMIT 20",session.dialect().sum("tokens_input"),session.dialect().sum("tokens_output"),session.dialect().sum("amount_microusd")))
            .bind(tenant_id)
            .bind(key_id)
            .bind(from_unix_ms)
            .bind(to_unix_ms)
            .fetch_all(&mut session)
            .await
            .map_err(|_| "usage ledger unavailable")?;
        rows.iter()
            .map(|row| {
                let integer = |name: &str| row.get::<i64>(name).map_err(|_| "invalid usage ledger");
                Ok(ModelUsage {
                    provider: row
                        .get::<String>("provider")
                        .map_err(|_| "invalid usage ledger")?,
                    model: row
                        .get::<String>("model")
                        .map_err(|_| "invalid usage ledger")?,
                    requests: integer("request_count")?,
                    tokens_input: integer("input_tokens")?,
                    tokens_output: integer("output_tokens")?,
                    amount_microusd: integer("cost_microusd")?,
                })
            })
            .collect()
    }
}

fn push_usage_filters<'a>(query: &mut Query, tenant_id: Option<&'a str>, key_id: Option<&'a str>) {
    if let Some(tenant_id) = tenant_id {
        query.push(" AND tenant_id = ").push_bind(tenant_id);
    }
    if let Some(key_id) = key_id {
        query.push(" AND key_id = ").push_bind(key_id);
    }
}

fn encode_cursor(entry: &UsageLedgerEntry) -> Result<String, &'static str> {
    if entry.event_id.is_empty() || entry.event_id.len() > 128 {
        return Err("invalid usage ledger");
    }
    Ok(format!(
        "{}.{}",
        entry.created_at_unix_ms,
        URL_SAFE_NO_PAD.encode(entry.event_id.as_bytes())
    ))
}

fn decode_cursor(value: Option<&str>) -> Result<Option<(i64, String)>, &'static str> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_empty() || value.len() > 256 {
        return Err("invalid usage report query");
    }
    let (timestamp, event_id) = value.split_once('.').ok_or("invalid usage report query")?;
    let timestamp = timestamp
        .parse::<i64>()
        .map_err(|_| "invalid usage report query")?;
    let event_id = URL_SAFE_NO_PAD
        .decode(event_id)
        .map_err(|_| "invalid usage report query")?;
    let event_id = String::from_utf8(event_id).map_err(|_| "invalid usage report query")?;
    if event_id.is_empty() || event_id.len() > 128 {
        return Err("invalid usage report query");
    }
    Ok(Some((timestamp, event_id)))
}

fn validate_identity(event_id: &str, key_id: &str, tenant_id: &str) -> Result<(), &'static str> {
    if event_id.is_empty()
        || event_id.len() > 128
        || key_id.is_empty()
        || key_id.len() > 128
        || tenant_id.is_empty()
        || tenant_id.len() > 128
    {
        return Err("invalid usage identity");
    }
    Ok(())
}

fn validate_route(provider: &str, model: &str) -> Result<(), &'static str> {
    if provider.is_empty() || provider.len() > 128 || model.is_empty() || model.len() > 256 {
        return Err("invalid usage route");
    }
    Ok(())
}

fn boundaries(now_ms: i64) -> Result<(i64, i64), &'static str> {
    let now = OffsetDateTime::from_unix_timestamp_nanos(now_ms as i128 * 1_000_000)
        .map_err(|_| "invalid usage timestamp")?;
    let day = now
        .date()
        .with_hms(0, 0, 0)
        .map_err(|_| "invalid usage timestamp")?
        .assume_utc()
        .unix_timestamp_nanos()
        / 1_000_000;
    let month = now
        .replace_day(1)
        .map_err(|_| "invalid usage timestamp")?
        .date()
        .with_hms(0, 0, 0)
        .map_err(|_| "invalid usage timestamp")?
        .assume_utc()
        .unix_timestamp_nanos()
        / 1_000_000;
    Ok((
        i64::try_from(day).map_err(|_| "invalid usage timestamp")?,
        i64::try_from(month).map_err(|_| "invalid usage timestamp")?,
    ))
}

pub(crate) fn model_window_start(
    now_ms: i64,
    interval: &str,
    reset_minutes: i64,
) -> Result<i64, &'static str> {
    if !(0..1440).contains(&reset_minutes) {
        return Err("invalid model quota reset");
    }
    let now = OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms) * 1_000_000)
        .map_err(|_| "invalid model quota timestamp")?;
    let reset = time::Time::from_hms((reset_minutes / 60) as u8, (reset_minutes % 60) as u8, 0)
        .map_err(|_| "invalid model quota reset")?;
    let today = now.date();
    let date = match interval {
        "daily" => today,
        "weekly" => today
            .checked_sub(time::Duration::days(i64::from(
                today.weekday().number_days_from_monday(),
            )))
            .ok_or("invalid model quota timestamp")?,
        "monthly" => time::Date::from_calendar_date(today.year(), today.month(), 1)
            .map_err(|_| "invalid model quota timestamp")?,
        _ => return Err("invalid model quota interval"),
    };
    let candidate = date.with_time(reset).assume_utc();
    let start = if candidate <= now {
        candidate
    } else {
        let prior = match interval {
            "daily" => date.checked_sub(time::Duration::days(1)),
            "weekly" => date.checked_sub(time::Duration::days(7)),
            "monthly" => date
                .previous_day()
                .and_then(|day| time::Date::from_calendar_date(day.year(), day.month(), 1).ok()),
            _ => None,
        }
        .ok_or("invalid model quota timestamp")?;
        prior.with_time(reset).assume_utc()
    };
    i64::try_from(start.unix_timestamp_nanos() / 1_000_000)
        .map_err(|_| "invalid model quota timestamp")
}

fn usd_to_micros(usd: f64) -> Result<i64, &'static str> {
    let micros = usd * 1_000_000.0;
    if !micros.is_finite() || micros < 0.0 || micros > MAX_SAFE_INTEGER as f64 {
        return Err("invalid usage cost");
    }
    Ok(micros.ceil() as i64)
}

fn native_pricing_snapshot(
    kind: UsageKind,
    prices: Option<&TokenPrices>,
    unit_price: Option<&UnitPrice>,
    captured_at_unix_ms: i64,
) -> Result<Option<String>, &'static str> {
    if !(MIN_USAGE_TIMESTAMP_MS..MAX_USAGE_TIMESTAMP_MS).contains(&captured_at_unix_ms) {
        return Err("invalid usage price snapshot");
    }
    let snapshot = match (kind, prices, unit_price) {
        (UsageKind::Tokens, Some(prices), None) => {
            if [
                prices.input,
                prices.output,
                prices.cache_read,
                prices.cache_creation,
                prices.reasoning,
            ]
            .into_iter()
            .any(|price| !price.is_finite() || price < 0.0)
            {
                return Err("invalid usage price snapshot");
            }
            serde_json::json!({
                "currency": "USD",
                "unit": "million-tokens",
                "source": prices.source,
                "capturedAtUnixMs": captured_at_unix_ms,
                "input": prices.input,
                "output": prices.output,
                "cacheRead": prices.cache_read,
                "cacheWrite": prices.cache_creation,
                "reasoning": prices.reasoning,
            })
        }
        (UsageKind::Rerank, None, Some(price)) => {
            if !price.per_unit.is_finite() || price.per_unit < 0.0 {
                return Err("invalid usage price snapshot");
            }
            serde_json::json!({
                "currency": "USD",
                "unit": "search-unit",
                "source": price.source,
                "capturedAtUnixMs": captured_at_unix_ms,
                "searchUnit": price.per_unit,
            })
        }
        (UsageKind::Tokens, _, Some(_)) | (_, Some(_), Some(_)) => {
            return Err("invalid usage price snapshot")
        }
        (kind, None, Some(price)) => {
            if !price.per_unit.is_finite() || price.per_unit < 0.0 {
                return Err("invalid usage price snapshot");
            }
            serde_json::json!({
                "currency": "USD",
                "unit": kind.unit(),
                "source": price.source,
                "capturedAtUnixMs": captured_at_unix_ms,
                "perUnit": price.per_unit,
            })
        }
        (_, None, None) => return Ok(None),
        (_, Some(_), None) => return Err("invalid usage price snapshot"),
    };
    serde_json::to_string(&snapshot)
        .map(Some)
        .map_err(|_| "invalid usage price snapshot")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Backend, Database};
    use tempfile::TempDir;
    use url::Url;

    fn sqlite_url(folder: &TempDir) -> String {
        let file = Url::from_file_path(folder.path().join("native-usage.sqlite")).unwrap();
        format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1))
    }

    fn quota() -> NativeQuota {
        NativeQuota {
            max_tokens_per_minute: 100,
            max_tokens_per_day: 1_000,
            max_monthly_microusd: 1_000_000,
            reservation_tokens: 60,
            reservation_microusd: 100_000,
        }
    }

    #[test]
    fn model_windows_follow_utc_reset_boundaries() {
        use time::format_description::well_known::Rfc3339;
        let ms = |value: &str| {
            OffsetDateTime::parse(value, &Rfc3339)
                .unwrap()
                .unix_timestamp()
                * 1000
        };
        assert_eq!(
            model_window_start(ms("2024-03-01T01:00:00Z"), "monthly", 120).unwrap(),
            ms("2024-02-01T02:00:00Z")
        );
        assert_eq!(
            model_window_start(ms("2024-03-04T01:00:00Z"), "weekly", 120).unwrap(),
            ms("2024-02-26T02:00:00Z")
        );
        assert_eq!(
            model_window_start(ms("2024-03-04T02:00:00Z"), "daily", 120).unwrap(),
            ms("2024-03-04T02:00:00Z")
        );
        assert!(model_window_start(ms("2024-03-04T02:00:00Z"), "hourly", 0).is_err());
    }

    /// Run against a disposable native server with two independent database pools.
    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL or RedDB server"]
    async fn remote_usage_contract() {
        let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
            Ok(url) => (Backend::Postgres, url),
            Err(_) => (
                Backend::ReddbRemote,
                std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide a remote test database"),
            ),
        };
        assert_eq!(
            std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
            Ok("1")
        );
        let first = Arc::new(Database::connect(backend, &url).await.unwrap());
        let second = Arc::new(Database::connect(backend, &url).await.unwrap());
        let a = NativeUsage::new(first.clone()).unwrap();
        let b = NativeUsage::new(second.clone()).unwrap();
        let acquired = Arc::new(tokio::sync::Notify::new());
        let cancel_db = first.clone();
        let signal = acquired.clone();
        let waiting = tokio::spawn(async move {
            transaction!(&cancel_db, "cancelled-request", async |_connection| {
                signal.notify_one();
                std::future::pending::<Result<(), &'static str>>().await
            })
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), acquired.notified())
            .await
            .unwrap();
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        transaction!(&second, "cancelled-request", async |_connection| { Ok(()) })
            .await
            .unwrap();
        let now = 1_700_000_000_000i64;
        let attr = UsageAttribution {
            end_user: Some("customer/42".into()),
            tags: vec!["batch".into()],
            service_tier: None,
        };
        let bounds = NativeQuota {
            max_tokens_per_minute: 60,
            max_tokens_per_day: 60,
            max_monthly_microusd: 40,
            reservation_tokens: 60,
            reservation_microusd: 40,
        };
        let reservation = Reservation {
            event_id: "remote-one",
            key_id: "remote-key",
            tenant_id: "remote-tenant",
            provider: "openai",
            model: "gpt",
            quota: bounds,
            reserved_tokens: 60,
            reserved_microusd: 40,
            now_ms: now,
        };
        let other = Reservation {
            event_id: "remote-two",
            ..reservation
        };
        let (one, two) = tokio::join!(
            a.reserve_attributed(&reservation, &attr),
            b.reserve_attributed(&other, &attr)
        );
        let (one, two) = (one.unwrap(), two.unwrap());
        assert_ne!(one, two);
        let event_id = if one {
            reservation.event_id
        } else {
            other.event_id
        };
        let tokens = ChatUsage {
            supplier_charge: None,
            input: 10,
            output: 5,
            cache_read: 0,
            cache_creation: 0,
            reasoning: 0,
        };
        let prices = TokenPrices {
            source: "models.dev",
            input: 2.0,
            output: 4.0,
            cache_read: 1.0,
            cache_creation: 2.0,
            reasoning: 4.0,
        };
        let event = UsageEvent {
            event_id,
            key_id: reservation.key_id,
            key_name: "Test key",
            tenant_id: reservation.tenant_id,
            provider: "openai",
            model: "gpt",
            usage: &tokens,
            prices: Some(&prices),
            kind: UsageKind::Tokens,
            search_units: 0,
            unit_price: None,
            now_ms: now + 1,
            reserved: true,
        };
        assert!(a.settle_attributed(&event, &attr).await.unwrap());
        assert!(!b.settle_attributed(&event, &attr).await.unwrap());
        first.close().await.unwrap();
        second.close().await.unwrap();
        let db = Arc::new(Database::connect(backend, &url).await.unwrap());
        let reopened = NativeUsage::new(db).unwrap();
        let report = reopened
            .report(
                Some(reservation.tenant_id),
                Some(reservation.key_id),
                now,
                now + 100,
                10,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            (
                report.request_count,
                report.pending_request_count,
                report.tokens_input,
                report.tokens_output,
                report.amount_microusd
            ),
            (1, 0, 10, 5, 40)
        );
        assert_eq!(
            report.entries[0].pricing_snapshot.as_ref().unwrap()["input"],
            2.0
        );
        let excluded = reopened
            .report(Some("other-tenant"), None, now, now + 100, 10, None)
            .await
            .unwrap();
        assert_eq!(excluded.request_count, 0);
        let next = Reservation {
            event_id: "third",
            ..reservation
        };
        assert!(!reopened.reserve_attributed(&next, &attr).await.unwrap());
        let spend_only = Reservation {
            quota: NativeQuota {
                max_tokens_per_minute: 0,
                max_tokens_per_day: 0,
                ..bounds
            },
            ..next
        };
        assert!(!reopened
            .reserve_attributed(&spend_only, &attr)
            .await
            .unwrap());
        for (minute, day) in [(60, 0), (0, 60)] {
            let tokens_only = Reservation {
                quota: NativeQuota {
                    max_tokens_per_minute: minute,
                    max_tokens_per_day: day,
                    max_monthly_microusd: 0,
                    ..bounds
                },
                ..next
            };
            assert!(!reopened
                .reserve_attributed(&tokens_only, &attr)
                .await
                .unwrap());
        }
        assert_eq!(
            reopened
                .key_spend_since(reservation.key_id, now)
                .await
                .unwrap()
                .microusd,
            40
        );
        for group in [
            Breakdown::Provider,
            Breakdown::Model,
            Breakdown::Day,
            Breakdown::Key,
        ] {
            let rows = reopened
                .breakdown(Some(reservation.tenant_id), None, now, now + 100, group)
                .await
                .unwrap();
            assert_eq!((rows.len(), rows[0].amount_microusd), (1, 40));
        }
        reopened
            .analytics(
                Some(reservation.tenant_id),
                &[reservation.key_id.into()],
                now,
                now + 100,
            )
            .await
            .unwrap();
        assert_eq!(
            reopened
                .key_usage_by_model(reservation.tenant_id, reservation.key_id, now, now + 100)
                .await
                .unwrap()
                .len(),
            1
        );
        let scoped = crate::shared_budget::BudgetInput {
            tenant_id: None,
            name: "Batch".into(),
            max_spend_usd: 0.000050,
            reservation_spend_usd: 0.000020,
            soft_spend_usd: Some(0.000035),
            duration: "total".into(),
            enabled: true,
            key_ids: vec![],
            tags: vec!["batch".into()],
            users: vec![],
        };
        let view = crate::shared_budget::upsert(
            &reopened.database,
            "remote-budget",
            reservation.tenant_id,
            scoped,
            1,
        )
        .await
        .unwrap();
        assert_eq!(view.spent_usd, 0.000040);
        let shared = Reservation {
            event_id: "shared-next",
            key_id: "another-key",
            quota: NativeQuota {
                max_tokens_per_minute: 0,
                max_tokens_per_day: 0,
                max_monthly_microusd: 0,
                reservation_tokens: 0,
                reservation_microusd: 0,
            },
            reserved_tokens: 0,
            reserved_microusd: 0,
            ..next
        };
        assert!(!reopened.reserve_attributed(&shared, &attr).await.unwrap());
        let alerts = crate::shared_budget::crossed_soft_thresholds(
            &reopened.database,
            reservation.tenant_id,
            reservation.key_id,
            &attr,
            now + 10,
        )
        .await
        .unwrap();
        assert_eq!(alerts.len(), 1);
        assert!(crate::shared_budget::crossed_soft_thresholds(
            &reopened.database,
            reservation.tenant_id,
            reservation.key_id,
            &attr,
            now + 10
        )
        .await
        .unwrap()
        .is_empty());
        let unpriced = UsageEvent {
            event_id: "remote-unpriced",
            key_id: "no-limit",
            tenant_id: "other-tenant",
            reserved: false,
            prices: None,
            ..event
        };
        assert!(reopened
            .settle_attributed(&unpriced, &UsageAttribution::default())
            .await
            .unwrap());
        let spent = reopened.key_spend_since("no-limit", now).await.unwrap();
        assert!(spent.unpriced);
        assert_eq!(spent.microusd, 0);
        let unpriced_report = reopened
            .report(Some("other-tenant"), None, now, now + 100, 1, None)
            .await
            .unwrap();
        assert_eq!(
            (
                unpriced_report.request_count,
                unpriced_report.priced_request_count
            ),
            (1, 0)
        );
        assert!(unpriced_report.entries[0].pricing_snapshot.is_none());
        let short = Reservation {
            event_id: "remote-overrun",
            key_id: "short",
            tenant_id: "other-tenant",
            quota: NativeQuota {
                max_tokens_per_minute: 10,
                max_tokens_per_day: 10,
                max_monthly_microusd: 0,
                reservation_tokens: 10,
                reservation_microusd: 0,
            },
            reserved_tokens: 10,
            reserved_microusd: 0,
            ..reservation
        };
        assert!(reopened.reserve(&short).await.unwrap());
        let over = UsageEvent {
            event_id: short.event_id,
            key_id: short.key_id,
            tenant_id: short.tenant_id,
            reserved: true,
            ..unpriced
        };
        assert_eq!(
            reopened.settle(&over).await,
            Err(crate::usage_store::QUARANTINE)
        );
        let next_short = Reservation {
            event_id: "remote-after-overrun",
            ..short
        };
        assert!(!reopened.reserve(&next_short).await.unwrap());
        let holds = reopened
            .report(
                Some(short.tenant_id),
                Some(short.key_id),
                now,
                now + 100,
                1,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            (
                holds.request_count,
                holds.pending_request_count,
                holds.pending_reserved_tokens
            ),
            (0, 1, MAX_SAFE_INTEGER)
        );
        assert!(reopened
            .admit_request("remote-rate", 1, 1, now)
            .await
            .unwrap());
        assert!(!reopened
            .admit_request("remote-rate", 1, 1, now)
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn model_limit_serializes_reservations_across_instances() {
        let folder = TempDir::new().unwrap();
        let url = sqlite_url(&folder);
        let first = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        sqlx::query("INSERT INTO redrouter_client_model_token_limits VALUES ('key','limited','daily',0,100)")
            .execute(first.sql_pool().unwrap()).await.unwrap();
        let second = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        let one = NativeUsage::new(first.clone()).unwrap();
        let two = NativeUsage::new(second).unwrap();
        let global = NativeQuota {
            max_tokens_per_minute: 1000,
            max_tokens_per_day: 1000,
            max_monthly_microusd: 0,
            reservation_tokens: 60,
            reservation_microusd: 0,
        };
        let reservation = Reservation {
            event_id: "one",
            key_id: "key",
            tenant_id: "tenant",
            provider: "openai",
            model: "limited",
            quota: global,
            reserved_tokens: 60,
            reserved_microusd: 0,
            now_ms: 1_700_000_000_000,
        };
        let other = Reservation {
            event_id: "two",
            ..reservation
        };
        let (a, b) = tokio::join!(one.reserve(&reservation), two.reserve(&other));
        assert_ne!(a.unwrap(), b.unwrap());
        let different = Reservation {
            event_id: "different",
            model: "another-model",
            ..reservation
        };
        assert!(one.reserve(&different).await.unwrap());
    }

    #[tokio::test]
    async fn public_alias_quota_survives_resolution_and_settlement() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let pool = database.sql_pool().unwrap();
        sqlx::query("INSERT INTO redrouter_client_model_token_limits VALUES ('key','public-fast','daily',0,100)")
            .execute(pool)
            .await
            .unwrap();
        let usage = NativeUsage::new(database.clone()).unwrap();
        let quota = NativeQuota {
            max_tokens_per_minute: 1_000,
            max_tokens_per_day: 1_000,
            max_monthly_microusd: 0,
            reservation_tokens: 60,
            reservation_microusd: 0,
        };
        let first = Reservation {
            event_id: "alias-one",
            key_id: "key",
            tenant_id: "tenant",
            provider: "openai",
            model: "gpt-5.1",
            quota,
            reserved_tokens: 60,
            reserved_microusd: 0,
            now_ms: 1_700_000_000_000,
        };
        assert!(
            usage
                .reserve_attributed_for_model(
                    &first,
                    &UsageAttribution::default(),
                    Some("public-fast"),
                )
                .await
                .unwrap()
        );
        let competing = Reservation {
            event_id: "alias-two",
            key_id: "key",
            tenant_id: "tenant",
            provider: "openai",
            model: "claude-sonnet-4.5",
            quota,
            reserved_tokens: 60,
            reserved_microusd: 0,
            now_ms: 1_700_000_000_000,
        };
        assert!(!usage
            .reserve_attributed_for_model(
                &competing,
                &UsageAttribution::default(),
                Some("public-fast"),
            )
            .await
            .unwrap());

        let tokens = ChatUsage {
            supplier_charge: None,
            input: 50,
            output: 0,
            reasoning: 0,
            cache_read: 0,
            cache_creation: 0,
        };
        assert!(usage
            .settle(&UsageEvent {
                event_id: first.event_id,
                key_id: first.key_id,
                key_name: "Alias client",
                tenant_id: first.tenant_id,
                provider: first.provider,
                model: first.model,
                usage: &tokens,
                prices: None,
                kind: UsageKind::Tokens,
                search_units: 0,
                unit_price: None,
                now_ms: first.now_ms,
                reserved: true,
            })
            .await
            .unwrap());
        let stored: (String, String) = sqlx::query_as(
            "SELECT model,quota_model FROM redrouter_usage_ledger WHERE event_id='alias-one'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(stored, ("gpt-5.1".to_owned(), "public-fast".to_owned()));
        assert!(!usage
            .reserve_attributed_for_model(
                &competing,
                &UsageAttribution::default(),
                Some("public-fast"),
            )
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn model_quota_combines_public_and_actual_names_across_proxies() {
        let folder = TempDir::new().unwrap();
        let url = sqlite_url(&folder);
        let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        let pool = database.sql_pool().unwrap();
        sqlx::query(
            "INSERT INTO redrouter_client_model_token_limits VALUES ('key','shared','daily',0,100)",
        )
        .execute(pool)
        .await
        .unwrap();
        let first = NativeUsage::new(database.clone()).unwrap();
        let second = NativeUsage::new(Arc::new(
            Database::connect(Backend::Sqlite, &url).await.unwrap(),
        ))
        .unwrap();
        let quota = NativeQuota {
            max_tokens_per_minute: 1_000,
            max_tokens_per_day: 1_000,
            max_monthly_microusd: 0,
            reservation_tokens: 60,
            reservation_microusd: 0,
        };
        let direct = Reservation {
            event_id: "direct",
            key_id: "key",
            tenant_id: "tenant",
            provider: "openai",
            model: "shared",
            quota,
            reserved_tokens: 60,
            reserved_microusd: 0,
            now_ms: 1_700_000_000_000,
        };
        let alias = Reservation {
            event_id: "alias",
            model: "upstream",
            ..direct
        };
        let attribution = UsageAttribution::default();
        assert!(first
            .reserve_attributed(&direct, &attribution)
            .await
            .unwrap());
        assert!(!second
            .reserve_attributed_for_model(&alias, &attribution, Some("shared"))
            .await
            .unwrap());
        let tokens = ChatUsage {
            supplier_charge: None,
            input: 50,
            output: 0,
            reasoning: 0,
            cache_read: 0,
            cache_creation: 0,
        };
        first
            .settle(&UsageEvent {
                event_id: direct.event_id,
                key_id: direct.key_id,
                key_name: "client",
                tenant_id: direct.tenant_id,
                provider: direct.provider,
                model: direct.model,
                usage: &tokens,
                prices: None,
                kind: UsageKind::Tokens,
                search_units: 0,
                unit_price: None,
                now_ms: direct.now_ms,
                reserved: true,
            })
            .await
            .unwrap();
        assert!(!second
            .reserve_attributed_for_model(&alias, &attribution, Some("shared"))
            .await
            .unwrap());

        // Reverse direction with a separate key: an alias hold and its settled
        // usage must constrain a later request to the identically named model.
        let alias_first = Reservation {
            event_id: "alias-first",
            key_id: "other",
            ..alias
        };
        let direct_next = Reservation {
            event_id: "direct-next",
            key_id: "other",
            ..direct
        };
        sqlx::query("INSERT INTO redrouter_client_model_token_limits VALUES ('other','shared','daily',0,100)").execute(pool).await.unwrap();
        assert!(second
            .reserve_attributed_for_model(&alias_first, &attribution, Some("shared"))
            .await
            .unwrap());
        assert!(!first
            .reserve_attributed(&direct_next, &attribution)
            .await
            .unwrap());
        second
            .settle(&UsageEvent {
                event_id: alias_first.event_id,
                key_id: alias_first.key_id,
                key_name: "client",
                tenant_id: alias_first.tenant_id,
                provider: alias_first.provider,
                model: alias_first.model,
                usage: &tokens,
                prices: None,
                kind: UsageKind::Tokens,
                search_units: 0,
                unit_price: None,
                now_ms: alias_first.now_ms,
                reserved: true,
            })
            .await
            .unwrap();
        assert!(!first
            .reserve_attributed(&direct_next, &attribution)
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn migrated_baseline_and_pending_reservations_reduce_available_quota() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let pool = database.sql_pool().unwrap();
        let now = 1_700_000_000_000;
        let (day, month) = boundaries(now).unwrap();
        sqlx::query(
            "INSERT INTO redrouter_legacy_quota_baselines VALUES ('key','tenant',$1,900,$2,800000)",
        )
        .bind(day)
        .bind(month)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO redrouter_usage_reservations (event_id,key_id,tenant_id,provider,model,reserved_tokens,reserved_microusd,created_at_unix_ms,state) VALUES ('old','key','tenant','legacy','unknown',50,150000,$1,'dispatched')")
            .bind(now).execute(pool).await.unwrap();
        let usage = NativeUsage::new(database).unwrap();
        let reservation = Reservation {
            event_id: "new",
            key_id: "key",
            tenant_id: "tenant",
            provider: "openai",
            model: "gpt",
            quota: NativeQuota {
                max_tokens_per_minute: 0,
                max_monthly_microusd: 0,
                reservation_microusd: 0,
                ..quota()
            },
            reserved_tokens: 60,
            reserved_microusd: 0,
            now_ms: now,
        };
        assert!(!usage.reserve(&reservation).await.unwrap());
        let monthly = Reservation {
            event_id: "monthly",
            quota: NativeQuota {
                max_tokens_per_minute: 0,
                max_tokens_per_day: 0,
                ..quota()
            },
            reserved_microusd: 100_000,
            ..reservation
        };
        assert!(!usage.reserve(&monthly).await.unwrap());
        let other = Reservation {
            tenant_id: "other",
            ..monthly
        };
        assert!(usage.reserve(&other).await.is_err());
        let next_day = day + 86_400_000;
        let expired = Reservation {
            event_id: "next",
            key_id: "key",
            tenant_id: "tenant",
            provider: "openai",
            model: "gpt",
            quota: NativeQuota {
                max_tokens_per_minute: 0,
                max_monthly_microusd: 0,
                reservation_microusd: 0,
                ..quota()
            },
            reserved_tokens: 60,
            reserved_microusd: 0,
            now_ms: next_day,
        };
        assert!(
            usage.reserve(&expired).await.unwrap(),
            "the daily baseline must expire but the existing hold remains"
        );
    }

    #[tokio::test]
    async fn daily_quota_does_not_count_reasoning_twice() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let pool = database.sql_pool().unwrap();
        let now = 1_700_000_000_000;
        sqlx::query("INSERT INTO redrouter_usage_ledger (event_id,key_id,key_name,tenant_id,provider,model,tokens_input,tokens_output,tokens_cache_read,tokens_cache_creation,tokens_reasoning,amount_microusd,pricing_known,pricing_snapshot,created_at_unix_ms) VALUES ('old','key','Key','tenant','openai','gpt',10,10,0,0,10,0,0,NULL,$1)")
            .bind(now).execute(pool).await.unwrap();
        let usage = NativeUsage::new(database).unwrap();
        let quota = NativeQuota {
            max_tokens_per_minute: 0,
            max_tokens_per_day: 30,
            max_monthly_microusd: 0,
            reservation_tokens: 10,
            reservation_microusd: 0,
        };
        assert!(usage
            .reserve(&Reservation {
                event_id: "new",
                key_id: "key",
                tenant_id: "tenant",
                provider: "openai",
                model: "gpt",
                quota,
                reserved_tokens: 10,
                reserved_microusd: 0,
                now_ms: now
            })
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn concurrent_reservations_cannot_oversubscribe_a_key() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let usage = NativeUsage::new(database).unwrap();
        let tasks = (0..16)
            .map(|index| {
                let usage = usage.clone();
                tokio::spawn(async move {
                    let event_id = format!("event-{index}");
                    usage
                        .reserve(&Reservation {
                            event_id: &event_id,
                            key_id: "key",
                            tenant_id: "tenant",
                            provider: "openai",
                            model: "gpt-4.1",
                            quota: quota(),
                            reserved_tokens: 60,
                            reserved_microusd: 100_000,
                            now_ms: 1_700_000_000_000,
                        })
                        .await
                        .unwrap()
                })
            })
            .collect::<Vec<_>>();
        let mut admitted = 0;
        for task in tasks {
            admitted += usize::from(task.await.unwrap());
        }
        assert_eq!(admitted, 1);
    }

    #[tokio::test]
    async fn independent_proxies_share_atomic_request_rate_limits() {
        let folder = TempDir::new().unwrap();
        let url = sqlite_url(&folder);
        let first = NativeUsage::new(Arc::new(
            Database::connect(Backend::Sqlite, &url).await.unwrap(),
        ))
        .unwrap();
        let second = NativeUsage::new(Arc::new(
            Database::connect(Backend::Sqlite, &url).await.unwrap(),
        ))
        .unwrap();
        let tasks = (0..16)
            .map(|index| {
                let usage = if index % 2 == 0 {
                    first.clone()
                } else {
                    second.clone()
                };
                tokio::spawn(async move {
                    usage
                        .admit_request("shared-key", 4, 0, 1_700_000_030_000)
                        .await
                        .unwrap()
                })
            })
            .collect::<Vec<_>>();
        let mut admitted = 0;
        for task in tasks {
            admitted += usize::from(task.await.unwrap());
        }
        assert_eq!(admitted, 4);
    }

    #[tokio::test]
    async fn request_rate_limits_enforce_minute_and_day_windows() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let usage = NativeUsage::new(database).unwrap();
        let now = 1_700_000_030_000;
        assert!(usage.admit_request("minute-key", 2, 0, now).await.unwrap());
        assert!(usage.admit_request("minute-key", 2, 0, now).await.unwrap());
        assert!(!usage.admit_request("minute-key", 2, 0, now).await.unwrap());

        assert!(usage.admit_request("day-key", 0, 2, now).await.unwrap());
        assert!(usage.admit_request("day-key", 0, 2, now).await.unwrap());
        assert!(!usage.admit_request("day-key", 0, 2, now).await.unwrap());
    }

    #[tokio::test]
    async fn maintenance_prunes_only_expired_operational_counters_in_batches() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let usage = NativeUsage::new(database.clone()).unwrap();
        let now = 1_700_000_030_000_i64;
        let minute = now / 60_000;
        let day = now / 86_400_000;
        for bucket in [minute, minute - 1, minute - 2, minute - 3, minute - 4] {
            sqlx::query("INSERT INTO redrouter_usage_counters (key_id,minute_bucket,consumed_tokens,updated_at_unix_ms) VALUES ('key',$1,1,$2)")
                .bind(bucket)
                .bind(now)
                .execute(database.sql_pool().unwrap())
                .await
                .unwrap();
        }
        for (window, bucket) in [
            (60_i64, minute),
            (60, minute - 1),
            (60, minute - 2),
            (86_400, day),
            (86_400, day - 1),
            (86_400, day - 2),
            (1, 0),
        ] {
            sqlx::query("INSERT INTO redrouter_request_rate_counters (key_id,window_seconds,bucket_index,consumed_requests,updated_at_unix_ms) VALUES ('key',$1,$2,1,$3)")
                .bind(window)
                .bind(bucket)
                .bind(now)
                .execute(database.sql_pool().unwrap())
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO redrouter_usage_ledger (event_id,key_id,key_name,tenant_id,provider,model,tokens_input,tokens_output,tokens_cache_read,tokens_cache_creation,tokens_reasoning,amount_microusd,pricing_known,pricing_snapshot,created_at_unix_ms) VALUES ('historical','key','Key','red','openai','gpt',1,1,0,0,0,0,0,NULL,$1)")
            .bind(now - 10 * 86_400_000)
            .execute(database.sql_pool().unwrap())
            .await
            .unwrap();
        sqlx::query("INSERT INTO redrouter_usage_reservations (event_id,key_id,tenant_id,provider,model,reserved_tokens,reserved_microusd,created_at_unix_ms,state) VALUES ('uncertain','key','red','openai','gpt',10,0,$1,'dispatched')")
            .bind(now - 10 * 86_400_000)
            .execute(database.sql_pool().unwrap())
            .await
            .unwrap();

        let first = usage.prune_operational_state(now, 2).await.unwrap();
        assert_eq!(first.usage_counters_deleted, 2);
        assert_eq!(first.request_counters_deleted, 2);
        assert!(first.has_more);
        let second = usage.prune_operational_state(now, 2).await.unwrap();
        assert_eq!(second.usage_counters_deleted, 1);
        assert_eq!(second.request_counters_deleted, 1);
        assert!(!second.has_more);

        let usage_buckets: Vec<i64> = sqlx::query_scalar(
            "SELECT minute_bucket FROM redrouter_usage_counters ORDER BY minute_bucket",
        )
        .fetch_all(database.sql_pool().unwrap())
        .await
        .unwrap();
        assert_eq!(usage_buckets, vec![minute - 1, minute]);
        let request_rows: Vec<(i64, i64)> = sqlx::query_as("SELECT window_seconds,bucket_index FROM redrouter_request_rate_counters ORDER BY window_seconds,bucket_index")
            .fetch_all(database.sql_pool().unwrap())
            .await
            .unwrap();
        assert_eq!(
            request_rows,
            vec![
                (60, minute - 1),
                (60, minute),
                (86_400, day - 1),
                (86_400, day)
            ]
        );
        let ledger_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_usage_ledger")
            .fetch_one(database.sql_pool().unwrap())
            .await
            .unwrap();
        let reservations: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_usage_reservations")
                .fetch_one(database.sql_pool().unwrap())
                .await
                .unwrap();
        assert_eq!((ledger_rows, reservations), (1, 1));
    }

    #[tokio::test]
    async fn rerank_reservations_do_not_consume_token_headroom() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let usage = NativeUsage::new(database).unwrap();
        let token_quota = NativeQuota {
            max_tokens_per_minute: 60,
            max_tokens_per_day: 60,
            max_monthly_microusd: 0,
            reservation_tokens: 60,
            reservation_microusd: 0,
        };
        assert!(usage
            .reserve(&Reservation {
                event_id: "rerank-reservation",
                key_id: "key",
                tenant_id: "tenant",
                provider: "cohere",
                model: "rerank-v3.5",
                quota: token_quota,
                reserved_tokens: 0,
                reserved_microusd: 0,
                now_ms: 1_700_000_000_000,
            })
            .await
            .unwrap());
        assert!(usage
            .reserve(&Reservation {
                event_id: "token-reservation",
                key_id: "key",
                tenant_id: "tenant",
                provider: "openai",
                model: "gpt-4.1",
                quota: token_quota,
                reserved_tokens: 60,
                reserved_microusd: 0,
                now_ms: 1_700_000_000_000,
            })
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn underestimated_reservation_stays_quarantined_after_restart() {
        let folder = TempDir::new().unwrap();
        let url = sqlite_url(&folder);
        let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        let usage = NativeUsage::new(database.clone()).unwrap();
        let reservation = Reservation {
            event_id: "underestimated",
            key_id: "key",
            tenant_id: "tenant",
            provider: "openai",
            model: "gpt",
            quota: quota(),
            reserved_tokens: 60,
            reserved_microusd: 100_000,
            now_ms: 1_700_000_000_000,
        };
        assert!(usage.reserve(&reservation).await.unwrap());
        let tokens = ChatUsage {
            supplier_charge: None,
            input: 61,
            output: 0,
            reasoning: 0,
            cache_read: 0,
            cache_creation: 0,
        };
        let event = UsageEvent {
            event_id: reservation.event_id,
            key_id: reservation.key_id,
            key_name: "Agent",
            tenant_id: reservation.tenant_id,
            provider: reservation.provider,
            model: reservation.model,
            usage: &tokens,
            prices: None,
            kind: UsageKind::Tokens,
            search_units: 0,
            unit_price: None,
            now_ms: reservation.now_ms,
            reserved: true,
        };
        assert_eq!(
            usage.settle(&event).await,
            Err("usage exceeds reservation; reconciliation required")
        );
        drop(usage);
        Arc::try_unwrap(database)
            .ok()
            .unwrap()
            .close()
            .await
            .unwrap();
        let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        let hold: (i64, i64) = sqlx::query_as("SELECT reserved_tokens,reserved_microusd FROM redrouter_usage_reservations WHERE event_id='underestimated'")
            .fetch_one(database.sql_pool().unwrap()).await.unwrap();
        assert_eq!(hold, (MAX_SAFE_INTEGER, MAX_SAFE_INTEGER));
        let usage = NativeUsage::new(database).unwrap();
        let next = Reservation {
            event_id: "next",
            ..reservation
        };
        assert!(!usage.reserve(&next).await.unwrap());
    }

    #[tokio::test]
    async fn settlement_survives_restart_and_counts_tokens_and_spend() {
        let folder = TempDir::new().unwrap();
        let url = sqlite_url(&folder);
        let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        let usage = NativeUsage::new(database.clone()).unwrap();
        assert!(usage
            .reserve(&Reservation {
                event_id: "event-one",
                key_id: "key",
                tenant_id: "tenant",
                provider: "openai",
                model: "gpt-4.1",
                quota: quota(),
                reserved_tokens: 60,
                reserved_microusd: 100_000,
                now_ms: 1_700_000_000_000,
            })
            .await
            .unwrap());
        let tokens = ChatUsage {
            supplier_charge: None,
            input: 10,
            output: 5,
            reasoning: 2,
            cache_read: 0,
            cache_creation: 0,
        };
        let prices = TokenPrices {
            source: "models.dev",
            input: 2.0,
            output: 4.0,
            cache_read: 1.0,
            cache_creation: 2.0,
            reasoning: 4.0,
        };
        assert!(usage
            .settle(&UsageEvent {
                event_id: "event-one",
                key_id: "key",
                key_name: "Agent fleet",
                tenant_id: "tenant",
                provider: "openai",
                model: "gpt-4.1",
                usage: &tokens,
                prices: Some(&prices),
                kind: UsageKind::Tokens,
                search_units: 0,
                unit_price: None,
                now_ms: 1_700_000_000_100,
                reserved: true,
            })
            .await
            .unwrap());
        let ledger: (i64, i64, String) = sqlx::query_as(
            "SELECT tokens_input + tokens_output + tokens_reasoning, amount_microusd, pricing_snapshot FROM redrouter_usage_ledger WHERE event_id = 'event-one'",
        )
        .fetch_one(database.sql_pool().unwrap())
        .await
        .unwrap();
        assert_eq!((ledger.0, ledger.1), (17, 40));
        let snapshot: serde_json::Value = serde_json::from_str(&ledger.2).unwrap();
        assert_eq!(snapshot["source"], "models.dev");
        assert_eq!(snapshot["capturedAtUnixMs"], 1_700_000_000_100_i64);
        assert_eq!(snapshot["input"], 2.0);
        assert_eq!(snapshot["output"], 4.0);
        assert_eq!(snapshot["cacheRead"], 1.0);
        assert_eq!(snapshot["cacheWrite"], 2.0);
        assert_eq!(snapshot["reasoning"], 4.0);
        drop(usage);
        let database = Arc::try_unwrap(database).ok().unwrap();
        database.close().await.unwrap();

        let reopened = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        let usage = NativeUsage::new(reopened).unwrap();
        assert!(usage
            .reserve(&Reservation {
                event_id: "event-two",
                key_id: "key",
                tenant_id: "tenant",
                provider: "openai",
                model: "gpt-4.1",
                quota: quota(),
                reserved_tokens: 60,
                reserved_microusd: 100_000,
                now_ms: 1_700_000_000_200,
            })
            .await
            .unwrap());
        assert!(!usage
            .reserve(&Reservation {
                event_id: "event-three",
                key_id: "key",
                tenant_id: "tenant",
                provider: "openai",
                model: "gpt-4.1",
                quota: quota(),
                reserved_tokens: 60,
                reserved_microusd: 100_000,
                now_ms: 1_700_000_000_300,
            })
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn unreserved_reporting_records_key_name_without_admission_state() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let usage = NativeUsage::new(database.clone()).unwrap();
        let tokens = ChatUsage {
            supplier_charge: None,
            input: 11,
            output: 7,
            reasoning: 2,
            cache_read: 3,
            cache_creation: 0,
        };
        assert!(usage
            .settle(&UsageEvent {
                event_id: "reported-only",
                key_id: "agent-key",
                key_name: "Agent fleet",
                tenant_id: "tenant",
                provider: "openrouter",
                model: "openai/gpt-5",
                usage: &tokens,
                prices: None,
                kind: UsageKind::Tokens,
                search_units: 0,
                unit_price: None,
                now_ms: 1_700_000_000_100,
                reserved: false,
            })
            .await
            .unwrap());
        let row: (String, i64, i64) = sqlx::query_as(
            "SELECT key_name,tokens_input,tokens_output FROM redrouter_usage_ledger WHERE event_id='reported-only'",
        )
        .fetch_one(database.sql_pool().unwrap())
        .await
        .unwrap();
        assert_eq!(row, ("Agent fleet".to_owned(), 11, 7));
        let reservations: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_usage_reservations")
                .fetch_one(database.sql_pool().unwrap())
                .await
                .unwrap();
        assert_eq!(reservations, 0);
    }

    #[tokio::test]
    async fn token_only_quota_records_known_spend_without_enforcing_a_zero_spend_cap() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let usage = NativeUsage::new(database.clone()).unwrap();
        let token_only = NativeQuota {
            max_tokens_per_minute: 100,
            max_tokens_per_day: 1_000,
            max_monthly_microusd: 0,
            reservation_tokens: 60,
            reservation_microusd: 0,
        };
        assert!(usage
            .reserve(&Reservation {
                event_id: "token-only",
                key_id: "key",
                tenant_id: "tenant",
                provider: "openai",
                model: "text-embedding-3-small",
                quota: token_only,
                reserved_tokens: 60,
                reserved_microusd: 0,
                now_ms: 1_700_000_000_000,
            })
            .await
            .unwrap());
        let tokens = ChatUsage {
            supplier_charge: None,
            input: 4,
            output: 0,
            reasoning: 0,
            cache_read: 0,
            cache_creation: 0,
        };
        let prices = TokenPrices {
            source: "models.dev",
            input: 20.0,
            output: 0.0,
            cache_read: 0.0,
            cache_creation: 0.0,
            reasoning: 0.0,
        };
        assert!(usage
            .settle(&UsageEvent {
                event_id: "token-only",
                key_id: "key",
                key_name: "Embedding client",
                tenant_id: "tenant",
                provider: "openai",
                model: "text-embedding-3-small",
                usage: &tokens,
                prices: Some(&prices),
                kind: UsageKind::Tokens,
                search_units: 0,
                unit_price: None,
                now_ms: 1_700_000_000_100,
                reserved: true,
            })
            .await
            .unwrap());
        let ledger: (i64, i64) = sqlx::query_as(
            "SELECT tokens_input, amount_microusd FROM redrouter_usage_ledger WHERE event_id = 'token-only'",
        )
        .fetch_one(database.sql_pool().unwrap())
        .await
        .unwrap();
        assert_eq!(ledger, (4, 80));
    }

    #[test]
    fn unit_costs_drop_floating_point_noise_before_rounding_up() {
        let price = |per_unit| UnitPrice {
            per_unit,
            source: "dashboard-user",
        };
        // 0.000015 * 15 is 0.00022500000000000002 in binary floating point.
        assert_eq!(unit_cost_micros(&price(0.000015), 15), Ok(225));
        assert_eq!(unit_cost_micros(&price(0.04), 3), Ok(120_000));
        assert_eq!(unit_cost_micros(&price(0.0000001), 3), Ok(1));
        assert_eq!(unit_cost_micros(&price(0.0), 90), Ok(0));
        assert!(unit_cost_micros(&price(-1.0), 1).is_err());
        assert!(unit_cost_micros(&price(f64::NAN), 1).is_err());
    }

    #[tokio::test]
    async fn media_usage_records_units_with_a_unit_snapshot() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let usage = NativeUsage::new(database.clone()).unwrap();
        let zero = ChatUsage {
            supplier_charge: None,
            input: 0,
            output: 0,
            reasoning: 0,
            cache_read: 0,
            cache_creation: 0,
        };
        let image = UnitPrice {
            per_unit: 0.04,
            source: "dashboard-user",
        };
        let free = UnitPrice {
            per_unit: 0.0,
            source: "legacy-free",
        };
        for (event_id, kind, units, price) in [
            ("image-one", UsageKind::Image, 2, Some(&image)),
            ("speech-one", UsageKind::Speech, 15, None),
            ("seconds-one", UsageKind::Transcription, 9, Some(&free)),
            ("song-one", UsageKind::Music, 30, None),
        ] {
            assert!(usage
                .settle(&UsageEvent {
                    event_id,
                    key_id: "agent-key",
                    key_name: "Media fleet",
                    tenant_id: "tenant",
                    provider: "openai",
                    model: "media-model",
                    usage: &zero,
                    prices: None,
                    kind,
                    search_units: units,
                    unit_price: price,
                    now_ms: 1_700_000_000_100,
                    reserved: false,
                })
                .await
                .unwrap());
        }
        let rows: Vec<(String, String, i64, i64, i64, Option<String>)> = sqlx::query_as("SELECT event_id,usage_kind,search_units,amount_microusd,pricing_known,pricing_snapshot FROM redrouter_usage_ledger ORDER BY event_id")
            .fetch_all(database.sql_pool().unwrap())
            .await
            .unwrap();
        let summary: Vec<_> = rows
            .iter()
            .map(|row| (row.0.as_str(), row.1.as_str(), row.2, row.3, row.4))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("image-one", "image", 2, 80_000, 1),
                ("seconds-one", "transcription", 9, 0, 1),
                ("song-one", "music", 30, 0, 0),
                ("speech-one", "speech", 15, 0, 0),
            ]
        );
        let snapshot: serde_json::Value =
            serde_json::from_str(rows[0].5.as_deref().unwrap()).unwrap();
        assert_eq!(snapshot["unit"], "image");
        assert_eq!(snapshot["perUnit"], 0.04);
        let snapshot: serde_json::Value =
            serde_json::from_str(rows[1].5.as_deref().unwrap()).unwrap();
        assert_eq!(snapshot["unit"], "second");
        assert_eq!(snapshot["source"], "legacy-free");
        assert!(rows[2].5.is_none());
        assert!(rows[3].5.is_none());
        // A token row never carries units, and a unit row never token prices.
        assert!(usage
            .settle(&UsageEvent {
                event_id: "bad-one",
                key_id: "agent-key",
                key_name: "Media fleet",
                tenant_id: "tenant",
                provider: "openai",
                model: "media-model",
                usage: &zero,
                prices: None,
                kind: UsageKind::Tokens,
                search_units: 0,
                unit_price: Some(&image),
                now_ms: 1_700_000_000_100,
                reserved: false,
            })
            .await
            .is_err());
    }

    #[tokio::test]
    async fn rerank_usage_preserves_search_units_without_fabricating_tokens() {
        let folder = TempDir::new().unwrap();
        let database = Arc::new(
            Database::connect(Backend::Sqlite, &sqlite_url(&folder))
                .await
                .unwrap(),
        );
        let usage = NativeUsage::new(database.clone()).unwrap();
        let zero = ChatUsage {
            supplier_charge: None,
            input: 0,
            output: 0,
            reasoning: 0,
            cache_read: 0,
            cache_creation: 0,
        };
        let price = UnitPrice {
            per_unit: 0.002,
            source: "dashboard-user",
        };
        assert!(usage
            .settle(&UsageEvent {
                event_id: "rerank-one",
                key_id: "agent-key",
                key_name: "Retrieval fleet",
                tenant_id: "tenant",
                provider: "cohere",
                model: "rerank-v3.5",
                usage: &zero,
                prices: None,
                kind: UsageKind::Rerank,
                search_units: 3,
                unit_price: Some(&price),
                now_ms: 1_700_000_000_100,
                reserved: false,
            })
            .await
            .unwrap());
        let row: (String, i64, i64, i64, String) = sqlx::query_as("SELECT usage_kind,search_units,tokens_input + tokens_output + tokens_reasoning,amount_microusd,pricing_snapshot FROM redrouter_usage_ledger WHERE event_id='rerank-one'")
            .fetch_one(database.sql_pool().unwrap())
            .await
            .unwrap();
        assert_eq!(
            (row.0.as_str(), row.1, row.2, row.3),
            ("rerank", 3, 0, 6_000)
        );
        let snapshot: serde_json::Value = serde_json::from_str(&row.4).unwrap();
        assert_eq!(snapshot["unit"], "search-unit");
        assert_eq!(snapshot["source"], "dashboard-user");
        assert_eq!(snapshot["searchUnit"], 0.002);
    }
}
