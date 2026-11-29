//! The routing policy of the instance (legacy `src/lib/routing/routingPolicy.ts`
//! and `src/app/api/routing/route.ts`): its lookup for the catalog and chat
//! routing, the route of a request whose policy hides providers, and the
//! instance routing API.
//!
//! Routing profiles and per-tenant policy rows are not ported yet, so every
//! tenant follows the instance settings (stored as the `routing_policy`
//! global setting) and attaching an instance profile answers 404.
use super::*;
use crate::routing_policy::{self as model, InstanceSettings};

const MAX_PRIORITY_IDS: usize = 300;
const MAX_PRIORITY_ID_LENGTH: usize = 100;

impl ControlPlane {
    async fn instance_routing_policy(&self) -> model::InstanceRoutingPolicy {
        let settings = self.0.global_settings.read().await.routing_policy().clone();
        model::instance_policy(&settings, None, None)
    }

    /// Legacy `resolveRoutingPolicy` for a tenant's requests.
    pub(crate) async fn routing_policy(&self, _tenant_id: &str) -> model::RoutingPolicy {
        let instance = self.instance_routing_policy().await;
        model::resolve(&instance, Some(model::TenantPolicy::default()))
    }

    /// One priority route over the direct targets of every ranked provider
    /// (legacy virtual priority combo): the accounts of the first provider in
    /// their usual order, then the next provider's. A provider this key
    /// cannot use right now is skipped.
    pub(crate) async fn priority_route(
        &self,
        tenant: &str,
        requested: &str,
        targets: &[crate::bare_models::Target],
        protocol: ProviderProtocol,
        policy: &ClientPolicy,
    ) -> Option<Arc<ModelRoute>> {
        let mut merged = Vec::new();
        for target in targets {
            if let Ok(Some(found)) = self
                .direct_provider_targets(tenant, &target.id, protocol, policy)
                .await
            {
                merged.extend(found);
            }
        }
        (!merged.is_empty())
            .then(|| Arc::new(direct_model_route(tenant, requested, merged, protocol)))
    }

    /// Legacy `listRoutableProviders(null)`: providers with at least one
    /// enabled account, by provider id.
    async fn routable_providers(&self) -> Result<Vec<serde_json::Value>, &'static str> {
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for provider in self.0.database.providers().await? {
            if provider.enabled {
                *counts.entry(provider.provider).or_default() += 1;
            }
        }
        Ok(counts
            .into_iter()
            .map(|(id, connections)| {
                serde_json::json!({"id": id, "name": id, "connections": connections})
            })
            .collect())
    }
}

fn routing_error(status: StatusCode, message: &str) -> Response {
    let kind = match status {
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::CONFLICT => "conflict",
        status if status.is_server_error() => "server_error",
        _ => "invalid_request",
    };
    (
        status,
        Json(serde_json::json!({"error": {"message": message, "type": kind}})),
    )
        .into_response()
}

/// `GET /api/routing`: the instance policy, the providers it can order, and
/// every tenant's standing.
pub async fn get_routing(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let unavailable = || {
        routing_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Routing policy storage unavailable",
        )
    };
    let Ok(providers) = control.routable_providers().await else {
        return unavailable();
    };
    let Ok(stored) = control.0.database.tenants().await else {
        return unavailable();
    };
    let mut tenants = Vec::with_capacity(stored.len());
    for tenant in stored {
        let effective = control.routing_policy(&tenant.id).await;
        tenants.push(serde_json::json!({
            "id": tenant.id,
            "slug": tenant.slug,
            "name": tenant.name,
            "isDefault": tenant.id == "red",
            "ownerPin": {"profileId": null, "transparent": null, "providerPriority": null},
            "tenantChoice": {"transparent": null, "providerPriority": null},
            "effective": effective,
        }));
    }
    let mut response = Json(serde_json::json!({
        "policy": control.instance_routing_policy().await,
        "providers": providers,
        "tenants": tenants,
        "profiles": [],
    }))
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// A field the update may set, clear (`null`) or leave out.
enum Field<T> {
    Absent,
    Clear,
    Set(T),
}

struct RoutingUpdate {
    transparent: Field<bool>,
    provider_priority: Field<Vec<String>>,
    profile_id: Field<String>,
    delegate_to_tenants: Option<bool>,
}

