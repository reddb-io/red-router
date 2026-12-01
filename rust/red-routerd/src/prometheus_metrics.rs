//! The opt-in Prometheus scrape endpoint, ported from the legacy
//! `GET /api/metrics` (`src/app/api/metrics/route.ts`), its collector
//! (`src/lib/metrics/collect.ts`, `src/lib/db/metricsAggregates.ts`) and the
//! scrape token (`src/lib/db/metricsToken.ts`, `/api/metrics/token`).
//!
//! Off by default: the endpoint then answers 404 like a missing route. On,
//! it takes either `Authorization: Bearer <scrape token>` or an admin
//! credential. Everything is computed at scrape time from rows the daemon
//! already records: the per-attempt request log (the legacy `usage_history`
//! also has one row per chat attempt) joined with the usage ledger for
//! tokens and priced cost, the provider accounts and their availability. The
//! aggregates are reused for 15 seconds so a fast scraper cannot hammer the
//! database. The token is stored as a SHA-256 digest only.
use super::*;
use crate::prometheus_text::{
    render_prometheus_text, ConnectionRow, CostRow, LatencyRow, MetricsSnapshot, RequestRow,
    TokenRow, PROMETHEUS_CONTENT_TYPE, REQUEST_DURATION_BUCKETS_SECONDS,
};
use std::sync::LazyLock;

pub(crate) const CREATE_STATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_prometheus_metrics (id TEXT PRIMARY KEY, enabled BIGINT NOT NULL, token_sha256 TEXT NOT NULL)";

/// Legacy `MAX_LABEL_PAIRS`: provider/model pairs beyond this many fold
/// into `model="other"`.
pub(crate) const MAX_LABEL_PAIRS: usize = 200;
const OTHER_MODEL_LABEL: &str = "other";
/// Legacy `AGGREGATE_CACHE_TTL_MS`.
const AGGREGATE_CACHE_TTL: Duration = Duration::from_secs(15);
/// Legacy `PROMETHEUS_TOKEN_PREFIX`.
pub(crate) const TOKEN_PREFIX: &str = "rrm_";

static PROCESS_START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Record the process start for `redrouter_uptime_seconds`.
pub(crate) fn mark_process_start() {
    LazyLock::force(&PROCESS_START);
}

/// The SHA-256 digest a scrape token is stored as.
pub(crate) fn token_digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Requests, tokens and latency of one provider, model and status class.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UsageAggregate {
    pub provider: String,
    pub model: String,
    pub status_class: String,
    pub requests: f64,
    pub tokens_input: f64,
    pub tokens_output: f64,
    pub tokens_cache_read: f64,
    pub tokens_cache_write: f64,
    pub latency_ms_sum: f64,
    /// Cumulative counts for each `REQUEST_DURATION_BUCKETS_SECONDS` bound.
    pub latency_buckets: Vec<f64>,
}

/// Priced cost of one provider and model.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CostAggregate {
    pub provider: String,
    pub model: String,
    pub cost_usd: f64,
}

/// Legacy status class of `queryUsageAggregates`; an attempt without an
/// HTTP status is an `error`.
fn status_class(status: i64) -> String {
    if (100..=599).contains(&status) {
        format!("{}xx", status / 100)
    } else {
        "error".to_owned()
    }
}

/// Legacy `buildLabelFolder`: the `max_pairs` busiest provider/model pairs
/// keep their model, ties broken by name; every other pair folds to
/// `model="other"`.
fn label_folder(usage: &[UsageAggregate], max_pairs: usize) -> HashSet<(String, String)> {
    let mut totals: HashMap<(String, String), f64> = HashMap::new();
    for row in usage {
        *totals
            .entry((row.provider.clone(), row.model.clone()))
            .or_default() += row.requests;
    }
    let mut ranked: Vec<((String, String), f64)> = totals.into_iter().collect();
    ranked.sort_by(|(a, a_requests), (b, b_requests)| {
        b_requests
            .partial_cmp(a_requests)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.1.cmp(&b.1))
    });
    ranked
        .into_iter()
        .take(max_pairs)
        .map(|(pair, _)| pair)
        .collect()
}

