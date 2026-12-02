//! The A2A report skills of the legacy `src/lib/a2a/skills/` (cost analysis,
//! health report, quota management, provider discovery and list
//! capabilities), pinned to `a2a_skills_oracle.json`. Each one formats the
//! JSON the legacy skill fetched from the legacy HTTP API (`/api/usage/
//! analytics`, `/api/monitoring/health` and `/api/telemetry/summary`,
//! `/api/usage/quota` and `/api/combos`, the provider tables and the agent
//! skills catalog); `control_plane/a2a_reports.rs` builds that JSON from
//! native data. The provider capability table and the catalog are legacy
//! data (`a2a_skills_data.json`, written by the same oracle).
//!
//! JSON objects carry sorted keys, so groups the legacy kept in insertion
//! order (cost entries of equal cost, queues of equal load) tie in key order.
use crate::a2a::{js_number, js_number_value, js_truthy, text_artifact, SkillResult};
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

/// JavaScript `Number.prototype.toLocaleString()` in `en-US`: grouped
/// thousands, at most three fraction digits.
pub(crate) fn js_locale(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "∞" } else { "-∞" }.to_owned();
    }
    let thousandths = (value.abs() * 1_000.0).round();
    let whole = (thousandths / 1_000.0).trunc();
    let fraction = (thousandths - whole * 1_000.0) as u64;
    let digits = format!("{whole:.0}");
    let mut grouped = digits
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(",");
    if fraction > 0 {
        let decimals = format!("{fraction:03}");
        grouped.push('.');
        grouped.push_str(decimals.trim_end_matches('0'));
    }
    if value < 0.0 && thousandths > 0.0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// Legacy `formatCost`.
pub(crate) fn format_cost(usd: f64) -> String {
    if !usd.is_finite() || usd == 0.0 {
        "$0.00".to_owned()
    } else if usd < 0.01 {
        format!("${usd:.6}")
    } else if usd < 1.0 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

/// Legacy `toNumber` of `src/shared/utils/numeric.ts`: a finite number or a
/// numeric string, else 0.
fn lenient_number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|n| n.is_finite()).unwrap_or(0.0),
        Some(Value::String(text)) if !text.trim().is_empty() => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

/// The health report's own `toNumber`: finite numbers only.
fn strict_number(value: Option<&Value>) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
}

/// `a ?? b`: the first value that is neither absent nor null.
fn coalesce<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| !value.is_null())
}

/// The lowercased text of the task's last message.
pub(crate) fn last_query(messages: &[crate::a2a::Message]) -> String {
    messages
        .last()
        .map(|message| message.content.to_lowercase())
        .unwrap_or_default()
}

fn metadata_text<'a>(metadata: &'a Value, key: &str) -> Option<&'a str> {
    metadata
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
}

/// Legacy `detectRange` of the cost analysis.
pub(crate) fn cost_range(query: &str, metadata: &Value) -> String {
    if let Some(range) = metadata_text(metadata, "range") {
        return range.to_owned();
    }
    let range = if query.contains("today") || query.contains("24h") {
        "1d"
    } else if query.contains("week") || query.contains("7d") {
        "7d"
    } else if query.contains("quarter") || query.contains("90d") {
        "90d"
    } else if query.contains("year") || query.contains("ytd") {
        "ytd"
    } else {
        "30d"
    };
    range.to_owned()
}

struct CostEntry {
    id: String,
    requests: f64,
    cost: f64,
    tokens: f64,
}

impl CostEntry {
    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "requests": js_number_value(self.requests),
            "cost": js_number_value(self.cost),
            "tokens": js_number_value(self.tokens),
        })
    }
}

