//! Prompt compression analytics (legacy `src/lib/db/compressionAnalytics.ts`
//! and `open-sse/handlers/chatCore/compressionAnalyticsWrite.ts`): one row per
//! compressed request in `redrouter_compression_analytics`, the per-engine
//! rows of a stacked run in `redrouter_compression_engine_breakdown`, and the
//! admin summaries `GET /api/analytics/compression` and
//! `GET /api/context/analytics/engine`.
//!
//! A run that saved tokens (or whose stacked output grew and was reverted,
//! `validation_fallback`) writes its savings row and breakdown; a stacked run
//! that saved nothing writes a `no_savings` skip row, which the saving
//! aggregates leave out, as in the legacy router. Like the request log, the
//! tables live in SQLite with the usage ledger; rows older than 30 days (the
//! legacy `compressionAnalytics` retention) are pruned.
//!
//! Not ported: the provider usage receipt (`actual_*` columns), the
//! estimated USD saving (the legacy priced the saved input tokens with the
//! catalog), the MCP description and context-editing rows and the RTK raw
//! output pointers; the summary reports them as zero.
use super::*;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_compression_analytics (id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp TEXT NOT NULL, combo_id TEXT, compression_combo_id TEXT, engine TEXT, provider TEXT, mode TEXT NOT NULL, original_tokens BIGINT NOT NULL, compressed_tokens BIGINT NOT NULL, tokens_saved BIGINT NOT NULL, duration_ms REAL, request_id TEXT, validation_fallback BIGINT NOT NULL DEFAULT 0, skip_reason TEXT)";
pub(crate) const CREATE_TIME_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_compression_analytics_time ON redrouter_compression_analytics (timestamp)";
pub(crate) const CREATE_BREAKDOWN: &str = "CREATE TABLE IF NOT EXISTS redrouter_compression_engine_breakdown (id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp TEXT NOT NULL, request_id TEXT, engine TEXT NOT NULL, original_tokens BIGINT NOT NULL DEFAULT 0, compressed_tokens BIGINT NOT NULL DEFAULT 0, tokens_saved BIGINT NOT NULL DEFAULT 0, duration_ms BIGINT)";
pub(crate) const CREATE_BREAKDOWN_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_compression_engine_breakdown_engine ON redrouter_compression_engine_breakdown (engine, timestamp)";

/// Legacy `databaseSettings.compressionAnalytics` default, in days.
const RETENTION_DAYS: i64 = 30;
const PRUNE_EVERY: u64 = 100;
static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// One compression run of a request.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    pub(crate) unix_ms: i64,
    /// The routing combo the request named.
    pub(crate) combo_id: Option<String>,
    pub(crate) provider: Option<String>,
    pub(crate) mode: &'static str,
    pub(crate) request_id: String,
    pub(crate) plan: crate::compression_plan::Plan,
    pub(crate) outcome: crate::compression_plan::Outcome,
}

fn iso(unix_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

/// Legacy `writeCompressionAnalytics` and `writeCompressionSkip`.
async fn insert(pool: &sqlx::AnyPool, run: &Run) -> Result<(), &'static str> {
    let Some(stats) = &run.outcome.stats else {
        return Ok(());
    };
    let failed = |_| "cannot write compression analytics";
    let timestamp = iso(run.unix_ms);
    let saved = run.outcome.compressed || stats.fallback_applied;
    let tokens_saved = if saved {
        (stats.original_tokens - stats.compressed_tokens).max(0)
    } else {
        0
    };
    sqlx::query("INSERT INTO redrouter_compression_analytics (timestamp, combo_id, compression_combo_id, engine, provider, mode, original_tokens, compressed_tokens, tokens_saved, duration_ms, request_id, validation_fallback, skip_reason) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)")
        .bind(timestamp.as_str())
        .bind(run.combo_id.as_deref())
        .bind(run.plan.combo)
        .bind(stats.engine)
        .bind(run.provider.as_deref())
        .bind(run.mode)
        .bind(stats.original_tokens)
        .bind(stats.compressed_tokens)
        .bind(tokens_saved)
        .bind(stats.duration_ms)
        .bind(run.request_id.as_str())
        .bind(i64::from(saved && stats.fallback_applied))
        .bind((!saved).then_some("no_savings"))
        .execute(pool)
        .await
        .map_err(failed)?;
    if saved {
        for step in &stats.breakdown {
            sqlx::query("INSERT INTO redrouter_compression_engine_breakdown (timestamp, request_id, engine, original_tokens, compressed_tokens, tokens_saved, duration_ms) VALUES ($1, $2, $3, $4, $5, $6, $7)")
                .bind(timestamp.as_str())
                .bind(run.request_id.as_str())
                .bind(step.engine)
                .bind(step.original_tokens)
                .bind(step.compressed_tokens)
                .bind((step.original_tokens - step.compressed_tokens).max(0))
                .bind(step.duration_ms)
                .execute(pool)
                .await
                .map_err(failed)?;
        }
    }
    Ok(())
}