/// The aggregate sections of a snapshot.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct FoldedAggregates {
    pub requests: Vec<RequestRow>,
    pub tokens: Vec<TokenRow>,
    pub cost_usd: Vec<CostRow>,
    pub latency: Vec<LatencyRow>,
}

/// Legacy `foldAggregates`: fold raw aggregate rows into the label-capped
/// snapshot sections, sorted by provider and model.
pub(crate) fn fold_aggregates(
    usage: &[UsageAggregate],
    cost: &[CostAggregate],
    max_pairs: usize,
) -> FoldedAggregates {
    let kept = label_folder(usage, max_pairs);
    let fold = |provider: &str, model: &str| -> (String, String) {
        if kept.contains(&(provider.to_owned(), model.to_owned())) {
            (provider.to_owned(), model.to_owned())
        } else {
            (provider.to_owned(), OTHER_MODEL_LABEL.to_owned())
        }
    };
    let bucket_count = REQUEST_DURATION_BUCKETS_SECONDS.len();
    let mut requests: BTreeMap<(String, String, String), f64> = BTreeMap::new();
    let mut tokens: BTreeMap<(String, String), [f64; 4]> = BTreeMap::new();
    let mut latency: BTreeMap<(String, String), (Vec<f64>, f64, f64)> = BTreeMap::new();
    let mut costs: BTreeMap<(String, String), f64> = BTreeMap::new();
    for row in usage {
        let (provider, model) = fold(&row.provider, &row.model);
        *requests
            .entry((provider.clone(), model.clone(), row.status_class.clone()))
            .or_default() += row.requests;
        let token = tokens.entry((provider.clone(), model.clone())).or_default();
        token[0] += row.tokens_input;
        token[1] += row.tokens_output;
        token[2] += row.tokens_cache_read;
        token[3] += row.tokens_cache_write;
        let entry = latency
            .entry((provider, model))
            .or_insert_with(|| (vec![0.0; bucket_count], 0.0, 0.0));
        entry.2 += row.requests;
        entry.1 += row.latency_ms_sum;
        for (index, bucket) in entry.0.iter_mut().enumerate() {
            *bucket += row.latency_buckets.get(index).copied().unwrap_or(0.0);
        }
    }
    for row in cost {
        *costs.entry(fold(&row.provider, &row.model)).or_default() += row.cost_usd;
    }
    FoldedAggregates {
        requests: requests
            .into_iter()
            .map(|((provider, model, status_class), count)| RequestRow {
                provider,
                model,
                status_class,
                count,
            })
            .collect(),
        tokens: tokens
            .into_iter()
            .flat_map(|((provider, model), counts)| {
                ["input", "output", "cache_read", "cache_write"]
                    .into_iter()
                    .zip(counts)
                    .map(move |(direction, count)| TokenRow {
                        provider: provider.clone(),
                        model: model.clone(),
                        direction: direction.to_owned(),
                        count,
                    })
            })
            .collect(),
        cost_usd: costs
            .into_iter()
            .map(|((provider, model), value)| CostRow {
                provider,
                model,
                value,
            })
            .collect(),
        latency: latency
            .into_iter()
            .map(|((provider, model), (buckets, sum_ms, count))| LatencyRow {
                provider,
                model,
                buckets,
                sum_seconds: sum_ms / 1000.0,
                count,
            })
            .collect(),
    }
}

/// The cached aggregate part of a snapshot (legacy `AggregateSnapshot`).
type CachedAggregates = (FoldedAggregates, Vec<ConnectionRow>);

/// The cached aggregates of a control plane (keyed by its identity, so two
/// control planes in one process never share a snapshot).
type CacheEntry = (usize, Instant, Arc<CachedAggregates>);

static CACHE: LazyLock<tokio::sync::Mutex<Option<CacheEntry>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(None));

fn label(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        "unknown".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The scrape endpoint's state: whether it is on, and the token digest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MetricsState {
    pub enabled: bool,
    pub token_sha256: String,
}

async fn ensure_state(pool: &sqlx::AnyPool) -> Result<(), &'static str> {
    sqlx::query(CREATE_STATE)
        .execute(pool)
        .await
        .map_err(|_| "cannot read metrics settings")?;
    Ok(())
}