/// Legacy `toCostEntries`: by cost, most expensive first.
fn cost_entries(value: Option<&Value>) -> Vec<CostEntry> {
    let Some(Value::Object(groups)) = value else {
        return Vec::new();
    };
    let mut entries: Vec<CostEntry> = groups
        .iter()
        .map(|(id, raw)| CostEntry {
            id: id.clone(),
            requests: lenient_number(coalesce(&[
                raw.get("requests"),
                raw.get("count"),
                raw.get("totalRequests"),
            ])),
            cost: lenient_number(coalesce(&[raw.get("cost"), raw.get("totalCost")])),
            tokens: lenient_number(coalesce(&[
                raw.get("tokens"),
                raw.get("totalTokens"),
                raw.get("promptTokens"),
            ])) + lenient_number(raw.get("completionTokens")),
        })
        .collect();
    entries.sort_by(|left, right| right.cost.total_cmp(&left.cost));
    entries.truncate(10);
    entries
}

/// Legacy `executeCostAnalysis` over the analytics the legacy fetched.
pub(crate) fn cost_analysis(range: &str, analytics: &Value) -> SkillResult {
    let summary = analytics
        .get("summary")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let providers = cost_entries(analytics.get("byProvider"));
    let models = cost_entries(analytics.get("byModel"));
    let total_cost = lenient_number(summary.get("totalCost"));
    let total_requests = lenient_number(coalesce(&[
        summary.get("totalRequests"),
        summary.get("requests"),
    ]));
    let fallback_rate = lenient_number(summary.get("fallbackRatePct"));
    let mut savings = Vec::new();
    if let Some(top) = providers.first().filter(|top| top.cost > 0.0) {
        savings.push(format!(
            "Review {}: it is the largest provider cost at {}.",
            top.id,
            format_cost(top.cost)
        ));
    }
    if let Some(top) = models.first().filter(|top| top.cost > 0.0) {
        savings.push(format!(
            "Check model {}: it is the largest model cost at {}.",
            top.id,
            format_cost(top.cost)
        ));
    }
    if fallback_rate > 10.0 {
        savings.push(format!(
            "Fallback rate is {fallback_rate:.1}%; tune combo priority or quota strategy to avoid expensive fallback paths."
        ));
    }
    if savings.is_empty() {
        savings.push("No obvious cost-saving opportunity was detected in this range.".to_owned());
    }
    let mut lines = vec![
        format!("Cost analysis for range: {range}"),
        format!("Total cost: {}", format_cost(total_cost)),
        format!("Total requests: {}", js_locale(total_requests)),
        format!("Fallback rate: {fallback_rate:.2}%"),
        String::new(),
        "Top providers:".to_owned(),
    ];
    if providers.is_empty() {
        lines.push("No provider cost data available.".to_owned());
    }
    for (index, entry) in providers.iter().take(5).enumerate() {
        lines.push(format!(
            "{}. {} - {} ({} requests)",
            index + 1,
            entry.id,
            format_cost(entry.cost),
            js_locale(entry.requests)
        ));
    }
    lines.push(String::new());
    lines.push("Savings opportunities:".to_owned());
    lines.extend(savings.iter().map(|suggestion| format!("- {suggestion}")));
    SkillResult {
        artifacts: json!([text_artifact(&lines.join("\n"))]),
        metadata: json!({
            "range": range,
            "totalCost": js_number_value(total_cost),
            "totalRequests": js_number_value(total_requests),
            "providerCosts": providers.iter().map(CostEntry::view).collect::<Vec<_>>(),
            "modelCosts": models.iter().map(CostEntry::view).collect::<Vec<_>>(),
            "savings": savings,
        }),
    }
}

/// A JSON value as a JavaScript template literal prints it.
fn template(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => js_number(number.as_f64().unwrap_or(0.0)),
        other => other.to_string(),
    }
}

