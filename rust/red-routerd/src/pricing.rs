//! Operator pricing (legacy `src/app/api/pricing/route.ts` over
//! `src/lib/db/settings/pricing.ts`): price records per provider and model
//! that override the synchronized prices, stored through every backend (see
//! `pricing_storage`).
//!
//! Routes, under `/api` and `/api/admin`, instance admins only:
//! `GET /pricing` answers the merged pricing (the LiteLLM sync layer
//! `pricing_synced`, then the models.dev sync layer `models_dev_pricing`,
//! then the operator overrides; the field records merge per model like the
//! legacy `mergePricingLayers`), with `?includeSources=1` as
//! `{pricing, sourceMap}`; `PATCH /pricing` merges `{provider: {model:
//! record}}` into the overrides, replacing each named model's record, and
//! answers the overrides; `DELETE /pricing` resets one model
//! (`?provider=&model=`), one provider (`?provider=`) or every override and
//! answers the merged pricing. Deliberate differences: the legacy bundled
//! models.dev seed and default tables are not layered into the answer (the
//! daemon's models.dev catalog keeps its own prices, listed with each
//! model), and the LiteLLM sync route is not ported.
//!
//! Token accounting reads an override's `input`, `output`, `cached`,
//! `cache_creation` and `reasoning` over the catalog price of the model
//! (legacy `getPricingForModel`: the provider matched without case, the
//! model exactly), and the unit price lookup reads the media fields.
use super::*;
use serde_json::{Map, Value};

/// provider → model → price record.
type Pricing = BTreeMap<String, Map<String, Value>>;

/// Legacy `pricingFieldsSchema` (strict): these numbers and `mode`.
const NUMERIC_FIELDS: &[&str] = &[
    "input",
    "output",
    "cached",
    "reasoning",
    "cache_creation",
    "input_cost_per_second",
    "output_cost_per_second",
    "input_cost_per_image",
    "output_cost_per_image",
    "input_cost_per_pixel",
    "output_cost_per_pixel",
    "input_cost_per_character",
    "output_cost_per_character",
    "input_cost_per_video_per_second",
    "output_cost_per_video_per_second",
    "search_unit_cost",
    "ocr_cost_per_page",
];
/// The token price fields accounting reads.
pub(crate) const TOKEN_FIELDS: &[&str] =
    &["input", "output", "cached", "cache_creation", "reasoning"];
const MAX_NAME_BYTES: usize = 512;
const MAX_MODELS_PER_PROVIDER: usize = 10_000;
const MAX_PROVIDER_JSON_BYTES: usize = 16 * 1024 * 1024;

/// Legacy `readPricingNamespace`: rows that do not hold a JSON object of
/// model records are skipped.
fn parse_layer(rows: Vec<(String, String)>) -> Pricing {
    let mut layer = Pricing::new();
    for (provider, raw) in rows {
        let Ok(Value::Object(models)) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let models: Map<String, Value> = models
            .into_iter()
            .filter(|(_, record)| record.is_object())
            .collect();
        layer.insert(provider, models);
    }
    layer
}

/// Legacy `mergePricingLayers`: later layers win field by field.
fn merge_layers(layers: &[&Pricing]) -> Pricing {
    let mut merged = Pricing::new();
    for layer in layers {
        for (provider, models) in *layer {
            let target = merged.entry(provider.clone()).or_default();
            for (model, record) in models {
                match (target.get_mut(model), record) {
                    (Some(Value::Object(existing)), Value::Object(fields)) => {
                        for (field, value) in fields {
                            existing.insert(field.clone(), value.clone());
                        }
                    }
                    _ => {
                        target.insert(model.clone(), record.clone());
                    }
                }
            }
        }
    }
    merged
}

