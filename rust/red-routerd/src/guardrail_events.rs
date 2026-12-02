//! Guardrail monitoring (legacy `src/lib/db/guardrailEvents.ts`,
//! `src/app/api/guardrails/route.ts` and `.../guardrails/events/route.ts`):
//! one row per block, flag or mask in `redrouter_guardrail_events`, holding
//! guardrail and rule ids only, never matched text. Recording is
//! fire-and-forget off the request path; rows older than 30 days are pruned
//! by the writer at most once an hour. Like the request log, the table lives
//! in SQLite with the usage ledger.
//!
//! `GET /api/guardrails` lists the guardrails the daemon runs with the
//! catalog, the stored `guardrails` setting and its effective flags;
//! `GET /api/guardrails/events?limit&since&guardrail` lists recent events,
//! newest first, with per-guardrail counts for the last 24 hours.
use super::*;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_guardrail_events (id INTEGER PRIMARY KEY AUTOINCREMENT, ts BIGINT NOT NULL, guardrail_id TEXT NOT NULL, stage TEXT NOT NULL, action TEXT NOT NULL, api_key_id TEXT, request_id TEXT, rule_id TEXT)";
pub(crate) const CREATE_TIME_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS redrouter_guardrail_events_ts ON redrouter_guardrail_events (ts)";

/// Legacy `GUARDRAIL_EVENT_RETENTION_MS`.
const RETENTION_MS: i64 = 30 * DAY_MS;
/// Legacy `GUARDRAIL_EVENT_PRUNE_INTERVAL_MS`.
const PRUNE_INTERVAL_MS: i64 = 60 * 60 * 1000;
/// Legacy `GUARDRAIL_EVENT_SUMMARY_WINDOW_MS`.
const SUMMARY_WINDOW_MS: i64 = DAY_MS;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

static LAST_PRUNE_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

async fn insert(
    pool: &sqlx::AnyPool,
    ts: i64,
    event: &crate::guardrails::Event,
    api_key_id: Option<&str>,
    request_id: Option<&str>,
) -> Result<(), &'static str> {
    sqlx::query("INSERT INTO redrouter_guardrail_events (ts, guardrail_id, stage, action, api_key_id, request_id, rule_id) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(ts)
        .bind(event.guardrail)
        .bind(event.stage)
        .bind(event.action)
        .bind(api_key_id)
        .bind(request_id)
        .bind(event.rule_id.as_deref())
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write guardrail event")
}

async fn prune(pool: &sqlx::AnyPool, now: i64) -> Result<(), &'static str> {
    sqlx::query("DELETE FROM redrouter_guardrail_events WHERE ts < $1")
        .bind(now - RETENTION_MS)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|_| "cannot prune guardrail events")
}

/// One stored event (legacy `GuardrailEventRow`).
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EventRow {
    id: i64,
    ts: i64,
    guardrail_id: String,
    stage: String,
    action: String,
    api_key_id: Option<String>,
    request_id: Option<String>,
    rule_id: Option<String>,
}

/// Legacy `GuardrailEventCounts`.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EventCounts {
    guardrail_id: String,
    block: i64,
    flag: i64,
    mask: i64,
    total: i64,
}

/// Legacy `listGuardrailEvents`: newest first.
async fn list(
    pool: &sqlx::AnyPool,
    limit: i64,
    since: Option<i64>,
    guardrail: Option<&str>,
) -> Result<Vec<EventRow>, &'static str> {
    let mut sql = String::from("SELECT id, ts, guardrail_id, stage, action, api_key_id, request_id, rule_id FROM redrouter_guardrail_events");
    let mut clauses = Vec::new();
    if since.is_some() {
        clauses.push(format!("ts >= ${}", clauses.len() + 1));
    }
    if guardrail.is_some() {
        clauses.push(format!("guardrail_id = ${}", clauses.len() + 1));
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    sql.push_str(&format!(
        " ORDER BY ts DESC, id DESC LIMIT ${}",
        clauses.len() + 1
    ));
    let mut query = sqlx::query(&sql);
    if let Some(since) = since {
        query = query.bind(since);
    }
    if let Some(guardrail) = guardrail {
        query = query.bind(guardrail);
    }
    let rows = query
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read guardrail events")?;
    let text = |row: &sqlx::any::AnyRow, column: &str| -> Option<String> {
        row.try_get::<Option<String>, _>(column).ok().flatten()
    };
    Ok(rows
        .iter()
        .map(|row| EventRow {
            id: row.try_get("id").unwrap_or(0),
            ts: row.try_get("ts").unwrap_or(0),
            guardrail_id: text(row, "guardrail_id").unwrap_or_default(),
            stage: text(row, "stage").unwrap_or_default(),
            action: text(row, "action").unwrap_or_default(),
            api_key_id: text(row, "api_key_id"),
            request_id: text(row, "request_id"),
            rule_id: text(row, "rule_id"),
        })
        .collect())
}