async fn prune(pool: &sqlx::AnyPool, now_unix_ms: i64) -> Result<(), &'static str> {
    let cutoff = iso(now_unix_ms - RETENTION_DAYS * DAY_MS);
    for table in [
        "redrouter_compression_analytics",
        "redrouter_compression_engine_breakdown",
    ] {
        sqlx::query(&format!("DELETE FROM {table} WHERE timestamp < $1"))
            .bind(cutoff.as_str())
            .execute(pool)
            .await
            .map_err(|_| "cannot prune compression analytics")?;
    }
    Ok(())
}

/// JavaScript `Math.round`.
fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// A JSON number written as JavaScript writes it (no `.0` on whole values).
fn js_value(value: f64) -> serde_json::Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9e15 {
        serde_json::Value::from(value as i64)
    } else {
        serde_json::Value::from(value)
    }
}

const SAVED_PCT: &str = "COALESCE(AVG(CASE WHEN original_tokens > 0 THEN CAST(tokens_saved AS REAL) / original_tokens * 100 ELSE 0.0 END), 0.0)";

fn condition(cutoff: bool, extra: &str) -> String {
    match (cutoff, extra.is_empty()) {
        (true, true) => "WHERE timestamp >= $1".to_owned(),
        (true, false) => format!("WHERE timestamp >= $1 AND {extra}"),
        (false, true) => String::new(),
        (false, false) => format!("WHERE {extra}"),
    }
}

async fn rows(
    pool: &sqlx::AnyPool,
    sql: &str,
    cutoff: Option<&str>,
) -> Result<Vec<sqlx::any::AnyRow>, &'static str> {
    let mut query = sqlx::query(sql);
    if let Some(cutoff) = cutoff {
        query = query.bind(cutoff.to_owned());
    }
    query
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read compression analytics")
}

fn int(row: &sqlx::any::AnyRow, column: &str) -> i64 {
    row.try_get::<i64, _>(column).unwrap_or(0)
}

fn real(row: &sqlx::any::AnyRow, column: &str) -> f64 {
    row.try_get::<f64, _>(column)
        .or_else(|_| row.try_get::<i64, _>(column).map(|value| value as f64))
        .unwrap_or(0.0)
}

fn text(row: &sqlx::any::AnyRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column).ok().flatten()
}