/// Legacy `executeHealthReport` over the health and telemetry answers.
pub(crate) fn health_report(health: &Value, telemetry: &Value) -> SkillResult {
    let empty = Map::new();
    let provider_health = health
        .get("providerHealth")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut healthy = 0;
    let mut degraded: Vec<Value> = Vec::new();
    for (provider, raw) in provider_health {
        let mut entry = Map::new();
        entry.insert("provider".to_owned(), Value::from(provider.as_str()));
        if let Some(raw) = raw.as_object() {
            entry.extend(raw.iter().map(|(key, value)| (key.clone(), value.clone())));
        }
        let state = entry.get("state").cloned();
        if state.as_ref().and_then(Value::as_str) == Some("CLOSED") {
            healthy += 1;
        }
        if js_truthy(state.as_ref()) && state.as_ref().and_then(Value::as_str) != Some("CLOSED") {
            degraded.push(Value::Object(entry));
        }
    }
    let mut queues: Vec<Value> = health
        .get("rateLimitStatus")
        .and_then(Value::as_object)
        .unwrap_or(&empty)
        .iter()
        .map(|(key, raw)| {
            json!({
                "key": key,
                "queued": js_number_value(strict_number(raw.get("queued"))),
                "running": js_number_value(strict_number(raw.get("running"))),
                "maxConcurrent": js_number_value(strict_number(raw.get("maxConcurrent"))),
            })
        })
        .filter(|entry| {
            strict_number(entry.get("queued")) > 0.0 || strict_number(entry.get("running")) > 0.0
        })
        .collect();
    let load =
        |entry: &Value| strict_number(entry.get("queued")) + strict_number(entry.get("running"));
    queues.sort_by(|left, right| load(right).total_cmp(&load(left)));
    queues.truncate(10);
    let lockouts = health
        .get("lockouts")
        .and_then(Value::as_object)
        .map_or(0, Map::len);
    let status = if !degraded.is_empty() || !queues.is_empty() || lockouts > 0 {
        "degraded".to_owned()
    } else {
        match health.get("status") {
            Some(value) if js_truthy(Some(value)) => template(value),
            _ => "healthy".to_owned(),
        }
    };
    let degraded_lines: Vec<String> = if degraded.is_empty() {
        vec!["- No degraded providers.".to_owned()]
    } else {
        degraded
            .iter()
            .take(8)
            .map(|entry| {
                let retry = entry
                    .get("retryAfterMs")
                    .and_then(Value::as_f64)
                    .filter(|ms| *ms > 0.0)
                    .map(|ms| format!(", retry in {}s", js_number((ms / 1_000.0 + 0.5).floor())))
                    .unwrap_or_default();
                let state = entry
                    .get("state")
                    .filter(|state| js_truthy(Some(state)))
                    .map_or_else(|| "unknown".to_owned(), template);
                let failures = entry
                    .get("failures")
                    .filter(|failures| js_truthy(Some(failures)))
                    .map_or_else(|| "0".to_owned(), template);
                format!(
                    "- {}: {state} ({failures} failures{retry})",
                    template(&entry["provider"])
                )
            })
            .collect()
    };
    let mut lines = vec![
        format!("Health report: {status}"),
        format!("Providers healthy: {healthy}/{}", provider_health.len()),
        format!("Active rate limit queues: {}", queues.len()),
        format!("Active lockouts: {lockouts}"),
        format!(
            "Recent requests: {}",
            js_locale(strict_number(telemetry.get("totalRequests")))
        ),
        format!(
            "p95 latency: {}ms",
            js_number((strict_number(telemetry.get("p95")) + 0.5).floor())
        ),
        String::new(),
        "Degraded providers:".to_owned(),
    ];
    lines.extend(degraded_lines);
    SkillResult {
        artifacts: json!([text_artifact(&lines.join("\n"))]),
        metadata: json!({
            "status": status,
            "providerSummary": {
                "total": provider_health.len(),
                "healthy": healthy,
                "degradedCount": degraded.len(),
            },
            "degradedProviders": degraded,
            "activeRateLimits": queues,
            "lockoutCount": lockouts,
            "telemetry": telemetry,
        }),
    }
}

/// One provider of legacy `normalizeQuotaResponse` (`sanitizeQuotaProvider`).
struct QuotaProvider {
    provider: String,
    used: f64,
    total: Option<f64>,
    percent_remaining: f64,
    token_status: String,
}