/// Legacy `buildPricingSourceMap`, over the layers the daemon keeps.
fn source_map(litellm: &Pricing, models_dev: &Pricing, user: &Pricing) -> Value {
    let merged = merge_layers(&[litellm, models_dev, user]);
    let has = |layer: &Pricing, provider: &str, model: &str| {
        layer
            .get(provider)
            .is_some_and(|models| models.contains_key(model))
    };
    let mut map = Map::new();
    for (provider, models) in merged {
        let mut sources = Map::new();
        for model in models.keys() {
            let source = if has(user, &provider, model) {
                "user"
            } else if has(models_dev, &provider, model) {
                "modelsDev"
            } else {
                "litellm"
            };
            sources.insert(model.clone(), Value::from(source));
        }
        map.insert(provider, Value::Object(sources));
    }
    Value::Object(map)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME_BYTES && !name.chars().any(char::is_control)
}

/// Legacy `updatePricingSchema`: provider and model names are trimmed and
/// non-empty, and each record holds only known fields (non-negative numbers
/// and a non-empty `mode`).
fn validate_patch(body: Value) -> Result<Pricing, String> {
    let Value::Object(providers) = body else {
        return Err("Expected an object of providers".to_owned());
    };
    let mut patch = Pricing::new();
    for (raw_provider, models) in providers {
        let provider = raw_provider.trim().to_owned();
        if !valid_name(&provider) {
            return Err(format!("{raw_provider}: Invalid provider name"));
        }
        let Value::Object(models) = models else {
            return Err(format!("{provider}: Expected an object of models"));
        };
        let target = patch.entry(provider.clone()).or_default();
        for (raw_model, record) in models {
            let model = raw_model.trim().to_owned();
            if !valid_name(&model) {
                return Err(format!("{provider}.{raw_model}: Invalid model name"));
            }
            let Value::Object(record) = record else {
                return Err(format!("{provider}.{model}: Expected a price record"));
            };
            for (field, value) in &record {
                let valid = if field == "mode" {
                    value.as_str().is_some_and(|mode| !mode.is_empty())
                } else if NUMERIC_FIELDS.contains(&field.as_str()) {
                    value.as_f64().is_some_and(|price| price >= 0.0)
                } else {
                    return Err(format!("{provider}.{model}: Unrecognized key \"{field}\""));
                };
                if !valid {
                    return Err(format!("{provider}.{model}.{field}: Invalid price"));
                }
            }
            target.insert(model, Value::Object(record));
        }
    }
    Ok(patch)
}

/// The override record's token prices, if it holds any.
pub(crate) fn token_fields(record: &Map<String, Value>) -> Map<String, Value> {
    TOKEN_FIELDS
        .iter()
        .filter_map(|field| {
            record
                .get(*field)
                .filter(|value| value.as_f64().is_some_and(|price| price >= 0.0))
                .map(|value| ((*field).to_owned(), value.clone()))
        })
        .collect()
}

