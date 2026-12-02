//! The management MCP tools ported after the first catalog slice (legacy
//! `server.ts` and `tools/advancedTools.ts` handlers and
//! `tools/pickFastestModel.ts`), over native state.
//!
//! Combo metrics are aggregated from the request log since the daemon
//! started (the legacy kept them in process memory): a request counts for a
//! combo when its first attempt asked for the combo (`<id>` or
//! `combo/<id>`), succeeds when one of its attempts did, and falls back when
//! it took more than one attempt. The models catalog is the caller's model
//! listing (provider rows, with the accounts that can serve each model from
//! the native breakers, cooldowns, model lockouts and quota snapshots).
//! Combo creation writes a native combo whose id is the legacy name, with a
//! connection target where the provider names a connection and a
//! provider-pool target where it names a provider type. The resilience
//! profiles write the native connection cooldowns, provider breakers and
//! request queue. The database check reports the SQLite quick check, broken
//! combo references and quota snapshots of missing connections, and never
//! repairs. The fastest-model ranking is the legacy `rankBySpeed` over the
//! request log's latency rows. The 1proxy tools read the proxy registry's
//! `oneproxy` entries with the proxy health counters.

use super::*;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};

// ---------------------------------------------------------------------------
// Combo metrics from the request log
// ---------------------------------------------------------------------------

/// Request log pages read for combo metrics (200 attempts each).
const LOG_PAGES: usize = 25;

async fn logged_attempts(context: &ToolContext, from: i64, advanced: bool) -> Vec<Value> {
    let mut attempts = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..LOG_PAGES {
        let mut path = format!("/api/admin/request-log?from={from}&limit=200");
        if let Some(cursor) = &cursor {
            path.push_str("&cursor=");
            path.push_str(&encode(cursor));
        }
        let Ok(page) = get(context, &path, advanced).await else {
            break;
        };
        if let Some(rows) = page["requests"].as_array() {
            attempts.extend(rows.iter().cloned());
        }
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    attempts
}

/// A 2xx attempt without a failure label.
fn succeeded(attempt: &Value) -> bool {
    attempt["status"]
        .as_i64()
        .is_some_and(|status| (200..300).contains(&status))
        && attempt["error"].as_str().is_none_or(str::is_empty)
}

/// Legacy `ModelMetrics`.
#[derive(Default)]
struct Metric {
    requests: i64,
    successes: i64,
    failures: i64,
    latency: i64,
    /// When the newest request ran and whether it succeeded.
    last: Option<(i64, bool)>,
}

impl Metric {
    fn record(&mut self, success: bool, latency: i64, at: i64) {
        self.requests += 1;
        self.latency = self.latency.saturating_add(latency);
        if success {
            self.successes += 1;
        } else {
            self.failures += 1;
        }
        if self.last.is_none_or(|(seen, _)| at >= seen) {
            self.last = Some((at, success));
        }
    }

    fn average(&self) -> i64 {
        if self.requests > 0 {
            (self.latency as f64 / self.requests as f64).round() as i64
        } else {
            0
        }
    }

    fn percent(&self, part: i64) -> i64 {
        if self.requests > 0 {
            (part as f64 / self.requests as f64 * 100.0).round() as i64
        } else {
            0
        }
    }

    fn last_used(&self) -> Value {
        self.last.map_or(Value::Null, |(at, _)| json!(iso(at)))
    }

    /// Legacy `toMetricView`.
    fn view(&self) -> Map<String, Value> {
        let mut view = Map::new();
        view.insert("requests".into(), json!(self.requests));
        view.insert("successes".into(), json!(self.successes));
        view.insert("failures".into(), json!(self.failures));
        view.insert("totalLatencyMs".into(), json!(self.latency));
        view.insert(
            "lastStatus".into(),
            self.last.map_or(Value::Null, |(_, ok)| {
                json!(if ok { "ok" } else { "error" })
            }),
        );
        view.insert("lastUsedAt".into(), self.last_used());
        view.insert("avgLatencyMs".into(), json!(self.average()));
        view.insert("successRate".into(), json!(self.percent(self.successes)));
        view
    }
}

#[derive(Default)]
struct Traffic {
    total: Metric,
    fallbacks: i64,
    by_model: BTreeMap<String, Metric>,
    by_target: BTreeMap<String, (Map<String, Value>, Metric)>,
}

/// Legacy `getComboMetrics` over the aggregated traffic.
fn combo_view(traffic: &Traffic, strategy: &str) -> Value {
    let total = &traffic.total;
    let by_model: Map<String, Value> = traffic
        .by_model
        .iter()
        .map(|(model, metric)| (model.clone(), Value::Object(metric.view())))
        .collect();
    let by_target: Map<String, Value> = traffic
        .by_target
        .iter()
        .map(|(key, (target, metric))| {
            let mut view = target.clone();
            view.extend(metric.view());
            (key.clone(), Value::Object(view))
        })
        .collect();
    json!({
        "totalRequests": total.requests,
        "totalSuccesses": total.successes,
        "totalFailures": total.failures,
        "totalFallbacks": traffic.fallbacks,
        "totalLatencyMs": total.latency,
        "strategy": strategy,
        "lastUsedAt": total.last_used(),
        "intentCounts": {},
        "byModel": by_model,
        "byTarget": by_target,
        "productionTraffic": total.requests > 0,
        "persistedSkipBypassed": 0,
        "avgLatencyMs": total.average(),
        "successRate": total.percent(total.successes),
        "fallbackRate": total.percent(traffic.fallbacks),
        "shadow": {
            "totalRequests": 0,
            "totalSuccesses": 0,
            "totalFailures": 0,
            "totalLatencyMs": 0,
            "lastUsedAt": null,
            "byModel": {},
            "byTarget": {},
            "avgLatencyMs": 0,
            "successRate": 0,
        },
    })
}

/// The metrics of the combos (or of `only`) that served requests since the
/// daemon started, by combo id (legacy `getAllComboMetrics`).
pub(super) async fn combo_metrics(
    context: &ToolContext,
    combos: &[Value],
    only: Option<&str>,
    advanced: bool,
) -> HashMap<String, Value> {
    let uptime = i64::try_from(PROCESS_STARTED.elapsed().as_millis()).unwrap_or(0);
    let attempts = logged_attempts(context, (now_ms() - uptime).max(0), advanced).await;
    let mut requests: HashMap<&str, Vec<&Value>> = HashMap::new();
    for attempt in &attempts {
        if let Some(id) = attempt["request_id"].as_str() {
            requests.entry(id).or_default().push(attempt);
        }
    }
    let ids: HashSet<&str> = combos
        .iter()
        .map(combo_id)
        .filter(|id| !id.is_empty() && only.is_none_or(|only| only == *id))
        .collect();
    let mut traffic: HashMap<&str, Traffic> = HashMap::new();
    for attempts in requests.values_mut() {
        attempts.sort_by_key(|attempt| attempt["attempt"].as_i64().unwrap_or(0));
        let (Some(&first), Some(&last)) = (attempts.first(), attempts.last()) else {
            continue;
        };
        let requested = first["requested_model"].as_str().unwrap_or_default();
        let Some(&combo) = ids.get(requested.strip_prefix("combo/").unwrap_or(requested)) else {
            continue;
        };
        let served = attempts
            .iter()
            .copied()
            .find(|attempt| succeeded(attempt))
            .unwrap_or(last);
        let success = succeeded(served);
        let latency: i64 = attempts
            .iter()
            .map(|attempt| attempt["duration_ms"].as_i64().unwrap_or(0))
            .sum();
        let at = attempts
            .iter()
            .filter_map(|attempt| attempt["created_at_unix_ms"].as_i64())
            .max()
            .unwrap_or(0);
        let entry = traffic.entry(combo).or_default();
        entry.total.record(success, latency, at);
        if attempts.len() > 1 {
            entry.fallbacks += 1;
        }
        let model = served["model"].as_str().unwrap_or_default();
        if model.is_empty() {
            continue;
        }
        entry
            .by_model
            .entry(model.to_owned())
            .or_default()
            .record(success, latency, at);
        let connection = served["provider_id"].as_str().filter(|id| !id.is_empty());
        let key = connection.map_or_else(|| model.to_owned(), |id| format!("{id}/{model}"));
        let target = entry.by_target.entry(key.clone()).or_insert_with(|| {
            let mut target = Map::new();
            target.insert("executionKey".into(), json!(key));
            target.insert("stepId".into(), Value::Null);
            target.insert("model".into(), json!(model));
            target.insert(
                "provider".into(),
                served["provider"]
                    .as_str()
                    .filter(|provider| !provider.is_empty())
                    .map_or(Value::Null, |provider| json!(provider)),
            );
            target.insert("providerId".into(), json!(connection));
            target.insert("connectionId".into(), json!(connection));
            target.insert("label".into(), Value::Null);
            (target, Metric::default())
        });
        target.1.record(success, latency, at);
    }
    combos
        .iter()
        .filter_map(|combo| {
            let id = combo_id(combo);
            let traffic = traffic.get(id)?;
            let strategy = combo["strategy"].as_str().unwrap_or("priority");
            Some((id.to_owned(), combo_view(traffic, strategy)))
        })
        .collect()
}

/// Legacy `handleGetComboMetrics` (honoring `comboId`, which the legacy
/// route ignored).
async fn get_combo_metrics(context: &ToolContext, args: &Args) -> Outcome {
    let id = text(args, "comboId").unwrap_or_default();
    let combos = combos(context, false).await.unwrap_or_default();
    let known = [find_combo(&combos, id)
        .cloned()
        .unwrap_or_else(|| json!({"id": id}))];
    let metrics = combo_metrics(context, &known, Some(id), false).await;
    Outcome::ok(match metrics.get(id) {
        Some(view) => json!({"metrics": view}),
        None => json!({"metrics": null, "message": "No metrics for this combo yet"}),
    })
}

// ---------------------------------------------------------------------------
// Models catalog
// ---------------------------------------------------------------------------

const CAPABILITIES: [&str; 7] = [
    "chat",
    "embedding",
    "image",
    "audio",
    "video",
    "rerank",
    "moderation",
];

/// The caller's model listing: a client key's own `/v1/models` view, or
/// for the instance admin every routable provider model.
async fn listed_models(context: &ToolContext) -> Result<Vec<Value>, String> {
    let unavailable = |_| "Model catalog unavailable".to_owned();
    let state = &context.state;
    if context.caller.key_id.is_some() {
        return crate::authorized_models(state, &context.forwarded)
            .await
            .map(|models| crate::catalog_values(&models))
            .map_err(unavailable);
    }
    let Some(control) = &state.control_plane else {
        return Err("Management API is disabled".to_owned());
    };
    let catalog = control.model_catalog().await;
    let token = format!(
        "mcp-catalog-{}",
        random_uuid_v4().map_err(|error| error.to_string())?
    );
    let policies = crate::policy::ClientPolicies::single(&token);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|error| error.to_string())?,
    );
    let policy = policies
        .authenticate(&headers, crate::ProviderProtocol::OpenAi)
        .ok_or_else(|| "Model catalog unavailable".to_owned())?;
    crate::listed_models_for(state, policy, &catalog, true)
        .await
        .map(|models| crate::catalog_values(&models))
        .map_err(unavailable)
}