fn quota_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|n| n.is_finite()),
        Some(Value::String(text)) if !text.trim().is_empty() => {
            text.trim().parse::<f64>().ok().filter(|n| n.is_finite())
        }
        _ => None,
    }
}

fn quota_providers(raw: &Value) -> Vec<QuotaProvider> {
    let entries: &[Value] = match raw {
        Value::Array(entries) => entries.as_slice(),
        Value::Object(source) => source
            .get("providers")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice),
        _ => &[],
    };
    entries
        .iter()
        .map(|entry| {
            let provider = entry
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let total = quota_number(entry.get("quotaTotal")).filter(|total| *total >= 0.0);
            let raw_used = quota_number(entry.get("quotaUsed")).unwrap_or(0.0);
            let used = match total {
                Some(total) => raw_used.clamp(0.0, total),
                None => raw_used.max(0.0),
            };
            let percent = quota_number(entry.get("percentRemaining")).unwrap_or(match total {
                Some(total) if total > 0.0 => (total - used) / total * 100.0,
                _ => 100.0,
            });
            let token_status = entry
                .get("tokenStatus")
                .and_then(Value::as_str)
                .filter(|status| matches!(*status, "valid" | "expiring" | "expired" | "refreshing"))
                .unwrap_or("valid");
            QuotaProvider {
                provider,
                used,
                total,
                percent_remaining: percent.clamp(0.0, 100.0),
                token_status: token_status.to_owned(),
            }
        })
        .collect()
}

/// Legacy `executeQuotaManagement` over the quota and combo answers (`None`
/// when a fetch failed).
pub(crate) fn quota_management(
    query: &str,
    quota: Option<&Value>,
    combos: Option<&Value>,
) -> SkillResult {
    let providers = quota.map(quota_providers).unwrap_or_default();
    let available = |provider: &QuotaProvider| match provider.total {
        Some(total) => total - provider.used,
        None => f64::INFINITY,
    };
    if query.contains("ranking") || query.contains("most quota") || query.contains("best") {
        let mut sorted: Vec<&QuotaProvider> = providers.iter().collect();
        sorted.sort_by(|left, right| available(right).total_cmp(&available(left)));
        let lines: Vec<String> = sorted
            .iter()
            .enumerate()
            .map(|(index, provider)| {
                let remaining = available(provider);
                let remaining = if remaining.is_infinite() {
                    "unlimited".to_owned()
                } else {
                    js_locale(remaining)
                };
                let percent = match provider.total {
                    None => "n/a".to_owned(),
                    Some(_) => {
                        format!("{}%", js_number((provider.percent_remaining + 0.5).floor()))
                    }
                };
                format!(
                    "{}. **{}** — {remaining} remaining ({percent})",
                    index + 1,
                    provider.provider
                )
            })
            .collect();
        return SkillResult {
            artifacts: json!([text_artifact(&format!(
                "**Quota Ranking (most available first):**\n{}",
                lines.join("\n")
            ))]),
            metadata: json!({
                "queryType": "ranking",
                "providers": sorted.iter().map(|provider| provider.provider.as_str()).collect::<Vec<_>>(),
            }),
        };
    }
    if query.contains("free") || query.contains("suggest") {
        let combos: &[Value] = match combos {
            Some(Value::Object(source)) => source
                .get("combos")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice),
            Some(Value::Array(combos)) => combos,
            _ => &[],
        };
        let free: Vec<&Value> = combos
            .iter()
            .filter(|combo| {
                let name = combo
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                name.contains("free") || name.contains("gratis")
            })
            .collect();
        let content = if free.is_empty() {
            "No free combos configured. Consider adding providers with free tiers (Gemini, Groq, etc.).".to_owned()
        } else {
            let lines: Vec<String> = free
                .iter()
                .map(|combo| {
                    let field = |key: &str| {
                        combo
                            .get(key)
                            .map_or_else(|| "undefined".to_owned(), template)
                    };
                    format!("- **{}** (ID: {})", field("name"), field("id"))
                })
                .collect();
            format!("**Free combos available:**\n{}", lines.join("\n"))
        };
        return SkillResult {
            artifacts: json!([text_artifact(&content)]),
            metadata: json!({"queryType": "free_suggestion", "freeCombos": free.len()}),
        };
    }
    let used: f64 = providers.iter().map(|provider| provider.used).sum();
    let total: f64 = providers
        .iter()
        .map(|provider| provider.total.unwrap_or(0.0))
        .sum();
    let warnings: Vec<&str> = providers
        .iter()
        .filter(|provider| provider.percent_remaining <= 10.0)
        .map(|provider| provider.provider.as_str())
        .collect();
    let lines: Vec<String> = providers
        .iter()
        .map(|provider| {
            let total = match provider.total {
                Some(total) => js_locale(total),
                None => "∞".to_owned(),
            };
            format!(
                "- **{}:** {} / {total} ({})",
                provider.provider,
                js_locale(provider.used),
                provider.token_status
            )
        })
        .collect();
    let warning = if warnings.is_empty() {
        String::new()
    } else {
        format!(
            "\n\n⚠️ **Warning:** {} at or below 10% remaining",
            warnings.join(", ")
        )
    };
    SkillResult {
        artifacts: json!([text_artifact(&format!(
            "**Quota Summary ({} providers):**\n- Total used: {} / {}\n{}{warning}",
            providers.len(),
            js_locale(used),
            js_locale(total),
            lines.join("\n")
        ))]),
        metadata: json!({
            "queryType": "summary",
            "providerCount": providers.len(),
            "warnings": warnings.len(),
        }),
    }
}