impl ControlPlane {
    async fn metrics_state(&self) -> Result<MetricsState, &'static str> {
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or("metrics settings unavailable")?;
        ensure_state(pool).await?;
        let row = sqlx::query(
            "SELECT enabled, token_sha256 FROM redrouter_prometheus_metrics WHERE id='config'",
        )
        .fetch_optional(pool)
        .await
        .map_err(|_| "cannot read metrics settings")?;
        let Some(row) = row else {
            return Ok(MetricsState::default());
        };
        Ok(MetricsState {
            enabled: row
                .try_get::<i64, _>("enabled")
                .map_err(|_| "cannot read metrics settings")?
                != 0,
            token_sha256: row
                .try_get("token_sha256")
                .map_err(|_| "cannot read metrics settings")?,
        })
    }

    async fn store_metrics_state(&self, state: &MetricsState) -> Result<(), &'static str> {
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or("metrics settings unavailable")?;
        ensure_state(pool).await?;
        sqlx::query("INSERT INTO redrouter_prometheus_metrics (id, enabled, token_sha256) VALUES ('config', $1, $2) ON CONFLICT (id) DO UPDATE SET enabled = $1, token_sha256 = $2")
            .bind(i64::from(state.enabled))
            .bind(&state.token_sha256)
            .execute(pool)
            .await
            .map_err(|_| "cannot write metrics settings")?;
        Ok(())
    }

    /// Legacy `queryUsageAggregates` and `queryCostAggregates` over the
    /// request log and the usage ledger, over all retained history.
    async fn metrics_aggregates(
        &self,
    ) -> Result<(Vec<UsageAggregate>, Vec<CostAggregate>), &'static str> {
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or("metrics data unavailable")?;
        let buckets = REQUEST_DURATION_BUCKETS_SECONDS
            .iter()
            .enumerate()
            .map(|(index, bound)| {
                format!(
                    "CAST(SUM(CASE WHEN r.duration_ms <= {} THEN 1 ELSE 0 END) AS BIGINT) AS b{index}",
                    (bound * 1000.0).round() as i64
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT r.provider AS provider, r.model AS model, r.status AS status, CAST(COUNT(*) AS BIGINT) AS requests, CAST(COALESCE(SUM(l.tokens_input), 0) AS BIGINT) AS tokens_input, CAST(COALESCE(SUM(l.tokens_output), 0) AS BIGINT) AS tokens_output, CAST(COALESCE(SUM(l.tokens_cache_read), 0) AS BIGINT) AS tokens_cache_read, CAST(COALESCE(SUM(l.tokens_cache_creation), 0) AS BIGINT) AS tokens_cache_write, CAST(COALESCE(SUM(r.duration_ms), 0) AS BIGINT) AS latency_ms_sum, {buckets}, CAST(COALESCE(SUM(CASE WHEN l.pricing_known = 1 THEN l.amount_microusd ELSE 0 END), 0) AS BIGINT) AS cost_microusd, CAST(COALESCE(SUM(CASE WHEN l.pricing_known = 1 THEN 1 ELSE 0 END), 0) AS BIGINT) AS priced FROM redrouter_request_log r LEFT JOIN redrouter_usage_ledger l ON r.usage_event_id <> '' AND l.event_id = r.usage_event_id GROUP BY r.provider, r.model, r.status"
        );
        let rows = sqlx::query(&sql)
            .fetch_all(pool)
            .await
            .map_err(|_| "cannot read metrics data")?;
        let mut usage: BTreeMap<(String, String, String), UsageAggregate> = BTreeMap::new();
        let mut cost: BTreeMap<(String, String), f64> = BTreeMap::new();
        let number = |row: &sqlx::any::AnyRow, column: &str| -> Result<f64, &'static str> {
            row.try_get::<i64, _>(column)
                .map(|value| value as f64)
                .map_err(|_| "cannot read metrics data")
        };
        for row in &rows {
            let provider = label(
                &row.try_get::<String, _>("provider")
                    .map_err(|_| "cannot read metrics data")?,
            );
            let model = label(
                &row.try_get::<String, _>("model")
                    .map_err(|_| "cannot read metrics data")?,
            );
            let class = status_class(
                row.try_get::<i64, _>("status")
                    .map_err(|_| "cannot read metrics data")?,
            );
            let entry = usage
                .entry((provider.clone(), model.clone(), class.clone()))
                .or_insert_with(|| UsageAggregate {
                    provider: provider.clone(),
                    model: model.clone(),
                    status_class: class,
                    latency_buckets: vec![0.0; REQUEST_DURATION_BUCKETS_SECONDS.len()],
                    ..UsageAggregate::default()
                });
            entry.requests += number(row, "requests")?;
            entry.tokens_input += number(row, "tokens_input")?;
            entry.tokens_output += number(row, "tokens_output")?;
            entry.tokens_cache_read += number(row, "tokens_cache_read")?;
            entry.tokens_cache_write += number(row, "tokens_cache_write")?;
            entry.latency_ms_sum += number(row, "latency_ms_sum")?;
            for index in 0..REQUEST_DURATION_BUCKETS_SECONDS.len() {
                entry.latency_buckets[index] += number(row, &format!("b{index}"))?;
            }
            if number(row, "priced")? > 0.0 {
                *cost.entry((provider, model)).or_default() +=
                    number(row, "cost_microusd")? / 1_000_000.0;
            }
        }
        Ok((
            usage.into_values().collect(),
            cost.into_iter()
                .map(|((provider, model), cost_usd)| CostAggregate {
                    provider,
                    model,
                    cost_usd,
                })
                .collect(),
        ))
    }

    /// Legacy `collectConnectionCounts`: accounts per provider by status.
    async fn metrics_connections(&self) -> Vec<ConnectionRow> {
        let Ok(providers) = self.0.database.providers().await else {
            return Vec::new();
        };
        let now = unix_time_ms()
            .ok()
            .and_then(|now| u64::try_from(now).ok())
            .unwrap_or_default();
        let mut counts: BTreeMap<(String, &'static str), f64> = BTreeMap::new();
        for provider in &providers {
            let status = if !provider.enabled {
                "disabled"
            } else {
                match self.availability_for(&provider.id).await.status().await {
                    Ok(status)
                        if status.terminal_status.is_some()
                            || status.connection_cooldown_until_unix_ms > now =>
                    {
                        "unavailable"
                    }
                    Ok(_) => "active",
                    Err(_) => return Vec::new(),
                }
            };
            *counts
                .entry((label(&provider.provider), status))
                .or_default() += 1.0;
        }
        counts
            .into_iter()
            .map(|((provider, status), count)| ConnectionRow {
                provider,
                status: status.to_owned(),
                count,
            })
            .collect()
    }

    /// Legacy `collectMetrics`. Provider-level breakers are not reported:
    /// the native breakers are per account, which the legacy collector
    /// skips (`<provider>::conn::<id>`).
    pub(crate) async fn collect_metrics(&self) -> Result<MetricsSnapshot, &'static str> {
        let cached = {
            let owner = Arc::as_ptr(&self.0) as usize;
            let mut cache = CACHE.lock().await;
            match cache.as_ref().filter(|(cached_owner, at, _)| {
                *cached_owner == owner && at.elapsed() < AGGREGATE_CACHE_TTL
            }) {
                Some((_, _, value)) => value.clone(),
                None => {
                    let (usage, cost) = self.metrics_aggregates().await?;
                    let value = Arc::new((
                        fold_aggregates(&usage, &cost, MAX_LABEL_PAIRS),
                        self.metrics_connections().await,
                    ));
                    *cache = Some((owner, Instant::now(), value.clone()));
                    value
                }
            }
        };
        let (folded, connections) = cached.as_ref();
        Ok(MetricsSnapshot {
            requests: folded.requests.clone(),
            tokens: folded.tokens.clone(),
            cost_usd: folded.cost_usd.clone(),
            latency: folded.latency.clone(),
            breakers: Vec::new(),
            connections: connections.clone(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            uptime_seconds: PROCESS_START.elapsed().as_secs() as f64,
        })
    }
}

