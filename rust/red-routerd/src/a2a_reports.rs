//! The native data behind the A2A report skills (`a2a_skills.rs`). The
//! legacy skills fetched the legacy HTTP API with the instance key and saw
//! every tenant; here a task sees the tenant of the client key it runs as.
//!
//! - Cost analysis: the native usage analytics and the provider and model
//!   breakdowns of the requested range (a provider is its account label), and
//!   the request log's fallback rate.
//! - Health report: each provider account's breaker (`CLOSED`, `HALF_OPEN`,
//!   `OPEN`), its model lockouts, the connections with queued or running
//!   requests, and the request log of the last day (requests, and the
//!   slowest provider/model p95 latency as the p95).
//! - Quota management: the observed provider quotas, which the daemon keeps
//!   as remaining percentages, so the totals count percentage points
//!   (100 per account); the tenant's combos.
//! - Provider discovery: the legacy provider capability table, marked with
//!   the tenant's accounts by provider id (configured, enabled) and their
//!   best breaker state.
//! - List capabilities: the agent skills catalog, with the `SKILL.md` files
//!   under `skills/` of the working directory.
use super::*;
use crate::a2a::{Message, SkillResult};
use crate::a2a_skills::{self, ProviderPresence};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// The legacy breaker state of a native one.
fn breaker_state(state: &str) -> &'static str {
    match state {
        "closed" => "CLOSED",
        "half_open" => "HALF_OPEN",
        _ => "OPEN",
    }
}

fn add_cost(groups: &mut Map<String, Value>, rows: &[crate::native_usage::BreakdownRow]) {
    for row in rows {
        let name = if row.label.is_empty() {
            row.group.clone()
        } else {
            row.label.clone()
        };
        let entry = groups.entry(name).or_insert_with(
            || json!({"requests": 0, "cost": 0.0, "tokens": 0, "completionTokens": 0}),
        );
        let add = |value: &Value, amount: f64| Value::from(value.as_f64().unwrap_or(0.0) + amount);
        entry["requests"] = add(&entry["requests"], row.request_count as f64);
        entry["cost"] = add(&entry["cost"], row.amount_microusd as f64 / 1_000_000.0);
        entry["tokens"] = add(&entry["tokens"], row.tokens_input as f64);
        entry["completionTokens"] = add(&entry["completionTokens"], row.tokens_output as f64);
    }
}

impl ControlPlane {
    /// The tenant of the client key a task runs as.
    async fn a2a_key_tenant(&self, state: &ProxyState, owner: &str) -> Option<String> {
        let policies = self.client_policies().await.ok()?;
        let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
        let policy = clients.by_owner(owner)?;
        Some(policy.identity().map_or_else(
            || "red".to_owned(),
            |identity| identity.tenant_id.to_string(),
        ))
    }

    /// The `/api/usage/analytics` answer the legacy cost analysis read.
    async fn a2a_cost_analytics(&self, tenant: &str, range: &str) -> Result<Value, String> {
        let now = memories::now_ms();
        let query = UsageAnalyticsQuery {
            range: Some(range.to_owned()),
            start_date: None,
            end_date: None,
            api_key_ids: None,
            tenant_id: None,
        };
        let (from, to) = legacy_analytics_window(&query, now)
            .ok_or_else(|| "API [400]: Invalid usage report query".to_owned())?;
        let unavailable = |_| "API [503]: Usage reporting unavailable".to_owned();
        let analytics = self
            .native_usage_analytics(Some(tenant), &[], from, to)
            .await
            .map_err(unavailable)?;
        let mut providers = Map::new();
        add_cost(
            &mut providers,
            &self
                .native_usage_breakdown(
                    Some(tenant),
                    None,
                    from,
                    to,
                    crate::native_usage::Breakdown::Provider,
                )
                .await
                .map_err(unavailable)?,
        );
        let mut models = Map::new();
        add_cost(
            &mut models,
            &self
                .native_usage_breakdown(
                    Some(tenant),
                    None,
                    from,
                    to,
                    crate::native_usage::Breakdown::Model,
                )
                .await
                .map_err(unavailable)?,
        );
        let log = crate::request_log::Query {
            tenant_id: Some(tenant.to_owned()),
            from_unix_ms: from,
            to_unix_ms: to,
            limit: 1,
            ..Default::default()
        };
        let fallback = self
            .request_log_summary(&log)
            .await
            .map_or(0.0, |summary| summary.fallback_rate_pct);
        Ok(json!({
            "summary": {
                "totalCost": analytics.amount_microusd as f64 / 1_000_000.0,
                "totalRequests": analytics.request_count,
                "fallbackRatePct": fallback,
            },
            "byProvider": providers,
            "byModel": models,
        }))
    }