/// The legacy skills data: the provider capability table and the agent
/// skills catalog.
#[derive(serde::Deserialize)]
struct SkillsData {
    providers: Vec<(String, String, Vec<String>, u64)>,
    catalog: Vec<(String, String, String, String, String)>,
}

static DATA: LazyLock<SkillsData> = LazyLock::new(|| {
    serde_json::from_str(include_str!("a2a_skills_data.json")).expect("A2A skills data")
});

/// Legacy `detectCapability` of the provider discovery.
pub(crate) fn requested_capability(query: &str, metadata: &Value) -> String {
    if let Some(capability) = metadata_text(metadata, "capability") {
        return capability.to_lowercase();
    }
    let capability = if query.contains("image") || query.contains("vision") {
        "images"
    } else if query.contains("video") {
        "video"
    } else if query.contains("audio") || query.contains("transcription") || query.contains("speech")
    {
        "audio"
    } else if query.contains("embed") {
        "embeddings"
    } else if query.contains("rerank") {
        "rerank"
    } else if query.contains("search") || query.contains("web") {
        "search"
    } else if query.contains("local") || query.contains("self-hosted") {
        "local"
    } else {
        "chat"
    };
    capability.to_owned()
}

/// What the gateway knows about one provider id: whether an account is
/// configured, whether one is active, and its breaker state (`CLOSED`,
/// `HALF_OPEN`, `OPEN`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ProviderPresence {
    pub(crate) configured: bool,
    pub(crate) active: bool,
    pub(crate) breaker: Option<String>,
}