fn not_found() -> Response {
    api_error(StatusCode::NOT_FOUND, "Not found")
}

/// Legacy `bearerToken`: `Bearer <token>`, case-insensitive scheme.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(char::is_whitespace)?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && !token.contains(char::is_whitespace))
    .then_some(token)
}

/// `GET /api/metrics`: the Prometheus text exposition.
pub async fn scrape(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return not_found();
    };
    let Ok(settings) = control.metrics_state().await else {
        return not_found();
    };
    if !settings.enabled {
        return not_found();
    }
    let token_matches = !settings.token_sha256.is_empty()
        && bearer_token(&headers).is_some_and(|token| {
            bool::from(
                token_digest(token)
                    .as_bytes()
                    .ct_eq(settings.token_sha256.as_bytes()),
            )
        });
    if !token_matches && control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    match control.collect_metrics().await {
        Ok(snapshot) => (
            [
                (header::CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE),
                (header::CACHE_CONTROL, "no-store"),
            ],
            render_prometheus_text(&snapshot),
        )
            .into_response(),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not collect metrics",
        ),
    }
}

fn no_store(value: serde_json::Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

/// `GET /api/metrics/token`: whether a scrape token exists.
pub async fn token_state(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    match control.metrics_state().await {
        Ok(settings) => {
            no_store(serde_json::json!({"hasToken": !settings.token_sha256.is_empty()}))
        }
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read the metrics token state",
        ),
    }
}