/// The legacy `updateSchema`: unknown keys are ignored, at least one known
/// key is required.
fn parse_update(body: &serde_json::Value) -> Result<RoutingUpdate, &'static str> {
    let object = body.as_object().ok_or("Invalid request body")?;
    let transparent = match object.get("transparent") {
        None => Field::Absent,
        Some(serde_json::Value::Null) => Field::Clear,
        Some(serde_json::Value::Bool(value)) => Field::Set(*value),
        Some(_) => return Err("transparent must be a boolean or null"),
    };
    let provider_priority = match object.get("providerPriority") {
        None => Field::Absent,
        Some(serde_json::Value::Null) => Field::Clear,
        Some(serde_json::Value::Array(items)) => {
            if items.len() > MAX_PRIORITY_IDS {
                return Err("providerPriority lists at most 300 providers");
            }
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let id = item
                    .as_str()
                    .map(|id| id.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
                    .filter(|id| {
                        !id.is_empty() && id.encode_utf16().count() <= MAX_PRIORITY_ID_LENGTH
                    })
                    .ok_or("providerPriority lists provider ids of 1 to 100 characters")?;
                ids.push(id.to_owned());
            }
            Field::Set(ids)
        }
        Some(_) => return Err("providerPriority must be a list or null"),
    };
    let profile_id = match object.get("profileId") {
        None => Field::Absent,
        Some(serde_json::Value::Null) => Field::Clear,
        Some(serde_json::Value::String(id)) if (1..=100).contains(&id.encode_utf16().count()) => {
            Field::Set(id.clone())
        }
        Some(_) => return Err("profileId must be a profile id or null"),
    };
    let delegate_to_tenants = match object.get("delegateToTenants") {
        None => None,
        Some(serde_json::Value::Bool(value)) => Some(*value),
        Some(_) => return Err("delegateToTenants must be a boolean"),
    };
    let update = RoutingUpdate {
        transparent,
        provider_priority,
        profile_id,
        delegate_to_tenants,
    };
    if matches!(update.transparent, Field::Absent)
        && matches!(update.provider_priority, Field::Absent)
        && matches!(update.profile_id, Field::Absent)
        && update.delegate_to_tenants.is_none()
    {
        return Err("Nothing to update");
    }
    Ok(update)
}

/// `PUT /api/routing`: the owner sets the instance's mode, provider order
/// and delegation. With no instance profile, a value cannot be inherited.
pub async fn put_routing(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return routing_error(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let update = match parse_update(&body) {
        Ok(update) => update,
        Err(message) => return routing_error(StatusCode::BAD_REQUEST, message),
    };
    if matches!(update.profile_id, Field::Set(_)) {
        return routing_error(StatusCode::NOT_FOUND, "Routing profile not found.");
    }
    if matches!(update.transparent, Field::Clear)
        || matches!(update.provider_priority, Field::Clear)
    {
        return routing_error(
            StatusCode::BAD_REQUEST,
            "Inherit is available only with an instance profile attached.",
        );
    }
    let mut settings: InstanceSettings = control
        .0
        .global_settings
        .read()
        .await
        .routing_policy()
        .clone();
    if let Field::Set(transparent) = update.transparent {
        settings.transparent = transparent;
    }
    if let Field::Set(priority) = update.provider_priority {
        settings.provider_priority = model::normalize_list(&priority);
    }
    if let Some(delegated) = update.delegate_to_tenants {
        settings.delegated = delegated;
    }
    let Ok(value) = serde_json::to_value(&settings) else {
        return routing_error(StatusCode::BAD_REQUEST, "Invalid routing policy");
    };
    match control
        .configure_global_setting_as(crate::global_settings::ROUTING_POLICY, value, &actor)
        .await
    {
        Ok(_) => Json(serde_json::json!({"policy": control.instance_routing_policy().await}))
            .into_response(),
        Err(error) if is_runtime_error(error) => routing_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Routing policy storage unavailable",
        ),
        Err(_) => routing_error(StatusCode::BAD_REQUEST, "Invalid routing policy"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_names_at_least_one_known_setting() {
        for body in [
            serde_json::json!({}),
            serde_json::json!({"other": true}),
            serde_json::json!([]),
        ] {
            assert!(parse_update(&body).is_err(), "{body}");
        }
        for body in [
            serde_json::json!({"transparent": "no"}),
            serde_json::json!({"providerPriority": ["ok", " "]}),
            serde_json::json!({"providerPriority": ["x".repeat(101)]}),
            serde_json::json!({"delegateToTenants": null}),
            serde_json::json!({"profileId": ""}),
        ] {
            assert!(parse_update(&body).is_err(), "{body}");
        }
        let update =
            parse_update(&serde_json::json!({"providerPriority": [" azure ", "openai"], "x": 1}))
                .unwrap();
        assert!(matches!(update.provider_priority, Field::Set(ids) if ids == ["azure", "openai"]));
        assert!(matches!(update.transparent, Field::Absent));
    }
}