/// Legacy `normalizeCapability`.
fn normalize_capability(value: &str) -> String {
    match value {
        "embeddings" => "embedding",
        "images" => "image",
        "videos" => "video",
        "moderations" => "moderation",
        "chat-completions" => "chat",
        other => other,
    }
    .to_owned()
}

/// Legacy `getCatalogModelCapabilities`.
fn model_capabilities(model: &Value) -> Vec<String> {
    let listed = |key: &str| {
        model[key]
            .as_array()
            .filter(|values| !values.is_empty())
            .map(|values| {
                values
                    .iter()
                    .map(|value| {
                        normalize_capability(
                            &value
                                .as_str()
                                .map_or_else(|| value.to_string(), str::to_owned),
                        )
                    })
                    .collect()
            })
    };
    listed("capabilities")
        .or_else(|| listed("supported_endpoints"))
        .unwrap_or_else(|| match model["type"].as_str() {
            Some(kind) if !kind.is_empty() => vec![normalize_capability(kind)],
            _ => vec!["chat".to_owned()],
        })
}

/// Legacy `modelUnavailableReason` over a native connection's health.
fn account_reason(
    health: Option<&Value>,
    quota_spent: bool,
    model: &str,
    now: i64,
) -> Option<&'static str> {
    if let Some(health) = health {
        if !health["terminal_status"].is_null() {
            return Some("terminal");
        }
        if health["connection_cooldown_until_unix_ms"]
            .as_i64()
            .is_some_and(|until| until > now)
        {
            return Some("rate_limited");
        }
        let locked = health["model_lockouts"].as_array().is_some_and(|locks| {
            locks.iter().any(|lock| {
                lock["model"].as_str() == Some(model)
                    && lock["until_unix_ms"]
                        .as_i64()
                        .is_some_and(|until| until > now)
            })
        });
        if locked {
            return Some("model_locked");
        }
    }
    quota_spent.then_some("quota_exhausted")
}