/// `POST /api/metrics/token`: mint a token, replacing any previous one; the
/// plaintext is returned once.
pub async fn mint_token(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let result: Result<String, &'static str> = async {
        let token = format!("{TOKEN_PREFIX}{}", random_token(32)?);
        let _mutation = control.0.mutation.lock().await;
        let mut settings = control.metrics_state().await?;
        settings.token_sha256 = token_digest(&token);
        control.store_metrics_state(&settings).await?;
        Ok(token)
    }
    .await;
    match result {
        Ok(token) => {
            control
                .record_audit_event::<serde_json::Value>(
                    AuditContext {
                        action: "metrics.token_generated",
                        actor: &actor,
                        tenant_id: "red",
                        target: "metrics",
                        resource_type: "metrics_token",
                    },
                    None,
                    None,
                )
                .await;
            no_store(serde_json::json!({"token": token, "hasToken": true}))
        }
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not generate the metrics token",
        ),
    }
}

/// `DELETE /api/metrics/token`: revoke the scrape token.
pub async fn revoke_token(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let result: Result<(), &'static str> = async {
        let _mutation = control.0.mutation.lock().await;
        let mut settings = control.metrics_state().await?;
        settings.token_sha256.clear();
        control.store_metrics_state(&settings).await
    }
    .await;
    match result {
        Ok(()) => {
            control
                .record_audit_event::<serde_json::Value>(
                    AuditContext {
                        action: "metrics.token_revoked",
                        actor: &actor,
                        tenant_id: "red",
                        target: "metrics",
                        resource_type: "metrics_token",
                    },
                    None,
                    None,
                )
                .await;
            no_store(serde_json::json!({"hasToken": false}))
        }
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not revoke the metrics token",
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsSettingsInput {
    enabled: bool,
}

/// `GET /api/admin/prometheus`: the legacy `prometheusMetricsEnabled` switch.
pub async fn get_settings(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    match control.metrics_state().await {
        Ok(settings) => no_store(serde_json::json!({
            "enabled": settings.enabled,
            "hasToken": !settings.token_sha256.is_empty(),
        })),
        Err(_) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Metrics settings unavailable",
        ),
    }
}