/// Legacy `getCompressionAnalyticsSummary`: the saving aggregates count
/// saving rows only; skip rows are reported apart.
pub(crate) async fn summary(
    pool: &sqlx::AnyPool,
    since: Option<&str>,
    now_unix_ms: i64,
) -> Result<serde_json::Value, &'static str> {
    let days = match since {
        Some("24h") => Some(1),
        Some("7d") => Some(7),
        Some("30d") => Some(30),
        _ => None,
    };
    let cutoff = days.map(|days| iso(now_unix_ms - days * DAY_MS));
    let cutoff = cutoff.as_deref();
    let saving = condition(cutoff.is_some(), "skip_reason IS NULL");
    let skipped = condition(cutoff.is_some(), "skip_reason IS NOT NULL");
    let table = "redrouter_compression_analytics";

    let scalar = rows(pool, &format!("SELECT COUNT(*) AS total, COALESCE(SUM(tokens_saved), 0) AS saved, {SAVED_PCT} AS pct, COALESCE(AVG(duration_ms), 0.0) AS duration FROM {table} {saving}"), cutoff).await?;
    let scalar = scalar.first();

    let mut by_mode = serde_json::Map::new();
    for row in rows(pool, &format!("SELECT mode, COUNT(*) AS cnt, COALESCE(SUM(tokens_saved), 0) AS saved, {SAVED_PCT} AS pct FROM {table} {saving} GROUP BY mode"), cutoff).await? {
        by_mode.insert(
            text(&row, "mode").unwrap_or_default(),
            serde_json::json!({"count": int(&row, "cnt"), "tokensSaved": int(&row, "saved"), "avgSavingsPct": js_round(real(&row, "pct")), "skipped": 0}),
        );
    }
    for row in rows(
        pool,
        &format!("SELECT mode, COUNT(*) AS cnt FROM {table} {skipped} GROUP BY mode"),
        cutoff,
    )
    .await?
    {
        let entry = by_mode
            .entry(text(&row, "mode").unwrap_or_default())
            .or_insert_with(|| serde_json::json!({"count": 0, "tokensSaved": 0, "avgSavingsPct": 0, "skipped": 0}));
        entry["skipped"] = serde_json::Value::from(int(&row, "cnt"));
    }

    let mut by_engine = serde_json::Map::new();
    for row in rows(pool, &format!("SELECT COALESCE(engine, mode) AS engine, COUNT(*) AS cnt, COALESCE(SUM(tokens_saved), 0) AS saved, {SAVED_PCT} AS pct FROM {table} {saving} GROUP BY COALESCE(engine, mode)"), cutoff).await? {
        by_engine.insert(
            text(&row, "engine").unwrap_or_default(),
            serde_json::json!({"count": int(&row, "cnt"), "tokensSaved": int(&row, "saved"), "avgSavingsPct": js_round(real(&row, "pct"))}),
        );
    }

    let mut by_combo = serde_json::Map::new();
    let combo_where = condition(
        cutoff.is_some(),
        "skip_reason IS NULL AND compression_combo_id IS NOT NULL",
    );
    for row in rows(pool, &format!("SELECT compression_combo_id AS combo, COUNT(*) AS cnt, COALESCE(SUM(tokens_saved), 0) AS saved FROM {table} {combo_where} GROUP BY compression_combo_id ORDER BY cnt DESC"), cutoff).await? {
        by_combo.insert(
            text(&row, "combo").unwrap_or_else(|| "unknown".to_owned()),
            serde_json::json!({"count": int(&row, "cnt"), "tokensSaved": int(&row, "saved")}),
        );
    }

    let mut by_provider = serde_json::Map::new();
    for row in rows(pool, &format!("SELECT provider, COUNT(*) AS cnt, COALESCE(SUM(tokens_saved), 0) AS saved FROM {table} {saving} GROUP BY provider ORDER BY cnt DESC"), cutoff).await? {
        by_provider.insert(
            text(&row, "provider").unwrap_or_else(|| "unknown".to_owned()),
            serde_json::json!({"count": int(&row, "cnt"), "tokensSaved": int(&row, "saved")}),
        );
    }

    // The last 24 hours, one bucket per hour, oldest first.
    let mut hours: Vec<(String, i64, i64)> = (0..24)
        .rev()
        .map(|back| {
            let at = now_unix_ms - back * 60 * 60 * 1000;
            let hour = chrono::DateTime::from_timestamp_millis(at)
                .unwrap_or_default()
                .format("%Y-%m-%dT%H:00:00Z")
                .to_string();
            (hour, 0, 0)
        })
        .collect();
    let day_ago = iso(now_unix_ms - DAY_MS);
    for row in rows(pool, &format!("SELECT strftime('%Y-%m-%dT%H:00:00Z', timestamp) AS hour, COUNT(*) AS cnt, COALESCE(SUM(tokens_saved), 0) AS saved FROM {table} WHERE timestamp >= $1 AND skip_reason IS NULL GROUP BY hour ORDER BY hour ASC"), Some(&day_ago)).await? {
        let hour = text(&row, "hour").unwrap_or_default();
        if let Some(bucket) = hours.iter_mut().find(|(name, _, _)| *name == hour) {
            bucket.1 = int(&row, "cnt");
            bucket.2 = int(&row, "saved");
        }
    }
    let last24h: Vec<serde_json::Value> = hours
        .into_iter()
        .map(|(hour, count, saved)| serde_json::json!({"hour": hour, "count": count, "tokensSaved": saved}))
        .collect();

    let fallback_where = condition(
        cutoff.is_some(),
        "skip_reason IS NULL AND validation_fallback = 1",
    );
    let fallbacks = rows(
        pool,
        &format!("SELECT COUNT(*) AS cnt FROM {table} {fallback_where}"),
        cutoff,
    )
    .await?;

    let mut by_reason = serde_json::Map::new();
    let mut total_skipped = 0;
    for row in rows(pool, &format!("SELECT skip_reason AS reason, COUNT(*) AS cnt FROM {table} {skipped} GROUP BY skip_reason"), cutoff).await? {
        let count = int(&row, "cnt");
        total_skipped += count;
        by_reason.insert(
            text(&row, "reason").unwrap_or_else(|| "unknown".to_owned()),
            serde_json::Value::from(count),
        );
    }

    Ok(serde_json::json!({
        "totalRequests": scalar.map_or(0, |row| int(row, "total")),
        "totalTokensSaved": scalar.map_or(0, |row| int(row, "saved")),
        "avgSavingsPct": scalar.map_or(0, |row| js_round(real(row, "pct"))),
        "avgDurationMs": scalar.map_or(0, |row| js_round(real(row, "duration"))),
        "byMode": by_mode,
        "byEngine": by_engine,
        "byCompressionCombo": by_combo,
        "byProvider": by_provider,
        "last24h": last24h,
        "totalSkipped": total_skipped,
        "bySkipReason": by_reason,
        "validationFallbacks": fallbacks.first().map_or(0, |row| int(row, "cnt")),
        "realUsage": {
            "requestsWithReceipts": 0,
            "promptTokens": 0,
            "completionTokens": 0,
            "totalTokens": 0,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
            "estimatedUsdSaved": 0,
            "bySource": {},
        },
        "mcpDescriptionCompression": {"snapshots": 0, "estimatedTokensSaved": 0},
    }))
}