/// Legacy `handleListModelsCatalog` over the listed models.
async fn list_models_catalog(context: &ToolContext, args: &Args) -> Outcome {
    let requested = text(args, "provider")
        .filter(|provider| !provider.is_empty())
        .map(crate::canonical_provider);
    let capability = text(args, "capability").map(normalize_capability);
    let providers = get(context, "/api/admin/providers", false)
        .await
        .ok()
        .and_then(|raw| raw["providers"].as_array().cloned())
        .unwrap_or_default();
    let connections: Vec<(String, String)> = providers
        .iter()
        .filter(|provider| provider["enabled"].as_bool() != Some(false))
        .filter_map(|provider| {
            Some((
                provider["id"].as_str()?.to_owned(),
                crate::canonical_provider(provider["provider"].as_str()?),
            ))
        })
        .collect();
    let unserved = requested
        .as_ref()
        .filter(|requested| !connections.iter().any(|(_, family)| family == *requested));
    if let Some(requested) = unserved {
        let result = json!({
            "models": [],
            "source": "provider_connections",
            "warning": format!("No active connections found for provider '{requested}'."),
        });
        return Outcome::ok(result).audit_output(json!({"modelCount": 0}));
    }
    let models = match listed_models(context).await {
        Ok(models) => models,
        Err(message) => return proxied(Err(message)),
    };
    let health: HashMap<String, Value> = provider_health(context, false)
        .await
        .into_iter()
        .filter_map(|entry| Some((entry["provider_id"].as_str()?.to_owned(), entry)))
        .collect();
    let spent: HashSet<String> = get(context, "/api/admin/provider-quotas", false)
        .await
        .ok()
        .and_then(|raw| raw["provider_quotas"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|quota| quota["limit_reached"].as_bool() == Some(true))
        .filter_map(|quota| quota["provider_id"].as_str().map(str::to_owned))
        .collect();
    let now = now_ms();
    let listed: Vec<Value> = models
        .iter()
        .filter(|model| !matches!(model["owned_by"].as_str(), Some("combo" | "alias")))
        .filter_map(|model| {
            let id = model["id"].as_str().filter(|id| !id.is_empty())?;
            let owner = model["owned_by"].as_str().unwrap_or("unknown");
            let family = crate::canonical_provider(owner);
            if requested
                .as_ref()
                .is_some_and(|requested| *requested != family)
            {
                return None;
            }
            let capabilities = model_capabilities(model);
            if capability
                .as_ref()
                .is_some_and(|capability| !capabilities.contains(capability))
            {
                return None;
            }
            let bare = id.split_once('/').map_or(id, |(_, bare)| bare);
            let reasons: Vec<Option<&'static str>> = connections
                .iter()
                .filter(|(_, owner)| *owner == family)
                .map(|(connection, _)| {
                    account_reason(
                        health.get(connection),
                        spent.contains(connection),
                        bare,
                        now,
                    )
                })
                .collect();
            let mut entry = json!({
                "id": id,
                "provider": owner,
                "capabilities": capabilities,
                "status": "available",
            });
            if !reasons.is_empty() {
                let available = reasons.iter().filter(|reason| reason.is_none()).count();
                entry["accounts"] = json!({"available": available, "total": reasons.len()});
                if available == 0 {
                    entry["status"] = json!("unavailable");
                    entry["unavailableReason"] = json!(reasons.iter().flatten().next());
                }
            }
            if let Some(context_length) = model["context_length"]
                .as_u64()
                .filter(|length| *length > 0)
            {
                entry["context_length"] = json!(context_length);
            }
            Some(entry)
        })
        .collect();
    let count = listed.len();
    Outcome::ok(json!({"models": listed, "source": "api"}))
        .audit_output(json!({"modelCount": count}))
}

// ---------------------------------------------------------------------------
// Combo creation
// ---------------------------------------------------------------------------

/// Legacy `handleCreateCombo`: `POST /api/combos`, natively a new combo
/// written through `PUT /api/admin/combos/{name}`.
async fn create_combo(context: &ToolContext, args: &Args) -> Outcome {
    let name = text(args, "name").unwrap_or_default().trim().to_owned();
    let existing = match combos(context, false).await {
        Ok(combos) => combos,
        Err(message) => return proxied(Err(message)),
    };
    if find_combo(&existing, &name).is_some() {
        return proxied(Err(
            r#"RedRouter API error [400]: {"error":"Combo name already exists"}"#.to_owned(),
        ));
    }
    let families = provider_families(context).await;
    let models = args
        .get("models")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let targets: Vec<Value> = models
        .iter()
        .map(|model| {
            let provider = model["provider"].as_str().unwrap_or_default();
            if families.contains_key(provider) {
                json!({"provider_id": provider, "model": model["model"]})
            } else {
                json!({
                    "kind": crate::control_plane::PROVIDER_POOL_TARGET,
                    "provider_id": provider,
                    "model": model["model"],
                })
            }
        })
        .collect();
    let mut input = Map::new();
    input.insert(
        "strategy".to_owned(),
        json!(text(args, "strategy").unwrap_or("priority")),
    );
    input.insert("targets".to_owned(), json!(targets));
    input.insert("enabled".to_owned(), json!(true));
    let created = match put_combo(context, &name, input, false).await {
        Ok(created) => created,
        Err(message) => return proxied(Err(message)),
    };
    let id = created["id"].as_str().unwrap_or(&name).to_owned();
    let listed: Vec<Value> = models
        .iter()
        .enumerate()
        .map(|(index, model)| {
            json!({"provider": model["provider"], "model": model["model"], "priority": index + 1})
        })
        .collect();
    Outcome::ok(json!({
        "id": id,
        "name": id,
        "models": listed,
        "strategy": created["strategy"],
        "enabled": created["enabled"],
    }))
}

// ---------------------------------------------------------------------------
// Resilience profiles
// ---------------------------------------------------------------------------

/// Legacy `RESILIENCE_PROFILES`.
fn resilience_profile(name: &str) -> Option<Value> {
    let profile = |queue: [u64; 3],
                   oauth: (u64, bool, u64),
                   apikey: (u64, bool, u64),
                   breakers: [u64; 4]| {
        json!({
            "requestQueue": {
                "requestsPerMinute": queue[0],
                "minTimeBetweenRequestsMs": queue[1],
                "concurrentRequests": queue[2],
            },
            "connectionCooldown": {
                "oauth": {"baseCooldownMs": oauth.0, "useUpstreamRetryHints": oauth.1, "maxBackoffSteps": oauth.2},
                "apikey": {"baseCooldownMs": apikey.0, "useUpstreamRetryHints": apikey.1, "maxBackoffSteps": apikey.2},
            },
            "providerBreaker": {
                "oauth": {"failureThreshold": breakers[0], "resetTimeoutMs": breakers[1]},
                "apikey": {"failureThreshold": breakers[2], "resetTimeoutMs": breakers[3]},
            },
        })
    };
    match name {
        "aggressive" => Some(profile(
            [180, 100, 16],
            (30_000, false, 4),
            (2_000, true, 3),
            [2, 30_000, 3, 15_000],
        )),
        "balanced" => Some(profile(
            [100, 200, 10],
            (60_000, false, 8),
            (3_000, true, 5),
            [3, 60_000, 5, 30_000],
        )),
        "conservative" => Some(profile(
            [60, 350, 6],
            (120_000, false, 10),
            (30_000, false, 8),
            [8, 120_000, 8, 60_000],
        )),
        _ => None,
    }
}

/// Legacy `handleSetResilienceProfile`: `PATCH /api/resilience`, natively
/// the runtime settings' connection cooldowns and provider breakers (each
/// breaker keeps its degradation threshold, at most the new failure
/// threshold) and the `request_queue` global setting's rate, spacing and
/// concurrency.
async fn set_resilience_profile(context: &ToolContext, args: &Args) -> Outcome {
    let name = text(args, "profile").unwrap_or_default();
    let Some(settings) = resilience_profile(name) else {
        return proxied(Err(format!("Invalid profile \"{name}\"")));
    };
    let current = match get(context, "/api/admin/runtime-settings", true).await {
        Ok(raw) => raw["runtime_settings"].clone(),
        Err(message) => return proxied(Err(message)),
    };
    let cooldown = |kind: &str| {
        let profile = &settings["connectionCooldown"][kind];
        json!({
            "base_cooldown_ms": profile["baseCooldownMs"],
            "use_upstream_retry_hints": profile["useUpstreamRetryHints"],
            "max_backoff_steps": profile["maxBackoffSteps"],
        })
    };
    let breaker = |kind: &str| {
        let profile = &settings["providerBreaker"][kind];
        let failure = profile["failureThreshold"].as_u64().unwrap_or(1).max(1);
        let degradation = current[format!("{kind}_provider_breaker")]["degradation_threshold"]
            .as_u64()
            .unwrap_or(failure)
            .clamp(1, failure);
        json!({
            "failure_threshold": failure,
            "degradation_threshold": degradation,
            "reset_timeout_ms": profile["resetTimeoutMs"],
        })
    };
    let runtime = json!({
        "quota_preflight_enabled": current["quota_preflight_enabled"],
        "quota_preflight_threshold_percent": current["quota_preflight_threshold_percent"],
        "oauth_connection_cooldown": cooldown("oauth"),
        "apikey_connection_cooldown": cooldown("apikey"),
        "oauth_provider_breaker": breaker("oauth"),
        "apikey_provider_breaker": breaker("apikey"),
    });
    if let Err(message) = fetch(
        context,
        axum::http::Method::PUT,
        "/api/admin/runtime-settings",
        Some(&runtime),
        true,
    )
    .await
    {
        return proxied(Err(message));
    }
    let stored = match get(context, "/api/admin/global-settings", true).await {
        Ok(stored) => stored,
        Err(message) => return proxied(Err(message)),
    };
    let mut queue = stored["global_settings"]["request_queue"].clone();
    if !queue.is_object() {
        queue = serde_json::to_value(crate::request_queue::RequestQueue::default())
            .unwrap_or_else(|_| json!({}));
    }
    let limits = &settings["requestQueue"];
    queue["requests_per_minute"] = limits["requestsPerMinute"].clone();
    queue["min_time_between_requests_ms"] = limits["minTimeBetweenRequestsMs"].clone();
    queue["concurrent_requests"] = limits["concurrentRequests"].clone();
    if let Err(message) = fetch(
        context,
        axum::http::Method::PUT,
        "/api/admin/global-settings/request_queue",
        Some(&queue),
        true,
    )
    .await
    {
        return proxied(Err(message));
    }
    Outcome::ok(json!({"applied": true, "profile": name, "settings": settings}))
}

// ---------------------------------------------------------------------------
// Database health
// ---------------------------------------------------------------------------

fn issue(kind: &str, table: &str, description: &str, count: usize) -> Value {
    json!({"type": kind, "table": table, "description": description, "count": count})
}

/// Whether a combo target names a combo or connection that does not exist.
fn broken_target(target: &Value, combos: &HashSet<&str>, connections: &HashSet<&str>) -> bool {
    match target["kind"].as_str() {
        Some("combo-ref") => !target["combo_id"]
            .as_str()
            .is_some_and(|id| combos.contains(id)),
        Some(kind) if kind == crate::control_plane::PROVIDER_POOL_TARGET => false,
        _ => target["provider_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .is_some_and(|id| !connections.contains(id)),
    }
}

/// Legacy `handleDbHealthCheck` (`runManagedDbHealthCheck`) as a native
/// diagnosis; the repair flow is refused.
async fn db_health_check(context: &ToolContext, args: &Args) -> Outcome {
    if args.get("autoRepair").and_then(Value::as_bool) == Some(true) {
        return proxied(Err(
            "Database repair is not available in this router; run omniroute_db_health_check without autoRepair to diagnose".to_owned(),
        ));
    }
    let control = match control(context) {
        Ok(control) => control,
        Err(message) => return proxied(Err(message)),
    };
    let database = &control.0.database;
    let sqlite = database.is_sqlite().await;
    let mut issues = Vec::new();
    if sqlite && std::env::var("OMNIROUTE_SKIP_DB_HEALTHCHECK").as_deref() != Ok("1") {
        if let Some(pool) = database.sql_pool() {
            let verdict = sqlx::query_scalar::<_, String>("PRAGMA quick_check")
                .fetch_one(pool)
                .await;
            if !matches!(verdict.as_deref(), Ok("ok")) {
                issues.push(issue(
                    "integrity_check_failed",
                    "sqlite",
                    "SQLite integrity_check returned a non-ok status.",
                    1,
                ));
            }
        }
    }
    let providers = match get(context, "/api/admin/providers", false).await {
        Ok(raw) => raw,
        Err(message) => return proxied(Err(message)),
    };
    let connections: HashSet<&str> = providers["providers"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|provider| provider["id"].as_str())
        .collect();
    let combos = match combos(context, false).await {
        Ok(combos) => combos,
        Err(message) => return proxied(Err(message)),
    };
    let combo_ids: HashSet<&str> = combos.iter().map(combo_id).collect();
    let broken = combos
        .iter()
        .filter(|combo| {
            combo["targets"].as_array().is_some_and(|targets| {
                targets
                    .iter()
                    .any(|target| broken_target(target, &combo_ids, &connections))
            })
        })
        .count();
    if broken > 0 {
        issues.push(issue(
            "broken_reference",
            "combos",
            "Combos contained broken combo references or pinned connections that no longer exist.",
            broken,
        ));
    }
    let quotas = get(context, "/api/admin/provider-quotas", false)
        .await
        .unwrap_or_else(|_| json!({}));
    let stale = quotas["provider_quotas"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|quota| {
            quota["provider_id"]
                .as_str()
                .is_some_and(|id| !connections.contains(id))
        })
        .count();
    if stale > 0 {
        issues.push(issue(
            "stale_snapshot",
            "provider_quotas",
            "Quota snapshots referenced missing connections.",
            stale,
        ));
    }
    let driver = if sqlite {
        "sqlite"
    } else if database.sql_pool().is_some() {
        "postgres"
    } else {
        "reddb"
    };
    let healthy = issues.is_empty();
    Outcome::ok(json!({
        "isHealthy": healthy,
        "issues": issues,
        "repairedCount": 0,
        "backupCreated": false,
        "autoRepair": false,
        "checkedAt": iso(now_ms()),
        "driver": {"name": driver, "degraded": false},
    }))
    .audit_output(json!({"isHealthy": healthy, "repairedCount": 0}))
}

// ---------------------------------------------------------------------------
// Fastest model (legacy `rankBySpeed`)
// ---------------------------------------------------------------------------

const SPEED_FACTORS: [&str; 7] = [
    "ttft",
    "tps",
    "e2e",
    "p95",
    "health",
    "reliability",
    "stability",
];
/// Legacy `DEFAULT_SPEED_WEIGHTS`, in `SPEED_FACTORS` order.
const SPEED_WEIGHTS: [f64; 7] = [0.25, 0.2, 0.18, 0.12, 0.05, 0.15, 0.05];

/// A provider and model with its telemetry (positive finite values only).
struct Candidate {
    provider: String,
    model: String,
    state: &'static str,
    ttft: Option<f64>,
    tps: Option<f64>,
    e2e: Option<f64>,
    p95: Option<f64>,
    std_dev: Option<f64>,
    failure_rate: f64,
}

fn positive(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn clamp01(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn lower_is_better(value: Option<f64>, max: f64) -> f64 {
    match value {
        None => 0.5,
        Some(_) if max <= 0.0 => 1.0,
        Some(value) => clamp01(1.0 - value / max),
    }
}

fn higher_is_better(value: Option<f64>, max: f64) -> f64 {
    match value {
        None => 0.5,
        Some(_) if max <= 0.0 => 0.0,
        Some(value) => clamp01(value / max),
    }
}

fn pool_max(values: impl Iterator<Item = Option<f64>>, floor: f64) -> f64 {
    values.flatten().fold(floor, f64::max)
}

fn round_ms(value: f64) -> String {
    format!("{}ms", value.round())
}

/// Legacy `rankBySpeed`: candidates with their score, factors, metrics and
/// reason, highest score first.
fn rank_by_speed(
    candidates: &[Candidate],
    weights: &[f64; 7],
    include_unhealthy: bool,
) -> Vec<(f64, Value)> {
    let pool: Vec<&Candidate> = candidates
        .iter()
        .filter(|candidate| include_unhealthy || candidate.state != "OPEN")
        .collect();
    let ttft_max = pool_max(pool.iter().map(|c| c.ttft.or(c.p95)), 1.0);
    let e2e_max = pool_max(pool.iter().map(|c| c.e2e.or(c.p95)), 1.0);
    let p95_max = pool_max(pool.iter().map(|c| c.p95), 1.0);
    let tps_max = pool_max(pool.iter().map(|c| c.tps), 0.000_001);
    let std_max = pool_max(pool.iter().map(|c| c.std_dev), 0.001);
    let mut ranked: Vec<(f64, Value)> = pool
        .iter()
        .map(|candidate| {
            let failure = candidate.failure_rate.clamp(0.0, 1.0);
            let health = match candidate.state {
                "CLOSED" => 1.0,
                "HALF_OPEN" => 0.5,
                _ => 0.0,
            };
            let factors = [
                lower_is_better(candidate.ttft.or(candidate.p95), ttft_max),
                higher_is_better(candidate.tps, tps_max),
                lower_is_better(candidate.e2e.or(candidate.p95), e2e_max),
                lower_is_better(candidate.p95, p95_max),
                health,
                clamp01(1.0 - failure),
                lower_is_better(candidate.std_dev, std_max),
            ];
            let weighted: f64 = factors
                .iter()
                .zip(weights)
                .map(|(factor, weight)| factor * weight)
                .sum();
            let reliability = (0.25 + 0.75 * factors[5]).powi(2).max(0.05);
            let stability = (0.25 + 0.75 * factors[6]).powi(2).max(0.05);
            let score = clamp01(weighted * reliability * stability * health.max(0.25));
            let optional = |value: Option<f64>| value.map_or(Value::Null, num);
            let shown = |value: Option<f64>| value.map_or_else(|| "n/a".to_owned(), round_ms);
            let reason = format!(
                "SpeedRanking[ttft={:.2}, tps={:.2}, e2e={:.2}, p95={:.2}, reliability={:.2}, health={:.2}, stability={:.2}] → ttft={}, tps={}, e2e={}, p95={}, failRate={:.2}%, cb={}",
                factors[0],
                factors[1],
                factors[2],
                factors[3],
                factors[5],
                factors[4],
                factors[6],
                shown(candidate.ttft),
                candidate.tps.map_or_else(|| "n/a".to_owned(), |tps| format!("{tps:.1}")),
                shown(candidate.e2e),
                shown(candidate.p95),
                failure * 100.0,
                candidate.state,
            );
            let factor_view: Map<String, Value> = SPEED_FACTORS
                .iter()
                .zip(factors)
                .map(|(name, factor)| ((*name).to_owned(), num(factor)))
                .collect();
            let entry = json!({
                "provider": candidate.provider,
                "model": candidate.model,
                "score": num(score),
                "factors": factor_view,
                "metrics": {
                    "avgTtftMs": optional(candidate.ttft),
                    "avgTokensPerSecond": optional(candidate.tps),
                    "avgE2ELatencyMs": optional(candidate.e2e),
                    "p95LatencyMs": optional(candidate.p95),
                    "latencyStdDev": optional(candidate.std_dev),
                    "failureRate": num(failure),
                    "circuitBreakerState": candidate.state,
                },
                "reason": reason,
            });
            (score, entry)
        })
        .collect();
    ranked.sort_by(|left, right| right.0.total_cmp(&left.0));
    ranked
}

/// Legacy `providerQuotaStanding`: a provider is exhausted only when every
/// account with a known quota is spent.
fn quota_exhausted(quota: &Value, provider: &str) -> bool {
    let accounts: Vec<&Value> = quota["providers"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry["provider"].as_str() == Some(provider))
        .collect();
    !accounts.is_empty()
        && accounts.iter().all(|entry| {
            entry["quotaTotal"]
                .as_f64()
                .is_some_and(|total| total > 0.0)
                && entry["percentRemaining"].as_f64().unwrap_or(100.0) <= 0.0
        })
}

/// Legacy `handlePickFastestModel` over the request log's latency rows of
/// the last 30 days.
async fn pick_fastest_model(context: &ToolContext, args: &Args) -> Outcome {
    let combos = combos(context, true).await.unwrap_or_default();
    let target = text(args, "comboId").and_then(|id| find_combo(&combos, id));
    let scoped: Vec<&Value> = match target {
        Some(combo) => vec![combo],
        None => combos
            .iter()
            .filter(|combo| combo["enabled"].as_bool() != Some(false))
            .collect(),
    };
    if scoped.is_empty() {
        return plain_error(json!({"error": "No matching combos available"}));
    }
    let families = provider_families(context).await;
    let quota = quota(context, None, None, true)
        .await
        .unwrap_or_else(|_| json!({"providers": []}));
    let health = provider_health(context, true).await;
    let rows = latency_rows(context, None).await;
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for combo in scoped {
        for model in combo_models(combo, &families) {
            if model.provider.is_empty() || model.model.is_empty() {
                continue;
            }
            if quota_exhausted(&quota, &model.provider)
                || !seen.insert(format!("{}::{}", model.provider, model.model))
            {
                continue;
            }
            let row = rows.iter().find(|row| {
                row["provider"].as_str() == Some(model.provider.as_str())
                    && row["model"].as_str() == Some(model.model.as_str())
            });
            let metric = |key: &str| row.and_then(|row| positive(&row[key]));
            let failure_rate = row
                .and_then(|row| row["successRate"].as_f64())
                .map_or(0.0, |rate| 1.0 - rate);
            candidates.push(Candidate {
                state: family_state(&health, &families, &model.provider),
                ttft: metric("avgTtftMs"),
                tps: metric("avgTokensPerSecond"),
                e2e: metric("avgE2ELatencyMs"),
                p95: metric("p95LatencyMs"),
                std_dev: metric("latencyStdDev"),
                failure_rate,
                provider: model.provider,
                model: model.model,
            });
        }
    }
    if candidates.is_empty() {
        return plain_error(json!({"error": "No provider×model candidates available to rank"}));
    }
    let mut weights = SPEED_WEIGHTS;
    if let Some(overrides) = args.get("weights").and_then(Value::as_object) {
        for (index, name) in SPEED_FACTORS.iter().enumerate() {
            if let Some(weight) = overrides.get(*name).and_then(Value::as_f64) {
                weights[index] = weight;
            }
        }
    }
    let include_unhealthy = args.get("includeUnhealthy").and_then(Value::as_bool) == Some(true);
    let ranked = rank_by_speed(&candidates, &weights, include_unhealthy);
    let limit = number(args.get("limit").unwrap_or(&Value::Null), 10.0).clamp(1.0, 50.0) as usize;
    let trimmed: Vec<Value> = ranked
        .into_iter()
        .take(limit)
        .map(|(_, entry)| entry)
        .collect();
    if args.get("applyToCombo").and_then(Value::as_bool) == Some(true)
        && target.is_some()
        && !trimmed.is_empty()
    {
        return proxied(Err(
            "Auto routing sub-strategies are not configurable in this router".to_owned(),
        ));
    }
    let fastest = trimmed.first().map(|winner| {
        json!({
            "provider": winner["provider"],
            "model": winner["model"],
            "score": winner["score"],
            "reason": winner["reason"],
        })
    });
    let weight_view: Map<String, Value> = SPEED_FACTORS
        .iter()
        .zip(weights)
        .map(|(name, weight)| ((*name).to_owned(), num(weight)))
        .collect();
    Outcome::ok(json!({
        "fastest": fastest,
        "ranked": trimmed,
        "weights": weight_view,
        "comboScope": target.map(|combo| json!({"id": combo_id(combo), "name": combo_id(combo)})),
        "appliedToCombo": null,
    }))
}

// ---------------------------------------------------------------------------
// 1proxy tools over the proxy registry
// ---------------------------------------------------------------------------

/// A registry entry from the 1proxy marketplace with its health.
struct OneProxy {
    id: String,
    host: String,
    port: Value,
    kind: String,
    country: Option<String>,
    status: String,
    /// The share of carried attempts that succeeded, in percent.
    quality: Option<f64>,
    latency: Option<f64>,
    seen: Option<String>,
}

impl OneProxy {
    fn rotation_view(&self) -> Value {
        json!({
            "id": self.id,
            "host": self.host,
            "port": self.port,
            "type": self.kind,
            "countryCode": self.country,
            "qualityScore": self.quality.map(num),
            "latencyMs": self.latency.map(num),
        })
    }

    fn listing_view(&self) -> Value {
        let mut view = self.rotation_view();
        view["anonymity"] = Value::Null;
        view["googleAccess"] = json!(false);
        view["status"] = json!(self.status);
        view
    }

    fn alive(&self) -> bool {
        crate::control_plane::proxy_registry::alive(&self.status)
    }
}

/// Registry pages read for the 1proxy tools (200 entries each).
const REGISTRY_PAGES: usize = 50;

async fn oneproxy_entries(context: &ToolContext) -> Result<Vec<OneProxy>, String> {
    let mut rows = Vec::new();
    let mut offset = 0;
    for _ in 0..REGISTRY_PAGES {
        let page = get(
            context,
            &format!("/api/v1/management/proxies?limit=200&offset={offset}"),
            true,
        )
        .await?;
        let items = page["items"].as_array().cloned().unwrap_or_default();
        let count = items.len();
        rows.extend(
            items
                .into_iter()
                .filter(|item| item["source"].as_str() == Some("oneproxy")),
        );
        offset += count;
        let total = page["page"]["total"].as_u64().unwrap_or(0);
        if count == 0 || offset as u64 >= total {
            break;
        }
    }
    let health = get(context, "/api/v1/management/proxies/health", true)
        .await
        .unwrap_or_else(|_| json!({}));
    let signals: HashMap<&str, &Value> = health["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| Some((item["proxyId"].as_str()?, item)))
        .collect();
    Ok(rows
        .iter()
        .map(|row| {
            let id = row["id"].as_str().unwrap_or_default();
            let signal = signals.get(id);
            let carried =
                signal.is_some_and(|signal| signal["totalRequests"].as_i64().unwrap_or(0) > 0);
            OneProxy {
                id: id.to_owned(),
                host: row["host"].as_str().unwrap_or_default().to_owned(),
                port: row["port"].clone(),
                kind: row["type"].as_str().unwrap_or("http").to_owned(),
                country: row["region"]
                    .as_str()
                    .filter(|region| !region.is_empty())
                    .map(str::to_owned),
                status: row["status"]
                    .as_str()
                    .filter(|status| !status.is_empty())
                    .unwrap_or("active")
                    .to_owned(),
                quality: signal
                    .filter(|_| carried)
                    .and_then(|signal| signal["successRate"].as_f64()),
                latency: signal.and_then(|signal| signal["avgLatencyMs"].as_f64()),
                seen: signal
                    .and_then(|signal| signal["lastSeenAt"].as_str())
                    .map(str::to_owned),
            }
        })
        .collect())
}

/// Legacy `handleOneproxyFetch`.
async fn oneproxy_fetch(context: &ToolContext, args: &Args) -> Outcome {
    let entries = match oneproxy_entries(context).await {
        Ok(entries) => entries,
        Err(message) => return proxied(Err(message)),
    };
    let protocol = text(args, "protocol").filter(|value| !value.is_empty());
    let country = text(args, "countryCode").filter(|value| !value.is_empty());
    let min_quality = args
        .get("minQuality")
        .and_then(Value::as_f64)
        .filter(|min| *min != 0.0);
    let limit = args
        .get("limit")
        .and_then(Value::as_f64)
        .filter(|limit| *limit != 0.0)
        .map_or(50, |limit| limit.max(0.0) as usize);
    let matched: Vec<&OneProxy> = entries
        .iter()
        .filter(|entry| protocol.is_none_or(|protocol| entry.kind == protocol))
        .filter(|entry| {
            country.is_none_or(|country| {
                entry
                    .country
                    .as_deref()
                    .is_some_and(|code| code.eq_ignore_ascii_case(country))
            })
        })
        .filter(|entry| {
            min_quality.is_none_or(|min| entry.quality.is_some_and(|quality| quality >= min))
        })
        .collect();
    let items: Vec<Value> = matched
        .iter()
        .take(limit)
        .map(|entry| entry.listing_view())
        .collect();
    Outcome::ok(json!({"items": items, "total": matched.len()}))
}

/// The sequential rotation's cursor.
static ONEPROXY_CURSOR: AtomicUsize = AtomicUsize::new(0);

fn random_index(len: usize) -> usize {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 0;
    }
    (u64::from_le_bytes(bytes) % len as u64) as usize
}

/// Legacy `handleOneproxyRotate` over the alive 1proxy entries: `quality`
/// (the default) takes the best success rate, then the lowest latency.
async fn oneproxy_rotate(context: &ToolContext, args: &Args) -> Outcome {
    let entries = match oneproxy_entries(context).await {
        Ok(entries) => entries,
        Err(message) => return proxied(Err(message)),
    };
    let mut alive: Vec<&OneProxy> = entries.iter().filter(|entry| entry.alive()).collect();
    if alive.is_empty() {
        return proxied(Err("No active 1proxy proxies available".to_owned()));
    }
    alive.sort_by(|left, right| left.id.cmp(&right.id));
    let picked = match text(args, "strategy").unwrap_or("quality") {
        "random" => alive[random_index(alive.len())],
        "sequential" => alive[ONEPROXY_CURSOR.fetch_add(1, Ordering::Relaxed) % alive.len()],
        _ => {
            let rank = |value: Option<f64>, fallback: f64| value.unwrap_or(fallback);
            alive
                .iter()
                .copied()
                .min_by(|left, right| {
                    rank(right.quality, -1.0)
                        .total_cmp(&rank(left.quality, -1.0))
                        .then_with(|| {
                            rank(left.latency, f64::MAX).total_cmp(&rank(right.latency, f64::MAX))
                        })
                })
                .unwrap_or(alive[0])
        }
    };
    Outcome::ok(picked.rotation_view())
}

fn counts(values: impl Iterator<Item = String>, key: &str) -> Vec<Value> {
    let mut counted: BTreeMap<String, usize> = BTreeMap::new();
    for value in values {
        *counted.entry(value).or_default() += 1;
    }
    let mut rows: Vec<(String, usize)> = counted.into_iter().collect();
    rows.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    rows.into_iter()
        .map(|(value, count)| json!({(key): value, "count": count}))
        .collect()
}

/// Legacy `handleOneproxyStats`: the registry's 1proxy entries (the
/// marketplace sync is not ported, so the sync status is empty).
async fn oneproxy_stats(context: &ToolContext) -> Outcome {
    let entries = match oneproxy_entries(context).await {
        Ok(entries) => entries,
        Err(message) => return proxied(Err(message)),
    };
    let qualities: Vec<f64> = entries.iter().filter_map(|entry| entry.quality).collect();
    let average = (!qualities.is_empty())
        .then(|| num(qualities.iter().sum::<f64>() / qualities.len() as f64));
    let stats = json!({
        "total": entries.len(),
        "active": entries.iter().filter(|entry| entry.alive()).count(),
        "avgQuality": average,
        "lastValidated": entries.iter().filter_map(|entry| entry.seen.clone()).max(),
        "byProtocol": counts(entries.iter().map(|entry| entry.kind.clone()), "protocol"),
        "byCountry": counts(entries.iter().filter_map(|entry| entry.country.clone()), "countryCode"),
    });
    Outcome::ok(json!({
        "stats": stats,
        "status": {
            "lastSyncSuccess": false,
            "lastSyncError": null,
            "lastSyncAt": null,
            "lastSyncCount": 0,
            "consecutiveFailures": 0,
        },
    }))
}

// ---------------------------------------------------------------------------
// Tool search (legacy `toolSearch/`)
// ---------------------------------------------------------------------------

/// Legacy `countOccurrences`: non-overlapping matches.
fn occurrences(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() {
        0
    } else {
        haystack.matches(needle).count()
    }
}

/// Legacy `scoreEntry`.
fn search_score(name: &str, description: &str, query: &str, tokens: &[&str]) -> usize {
    let name = name.to_lowercase();
    let description = description.to_lowercase();
    let mut score = 0;
    if name.contains(query) {
        score += 25;
    }
    score += tokens
        .iter()
        .map(|token| occurrences(&name, token) * 6)
        .sum::<usize>();
    if description.contains(query) {
        score += 20;
    }
    score += tokens
        .iter()
        .map(|token| occurrences(&description, token) * 3)
        .sum::<usize>();
    score
}

/// Legacy `zodTypeToTs` over a JSON schema.
fn ts_type(schema: &Value, depth: usize) -> String {
    if let Some(values) = schema["enum"].as_array() {
        return values
            .iter()
            .map(|value| format!("'{}'", value.as_str().unwrap_or_default()))
            .collect::<Vec<_>>()
            .join(" | ");
    }
    match schema["type"].as_str() {
        Some("string") => "string".to_owned(),
        Some("number" | "integer") => "number".to_owned(),
        Some("boolean") => "boolean".to_owned(),
        Some("array") if schema["items"].is_object() => {
            format!("{}[]", ts_type(&schema["items"], depth))
        }
        Some("array") => "unknown[]".to_owned(),
        Some("object") if depth < 2 && schema["properties"].is_object() => {
            format!("{{ {} }}", ts_fields(schema, depth + 1))
        }
        _ => "unknown".to_owned(),
    }
}

fn ts_fields(schema: &Value, depth: usize) -> String {
    let required = schema["required"].as_array();
    schema["properties"]
        .as_object()
        .map(|properties| {
            properties
                .iter()
                .map(|(key, field)| {
                    let needed = required.is_some_and(|required| {
                        required
                            .iter()
                            .any(|name| name.as_str() == Some(key.as_str()))
                    });
                    let marker = if needed { "" } else { "?" };
                    format!("{key}{marker}: {}", ts_type(field, depth))
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default()
}

/// Legacy `zodToTsSignature`.
fn ts_signature(name: &str, schema: &Value) -> String {
    if schema["properties"].as_object().is_none_or(Map::is_empty) {
        return format!("{name}()");
    }
    format!("{name}(args: {{ {} }})", ts_fields(schema, 0))
}

/// Legacy `handleToolSearch` over the served tools (itself excluded); the
/// legacy handler never audits.
fn tool_search(args: &Args) -> Outcome {
    let query = text(args, "query").unwrap_or_default();
    let normalized = query.trim().to_lowercase();
    let limit = number(args.get("limit").unwrap_or(&Value::Null), 8.0).clamp(1.0, 25.0) as usize;
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    let mut hits: Vec<(usize, &Tool)> = if normalized.is_empty() {
        Vec::new()
    } else {
        served_tools()
            .filter(|tool| tool.name != "omniroute_tool_search")
            .map(|tool| {
                (
                    search_score(tool.name, tool.description, &normalized, &tokens),
                    tool,
                )
            })
            .filter(|(score, _)| *score > 0)
            .collect()
    };
    hits.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.name.cmp(right.1.name))
    });
    let tools: Vec<Value> = hits
        .iter()
        .take(limit)
        .map(|(_, tool)| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "scopes": tool.scopes,
                "signature": ts_signature(tool.name, &(tool.schema)()),
            })
        })
        .collect();
    unaudited(Outcome::ok(
        json!({"query": query, "count": tools.len(), "tools": tools}),
    ))
}

// ---------------------------------------------------------------------------
// Dispatch and listing
// ---------------------------------------------------------------------------

pub(super) async fn execute(name: &str, context: &ToolContext, args: &Args) -> Outcome {
    match name {
        "omniroute_get_combo_metrics" => get_combo_metrics(context, args).await,
        "omniroute_create_combo" => create_combo(context, args).await,
        "omniroute_list_models_catalog" => list_models_catalog(context, args).await,
        "omniroute_set_resilience_profile" => set_resilience_profile(context, args).await,
        "omniroute_pick_fastest_model" => pick_fastest_model(context, args).await,
        "omniroute_db_health_check" => db_health_check(context, args).await,
        "omniroute_oneproxy_fetch" => oneproxy_fetch(context, args).await,
        "omniroute_oneproxy_rotate" => oneproxy_rotate(context, args).await,
        "omniroute_oneproxy_stats" => oneproxy_stats(context).await,
        "omniroute_tool_search" => tool_search(args),
        _ => proxied(Err(format!("Tool {name} is not available"))),
    }
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn create_combo_valid(args: &Args) -> bool {
    text(args, "name").is_some_and(|name| (1..=100).contains(&utf16_len(name.trim())))
        && args.get("description").is_none_or(|description| {
            description
                .as_str()
                .is_some_and(|text| utf16_len(text) <= 2000)
        })
        && enum_valid(args, "strategy", &ROUTING_STRATEGIES, false)
        && args
            .get("models")
            .and_then(Value::as_array)
            .is_some_and(|models| {
                !models.is_empty()
                    && models
                        .iter()
                        .all(|model| model["provider"].is_string() && model["model"].is_string())
            })
}

fn weights_valid(args: &Args) -> bool {
    match args.get("weights") {
        None => true,
        Some(Value::Object(weights)) => SPEED_FACTORS.iter().all(|name| {
            weights
                .get(*name)
                .is_none_or(|weight| weight.as_f64().is_some_and(|weight| weight >= 0.0))
        }),
        Some(_) => false,
    }
}

pub(super) static TOOLS: [Tool; 10] = [
    Tool {
        name: "omniroute_get_combo_metrics",
        description: "Returns detailed performance metrics for a specific combo",
        scopes: &["read:combos"],
        source_endpoints: &["/api/combos/metrics"],
        schema: || {
            object_schema(
                json!({"comboId": {"type": "string", "description": "ID of the combo to get metrics for"}}),
                &["comboId"],
            )
        },
        validate: |args| required_string(args, "comboId"),
    },
    Tool {
        name: "omniroute_create_combo",
        description: "Registers a new combo (model chain) with name, models, and strategy",
        scopes: &["write:combos"],
        source_endpoints: &["/api/combos"],
        schema: || {
            object_schema(
                json!({
                    "name": {"type": "string", "minLength": 1, "maxLength": 100, "description": "Unique combo name (letters, numbers, spaces, -, _, /, ., [ and ])"},
                    "description": {"type": "string", "maxLength": 2000, "description": "Optional human-readable description"},
                    "strategy": {"type": "string", "enum": ROUTING_STRATEGIES, "description": "Routing strategy (default: priority)"},
                    "models": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "provider": {"type": "string", "description": "Provider name (e.g., 'claude', 'gemini')"},
                                "model": {"type": "string", "description": "Model ID for that provider"}
                            },
                            "required": ["provider", "model"],
                            "additionalProperties": false
                        },
                        "description": "Ordered model chain; order defines priority"
                    }
                }),
                &["name", "models"],
            )
        },
        validate: create_combo_valid,
    },
    Tool {
        name: "omniroute_list_models_catalog",
        description: "Lists all available AI models across providers with capabilities and pricing",
        scopes: &["read:models"],
        source_endpoints: &["/api/models/catalog", "/v1/models"],
        schema: || {
            object_schema(
                json!({
                    "provider": {"type": "string", "description": "Filter by provider name"},
                    "capability": {"type": "string", "enum": CAPABILITIES, "description": "Filter by model capability"}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "provider") && enum_valid(args, "capability", &CAPABILITIES, false)
        },
    },
    Tool {
        name: "omniroute_set_resilience_profile",
        description: "Applies a resilience profile controlling circuit breakers, retries, timeouts, and fallback depth",
        scopes: &["write:resilience"],
        source_endpoints: &["/api/resilience"],
        schema: || {
            object_schema(
                json!({"profile": {"type": "string", "enum": ["aggressive", "balanced", "conservative"], "description": "Resilience profile to apply"}}),
                &["profile"],
            )
        },
        validate: |args| {
            enum_valid(
                args,
                "profile",
                &["aggressive", "balanced", "conservative"],
                true,
            )
        },
    },
    Tool {
        name: "omniroute_pick_fastest_model",
        description: "Picks the fastest reliable provider-model pair from live telemetry.",
        scopes: &["read:combos", "read:health", "read:usage"],
        source_endpoints: &[
            "/api/combos",
            "/api/monitoring/health",
            "/api/usage/quota",
            "/api/usage/analytics",
        ],
        schema: || {
            let weight = json!({"type": "number", "minimum": 0});
            object_schema(
                json!({
                    "comboId": {"type": "string", "description": "Optional combo id or name to scope the ranking to. Omit to rank across all enabled combos."},
                    "includeUnhealthy": {"type": "boolean", "description": "When true, OPEN-circuit candidates are scored (sorted to the bottom) instead of filtered out."},
                    "weights": {
                        "type": "object",
                        "properties": {
                            "ttft": weight, "tps": weight, "e2e": weight, "p95": weight,
                            "health": weight, "reliability": weight, "stability": weight
                        },
                        "additionalProperties": false,
                        "description": "Optional speed-ranking weight overrides merged onto the defaults."
                    },
                    "applyToCombo": {"type": "boolean", "description": "When true + comboId present, switches the combo to auto/latency routing."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Ranked result limit."}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "comboId")
                && optional_bool(args, "includeUnhealthy")
                && weights_valid(args)
                && optional_bool(args, "applyToCombo")
                && optional_int(args, "limit", 1.0, 50.0)
        },
    },
    Tool {
        name: "omniroute_db_health_check",
        description: "Diagnoses or repairs RedRouter database drift, including broken combo references and orphan quota/domain rows",
        scopes: &["read:health", "write:resilience"],
        source_endpoints: &["/api/db/health"],
        schema: || {
            object_schema(
                json!({"autoRepair": {"type": "boolean", "description": "When true, runs the database auto-repair flow before returning the result"}}),
                &[],
            )
        },
        validate: |args| optional_bool(args, "autoRepair"),
    },
    Tool {
        name: "omniroute_oneproxy_fetch",
        description: "Fetch free proxies from the 1proxy marketplace with optional filters for protocol, country, and quality. Returns validated proxies with quality scores.",
        scopes: &["read:proxies"],
        source_endpoints: &["/api/settings/oneproxy"],
        schema: || {
            object_schema(
                json!({
                    "protocol": {"type": "string", "description": "Filter by protocol: http, https, socks4, socks5"},
                    "countryCode": {"type": "string", "description": "Filter by country code (e.g. US, DE)"},
                    "minQuality": {"type": "number", "description": "Minimum quality score (0-100)"},
                    "limit": {"type": "number", "description": "Maximum number of proxies to return"}
                }),
                &[],
            )
        },
        validate: |args| {
            optional_string(args, "protocol")
                && optional_string(args, "countryCode")
                && optional_number(args, "minQuality")
                && optional_number(args, "limit")
        },
    },
    Tool {
        name: "omniroute_oneproxy_rotate",
        description: "Get the next available free proxy from the 1proxy pool using the specified rotation strategy.",
        scopes: &["read:proxies"],
        source_endpoints: &["/api/settings/oneproxy/rotate"],
        schema: || {
            object_schema(
                json!({"strategy": {"type": "string", "enum": ["random", "quality", "sequential"], "description": "Rotation strategy: quality (best first), random, or sequential"}}),
                &[],
            )
        },
        validate: |args| enum_valid(args, "strategy", &["random", "quality", "sequential"], false),
    },
    Tool {
        name: "omniroute_oneproxy_stats",
        description: "Returns 1proxy sync status and statistics: total proxies, average quality, sync history, and distribution by protocol and country.",
        scopes: &["read:proxies"],
        source_endpoints: &["/api/settings/oneproxy"],
        schema: no_arguments,
        validate: |_| true,
    },
    Tool {
        name: "omniroute_tool_search",
        description: "Search MCP tools by keyword; returns compact one-line TS signatures for token-efficient discovery.",
        scopes: &["read:tools"],
        source_endpoints: &[],
        schema: || {
            let mut schema = object_schema(
                json!({
                    "query": {"type": "string", "minLength": 1, "description": "Natural-language or keyword query over tool names/descriptions"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 25, "description": "Max results (default 8)"}
                }),
                &["query"],
            );
            schema["description"] = json!("Search available MCP tools by keyword");
            schema
        },
        validate: |args| {
            text(args, "query").is_some_and(|query| !query.is_empty())
                && optional_int(args, "limit", 1.0, 25.0)
        },
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(request: &str, attempt: i64, model: &str, status: i64, at: i64) -> Value {
        json!({"request_id": request, "attempt": attempt, "requested_model": "combo/fast", "model": model,
            "provider": "claude", "provider_id": "c1", "status": status, "error": null,
            "duration_ms": 100, "created_at_unix_ms": at})
    }

    #[test]
    fn speed_ranking_prefers_fast_reliable_candidates() {
        let candidate = |model: &str, e2e: f64, failure: f64, state: &'static str| Candidate {
            provider: "p".to_owned(),
            model: model.to_owned(),
            state,
            ttft: None,
            tps: None,
            e2e: Some(e2e),
            p95: None,
            std_dev: None,
            failure_rate: failure,
        };
        let candidates = [
            candidate("slow", 2000.0, 0.0, "CLOSED"),
            candidate("fast", 500.0, 0.0, "CLOSED"),
            candidate("open", 100.0, 0.0, "OPEN"),
        ];
        let ranked = rank_by_speed(&candidates, &SPEED_WEIGHTS, false);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].1["model"], "fast");
        assert!(ranked[0].0 > ranked[1].0);
        assert_eq!(ranked[0].1["factors"]["e2e"], 0.75);
        assert_eq!(ranked[0].1["metrics"]["circuitBreakerState"], "CLOSED");
        assert!(ranked[0].1["reason"]
            .as_str()
            .unwrap()
            .ends_with("ttft=n/a, tps=n/a, e2e=500ms, p95=n/a, failRate=0.00%, cb=CLOSED"));
        assert_eq!(rank_by_speed(&candidates, &SPEED_WEIGHTS, true).len(), 3);
    }

    #[test]
    fn combo_traffic_views_count_requests_and_fallbacks() {
        let mut traffic = Traffic::default();
        traffic.total.record(true, 300, 1_000);
        traffic.total.record(false, 100, 2_000);
        traffic.fallbacks = 1;
        traffic
            .by_model
            .entry("m".to_owned())
            .or_default()
            .record(true, 300, 1_000);
        let view = combo_view(&traffic, "priority");
        assert_eq!(view["totalRequests"], 2);
        assert_eq!(view["avgLatencyMs"], 200);
        assert_eq!(view["successRate"], 50);
        assert_eq!(view["fallbackRate"], 50);
        assert_eq!(view["lastUsedAt"], "1970-01-01T00:00:02.000Z");
        assert_eq!(view["byModel"]["m"]["lastStatus"], "ok");
        assert!(succeeded(&attempt("r", 0, "m", 200, 1)));
        assert!(!succeeded(&attempt("r", 0, "m", 502, 1)));
        let mut labelled = attempt("r", 0, "m", 200, 1);
        labelled["error"] = json!("stream_failed");
        assert!(!succeeded(&labelled));
    }

    #[test]
    fn broken_targets_name_missing_combos_or_connections() {
        let combos = HashSet::from(["a"]);
        let connections = HashSet::from(["c1"]);
        assert!(!broken_target(
            &json!({"kind": "combo-ref", "combo_id": "a"}),
            &combos,
            &connections
        ));
        assert!(broken_target(
            &json!({"kind": "combo-ref", "combo_id": "b"}),
            &combos,
            &connections
        ));
        assert!(!broken_target(
            &json!({"provider_id": "c1", "model": "m"}),
            &combos,
            &connections
        ));
        assert!(broken_target(
            &json!({"provider_id": "gone", "model": "m"}),
            &combos,
            &connections
        ));
        assert!(!broken_target(
            &json!({"kind": "provider-pool", "provider_id": "claude"}),
            &combos,
            &connections
        ));
    }

    #[test]
    fn catalog_helpers_follow_the_legacy_rules() {
        assert_eq!(
            model_capabilities(&json!({"type": "embeddings"})),
            ["embedding"]
        );
        assert_eq!(model_capabilities(&json!({})), ["chat"]);
        let health = json!({"terminal_status": null, "connection_cooldown_until_unix_ms": 0,
            "model_lockouts": [{"model": "m", "until_unix_ms": 50}]});
        assert_eq!(
            account_reason(Some(&health), false, "m", 10),
            Some("model_locked")
        );
        assert_eq!(account_reason(Some(&health), false, "m", 60), None);
        assert_eq!(account_reason(None, true, "m", 60), Some("quota_exhausted"));
        let profile = resilience_profile("balanced").unwrap();
        assert_eq!(profile["providerBreaker"]["apikey"]["failureThreshold"], 5);
        assert!(resilience_profile("extreme").is_none());
        let args = |value: Value| value.as_object().unwrap().clone();
        assert!(create_combo_valid(&args(
            json!({"name": " fast ", "models": [{"provider": "claude", "model": "m"}]})
        )));
        assert!(!create_combo_valid(&args(
            json!({"name": "x", "models": []})
        )));
        assert!(!weights_valid(&args(json!({"weights": {"ttft": -1}}))));
        for tool in &TOOLS {
            assert_eq!((tool.schema)()["type"], "object");
            assert!(!super::super::TOOLS
                .iter()
                .any(|served| served.name == tool.name));
        }
    }

    #[test]
    fn tool_search_scores_names_and_descriptions() {
        assert_eq!(occurrences("combo combo", "combo"), 2);
        assert_eq!(
            search_score(
                "omniroute_list_combos",
                "Lists combos",
                "combos",
                &["combos"]
            ),
            25 + 6 + 20 + 3
        );
        let schema = json!({"type": "object", "properties": {
            "b": {"type": "array", "items": {"type": "string", "enum": ["x", "y"]}},
            "a": {"type": "integer"}
        }, "required": ["a"]});
        assert_eq!(
            ts_signature("t", &schema),
            "t(args: { a: number; b?: 'x' | 'y'[] })"
        );
        assert_eq!(
            ts_signature("t", &json!({"type": "object", "properties": {}})),
            "t()"
        );
        let args = |value: Value| value.as_object().unwrap().clone();
        let found = tool_search(&args(json!({"query": "combo metrics", "limit": 2})));
        let found = found.result.unwrap();
        assert_eq!(found["tools"][0]["name"], "omniroute_get_combo_metrics");
        assert_eq!(found["count"], 2);
        assert!(!found["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "omniroute_tool_search"));
    }
}
