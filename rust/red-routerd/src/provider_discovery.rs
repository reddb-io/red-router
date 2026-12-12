//! Authenticated model discovery for saved API connections. No inference-path I/O.
use super::*;
use crate::storage::StoredProviderDiscovery;

// Bound management probes, independently of inference/agent concurrency.
static PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_MODELS: usize = 10_000;

fn oauth_discovery_endpoint(provider: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match provider {
        "github" => Some(("api.githubcopilot.com", "/chat/completions", "/models")),
        "openference" => Some(("api.openference.com", "/v1/chat/completions", "/v1/models")),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryInput {
    models_path: Option<String>,
}

#[derive(Serialize)]
struct DiscoveryView {
    models_path: Option<String>,
    effective_models_path: Option<String>,
    revision: Option<String>,
    legacy_inventory_available: bool,
    legacy_inventory_unverified: bool,
}

#[derive(Deserialize)]
struct LegacyAccount<'a> {
    #[serde(borrow)]
    id: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    tenant_id: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow)]
    provider: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    auth_type: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    api_key: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DiscoveredModel {
    pub(super) id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) context_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) model_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) supported_endpoints: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) input_modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) output_modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) supports_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) supports_thinking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) supported_thinking_efforts: Option<Vec<String>>,
    /// Pricing is untrusted. Keep only the evidence bit, never the payload.
    /// This does not grant the operator-only custom model exemption.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) catalog_free: Option<bool>,
}

impl DiscoveredModel {
    pub(super) fn supports_chat(&self) -> bool {
        if let Some(endpoints) = &self.supported_endpoints {
            return endpoints.iter().any(|value| {
                matches!(
                    value.as_str(),
                    "chat" | "chat-completions" | "chat/completions" | "messages" | "responses"
                )
            });
        }
        self.model_type.as_deref().is_none_or(|kind| kind == "chat")
            && self
                .output_modalities
                .as_ref()
                .is_none_or(|values| values.iter().any(|value| value == "text"))
    }
}

fn endpoints(value: Option<&serde_json::Value>) -> Option<Vec<String>> {
    let values = value?.as_array()?;
    if values.is_empty() || values.len() > 32 {
        return None;
    }
    let mut result = Vec::new();
    for value in values {
        let value = value.as_str()?.trim().to_ascii_lowercase();
        if value.is_empty() || value.len() > 64 || value.chars().any(char::is_control) {
            return None;
        }
        if !result.contains(&value) {
            result.push(value);
        }
    }
    Some(result)
}

fn valid_modality(value: &str) -> bool {
    matches!(value, "text" | "image" | "audio" | "video" | "file" | "pdf")
}

fn first_limit(values: &[Option<&serde_json::Value>]) -> Option<u64> {
    values
        .iter()
        .flatten()
        .filter_map(|value| value.as_u64())
        .find(|value| (1..=1_000_000_000).contains(value))
}

fn modalities(value: Option<&serde_json::Value>) -> Option<Vec<String>> {
    let values = value?.as_array()?;
    if values.is_empty() || values.len() > 16 {
        return None;
    }
    let mut result = Vec::new();
    for value in values {
        let value = value.as_str()?;
        if !valid_modality(value) {
            return None;
        }
        if !result.iter().any(|entry| entry == value) {
            result.push(value.to_owned());
        }
    }
    Some(result)
}

pub(super) fn parse_inventory(
    json: &str,
) -> Result<BTreeMap<String, DiscoveredModel>, &'static str> {
    let models: Vec<DiscoveredModel> =
        serde_json::from_str(json).map_err(|_| "invalid synced model inventory")?;
    if models.len() > MAX_MODELS {
        return Err("invalid synced model inventory");
    }
    let mut result = BTreeMap::new();
    for model in models {
        // A provider may list IDs that the proxy cannot route. Ignore those
        // entries instead of making every route unavailable for that account.
        if !model_aliases::valid_model_name(&model.id) {
            continue;
        }
        if model
            .name
            .as_ref()
            .is_some_and(|name| name.len() > 512 || name.chars().any(char::is_control))
            || [
                model.context_length,
                model.max_input_tokens,
                model.max_output_tokens,
            ]
            .into_iter()
            .flatten()
            .any(|value| value == 0 || value > 1_000_000_000)
            || model.model_type.as_deref().is_some_and(|value| {
                !matches!(
                    value,
                    "chat" | "embedding" | "image" | "rerank" | "decision"
                )
            })
            || model.supported_endpoints.as_ref().is_some_and(|values| {
                values.is_empty()
                    || values.len() > 32
                    || values.iter().any(|value| {
                        value.is_empty() || value.len() > 64 || value.chars().any(char::is_control)
                    })
            })
            || [&model.input_modalities, &model.output_modalities]
                .into_iter()
                .flatten()
                .any(|values| {
                    values.is_empty()
                        || values.len() > 16
                        || values.iter().any(|value| !valid_modality(value))
                })
            || model
                .supported_thinking_efforts
                .as_deref()
                .is_some_and(|tiers| !catalog_effort::valid_tiers(tiers))
            || result.insert(model.id.clone(), model).is_some()
        {
            return Err("invalid synced model inventory");
        }
    }
    Ok(result)
}

fn models_url(upstream: &str, path: &str) -> Result<reqwest::Url, &'static str> {
    if path.len() > 2048
        || !path.starts_with('/')
        || path.starts_with("//")
        || path.contains(['\\', '#'])
        || path.chars().any(char::is_control)
    {
        return Err("invalid_models_path");
    }
    let origin = reqwest::Url::parse(upstream).map_err(|_| "invalid_models_path")?;
    let target = origin.join(path).map_err(|_| "invalid_models_path")?;
    if target.origin() != origin.origin()
        || !target.username().is_empty()
        || target.password().is_some()
    {
        return Err("invalid_models_path");
    }
    Ok(target)
}

fn default_path(upstream: &str) -> Option<String> {
    let url = reqwest::Url::parse(upstream).ok()?;
    let path = url.path().trim_end_matches('/');
    if path.ends_with("/models") {
        return Some(path.to_owned());
    }
    for suffix in [
        "/chat/completions",
        "/responses",
        "/messages",
        "/embeddings",
        "/rerank",
    ] {
        if let Some(base) = path.strip_suffix(suffix) {
            return Some(format!("{base}/models"));
        }
    }
    None
}

struct ModelsPage {
    models: Vec<DiscoveredModel>,
    next: Option<(&'static str, String)>,
}

fn parse_models(body: &[u8], protocol: ProviderProtocol) -> Result<ModelsPage, &'static str> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "invalid_models_response")?;
    let rows = value
        .get("data")
        .or_else(|| value.get("models"))
        .and_then(serde_json::Value::as_array)
        .ok_or("invalid_models_response")?;
    if rows.len() > MAX_MODELS {
        return Err("too_many_models");
    }
    let mut models = BTreeMap::new();
    for row in rows {
        let id = row
            .as_str()
            .or_else(|| row.get("id").and_then(serde_json::Value::as_str))
            .or_else(|| row.get("model").and_then(serde_json::Value::as_str))
            .or_else(|| row.get("name").and_then(serde_json::Value::as_str))
            .ok_or("invalid_models_response")?;
        let id = if protocol == ProviderProtocol::Gemini {
            id.strip_prefix("models/").unwrap_or(id)
        } else {
            id
        };
        if id.is_empty() || id.len() > 256 || id.trim() != id || id.chars().any(char::is_control) {
            return Err("invalid_models_response");
        }
        let name = row
            .get("display_name")
            .or_else(|| row.get("displayName"))
            .or_else(|| row.get("name"))
            .and_then(serde_json::Value::as_str)
            .filter(|value| value.len() <= 512 && !value.chars().any(char::is_control))
            .map(str::to_owned);
        let context_length = first_limit(&[
            row.get("context_length"),
            row.get("contextLength"),
            row.get("contextWindow"),
            row.get("max_model_len"),
            row.get("maxModelLen"),
            row.get("max_context_window"),
            row.get("max_input_tokens"),
            row.get("maxInputTokens"),
            row.pointer("/top_provider/context_length"),
            row.get("inputTokenLimit"),
        ]);
        let max_input_tokens = first_limit(&[
            row.get("inputTokenLimit"),
            row.get("max_input_tokens"),
            row.get("maxInputTokens"),
        ]);
        let max_output_tokens = first_limit(&[
            row.get("max_output_tokens"),
            row.get("outputTokenLimit"),
            row.get("maxOutputTokens"),
            row.get("max_tokens"),
            row.pointer("/top_provider/max_completion_tokens"),
        ]);
        let supported_endpoints = endpoints(row.get("supportedEndpoints"));
        let has_chat = supported_endpoints.as_ref().is_some_and(|values| {
            values.iter().any(|value| {
                matches!(
                    value.as_str(),
                    "chat" | "chat-completions" | "chat/completions" | "messages" | "responses"
                )
            })
        });
        let model_type = row
            .get("modelType")
            .and_then(serde_json::Value::as_str)
            .filter(|value| {
                matches!(
                    *value,
                    "chat" | "embedding" | "image" | "rerank" | "decision"
                )
            })
            .map(|value| if has_chat { "chat" } else { value }.to_owned());
        let input_modalities = modalities(
            row.pointer("/architecture/input_modalities")
                .or_else(|| row.get("input_modalities"))
                .or_else(|| row.get("supportedInputTypes")),
        )
        .or_else(|| {
            (row.get("supportsVision")
                .and_then(serde_json::Value::as_bool)
                == Some(true))
            .then(|| vec!["image".to_owned()])
        });
        let output_modalities = modalities(
            row.pointer("/architecture/output_modalities")
                .or_else(|| row.get("output_modalities")),
        );
        let supports_tools = row
            .get("supportsTools")
            .and_then(serde_json::Value::as_bool)
            .or_else(|| {
                row.get("supported_parameters")
                    .and_then(serde_json::Value::as_array)
                    .filter(|values| values.iter().any(|value| value.as_str() == Some("tools")))
                    .map(|_| true)
            });
        let supports_thinking = row
            .get("supportsThinking")
            .and_then(serde_json::Value::as_bool);
        models.entry(id.to_owned()).or_insert(DiscoveredModel {
            id: id.to_owned(),
            name,
            context_length,
            max_input_tokens,
            max_output_tokens,
            model_type,
            supported_endpoints,
            input_modalities,
            output_modalities,
            supports_tools,
            supports_thinking,
            supported_thinking_efforts: catalog_effort::discover(row),
            catalog_free: row.get("pricing").filter(|p| !p.is_null()).map(|p| {
                crate::catalog_visibility::validate_pricing(p).is_ok()
                    && crate::catalog_visibility::free_evidence(id, None, Some(p))
            }),
        });
    }
    let next_token = match value.get("nextPageToken") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(token)) => (!token.is_empty()).then_some(token.as_str()),
        _ => return Err("invalid_models_response"),
    };
    let has_more = match value.get("has_more") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(value)) => *value,
        _ => return Err("invalid_models_response"),
    };
    let cursor = if let Some(token) = next_token {
        Some(("pageToken", token))
    } else if has_more {
        Some((
            "after_id",
            value
                .get("last_id")
                .and_then(serde_json::Value::as_str)
                .ok_or("invalid_models_response")?,
        ))
    } else {
        None
    };
    let next = cursor
        .map(|(parameter, token)| {
            if token.is_empty() || token.len() > 4096 || token.chars().any(char::is_control) {
                return Err("invalid_models_response");
            }
            Ok((parameter, token.to_owned()))
        })
        .transpose()?;
    Ok(ModelsPage {
        models: models.into_values().collect(),
        next,
    })
}

