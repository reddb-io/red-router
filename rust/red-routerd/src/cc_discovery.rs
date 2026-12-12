//! Claude Code discovery overrides and best-effort aggregate counters.
//! An observed model has one row per tenant. Derive the total on read so
//! a request never writes a second hot row or leaves the two counts apart.
use super::{feature_flags::authorize, ClientPolicy, ControlPlane, ProxyState};
use crate::{
    global_settings::CC_DISCOVERY_ALIASES,
    storage::Database,
    usage_store::{transaction, Query, Session},
};
use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_cc_discovery (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, metric_key TEXT NOT NULL, observed_count BIGINT NOT NULL)";
const UPSERT: &str = "INSERT INTO redrouter_cc_discovery (id, tenant_id, metric_key, observed_count) VALUES ($1, $2, $3, 1) ON CONFLICT (id) DO UPDATE SET observed_count = redrouter_cc_discovery.observed_count + 1";
const HITS: &str = "discovery:hits";
const ALIAS: &str = "alias:";
const LEGACY_MODEL: &str = "req:model:";
const LEGACY_TOTAL: &str = "req:total";

fn fail(status: StatusCode, text: &str) -> Response {
    (status, Json(json!({"error":text}))).into_response()
}

fn valid_provider(provider: &str) -> bool {
    !provider.contains('/')
        && provider.trim() == provider
        && !provider.is_empty()
        && crate::valid_model_identifier(&format!("provider:{provider}"))
}

/// GET /api/providers/{id}/cc-alias. Prefix matching keeps model subpaths
/// intact and never includes a sibling provider with the same initial text.
pub(crate) async fn get_override(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = match authorize(&state, &headers).await {
        Ok(result) => result,
        Err(error) => return error,
    };
    if !valid_provider(&provider) {
        return fail(StatusCode::BAD_REQUEST, "Invalid provider");
    }
    let Ok(stored) = control.0.database.global_settings().await else {
        return fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "Claude Code settings unavailable",
        );
    };
    let aliases = stored.get(CC_DISCOVERY_ALIASES).and_then(Value::as_object);
    let prefix = format!("model:{provider}/");
    let models: BTreeMap<_, _> = aliases
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.strip_prefix(&prefix)?, value)))
        .collect();
    let gate = aliases.and_then(|m| m.get(&format!("provider:{provider}")));
    Json(json!({"provider":gate,"models":models})).into_response()
}

#[derive(Deserialize)]
#[serde(tag = "scope", rename_all = "lowercase")]
pub(crate) enum Update {
    Provider {
        value: Value,
    },
    Model {
        #[serde(rename = "modelId")]
        model_id: String,
        value: Value,
    },
}

impl Update {
    fn edit(self, provider: &str) -> Option<(String, Value)> {
        if !valid_provider(provider) {
            return None;
        }
        let (key, value) = match self {
            Self::Provider { value } => (format!("provider:{provider}"), value),
            Self::Model { model_id, value } => {
                let model = model_id.trim();
                if model.is_empty() || model.encode_utf16().count() > 200 {
                    return None;
                }
                (format!("model:{provider}/{model}"), value)
            }
        };
        if !crate::valid_model_identifier(&key)
            || !(value.is_null() || matches!(value.as_str(), Some("on" | "off")))
        {
            return None;
        }
        Some((key, value))
    }
}

/// A missing value is malformed, while explicit JSON null removes one override.
pub(crate) async fn put_override(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Result<Json<Update>, JsonRejection>,
) -> Response {
    let (control, actor) = match authorize(&state, &headers).await {
        Ok(result) => result,
        Err(error) => return error,
    };
    let Some((key, value)) = body.ok().and_then(|Json(update)| update.edit(&provider)) else {
        return fail(
            StatusCode::BAD_REQUEST,
            "Invalid Claude Code discovery alias setting",
        );
    };
    let saved = control
        .update_global_setting_as(CC_DISCOVERY_ALIASES, &actor, |previous| {
            let mut settings = previous.cloned().unwrap_or_else(|| json!({}));
            let aliases = settings
                .as_object_mut()
                .ok_or("invalid Claude Code discovery settings")?;
            if value.is_null() {
                aliases.remove(&key);
            } else {
                aliases.insert(key, value);
            }
            Ok(settings)
        })
        .await;
    match saved {
        Ok(_) => Json(json!({"success":true})).into_response(),
        Err(_) => fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "Claude Code settings unavailable",
        ),
    }
}

#[derive(Serialize, Default, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Metrics {
    alias_requests: i64,
    discovery_hits: i64,
    by_model: BTreeMap<String, i64>,
}

impl Metrics {
    fn add(&mut self, key: &str, count: i64) {
        let count = count.max(0);
        if key == HITS {
            self.discovery_hits = self.discovery_hits.saturating_add(count);
        } else if key == LEGACY_TOTAL {
            self.alias_requests = self.alias_requests.saturating_add(count);
        } else if let Some(model) = key
            .strip_prefix(ALIAS)
            .or_else(|| key.strip_prefix(LEGACY_MODEL))
        {
            // The TS source kept its own total (which may differ from the
            // breakdown on an interrupted write). Only count native rows here.
            if key.starts_with(ALIAS) {
                self.alias_requests = self.alias_requests.saturating_add(count);
            }
            let entry = self.by_model.entry(model.to_owned()).or_default();
            *entry = entry.saturating_add(count);
        }
    }
}

