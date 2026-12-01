//! Per-model fallback chains, ported from the legacy `domain_fallback_chains`
//! table (`src/domain/fallbackPolicy.ts`, `src/lib/db/domainState.ts`) and
//! its dashboard API (`src/app/api/fallback/chains/route.ts`).
//!
//! A chain is an ordered list of `{provider, priority, enabled}` entries
//! registered for a model name. In the legacy router only that API reads or
//! writes the chains: `resolveFallbackChain`, `getNextFallback` and
//! `hasFallback` have no caller on any request path, so a chain never changes
//! routing. The port keeps exactly that: the same API and storage, imported
//! at cutover instead of refused, with no routing effect.
use super::*;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_fallback_chains (model TEXT PRIMARY KEY, chain_json TEXT NOT NULL)";

/// Bounds the legacy schema leaves to the request body limit.
const MAX_CHAIN_ENTRIES: usize = 1_000;
const MAX_PROVIDER_LENGTH: usize = 1_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChainEntry {
    pub(crate) provider: String,
    pub(crate) priority: i64,
    pub(crate) enabled: bool,
}

type Invalid = (&'static str, &'static str);

/// Legacy `modelIdSchema`: trimmed, 1-200 characters (UTF-16 units).
pub(crate) fn normalize_model(value: Option<&serde_json::Value>) -> Result<String, Invalid> {
    let model = value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .ok_or(("model", "Model is required"))?;
    if model.encode_utf16().count() > 200 || model.chars().any(char::is_control) {
        return Err(("model", "Model is invalid"));
    }
    Ok(model.to_owned())
}

/// Legacy `registerFallbackSchema` plus `registerFallback`: each entry needs
/// a provider, `priority` is an integer 1-100 (absent is 0) and `enabled`
/// defaults to true; unknown entry fields are accepted and dropped. The chain
/// is ordered by priority, keeping the given order among equal priorities.
/// `stored` accepts the normalized form the legacy router persisted, whose
/// default priority is 0.
pub(crate) fn normalize_chain(
    value: Option<&serde_json::Value>,
    stored: bool,
) -> Result<Vec<ChainEntry>, Invalid> {
    let entries = value
        .and_then(serde_json::Value::as_array)
        .ok_or(("chain", "chain must be an array"))?;
    if entries.is_empty() {
        return Err(("chain", "chain must contain at least one provider"));
    }
    if entries.len() > MAX_CHAIN_ENTRIES {
        return Err(("chain", "chain has too many providers"));
    }
    let mut chain = Vec::with_capacity(entries.len());
    for entry in entries {
        let entry = entry
            .as_object()
            .ok_or(("chain", "chain entries must be objects"))?;
        let provider = entry
            .get("provider")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|provider| !provider.is_empty())
            .ok_or(("provider", "provider is required"))?;
        if provider.len() > MAX_PROVIDER_LENGTH || provider.chars().any(char::is_control) {
            return Err(("provider", "provider is invalid"));
        }
        let lowest = if stored { 0 } else { 1 };
        let priority = match entry.get("priority") {
            None => 0,
            Some(serde_json::Value::Null) if stored => 0,
            Some(value) => value
                .as_i64()
                .filter(|priority| (lowest..=100).contains(priority))
                .ok_or(("priority", "priority must be an integer from 1 to 100"))?,
        };
        let enabled = match entry.get("enabled") {
            None => true,
            Some(serde_json::Value::Null) if stored => true,
            Some(value) => value
                .as_bool()
                .ok_or(("enabled", "enabled must be a boolean"))?,
        };
        chain.push(ChainEntry {
            provider: provider.to_owned(),
            priority,
            enabled,
        });
    }
    chain.sort_by_key(|entry| entry.priority);
    Ok(chain)
}

fn invalid_request(field: &str, message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({
            "error": {
                "message": "Invalid request",
                "details": [{"field": field, "message": message}],
            }
        })),
    )
        .into_response()
}

fn unavailable() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"error": "Fallback chain storage unavailable"})),
    )
        .into_response()
}

/// The chains are global configuration, as in the legacy router: only an
/// administrator who is not scoped to one organization manages them.
async fn global_admin(
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<ControlPlane, Box<Response>> {
    let Some(control) = &state.control_plane else {
        return Err(Box::new(api_error(
            StatusCode::NOT_FOUND,
            "Management API is disabled",
        )));
    };
    let Some(scope) = control.management_scope(headers).await else {
        return Err(Box::new(api_error(
            StatusCode::UNAUTHORIZED,
            "Invalid admin key",
        )));
    };
    if scope.tenant_id.is_some() {
        return Err(Box::new(api_error(
            StatusCode::FORBIDDEN,
            "Fallback chains are global configuration",
        )));
    }
    Ok(control.clone())
}

async fn pool(control: &ControlPlane) -> Option<&sqlx::AnyPool> {
    let pool = control.0.database.sql_pool()?;
    sqlx::query(CREATE).execute(pool).await.ok()?;
    Some(pool)
}

fn parse_body(body: &[u8]) -> Result<serde_json::Map<String, serde_json::Value>, Box<Response>> {
    match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(serde_json::Value::Object(object)) => Ok(object),
        Ok(_) => Err(Box::new(invalid_request("body", "Invalid request body"))),
        Err(_) => Err(Box::new(invalid_request("body", "Invalid JSON body"))),
    }
}