/// Legacy `executeProviderDiscovery` for a capability, with the gateway's
/// accounts and breakers by provider id.
pub(crate) fn provider_discovery(
    capability: &str,
    presence: &std::collections::HashMap<String, ProviderPresence>,
) -> SkillResult {
    let mut candidates: Vec<(i64, Value)> = DATA
        .providers
        .iter()
        .filter(|(_, _, capabilities, _)| capabilities.iter().any(|offered| offered == capability))
        .map(|(id, name, capabilities, models)| {
            let known = presence.get(id).cloned().unwrap_or_default();
            let health = match known.breaker.as_deref() {
                None => "unknown",
                Some("CLOSED") => "healthy",
                Some("HALF_OPEN") => "recovering",
                Some(_) => "down",
            };
            let mut score = 100;
            if capability == "chat" {
                score += 40;
            }
            if known.active {
                score += 30;
            }
            if known.configured {
                score += 20;
            }
            score += match health {
                "healthy" => 20,
                "recovering" => 5,
                "down" => -100,
                _ => 0,
            };
            score += i64::try_from((*models).min(25)).unwrap_or(25);
            (
                score,
                json!({
                    "id": id,
                    "name": name,
                    "capabilities": capabilities,
                    "configured": known.configured,
                    "active": known.active,
                    "health": health,
                    "modelCount": models,
                }),
            )
        })
        .collect();
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.0));
    let configured = candidates
        .iter()
        .filter(|(_, candidate)| candidate["configured"] == true)
        .count();
    let total = candidates.len();
    let top: Vec<Value> = candidates
        .into_iter()
        .take(10)
        .map(|(_, candidate)| candidate)
        .collect();
    let content = match top.first() {
        None => format!("No providers matched capability: {capability}"),
        Some(recommended) => {
            let mut lines = vec![
                format!("Provider discovery for capability: {capability}"),
                format!(
                    "Recommended provider: {} ({})",
                    template(&recommended["name"]),
                    template(&recommended["id"])
                ),
                String::new(),
            ];
            lines.extend(top.iter().enumerate().map(|(index, candidate)| {
                format!(
                    "{}. {} ({}) - {}, {}, {} catalog models",
                    index + 1,
                    template(&candidate["name"]),
                    template(&candidate["id"]),
                    template(&candidate["health"]),
                    if candidate["configured"] == true {
                        "configured"
                    } else {
                        "not configured"
                    },
                    template(&candidate["modelCount"])
                )
            }));
            lines.join("\n")
        }
    };
    SkillResult {
        artifacts: json!([text_artifact(&content)]),
        metadata: json!({
            "capability": capability,
            "totalCandidates": total,
            "configuredCandidates": configured,
            "recommendedProvider": top.first().map_or(Value::Null, |top| top["id"].clone()),
            "candidates": top,
        }),
    }
}

/// The skills catalog entries a category holds, with a `SKILL.md` under
/// `skills_dir`.
fn present(category: &str, skills_dir: &std::path::Path) -> usize {
    DATA.catalog
        .iter()
        .filter(|(id, _, entry_category, _, _)| {
            entry_category == category && skills_dir.join(id).join("SKILL.md").is_file()
        })
        .count()
}

/// Legacy `executeListCapabilities`: the agent skills catalog as a Markdown
/// table, with the coverage of `skills/` under the working directory.
pub(crate) fn list_capabilities(skills_dir: &std::path::Path, generated_at: &str) -> SkillResult {
    let api = present("api", skills_dir);
    let cli = present("cli", skills_dir);
    let config = present("config", skills_dir);
    capabilities_result(api, cli, config, generated_at)
}