// Copilot's catalog includes disabled, non-chat and hidden entries. Match the
// legacy account discovery rules rather than advertising the whole response.
fn parse_copilot_models(body: &[u8]) -> Result<ModelsPage, &'static str> {
    let mut value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "invalid_models_response")?;
    let key = if value.get("data").is_some_and(serde_json::Value::is_array) {
        "data"
    } else {
        "models"
    };
    let Some(serde_json::Value::Array(rows)) = value.get_mut(key) else {
        return Err("invalid_models_response");
    };
    if rows.len() > MAX_MODELS {
        return Err("too_many_models");
    }
    rows.retain_mut(|row| {
        let Some(id) = row
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .or_else(|| {
                row.get("model")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
            })
            .map(str::to_owned)
        else {
            return false;
        };
        if row
            .pointer("/policy/state")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|state| !state.trim().is_empty() && state.trim() != "enabled")
            || row.get("model_picker_enabled") == Some(&serde_json::Value::Bool(false))
        {
            return false;
        }
        let eligible = if let Some(kind) = row
            .pointer("/capabilities/type")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|kind| !kind.is_empty())
        {
            kind == "chat"
        } else if let Some(endpoints) = row
            .get("supported_endpoints")
            .or_else(|| row.pointer("/capabilities/supported_endpoints"))
            .and_then(serde_json::Value::as_array)
            .filter(|endpoints| !endpoints.is_empty())
        {
            endpoints
                .iter()
                .filter_map(serde_json::Value::as_str)
                .any(|path| {
                    path.contains("/chat/completions")
                        || path.contains("/responses")
                        || path.contains("/v1/messages")
                })
        } else {
            let normalized = id.to_ascii_lowercase();
            !normalized.contains("embedding") && normalized != "gpt-41-copilot"
        };
        if !eligible {
            return false;
        }
        let Some(object) = row.as_object_mut() else {
            return false;
        };
        object.insert("id".to_owned(), serde_json::Value::String(id));
        true
    });
    let body = serde_json::to_vec(&value).map_err(|_| "invalid_models_response")?;
    parse_models(&body, ProviderProtocol::OpenAi)
}

/// Convert only legacy fields whose runtime behavior is represented by the
/// native inventory. Keep unsupported original records staged for later work.
fn parse_legacy_inventory(raw: &str) -> Result<Vec<DiscoveredModel>, &'static str> {
    if raw.len() > MAX_BODY {
        return Err("legacy_inventory_unsupported");
    }
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(raw).map_err(|_| "legacy_inventory_unsupported")?;
    if rows.len() > MAX_MODELS {
        return Err("legacy_inventory_unsupported");
    }
    let mut ids = HashSet::new();
    for row in &rows {
        let object = row.as_object().ok_or("legacy_inventory_unsupported")?;
        if object.keys().any(|key| {
            !matches!(
                key.as_str(),
                "id" | "name"
                    | "source"
                    | "nativeModelId"
                    | "apiFormat"
                    | "inputTokenLimit"
                    | "contextWindow"
                    | "outputTokenLimit"
                    | "supportsThinking"
                    | "supportedThinkingEfforts"
                    | "supportsTools"
                    | "supportsVision"
                    | "supportedInputTypes"
                    | "modelType"
                    | "supportedEndpoints"
            )
        }) {
            return Err("legacy_inventory_unsupported");
        }
        let id = object
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| model_aliases::valid_model_name(id))
            .ok_or("legacy_inventory_unsupported")?;
        if !ids.insert(id.to_owned()) {
            return Err("legacy_inventory_unsupported");
        }
        if object
            .get("nativeModelId")
            .is_some_and(|value| !value.is_null() && value.as_str() != Some(id))
            || object.get("source").is_some_and(|value| {
                !value.is_null()
                    && !matches!(value.as_str(), Some("imported" | "api-sync" | "auto-sync"))
            })
            || object
                .get("apiFormat")
                .is_some_and(|value| !value.is_null() && value.as_str() != Some("chat-completions"))
        {
            return Err("legacy_inventory_unsupported");
        }
        if object.get("name").is_some_and(|value| {
            !value.is_null()
                && value
                    .as_str()
                    .is_none_or(|name| name.len() > 512 || name.chars().any(char::is_control))
        }) {
            return Err("legacy_inventory_unsupported");
        }
        for name in ["inputTokenLimit", "contextWindow", "outputTokenLimit"] {
            if object.get(name).is_some_and(|value| {
                !value.is_null()
                    && value
                        .as_u64()
                        .is_none_or(|value| !(1..=1_000_000_000).contains(&value))
            }) {
                return Err("legacy_inventory_unsupported");
            }
        }
        for name in ["supportsThinking", "supportsTools", "supportsVision"] {
            if object
                .get(name)
                .is_some_and(|value| !value.is_null() && value.as_bool().is_none())
            {
                return Err("legacy_inventory_unsupported");
            }
        }
        if let Some(raw) = object
            .get("supportedThinkingEfforts")
            .filter(|raw| !raw.is_null())
        {
            let tiers = serde_json::from_value::<Vec<String>>(raw.clone())
                .map_err(|_| "legacy_inventory_unsupported")?;
            if !catalog_effort::valid_tiers(&tiers) {
                return Err("legacy_inventory_unsupported");
            }
        }
        // Refuse capability flags that the native inventory cannot preserve.
        if let Some(vision) = object
            .get("supportsVision")
            .and_then(serde_json::Value::as_bool)
        {
            let inputs = modalities(object.get("supportedInputTypes"));
            if inputs
                .as_ref()
                .is_some_and(|values| values.iter().any(|value| value == "image") != vision)
                || (!vision && inputs.is_none())
            {
                return Err("legacy_inventory_unsupported");
            }
        }
        if object
            .get("modelType")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|kind| kind != "chat")
            && endpoints(object.get("supportedEndpoints")).is_some_and(|values| {
                values.iter().any(|value| {
                    matches!(
                        value.as_str(),
                        "chat" | "chat-completions" | "chat/completions" | "messages" | "responses"
                    )
                })
            })
        {
            return Err("legacy_inventory_unsupported");
        }
        if object.get("modelType").is_some_and(|value| {
            !value.is_null()
                && value.as_str().is_none_or(|kind| {
                    !matches!(kind, "chat" | "embedding" | "image" | "rerank" | "decision")
                })
        }) {
            return Err("legacy_inventory_unsupported");
        }
        for (name, parser) in [
            (
                "supportedEndpoints",
                endpoints as fn(Option<&serde_json::Value>) -> Option<Vec<String>>,
            ),
            ("supportedInputTypes", modalities),
        ] {
            if let Some(value) = object.get(name).filter(|value| !value.is_null()) {
                if !value.as_array().is_some_and(|items| items.is_empty())
                    && parser(Some(value)).is_none()
                {
                    return Err("legacy_inventory_unsupported");
                }
            }
        }
    }
    let body = serde_json::to_vec(&serde_json::json!({"data":rows}))
        .map_err(|_| "legacy_inventory_unsupported")?;
    let models = parse_models(&body, ProviderProtocol::OpenAi)
        .map_err(|_| "legacy_inventory_unsupported")?
        .models;
    let json = serde_json::to_string(&models).map_err(|_| "legacy_inventory_unsupported")?;
    if json.len() > MAX_BODY || parse_inventory(&json).is_err() {
        return Err("legacy_inventory_unsupported");
    }
    Ok(models)
}

