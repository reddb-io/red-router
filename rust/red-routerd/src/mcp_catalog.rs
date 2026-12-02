//! The management MCP catalog tools over native state (legacy
//! `open-sse/mcp-server/server.ts` handlers, `tools/advancedTools.ts` and the
//! settings tools of `tools/compressionTools.ts`).
//!
//! Each tool keeps the legacy result shape and audit record. Where the
//! legacy called a dashboard route, the tool reads the native equivalent in
//! process as the caller (`/api/admin/combos`, `/api/admin/providers`,
//! `/api/admin/provider-quotas`, `/api/usage/analytics`,
//! `/api/admin/usage/breakdown`, `/api/admin/request-log/{id}/explain`);
//! the compression tools read and write the `compression` global setting
//! and the compression analytics directly, as the legacy tools wrote its
//! database directly.
//!
//! Where the legacy handler read a field its source route never returned
//! (so it always answered empty, `null`, `CLOSED` or zero), the tool reports
//! the native value under the legacy field name instead: the health tool's
//! circuit breakers are the native provider breakers (one per connection,
//! from `/api/admin/provider-health`) and its rate limits the connections in
//! a cooldown or with a model lockout; a combo's metrics are aggregated from
//! the request log (`ops`); the simulated and provider breaker states are
//! the worst breaker state of the provider family's connections; the cost
//! report, session snapshot and budget guard read the analytics `summary`
//! totals (the snapshot and the guard over the legacy default 30-day range,
//! which the legacy `period=session` never changed), and the snapshot's
//! errors and fallbacks come from the request log summary; the provider
//! metrics come from the request log's latency rows of the last 30 days.
//! The per-provider and per-model rows come from the native usage breakdown.
//!
//! Native mappings: a combo's name is its id, a target's provider is its
//! connection's provider family (a nested combo is `combo`), quota entries
//! are the enabled provider connections with the tighter of their session
//! and weekly windows, and a combo test calls each target through
//! `/v1/providers/{connection}/chat/completions`. Refused where the native
//! router has no such setting: an auto-mode sub-strategy, the compression
//! auto trigger, MCP description compression and Caveman output mode; the
//! router keeps only the seeded default compression combo, and has no
//! compression cache statistics table (reported as the legacy reports an
//! empty one).

use super::*;
use std::time::Duration;

#[path = "mcp_catalog_ops.rs"]
mod ops;
#[path = "mcp_catalog_skills.rs"]
mod skills;

/// Legacy `apiFetch` timeout of the advanced tools.
const ADVANCED_TIMEOUT: Duration = Duration::from_secs(30);

/// Legacy `ROUTING_STRATEGY_VALUES`.
const ROUTING_STRATEGIES: [&str; 20] = [
    "priority",
    "weighted",
    "round-robin",
    "context-relay",
    "fill-first",
    "p2c",
    "random",
    "least-used",
    "cost-optimized",
    "reset-aware",
    "reset-window",
    "headroom",
    "quota-weighted",
    "strict-random",
    "auto",
    "lkgp",
    "context-optimized",
    "cache-optimized",
    "fusion",
    "pipeline",
];
/// Legacy `AUTO_ROUTING_STRATEGY_VALUES`.
const AUTO_ROUTING_STRATEGIES: [&str; 9] = [
    "rules",
    "score",
    "cost",
    "eco",
    "latency",
    "fast",
    "sla-aware",
    "sla",
    "lkgp",
];
/// Legacy compression modes (`compressionConfigureInput`).
const COMPRESSION_MODES: [&str; 9] = [
    "off",
    "lite",
    "standard",
    "aggressive",
    "ultra",
    "rtk",
    "codex-responses",
    "stacked",
    "omniglyph",
];
const TASK_TYPES: [&str; 6] = [
    "coding",
    "review",
    "planning",
    "analysis",
    "debugging",
    "documentation",
];

/// Legacy `TASK_FITNESS`: preferred providers and name traits per task.
fn task_fitness(task: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match task {
        "review" => (&["claude", "gemini", "openai"], &["analytical", "thorough"]),
        "planning" => (
            &["gemini", "claude", "openai"],
            &["reasoning", "structured"],
        ),
        "analysis" => (&["gemini", "claude"], &["deep-reasoning", "large-context"]),
        "debugging" => (&["claude", "deepseek", "codex"], &["code-aware", "fast"]),
        "documentation" => (&["gemini", "claude", "openai"], &["clear", "structured"]),
        _ => (
            &["claude", "deepseek", "codex"],
            &["fast", "code-optimized"],
        ),
    }
}

/// When the process started (the legacy `process.uptime()` origin).
pub(super) static PROCESS_STARTED: LazyLock<std::time::Instant> =
    LazyLock::new(std::time::Instant::now);

/// The session budget guard (legacy in-memory `activeBudgetGuard`).
struct BudgetGuard {
    max_cost: f64,
    action: String,
    spent: f64,
}

static BUDGET_GUARD: LazyLock<Mutex<Option<BudgetGuard>>> = LazyLock::new(|| Mutex::new(None));

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A JavaScript number: integral values print without a fraction.
fn num(value: f64) -> Value {
    if !value.is_finite() {
        Value::Null
    } else if value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// JavaScript `Math.round(value * 10000) / 10000`.
fn round4(value: f64) -> f64 {
    (value * 10_000.0 + 0.5).floor() / 10_000.0
}

/// The advanced tools' `toNumber`: finite numbers and numeric strings.
fn number(value: &Value, fallback: f64) -> f64 {
    let parsed = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    parsed
        .filter(|number| number.is_finite())
        .unwrap_or(fallback)
}

fn text<'a>(args: &'a Args, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn iso(unix_ms: i64) -> String {
    crate::control_plane::proxy_registry::iso(unix_ms)
}

/// A management read as the caller: the legacy `omniRouteFetch` error
/// (`RedRouter API error [...]`), or with `advanced` the advanced tools'
/// `apiFetch` error (`API [...]`) and timeout.
async fn fetch(
    context: &ToolContext,
    method: axum::http::Method,
    path: &str,
    body: Option<&Value>,
    advanced: bool,
) -> Result<Value, String> {
    if !advanced {
        return api(context, method, path, body, MANAGEMENT_TIMEOUT).await;
    }
    api(context, method, path, body, ADVANCED_TIMEOUT)
        .await
        .map_err(|message| {
            message
                .strip_prefix("RedRouter API error ")
                .map(|rest| format!("API {rest}"))
                .unwrap_or(message)
        })
}

async fn get(context: &ToolContext, path: &str, advanced: bool) -> Result<Value, String> {
    fetch(context, axum::http::Method::GET, path, None, advanced).await
}

/// An error the legacy answers as a bare JSON text and never audits.
fn plain_error(value: Value) -> Outcome {
    Outcome {
        result: Err(value.to_string()),
        audit_input: None,
        audit_output: None,
        success: false,
        error_code: None,
        plain: true,
        audited: false,
    }
}

/// A compression tool failure (legacy audit output `{error}`, code `ERROR`).
fn compression_error(message: String) -> Outcome {
    Outcome {
        audit_output: Some(json!({"error": message})),
        result: Err(message),
        audit_input: None,
        success: false,
        error_code: Some("ERROR".to_owned()),
        plain: false,
        audited: true,
    }
}

fn unaudited(outcome: Outcome) -> Outcome {
    Outcome {
        audited: false,
        ..outcome
    }
}

// ---------------------------------------------------------------------------
// Combos, providers and quota over native state
// ---------------------------------------------------------------------------

/// The native combos (legacy `normalizeCombosResponse`).
async fn combos(context: &ToolContext, advanced: bool) -> Result<Vec<Value>, String> {
    let raw = get(context, "/api/admin/combos", advanced).await?;
    Ok(raw["combos"]
        .as_array()
        .map(|combos| {
            combos
                .iter()
                .filter(|combo| combo.is_object())
                .cloned()
                .collect()
        })
        .unwrap_or_default())
}

fn combo_id(combo: &Value) -> &str {
    combo["id"].as_str().unwrap_or_default()
}

/// The legacy match on a combo's id or name (a native combo's name is its id).
fn find_combo<'a>(combos: &'a [Value], id: &str) -> Option<&'a Value> {
    combos.iter().find(|combo| combo_id(combo) == id)
}

