//! LiteLLM feed refresh, shared publication and legacy management routes.
use super::*;

pub(in crate::control_plane) const SOURCE: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const MAX_SNAPSHOT_BYTES: usize = 12 * 1024 * 1024;
const SCHEMA: &str = "LiteLLM returned an invalid or empty pricing feed";
const CONFLICT: &str = "Pricing changed during synchronization; retry the request";

#[derive(Default)]
pub(in crate::control_plane) struct PricingSyncCache(
    tokio::sync::Mutex<Option<(i64, Arc<Pricing>)>>,
);

fn interval_ms() -> i64 {
    std::env::var("PRICING_SYNC_INTERVAL")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|seconds| *seconds > 0)
        .and_then(|seconds| seconds.checked_mul(1000))
        .unwrap_or(86_400_000)
}

fn enabled() -> bool {
    std::env::var("PRICING_SYNC_ENABLED").as_deref() == Ok("true")
}

fn default_sources() -> Vec<String> {
    std::env::var("PRICING_SYNC_SOURCES")
        .unwrap_or_else(|_| "litellm".to_owned())
        .split(',')
        .map(str::trim)
        .filter(|source| *source == "litellm")
        .take(1)
        .map(str::to_owned)
        .collect()
}

/// Resolve names to the same commercial deployment. In particular,
/// Together, OpenRouter, Anthropic on Vertex, and direct Anthropic bill
/// independently even when they expose the same underlying model.
fn provider_id(provider: &str) -> &str {
    match provider {
        "google" | "gemini" => "gemini",
        "vertex_ai" | "vertex_ai-language_models" | "vertex_ai-mistral_models" => "vertex",
        "vertex_ai-anthropic_models" => "vertex-partner",
        "together_ai" => "together",
        "fireworks_ai" => "fireworks",
        "nvidia_nim" => "nvidia",
        "cloudflare" => "cloudflare-ai",
        "stability" => "stability-ai",
        "bedrock_converse" => "bedrock",
        _ => provider,
    }
}

fn transform(body: &[u8]) -> Result<Pricing, &'static str> {
    let raw: Map<String, Value> = serde_json::from_slice(body).map_err(|_| SCHEMA)?;
    let mut prices = Pricing::new();
    for (id, info) in raw {
        let Some(provider) = info.get("litellm_provider").and_then(Value::as_str) else {
            continue;
        };
        let provider = provider_id(provider);
        let model = id.split_once('/').map_or(id.as_str(), |(_, model)| model);
        if !valid_name(provider) || !valid_name(model) {
            continue;
        }
        let mut fields = Map::new();
        for (from, to) in [
            ("input_cost_per_token", "input"),
            ("output_cost_per_token", "output"),
            ("cache_read_input_token_cost", "cached"),
            ("cache_creation_input_token_cost", "cache_creation"),
        ] {
            if let Some(value) = info.get(from).and_then(Value::as_f64) {
                let scaled = (value * 1_000_000_000.0).round() / 1_000.0;
                if scaled.is_finite() && scaled >= 0.0 {
                    fields.insert(to.to_owned(), Value::from(scaled));
                }
            }
        }
        for &field in NUMERIC_FIELDS
            .iter()
            .filter(|field| !TOKEN_FIELDS.contains(field))
        {
            if let Some(value) = info.get(field).and_then(Value::as_f64) {
                if value.is_finite() && value >= 0.0 {
                    fields.insert(field.to_owned(), Value::from(value));
                }
            }
        }
        if fields.is_empty() {
            continue;
        }
        if let Some(mode) = info.get("mode").and_then(Value::as_str) {
            fields.insert("mode".to_owned(), Value::from(mode));
        }
        prices
            .entry(provider.to_owned())
            .or_default()
            .insert(model.to_owned(), Value::Object(fields));
    }
    if prices.is_empty() {
        return Err(SCHEMA);
    }
    Ok(prices)
}

async fn fetch(control: &ControlPlane) -> Result<Pricing, &'static str> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut response = control
            .0
            .catalog_client
            .get(control.0.pricing_source.clone())
            .send()
            .await
            .map_err(|_| "LiteLLM pricing fetch failed")?
            .error_for_status()
            .map_err(|_| "LiteLLM pricing fetch failed")?;
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "LiteLLM pricing fetch failed")?
        {
            if body.len() + chunk.len() > MAX_SNAPSHOT_BYTES {
                return Err("LiteLLM pricing feed is too large");
            }
            body.extend_from_slice(&chunk);
        }
        transform(&body)
    })
    .await
    .map_err(|_| "LiteLLM pricing fetch timed out")?
}