/// Legacy `countGuardrailEvents`: by total, then id.
async fn counts(pool: &sqlx::AnyPool, since: i64) -> Result<Vec<EventCounts>, &'static str> {
    let rows = sqlx::query("SELECT guardrail_id, action, COUNT(*) AS n FROM redrouter_guardrail_events WHERE ts >= $1 GROUP BY guardrail_id, action")
        .bind(since)
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read guardrail events")?;
    let mut by_guardrail: BTreeMap<String, EventCounts> = BTreeMap::new();
    for row in &rows {
        let id: String = row.try_get("guardrail_id").unwrap_or_default();
        let action: String = row.try_get("action").unwrap_or_default();
        let count: i64 = row.try_get("n").unwrap_or(0);
        let entry = by_guardrail.entry(id.clone()).or_insert(EventCounts {
            guardrail_id: id,
            block: 0,
            flag: 0,
            mask: 0,
            total: 0,
        });
        match action.as_str() {
            "block" => entry.block += count,
            "flag" => entry.flag += count,
            "mask" => entry.mask += count,
            _ => {}
        }
        entry.total += count;
    }
    let mut counts: Vec<EventCounts> = by_guardrail.into_values().collect();
    counts.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| a.guardrail_id.cmp(&b.guardrail_id))
    });
    Ok(counts)
}

impl ControlPlane {
    /// Store one request's guardrail events in the background (legacy
    /// `createGuardrailEventRecorder`); a failure never reaches the request.
    pub(crate) fn record_guardrail_events(
        &self,
        events: Vec<crate::guardrails::Event>,
        api_key_id: Option<String>,
        request_id: Option<String>,
    ) {
        if events.is_empty() {
            return;
        }
        let control = self.clone();
        tokio::spawn(async move {
            let Some(pool) = control.guardrail_events_pool().await else {
                return;
            };
            let now = now_unix_ms();
            for event in &events {
                if let Err(error) = insert(
                    pool,
                    now,
                    event,
                    api_key_id.as_deref(),
                    request_id.as_deref(),
                )
                .await
                {
                    eprintln!("Rust guardrail event write failed: {error}");
                    return;
                }
            }
            let last = LAST_PRUNE_MS.load(std::sync::atomic::Ordering::Relaxed);
            if now - last >= PRUNE_INTERVAL_MS
                && LAST_PRUNE_MS
                    .compare_exchange(
                        last,
                        now,
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                    )
                    .is_ok()
            {
                if let Err(error) = prune(pool, now).await {
                    eprintln!("Rust guardrail event prune failed: {error}");
                }
            }
        });
    }

    async fn guardrail_events_pool(&self) -> Option<&sqlx::AnyPool> {
        if self.0.native_usage.read().await.is_none() {
            return None;
        }
        self.0.database.sql_pool()
    }

    /// The `guardrails` setting a request runs with.
    pub(crate) async fn guardrail_settings(&self) -> crate::guardrails::GuardrailSettings {
        self.0.global_settings.read().await.guardrails().clone()
    }
}

/// Legacy `createErrorResponse` body.
fn guardrail_error(status: StatusCode, message: &str, kind: &str) -> Response {
    (
        status,
        Json(serde_json::json!({"error": {"message": message, "type": kind}})),
    )
        .into_response()
}

/// `GET /api/guardrails`.
pub async fn get_guardrails(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let settings = control.guardrail_settings().await;
    Json(crate::guardrails::registry_listing(&settings)).into_response()
}

#[derive(Default, Deserialize)]
pub struct EventsQuery {
    pub limit: Option<String>,
    pub since: Option<String>,
    pub guardrail: Option<String>,
}

/// Legacy `z.coerce.number().int().min(1).max(500).default(100)`.
fn parse_limit(raw: Option<&str>) -> Option<i64> {
    let Some(raw) = raw else { return Some(100) };
    let trimmed = raw.trim();
    // `Number("")` is 0, below the minimum.
    let value: f64 = if trimmed.is_empty() {
        0.0
    } else {
        trimmed.parse().ok()?
    };
    (value.fract() == 0.0 && (1.0..=500.0).contains(&value)).then_some(value as i64)
}

/// Legacy `sinceSchema`: epoch milliseconds or an ISO 8601 date/time (a
/// date alone is UTC midnight; a time without an offset reads as UTC).
fn parse_since(raw: &str) -> Option<i64> {
    if raw.len() > 40 {
        return None;
    }
    let trimmed = raw.trim();
    if !trimmed.is_empty() && trimmed.len() <= 16 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return trimmed.parse().ok();
    }
    let parsed = if trimmed.len() == 10 {
        chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
            .ok()?
            .and_hms_opt(0, 0, 0)?
            .and_utc()
            .timestamp_millis()
    } else {
        let normalized = trimmed.replacen(' ', "T", 1);
        match chrono::DateTime::parse_from_rfc3339(&normalized) {
            Ok(at) => at.timestamp_millis(),
            Err(_) => chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f")
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M"))
                .ok()?
                .and_utc()
                .timestamp_millis(),
        }
    };
    (parsed >= 0).then_some(parsed)
}