/// `GET /api/fallback/chains`: every chain by model.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = match global_admin(&state, &headers).await {
        Ok(control) => control,
        Err(response) => return *response,
    };
    let Some(pool) = pool(&control).await else {
        return unavailable();
    };
    let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT model, chain_json FROM redrouter_fallback_chains",
    )
    .fetch_all(pool)
    .await
    else {
        return unavailable();
    };
    let mut chains = BTreeMap::new();
    for (model, chain) in rows {
        let Ok(chain) = serde_json::from_str::<Vec<ChainEntry>>(&chain) else {
            return unavailable();
        };
        chains.insert(model, chain);
    }
    ([(header::CACHE_CONTROL, "no-store")], Json(chains)).into_response()
}

/// `POST /api/fallback/chains`: register (replace) a model's chain.
pub async fn register(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match global_admin(&state, &headers).await {
        Ok(control) => control,
        Err(response) => return *response,
    };
    let body = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let model = match normalize_model(body.get("model")) {
        Ok(model) => model,
        Err((field, message)) => return invalid_request(field, message),
    };
    let chain = match normalize_chain(body.get("chain"), false) {
        Ok(chain) => chain,
        Err((field, message)) => return invalid_request(field, message),
    };
    let Ok(document) = serde_json::to_string(&chain) else {
        return unavailable();
    };
    let Some(pool) = pool(&control).await else {
        return unavailable();
    };
    if sqlx::query("INSERT INTO redrouter_fallback_chains (model, chain_json) VALUES ($1, $2) ON CONFLICT (model) DO UPDATE SET chain_json = $2")
        .bind(&model)
        .bind(&document)
        .execute(pool)
        .await
        .is_err()
    {
        return unavailable();
    }
    Json(serde_json::json!({"success": true, "model": model})).into_response()
}

/// `DELETE /api/fallback/chains`: remove a model's chain.
pub async fn remove(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match global_admin(&state, &headers).await {
        Ok(control) => control,
        Err(response) => return *response,
    };
    let body = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let model = match normalize_model(body.get("model")) {
        Ok(model) => model,
        Err((field, message)) => return invalid_request(field, message),
    };
    let Some(pool) = pool(&control).await else {
        return unavailable();
    };
    match sqlx::query("DELETE FROM redrouter_fallback_chains WHERE model = $1")
        .bind(&model)
        .execute(pool)
        .await
    {
        Ok(done) => Json(serde_json::json!({"success": true, "removed": done.rows_affected() > 0}))
            .into_response(),
        Err(_) => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chains_normalize_as_the_legacy_registration_does() {
        let chain = normalize_chain(
            Some(&serde_json::json!([
                {"provider": " openai ", "priority": 5, "note": "kept out"},
                {"provider": "anthropic", "enabled": false},
                {"provider": "groq", "priority": 5},
            ])),
            false,
        )
        .unwrap();
        assert_eq!(
            chain,
            [
                ChainEntry {
                    provider: "anthropic".to_owned(),
                    priority: 0,
                    enabled: false
                },
                ChainEntry {
                    provider: "openai".to_owned(),
                    priority: 5,
                    enabled: true
                },
                ChainEntry {
                    provider: "groq".to_owned(),
                    priority: 5,
                    enabled: true
                },
            ]
        );
        for invalid in [
            serde_json::json!([]),
            serde_json::json!([{"provider": " "}]),
            serde_json::json!([{"provider": "a", "priority": 0}]),
            serde_json::json!([{"provider": "a", "priority": 101}]),
            serde_json::json!([{"provider": "a", "enabled": "yes"}]),
        ] {
            assert!(normalize_chain(Some(&invalid), false).is_err());
        }
        assert!(normalize_chain(
            Some(&serde_json::json!([{"provider": "a", "priority": 0, "enabled": true}])),
            true
        )
        .is_ok());
        assert_eq!(
            normalize_model(Some(&serde_json::json!(" gpt-4o "))).unwrap(),
            "gpt-4o"
        );
        assert!(normalize_model(Some(&serde_json::json!(""))).is_err());
        assert!(normalize_model(Some(&serde_json::json!("x".repeat(201)))).is_err());
    }
}