fn failure(code: &'static str) -> Response {
    let (status, message) = match code {
        "provider_not_found" => (StatusCode::NOT_FOUND, "Provider unavailable"),
        "provider_changed" => (
            StatusCode::CONFLICT,
            "Connection or discovery settings changed; retry discovery",
        ),
        "invalid_models_path" => (
            StatusCode::BAD_REQUEST,
            "Use a models path on this provider's origin, beginning with /",
        ),
        "unsupported_connection" => (
            StatusCode::BAD_REQUEST,
            "Model discovery requires an API credential connection",
        ),
        "models_path_required" => (
            StatusCode::BAD_REQUEST,
            "Configure the models path for this connection first",
        ),
        "credential_expired" => (
            StatusCode::BAD_REQUEST,
            "The provider credential has expired",
        ),
        "legacy_unavailable" => (StatusCode::NOT_FOUND, "No staged inventory is available for this connection"),
        "legacy_inventory_unsupported" => (StatusCode::CONFLICT, "This staged inventory contains settings that still require migration"),
        "legacy_config_changed" => (StatusCode::CONFLICT, "The connection no longer matches the migrated account; refresh models from the provider"),
        "legacy_inventory_conflict" => (StatusCode::CONFLICT, "A discovery has already started or the staged inventory changed"),
        "upstream_authentication" => (
            StatusCode::BAD_GATEWAY,
            "The provider rejected the configured credential",
        ),
        "upstream_rate_limited" => (
            StatusCode::BAD_GATEWAY,
            "The provider rate-limited model discovery; retry later",
        ),
        "upstream_redirect" => (
            StatusCode::BAD_GATEWAY,
            "The provider redirected model discovery; configure the final path directly",
        ),
        "upstream_unavailable" => (
            StatusCode::BAD_GATEWAY,
            "The provider model endpoint is unavailable",
        ),
        "invalid_models_response" => (
            StatusCode::BAD_GATEWAY,
            "The provider returned an invalid model list",
        ),
        "response_too_large" | "too_many_models" => (
            StatusCode::BAD_GATEWAY,
            "The provider model list exceeds the discovery limit",
        ),
        "pagination_loop" | "too_many_pages" => (
            StatusCode::BAD_GATEWAY,
            "The provider returned incomplete or cyclic model pagination",
        ),
        "timeout" => (
            StatusCode::GATEWAY_TIMEOUT,
            "Provider model discovery timed out",
        ),
        "busy" => (
            StatusCode::TOO_MANY_REQUESTS,
            "Model discovery is busy; retry shortly",
        ),
        "connection_leased" => (
            StatusCode::CONFLICT,
            "Model discovery deferred for managed connection",
        ),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Provider discovery configuration unavailable",
        ),
    };
    let mut response = api_error(status, message);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

