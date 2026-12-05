//! Time-aware quota windows of a quota pool (legacy `src/lib/quota/schedules.ts`,
//! `db/quotaSchedules.ts` and `/api/quota/pools/{id}/schedules`).
//!
//! A schedule says when the pool's accounts may be used (days of the week and
//! a minute range in a zone, `allow` or `block`), how much of the account must
//! stay unspent while it is open (reserve floors per quota window, read on the
//! account's own saturation, so somebody else on the same account counts
//! too), and how much the gateway itself may consume in it (a budget counted
//! on its own consumption). The evaluation is pure and clock-injected, pinned
//! to `quota_schedules_oracle.json` generated from the legacy functions.
//!
//! Narrower than the legacy on one point: a schedule without a zone, or with
//! a zone the daemon does not know, reads the clock in UTC rather than in the
//! server's local zone (the daemon has no local zone database).

use super::quota_pools::{QuotaUnit, QuotaWindow};
use super::*;
use crate::storage::Database;
use crate::usage_store::{Dialect, Query as DbQuery, Session, UsageRow};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_schedules (id TEXT PRIMARY KEY, pool_id TEXT NOT NULL, label TEXT, days TEXT NOT NULL, start_minute BIGINT NOT NULL, end_minute BIGINT NOT NULL, timezone TEXT, mode TEXT NOT NULL, reserves TEXT, budget_value REAL, budget_unit TEXT, budget_window TEXT NOT NULL, priority BIGINT NOT NULL, enabled BIGINT NOT NULL, created_at TEXT NOT NULL)";
pub(crate) const CREATE_REMOTE: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_schedules (id TEXT PRIMARY KEY, pool_id TEXT NOT NULL, label TEXT, days TEXT NOT NULL, start_minute BIGINT NOT NULL, end_minute BIGINT NOT NULL, timezone TEXT, schedule_mode TEXT NOT NULL, reserves TEXT, budget_value REAL, budget_unit TEXT, budget_window TEXT NOT NULL, schedule_priority BIGINT NOT NULL, enabled BIGINT NOT NULL, created_stamp TEXT NOT NULL, active BIGINT NOT NULL)";
pub(crate) const CREATE_POOL_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_quota_schedules_pool ON redrouter_quota_schedules (pool_id, enabled)";

const STORAGE: &str = "quota schedule storage unavailable";
const MINUTES_PER_DAY: i64 = 1440;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScheduleMode {
    Allow,
    Block,
}

/// A reserve's window: one quota window, or `any` (the most consumed one).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ReserveWindow {
    Window(QuotaWindow),
    Any(AnyWindow),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnyWindow {
    #[serde(rename = "any")]
    Any,
}