async fn metrics(database: &Database) -> Result<Metrics, &'static str> {
    let mut db = Session::read(database).await?;
    let rows = Query::new("SELECT metric_key, observed_count FROM redrouter_cc_discovery")
        .fetch_all(&mut db)
        .await?;
    let mut result = Metrics::default();
    for row in rows {
        let key: String = row.get("metric_key")?;
        result.add(&key, row.get("observed_count")?);
    }
    Ok(result)
}

/// Read-only instance aggregate. Only a management credential can read it.
pub(crate) async fn get_metrics(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = match authorize(&state, &headers).await {
        Ok(result) => result,
        Err(error) => return error,
    };
    Json(metrics(&control.0.database).await.unwrap_or_default()).into_response()
}

fn row_id(tenant: &str, key: &str) -> String {
    format!("{}:{tenant}{key}", tenant.len())
}

pub(crate) fn is_cc_discovery_model_catalog_client(headers: &HeaderMap) -> bool {
    headers
        .get(header::USER_AGENT)
        .and_then(|ua| ua.to_str().ok())
        .is_some_and(|ua| ua.to_ascii_lowercase().contains("claude-cli"))
}

async fn increment(database: &Database, tenant: &str, key: &str) -> Result<(), &'static str> {
    let id = row_id(tenant, key);
    let write = Query::new(UPSERT).bind(id.as_str()).bind(tenant).bind(key);
    // RedDB uses the shared advisory lock while committing a contested row.
    // SQLite and PostgreSQL atomically increment in a single statement.
    if matches!(database, Database::Remote(_)) {
        let scope = format!("cc-discovery:{id}");
        transaction!(database, &scope, async |db| {
            write.execute(db).await?;
            Ok(())
        })
        .await
    } else {
        let mut db = Session::read(database).await?;
        write.execute(&mut db).await?;
        Ok(())
    }
}

impl ControlPlane {
    pub(crate) async fn count_cc_discovery(&self, policy: &ClientPolicy, model: Option<&str>) {
        let tenant = policy.identity().map_or("red", |i| i.tenant_id.as_ref());
        let alias;
        let key = match model {
            Some(model) if crate::valid_model_identifier(model) => {
                alias = format!("{ALIAS}{model}");
                alias.as_str()
            }
            Some(_) => return,
            None => HITS,
        };
        let _ = tokio::time::timeout(
            Duration::from_millis(750),
            increment(&self.0.database, tenant, key),
        )
        .await;
    }
}

/// The legacy metrics are instance-wide (no owner field). Preserve them
/// once under the default tenant, distinct from new per-model increments.
pub(crate) async fn import_metrics(
    database: &Database,
    entries: &[(String, String)],
) -> Result<(), &'static str> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut counts = Vec::new();
    for (key, value) in entries {
        if key != HITS && key != LEGACY_TOTAL && !key.starts_with(LEGACY_MODEL) {
            return Err("unknown legacy Claude Code discovery counter");
        }
        let trimmed = value.trim_start();
        let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
        let end = digits.bytes().take_while(u8::is_ascii_digit).count();
        let count = digits[..end].parse::<i64>().unwrap_or_default();
        counts.push((key.as_str(), count));
    }
    transaction!(database, "cc-discovery:legacy", async |db| {
        if Query::new("SELECT id FROM redrouter_cc_discovery LIMIT 1").fetch_optional(db).await?.is_some() {
            return Err("destination Claude Code counters are already configured");
        }
        for (key,count) in counts {
            Query::new("INSERT INTO redrouter_cc_discovery (id, tenant_id, metric_key, observed_count) VALUES ($1, $2, $3, $4)")
                .bind(row_id("red", key)).bind("red").bind(key).bind(count).execute(db).await?;
        }
        Ok(())
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cc_discovery_override_validation_requires_explicit_null_for_inheritance() {
        let input = |body: Value| {
            serde_json::from_value::<Update>(body)
                .ok()
                .and_then(|v| v.edit("vendor"))
        };
        assert_eq!(
            input(json!({"scope":"provider","value":null})),
            Some(("provider:vendor".to_owned(), Value::Null))
        );
        assert_eq!(
            input(json!({"scope":"model","modelId":"  nested/name  ","value":"on"})),
            Some(("model:vendor/nested/name".to_owned(), json!("on")))
        );
        for invalid in [
            json!({"scope":"provider"}),
            json!({"scope":"provider","value":true}),
            json!({"scope":"model","value":"off"}),
            json!({"scope":"model","modelId":" ","value":"off"}),
            json!({"scope":"model","modelId":"x".repeat(201),"value":"on"}),
            json!({"scope":"model","modelId":"😀".repeat(101),"value":"on"}),
            json!({"scope":"wrong","value":"off"}),
        ] {
            assert!(input(invalid).is_none());
        }
    }

    #[test]
    fn cc_discovery_client_detection_is_specific_to_the_cli_user_agent() {
        let mut headers = HeaderMap::new();
        assert!(!is_cc_discovery_model_catalog_client(&headers));
        headers.insert(header::USER_AGENT, "Claude Code".parse().unwrap());
        assert!(!is_cc_discovery_model_catalog_client(&headers));
        headers.insert(
            header::USER_AGENT,
            "agent Claude-CLI/1.2.3".parse().unwrap(),
        );
        assert!(is_cc_discovery_model_catalog_client(&headers));
    }
}