/// Legacy `getPerEngineAnalytics`: the engine's stacked breakdown rows plus
/// its single-engine rows of requests without a breakdown.
pub(crate) async fn engine_summary(
    pool: &sqlx::AnyPool,
    engine: &str,
    days: i64,
    now_unix_ms: i64,
) -> Result<serde_json::Value, &'static str> {
    let since = iso(now_unix_ms - days.saturating_mul(DAY_MS));
    let failed = |_| "cannot read compression analytics";
    let breakdown = sqlx::query("SELECT COUNT(*) AS runs, COALESCE(SUM(original_tokens), 0) AS original, COALESCE(SUM(compressed_tokens), 0) AS compressed, COALESCE(SUM(tokens_saved), 0) AS saved FROM redrouter_compression_engine_breakdown WHERE engine = $1 AND timestamp >= $2")
        .bind(engine)
        .bind(since.as_str())
        .fetch_one(pool)
        .await
        .map_err(failed)?;
    let single = sqlx::query("SELECT COUNT(*) AS runs, COALESCE(SUM(original_tokens), 0) AS original, COALESCE(SUM(compressed_tokens), 0) AS compressed, COALESCE(SUM(tokens_saved), 0) AS saved FROM redrouter_compression_analytics WHERE COALESCE(engine, mode) = $1 AND timestamp >= $2 AND (request_id IS NULL OR request_id NOT IN (SELECT request_id FROM redrouter_compression_engine_breakdown WHERE request_id IS NOT NULL))")
        .bind(engine)
        .bind(since.as_str())
        .fetch_one(pool)
        .await
        .map_err(failed)?;
    let sum = |column: &str| int(&breakdown, column) + int(&single, column);
    let (original, compressed) = (sum("original"), sum("compressed"));
    let average = if original > 0 {
        js_round((original - compressed) as f64 / original as f64 * 1000.0) as f64 / 10.0
    } else {
        0.0
    };
    Ok(serde_json::json!({
        "engineId": engine,
        "runs": sum("runs"),
        "tokensSaved": sum("saved").max(0),
        "avgSavingsPercent": js_value(average),
        "days": days,
    }))
}