impl ReserveWindow {
    fn parse(value: &str) -> Option<Self> {
        if value == "any" {
            Some(Self::Any(AnyWindow::Any))
        } else {
            QuotaWindow::parse(value).map(Self::Window)
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Any(_) => "any",
            Self::Window(window) => window.as_str(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReserveRule {
    pub window: ReserveWindow,
    pub percent: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: String,
    pub pool_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub days: Vec<u8>,
    pub start_minute: i64,
    pub end_minute: i64,
    #[serde(default)]
    pub timezone: Option<String>,
    pub mode: ScheduleMode,
    pub reserves: Vec<ReserveRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_unit: Option<QuotaUnit>,
    pub budget_window: QuotaWindow,
    pub priority: i64,
    pub enabled: bool,
}

impl Schedule {
    /// The own-consumption budget, when both its value and unit are set.
    pub(crate) fn budget(&self) -> Option<(f64, QuotaUnit)> {
        self.budget_value.zip(self.budget_unit)
    }
}

/// Legacy `ScheduleVerdict`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Verdict<'a> {
    Unscheduled,
    Active(&'a Schedule),
    Closed {
        reason: &'static str,
        schedule: Option<&'a Schedule>,
        retry_after_seconds: Option<u64>,
    },
}

// ---------------------------------------------------------------------------
// Calendar
// ---------------------------------------------------------------------------

/// Legacy `localDayAndMinute`: the weekday (0 = Sunday) and minute of day in
/// the schedule's zone (UTC without a known zone).
pub(crate) fn local_day_and_minute(now_ms: i64, timezone: Option<&str>) -> (i64, i64) {
    use chrono::{Datelike, TimeZone, Timelike};
    let utc = chrono::DateTime::from_timestamp_millis(now_ms).unwrap_or_default();
    let zone = timezone
        .filter(|zone| !zone.is_empty())
        .and_then(|zone| zone.parse::<chrono_tz::Tz>().ok());
    let (day, hour, minute) = match zone {
        Some(zone) => {
            let local = zone.from_utc_datetime(&utc.naive_utc());
            (local.weekday(), local.hour(), local.minute())
        }
        None => (utc.weekday(), utc.hour(), utc.minute()),
    };
    (
        i64::from(day.num_days_from_sunday()),
        i64::from(hour) * 60 + i64::from(minute),
    )
}

/// Legacy `isScheduleActive`: a window whose end is not after its start
/// wraps past midnight, its days naming the day it starts on.
pub(crate) fn is_active(schedule: &Schedule, now_ms: i64) -> bool {
    if !schedule.enabled || schedule.days.is_empty() {
        return false;
    }
    let (day, minute) = local_day_and_minute(now_ms, schedule.timezone.as_deref());
    let has = |day: i64| schedule.days.iter().any(|d| i64::from(*d) == day);
    let (start, end) = (schedule.start_minute, schedule.end_minute);
    if end > start {
        return has(day) && minute >= start && minute < end;
    }
    if minute >= start {
        return has(day);
    }
    if minute < end {
        return has((day + 6) % 7);
    }
    false
}

/// Legacy `secondsUntilNextWindow`: until the earliest `allow` window opens,
/// scanning the next eight local days.
pub(crate) fn seconds_until_next_window(schedules: &[&Schedule], now_ms: i64) -> Option<u64> {
    let mut best: Option<i64> = None;
    for schedule in schedules {
        if !schedule.enabled || schedule.mode != ScheduleMode::Allow || schedule.days.is_empty() {
            continue;
        }
        let (day, minute) = local_day_and_minute(now_ms, schedule.timezone.as_deref());
        for offset in 0..=7 {
            if !schedule
                .days
                .iter()
                .any(|d| i64::from(*d) == (day + offset) % 7)
            {
                continue;
            }
            let delta = offset * MINUTES_PER_DAY + schedule.start_minute - minute;
            if delta <= 0 {
                continue;
            }
            if best.is_none_or(|current| delta < current) {
                best = Some(delta);
            }
            break;
        }
    }
    best.and_then(|minutes| u64::try_from(minutes * 60).ok())
}

/// Legacy `resolveActiveSchedule`: a matching blackout wins, then the
/// matching allow window of the highest priority (ties by id); outside every
/// allow window of a pool that has one the pool is closed, while a pool with
/// only blackouts stays open.
pub(crate) fn resolve(schedules: &[Schedule], now_ms: i64) -> Verdict<'_> {
    let enabled: Vec<&Schedule> = schedules.iter().filter(|s| s.enabled).collect();
    if enabled.is_empty() {
        return Verdict::Unscheduled;
    }
    let mut matching: Vec<&Schedule> = enabled
        .iter()
        .copied()
        .filter(|schedule| is_active(schedule, now_ms))
        .collect();
    matching.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
    if let Some(blackout) = matching.iter().find(|s| s.mode == ScheduleMode::Block) {
        return Verdict::Closed {
            reason: "blackout",
            schedule: Some(blackout),
            retry_after_seconds: None,
        };
    }
    if let Some(open) = matching.iter().find(|s| s.mode == ScheduleMode::Allow) {
        return Verdict::Active(open);
    }
    if !enabled.iter().any(|s| s.mode == ScheduleMode::Allow) {
        return Verdict::Unscheduled;
    }
    Verdict::Closed {
        reason: "outside-window",
        schedule: None,
        retry_after_seconds: seconds_until_next_window(&enabled, now_ms),
    }
}

/// The windows a schedule's reserves need a signal for.
pub(crate) fn reserved_windows(schedule: &Schedule) -> Vec<ReserveWindow> {
    let mut windows = Vec::new();
    for rule in &schedule.reserves {
        if !windows.contains(&rule.window) {
            windows.push(rule.window);
        }
    }
    windows
}

/// Legacy `failingReserve`: the first floor the account no longer leaves
/// free; a window without a signal is satisfied (fail-open).
pub(crate) fn failing_reserve(
    schedule: &Schedule,
    saturation: &[(QuotaWindow, f64)],
) -> Option<ReserveRule> {
    let values: Vec<f64> = saturation
        .iter()
        .map(|(_, used)| *used)
        .filter(|used| used.is_finite())
        .collect();
    for rule in &schedule.reserves {
        let used = match rule.window {
            ReserveWindow::Any(_) => values.iter().copied().reduce(f64::max),
            ReserveWindow::Window(window) => saturation
                .iter()
                .find(|(candidate, _)| *candidate == window)
                .map(|(_, used)| *used),
        };
        let Some(used) = used.filter(|used| used.is_finite()) else {
            continue;
        };
        if (1.0 - used) * 100.0 < rule.percent {
            return Some(*rule);
        }
    }
    None
}

/// Legacy `scheduleBucketPoolId`: the counter namespace of a schedule's
/// own-consumption budget.
pub(crate) fn bucket(pool_id: &str, schedule_id: &str) -> String {
    format!("{pool_id}:sched:{schedule_id}")
}

/// The block message of a reserve (legacy wording).
pub(crate) fn reserve_message(provider: &str, rule: &ReserveRule) -> String {
    let scope = match rule.window {
        ReserveWindow::Any(_) => "quota".to_owned(),
        ReserveWindow::Window(window) => format!("{} quota", window.as_str()),
    };
    format!(
        "Provider {provider} is below the {}% {scope} reserve this window protects [schedule-reserve]",
        rule.percent
    )
}

// ---------------------------------------------------------------------------
// Validation (legacy `QuotaScheduleSchema`) and storage
// ---------------------------------------------------------------------------

fn integer(value: &serde_json::Value, range: std::ops::RangeInclusive<i64>) -> Option<i64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && range.contains(&(number as i64))).then_some(number as i64)
}

/// One submitted schedule; the id is kept when given.
fn parse_one(value: &serde_json::Value, pool_id: &str) -> Option<Schedule> {
    let object = value.as_object()?;
    let text = |name: &str, max: usize| match object.get(name) {
        None => Some(None),
        Some(value) => value
            .as_str()
            .filter(|text| text.chars().count() <= max)
            .map(|text| Some(text.to_owned())),
    };
    let id = text("id", 120)?.filter(|id| !id.is_empty());
    if object.get("id").is_some() && id.is_none() {
        return None;
    }
    let label = text("label", 120)?;
    let days_value = object.get("days")?.as_array()?;
    if days_value.is_empty() {
        return None;
    }
    let mut days = Vec::with_capacity(days_value.len());
    for day in days_value {
        let day = integer(day, 0..=6)?;
        days.push(u8::try_from(day).ok()?);
    }
    let start_minute = integer(object.get("startMinute")?, 0..=1439)?;
    let end_minute = integer(object.get("endMinute")?, 1..=1440)?;
    let timezone = match object.get("timezone") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let zone = value.as_str()?;
            if zone.is_empty()
                || zone.chars().count() > 64
                || zone.parse::<chrono_tz::Tz>().is_err()
            {
                return None;
            }
            Some(zone.to_owned())
        }
    };
    let mode = match object.get("mode") {
        None => ScheduleMode::Allow,
        Some(value) => match value.as_str()? {
            "allow" => ScheduleMode::Allow,
            "block" => ScheduleMode::Block,
            _ => return None,
        },
    };
    let mut reserves = Vec::new();
    if let Some(value) = object.get("reserves") {
        let rules = value.as_array()?;
        if rules.len() > 6 {
            return None;
        }
        for rule in rules {
            let rule = rule.as_object()?;
            let window = ReserveWindow::parse(rule.get("window")?.as_str()?)?;
            let percent = rule.get("percent")?.as_f64()?;
            if !(0.0..=100.0).contains(&percent) {
                return None;
            }
            reserves.push(ReserveRule { window, percent });
        }
    }
    let budget_value = match object.get("budgetValue") {
        None => None,
        Some(value) => Some(value.as_f64().filter(|v| v.is_finite() && *v > 0.0)?),
    };
    let budget_unit = match object.get("budgetUnit") {
        None => None,
        Some(value) => match value.as_str()? {
            "requests" => Some(QuotaUnit::Requests),
            "tokens" => Some(QuotaUnit::Tokens),
            "usd" => Some(QuotaUnit::Usd),
            _ => return None,
        },
    };
    if budget_value.is_some() != budget_unit.is_some() {
        return None;
    }
    let budget_window = match object.get("budgetWindow") {
        None => QuotaWindow::Daily,
        Some(value) => QuotaWindow::parse(value.as_str()?)?,
    };
    let priority = match object.get("priority") {
        None => 0,
        Some(value) => integer(value, 0..=1000)?,
    };
    let enabled = match object.get("enabled") {
        None => true,
        Some(value) => value.as_bool()?,
    };
    Some(Schedule {
        id: id.unwrap_or_default(),
        pool_id: pool_id.to_owned(),
        label,
        days,
        start_minute,
        end_minute,
        timezone,
        mode,
        reserves,
        budget_value,
        budget_unit,
        budget_window,
        priority,
        enabled,
    })
}