impl ControlPlane {
    async fn discovery_provider(
        &self,
        id: &str,
        tenant: Option<&str>,
    ) -> Result<StoredProvider, &'static str> {
        validate_id(id).map_err(|_| "provider_not_found")?;
        let provider = self
            .0
            .database
            .providers()
            .await?
            .into_iter()
            .find(|p| p.id == id && tenant.is_none_or(|t| t == p.tenant_id))
            .ok_or("provider_not_found")?;
        let oauth = self
            .0
            .database
            .provider_oauth()
            .await?
            .into_iter()
            .find(|row| row.provider_id == id);
        if let Some(oauth) = oauth {
            if oauth.oauth_provider != provider.provider {
                return Err("unsupported_connection");
            }
            let url = reqwest::Url::parse(&provider.upstream_url)
                .map_err(|_| "unsupported_connection")?;
            let (host, upstream_path, _) =
                oauth_discovery_endpoint(&provider.provider).ok_or("unsupported_connection")?;
            let supported = provider.node_id.is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path() == upstream_path
                && ((url.scheme() == "https"
                    && url.host_str() == Some(host)
                    && url.port_or_known_default() == Some(443))
                    || (self.0.allow_private
                        && url.scheme() == "http"
                        && url
                            .host_str()
                            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
                            .is_some_and(|ip| ip.is_loopback())));
            if !supported {
                return Err("unsupported_connection");
            }
        }
        Ok(provider)
    }

    async fn discovery_view(
        &self,
        provider: &StoredProvider,
    ) -> Result<DiscoveryView, &'static str> {
        let entry = self.0.database.provider_discovery(&provider.id).await?;
        let models_path = entry.as_ref().map(|value| value.models_path.clone());
        let inherited_path = if let Some(id) = provider.node_id.as_deref() {
            Some(super::provider_nodes::models_path(
                &self.provider_node(id, &provider.tenant_id).await?,
            )?)
        } else {
            None
        };
        let effective_models_path = models_path.clone().or(inherited_path).or_else(|| {
            if provider.protocol == "gemini" {
                reqwest::Url::parse(&provider.upstream_url)
                    .ok()
                    .map(|url| url.path().to_owned())
            } else {
                default_path(&provider.upstream_url)
            }
        });
        if let Some(path) = &effective_models_path {
            models_url(&provider.upstream_url, path)?;
        }
        let mut legacy_inventory_available = false;
        let mut legacy_inventory_unverified = false;
        if provider.enabled && self.0.database.is_sqlite().await {
            legacy_inventory_unverified = self
                .0
                .database
                .synced_models(
                    &provider.id,
                    &provider.tenant_id,
                    unix_time_ms()?,
                    SYNCED_MODEL_MAX_AGE_MS,
                )
                .await?
                .is_some_and(|snapshot| !snapshot.source_verified);
            let pool = self.0.database.sql_pool().ok_or("legacy_unavailable")?;
            let tables: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('redrouter_legacy_provider_records','redrouter_legacy_provider_migration','redrouter_legacy_synced_model_records')")
                .fetch_one(pool).await.map_err(|_| "cannot inspect staged inventory")?;
            let fixed_oauth = oauth_discovery_endpoint(&provider.provider).is_some()
                && self
                    .0
                    .database
                    .provider_oauth()
                    .await?
                    .iter()
                    .any(|row| row.provider_id == provider.id);
            if tables == 3 && !fixed_oauth {
                let suffix = format!(":{}", provider.id);
                let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_legacy_provider_records r JOIN redrouter_legacy_provider_migration g ON g.provider_id=r.provider_id JOIN redrouter_legacy_synced_model_records m ON 1=1 WHERE r.provider_id=$1 AND substr(m.legacy_key,-length($2))=$2 AND m.value IS NOT NULL AND NOT EXISTS (SELECT 1 FROM redrouter_synced_models s WHERE s.provider_id=$1)")
                    .bind(&provider.id).bind(&suffix).fetch_one(pool).await.map_err(|_| "cannot inspect staged inventory")?;
                legacy_inventory_available = count > 0;
            }
        }
        Ok(DiscoveryView {
            models_path,
            effective_models_path,
            revision: entry.map(|value| value.revision.to_string()),
            legacy_inventory_available,
            legacy_inventory_unverified,
        })
    }

    async fn adopt_legacy_models(
        &self,
        id: &str,
        tenant: Option<&str>,
        actor: &str,
    ) -> Result<usize, &'static str> {
        if !self.0.database.is_sqlite().await {
            return Err("legacy_unavailable");
        }
        let provider = self.discovery_provider(id, tenant).await?;
        if oauth_discovery_endpoint(&provider.provider).is_some()
            && self
                .0
                .database
                .provider_oauth()
                .await?
                .iter()
                .any(|row| row.provider_id == id)
        {
            return Err("legacy_inventory_unsupported");
        }
        if !provider.enabled {
            return Err("legacy_config_changed");
        }
        let binding = self
            .0
            .database
            .current_synced_binding(id, &provider.tenant_id)
            .await?
            .ok_or("legacy_config_changed")?;
        if binding.provider_revision != provider.updated_at
            || binding.discovery_revision != 0
            || binding.headers_revision != 0
        {
            return Err("legacy_config_changed");
        }
        let pool = self.0.database.sql_pool().ok_or("legacy_unavailable")?;
        let tables: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('redrouter_legacy_provider_records','redrouter_legacy_provider_migration','redrouter_legacy_synced_model_records')")
            .fetch_one(pool).await.map_err(|_| "legacy_unavailable")?;
        if tables != 3 {
            return Err("legacy_unavailable");
        }
        let ciphertext: String = sqlx::query_scalar("SELECT r.encrypted_record FROM redrouter_legacy_provider_records r JOIN redrouter_legacy_provider_migration m ON m.provider_id=r.provider_id WHERE r.provider_id=$1")
            .bind(id).fetch_optional(pool).await.map_err(|_| "legacy_unavailable")?.ok_or("legacy_unavailable")?;
        let plaintext = decrypt_async(
            &ciphertext,
            &format!("legacy-provider-stage:{id}"),
            self.0.encryption_key.as_str(),
        )
        .await?;
        let record: LegacyAccount<'_> =
            serde_json::from_str(&plaintext).map_err(|_| "legacy_unavailable")?;
        if record.id != id
            || record.tenant_id.as_deref() != Some(provider.tenant_id.as_str())
            || record.auth_type != "apikey"
        {
            return Err("legacy_config_changed");
        }
        let original_provider = record.provider.to_string();
        if original_provider.is_empty() {
            return Err("legacy_unavailable");
        }
        if let Some(node_id) = provider.node_id.as_deref() {
            let node = self
                .provider_node(node_id, &provider.tenant_id)
                .await
                .map_err(|_| "legacy_config_changed")?;
            if (node_id != original_provider
                && crate::legacy_providers::legacy_node_type(node_id) != original_provider)
                || node.revision != 1
                || node.prefix != provider.provider
                || node.upstream_url != provider.upstream_url
            {
                return Err("legacy_config_changed");
            }
        } else {
            let canonical = crate::model_permissions::legacy_provider_id(&original_provider)
                .unwrap_or(&original_provider);
            if canonical != provider.provider
                || crate::product_provider::chat_url(canonical)
                    != Some(provider.upstream_url.as_str())
            {
                return Err("legacy_config_changed");
            }
        }
        let original_secret = Zeroizing::new(
            record
                .api_key
                .filter(|value| !value.is_empty())
                .ok_or("legacy_config_changed")?
                .into_owned(),
        );
        let original = super::credential_crypto::decrypt_legacy_product_async(
            &original_secret,
            self.0.encryption_key.as_str(),
        )
        .await
        .map_err(|_| "legacy_config_changed")?;
        let current = decrypt_async(
            &provider.credential_ciphertext,
            id,
            self.0.encryption_key.as_str(),
        )
        .await?;
        if !bool::from(original.as_bytes().ct_eq(current.as_bytes())) {
            return Err("legacy_config_changed");
        }
        let staged_key = format!("{original_provider}:{id}");
        let raw: Option<String> = sqlx::query_scalar::<_, Option<String>>(
            "SELECT value FROM redrouter_legacy_synced_model_records WHERE legacy_key=$1",
        )
        .bind(&staged_key)
        .fetch_optional(pool)
        .await
        .map_err(|_| "legacy_unavailable")?
        .flatten();
        let raw = raw.ok_or("legacy_unavailable")?;
        let models = parse_legacy_inventory(&raw)?;
        let json = serde_json::to_string(&models).map_err(|_| "legacy_inventory_unsupported")?;
        let _mutation = self.0.mutation.lock().await;
        let adopted = self
            .0
            .database
            .adopt_legacy_inventory(crate::storage::LegacyInventoryAdoption {
                provider_id: id,
                tenant_id: &provider.tenant_id,
                provider_name: &provider.provider,
                binding: &binding,
                staged_key: &staged_key,
                staged_value: &raw,
                staged_provider_ciphertext: &ciphertext,
                models_json: &json,
                observed_at_unix_ms: unix_time_ms()?,
            })
            .await?;
        if !adopted {
            return Err("legacy_inventory_conflict");
        }
        if let Err(error) = self.refresh_synced_model_pools().await {
            *self.0.routes.write().await = RouteSnapshot::Unavailable;
            return Err(error);
        }
        self.record_audit_event(
            AuditContext {
                action: "provider.discovery.adopt_legacy",
                actor,
                target: id,
                tenant_id: &provider.tenant_id,
                resource_type: "provider",
            },
            Option::<&serde_json::Value>::None,
            Some(&serde_json::json!({"models":models.len(),"age_known":false})),
        )
        .await;
        Ok(models.len())
    }

    /// Refresh one provider record's model inventory (legacy model auto-sync).
    pub(crate) async fn sync_provider_models(
        &self,
        id: &str,
        tenant: Option<&str>,
    ) -> Result<usize, &'static str> {
        self.discover_models(id, tenant)
            .await
            .map(|models| models.len())
    }

    async fn discover_models(
        &self,
        id: &str,
        tenant: Option<&str>,
    ) -> Result<Vec<DiscoveredModel>, &'static str> {
        // Legacy `isConnectionUnavailableToAuxiliaryActivity`: an account an
        // exclusive session lease holds is not probed (nor auto-synced).
        if self.leased_connections().await?.contains(id) {
            return Err("connection_leased");
        }
        // Collect one local configuration snapshot, then release management writes before network I/O.
        let (provider, auth, headers, target, ticket, copilot) = {
            let _mutation = self.0.mutation.lock().await;
            let provider = self.discovery_provider(id, tenant).await?;
            let fixed_path = oauth_discovery_endpoint(&provider.provider).map(|(_, _, path)| path);
            let oauth = fixed_path.is_some()
                && self
                    .0
                    .database
                    .provider_oauth()
                    .await?
                    .iter()
                    .any(|row| row.provider_id == id);
            let copilot = oauth && provider.provider == "github";
            let ticket = if provider.enabled && self.0.database.supports_coordinated_refresh() {
                let ticket = self
                    .0
                    .database
                    .begin_synced_model_probe(&provider.id, &provider.tenant_id)
                    .await?
                    .ok_or("provider_changed")?;
                if ticket.binding.provider_revision != provider.updated_at {
                    return Err("provider_changed");
                }
                Some(ticket)
            } else {
                None
            };
            let config = self.discovery_view(&provider).await?;
            let path = config.effective_models_path.ok_or("models_path_required")?;
            if oauth && Some(path.as_str()) != fixed_path {
                return Err("unsupported_connection");
            }
            let target = models_url(&provider.upstream_url, &path)?;
            let auth = self
                .auth_settings()
                .await?
                .remove(&(provider.id.clone(), provider.updated_at))
                .unwrap_or_else(|| default_provider_auth(&provider));
            if auth.expires_at_unix > 0
                && auth.expires_at_unix <= i64::try_from(unix_time_seconds()?).unwrap_or(i64::MAX)
            {
                return Err("credential_expired");
            }
            let headers = self.request_headers(&provider).await?;
            (provider, auth, headers, target, ticket, copilot)
        };
        // Scrypt can wait behind other credential operations. Do not hold the
        // management lock while waiting; revalidate the captured generation
        // before using the decrypted credential for network I/O.
        let credential = decrypt_async(
            &provider.credential_ciphertext,
            &provider.id,
            self.0.encryption_key.as_str(),
        )
        .await?;
        if let Some(ticket) = &ticket {
            if !self.0.database.synced_model_probe_current(ticket).await? {
                return Err("provider_changed");
            }
        } else {
            // Non-SQLite and disabled-account probes do not have a durable
            // ticket; recheck their configuration after the credential wait.
            let _mutation = self.0.mutation.lock().await;
            let current = self
                .discovery_provider(id, tenant)
                .await
                .map_err(|_| "provider_changed")?;
            if current != provider {
                return Err("provider_changed");
            }
            let current_path = self
                .discovery_view(&current)
                .await?
                .effective_models_path
                .ok_or("provider_changed")?;
            let current_auth = self
                .auth_settings()
                .await?
                .remove(&(current.id.clone(), current.updated_at))
                .unwrap_or_else(|| default_provider_auth(&current));
            if models_url(&current.upstream_url, &current_path)? != target
                || current_auth != auth
                || self.request_headers(&current).await? != headers
            {
                return Err("provider_changed");
            }
        }
        if auth.expires_at_unix > 0
            && auth.expires_at_unix <= i64::try_from(unix_time_seconds()?).unwrap_or(i64::MAX)
        {
            return Err("credential_expired");
        }
        // Reuse DNS pinning, private-address policy, auth resolution and redirect prohibition.
        let live = ProxyState::live_provider(
            &provider.upstream_url,
            credential.as_str(),
            self.0.allow_private,
            ProviderAuthScheme::parse(&auth.auth_scheme)?,
            auth.expires_at_unix,
            &provider.protocol,
            provider.node_id.is_some(),
        )
        .await?;
        // Legacy /api/providers/[id]/models runs inside the connection's
        // proxy context: the listing goes through the registry proxy the
        // account resolves to, and an account whose pools are all dead fails.
        let proxied = match self
            .account_proxy(&provider.id, Some(provider.provider.as_str()))
            .await
        {
            crate::control_plane::proxy_registry::AccountProxy::Direct => None,
            crate::control_plane::proxy_registry::AccountProxy::Via(proxied, _) => {
                Some(proxied.client)
            }
            crate::control_plane::proxy_registry::AccountProxy::Blocked => {
                return Err("upstream_unavailable")
            }
        };
        let client = proxied.as_ref().unwrap_or(&live.client);
        let mut request = client
            .get(target)
            .timeout(Duration::from_secs(15))
            .header(header::ACCEPT, "application/json");
        request = match live.auth_scheme {
            ProviderAuthScheme::Bearer => {
                request.header(header::AUTHORIZATION, live.provider_key.clone())
            }
            ProviderAuthScheme::XApiKey => request.header("x-api-key", live.provider_key.clone()),
            ProviderAuthScheme::XGoogApiKey => {
                request.header("x-goog-api-key", live.provider_key.clone())
            }
            // Legacy Vertex Express: the key travels as the `key` query parameter.
            ProviderAuthScheme::QueryKey => {
                request.query(&[("key", live.provider_key.to_str().unwrap_or_default())])
            }
            ProviderAuthScheme::None => request,
            ProviderAuthScheme::Auto => return Err("unsupported_connection"),
        };
        if live.protocol == ProviderProtocol::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if copilot {
            request =
                crate::github_copilot_headers(request, Some("github"), Some(provider.id.as_str()));
        }
        let template = request
            .headers(headers)
            .build()
            .map_err(|_| "upstream_unavailable")?;
        let original = template.url().clone();
        let mut page_url = original.clone();
        let mut seen = HashSet::new();
        let mut all_models = BTreeMap::new();
        let mut total_bytes = 0usize;
        let mut complete = false;
        for _ in 0..20 {
            let mut request = template.try_clone().ok_or("upstream_unavailable")?;
            *request.url_mut() = page_url;
            let response = client.execute(request).await.map_err(|error| {
                if error.is_timeout() {
                    "timeout"
                } else {
                    "upstream_unavailable"
                }
            })?;
            match response.status().as_u16() {
                200..=299 => (),
                300..=399 => return Err("upstream_redirect"),
                401 | 403 => return Err("upstream_authentication"),
                429 => return Err("upstream_rate_limited"),
                _ => return Err("upstream_unavailable"),
            }
            if response
                .content_length()
                .is_some_and(|length| length > MAX_BODY.saturating_sub(total_bytes) as u64)
            {
                return Err("response_too_large");
            }
            let mut stream = response.bytes_stream();
            let mut body = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|error| {
                    if error.is_timeout() {
                        "timeout"
                    } else {
                        "upstream_unavailable"
                    }
                })?;
                total_bytes = total_bytes.saturating_add(chunk.len());
                if total_bytes > MAX_BODY {
                    return Err("response_too_large");
                }
                body.extend_from_slice(&chunk);
            }
            let page = if copilot {
                parse_copilot_models(&body)?
            } else {
                parse_models(&body, live.protocol)?
            };
            for model in page.models {
                all_models.entry(model.id.clone()).or_insert(model);
            }
            if all_models.len() > MAX_MODELS {
                return Err("too_many_models");
            }
            let Some((parameter, token)) = page.next else {
                complete = true;
                break;
            };
            if !seen.insert((parameter, token.clone())) {
                return Err("pagination_loop");
            }
            // Cursors become encoded query values on the original pinned origin, never URLs.
            page_url = original.clone();
            let mut query: Vec<(String, String)> = original
                .query_pairs()
                .filter(|(name, _)| name != parameter)
                .map(|(name, value)| (name.into_owned(), value.into_owned()))
                .collect();
            query.push((parameter.to_owned(), token));
            page_url.set_query(None);
            page_url.query_pairs_mut().extend_pairs(query);
        }
        if !complete {
            return Err("too_many_pages");
        }
        let models: Vec<_> = all_models.into_values().collect();
        if copilot && models.is_empty() {
            return Err("upstream_unavailable");
        }
        if let Some(ticket) = &ticket {
            let json = serde_json::to_string(&models).map_err(|_| "invalid_models_response")?;
            if json.len() > MAX_BODY {
                return Err("response_too_large");
            }
            if !self
                .0
                .database
                .publish_synced_models(ticket, &json, unix_time_ms()?)
                .await?
            {
                return Err("provider_changed");
            }
            let _mutation = self.0.mutation.lock().await;
            if !self.0.database.synced_model_probe_current(ticket).await? {
                return Err("provider_changed");
            }
            if let Err(error) = self.refresh_synced_model_pools().await {
                *self.0.routes.write().await = RouteSnapshot::Unavailable;
                return Err(error);
            }
            // Legacy importManagedModels: managed aliases follow the inventory.
            let inventory: Vec<managed_model_aliases::InventoryModel<'_>> = models
                .iter()
                .map(|model| managed_model_aliases::InventoryModel {
                    id: &model.id,
                    model_type: model.model_type.as_deref(),
                    supported_endpoints: model.supported_endpoints.as_deref(),
                })
                .collect();
            self.sync_managed_aliases_locked(&provider, &inventory)
                .await?;
        }
        Ok(models)
    }
}