fn capabilities_result(api: usize, cli: usize, config: usize, generated_at: &str) -> SkillResult {
    let mut table = vec![
        "| ID | Name | Category | Area | Endpoints/Commands | Raw URL |".to_owned(),
        "| --- | --- | --- | --- | --- | --- |".to_owned(),
    ];
    table.extend(
        DATA.catalog
            .iter()
            .map(|(id, name, category, area, raw_url)| {
                format!("| {id} | {name} | {category} | {area} | — | {raw_url} |")
            }),
    );
    let content = format!(
        "# RedRouter Agent Skills Catalog\n\nTotal: {} skills (23 API + 21 CLI + 1 config)\n\n{}",
        DATA.catalog.len(),
        table.join("\n")
    );
    SkillResult {
        artifacts: json!([text_artifact(&content)]),
        metadata: json!({
            "coverage": {
                "api": {"have": api, "total": 23},
                "cli": {"have": cli, "total": 21},
                "config": {"have": config, "total": 1},
            },
            "totalSkills": DATA.catalog.len(),
            "generatedAt": generated_at,
            "source": "agent-skills-catalog",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("a2a_skills_oracle.json")).unwrap()
    }

    fn query_of(content: &Value) -> String {
        content.as_str().unwrap().to_lowercase()
    }

    fn check(result: &SkillResult, expected: &Value, label: &Value) {
        assert_eq!(result.artifacts, expected["artifacts"], "{label}");
        assert_eq!(result.metadata, expected["metadata"], "{label}");
    }

    #[test]
    fn numbers_print_like_javascript() {
        assert_eq!(js_locale(1_234_567.0), "1,234,567");
        assert_eq!(js_locale(123.0), "123");
        assert_eq!(js_locale(1_234.567_8), "1,234.568");
        assert_eq!(js_locale(0.0), "0");
        assert_eq!(js_locale(-1_500.25), "-1,500.25");
        assert_eq!(format_cost(0.004), "$0.004000");
        assert_eq!(format_cost(0.5), "$0.5000");
        assert_eq!(format_cost(12.3456), "$12.35");
        assert_eq!(format_cost(0.0), "$0.00");
    }

    #[test]
    fn cost_analysis_matches_the_legacy_skill() {
        for case in oracle()["cost"].as_array().unwrap() {
            if case[3].get("error").is_some() {
                continue;
            }
            let metadata = if case[1].is_null() {
                json!({})
            } else {
                case[1].clone()
            };
            let range = cost_range(&query_of(&case[0]), &metadata);
            check(&cost_analysis(&range, &case[2]), &case[3], &case[0]);
        }
    }

    #[test]
    fn health_report_matches_the_legacy_skill() {
        for case in oracle()["health"].as_array().unwrap() {
            if case[2].get("error").is_some() {
                continue;
            }
            let telemetry = if case[1] == "fail" {
                json!({})
            } else {
                case[1].clone()
            };
            check(&health_report(&case[0], &telemetry), &case[2], &case[0]);
        }
    }

    #[test]
    fn quota_management_matches_the_legacy_skill() {
        for case in oracle()["quota"].as_array().unwrap() {
            let quota = (case[1] != "fail").then_some(&case[1]);
            let combos = (case[2] != "fail").then_some(&case[2]);
            check(
                &quota_management(&query_of(&case[0]), quota, combos),
                &case[3],
                &case[0],
            );
        }
    }

    #[test]
    fn provider_discovery_matches_the_legacy_skill() {
        let oracle = oracle();
        let mut presence: std::collections::HashMap<String, ProviderPresence> =
            std::collections::HashMap::new();
        for connection in oracle["connections"].as_array().unwrap() {
            let Some(provider) = connection["provider"].as_str() else {
                continue;
            };
            let entry = presence.entry(provider.to_owned()).or_default();
            entry.configured = true;
            entry.active |= connection["isActive"] != false;
        }
        for breaker in oracle["breakers"].as_array().unwrap() {
            presence
                .entry(breaker["name"].as_str().unwrap().to_owned())
                .or_default()
                .breaker = breaker["state"].as_str().map(str::to_owned);
        }
        for case in oracle["discovery"].as_array().unwrap() {
            let metadata = if case[1].is_null() {
                json!({})
            } else {
                case[1].clone()
            };
            let capability = requested_capability(&query_of(&case[0]), &metadata);
            check(
                &provider_discovery(&capability, &presence),
                &case[2],
                &case[0],
            );
        }
    }

    #[test]
    fn list_capabilities_matches_the_legacy_skill() {
        let oracle = oracle();
        let coverage = &oracle["coverage"];
        let result = capabilities_result(
            coverage["api"]["have"].as_u64().unwrap() as usize,
            coverage["cli"]["have"].as_u64().unwrap() as usize,
            coverage["config"]["have"].as_u64().unwrap() as usize,
            coverage["generatedAt"].as_str().unwrap(),
        );
        check(
            &result,
            &oracle["capabilities"],
            &json!("list-capabilities"),
        );
        let missing = list_capabilities(std::path::Path::new("no-such-skills-dir"), "now");
        assert_eq!(missing.metadata["coverage"]["api"]["have"], 0);
    }
}