/// Legacy `SchedulesReplaceSchema`: at most 50 schedules.
pub(crate) fn parse_replace(body: &[u8], pool_id: &str) -> Option<Vec<Schedule>> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let items = value.as_object()?.get("schedules")?.as_array()?;
    if items.len() > 50 {
        return None;
    }
    items.iter().map(|item| parse_one(item, pool_id)).collect()
}

/// Legacy `parseDays`: values outside 0..6 dropped, sorted, deduplicated.
fn parse_days(csv: &str) -> Vec<u8> {
    let mut days: Vec<u8> = csv
        .split(',')
        .filter_map(|part| part.trim().parse::<u8>().ok())
        .filter(|day| *day <= 6)
        .collect();
    days.sort_unstable();
    days.dedup();
    days
}

/// Legacy `parseReserves`: invalid rules dropped.
fn parse_reserves(raw: Option<&str>) -> Vec<ReserveRule> {
    let Some(value) = raw.and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
    else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let window = ReserveWindow::parse(item.get("window")?.as_str()?)?;
            let percent = item.get("percent")?.as_f64()?;
            (percent.is_finite() && (0.0..=100.0).contains(&percent))
                .then_some(ReserveRule { window, percent })
        })
        .collect()
}

/// A legacy day list as the native store keeps it (legacy `parseDays`).
pub(crate) fn normalize_days(csv: &str) -> String {
    serialize_days(&parse_days(csv))
}