pub async fn get_config(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return failure("unavailable");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let result = async {
        let provider = control
            .discovery_provider(&id, scope.tenant_id.as_deref())
            .await?;
        control.discovery_view(&provider).await
    }
    .await;
    match result {
        Ok(view) => ([(header::CACHE_CONTROL, "no-store")], Json(view)).into_response(),
        Err(error) => failure(error),
    }
}

pub async fn put_config(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<DiscoveryInput>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return failure("unavailable");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let result = async {
        let _mutation = control.0.mutation.lock().await;
        let provider = control
            .discovery_provider(&id, scope.tenant_id.as_deref())
            .await?;
        let before = control.discovery_view(&provider).await?;
        if oauth_discovery_endpoint(&provider.provider).is_some()
            && control
                .0
                .database
                .provider_oauth()
                .await?
                .iter()
                .any(|row| row.provider_id == id)
            && input.models_path.as_deref().is_some_and(|path| {
                Some(path) != oauth_discovery_endpoint(&provider.provider).map(|(_, _, path)| path)
            })
        {
            return Err("unsupported_connection");
        }
        if let Some(path) = input.models_path {
            models_url(&provider.upstream_url, &path)?;
            control
                .0
                .database
                .upsert_provider_discovery(&StoredProviderDiscovery {
                    provider_id: id.clone(),
                    models_path: path,
                    revision: revision()?,
                })
                .await?;
        } else {
            control.0.database.delete_provider_discovery(&id).await?;
        }
        if let Err(error) = control.refresh_synced_model_pools().await {
            *control.0.routes.write().await = RouteSnapshot::Unavailable;
            return Err(error);
        }
        let after = control.discovery_view(&provider).await?;
        control
            .record_audit_event(
                AuditContext {
                    action: "provider.discovery.update",
                    actor: &scope.actor,
                    target: &id,
                    tenant_id: &provider.tenant_id,
                    resource_type: "provider",
                },
                Some(&before),
                Some(&after),
            )
            .await;
        Ok(after)
    }
    .await;
    match result {
        Ok(view) => ([(header::CACHE_CONTROL, "no-store")], Json(view)).into_response(),
        Err(error) => failure(error),
    }
}

pub async fn discover(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return failure("unavailable");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let Ok(_permit) = PROBES.try_acquire() else {
        return failure("busy");
    };
    match tokio::time::timeout(
        Duration::from_secs(120),
        control.discover_models(&id, scope.tenant_id.as_deref()),
    )
    .await
    {
        Ok(Ok(models)) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({"provider_id":id,"models":models})),
        )
            .into_response(),
        Ok(Err(error)) => failure(error),
        Err(_) => failure("timeout"),
    }
}

pub async fn adopt_legacy(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return failure("unavailable");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let Ok(_permit) = PROBES.try_acquire() else {
        return failure("busy");
    };
    match tokio::time::timeout(
        Duration::from_secs(120),
        control.adopt_legacy_models(&id, scope.tenant_id.as_deref(), &scope.actor),
    )
    .await
    {
        Ok(Ok(count)) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({"provider_id":id,"adopted_models":count,"age_known":false})),
        )
            .into_response(),
        Ok(Err(error)) => failure(error),
        Err(_) => failure("timeout"),
    }
}

// ---------------------------------------------------------------------------
// Credential health sweep (legacy `credentialHealth/scheduler.ts` over the
// sweep path of `testSingleConnection`).

impl ControlPlane {
    /// One sweep probe of an account. API-key accounts list their models (an
    /// OpenRouter key reads `/auth/key`, since its model list is public);
    /// Claude checks the token lifetime and Codex sends an empty Responses
    /// request, as the legacy OAuth test config does, and Antigravity reads
    /// its quota RPC. Accounts without a native probe (Cloudflare Workers AI,
    /// other OAuth and upstreams without a model listing) are unsupported.
    async fn probe_credential(
        &self,
        provider: &StoredProvider,
        oauth: Option<&crate::storage::StoredProviderOAuth>,
    ) -> crate::credential_health::Probe {
        use crate::credential_health::{self as health, Probe};
        let Ok(auth) = self.auth_settings().await.map(|mut settings| {
            settings
                .remove(&(provider.id.clone(), provider.updated_at))
                .unwrap_or_else(|| default_provider_auth(provider))
        }) else {
            return Probe::Skipped;
        };
        let Ok(now) = unix_time_seconds().map(|now| i64::try_from(now).unwrap_or(i64::MAX)) else {
            return Probe::Skipped;
        };
        let oauth_provider = oauth.map(|oauth| oauth.oauth_provider.as_str());
        if oauth_provider == Some("claude") {
            // The account holds a refresh token, which the daemon rotates.
            return health::expiry_probe(auth.expires_at_unix, now, true);
        }
        if oauth.is_none() && auth.expires_at_unix > 0 && auth.expires_at_unix <= now {
            return health::expiry_probe(auth.expires_at_unix, now, false);
        }
        if oauth_provider == Some("agy") {
            // An expired token is the OAuth refresh sync's to renew.
            if auth.expires_at_unix > 0 && auth.expires_at_unix <= now {
                return Probe::Skipped;
            }
            let Ok(token) = decrypt_async(
                &provider.credential_ciphertext,
                &provider.id,
                self.0.encryption_key.as_str(),
            )
            .await
            else {
                return Probe::Skipped;
            };
            let Ok(project) = self.agy_quota_project_id(provider).await else {
                return Probe::Skipped;
            };
            return health::agy_quota_probe(
                self.fetch_agy_quota_value(
                    &self.0.oauth_refresh_client,
                    &self.0.oauth_refresh.agy_quota_endpoints,
                    token.as_str(),
                    &project,
                )
                .await
                .map(|_| ()),
            );
        }
        let (target, codex) = match oauth_provider {
            Some("codex") => match reqwest::Url::parse(&provider.upstream_url) {
                Ok(url) => (url, true),
                Err(_) => return Probe::Skipped,
            },
            Some(_) => return Probe::Unsupported,
            None if matches!(provider.provider.as_str(), "cloudflare-ai" | "cloudflare") => {
                return Probe::Unsupported;
            }
            None => {
                let Ok(view) = self.discovery_view(provider).await else {
                    return Probe::Skipped;
                };
                let Some(path) = view.effective_models_path else {
                    return Probe::Unsupported;
                };
                let path = if provider.provider == "openrouter" {
                    match path.strip_suffix("/models") {
                        Some(base) => format!("{base}/auth/key"),
                        None => path,
                    }
                } else {
                    path
                };
                match models_url(&provider.upstream_url, &path) {
                    Ok(url) => (url, false),
                    Err(_) => return Probe::Skipped,
                }
            }
        };
        let Ok(credential) = decrypt_async(
            &provider.credential_ciphertext,
            &provider.id,
            self.0.encryption_key.as_str(),
        )
        .await
        else {
            return Probe::Skipped;
        };
        let Ok(scheme) = ProviderAuthScheme::parse(&auth.auth_scheme) else {
            return Probe::Skipped;
        };
        let Ok(live) = ProxyState::live_provider(
            &provider.upstream_url,
            credential.as_str(),
            self.0.allow_private,
            scheme,
            auth.expires_at_unix,
            &provider.protocol,
            provider.node_id.is_some(),
        )
        .await
        else {
            return Probe::Skipped;
        };
        let Ok(headers) = self.request_headers(provider).await else {
            return Probe::Skipped;
        };
        let mut request = if codex {
            live.client
                .post(target)
                .timeout(Duration::from_millis(health::OAUTH_TIMEOUT_MS))
                .header(header::CONTENT_TYPE, "application/json")
                .header("originator", "codex-cli")
                .header(header::USER_AGENT, "codex-cli/1.0.18 (macOS; arm64)")
                .body(r#"{"model":"gpt-5.5","input":[],"stream":false,"store":false}"#)
        } else {
            live.client
                .get(target)
                .timeout(Duration::from_millis(health::READ_TIMEOUT_MS))
                .header(header::ACCEPT, "application/json")
        };
        request = match live.auth_scheme {
            ProviderAuthScheme::Bearer => {
                request.header(header::AUTHORIZATION, live.provider_key.clone())
            }
            ProviderAuthScheme::XApiKey => request.header("x-api-key", live.provider_key.clone()),
            ProviderAuthScheme::XGoogApiKey => {
                request.header("x-goog-api-key", live.provider_key.clone())
            }
            // Legacy Vertex Express: the key travels as the `key` query parameter.
            ProviderAuthScheme::QueryKey => {
                request.query(&[("key", live.provider_key.to_str().unwrap_or_default())])
            }
            ProviderAuthScheme::None => request,
            ProviderAuthScheme::Auto => return Probe::Skipped,
        };
        if live.protocol == ProviderProtocol::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
        }
        let response = match request.headers(headers).send().await {
            Ok(response) => response,
            Err(error) => return health::network_failure(error.is_timeout()),
        };
        let status = response.status().as_u16();
        if codex {
            let body = read_bounded_response(response, 16 * 1024)
                .await
                .map(|body| String::from_utf8_lossy(&body).into_owned())
                .unwrap_or_default();
            health::codex_probe(status, &body)
        } else {
            health::models_probe(status)
        }
    }