impl ControlPlane {
    /// Write one compression run in the background, off the request path
    /// (legacy chatCore awaited it before dispatch, but a failure never
    /// failed the request either).
    pub(crate) fn record_compression(&self, run: Run) {
        let control = self.clone();
        tokio::spawn(async move {
            if control.0.native_usage.read().await.is_none() {
                return;
            }
            let Some(pool) = control.0.database.sql_pool() else {
                return;
            };
            if let Err(error) = insert(pool, &run).await {
                eprintln!("Rust compression analytics write failed: {error}");
            }
            if WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % PRUNE_EVERY
                == PRUNE_EVERY - 1
            {
                if let Err(error) = prune(pool, run.unix_ms).await {
                    eprintln!("Rust compression analytics prune failed: {error}");
                }
            }
        });
    }

    async fn compression_analytics_pool(&self) -> Option<&sqlx::AnyPool> {
        if self.0.native_usage.read().await.is_none() {
            return None;
        }
        self.0.database.sql_pool()
    }
}

fn analytics_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

#[derive(Default, Deserialize)]
pub struct SummaryQuery {
    pub since: Option<String>,
}

/// `GET /api/analytics/compression?since=24h|7d|30d|all` (default 24h; an
/// unknown value reads as 24h).
pub async fn get_compression_analytics(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<SummaryQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return analytics_error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let since = match query.since.as_deref() {
        Some(since @ ("24h" | "7d" | "30d")) => Some(since),
        Some("all") => None,
        _ => Some("24h"),
    };
    let Some(pool) = control.compression_analytics_pool().await else {
        return analytics_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
    };
    match summary(pool, since, now_unix_ms()).await {
        Ok(summary) => Json(summary).into_response(),
        Err(_) => analytics_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error"),
    }
}

#[derive(Default, Deserialize)]
pub struct EngineQuery {
    #[serde(rename = "engineId")]
    pub engine_id: Option<String>,
    pub days: Option<String>,
}

/// `GET /api/context/analytics/engine?engineId=&days=` (days default 7,
/// at least 1).
pub async fn get_engine_analytics(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<EngineQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return analytics_error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let Some(engine) = query
        .engine_id
        .as_deref()
        .filter(|engine| !engine.is_empty())
    else {
        return analytics_error(
            StatusCode::BAD_REQUEST,
            "engineId query parameter is required",
        );
    };
    // Legacy `Math.max(1, Math.floor(Number(days))) || 7`, bounded to ten years.
    let days = query
        .days
        .as_deref()
        .filter(|days| !days.is_empty())
        .and_then(|days| days.trim().parse::<f64>().ok())
        .filter(|days| days.is_finite())
        .map_or(7, |days| (days.floor().max(1.0) as i64).min(3650));
    let Some(pool) = control.compression_analytics_pool().await else {
        return analytics_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
    };
    match engine_summary(pool, engine, days, now_unix_ms()).await {
        Ok(summary) => Json(summary).into_response(),
        Err(_) => analytics_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error"),
    }
}