/// Legacy reserves as the native store keeps them (legacy `parseReserves`).
pub(crate) fn normalize_reserves(raw: Option<&str>) -> Option<String> {
    serialize_reserves(&parse_reserves(raw))
}

fn serialize_days(days: &[u8]) -> String {
    let mut days: Vec<u8> = days.iter().copied().filter(|day| *day <= 6).collect();
    days.sort_unstable();
    days.dedup();
    days.iter().map(u8::to_string).collect::<Vec<_>>().join(",")
}

fn serialize_reserves(reserves: &[ReserveRule]) -> Option<String> {
    if reserves.is_empty() {
        return None;
    }
    let rules: Vec<serde_json::Value> = reserves
        .iter()
        .map(|rule| serde_json::json!({"window": rule.window.label(), "percent": rule.percent}))
        .collect();
    Some(serde_json::Value::Array(rules).to_string())
}

/// Legacy `rowToSchedule`.
fn decode(row: &UsageRow) -> Result<Schedule, &'static str> {
    let text = |name| row.get::<String>(name).map_err(|_| STORAGE);
    let optional = |name| row.get::<Option<String>>(name).map_err(|_| STORAGE);
    let budget_value: Option<f64> = row.get("budget_value").map_err(|_| STORAGE)?;
    let budget_unit = optional("budget_unit")?.and_then(|unit| match unit.as_str() {
        "requests" => Some(QuotaUnit::Requests),
        "tokens" => Some(QuotaUnit::Tokens),
        "usd" => Some(QuotaUnit::Usd),
        _ => None,
    });
    let (budget_value, budget_unit) = match (budget_value, budget_unit) {
        (Some(value), Some(unit)) => (Some(value), Some(unit)),
        _ => (None, None),
    };
    Ok(Schedule {
        id: text("id")?,
        pool_id: text("pool_id")?,
        label: optional("label")?,
        days: parse_days(&text("days")?),
        start_minute: row.get("start_minute").map_err(|_| STORAGE)?,
        end_minute: row.get("end_minute").map_err(|_| STORAGE)?,
        timezone: optional("timezone")?,
        mode: if text("schedule_mode")? == "allow" {
            ScheduleMode::Allow
        } else {
            ScheduleMode::Block
        },
        reserves: parse_reserves(optional("reserves")?.as_deref()),
        budget_value,
        budget_unit,
        budget_window: QuotaWindow::parse(&text("budget_window")?).unwrap_or(QuotaWindow::Daily),
        priority: row.get("schedule_priority").map_err(|_| STORAGE)?,
        enabled: row.get::<i64>("enabled").map_err(|_| STORAGE)? == 1,
    })
}