/// Legacy `/^[a-z0-9][a-z0-9_-]*$/`, at most 64 characters.
fn valid_guardrail_filter(raw: &str) -> bool {
    raw.len() <= 64
        && raw
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && raw
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// `GET /api/guardrails/events`.
pub async fn get_guardrail_events(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let invalid = || {
        guardrail_error(
            StatusCode::BAD_REQUEST,
            "Invalid query parameters",
            "invalid_request",
        )
    };
    let Some(limit) = parse_limit(query.limit.as_deref()) else {
        return invalid();
    };
    let since = match query.since.as_deref() {
        None => None,
        Some(raw) => match parse_since(raw) {
            Some(since) => Some(since),
            None => return invalid(),
        },
    };
    if !query
        .guardrail
        .as_deref()
        .is_none_or(valid_guardrail_filter)
    {
        return invalid();
    }
    let Some(pool) = control.guardrail_events_pool().await else {
        return guardrail_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to read guardrail events",
            "server_error",
        );
    };
    let window_start = now_unix_ms() - SUMMARY_WINDOW_MS;
    let read = async {
        Ok::<_, &'static str>((
            list(pool, limit, since, query.guardrail.as_deref()).await?,
            counts(pool, window_start).await?,
        ))
    };
    match read.await {
        Ok((events, counts)) => Json(serde_json::json!({
            "events": events,
            "counts24h": counts,
            "windowStart": window_start,
            "retentionDays": RETENTION_MS / DAY_MS,
        }))
        .into_response(),
        Err(_) => guardrail_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to read guardrail events",
            "server_error",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_queries_parse_like_the_legacy_schema() {
        assert_eq!(parse_limit(None), Some(100));
        assert_eq!(parse_limit(Some("500")), Some(500));
        assert_eq!(parse_limit(Some("501")), None);
        assert_eq!(parse_limit(Some("2.5")), None);
        assert_eq!(parse_limit(Some("")), None);
        assert_eq!(parse_since("1700000000000"), Some(1_700_000_000_000));
        assert_eq!(parse_since("2026-01-02"), Some(1_767_312_000_000));
        assert_eq!(parse_since("2026-01-02T00:00:00Z"), Some(1_767_312_000_000));
        assert_eq!(
            parse_since("2026-01-02 01:00:00+01:00"),
            Some(1_767_312_000_000)
        );
        assert_eq!(parse_since("yesterday"), None);
        assert!(valid_guardrail_filter("pii-masker"));
        assert!(!valid_guardrail_filter("-pii"));
        assert!(!valid_guardrail_filter("PII"));
    }

    #[tokio::test]
    async fn events_are_listed_newest_first_and_counted() {
        let database =
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap();
        let pool = database.sql_pool().unwrap().clone();
        sqlx::query(CREATE).execute(&pool).await.unwrap();
        let event = |guardrail, action| crate::guardrails::Event {
            guardrail,
            stage: "request",
            action,
            rule_id: None,
        };
        let now = now_unix_ms();
        insert(
            &pool,
            now - 10,
            &event("pii-masker", "mask"),
            Some("k1"),
            Some("r1"),
        )
        .await
        .unwrap();
        insert(&pool, now, &event("credential-masker", "mask"), None, None)
            .await
            .unwrap();
        insert(
            &pool,
            now - RETENTION_MS - 1,
            &event("pii-masker", "mask"),
            None,
            None,
        )
        .await
        .unwrap();
        let rows = list(&pool, 100, None, None).await.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].guardrail_id, "credential-masker");
        assert_eq!(rows[1].api_key_id.as_deref(), Some("k1"));
        let filtered = list(&pool, 1, Some(now - 100), Some("pii-masker"))
            .await
            .unwrap();
        assert_eq!(filtered.len(), 1);
        prune(&pool, now).await.unwrap();
        let counted = counts(&pool, now - SUMMARY_WINDOW_MS).await.unwrap();
        assert_eq!(
            counted,
            vec![
                EventCounts {
                    guardrail_id: "credential-masker".into(),
                    block: 0,
                    flag: 0,
                    mask: 1,
                    total: 1
                },
                EventCounts {
                    guardrail_id: "pii-masker".into(),
                    block: 0,
                    flag: 0,
                    mask: 1,
                    total: 1
                },
            ]
        );
    }
}