    /// The `/api/monitoring/health` and `/api/telemetry/summary` answers the
    /// legacy health report read.
    async fn a2a_health(&self, tenant: &str) -> Result<(Value, Value), String> {
        let views = self
            .breaker_views(Some(tenant))
            .await
            .map_err(|_| "API [503]: Provider health storage unavailable".to_owned())?;
        let mut providers = Map::new();
        let mut lockouts = Map::new();
        for view in &views {
            providers.insert(
                view.breaker.provider_id.clone(),
                json!({
                    "state": breaker_state(view.breaker.state),
                    "failures": view.breaker.failure_count,
                    "retryAfterMs": view.breaker.retry_after_ms,
                }),
            );
            for lockout in &view.availability.model_lockouts {
                lockouts.insert(
                    format!("{}:{}", view.breaker.provider_id, lockout.model),
                    json!({"status": lockout.status, "retryAfterMs": lockout.retry_after_ms}),
                );
            }
        }
        let accounts: std::collections::HashSet<&str> = views
            .iter()
            .map(|view| view.breaker.provider_id.as_str())
            .collect();
        let queues: Map<String, Value> = crate::request_queue::activity()
            .into_iter()
            .filter(|activity| accounts.contains(activity.connection.as_str()))
            .map(|activity| {
                (
                    activity.connection,
                    json!({
                        "queued": activity.queued,
                        "running": activity.running,
                        "maxConcurrent": activity.max_concurrent,
                    }),
                )
            })
            .collect();
        let now = memories::now_ms();
        let log = crate::request_log::Query {
            tenant_id: Some(tenant.to_owned()),
            from_unix_ms: now - DAY_MS,
            to_unix_ms: now + 1,
            limit: 1,
            ..Default::default()
        };
        let telemetry = match self.request_log_summary(&log).await {
            Ok(summary) => {
                let p95 = self
                    .request_latency_stats(
                        &log,
                        None,
                        None,
                        1,
                        crate::request_log::DEFAULT_LATENCY_ROWS,
                    )
                    .await
                    .unwrap_or_default()
                    .iter()
                    .map(|stats| stats.p95_latency_ms)
                    .max()
                    .unwrap_or(0);
                json!({"totalRequests": summary.requests, "p95": p95})
            }
            Err(_) => json!({}),
        };
        Ok((
            json!({
                "status": "healthy",
                "providerHealth": providers,
                "rateLimitStatus": queues,
                "lockouts": lockouts,
            }),
            telemetry,
        ))
    }

    /// The `/api/usage/quota` and `/api/combos` answers the legacy quota
    /// management read (`None` when unavailable).
    async fn a2a_quota(&self, tenant: &str) -> (Option<Value>, Option<Value>) {
        let quotas = self.quota_views(Some(tenant)).await.ok().map(|views| {
            let providers: Vec<Value> = views
                .iter()
                .map(|view| {
                    let remaining = [view.session.as_ref(), view.weekly.as_ref()]
                        .into_iter()
                        .flatten()
                        .map(|window| window.remaining_percent)
                        .fold(100.0_f64, f64::min);
                    json!({
                        "provider": view.provider_id,
                        "quotaTotal": 100,
                        "quotaUsed": 100.0 - remaining,
                        "percentRemaining": remaining,
                        "tokenStatus": "valid",
                    })
                })
                .collect();
            json!({"providers": providers})
        });
        let combos = self.0.database.combos().await.ok().map(|combos| {
            let combos: Vec<Value> = combos
                .iter()
                .filter(|combo| combo.tenant_id == tenant)
                .map(|combo| json!({"id": combo.id, "name": combo.id}))
                .collect();
            json!({"combos": combos})
        });
        (quotas, combos)
    }

    /// The tenant's accounts by provider id, for provider discovery.
    async fn a2a_presence(&self, tenant: &str) -> HashMap<String, ProviderPresence> {
        let mut presence: HashMap<String, ProviderPresence> = HashMap::new();
        let Ok(providers) = self.0.database.providers().await else {
            return presence;
        };
        let states: HashMap<String, &'static str> = self
            .breaker_views(Some(tenant))
            .await
            .unwrap_or_default()
            .iter()
            .map(|view| {
                (
                    view.breaker.provider_id.clone(),
                    breaker_state(view.breaker.state),
                )
            })
            .collect();
        let rank = |state: &str| match state {
            "CLOSED" => 2,
            "HALF_OPEN" => 1,
            _ => 0,
        };
        for provider in providers
            .iter()
            .filter(|provider| provider.tenant_id == tenant)
        {
            let entry = presence.entry(provider.provider.clone()).or_default();
            entry.configured = true;
            entry.active |= provider.enabled;
            if let Some(state) = states.get(&provider.id) {
                if entry
                    .breaker
                    .as_deref()
                    .is_none_or(|known| rank(*state) > rank(known))
                {
                    entry.breaker = Some((*state).to_owned());
                }
            }
        }
        presence
    }
}

/// Run one report skill for a task of `owner`.
pub(crate) async fn run(
    state: &ProxyState,
    control: &ControlPlane,
    skill: &str,
    owner: &str,
    messages: &[Message],
    metadata: &Value,
) -> Result<SkillResult, String> {
    let tenant = control
        .a2a_key_tenant(state, owner)
        .await
        .ok_or_else(|| "API [401]: Invalid API key".to_owned())?;
    let query = a2a_skills::last_query(messages);
    match skill {
        "cost-analysis" => {
            let range = a2a_skills::cost_range(&query, metadata);
            let analytics = control.a2a_cost_analytics(&tenant, &range).await?;
            Ok(a2a_skills::cost_analysis(&range, &analytics))
        }
        "health-report" => {
            let (health, telemetry) = control.a2a_health(&tenant).await?;
            Ok(a2a_skills::health_report(&health, &telemetry))
        }
        "quota-management" => {
            let (quota, combos) = control.a2a_quota(&tenant).await;
            Ok(a2a_skills::quota_management(
                &query,
                quota.as_ref(),
                combos.as_ref(),
            ))
        }
        "provider-discovery" => {
            let capability = a2a_skills::requested_capability(&query, metadata);
            let presence = control.a2a_presence(&tenant).await;
            Ok(a2a_skills::provider_discovery(&capability, &presence))
        }
        "list-capabilities" => Ok(a2a_skills::list_capabilities(
            std::path::Path::new("skills"),
            &memories::iso(memories::now_ms()).unwrap_or_default(),
        )),
        other => Err(format!("Unknown skill: {other}")),
    }
}