const COLUMNS: &str = "id, pool_id, label, days, start_minute, end_minute, timezone, mode, reserves, budget_value, budget_unit, budget_window, priority, enabled";

/// Legacy `listSchedules`: priority first, then id.
pub(crate) async fn list(pool: &Database, pool_id: &str) -> Result<Vec<Schedule>, &'static str> {
    let mut db = Session::read(pool).await?;
    let active = if db.dialect() == Dialect::Sqlite {
        "1 = 1"
    } else {
        "active = 1"
    };
    let mode = if db.dialect() == Dialect::Sqlite {
        "mode AS schedule_mode"
    } else {
        "schedule_mode"
    };
    let priority = if db.dialect() == Dialect::Sqlite {
        "priority"
    } else {
        "schedule_priority"
    };
    let columns = COLUMNS.replace(", mode,", &format!(", {mode},")).replace(
        ", priority,",
        &format!(", {priority} AS schedule_priority,"),
    );
    DbQuery::new(format!(
        "SELECT {columns} FROM redrouter_quota_schedules WHERE pool_id = $1 AND {active} ORDER BY {priority} DESC, id ASC"
    ))
    .bind(pool_id)
    .fetch_all(&mut db)
    .await
    .map_err(|_| STORAGE)?
    .iter()
    .map(decode)
    .collect()
}

/// Legacy `listEnabledSchedules`.
pub(crate) async fn list_enabled(
    pool: &Database,
    pool_id: &str,
) -> Result<Vec<Schedule>, &'static str> {
    Ok(list(pool, pool_id)
        .await?
        .into_iter()
        .filter(|schedule| schedule.enabled)
        .collect())
}

/// Legacy `makeId`: `sched-<base36 time>-<random>`.
fn new_id(now_ms: i64) -> Result<String, &'static str> {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut time = String::new();
    let mut value = u64::try_from(now_ms).map_err(|_| STORAGE)?;
    loop {
        time.insert(0, char::from(DIGITS[(value % 36) as usize]));
        value /= 36;
        if value == 0 {
            break;
        }
    }
    let mut random = [0_u8; 8];
    getrandom::fill(&mut random).map_err(|_| STORAGE)?;
    let suffix: String = random
        .iter()
        .map(|byte| char::from(DIGITS[usize::from(*byte) % 36]))
        .collect();
    Ok(format!("sched-{time}-{suffix}"))
}