impl ControlPlane {
    async fn synced_pricing_layer(&self, namespace: &str) -> Result<Pricing, &'static str> {
        let Some(pool) = self.0.database.sql_pool() else {
            return Ok(Pricing::new());
        };
        if !self.0.database.is_sqlite().await {
            return Ok(Pricing::new());
        }
        let rows = sqlx::query(
            "SELECT key, value FROM key_value WHERE namespace = $1 AND value IS NOT NULL",
        )
        .bind(namespace)
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read pricing")?
        .iter()
        .map(|row| {
            Ok((
                row.try_get("key").map_err(|_| "invalid pricing row")?,
                row.try_get("value").map_err(|_| "invalid pricing row")?,
            ))
        })
        .collect::<Result<Vec<(String, String)>, &'static str>>()?;
        Ok(parse_layer(rows))
    }

    async fn operator_pricing_layer(&self) -> Result<Pricing, &'static str> {
        Ok(parse_layer(self.0.database.operator_pricing().await?))
    }

    async fn merged_pricing(&self, sources: bool) -> Result<Value, &'static str> {
        let litellm = self.synced_pricing_layer("pricing_synced").await?;
        let models_dev = self.synced_pricing_layer("models_dev_pricing").await?;
        let user = self.operator_pricing_layer().await?;
        let pricing = serde_json::to_value(merge_layers(&[&litellm, &models_dev, &user]))
            .map_err(|_| "invalid pricing")?;
        Ok(if sources {
            serde_json::json!({
                "pricing": pricing,
                "sourceMap": source_map(&litellm, &models_dev, &user),
            })
        } else {
            pricing
        })
    }

    /// The operator's price record for a model (legacy `getPricingForModel`
    /// over the override layer: the provider without case, the model as is).
    pub(crate) async fn operator_model_pricing(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<Option<Map<String, Value>>, &'static str> {
        let rows = self.0.database.operator_pricing().await?;
        let lower = provider.to_lowercase();
        let Some((_, raw)) = rows
            .into_iter()
            .find(|(candidate, _)| candidate.to_lowercase() == lower)
        else {
            return Ok(None);
        };
        Ok(match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(mut models)) => match models.remove(model) {
                Some(Value::Object(record)) => Some(record),
                _ => None,
            },
            _ => None,
        })
    }

    async fn update_pricing(&self, patch: Pricing, actor: &str) -> Result<Value, &'static str> {
        let _mutation = self.0.mutation.lock().await;
        let before = self.operator_pricing_layer().await?;
        let mut upserts = Vec::new();
        for (provider, models) in &patch {
            let mut merged = before.get(provider).cloned().unwrap_or_default();
            for (model, record) in models {
                merged.insert(model.clone(), record.clone());
            }
            if merged.len() > MAX_MODELS_PER_PROVIDER {
                return Err("Too many priced models for one provider");
            }
            let json = serde_json::to_string(&merged).map_err(|_| "invalid pricing")?;
            if json.len() > MAX_PROVIDER_JSON_BYTES {
                return Err("Provider pricing is too large");
            }
            upserts.push((provider.clone(), json));
        }
        self.0
            .database
            .write_operator_pricing(&upserts, &[])
            .await?;
        let after = self.operator_pricing_layer().await?;
        self.record_audit_event(
            AuditContext {
                action: "pricing.update",
                actor,
                tenant_id: "red",
                target: "pricing",
                resource_type: "pricing",
            },
            Some(&before),
            Some(&after),
        )
        .await;
        serde_json::to_value(after).map_err(|_| "invalid pricing")
    }

    async fn reset_pricing(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
        actor: &str,
    ) -> Result<Value, &'static str> {
        {
            let _mutation = self.0.mutation.lock().await;
            let rows = self.0.database.operator_pricing().await?;
            let before = parse_layer(rows.clone());
            let (upserts, deletes) = match (provider, model) {
                (Some(provider), Some(model)) => match before.get(provider) {
                    Some(models) if models.contains_key(model) => {
                        let mut models = models.clone();
                        models.remove(model);
                        if models.is_empty() {
                            (Vec::new(), vec![provider.to_owned()])
                        } else {
                            let json =
                                serde_json::to_string(&models).map_err(|_| "invalid pricing")?;
                            (vec![(provider.to_owned(), json)], Vec::new())
                        }
                    }
                    _ => (Vec::new(), Vec::new()),
                },
                (Some(provider), None) => (Vec::new(), vec![provider.to_owned()]),
                _ => (
                    Vec::new(),
                    rows.into_iter().map(|(provider, _)| provider).collect(),
                ),
            };
            if !upserts.is_empty() || !deletes.is_empty() {
                self.0
                    .database
                    .write_operator_pricing(&upserts, &deletes)
                    .await?;
                let after = self.operator_pricing_layer().await?;
                self.record_audit_event(
                    AuditContext {
                        action: "pricing.reset",
                        actor,
                        tenant_id: "red",
                        target: provider.unwrap_or("pricing"),
                        resource_type: "pricing",
                    },
                    Some(&before),
                    Some(&after),
                )
                .await;
            }
        }
        self.merged_pricing(false).await
    }
}

macro_rules! pricing_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = &$state.control_plane else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        let Some(actor) = control.authorized_admin_actor(&$headers).await else {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        };
        (control, actor)
    }};
}