    /// Whether a combo should skip this account: its last health check
    /// failed within the cache window (legacy `isCredentialHealthy === false`).
    pub(crate) fn credential_known_bad(&self, provider_id: &str) -> bool {
        let Ok(now) = unix_time_ms().map(|now| u64::try_from(now).unwrap_or_default()) else {
            return false;
        };
        self.0
            .credential_health
            .lock()
            .is_ok_and(|state| state.healthy(provider_id, now) == Some(false))
    }

    /// One sweep over the enabled accounts that are due (legacy `sweep`), five
    /// at a time. Returns how many were probed, or `None` when a sweep is
    /// already running.
    pub(crate) async fn run_credential_health_sweep(&self) -> Option<usize> {
        use crate::credential_health as health;
        let _sweep = self.0.credential_sweep.try_lock().ok()?;
        let Some(interval_ms) = self.credential_health_interval_ms().await else {
            // The operator turned the sweep off.
            return Some(0);
        };
        let (Ok(providers), Ok(oauth)) = (
            self.0.database.providers().await,
            self.0.database.provider_oauth().await,
        ) else {
            return Some(0);
        };
        // Legacy `testSingleConnection`: an account an exclusive session
        // lease holds is skipped, not probed.
        let Ok(leased) = self.leased_connections().await else {
            return Some(0);
        };
        let now = || unix_time_ms().map_or(0, |now| u64::try_from(now).unwrap_or_default());
        let live: HashSet<String> = providers
            .iter()
            .map(|provider| provider.id.clone())
            .collect();
        let due: Vec<&StoredProvider> = {
            let Ok(mut state) = self.0.credential_health.lock() else {
                return Some(0);
            };
            state.retain(&live);
            let at = now();
            providers
                .iter()
                .filter(|provider| {
                    provider.enabled
                        && provider.health_check_interval_minutes != Some(0)
                        && state.due(&provider.id, at)
                })
                .collect()
        };
        let mut probed = 0;
        for batch in due.chunks(health::CONCURRENCY) {
            let results = futures_util::future::join_all(batch.iter().map(|provider| async {
                let started = now();
                let probe = if leased.contains(&provider.id) {
                    health::Probe::Skipped
                } else {
                    self.probe_credential(
                        provider,
                        oauth.iter().find(|row| row.provider_id == provider.id),
                    )
                    .await
                };
                (*provider, probe, started, now().saturating_sub(started))
            }))
            .await;
            for (provider, probe, started, latency) in results {
                let failed = self.0.credential_health.lock().is_ok_and(|mut state| {
                    state.record(
                        &provider.id,
                        &provider.provider,
                        &probe,
                        started,
                        latency,
                        health::account_interval_ms(
                            provider.health_check_interval_minutes,
                            interval_ms,
                        ),
                    )
                });
                if !matches!(probe, health::Probe::Skipped | health::Probe::Unsupported) {
                    probed += 1;
                }
                if failed {
                    let status = match probe {
                        health::Probe::Invalid {
                            status: Some(status),
                            ..
                        } => StatusCode::from_u16(status).ok(),
                        _ => None,
                    }
                    .filter(|status| status.is_client_error() || status.is_server_error())
                    .unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
                    self.cool_down_unhealthy(provider, status).await;
                }
            }
        }
        Some(probed)
    }

    /// The sweep cadence: the operator's setting (0 turns it off) over
    /// `CREDENTIAL_HEALTH_CHECK_INTERVAL` over the hourly default (legacy
    /// `resolveCredentialHealthSweepInterval`). The legacy documents 0 as
    /// off but then re-arms its timer at 0 ms; here 0 is off.
    pub(crate) async fn credential_health_interval_ms(&self) -> Option<u64> {
        match self
            .0
            .global_settings
            .read()
            .await
            .credential_health_interval_minutes()
        {
            Some(0) => None,
            Some(minutes) => Some(minutes.saturating_mul(60_000)),
            None => Some(crate::credential_health::sweep_interval_ms(
                std::env::var("CREDENTIAL_HEALTH_CHECK_INTERVAL")
                    .ok()
                    .as_deref(),
            )),
        }
    }

    /// The 30-second connection cooldown of a failed probe (legacy
    /// `rateLimitedUntil = now + 30s`). An account already cooling keeps its
    /// cooldown.
    async fn cool_down_unhealthy(&self, provider: &StoredProvider, status: StatusCode) {
        let availability = self.availability_for(&provider.id).await;
        let model = provider.default_model.as_deref().unwrap_or_default();
        if let Ok(crate::availability::AvailabilityDecision::Permit(permit)) =
            availability.try_acquire(model).await
        {
            if let Err(error) = availability
                .record_fixed_connection_cooldown(
                    permit,
                    status,
                    crate::credential_health::FAILURE_COOLDOWN_MS,
                )
                .await
            {
                eprintln!("Rust credential health cooldown failed: {error}");
            }
        }
    }

    /// Start the sweep: 30 seconds after boot, then every interval (legacy
    /// `initCredentialHealthCheck`). Off with
    /// `OMNIROUTE_DISABLE_CREDENTIAL_HEALTH_CHECK`.
    pub fn spawn_credential_health_sweep(&self) {
        use crate::credential_health as health;
        if health::disabled(
            std::env::var("OMNIROUTE_DISABLE_CREDENTIAL_HEALTH_CHECK")
                .ok()
                .as_deref(),
        ) {
            return;
        }
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(health::INITIAL_DELAY_MS)).await;
            loop {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let plane = ControlPlane(inner);
                // Read the cadence every cycle: the setting may change.
                let interval = plane.credential_health_interval_ms().await;
                if interval.is_some() {
                    plane.run_credential_health_sweep().await;
                }
                drop(plane);
                tokio::time::sleep(Duration::from_millis(
                    interval.unwrap_or(health::DEFAULT_SWEEP_INTERVAL_MS),
                ))
                .await;
            }
        });
    }

    fn credential_health_view(
        &self,
        tenant: Option<&str>,
        providers: &[StoredProvider],
    ) -> serde_json::Value {
        let now = unix_time_ms().map_or(0, |now| u64::try_from(now).unwrap_or_default());
        let rows: Vec<_> = self
            .0
            .credential_health
            .lock()
            .map(|state| state.view(now))
            .unwrap_or_default()
            .into_iter()
            .filter(|row| {
                tenant.is_none_or(|tenant| {
                    providers.iter().any(|provider| {
                        provider.id == row.health.provider_id && provider.tenant_id == tenant
                    })
                })
            })
            .collect();
        let errors = rows
            .iter()
            .filter(|row| row.health.status == "error")
            .count();
        serde_json::json!({
            "summary": {"total": rows.len(), "active": rows.len() - errors, "error": errors},
            "accounts": rows,
        })
    }
}