async fn insert_all(
    db: &mut Session,
    schedules: &[Schedule],
    created_at: &str,
) -> Result<(), &'static str> {
    for schedule in schedules {
        let budget = schedule.budget();
        let bind = |sql: String| {
            DbQuery::new(sql)
                .bind(&schedule.id)
                .bind(&schedule.pool_id)
                .bind(schedule.label.as_deref())
                .bind(serialize_days(&schedule.days))
                .bind(schedule.start_minute)
                .bind(schedule.end_minute)
                .bind(schedule.timezone.as_deref())
                .bind(match schedule.mode {
                    ScheduleMode::Allow => "allow",
                    ScheduleMode::Block => "block",
                })
                .bind(serialize_reserves(&schedule.reserves))
                .bind(budget.map(|(value, _)| value))
                .bind(budget.map(|(_, unit)| unit.as_str()))
                .bind(schedule.budget_window.as_str())
                .bind(schedule.priority)
                .bind(i64::from(schedule.enabled))
                .bind(created_at)
        };
        let sql = if db.dialect() == Dialect::Sqlite {
            format!("INSERT INTO redrouter_quota_schedules ({COLUMNS},created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)")
        } else {
            let revived = bind("UPDATE redrouter_quota_schedules SET label=$3,days=$4,start_minute=$5,end_minute=$6,timezone=$7,schedule_mode=$8,reserves=$9,budget_value=$10,budget_unit=$11,budget_window=$12,schedule_priority=$13,enabled=$14,created_stamp=$15,active=1 WHERE id=$1 AND pool_id=$2 AND active=0".to_owned())
                .execute(db)
                .await?;
            if revived == 1 {
                continue;
            }
            format!("INSERT INTO redrouter_quota_schedules ({},created_stamp,active) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,1)", COLUMNS.replace(", mode,", ", schedule_mode,").replace(", priority,", ", schedule_priority,"))
        };
        bind(sql)
            .execute(db)
            .await
            .map_err(|_| "quota schedule already exists")?;
    }
    Ok(())
}

/// Legacy `replaceSchedules`: the pool's schedules, replaced at once.
pub(crate) async fn replace(
    pool: &Database,
    pool_id: &str,
    mut schedules: Vec<Schedule>,
    now_ms: i64,
) -> Result<Vec<Schedule>, &'static str> {
    for schedule in &mut schedules {
        if schedule.id.is_empty() {
            schedule.id = new_id(now_ms)?;
        }
    }
    let mut transaction = super::quota_pools::begin(pool).await?;
    if !super::quota_pools::fence_pool(&mut transaction, pool_id).await? {
        return Err(STORAGE);
    }
    delete_for_pool(&mut transaction, pool_id).await?;
    insert_all(
        &mut transaction,
        &schedules,
        &webhooks::iso_timestamp(now_ms),
    )
    .await?;
    transaction.finish(true).await.map_err(|_| STORAGE)?;
    list(pool, pool_id).await
}