impl ControlPlane {
    pub(super) async fn litellm_pricing(
        &self,
        provider: Option<&str>,
    ) -> Result<Arc<Pricing>, &'static str> {
        let db = &self.0.database;
        if crate::usage_store::Dialect::of(db).is_ok() {
            if let Some(state) = db.pricing_sync_state().await? {
                let mut cache = self.0.pricing_sync_cache.0.lock().await;
                if let Some((generation, prices)) = &*cache {
                    if *generation >= state.generation {
                        return Ok(prices.clone());
                    }
                }
                let (generation, json) = db
                    .synced_pricing_snapshot()
                    .await?
                    .ok_or("Pricing snapshot unavailable")?;
                let prices =
                    Arc::new(serde_json::from_str(&json).map_err(|_| "Invalid pricing snapshot")?);
                *cache = Some((generation, Arc::clone(&prices)));
                return Ok(prices);
            }
        }
        Ok(Arc::new(parse_layer(
            db.legacy_pricing_layer("pricing_synced", provider).await?,
        )))
    }

    async fn sync_pricing(
        &self,
        dry_run: bool,
        scheduled: bool,
    ) -> Result<Option<Value>, &'static str> {
        let db = &self.0.database;
        let state = db
            .pricing_sync_state()
            .await
            .map_err(|_| "Pricing storage unavailable")?;
        let now = unix_time_ms()?;
        if scheduled
            && state
                .as_ref()
                .is_some_and(|row| row.synced_unix_ms.saturating_add(interval_ms()) > now)
        {
            return Ok(None);
        }
        let prices = fetch(self).await?;
        let model_count: usize = prices.values().map(Map::len).sum();
        let provider_count = prices.len();
        if !dry_run {
            let json = serde_json::to_string(&prices).map_err(|_| SCHEMA)?;
            if json.len() > MAX_SNAPSHOT_BYTES {
                return Err("LiteLLM pricing snapshot is too large");
            }
            if !db
                .publish_pricing_snapshot(
                    state.map(|row| row.generation),
                    &json,
                    unix_time_ms()?,
                    model_count as i64,
                )
                .await
                .map_err(|_| "Pricing storage unavailable")?
            {
                return Err(CONFLICT);
            }
        }
        let mut response = serde_json::json!({
            "success": true, "modelCount": model_count, "providerCount": provider_count,
            "source": "litellm", "dryRun": dry_run
        });
        if dry_run {
            response["data"] = serde_json::to_value(prices).map_err(|_| SCHEMA)?;
        }
        Ok(Some(response))
    }

    /// Opt-in legacy schedule. Replicas consult the same publication timestamp
    /// and compare generations when writing, even if their fetches overlap.
    pub fn spawn_pricing_sync(&self) {
        if !enabled()
            || default_sources().is_empty()
            || !self.0.database.supports_coordinated_refresh()
        {
            return;
        }
        let weak = Arc::downgrade(&self.0);
        let cadence = Duration::from_millis(interval_ms().min(60_000) as u64);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(cadence);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let Some(inner) = weak.upgrade() else { break };
                if let Err(error) = ControlPlane(inner).sync_pricing(false, true).await {
                    if error != CONFLICT {
                        eprintln!("LiteLLM pricing synchronization failed: {error}");
                    }
                }
            }
        });
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncRequest {
    sources: Option<Vec<String>>,
    #[serde(default)]
    dry_run: bool,
}

pub async fn post_sync(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, _) = pricing_admin!(state, headers);
    let Ok(input) = serde_json::from_slice::<SyncRequest>(&body) else {
        return failure(StatusCode::BAD_REQUEST, "Invalid pricing sync request");
    };
    let sources = input.sources.unwrap_or_else(default_sources);
    if sources.is_empty() || sources.iter().any(|source| source != "litellm") {
        return failure(
            StatusCode::BAD_REQUEST,
            "Pricing sync requires the litellm source",
        );
    }
    match control.sync_pricing(input.dry_run, false).await {
        Ok(Some(result)) => Json(result).into_response(),
        Err(CONFLICT) => failure(StatusCode::CONFLICT, CONFLICT),
        Err("Pricing storage unavailable") => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Pricing storage unavailable",
        ),
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({
                "success": false, "modelCount": 0, "providerCount": 0,
                "source": "litellm", "dryRun": input.dry_run, "error": error
            })),
        )
            .into_response(),
        Ok(None) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Pricing result unavailable",
        ),
    }
}

pub async fn get_sync(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = pricing_admin!(state, headers);
    let Ok(record) = control.0.database.pricing_sync_state().await else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Pricing storage unavailable",
        );
    };
    let interval = interval_ms();
    let last = record.as_ref().map_or(0, |row| row.synced_unix_ms);
    let timestamp = |millis| {
        chrono::DateTime::from_timestamp_millis(millis)
            .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    };
    Json(serde_json::json!({
        "enabled": enabled(),
        "lastSync": (last > 0).then(|| timestamp(last)).flatten(),
        "lastSyncModelCount": record.map_or(0, |row| row.model_count),
        "nextSync": (last > 0 && enabled()).then(|| timestamp(last.saturating_add(interval))).flatten(),
        "intervalMs": interval,
        "sources": default_sources(),
    })).into_response()
}

pub async fn delete_sync(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = pricing_admin!(state, headers);
    let db = &control.0.database;
    let Ok(state) = db.pricing_sync_state().await else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Pricing storage unavailable",
        );
    };
    match db
        .publish_pricing_snapshot(state.map(|row| row.generation), "{}", 0, 0)
        .await
    {
        Ok(true) => {
            Json(serde_json::json!({"success": true, "message": "Synced pricing data cleared"}))
                .into_response()
        }
        Ok(false) => failure(StatusCode::CONFLICT, CONFLICT),
        Err(_) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Pricing storage unavailable",
        ),
    }
}