/// Connection id to provider family, from the native provider list.
async fn provider_families(context: &ToolContext) -> HashMap<String, String> {
    let Ok(raw) = get(context, "/api/admin/providers", false).await else {
        return HashMap::new();
    };
    raw["providers"]
        .as_array()
        .map(|providers| {
            providers
                .iter()
                .filter_map(|provider| {
                    Some((
                        provider["id"].as_str()?.to_owned(),
                        provider["provider"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One step of a combo (legacy `getComboModels`).
struct ComboModel {
    provider: String,
    model: String,
    input_cost_per_million: f64,
    connection: Option<String>,
}

fn combo_models(combo: &Value, families: &HashMap<String, String>) -> Vec<ComboModel> {
    let Some(targets) = combo["targets"].as_array() else {
        return Vec::new();
    };
    targets
        .iter()
        .filter(|target| target.is_object())
        .map(|target| {
            let field = |key: &str| target[key].as_str().unwrap_or_default().to_owned();
            let input_cost_per_million = number(&target["input_cost_per_million"], 3.0);
            if target["kind"].as_str() == Some("combo-ref") {
                return ComboModel {
                    provider: "combo".to_owned(),
                    model: field("combo_id"),
                    input_cost_per_million,
                    connection: None,
                };
            }
            let connection = field("provider_id");
            ComboModel {
                provider: families.get(&connection).cloned().unwrap_or_else(|| {
                    match connection.as_str() {
                        "" => "unknown".to_owned(),
                        id => id.to_owned(),
                    }
                }),
                model: field("model"),
                input_cost_per_million,
                connection: Some(connection).filter(|id| !id.is_empty()),
            }
        })
        .collect()
}

/// The `ComboInput` that rewrites a combo with the same configuration.
fn combo_input(view: &Value) -> Map<String, Value> {
    let mut input = Map::new();
    for key in [
        "tenant_id",
        "protocol",
        "strategy",
        "fallback",
        "targets",
        "auto",
        "context_relay",
        "fusion",
        "pipeline",
        "retry",
        "connection_aware_expansion",
        "enabled",
    ] {
        if let Some(value) = view.get(key).filter(|value| !value.is_null()) {
            input.insert(key.to_owned(), value.clone());
        }
    }
    input
}

/// Write a combo back through `PUT /api/admin/combos/{id}` and read the
/// stored view.
async fn put_combo(
    context: &ToolContext,
    id: &str,
    input: Map<String, Value>,
    advanced: bool,
) -> Result<Value, String> {
    let body = Value::Object(input);
    let raw = fetch(
        context,
        axum::http::Method::PUT,
        &format!("/api/admin/combos/{}", encode(id)),
        Some(&body),
        advanced,
    )
    .await?;
    Ok(raw.get("combo").cloned().unwrap_or(raw))
}

/// Legacy `deriveTokenStatus` over a native provider connection.
fn token_status(provider: &Value, now: i64) -> &'static str {
    if provider["credential_expired"].as_bool() == Some(true) {
        return "expired";
    }
    if provider["oauth_refresh_state"].as_str() == Some("refreshing") {
        return "refreshing";
    }
    if let Some(expires) = provider["expires_at_unix"].as_i64() {
        let remaining = expires.saturating_mul(1000) - now;
        if remaining <= 0 {
            return "expired";
        }
        if remaining <= 15 * 60 * 1000 {
            return "expiring";
        }
    }
    "valid"
}

/// One quota window of a native snapshot: remaining percent and reset.
fn quota_windows(quota: &Value) -> Vec<(f64, Option<i64>)> {
    ["session", "weekly"]
        .iter()
        .filter_map(|window| {
            let window = quota.get(*window).filter(|window| window.is_object())?;
            Some((
                window["remaining_percent"].as_f64()?,
                window["reset_at_unix_ms"].as_i64(),
            ))
        })
        .collect()
}

/// Legacy `buildQuotaEntry` and `sanitizeQuotaProvider` over a native
/// provider connection and its quota snapshot.
fn quota_entry(provider: &Value, quota: Option<&Value>, now: i64) -> Value {
    let family = provider["provider"]
        .as_str()
        .filter(|family| !family.trim().is_empty())
        .unwrap_or("unknown");
    let connection = provider["id"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or("unknown");
    let named = |key: &str| {
        provider[key]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let name = named("label")
        .or_else(|| named("account_email"))
        .unwrap_or(family);
    let windows = quota.map(quota_windows).unwrap_or_default();
    let tightest = windows
        .iter()
        .copied()
        .min_by(|left, right| left.0.total_cmp(&right.0));
    let limit_reached = quota.is_some_and(|quota| quota["limit_reached"].as_bool() == Some(true));
    let (total, remaining, reset) = if limit_reached {
        let reset = windows.iter().filter_map(|window| window.1).max();
        (Some(100.0), 0.0, reset)
    } else if let Some((remaining, reset)) = tightest {
        (Some(100.0), remaining.clamp(0.0, 100.0), reset)
    } else {
        (None, 100.0, None)
    };
    let used = total.map_or(0.0, |total| (total - remaining).clamp(0.0, total));
    json!({
        "name": name,
        "provider": family,
        "connectionId": connection,
        "quotaUsed": num(used),
        "quotaTotal": total.map_or(Value::Null, num),
        "percentRemaining": num(remaining),
        "resetAt": reset.map(iso),
        "tokenStatus": token_status(provider, now),
    })
}

/// Legacy `GET /api/usage/quota` with `normalizeQuotaResponse`: the active
/// connections, filtered by connection id, else by provider family.
async fn quota(
    context: &ToolContext,
    provider: Option<&str>,
    connection: Option<&str>,
    advanced: bool,
) -> Result<Value, String> {
    let providers = get(context, "/api/admin/providers", advanced).await?;
    let quotas = get(context, "/api/admin/provider-quotas", advanced).await?;
    let snapshots: HashMap<&str, &Value> = quotas["provider_quotas"]
        .as_array()
        .map(|quotas| {
            quotas
                .iter()
                .filter_map(|quota| Some((quota["provider_id"].as_str()?, quota)))
                .collect()
        })
        .unwrap_or_default();
    let now = now_ms();
    let entries: Vec<Value> = providers["providers"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry["enabled"].as_bool() != Some(false))
        .filter(|entry| match (connection, provider) {
            (Some(connection), _) => entry["id"].as_str() == Some(connection),
            (None, Some(provider)) => entry["provider"].as_str() == Some(provider),
            (None, None) => true,
        })
        .map(|entry| {
            let snapshot = entry["id"]
                .as_str()
                .and_then(|id| snapshots.get(id).copied());
            quota_entry(entry, snapshot, now)
        })
        .collect();
    Ok(json!({
        "providers": entries,
        "meta": {
            "generatedAt": iso(now),
            "filters": {"provider": provider, "connectionId": connection},
            "totalProviders": entries.len(),
        },
    }))
}

/// The quota entry of a provider family (legacy `providers.find`).
fn family_quota<'a>(quota: &'a Value, provider: &str) -> Option<&'a Value> {
    quota["providers"]
        .as_array()?
        .iter()
        .find(|entry| entry["provider"].as_str() == Some(provider))
}

/// The legacy analytics route's top-level `byProvider` / `byModel` rows,
/// from the native usage breakdown over the last `days` days, most
/// requested first.
async fn usage_rows(context: &ToolContext, by: &str, days: i64, advanced: bool) -> Vec<Value> {
    let now = now_ms();
    let from = now - days * 24 * 60 * 60 * 1000;
    let path = format!("/api/admin/usage/breakdown?by={by}&from_unix_ms={from}");
    let Ok(raw) = get(context, &path, advanced).await else {
        return Vec::new();
    };
    let mut groups: Vec<Value> = raw["breakdown"]["groups"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    groups.sort_by_key(|group| std::cmp::Reverse(group["request_count"].as_i64().unwrap_or(0)));
    groups
        .iter()
        .map(|group| {
            let prompt = group["tokens_input"].as_i64().unwrap_or(0);
            let completion = group["tokens_output"].as_i64().unwrap_or(0);
            let label = group["group"].as_str().unwrap_or_default();
            json!({
                (if by == "model" { "model" } else { "provider" }): label,
                "requests": group["request_count"].as_i64().unwrap_or(0),
                "promptTokens": prompt,
                "completionTokens": completion,
                "totalTokens": prompt.saturating_add(completion),
                "cost": num(round4(group["amount_microusd"].as_i64().unwrap_or(0) as f64 / 1e6)),
            })
        })
        .collect()
}

/// The usage analytics totals of a range (the native analytics route's
/// `summary`, which the legacy handlers read at the top level).
async fn usage_totals(context: &ToolContext, range: &str, advanced: bool) -> Result<Value, String> {
    let raw = get(
        context,
        &format!("/api/usage/analytics?range={range}"),
        advanced,
    )
    .await?;
    Ok(record(&raw["summary"]).clone())
}

/// Each provider connection's breaker and availability
/// (`/api/admin/provider-health`).
async fn provider_health(context: &ToolContext, advanced: bool) -> Vec<Value> {
    get(context, "/api/admin/provider-health", advanced)
        .await
        .ok()
        .and_then(|raw| raw["provider_health"].as_array().cloned())
        .unwrap_or_default()
}

/// The legacy breaker `STATE` name of a native breaker state.
fn breaker_state(state: &str) -> &'static str {
    match state {
        "open" => "OPEN",
        "half_open" => "HALF_OPEN",
        "degraded" => "DEGRADED",
        _ => "CLOSED",
    }
}

fn state_rank(state: &str) -> u8 {
    match state {
        "OPEN" => 3,
        "HALF_OPEN" => 2,
        "DEGRADED" => 1,
        _ => 0,
    }
}

/// The worst breaker state among a provider family's connections
/// (`CLOSED` when none has a breaker).
fn family_state(
    health: &[Value],
    families: &HashMap<String, String>,
    family: &str,
) -> &'static str {
    health
        .iter()
        .filter(|entry| {
            entry["provider_id"]
                .as_str()
                .and_then(|id| families.get(id))
                .is_some_and(|owner| owner == family)
        })
        .map(|entry| breaker_state(entry["state"].as_str().unwrap_or_default()))
        .max_by_key(|state| state_rank(state))
        .unwrap_or("CLOSED")
}

fn family_of<'a>(families: &'a HashMap<String, String>, connection: &'a str) -> &'a str {
    families.get(connection).map_or(connection, String::as_str)
}

/// The health tool's circuit breakers: one per provider connection, with
/// the legacy breaker status field names.
fn circuit_breakers(health: &[Value], families: &HashMap<String, String>) -> Vec<Value> {
    health
        .iter()
        .map(|entry| {
            let id = entry["provider_id"].as_str().unwrap_or_default();
            json!({
                "name": id,
                "provider": family_of(families, id),
                "state": breaker_state(entry["state"].as_str().unwrap_or_default()),
                "failureCount": entry["failure_count"],
                "retryAfterMs": entry["retry_after_ms"],
                "openCycleCount": entry["open_cycle_count"],
                "failureThreshold": entry["failure_threshold"],
                "degradationThreshold": entry["degradation_threshold"],
                "effectiveResetTimeout": entry["reset_timeout_ms"],
            })
        })
        .collect()
}

/// The health tool's rate limits: the connections in a cooldown or with a
/// model lockout in force.
fn rate_limits(health: &[Value], families: &HashMap<String, String>, now: i64) -> Vec<Value> {
    health
        .iter()
        .filter_map(|entry| {
            let id = entry["provider_id"].as_str().unwrap_or_default();
            let until = entry["connection_cooldown_until_unix_ms"]
                .as_i64()
                .unwrap_or(0);
            let lockouts: Vec<Value> = entry["model_lockouts"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(|lock| {
                    let until = lock["until_unix_ms"].as_i64().filter(|until| *until > now)?;
                    Some(json!({
                        "model": lock["model"],
                        "status": lock["status"],
                        "until": iso(until),
                        "retryAfterMs": lock["retry_after_ms"],
                        "backoffLevel": lock["backoff_level"],
                    }))
                })
                .collect();
            let cooling = until > now;
            if !cooling && lockouts.is_empty() {
                return None;
            }
            Some(json!({
                "connectionId": id,
                "provider": family_of(families, id),
                "rateLimitedUntil": if cooling { json!(iso(until)) } else { Value::Null },
                "retryAfterMs": if cooling { entry["connection_retry_after_ms"].clone() } else { json!(0) },
                "backoffLevel": entry["connection_backoff_level"],
                "lastStatus": entry["connection_last_status"],
                "terminalStatus": entry["terminal_status"],
                "modelLockouts": lockouts,
            }))
        })
        .collect()
}

/// The request-log latency rows (`/api/usage/model-latency-stats`) of the
/// last 30 days, optionally of one provider family.
async fn latency_rows(context: &ToolContext, provider: Option<&str>) -> Vec<Value> {
    let mut path = "/api/usage/model-latency-stats?windowHours=720".to_owned();
    if let Some(provider) = provider {
        path.push_str("&provider=");
        path.push_str(&encode(provider));
    }
    get(context, &path, true)
        .await
        .ok()
        .and_then(|raw| raw["entries"].as_array().cloned())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// server.ts handlers
// ---------------------------------------------------------------------------

/// Legacy `handleGetHealth`, with the native breakers and cooldowns.
async fn get_health(context: &ToolContext) -> Outcome {
    let uptime_ms = PROCESS_STARTED.elapsed().as_millis() as f64;
    let uptime = num(uptime_ms / 1000.0).to_string();
    let health = provider_health(context, false).await;
    let families = provider_families(context).await;
    let result = json!({
        "uptime": uptime,
        "version": env!("CARGO_PKG_VERSION"),
        "memoryUsage": {"heapUsed": 0, "heapTotal": 0},
        "circuitBreakers": circuit_breakers(&health, &families),
        "rateLimits": rate_limits(&health, &families, now_ms()),
    });
    Outcome::ok(result).audit_input(json!({}))
}

/// Legacy `handleListCombos`.
async fn list_combos(context: &ToolContext, args: &Args) -> Outcome {
    let combos = match combos(context, false).await {
        Ok(combos) => combos,
        Err(message) => return proxied(Err(message)),
    };
    let include_metrics = args.get("includeMetrics").and_then(Value::as_bool) == Some(true);
    let metrics = if include_metrics {
        ops::combo_metrics(context, &combos, None, false).await
    } else {
        HashMap::new()
    };
    let families = provider_families(context).await;
    let listed: Vec<Value> = combos
        .iter()
        .map(|combo| {
            let id = combo_id(combo);
            let models: Vec<Value> = combo_models(combo, &families)
                .into_iter()
                .enumerate()
                .map(|(index, model)| {
                    json!({
                        "provider": model.provider,
                        "model": if model.model.is_empty() { "unknown".to_owned() } else { model.model },
                        "priority": index + 1,
                    })
                })
                .collect();
            let mut entry = json!({
                "id": id,
                "name": if id.is_empty() { "unnamed" } else { id },
                "models": models,
                "strategy": combo["strategy"].as_str().unwrap_or("priority"),
                "enabled": combo["enabled"].as_bool() != Some(false),
            });
            if include_metrics {
                entry["metrics"] = metrics.get(id).cloned().unwrap_or(Value::Null);
            }
            entry
        })
        .collect();
    Outcome::ok(json!({"combos": listed}))
}

/// Legacy `handleSwitchCombo`: `PUT /api/combos/{id}` with `isActive`.
async fn switch_combo(context: &ToolContext, args: &Args) -> Outcome {
    let id = text(args, "comboId").unwrap_or_default();
    let active = args.get("active").and_then(Value::as_bool).unwrap_or(false);
    let combos = match combos(context, false).await {
        Ok(combos) => combos,
        Err(message) => return proxied(Err(message)),
    };
    let Some(combo) = find_combo(&combos, id) else {
        return proxied(Err("RedRouter API error [404]: Combo not found".to_owned()));
    };
    let mut input = combo_input(combo);
    input.insert("enabled".to_owned(), json!(active));
    proxied(put_combo(context, id, input, false).await)
}

/// Legacy `handleCheckQuota`.
async fn check_quota(context: &ToolContext, args: &Args) -> Outcome {
    let provider = text(args, "provider").filter(|value| !value.is_empty());
    let connection = text(args, "connectionId").filter(|value| !value.is_empty());
    proxied(quota(context, provider, connection, false).await)
}

/// Legacy `handleCostReport` over `/api/usage/analytics?range=`.
async fn cost_report(context: &ToolContext, args: &Args) -> Outcome {
    let period = text(args, "period").unwrap_or("session");
    let (range, days) = match period {
        "session" | "day" => ("1d", 1),
        "week" => ("7d", 7),
        _ => ("30d", 30),
    };
    let mut audit_input = args.clone();
    audit_input.insert("period".to_owned(), json!(period));
    let raw = match get(
        context,
        &format!("/api/usage/analytics?range={range}"),
        false,
    )
    .await
    {
        Ok(raw) => raw,
        Err(message) => return proxied(Err(message)).audit_input(Value::Object(audit_input)),
    };
    let raw = record(&raw);
    let totals = record(&raw["summary"]);
    let budget = record(&raw["budget"]);
    let present = |value: &Value| {
        if value.is_null() {
            Value::Null
        } else {
            value.clone()
        }
    };
    let result = json!({
        "period": period,
        "totalCost": num(number_or_zero(&totals["totalCost"])),
        "requestCount": num(number_or_zero(&totals["totalRequests"])),
        "tokenCount": {
            "prompt": num(number_or_zero(&totals["promptTokens"])),
            "completion": num(number_or_zero(&totals["completionTokens"])),
        },
        "byProvider": usage_rows(context, "provider", days, false).await,
        "byModel": usage_rows(context, "model", days, false).await,
        "budget": {"limit": present(&budget["limit"]), "remaining": present(&budget["remaining"])},
    });
    Outcome::ok(result).audit_input(Value::Object(audit_input))
}

/// The server.ts `toNumber`: finite numbers only.
fn number_or_zero(value: &Value) -> f64 {
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// advancedTools.ts handlers
// ---------------------------------------------------------------------------

/// Legacy `handleSimulateRoute`.
async fn simulate_route(context: &ToolContext, args: &Args) -> Outcome {
    let combos = combos(context, true).await.unwrap_or_default();
    let quota = quota(context, None, None, true)
        .await
        .unwrap_or_else(|_| json!({"providers": []}));
    let target = match text(args, "combo") {
        Some(combo) if !combo.is_empty() => find_combo(&combos, combo),
        _ => combos
            .iter()
            .find(|combo| combo["enabled"].as_bool() != Some(false)),
    };
    let Some(target) = target else {
        return plain_error(json!({"error": "No matching combo found"}));
    };
    let families = provider_families(context).await;
    let health = provider_health(context, true).await;
    let models = combo_models(target, &families);
    let tokens = number(args.get("promptTokenEstimate").unwrap_or(&Value::Null), 0.0);
    let fallback_model = text(args, "model").unwrap_or_default();
    let spread = 0.15 / (models.len().saturating_sub(1).max(1) as f64);
    let path: Vec<(String, f64, Value)> = models
        .iter()
        .enumerate()
        .map(|(index, model)| {
            let cost = round4(tokens / 1_000_000.0 * model.input_cost_per_million);
            let available = family_quota(&quota, &model.provider)
                .map_or_else(|| json!(100), |entry| entry["percentRemaining"].clone());
            let step = json!({
                "provider": model.provider,
                "model": if model.model.is_empty() { fallback_model } else { model.model.as_str() },
                "probability": num(if index == 0 { 0.85 } else { spread }),
                "estimatedCost": num(cost),
                "healthStatus": family_state(&health, &families, &model.provider),
                "quotaAvailable": available,
            });
            (model.provider.clone(), cost, step)
        })
        .collect();
    let costs = path.iter().map(|(_, cost, _)| *cost);
    let worst = costs.clone().fold(0.0_f64, f64::max);
    let best = costs.fold(0.0_f64, f64::min);
    let result = json!({
        "simulatedPath": path.iter().map(|(_, _, step)| step.clone()).collect::<Vec<_>>(),
        "fallbackTree": {
            "primary": path.first().map_or("unknown", |(provider, _, _)| provider.as_str()),
            "fallbacks": path.iter().skip(1).map(|(provider, _, _)| provider.clone()).collect::<Vec<_>>(),
            "worstCaseCost": num(worst),
            "bestCaseCost": num(best),
        },
    });
    Outcome::ok(result)
}

/// Legacy `handleSetBudgetGuard`. The spent amount is the analytics total
/// cost of the legacy default range (30 days; the legacy `period=session`
/// was never read), zero when analytics are unavailable.
async fn set_budget_guard(context: &ToolContext, args: &Args) -> Outcome {
    let max_cost = number(args.get("maxCost").unwrap_or(&Value::Null), 0.0);
    let action = text(args, "action").unwrap_or("alert").to_owned();
    let spent = usage_totals(context, "30d", true)
        .await
        .map_or(0.0, |totals| number_or_zero(&totals["totalCost"]));
    let session_id = format!("budget_{}", now_ms());
    if let Ok(mut guard) = BUDGET_GUARD.lock() {
        *guard = Some(BudgetGuard {
            max_cost,
            action: action.clone(),
            spent,
        });
    }
    let remaining = (max_cost - spent).max(0.0);
    let status = if remaining <= 0.0 {
        "exceeded"
    } else if remaining < max_cost * 0.2 {
        "warning"
    } else {
        "active"
    };
    Outcome::ok(json!({
        "sessionId": session_id,
        "budgetTotal": num(max_cost),
        "budgetSpent": num(round4(spent)),
        "budgetRemaining": num(round4(remaining)),
        "action": action,
        "status": status,
    }))
    .audit_input(json!({"maxCost": num(max_cost), "action": action}))
}

/// Legacy `handleSetRoutingStrategy`.
async fn set_routing_strategy(context: &ToolContext, args: &Args) -> Outcome {
    let requested = text(args, "comboId").unwrap_or_default();
    let strategy = text(args, "strategy").unwrap_or("priority");
    let combos = match combos(context, true).await {
        Ok(combos) => combos,
        Err(message) => return proxied(Err(message)),
    };
    let Some(combo) = find_combo(&combos, requested) else {
        return proxied(Err(format!("Combo '{requested}' not found")));
    };
    if strategy == "auto" && args.get("autoRoutingStrategy").is_some() {
        return proxied(Err(
            "Auto routing sub-strategies are not configurable in this router".to_owned(),
        ));
    }
    let id = combo_id(combo).to_owned();
    let mut input = combo_input(combo);
    input.insert("strategy".to_owned(), json!(strategy));
    for (key, owner) in [
        ("auto", "auto"),
        ("context_relay", "context-relay"),
        ("fusion", "fusion"),
        ("pipeline", "pipeline"),
    ] {
        if strategy != owner {
            input.remove(key);
        }
    }
    let updated = match put_combo(context, &id, input, true).await {
        Ok(updated) => updated,
        Err(message) => return proxied(Err(message)),
    };
    let stored = updated["strategy"].as_str().unwrap_or(strategy);
    let updated_id = updated["id"].as_str().unwrap_or(&id);
    Outcome::ok(json!({
        "success": true,
        "combo": {
            "id": updated_id,
            "name": updated_id,
            "strategy": stored,
            "autoRoutingStrategy": if stored == "auto" { json!("rules") } else { Value::Null },
        },
    }))
}

/// Legacy `handleTestCombo`: each step of the combo answers a short prompt.
async fn test_combo(context: &ToolContext, args: &Args) -> Outcome {
    let requested = text(args, "comboId").unwrap_or_default();
    let audit_input = json!({"comboId": requested});
    let combos = match combos(context, true).await {
        Ok(combos) => combos,
        Err(message) => return proxied(Err(message)),
    };
    let Some(combo) = find_combo(&combos, requested) else {
        return plain_error(json!({"error": format!("Combo \"{requested}\" not found")}));
    };
    let families = provider_families(context).await;
    let models = combo_models(combo, &families);
    let prompt = match text(args, "testPrompt") {
        Some(prompt) if !prompt.is_empty() => prompt,
        _ => "Say hello",
    };
    let prompt = String::from_utf16_lossy(&prompt.encode_utf16().take(200).collect::<Vec<_>>());
    let calls = models.iter().map(|model| {
        let prompt = prompt.clone();
        async move {
            let started = std::time::Instant::now();
            let (path, model_name) = match &model.connection {
                Some(connection) => (
                    format!("/v1/providers/{}/chat/completions", encode(connection)),
                    model.model.clone(),
                ),
                None => (
                    "/v1/chat/completions".to_owned(),
                    if model.model.is_empty() {
                        "auto".to_owned()
                    } else {
                        model.model.clone()
                    },
                ),
            };
            let body = json!({
                "model": model_name,
                "messages": [{"role": "user", "content": prompt}],
                "max_tokens": 50,
                "stream": false,
            });
            let answer = fetch(context, axum::http::Method::POST, &path, Some(&body), true).await;
            let latency = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
            match answer {
                Ok(response) => {
                    let response = record(&response);
                    let usage = record(&response["usage"]);
                    let tokens = number(&usage["prompt_tokens"], 0.0)
                        + number(&usage["completion_tokens"], 0.0);
                    json!({
                        "provider": model.provider,
                        "model": if model.model.is_empty() {
                            response["model"].as_str().unwrap_or("unknown").to_owned()
                        } else {
                            model.model.clone()
                        },
                        "success": true,
                        "latencyMs": latency,
                        "cost": num(number(&response["cost"], 0.0)),
                        "tokenCount": num(tokens),
                    })
                }
                Err(error) => json!({
                    "provider": model.provider,
                    "model": if model.model.is_empty() { "unknown" } else { model.model.as_str() },
                    "success": false,
                    "latencyMs": latency,
                    "cost": 0,
                    "tokenCount": 0,
                    "error": error,
                }),
            }
        }
    });
    let results = futures_util::future::join_all(calls).await;
    let mut successful: Vec<&Value> = results
        .iter()
        .filter(|result| result["success"] == true)
        .collect();
    successful.sort_by_key(|result| result["latencyMs"].as_i64().unwrap_or(0));
    let fastest = successful
        .first()
        .and_then(|result| result["provider"].as_str())
        .unwrap_or("none")
        .to_owned();
    successful
        .sort_by(|left, right| number(&left["cost"], 0.0).total_cmp(&number(&right["cost"], 0.0)));
    let cheapest = successful
        .first()
        .and_then(|result| result["provider"].as_str())
        .unwrap_or("none")
        .to_owned();
    let summary = json!({
        "totalProviders": results.len(),
        "successful": successful.len(),
        "fastestProvider": fastest,
        "cheapestProvider": cheapest,
    });
    Outcome::ok(json!({"results": results, "summary": summary.clone()}))
        .audit_input(audit_input)
        .audit_output(summary)
}

/// The newest failed attempt's error label among a provider family's
/// connections (`http_<status>` when unlabelled).
async fn last_error(context: &ToolContext, connections: &[&str]) -> Value {
    let mut newest: Option<(i64, String)> = None;
    for connection in connections {
        let path = format!(
            "/api/admin/request-log?provider_id={}&outcome=error&limit=1",
            encode(connection)
        );
        let Ok(page) = get(context, &path, true).await else {
            continue;
        };
        let Some(entry) = page["requests"].get(0) else {
            continue;
        };
        let at = entry["created_at_unix_ms"].as_i64().unwrap_or(0);
        if newest.as_ref().is_some_and(|(seen, _)| *seen >= at) {
            continue;
        }
        let label = entry["error"]
            .as_str()
            .filter(|label| !label.is_empty())
            .map_or_else(|| format!("http_{}", entry["status"]), str::to_owned);
        newest = Some((at, label));
    }
    newest.map_or(Value::Null, |(_, label)| json!(label))
}

/// Legacy `handleGetProviderMetrics` over the request log of the last 30
/// days (the legacy analytics default range): the request count, success
/// and error rates and the request-weighted mean latency of the family's
/// models, their slowest p50/p95/p99, the newest error label and the worst
/// breaker state of the family's connections.
async fn get_provider_metrics(context: &ToolContext, args: &Args) -> Outcome {
    let provider = text(args, "provider").unwrap_or_default();
    let rows = latency_rows(context, Some(provider)).await;
    let field = |row: &Value, key: &str| number(&row[key], 0.0);
    let requests: f64 = rows.iter().map(|row| field(row, "totalRequests")).sum();
    let successes: f64 = rows
        .iter()
        .map(|row| field(row, "successfulRequests"))
        .sum();
    let weighted: f64 = rows
        .iter()
        .map(|row| field(row, "avgLatencyMs") * field(row, "totalRequests"))
        .sum();
    let slowest = |key: &str| rows.iter().map(|row| field(row, key)).fold(0.0, f64::max);
    let success_rate = if requests > 0.0 {
        round4(successes / requests)
    } else {
        1.0
    };
    let error_rate = if requests > 0.0 {
        round4(1.0 - successes / requests)
    } else {
        0.0
    };
    let average = if requests > 0.0 {
        (weighted / requests).round()
    } else {
        0.0
    };
    let families = provider_families(context).await;
    let connections: Vec<&str> = families
        .iter()
        .filter(|(_, family)| family.as_str() == provider)
        .map(|(id, _)| id.as_str())
        .collect();
    let health = provider_health(context, true).await;
    let breaker = family_state(&health, &families, provider);
    let latest_error = last_error(context, &connections).await;
    let quota = quota(context, Some(provider), None, true)
        .await
        .unwrap_or_else(|_| json!({"providers": []}));
    let quota_info = match family_quota(&quota, provider) {
        Some(entry) => json!({
            "used": entry["quotaUsed"],
            "total": entry["quotaTotal"],
            "resetAt": entry["resetAt"],
        }),
        None => json!({"used": 0, "total": null, "resetAt": null}),
    };
    Outcome::ok(json!({
        "provider": provider,
        "successRate": num(success_rate),
        "requestCount": num(requests),
        "avgLatencyMs": num(average),
        "p50LatencyMs": num(slowest("p50LatencyMs")),
        "p95LatencyMs": num(slowest("p95LatencyMs")),
        "p99LatencyMs": num(slowest("p99LatencyMs")),
        "errorRate": num(error_rate),
        "lastError": latest_error,
        "circuitBreakerState": breaker,
        "quotaInfo": quota_info,
    }))
}

/// A combo scored for a task (legacy `handleBestComboForTask`).
struct Scored<'a> {
    combo: &'a Value,
    score: i64,
    free: bool,
}

fn score_combos<'a>(
    combos: &'a [Value],
    families: &HashMap<String, String>,
    task: &str,
) -> Vec<Scored<'a>> {
    let (preferred, traits) = task_fitness(task);
    let mut scored: Vec<Scored<'a>> = combos
        .iter()
        .filter(|combo| combo["enabled"].as_bool() != Some(false))
        .map(|combo| {
            let models = combo_models(combo, families);
            let mut score = 0;
            for model in &models {
                if let Some(index) = preferred.iter().position(|name| *name == model.provider) {
                    score += (preferred.len() - index) as i64 * 10;
                }
            }
            let name = combo_id(combo).to_lowercase();
            for name_trait in traits {
                if name.contains(name_trait) {
                    score += 5;
                }
            }
            let free = name.contains("free")
                || models
                    .iter()
                    .all(|model| model.provider.to_lowercase().contains("free"));
            Scored { combo, score, free }
        })
        .collect();
    scored.sort_by_key(|entry| std::cmp::Reverse(entry.score));
    scored
}

async fn best_combo_for_task(context: &ToolContext, args: &Args) -> Outcome {
    let task = text(args, "taskType").unwrap_or("coding");
    let combos = match combos(context, true).await {
        Ok(combos) => combos,
        Err(message) => return proxied(Err(message)),
    };
    let families = provider_families(context).await;
    let scored = score_combos(&combos, &families, task);
    let Some(best) = scored.first() else {
        return plain_error(json!({"error": "No enabled combos available"}));
    };
    let (preferred, _) = task_fitness(task);
    let identity =
        |entry: &Scored<'_>| json!({"id": combo_id(entry.combo), "name": combo_id(entry.combo)});
    let alternatives: Vec<Value> = scored
        .iter()
        .skip(1)
        .take(3)
        .map(|entry| {
            let tradeoff = if entry.free {
                "free but may have limits"
            } else if (entry.score as f64) < best.score as f64 * 0.5 {
                "cheaper but slower"
            } else {
                "similar quality, different providers"
            };
            let mut alternative = identity(entry);
            alternative["tradeoff"] = json!(tradeoff);
            alternative
        })
        .collect();
    let free = scored.iter().skip(1).find(|entry| entry.free).map(identity);
    let mut recommended = identity(best);
    recommended["reason"] = json!(format!(
        "Best match for \"{task}\": preferred providers ({})",
        preferred
            .iter()
            .take(3)
            .copied()
            .collect::<Vec<_>>()
            .join(", ")
    ));
    Outcome::ok(json!({
        "recommendedCombo": recommended.clone(),
        "alternatives": alternatives,
        "freeAlternative": free,
    }))
    .audit_output(recommended)
}

/// Legacy `handleExplainRoute` over the route explanation
/// (`/api/routing/decisions/{id}`, natively the request log's).
async fn explain_route(context: &ToolContext, args: &Args) -> Outcome {
    let request_id = text(args, "requestId").unwrap_or_default();
    let path = format!("/api/admin/request-log/{}/explain", encode(request_id));
    let result = match get(context, &path, true).await {
        Ok(decision) => {
            let decision = record(&decision);
            let score = decision["score"].as_f64().filter(|score| *score != 0.0);
            json!({
                "requestId": request_id,
                "decision": {
                    "comboUsed": "default",
                    "providerSelected": "unknown",
                    "modelUsed": "unknown",
                    "score": score.map_or_else(|| json!(0), num),
                    "factors": decision.get("factors").filter(|factors| !factors.is_null()).cloned().unwrap_or_else(default_factors),
                    "fallbacksTriggered": decision.get("fallbacks_triggered").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([])),
                    "costActual": 0,
                    "latencyActual": 0,
                },
            })
        }
        Err(_) => json!({
            "requestId": request_id,
            "decision": {
                "comboUsed": "unknown",
                "providerSelected": "unknown",
                "modelUsed": "unknown",
                "score": 0,
                "factors": [],
                "fallbacksTriggered": [],
                "costActual": 0,
                "latencyActual": 0,
            },
            "note": "Routing decision not found. The /api/routing/decisions endpoint may not be implemented yet, or the requestId is invalid.",
        }),
    };
    Outcome::ok(result).audit_output(json!({"requestId": request_id}))
}

fn default_factors() -> Value {
    json!([
        {"name": "health", "value": 1, "weight": 0.3, "contribution": 0.3},
        {"name": "quota", "value": 1, "weight": 0.25, "contribution": 0.25},
        {"name": "cost", "value": 0.8, "weight": 0.2, "contribution": 0.16},
        {"name": "latency", "value": 0.9, "weight": 0.15, "contribution": 0.135},
        {"name": "task_fit", "value": 0.7, "weight": 0.1, "contribution": 0.07},
    ])
}

/// Legacy `handleGetSessionSnapshot` over the legacy default analytics
/// range (30 days): the usage totals, the native breakdown's model and
/// provider rows, and the request log's failed attempts and fallback
/// requests.
async fn get_session_snapshot(context: &ToolContext) -> Outcome {
    let top = |rows: Vec<Value>, key: &str, label: &str| -> Vec<Value> {
        rows.iter()
            .take(5)
            .map(|row| {
                json!({
                    (label): row[key].as_str().unwrap_or("unknown"),
                    "count": row["requests"].as_i64().unwrap_or(0),
                })
            })
            .collect()
    };
    let models = top(
        usage_rows(context, "model", 30, true).await,
        "model",
        "model",
    );
    let providers = top(
        usage_rows(context, "provider", 30, true).await,
        "provider",
        "provider",
    );
    let guard = BUDGET_GUARD.lock().ok().and_then(|guard| {
        guard.as_ref().map(|guard| {
            json!({
                "active": true,
                "remaining": num((guard.max_cost - guard.spent).max(0.0)),
                "action": guard.action,
            })
        })
    });
    let totals = usage_totals(context, "30d", true)
        .await
        .unwrap_or_else(|_| json!({}));
    let now = now_ms();
    let logged = get(
        context,
        &format!(
            "/api/admin/request-log/summary?from={}",
            now - 30 * 24 * 60 * 60 * 1000
        ),
        true,
    )
    .await
    .unwrap_or_else(|_| json!({}));
    let logged = record(&logged["summary"]);
    let errors: f64 = logged["errors"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|error| number(&error["count"], 0.0))
        .sum();
    let request_count = num(number_or_zero(&totals["totalRequests"]));
    let result = json!({
        "sessionStart": iso(now),
        "duration": "unknown",
        "requestCount": request_count,
        "costTotal": num(number_or_zero(&totals["totalCost"])),
        "tokenCount": {
            "prompt": num(number_or_zero(&totals["promptTokens"])),
            "completion": num(number_or_zero(&totals["completionTokens"])),
        },
        "topModels": models,
        "topProviders": providers,
        "errors": num(errors),
        "fallbacks": num(number_or_zero(&logged["fallback_requests"])),
        "budgetGuard": guard,
    });
    Outcome::ok(result)
        .audit_input(json!({}))
        .audit_output(json!({"requestCount": request_count}))
}

// ---------------------------------------------------------------------------
// compressionTools.ts handlers
// ---------------------------------------------------------------------------

fn control(context: &ToolContext) -> Result<&ControlPlane, String> {
    context
        .state
        .control_plane
        .as_ref()
        .ok_or_else(|| "Management API is disabled".to_owned())
}

/// Legacy `getCompressionAnalyticsSummary(since)`.
async fn analytics_summary(context: &ToolContext, since: Option<&str>) -> Result<Value, String> {
    let control = control(context)?;
    if control.0.native_usage.read().await.is_none() {
        return Err("Compression analytics require SQL storage".to_owned());
    }
    let pool = control
        .0
        .database
        .sql_pool()
        .ok_or_else(|| "Compression analytics require SQL storage".to_owned())?;
    crate::control_plane::compression_analytics::summary(pool, since, now_ms())
        .await
        .map_err(str::to_owned)
}

/// The settings block the legacy status and configure tools report.
fn settings_view(settings: &Value) -> Value {
    json!({
        "enabled": settings["enabled"].as_bool().unwrap_or(false),
        "strategy": settings["defaultMode"].as_str().filter(|mode| !mode.is_empty()).unwrap_or("standard"),
        "autoTriggerMode": "lite",
        "maxTokens": 0,
        "targetRatio": 0.7,
        "preserveSystemPrompt": settings["preserveSystemPrompt"].as_bool().unwrap_or(true),
        "mcpDescriptionCompressionEnabled": true,
    })
}

async fn current_compression(context: &ToolContext) -> Result<Value, String> {
    let settings = control(context)?.compression_settings().await;
    serde_json::to_value(settings).map_err(|error| error.to_string())
}

async fn store_compression(context: &ToolContext, settings: Value) -> Result<Value, String> {
    let actor = match &context.caller.key_id {
        Some(key) => format!("mcp:{key}"),
        None => "mcp:admin".to_owned(),
    };
    control(context)?
        .configure_global_setting_as(crate::global_settings::COMPRESSION, settings, &actor)
        .await
        .map_err(str::to_owned)
}

/// Legacy `handleCompressionStatus`.
async fn compression_status(context: &ToolContext) -> Outcome {
    let settings = match current_compression(context).await {
        Ok(settings) => settings,
        Err(message) => return compression_error(message),
    };
    let summary = match analytics_summary(context, None).await {
        Ok(summary) => summary,
        Err(message) => return compression_error(message),
    };
    let view = settings_view(&settings);
    let by_mode = summary.get("byMode").cloned().unwrap_or_else(|| json!({}));
    let compressed: f64 = by_mode
        .as_object()
        .map(|modes| modes.values().map(|mode| number(&mode["count"], 0.0)).sum())
        .unwrap_or(0.0);
    let real_usage = summary["realUsage"].clone();
    let persisted = record(&summary["mcpDescriptionCompression"]);
    let or_empty = |key: &str| summary.get(key).cloned().unwrap_or_else(|| json!({}));
    let result = json!({
        "enabled": view["enabled"],
        "strategy": view["strategy"],
        "settings": {
            "maxTokens": view["maxTokens"],
            "autoTriggerMode": view["autoTriggerMode"],
            "targetRatio": view["targetRatio"],
            "preserveSystemPrompt": view["preserveSystemPrompt"],
            "mcpDescriptionCompressionEnabled": view["mcpDescriptionCompressionEnabled"],
        },
        "analytics": {
            "totalRequests": summary["totalRequests"],
            "compressedRequests": num(compressed),
            "tokensSaved": summary["totalTokensSaved"],
            "avgCompressionRatio": summary["avgSavingsPct"],
            "byMode": by_mode,
            "byEngine": or_empty("byEngine"),
            "byCompressionCombo": or_empty("byCompressionCombo"),
            "validationFallbacks": summary["validationFallbacks"],
            "requestsWithReceipts": real_usage["requestsWithReceipts"],
            "realUsage": real_usage,
            "mcpDescriptionCompression": {
                "descriptionsCompressed": 0,
                "charsBefore": 0,
                "charsAfter": 0,
                "charsSaved": 0,
                "estimatedTokensSaved": 0,
                "persistedEstimatedTokensSaved": persisted["estimatedTokensSaved"],
                "persistedSnapshots": persisted["snapshots"],
                "source": "mcp_metadata_estimate",
                "notProviderUsage": true,
            },
        },
        "cacheStats": {"hits": 0, "misses": 1, "hitRate": "0.00%", "tokensSaved": 0},
    });
    Outcome::ok(result)
}

/// Legacy `handleCompressionConfigure`.
async fn compression_configure(context: &ToolContext, args: &Args) -> Outcome {
    for (key, unsupported) in [
        ("autoTriggerMode", "The compression auto trigger"),
        ("maxTokens", "The compression auto trigger"),
        (
            "mcpDescriptionCompressionEnabled",
            "MCP description compression",
        ),
    ] {
        if args.get(key).is_some() {
            return compression_error(format!("{unsupported} is not configurable in this router"));
        }
    }
    let mut settings = match current_compression(context).await {
        Ok(settings) => settings,
        Err(message) => return compression_error(message),
    };
    let mut updated = Map::new();
    for (arg, field) in [
        ("enabled", "enabled"),
        ("strategy", "defaultMode"),
        ("preserveSystemPrompt", "preserveSystemPrompt"),
    ] {
        if let Some(value) = args.get(arg) {
            updated.insert(field.to_owned(), value.clone());
            settings[field] = value.clone();
        }
    }
    let stored = match store_compression(context, settings).await {
        Ok(stored) => stored,
        Err(message) => return compression_error(message),
    };
    let view = settings_view(&stored);
    Outcome::ok(json!({
        "success": true,
        "updated": updated,
        "settings": {
            "enabled": view["enabled"],
            "strategy": view["strategy"],
            "autoTriggerMode": view["autoTriggerMode"],
            "maxTokens": view["maxTokens"],
            "targetRatio": view["targetRatio"],
            "preserveSystemPrompt": view["preserveSystemPrompt"],
            "mcpDescriptionCompressionEnabled": view["mcpDescriptionCompressionEnabled"],
        },
    }))
}

/// The ported compression engines (the native explicit engine map).
const ENGINE_IDS: [&str; 11] = [
    "session-dedup",
    "ccr",
    "lite",
    "rtk",
    "codex-responses",
    "headroom",
    "relevance",
    "caveman",
    "aggressive",
    "llmlingua",
    "ultra",
];

/// Legacy `handleSetCompressionEngine` over the native settings.
async fn set_compression_engine(context: &ToolContext, args: &Args) -> Outcome {
    if args.get("outputMode").and_then(Value::as_bool) == Some(true) {
        return unaudited(proxied(Err(
            "Caveman output mode is not configurable in this router".to_owned(),
        )));
    }
    let mut settings = match current_compression(context).await {
        Ok(settings) => settings,
        Err(message) => return unaudited(proxied(Err(message))),
    };
    let caveman = text(args, "cavemanIntensity");
    let rtk = text(args, "rtkIntensity");
    settings["enabled"] = json!(true);
    if let Some(engine) = text(args, "engine") {
        settings["defaultMode"] = json!(if engine == "caveman" {
            "standard"
        } else {
            engine
        });
        if engine == "off" {
            settings["enabled"] = json!(false);
        } else if engine != "stacked" {
            let current = settings["engines"].as_object().cloned().unwrap_or_default();
            let ids: Vec<String> = if current.is_empty() {
                ENGINE_IDS.iter().map(|id| (*id).to_owned()).collect()
            } else {
                current.keys().cloned().collect()
            };
            let mut engines = Map::new();
            for id in ids {
                let mut toggle = current
                    .get(&id)
                    .filter(|toggle| toggle.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                toggle["enabled"] = json!(id == engine);
                if let ("caveman", Some(level), _) | ("rtk", _, Some(level)) =
                    (id.as_str(), caveman, rtk)
                {
                    toggle["level"] = json!(level);
                }
                engines.insert(id, toggle);
            }
            settings["engines"] = Value::Object(engines);
        }
    }
    if let Some(level) = caveman {
        settings["caveman"]["intensity"] = json!(level);
    }
    if let Some(level) = rtk {
        settings["rtk"]["intensity"] = json!(level);
    }
    unaudited(proxied(
        store_compression(context, settings)
            .await
            .map(|stored| json!({"success": true, "settings": stored})),
    ))
}

/// Legacy `handleListCompressionCombos`: the seeded default combo, the
/// only one the native router keeps.
async fn list_compression_combos(context: &ToolContext) -> Outcome {
    let settings = match current_compression(context).await {
        Ok(settings) => settings,
        Err(message) => return unaudited(proxied(Err(message))),
    };
    let (description, pipeline) = if settings["defaultCombo"].as_str() == Some("rtk-caveman") {
        (
            "Default RTK + Caveman compression pipeline",
            json!([
                {"engine": "rtk", "intensity": "standard"},
                {"engine": "caveman", "intensity": "full"},
            ]),
        )
    } else {
        (
            "Default lossless dedup and whitespace compression",
            json!([{"engine": "session-dedup"}, {"engine": "lite"}]),
        )
    };
    unaudited(Outcome::ok(json!({"combos": [{
        "id": "default-caveman",
        "name": "Standard Savings",
        "description": description,
        "pipeline": pipeline,
        "languagePacks": ["en"],
        "outputMode": false,
        "outputModeIntensity": "full",
        "isDefault": true,
        "createdAt": "",
        "updatedAt": "",
    }]})))
}

/// Legacy `handleCompressionComboStats`.
async fn compression_combo_stats(context: &ToolContext, args: &Args) -> Outcome {
    let since = text(args, "since").filter(|since| *since != "all");
    let summary = match analytics_summary(context, since).await {
        Ok(summary) => summary,
        Err(message) => return unaudited(proxied(Err(message))),
    };
    let result = match text(args, "comboId") {
        None => summary,
        Some(combo) => {
            let stats = summary["byCompressionCombo"]
                .get(combo)
                .cloned()
                .unwrap_or_else(|| json!({"count": 0, "tokensSaved": 0}));
            json!({"comboId": combo, "summary": summary, "combo": stats})
        }
    };
    unaudited(Outcome::ok(result))
}

// ---------------------------------------------------------------------------
// Dispatch and listing
// ---------------------------------------------------------------------------

/// Run a catalog tool.
pub(super) async fn execute(name: &str, context: &ToolContext, args: &Args) -> Outcome {
    match name {
        "omniroute_get_health" => get_health(context).await,
        "omniroute_list_combos" => list_combos(context, args).await,
        "omniroute_switch_combo" => switch_combo(context, args).await,
        "omniroute_check_quota" => check_quota(context, args).await,
        "omniroute_cost_report" => cost_report(context, args).await,
        "omniroute_simulate_route" => simulate_route(context, args).await,
        "omniroute_set_budget_guard" => set_budget_guard(context, args).await,
        "omniroute_set_routing_strategy" => set_routing_strategy(context, args).await,
        "omniroute_test_combo" => test_combo(context, args).await,
        "omniroute_get_provider_metrics" => get_provider_metrics(context, args).await,
        "omniroute_best_combo_for_task" => best_combo_for_task(context, args).await,
        "omniroute_explain_route" => explain_route(context, args).await,
        "omniroute_get_session_snapshot" => get_session_snapshot(context).await,
        "omniroute_compression_status" => compression_status(context).await,
        "omniroute_compression_configure" => compression_configure(context, args).await,
        "omniroute_set_compression_engine" => set_compression_engine(context, args).await,
        "omniroute_list_compression_combos" => list_compression_combos(context).await,
        "omniroute_compression_combo_stats" => compression_combo_stats(context, args).await,
        _ if skills::serves(name) => skills::execute(name, context, args).await,
        _ => ops::execute(name, context, args).await,
    }
}

/// Every catalog tool: the server.ts and advanced tools, the ported tools
/// of `ops`, then the skill and plugin tools of `skills`.
pub(super) fn tools() -> impl Iterator<Item = &'static Tool> {
    TOOLS
        .iter()
        .chain(ops::TOOLS.iter())
        .chain(skills::TOOLS.iter())
}

fn enum_valid(args: &Args, key: &str, values: &[&str], required: bool) -> bool {
    match args.get(key) {
        None => !required,
        Some(value) => value.as_str().is_some_and(|value| values.contains(&value)),
    }
}

fn optional_bool(args: &Args, key: &str) -> bool {
    args.get(key).is_none_or(Value::is_boolean)
}

fn optional_number(args: &Args, key: &str) -> bool {
    args.get(key).is_none_or(Value::is_number)
}

fn required_string(args: &Args, key: &str) -> bool {
    args.get(key).is_some_and(Value::is_string)
}

fn no_arguments() -> Value {
    let mut schema = object_schema(json!({}), &[]);
    schema["description"] = json!("No parameters required");
    schema
}

pub(super) static TOOLS: [Tool; 18] = [
    Tool {
        name: "omniroute_get_health",
        description: "Returns RedRouter health status including uptime, memory, circuit breakers, rate limits, and cache stats",
        scopes: &["read:health"],
        source_endpoints: &["/api/monitoring/health", "/api/resilience", "/api/rate-limits"],
        schema: no_arguments,
        validate: |_| true,
    },
    Tool {
        name: "omniroute_list_combos",
        description: "Lists all configured combos (model chains) with strategies and optional metrics",
        scopes: &["read:combos"],
        source_endpoints: &["/api/combos", "/api/combos/metrics"],
        schema: || {
            object_schema(
                json!({"includeMetrics": {"type": "boolean", "description": "Include request count, success rate, latency, and cost metrics per combo"}}),
                &[],
            )
        },
        validate: |args| optional_bool(args, "includeMetrics"),
    },
    Tool {
        name: "omniroute_switch_combo",
        description: "Activates or deactivates a combo for routing",
        scopes: &["write:combos"],
        source_endpoints: &["/api/combos"],
        schema: || {
            object_schema(
                json!({
                    "comboId": {"type": "string", "description": "ID of the combo to activate/deactivate"},
                    "active": {"type": "boolean", "description": "Whether to enable or disable the combo"}
                }),
                &["comboId", "active"],
            )
        },
        validate: |args| {
            required_string(args, "comboId") && args.get("active").is_some_and(Value::is_boolean)
        },
    },
    Tool {
        name: "omniroute_check_quota",
        description: "Checks remaining API quota for one or all providers",
        scopes: &["read:quota"],
        source_endpoints: &["/api/usage/quota", "/api/token-health", "/api/rate-limits"],
        schema: || {
            object_schema(
                json!({
                    "provider": {"type": "string", "description": "Filter by provider name (e.g., 'claude', 'gemini'). If omitted, returns all providers."},
                    "connectionId": {"type": "string", "description": "Filter by specific connection ID"}
                }),
                &[],
            )
        },
        validate: |args| optional_string(args, "provider") && optional_string(args, "connectionId"),
    },
    Tool {
        name: "omniroute_cost_report",
        description: "Generates a cost report for the specified period",
        scopes: &["read:usage"],
        source_endpoints: &["/api/usage/analytics", "/api/usage/budget"],
        schema: || {
            object_schema(
                json!({"period": {"type": "string", "enum": ["session", "day", "week", "month"], "default": "session", "description": "Time period for the cost report"}}),
                &[],
            )
        },
        validate: |args| enum_valid(args, "period", &["session", "day", "week", "month"], false),
    },
    Tool {
        name: "omniroute_simulate_route",
        description: "Simulates the routing path a request would take without executing it (dry-run)",
        scopes: &["read:health", "read:combos"],
        source_endpoints: &["/api/combos", "/api/monitoring/health", "/api/resilience"],
        schema: || {
            object_schema(
                json!({
                    "model": {"type": "string", "description": "Target model for simulation"},
                    "promptTokenEstimate": {"type": "number", "description": "Estimated prompt token count"},
                    "combo": {"type": "string", "description": "Specific combo to simulate (default: active combo)"}
                }),
                &["model", "promptTokenEstimate"],
            )
        },
        validate: |args| {
            required_string(args, "model")
                && args.get("promptTokenEstimate").is_some_and(Value::is_number)
                && optional_string(args, "combo")
        },
    },
    Tool {
        name: "omniroute_set_budget_guard",
        description: "Sets a session budget limit with configurable action when exceeded (degrade/block/alert)",
        scopes: &["write:budget"],
        source_endpoints: &["/api/usage/budget"],
        schema: || {
            object_schema(
                json!({
                    "maxCost": {"type": "number", "description": "Maximum cost in USD for this session"},
                    "action": {"type": "string", "enum": ["degrade", "block", "alert"], "description": "Action when budget is exceeded"},
                    "degradeToTier": {"type": "string", "enum": ["cheap", "free"], "description": "If action=degrade, which tier to fall back to"}
                }),
                &["maxCost", "action"],
            )
        },
        validate: |args| {
            args.get("maxCost").is_some_and(Value::is_number)
                && enum_valid(args, "action", &["degrade", "block", "alert"], true)
                && enum_valid(args, "degradeToTier", &["cheap", "free"], false)
        },
    },
    Tool {
        name: "omniroute_set_routing_strategy",
        description: "Updates combo routing strategy at runtime (priority/weighted/round-robin/auto/etc.)",
        scopes: &["write:combos"],
        source_endpoints: &["/api/combos", "/api/combos/{id}"],
        schema: || {
            object_schema(
                json!({
                    "comboId": {"type": "string", "description": "Combo ID or name to update"},
                    "strategy": {"type": "string", "enum": ROUTING_STRATEGIES, "description": "Routing strategy to apply"},
                    "autoRoutingStrategy": {"type": "string", "enum": AUTO_ROUTING_STRATEGIES, "description": "Optional strategy used by auto mode (only used when strategy='auto')"}
                }),
                &["comboId", "strategy"],
            )
        },
        validate: |args| {
            required_string(args, "comboId")
                && enum_valid(args, "strategy", &ROUTING_STRATEGIES, true)
                && enum_valid(args, "autoRoutingStrategy", &AUTO_ROUTING_STRATEGIES, false)
        },
    },
    Tool {
        name: "omniroute_test_combo",
        description: "Tests each provider in a combo with a real prompt, reporting latency, cost, and success per provider",
        scopes: &["execute:completions", "read:combos"],
        source_endpoints: &["/api/combos/test", "/v1/chat/completions"],
        schema: || {
            object_schema(
                json!({
                    "comboId": {"type": "string", "description": "ID of the combo to test"},
                    "testPrompt": {"type": "string", "maxLength": 500, "description": "Short test prompt (max 500 chars)"}
                }),
                &["comboId", "testPrompt"],
            )
        },
        validate: |args| {
            required_string(args, "comboId")
                && text(args, "testPrompt")
                    .is_some_and(|prompt| prompt.encode_utf16().count() <= 500)
        },
    },
    Tool {
        name: "omniroute_get_provider_metrics",
        description: "Returns detailed metrics for a specific provider including latency percentiles and circuit breaker state",
        scopes: &["read:health"],
        source_endpoints: &["/api/provider-metrics", "/api/resilience"],
        schema: || {
            object_schema(
                json!({"provider": {"type": "string", "description": "Provider name (e.g., 'claude', 'antigravity', 'codex')"}}),
                &["provider"],
            )
        },
        validate: |args| required_string(args, "provider"),
    },
    Tool {
        name: "omniroute_best_combo_for_task",
        description: "Recommends the best combo for a task type based on provider fitness and constraints",
        scopes: &["read:combos", "read:health"],
        source_endpoints: &["/api/combos", "/api/combos/metrics", "/api/monitoring/health"],
        schema: || {
            object_schema(
                json!({
                    "taskType": {"type": "string", "enum": TASK_TYPES, "description": "Type of task to find the best combo for"},
                    "budgetConstraint": {"type": "number", "description": "Maximum cost in USD"},
                    "latencyConstraint": {"type": "number", "description": "Maximum acceptable latency in ms"}
                }),
                &["taskType"],
            )
        },
        validate: |args| {
            enum_valid(args, "taskType", &TASK_TYPES, true)
                && optional_number(args, "budgetConstraint")
                && optional_number(args, "latencyConstraint")
        },
    },
    Tool {
        name: "omniroute_explain_route",
        description: "Explains why a request was routed to a specific provider, showing scoring factors and fallbacks",
        scopes: &["read:health", "read:usage"],
        source_endpoints: &[],
        schema: || {
            object_schema(
                json!({"requestId": {"type": "string", "description": "Request ID from the X-Request-Id header"}}),
                &["requestId"],
            )
        },
        validate: |args| required_string(args, "requestId"),
    },
    Tool {
        name: "omniroute_get_session_snapshot",
        description: "Returns a full snapshot of the current working session: cost, tokens, top models, errors, budget status",
        scopes: &["read:usage"],
        source_endpoints: &["/api/usage/analytics", "/api/telemetry/summary"],
        schema: no_arguments,
        validate: |_| true,
    },
    Tool {
        name: "omniroute_compression_status",
        description: "Returns current compression configuration, strategy, analytics summary (requests compressed, tokens saved, avg ratio), and provider-aware cache statistics.",
        scopes: &["read:compression"],
        source_endpoints: &["/api/compression/status"],
        schema: no_arguments,
        validate: |_| true,
    },
    Tool {
        name: "omniroute_compression_configure",
        description: "Configure compression settings at runtime. Supports enabling/disabling compression, changing strategy (off/lite/standard/aggressive/ultra/rtk/stacked), adjusting maxTokens threshold, targetRatio, auto-trigger mode, system prompt preservation, and MCP description compression.",
        scopes: &["write:compression"],
        source_endpoints: &["/api/compression/configure"],
        schema: || {
            object_schema(
                json!({
                    "enabled": {"type": "boolean"},
                    "strategy": {"type": "string", "enum": COMPRESSION_MODES, "description": "Compression mode"},
                    "autoTriggerMode": {"type": "string", "enum": COMPRESSION_MODES},
                    "maxTokens": {"type": "integer", "minimum": 0, "description": "Maximum tokens before compression triggers"},
                    "targetRatio": {"type": "number", "description": "Target compression ratio (0.0–1.0)"},
                    "preserveSystemPrompt": {"type": "boolean"},
                    "mcpDescriptionCompressionEnabled": {"type": "boolean"}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_bool(args, "enabled")
                && enum_valid(args, "strategy", &COMPRESSION_MODES, false)
                && enum_valid(args, "autoTriggerMode", &COMPRESSION_MODES, false)
                && optional_int(args, "maxTokens", 0.0, f64::MAX)
                && optional_number(args, "targetRatio")
                && optional_bool(args, "preserveSystemPrompt")
                && optional_bool(args, "mcpDescriptionCompressionEnabled")
        },
    },
    Tool {
        name: "omniroute_set_compression_engine",
        description: "Set the active compression engine and Caveman/RTK runtime options.",
        scopes: &["write:compression"],
        source_endpoints: &["/api/settings/compression", "/api/context/rtk/config"],
        schema: || {
            object_schema(
                json!({
                    "engine": {"type": "string", "enum": ["off", "caveman", "rtk", "codex-responses", "stacked"]},
                    "cavemanIntensity": {"type": "string", "enum": ["lite", "full", "ultra"]},
                    "rtkIntensity": {"type": "string", "enum": ["minimal", "standard", "aggressive"]},
                    "outputMode": {"type": "boolean"}
                }),
                &[],
            )
        },
        validate: |args| {
            enum_valid(
                args,
                "engine",
                &["off", "caveman", "rtk", "codex-responses", "stacked"],
                false,
            ) && enum_valid(args, "cavemanIntensity", &["lite", "full", "ultra"], false)
                && enum_valid(args, "rtkIntensity", &["minimal", "standard", "aggressive"], false)
                && optional_bool(args, "outputMode")
        },
    },
    Tool {
        name: "omniroute_list_compression_combos",
        description: "List compression combos and their engine pipelines.",
        scopes: &["read:compression"],
        source_endpoints: &["/api/context/combos"],
        schema: || object_schema(json!({}), &[]),
        validate: |_| true,
    },
    Tool {
        name: "omniroute_compression_combo_stats",
        description: "Get compression analytics grouped by engine and compression combo.",
        scopes: &["read:compression"],
        source_endpoints: &["/api/context/analytics"],
        schema: || {
            object_schema(
                json!({
                    "comboId": {"type": "string"},
                    "since": {"type": "string", "enum": ["24h", "7d", "30d", "all"]}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "comboId")
                && enum_valid(args, "since", &["24h", "7d", "30d", "all"], false)
        },
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn families() -> HashMap<String, String> {
        HashMap::from([
            ("claude-main".to_owned(), "claude".to_owned()),
            ("ds".to_owned(), "deepseek".to_owned()),
        ])
    }

    #[test]
    fn combo_steps_take_the_connection_family_and_nested_combos() {
        let combo = json!({"id": "c", "targets": [
            {"provider_id": "claude-main", "model": "sonnet", "input_cost_per_million": 2.5},
            {"kind": "combo-ref", "combo_id": "inner"},
            {"provider_id": "unknown-conn", "model": "m"}
        ]});
        let models = combo_models(&combo, &families());
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].provider, "claude");
        assert_eq!(models[0].connection.as_deref(), Some("claude-main"));
        assert!((models[0].input_cost_per_million - 2.5).abs() < f64::EPSILON);
        assert_eq!(models[1].provider, "combo");
        assert_eq!(models[1].model, "inner");
        assert!((models[1].input_cost_per_million - 3.0).abs() < f64::EPSILON);
        assert_eq!(models[2].provider, "unknown-conn");
    }

    #[test]
    fn best_combo_scores_preferred_providers_and_name_traits() {
        let combos = vec![
            json!({"id": "slow", "enabled": true, "targets": [{"provider_id": "ds", "model": "x"}]}),
            json!({"id": "fast-claude", "enabled": true, "targets": [{"provider_id": "claude-main", "model": "y"}]}),
            json!({"id": "off", "enabled": false, "targets": [{"provider_id": "claude-main", "model": "y"}]}),
        ];
        let scored = score_combos(&combos, &families(), "coding");
        assert_eq!(scored.len(), 2);
        assert_eq!(combo_id(scored[0].combo), "fast-claude");
        assert_eq!(scored[0].score, 35);
        assert_eq!(scored[1].score, 20);
        assert!(!scored[0].free);
    }

    #[test]
    fn quota_entries_report_the_tightest_window() {
        let provider = json!({"id": "c1", "provider": "claude", "label": "", "account_email": "a@example.com", "enabled": true, "credential_expired": false});
        let quota = json!({"provider_id": "c1", "limit_reached": false,
            "session": {"remaining_percent": 40.0, "reset_at_unix_ms": 1_700_000_000_000_i64},
            "weekly": {"remaining_percent": 75.5}});
        let entry = quota_entry(&provider, Some(&quota), 0);
        assert_eq!(entry["name"], "a@example.com");
        assert_eq!(entry["quotaTotal"], 100);
        assert_eq!(entry["quotaUsed"], 60);
        assert_eq!(entry["percentRemaining"], 40);
        assert_eq!(entry["resetAt"], "2023-11-14T22:13:20.000Z");
        assert_eq!(entry["tokenStatus"], "valid");
        let bare = quota_entry(&provider, None, 0);
        assert_eq!(bare["quotaTotal"], Value::Null);
        assert_eq!(bare["percentRemaining"], 100);
        let expiring = json!({"id": "c2", "provider": "codex", "expires_at_unix": 1000});
        assert_eq!(token_status(&expiring, 999_000), "expiring");
        assert_eq!(token_status(&expiring, 1_000_000), "expired");
    }

    #[test]
    fn combo_inputs_drop_view_only_fields() {
        let view = json!({"id": "c", "revision": "3", "tenant_id": "default", "protocol": "openai", "strategy": "priority", "fallback": false, "targets": [], "enabled": true, "last_known_good": {"provider_id": "p"}});
        let input = combo_input(&view);
        assert!(!input.contains_key("id"));
        assert!(!input.contains_key("revision"));
        assert!(!input.contains_key("last_known_good"));
        assert_eq!(input["strategy"], "priority");
    }

    #[test]
    fn numbers_print_like_javascript() {
        assert_eq!(num(3.0).to_string(), "3");
        assert_eq!(num(0.85).to_string(), "0.85");
        assert!((round4(0.000_123_45) - 0.0001).abs() < 1e-12);
        assert!((number(&json!("2.5"), 3.0) - 2.5).abs() < f64::EPSILON);
        assert!((number(&json!(""), 3.0) - 3.0).abs() < f64::EPSILON);
    }

    #[test]
    fn catalog_tools_validate_their_legacy_arguments() {
        let tool = |name: &str| TOOLS.iter().find(|tool| tool.name == name).unwrap();
        let args = |value: Value| value.as_object().unwrap().clone();
        let routing = tool("omniroute_set_routing_strategy");
        assert!((routing.validate)(&args(
            json!({"comboId": "c", "strategy": "auto", "autoRoutingStrategy": "cost"})
        )));
        assert!(!(routing.validate)(&args(
            json!({"comboId": "c", "strategy": "quota-share"})
        )));
        let budget = tool("omniroute_set_budget_guard");
        assert!(!(budget.validate)(&args(json!({"maxCost": 1}))));
        assert!((budget.validate)(&args(
            json!({"maxCost": 1.5, "action": "block"})
        )));
        let test = tool("omniroute_test_combo");
        assert!(!(test.validate)(&args(
            json!({"comboId": "c", "testPrompt": "x".repeat(501)})
        )));
        for tool in &TOOLS {
            assert!(super::super::TOOLS
                .iter()
                .all(|served| served.name != tool.name));
            assert_eq!((tool.schema)()["type"], "object");
        }
    }
}