fn failure(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

#[derive(Default, Deserialize)]
pub struct PricingQuery {
    #[serde(rename = "includeSources")]
    pub include_sources: Option<String>,
}

#[derive(Default, Deserialize)]
pub struct ResetQuery {
    pub provider: Option<String>,
    pub model: Option<String>,
}

/// `GET /api/pricing`.
pub async fn get_pricing(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<PricingQuery>,
) -> Response {
    let (control, _) = pricing_admin!(state, headers);
    match control
        .merged_pricing(query.include_sources.as_deref() == Some("1"))
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "Failed to fetch pricing"),
    }
}

/// `PATCH /api/pricing`.
pub async fn patch_pricing(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor) = pricing_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": {
                "message": "Invalid request",
                "details": [{"field": "body", "message": "Invalid JSON body"}],
            }})),
        )
            .into_response();
    };
    let patch = match validate_patch(body) {
        Ok(patch) => patch,
        Err(message) => return failure(StatusCode::BAD_REQUEST, &message),
    };
    match control.update_pricing(patch, &actor).await {
        Ok(value) => Json(value).into_response(),
        Err(
            message @ ("Too many priced models for one provider" | "Provider pricing is too large"),
        ) => failure(StatusCode::BAD_REQUEST, message),
        Err(_) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to update pricing",
        ),
    }
}

/// `DELETE /api/pricing`.
pub async fn delete_pricing(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<ResetQuery>,
) -> Response {
    let (control, actor) = pricing_admin!(state, headers);
    let provider = query.provider.filter(|value| !value.is_empty());
    let model = query.model.filter(|value| !value.is_empty());
    match control
        .reset_pricing(provider.as_deref(), model.as_deref(), &actor)
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "Failed to reset pricing"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn layer(value: Value) -> Pricing {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn layers_merge_field_by_field_and_name_their_source() {
        let litellm =
            layer(json!({"openai": {"gpt-4o": {"input": 1, "output": 2, "cached": 0.5}}}));
        let models_dev = layer(json!({"openai": {"gpt-4o-mini": {"input": 0.1, "output": 0.2}}}));
        let user =
            layer(json!({"openai": {"gpt-4o": {"input": 3}}, "local": {"m": {"output": 1}}}));
        let merged = merge_layers(&[&litellm, &models_dev, &user]);
        assert_eq!(
            serde_json::to_value(&merged).unwrap(),
            json!({
                "local": {"m": {"output": 1}},
                "openai": {"gpt-4o": {"input": 3, "output": 2, "cached": 0.5}, "gpt-4o-mini": {"input": 0.1, "output": 0.2}}
            })
        );
        assert_eq!(
            source_map(&litellm, &models_dev, &user),
            json!({"local": {"m": "user"}, "openai": {"gpt-4o": "user", "gpt-4o-mini": "modelsDev"}})
        );
        assert_eq!(
            parse_layer(vec![
                ("a".into(), "not json".into()),
                ("b".into(), r#"{"m": {"input": 1}, "bad": 3}"#.into()),
            ]),
            layer(json!({"b": {"m": {"input": 1}}}))
        );
    }

    #[test]
    fn patches_follow_the_legacy_schema() {
        assert_eq!(
            validate_patch(json!({" openai ": {" gpt-4o ": {"input": 2.5, "mode": "chat"}}}))
                .unwrap(),
            layer(json!({"openai": {"gpt-4o": {"input": 2.5, "mode": "chat"}}}))
        );
        assert_eq!(
            validate_patch(json!({"openai": {"gpt-4o": {"input": -1}}})).unwrap_err(),
            "openai.gpt-4o.input: Invalid price"
        );
        assert!(validate_patch(json!({"openai": {"gpt-4o": {"unknown": 1}}})).is_err());
        assert!(validate_patch(json!({"openai": {"gpt-4o": {"mode": ""}}})).is_err());
        assert!(validate_patch(json!({" ": {}})).is_err());
        assert!(validate_patch(json!([])).is_err());
        assert_eq!(
            token_fields(
                json!({"input": 1, "output": "x", "mode": "chat", "reasoning": 4})
                    .as_object()
                    .unwrap()
            ),
            json!({"input": 1, "reasoning": 4})
                .as_object()
                .unwrap()
                .clone()
        );
    }
}