/// `PUT /api/admin/prometheus`: turn the scrape endpoint on or off.
pub async fn put_settings(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Json(input): Json<MetricsSettingsInput>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let result: Result<MetricsState, &'static str> = async {
        let _mutation = control.0.mutation.lock().await;
        let mut settings = control.metrics_state().await?;
        settings.enabled = input.enabled;
        control.store_metrics_state(&settings).await?;
        Ok(settings)
    }
    .await;
    match result {
        Ok(settings) => {
            control
                .record_audit_event(
                    AuditContext {
                        action: "metrics.settings_update",
                        actor: &actor,
                        tenant_id: "red",
                        target: "metrics",
                        resource_type: "metrics_settings",
                    },
                    None,
                    Some(&serde_json::json!({"enabled": settings.enabled})),
                )
                .await;
            no_store(serde_json::json!({
                "enabled": settings.enabled,
                "hasToken": !settings.token_sha256.is_empty(),
            }))
        }
        Err(_) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Metrics settings unavailable",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(provider: &str, model: &str, class: &str, requests: f64) -> UsageAggregate {
        UsageAggregate {
            provider: provider.into(),
            model: model.into(),
            status_class: class.into(),
            requests,
            tokens_input: requests * 10.0,
            tokens_output: requests,
            tokens_cache_read: 0.0,
            tokens_cache_write: 0.0,
            latency_ms_sum: requests * 500.0,
            latency_buckets: vec![requests; REQUEST_DURATION_BUCKETS_SECONDS.len()],
        }
    }

    #[test]
    fn status_classes_follow_the_legacy_query() {
        assert_eq!(status_class(200), "2xx");
        assert_eq!(status_class(429), "4xx");
        assert_eq!(status_class(503), "5xx");
        assert_eq!(status_class(0), "error");
        assert_eq!(status_class(600), "error");
    }

    // tests/unit/metrics-collect.test.ts semantics: the busiest pairs keep
    // their model, the rest fold to `other` while provider totals stay exact.
    #[test]
    fn aggregates_fold_beyond_the_label_cap() {
        let rows = [
            usage("openrouter", "a", "2xx", 5.0),
            usage("openrouter", "a", "5xx", 1.0),
            usage("openrouter", "b", "2xx", 3.0),
            usage("openrouter", "c", "2xx", 1.0),
            usage("cf", "d", "2xx", 1.0),
        ];
        let cost = [
            CostAggregate {
                provider: "openrouter".into(),
                model: "c".into(),
                cost_usd: 0.5,
            },
            CostAggregate {
                provider: "cf".into(),
                model: "d".into(),
                cost_usd: 0.25,
            },
        ];
        let folded = fold_aggregates(&rows, &cost, 2);
        let requests: Vec<_> = folded
            .requests
            .iter()
            .map(|row| {
                (
                    row.provider.as_str(),
                    row.model.as_str(),
                    row.status_class.as_str(),
                    row.count,
                )
            })
            .collect();
        // a (6) and b (3) are kept; c and d tie at 1 and fold.
        assert_eq!(
            requests,
            [
                ("cf", "other", "2xx", 1.0),
                ("openrouter", "a", "2xx", 5.0),
                ("openrouter", "a", "5xx", 1.0),
                ("openrouter", "b", "2xx", 3.0),
                ("openrouter", "other", "2xx", 1.0),
            ]
        );
        assert_eq!(folded.tokens.len(), 4 * 4);
        assert_eq!(folded.tokens[0].direction, "input");
        assert_eq!(folded.tokens[0].count, 10.0);
        let latency = folded
            .latency
            .iter()
            .find(|row| row.provider == "openrouter" && row.model == "a")
            .unwrap();
        assert_eq!(latency.count, 6.0);
        assert_eq!(latency.sum_seconds, 3.0);
        assert_eq!(latency.buckets[0], 6.0);
        let costs: Vec<_> = folded
            .cost_usd
            .iter()
            .map(|row| (row.provider.as_str(), row.model.as_str(), row.value))
            .collect();
        assert_eq!(costs, [("cf", "other", 0.25), ("openrouter", "other", 0.5)]);
    }

    #[test]
    fn scrape_tokens_are_read_from_a_bearer_header() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "bearer rrm_abc".parse().unwrap());
        assert_eq!(bearer_token(&headers), Some("rrm_abc"));
        headers.insert(header::AUTHORIZATION, "Basic rrm_abc".parse().unwrap());
        assert_eq!(bearer_token(&headers), None);
        assert_eq!(token_digest("rrm_abc").len(), 64);
    }
}