/// Legacy `deleteSchedulesForPool`.
pub(crate) async fn delete_for_pool(db: &mut Session, pool_id: &str) -> Result<(), &'static str> {
    let sql = if db.dialect() == Dialect::Sqlite {
        "DELETE FROM redrouter_quota_schedules WHERE pool_id=$1"
    } else {
        "UPDATE redrouter_quota_schedules SET active=0 WHERE pool_id=$1 AND active=1"
    };
    DbQuery::new(sql)
        .bind(pool_id)
        .execute(db)
        .await
        .map_err(|_| STORAGE)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        set: String,
        now_ms: i64,
        kind: String,
        reason: Option<String>,
        schedule: Option<String>,
        retry_after_seconds: Option<u64>,
        active: Vec<bool>,
    }

    #[derive(Deserialize)]
    struct ReserveCase {
        rules: Vec<ReserveRule>,
        saturation: BTreeMap<String, f64>,
        failing: Option<ReserveRule>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Oracle {
        schedule_sets: BTreeMap<String, Vec<Schedule>>,
        cases: Vec<Case>,
        local: Vec<(Option<String>, i64, i64, i64)>,
        reserves: Vec<ReserveCase>,
    }

    #[test]
    fn schedules_resolve_like_the_legacy() {
        let oracle: Oracle =
            serde_json::from_str(include_str!("quota_schedules_oracle.json")).unwrap();
        assert!(oracle.cases.len() > 1000);
        for case in &oracle.cases {
            let schedules = &oracle.schedule_sets[&case.set];
            let label = format!("{} at {}", case.set, case.now_ms);
            let active: Vec<bool> = schedules
                .iter()
                .map(|schedule| is_active(schedule, case.now_ms))
                .collect();
            assert_eq!(active, case.active, "{label}");
            match resolve(schedules, case.now_ms) {
                Verdict::Unscheduled => assert_eq!(case.kind, "unscheduled", "{label}"),
                Verdict::Active(schedule) => {
                    assert_eq!(case.kind, "active", "{label}");
                    assert_eq!(
                        case.schedule.as_deref(),
                        Some(schedule.id.as_str()),
                        "{label}"
                    );
                }
                Verdict::Closed {
                    reason,
                    schedule,
                    retry_after_seconds,
                } => {
                    assert_eq!(case.kind, "closed", "{label}");
                    assert_eq!(case.reason.as_deref(), Some(reason), "{label}");
                    assert_eq!(
                        case.schedule.as_deref(),
                        schedule.map(|s| s.id.as_str()),
                        "{label}"
                    );
                    assert_eq!(case.retry_after_seconds, retry_after_seconds, "{label}");
                }
            }
        }
        for (zone, now_ms, day, minute) in &oracle.local {
            assert_eq!(
                local_day_and_minute(*now_ms, zone.as_deref()),
                (*day, *minute),
                "{zone:?} at {now_ms}"
            );
        }
        for case in &oracle.reserves {
            let saturation: Vec<(QuotaWindow, f64)> = case
                .saturation
                .iter()
                .map(|(window, used)| (QuotaWindow::parse(window).unwrap(), *used))
                .collect();
            let schedule = Schedule {
                id: "r".into(),
                pool_id: "pool-1".into(),
                label: None,
                days: vec![1],
                start_minute: 0,
                end_minute: 60,
                timezone: None,
                mode: ScheduleMode::Allow,
                reserves: case.rules.clone(),
                budget_value: None,
                budget_unit: None,
                budget_window: QuotaWindow::Daily,
                priority: 0,
                enabled: true,
            };
            assert_eq!(
                failing_reserve(&schedule, &saturation),
                case.failing,
                "{:?}",
                case.rules
            );
        }
    }

    #[test]
    fn submissions_are_checked_like_the_legacy_schema() {
        let ok = parse_replace(
            br#"{"schedules":[{"days":[1,5],"startMinute":540,"endMinute":1080,"timezone":"America/Sao_Paulo","reserves":[{"window":"any","percent":12.5}],"budgetValue":10,"budgetUnit":"requests"}]}"#,
            "p",
        )
        .unwrap();
        assert_eq!(ok[0].mode, ScheduleMode::Allow);
        assert_eq!(ok[0].budget_window, QuotaWindow::Daily);
        assert_eq!(ok[0].budget(), Some((10.0, QuotaUnit::Requests)));
        for bad in [
            r#"{"schedules":[{"days":[],"startMinute":0,"endMinute":60}]}"#,
            r#"{"schedules":[{"days":[7],"startMinute":0,"endMinute":60}]}"#,
            r#"{"schedules":[{"days":[1],"startMinute":0,"endMinute":0}]}"#,
            r#"{"schedules":[{"days":[1],"startMinute":0,"endMinute":60,"timezone":"Mars/Olympus"}]}"#,
            r#"{"schedules":[{"days":[1],"startMinute":0,"endMinute":60,"budgetValue":3}]}"#,
            r#"{"schedules":[{"days":[1],"startMinute":0,"endMinute":60,"budgetUnit":"percent","budgetValue":3}]}"#,
            r#"{"schedules":[{"days":[1],"startMinute":0,"endMinute":60,"priority":1001}]}"#,
        ] {
            assert!(parse_replace(bad.as_bytes(), "p").is_none(), "{bad}");
        }
        assert_eq!(parse_days("3, 1,9,x,1"), vec![1, 3]);
        assert_eq!(
            parse_reserves(Some(
                r#"[{"window":"weekly","percent":30},{"window":"x","percent":1}]"#
            ))
            .len(),
            1
        );
        assert_eq!(
            reserve_message(
                "codex",
                &ReserveRule {
                    window: ReserveWindow::Window(QuotaWindow::Weekly),
                    percent: 30.0
                }
            ),
            "Provider codex is below the 30% weekly quota reserve this window protects [schedule-reserve]"
        );
        assert!(new_id(1_764_000_000_000).unwrap().starts_with("sched-"));
    }
}