/// `GET /api/admin/credential-health`: the latest probe of each account
/// (legacy `getAllCredentialHealth` and its summary).
pub async fn get_credential_health(
    State(state): State<ProxyState>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let Ok(providers) = control.0.database.providers().await else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Provider storage unavailable",
        );
    };
    let mut response = Json(control.credential_health_view(scope.tenant_id.as_deref(), &providers))
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `POST /api/admin/credential-health/sweep`: run a sweep now over the
/// accounts that are due (legacy `forceSweep`). Platform admins only.
/// `GET /api/monitoring/health`. Anyone gets the readiness answer the CLI
/// and tray probe read; a platform administrator also gets the legacy
/// `credentialHealth` summary (`getCachedCredentialHealthSummary`). The rest
/// of the legacy monitoring payload is not ported.
pub async fn monitoring_health(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let mut body = serde_json::json!({"status": "ok"});
    if let Some(control) = &state.control_plane {
        if headers.contains_key(header::AUTHORIZATION)
            && control.authorized_admin_actor(&headers).await.is_some()
        {
            let now = unix_time_ms().map_or(0, |now| u64::try_from(now).unwrap_or_default());
            if let Ok(health) = control.0.credential_health.lock() {
                body["credentialHealth"] =
                    serde_json::to_value(health.summary(now)).unwrap_or_default();
            }
        }
    }
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub async fn sweep_credential_health(
    State(state): State<ProxyState>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    match control.run_credential_health_sweep().await {
        Some(probed) => Json(serde_json::json!({"probed": probed})).into_response(),
        None => api_error(
            StatusCode::CONFLICT,
            "A credential health sweep is already running",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_visibility_keeps_only_the_synced_price_verdict() {
        let models = parse_models(
            br#"{"data":[{"id":"a","pricing":{"prompt":"0","completion":0}},{"id":"b","pricing":{"input":0,"output":0,"request":1}},{"id":"c","pricing":{"secret":"redacted"}}]}"#,
            ProviderProtocol::OpenAi,
        ).unwrap().models;
        assert_eq!(models[0].catalog_free, Some(true));
        assert_eq!(models[1].catalog_free, Some(false));
        assert_eq!(models[2].catalog_free, Some(false));
        assert!(!serde_json::to_string(&models).unwrap().contains("redacted"));
    }

    #[test]
    fn copilot_discovery_filters_unavailable_and_non_chat_models() {
        let page = parse_copilot_models(br#"{"models":[{"id":"model-chat","capabilities":{"type":"chat"}},{"id":"policy-off","policy":{"state":"disabled"}},{"id":"hidden","model_picker_enabled":false},{"id":"completion","capabilities":{"type":"completion"}},{"model":" model-future ","supported_endpoints":["/v1/messages"]},{"id":"text-embedding"},{"id":"gpt-41-copilot"},{"id":"unknown-model"}]}"#).unwrap();
        let ids: Vec<_> = page.models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["model-chat", "model-future", "unknown-model"]);
        assert!(parse_copilot_models(br#"{"data":{}}"#).is_err());
    }

    #[test]
    fn legacy_inventory_rejects_untranslated_or_ambiguous_data() {
        let models = parse_legacy_inventory(
            r#"[{"id":"model-a","name":"Model A","contextWindow":32000,"supportsTools":true}]"#,
        )
        .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].context_length, Some(32000));
        assert_eq!(models[0].supports_tools, Some(true));
        let effort_model = parse_legacy_inventory(
            r#"[{"id":"reasoner","supportedThinkingEfforts":["low","high"]}]"#,
        )
        .unwrap();
        let stored = parse_inventory(&serde_json::to_string(&effort_model).unwrap()).unwrap();
        assert_eq!(
            stored["reasoner"].supported_thinking_efforts,
            Some(vec!["low".to_owned(), "high".to_owned()])
        );
        for raw in [
            r#"[{"id":"a","supportedThinkingEfforts":["high","bad/path"]}]"#,
            r#"[{"id":"a","supportedThinkingEfforts":["high",42]}]"#,
            r#"[{"id":"a"},{"id":"a"}]"#,
            r#"[{"id":"a","nativeModelId":"other"}]"#,
            r#"[{"id":"a","targetFormat":"responses"}]"#,
            r#"[{"id":"a","supportsTools":"true"}]"#,
            r#"[{"id":"a","contextWindow":0}]"#,
            r#"[{"id":"a","supportsVision":false}]"#,
            r#"[{"id":"a","supportsVision":true,"supportedInputTypes":["text"]}]"#,
            r#"[{"id":"a","modelType":"image","supportedEndpoints":["chat"]}]"#,
        ] {
            assert_eq!(
                parse_legacy_inventory(raw).unwrap_err(),
                "legacy_inventory_unsupported"
            );
        }
    }

    #[tokio::test]
    async fn legacy_inventory_adoption_is_scoped_and_never_overwrites_a_probe() {
        let database = Arc::new(
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap(),
        );
        let key = "fixture-storage-key-1234567890";
        let control = ControlPlane::new(
            database.clone(),
            "fixture-admin-key-1234567890-abcdef",
            key,
            true,
        )
        .await
        .unwrap();
        let node = crate::storage::StoredProviderNode {
            id: "legacy-node".into(),
            tenant_id: "red".into(),
            name: "Legacy".into(),
            prefix: "custom".into(),
            protocol: "openai".into(),
            base_url: "http://127.0.0.1:12345".into(),
            chat_path: "/v1/chat/completions".into(),
            upstream_url: "http://127.0.0.1:12345/v1/chat/completions".into(),
            models_path: None,
            revision: 1,
            header_config: None,
            icon_url: None,
            daily_quota_reset_timezone: None,
            daily_quota_reset_hour: None,
        };
        database.upsert_provider_node(&node, None).await.unwrap();
        let provider = StoredProvider {
            node_id: Some(node.id.clone()),
            protocol: "openai".into(),
            priority: 0,
            default_model: None,
            max_concurrent: None,
            health_check_interval_minutes: None,
            id: "account".into(),
            tenant_id: "red".into(),
            provider: "custom".into(),
            upstream_url: node.upstream_url.clone(),
            credential_ciphertext: super::super::encrypt("provider-secret", "account", key)
                .unwrap(),
            enabled: true,
            updated_at: 1,
        };
        database.upsert_provider(&provider).await.unwrap();
        let pool = database.sql_pool().unwrap();
        for statement in [
            "CREATE TABLE redrouter_legacy_provider_records(provider_id TEXT PRIMARY KEY, encrypted_record TEXT NOT NULL)",
            "CREATE TABLE redrouter_legacy_provider_migration(provider_id TEXT PRIMARY KEY, source_enabled BIGINT NOT NULL)",
            "CREATE TABLE redrouter_legacy_synced_model_records(legacy_key TEXT PRIMARY KEY, value TEXT)",
            "INSERT INTO redrouter_legacy_provider_migration VALUES ('account',1)",
            "INSERT INTO redrouter_control_model_activation_defaults VALUES ('red','custom',1)",
        ] { sqlx::query(statement).execute(pool).await.unwrap(); }
        let staged = r#"{"id":"account","tenant_id":"red","provider":"legacy-node","auth_type":"apikey","api_key":"provider-secret"}"#;
        let ciphertext =
            super::super::encrypt(staged, "legacy-provider-stage:account", key).unwrap();
        sqlx::query("INSERT INTO redrouter_legacy_provider_records VALUES ('account',$1)")
            .bind(&ciphertext)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO redrouter_legacy_synced_model_records VALUES ('legacy-node:account',$1)",
        )
        .bind(r#"[{"id":"model-a","contextWindow":32000}]"#)
        .execute(pool)
        .await
        .unwrap();
        control.sync_provider_snapshot().await.unwrap();
        assert_eq!(
            control
                .adopt_legacy_models("account", Some("other"), "test")
                .await
                .unwrap_err(),
            "provider_not_found"
        );
        assert!(
            control
                .discovery_view(&provider)
                .await
                .unwrap()
                .legacy_inventory_available
        );
        assert_eq!(
            control
                .adopt_legacy_models("account", Some("red"), "test")
                .await
                .unwrap(),
            1
        );
        let saved = database
            .synced_models("account", "red", unix_time_ms().unwrap(), 60_000)
            .await
            .unwrap()
            .unwrap();
        assert!(saved.models_json.contains("model-a"));
        assert!(
            control
                .discovery_view(&provider)
                .await
                .unwrap()
                .legacy_inventory_unverified
        );
        assert!(
            !saved.source_verified,
            "restoration must not pretend a live discovery occurred"
        );
        assert!(!saved.models_json.contains("provider-secret"));
        database
            .begin_synced_model_probe("account", "red")
            .await
            .unwrap()
            .unwrap();
        let pending = database
            .synced_models("account", "red", unix_time_ms().unwrap(), 60_000)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !pending.source_verified,
            "an unfinished probe must not verify restored data"
        );
        assert!(
            !control
                .discovery_view(&provider)
                .await
                .unwrap()
                .legacy_inventory_available
        );
        assert_eq!(
            control
                .adopt_legacy_models("account", Some("red"), "test")
                .await
                .unwrap_err(),
            "legacy_inventory_conflict"
        );
        database.delete_synced_models("account").await.unwrap();
        let altered = staged.replace("provider-secret", "different-secret");
        let altered_ciphertext =
            super::super::encrypt(&altered, "legacy-provider-stage:account", key).unwrap();
        sqlx::query("UPDATE redrouter_legacy_provider_records SET encrypted_record=$1 WHERE provider_id='account'")
            .bind(altered_ciphertext).execute(pool).await.unwrap();
        assert_eq!(
            control
                .adopt_legacy_models("account", Some("red"), "test")
                .await
                .unwrap_err(),
            "legacy_config_changed"
        );
        sqlx::query("UPDATE redrouter_legacy_provider_records SET encrypted_record=$1 WHERE provider_id='account'")
            .bind(&ciphertext).execute(pool).await.unwrap();
        let ticket = database
            .begin_synced_model_probe("account", "red")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            control
                .adopt_legacy_models("account", Some("red"), "test")
                .await
                .unwrap_err(),
            "legacy_inventory_conflict"
        );
        assert!(database
            .publish_synced_models(&ticket, r#"[{"id":"new-model"}]"#, unix_time_ms().unwrap())
            .await
            .unwrap());
        let saved = database
            .synced_models("account", "red", unix_time_ms().unwrap(), 60_000)
            .await
            .unwrap()
            .unwrap();
        assert!(saved.models_json.contains("new-model"));
        assert!(
            !control
                .discovery_view(&provider)
                .await
                .unwrap()
                .legacy_inventory_unverified
        );
        assert!(
            saved.source_verified,
            "a successfully published live probe verifies the origin"
        );
    }
    #[tokio::test]
    async fn inventory_refresh_reuses_clients_without_waiting_for_credential_workers() {
        let database = Arc::new(
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap(),
        );
        let key = "fixture-storage-key-1234567890";
        let control = ControlPlane::new(
            database.clone(),
            "fixture-admin-key-1234567890-abcdef",
            key,
            true,
        )
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = StoredProvider {
            node_id: None,
            protocol: "auto".into(),
            priority: 0,
            default_model: None,
            max_concurrent: None,
            health_check_interval_minutes: None,
            id: "account".into(),
            tenant_id: "red".into(),
            provider: "openai-compatible".into(),
            upstream_url: format!(
                "http://{}/v1/chat/completions",
                listener.local_addr().unwrap()
            ),
            credential_ciphertext: super::super::encrypt("fixture-secret", "account", key).unwrap(),
            enabled: true,
            updated_at: 1,
        };
        database.upsert_provider(&provider).await.unwrap();
        control.sync_provider_snapshot().await.unwrap();
        let before = {
            let routes = control.0.routes.read().await;
            let pools = match &*routes {
                RouteSnapshot::Legacy(pools) | RouteSnapshot::Current(_, pools) => pools,
                RouteSnapshot::Unavailable => panic!("routes unavailable"),
            };
            pools.values().flatten().next().unwrap().live.clone()
        };
        let ticket = database
            .begin_synced_model_probe("account", "red")
            .await
            .unwrap()
            .unwrap();
        assert!(database
            .publish_synced_models(
                &ticket,
                r#"[{"id":"private-model"}]"#,
                unix_time_ms().unwrap()
            )
            .await
            .unwrap());
        let workers = super::super::credential_crypto::reserve_workers_for_test().await;
        tokio::time::timeout(Duration::from_secs(5), control.sync_provider_snapshot())
            .await
            .expect("inventory update waited for credential workers")
            .unwrap();
        drop(workers);
        let routes = control.0.routes.read().await;
        let pools = match &*routes {
            RouteSnapshot::Legacy(pools) | RouteSnapshot::Current(_, pools) => pools,
            RouteSnapshot::Unavailable => panic!("routes unavailable"),
        };
        let account = pools.values().flatten().next().unwrap();
        assert!(Arc::ptr_eq(&before, &account.live));
        assert!(account
            .synced_models
            .as_ref()
            .unwrap()
            .models
            .contains_key("private-model"));
    }

    #[tokio::test]
    async fn waiting_for_credential_work_does_not_block_edits_or_use_stale_config() {
        let database = Arc::new(
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap(),
        );
        let key = "fixture-storage-key-1234567890";
        let control = ControlPlane::new(
            database.clone(),
            "fixture-admin-key-1234567890-abcdef",
            key,
            true,
        )
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut provider = StoredProvider {
            node_id: None,
            protocol: "auto".into(),
            priority: 0,
            default_model: None,
            max_concurrent: None,
            health_check_interval_minutes: None,
            id: "account".into(),
            tenant_id: "red".into(),
            provider: "openai-compatible".into(),
            upstream_url: format!(
                "http://{}/v1/chat/completions",
                listener.local_addr().unwrap()
            ),
            credential_ciphertext: super::super::encrypt("fixture-secret", "account", key).unwrap(),
            enabled: true,
            updated_at: 1,
        };
        database.upsert_provider(&provider).await.unwrap();
        // Bring the background control snapshot up to date before reserving
        // all credential workers. Otherwise the poller can hold the mutation
        // lock while waiting for those same workers and starve this probe.
        control.sync_provider_snapshot().await.unwrap();
        let workers = super::super::credential_crypto::reserve_workers_for_test().await;
        let task_control = control.clone();
        let task =
            tokio::spawn(async move { task_control.discover_models("account", Some("red")).await });
        // A reserved worker prevents publication. synced_model_markers()
        // intentionally exposes only published inventory to route readers,
        // so wait for the durable in-flight ticket of this account instead.
        let pool = database.sql_pool().unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let pending = sqlx::query_scalar::<_, i64>(
                    "SELECT generation FROM redrouter_synced_models WHERE provider_id = $1 AND published_generation IS NULL",
                )
                .bind("account")
                .fetch_optional(pool)
                .await
                .unwrap();
                if pending.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("discovery did not start");
        let mutation = tokio::time::timeout(Duration::from_secs(5), control.0.mutation.lock())
            .await
            .expect("credential work held the management lock");
        provider.updated_at = 2;
        database.upsert_provider(&provider).await.unwrap();
        drop(mutation);
        drop(workers);
        assert_eq!(task.await.unwrap().unwrap_err(), "provider_changed");
    }

    #[tokio::test]
    async fn discovery_preserves_tenant_ownership_and_oauth_boundaries() {
        let database = Arc::new(
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap(),
        );
        let control = ControlPlane::new(
            database.clone(),
            "fixture-admin-key-1234567890-abcdef",
            "fixture-storage-key-1234567890",
            false,
        )
        .await
        .unwrap();
        database
            .upsert_provider(&StoredProvider {
                node_id: None,
                protocol: "auto".to_owned(),
                priority: 0,
                default_model: None,
                max_concurrent: None,
                health_check_interval_minutes: None,
                id: "account".into(),
                tenant_id: "red".into(),
                provider: "openai-compatible".into(),
                upstream_url: "https://example.test/v1/chat/completions".into(),
                credential_ciphertext: "opaque".into(),
                enabled: false,
                updated_at: 1,
            })
            .await
            .unwrap();
        assert!(control
            .discovery_provider("account", Some("red"))
            .await
            .is_ok());
        assert_eq!(
            control
                .discovery_provider("account", Some("other"))
                .await
                .unwrap_err(),
            "provider_not_found"
        );
        database
            .upsert_provider_oauth(&StoredProviderOAuth {
                provider_id: "account".into(),
                oauth_provider: "codex".into(),
                refresh_token_ciphertext: "opaque".into(),
                generation: 1,
                revision: 1,
            })
            .await
            .unwrap();
        assert_eq!(
            control
                .discovery_provider("account", Some("red"))
                .await
                .unwrap_err(),
            "unsupported_connection"
        );
        assert_eq!(
            control
                .discovery_provider("account", Some("other"))
                .await
                .unwrap_err(),
            "provider_not_found"
        );
    }

    #[tokio::test]
    async fn oauth_discovery_only_sends_tokens_to_matching_provider_origins() {
        let database = Arc::new(
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap(),
        );
        let control = ControlPlane::new(
            database.clone(),
            "fixture-admin-key-1234567890-abcdef",
            "fixture-storage-key-1234567890",
            false,
        )
        .await
        .unwrap();
        for (id, provider, oauth, upstream, allowed) in [
            (
                "github-good",
                "github",
                "github",
                "https://api.githubcopilot.com/chat/completions",
                true,
            ),
            (
                "openference-good",
                "openference",
                "openference",
                "https://api.openference.com/v1/chat/completions",
                true,
            ),
            (
                "github-other-host",
                "github",
                "github",
                "https://evil.test/chat/completions",
                false,
            ),
            (
                "github-http",
                "github",
                "github",
                "http://api.githubcopilot.com/chat/completions",
                false,
            ),
            (
                "github-port",
                "github",
                "github",
                "https://api.githubcopilot.com:444/chat/completions",
                false,
            ),
            (
                "github-other-path",
                "github",
                "github",
                "https://api.githubcopilot.com/other",
                false,
            ),
            (
                "github-other-oauth",
                "github",
                "codex",
                "https://api.githubcopilot.com/chat/completions",
                false,
            ),
            (
                "openference-other-host",
                "openference",
                "openference",
                "https://evil.test/v1/chat/completions",
                false,
            ),
        ] {
            database
                .upsert_provider(&StoredProvider {
                    node_id: None,
                    protocol: "auto".into(),
                    priority: 0,
                    default_model: None,
                    max_concurrent: None,
                    health_check_interval_minutes: None,
                    id: id.into(),
                    tenant_id: "red".into(),
                    provider: provider.into(),
                    upstream_url: upstream.into(),
                    credential_ciphertext: "opaque".into(),
                    enabled: false,
                    updated_at: 1,
                })
                .await
                .unwrap();
            database
                .upsert_provider_oauth(&StoredProviderOAuth {
                    provider_id: id.into(),
                    oauth_provider: oauth.into(),
                    refresh_token_ciphertext: "opaque".into(),
                    generation: 1,
                    revision: 1,
                })
                .await
                .unwrap();
            assert_eq!(
                control.discovery_provider(id, Some("red")).await.is_ok(),
                allowed,
                "{id}"
            );
            assert!(control.discovery_provider(id, Some("other")).await.is_err());
        }
    }

    #[test]
    fn paths_preserve_origin_and_catalog_formats_are_bounded() {
        let upstream = "https://example.com/api/v1/chat/completions";
        assert_eq!(default_path(upstream).as_deref(), Some("/api/v1/models"));
        assert_eq!(
            models_url(upstream, "/custom/models?version=2")
                .unwrap()
                .as_str(),
            "https://example.com/custom/models?version=2"
        );
        for path in [
            "https://evil.test/models",
            "//evil.test/models",
            "/\\evil.test/models",
            "/models#secret",
            "/models\r\n",
        ] {
            assert!(models_url(upstream, path).is_err());
        }
        assert_eq!(default_path("https://example.com/custom/infer"), None);
        let models = parse_models(br#"{"data":[{"id":"b","context_length":123,"secret":"ignored"},{"id":"a"},{"id":"a"}]}"#, ProviderProtocol::OpenAi).unwrap();
        assert_eq!(
            parse_models(
                br#"{"models":[{"name":"models/gemini"}]}"#,
                ProviderProtocol::Gemini
            )
            .unwrap()
            .models[0]
                .id,
            "gemini"
        );
        assert!(parse_models(
            br#"{"models":[{"name":"models/"}]}"#,
            ProviderProtocol::Gemini
        )
        .is_err());
        assert_eq!(models.models.len(), 2);
        assert_eq!(models.models[0].id, "a");
        let capabilities = parse_models(br#"{"data":[{"id":"vision","contextWindow":1000,"inputTokenLimit":900,"outputTokenLimit":100,"modelType":"chat","architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},"supported_parameters":["tools"],"supportsThinking":true},{"id":"image-model","modelType":"image"}]}"#, ProviderProtocol::OpenAi).unwrap();
        let vision = capabilities
            .models
            .iter()
            .find(|model| model.id == "vision")
            .unwrap();
        assert_eq!(vision.context_length, Some(1000));
        assert_eq!(vision.max_input_tokens, Some(900));
        assert_eq!(vision.max_output_tokens, Some(100));
        assert_eq!(
            vision.input_modalities.as_deref(),
            Some(["text".to_owned(), "image".to_owned()].as_slice())
        );
        assert_eq!(vision.supports_tools, Some(true));
        assert_eq!(vision.supports_thinking, Some(true));
        assert_eq!(capabilities.models[0].model_type.as_deref(), Some("image"));
        let vllm = parse_models(br#"{"data":[{"id":"local-model","context_length":null,"max_model_len":250000,"max_output_tokens":0,"max_tokens":4096}]}"#, ProviderProtocol::OpenAi).unwrap();
        assert_eq!(vllm.models[0].context_length, Some(250000));
        assert_eq!(vllm.models[0].max_output_tokens, Some(4096));
        let endpoints = parse_models(br#"{"data":[{"id":"image-only","supportedEndpoints":["images"]},{"id":"multimodal","modelType":"image","supportedEndpoints":["chat","images"]}]}"#, ProviderProtocol::OpenAi).unwrap();
        assert!(!endpoints.models[0].supports_chat());
        assert!(endpoints.models[1].supports_chat());
        assert_eq!(endpoints.models[1].model_type.as_deref(), Some("chat"));
        assert_eq!(
            parse_inventory(&serde_json::to_string(&capabilities.models).unwrap())
                .unwrap()
                .len(),
            2
        );
        assert!(!serde_json::to_string(&models.models)
            .unwrap()
            .contains("secret"));
        assert!(parse_models(
            br#"{"error":{"message":"secret"}}"#,
            ProviderProtocol::OpenAi
        )
        .is_err());
        assert!(parse_models(
            br#"{"data":[{"id":"bad\nmodel"}]}"#,
            ProviderProtocol::OpenAi
        )
        .is_err());
        assert_eq!(
            parse_models(
                br#"{"models":[{"name":"models/gemini","inputTokenLimit":123}]}"#,
                ProviderProtocol::Gemini
            )
            .unwrap()
            .models[0]
                .context_length,
            Some(123)
        );
    }
}
