//! The legacy `enforceApiKeyPolicy(request, model)` for the routes that pass
//! a fixed model id (`/v1/web/fetch` with `web-fetch`, `/v1/search` with
//! `search`), in the native form the proxy path applies: the key's daily and
//! weekly spend windows, the endpoint category, the model allowlist and
//! blocklist for that model id, the request rate limits, the throttle delay
//! and the concurrency cap. The key's status, expiry and access schedule are
//! checked when it authenticates. Like the legacy routes, the key's pinned
//! provider accounts do not narrow these routes' credentials.
use super::*;
use tokio::sync::OwnedSemaphorePermit;

/// An authenticated route caller whose key policy passed.
pub(crate) struct RouteCaller {
    pub(crate) tenant_id: String,
    pub(crate) identity: Option<crate::policy::ClientIdentity>,
    /// The key's concurrency slot, held for the request.
    pub(crate) _permit: Option<OwnedSemaphorePermit>,
}

/// The legacy policy refusals, in their order.
pub(crate) async fn enforce(
    control: &ControlPlane,
    state: &ProxyState,
    headers: &HeaderMap,
    category: &'static str,
    model: &'static str,
) -> Result<RouteCaller, Box<Response>> {
    let policies = control.client_policies().await.map_err(|_| {
        Box::new(crate::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Client key policy unavailable",
        ))
    })?;
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    let policy = clients
        .authenticate(headers, ProviderProtocol::OpenAi)
        .ok_or_else(|| Box::new(crate::error(StatusCode::UNAUTHORIZED, "Invalid API key")))?;
    // Legacy validateKeyScheduleAndUsage: the daily and weekly spend limits.
    let spend_limits = policy.spend_limits();
    if spend_limits.enabled() {
        let now_ms = unix_time_ms().unwrap_or_default();
        let exceeded = match policy.identity() {
            Some(identity) => {
                control
                    .key_spend_exceeded(identity, spend_limits, now_ms)
                    .await
            }
            None => Err("client key spend windows unavailable"),
        };
        match exceeded {
            Ok(None) => {}
            Ok(Some(exceeded)) => {
                return Err(Box::new(crate::spend_windows::rejection(
                    &exceeded, false, now_ms,
                )))
            }
            Err(reason) => {
                eprintln!("client key spend window check failed: {reason}");
                return Err(Box::new(crate::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "API key usage limit unavailable",
                )));
            }
        }
    }
    // Legacy validateEndpointAccess.
    if !policy.endpoint_category_allowed(category) {
        return Err(Box::new(crate::legacy_error_response(
            StatusCode::FORBIDDEN,
            &format!("Endpoint category \"{category}\" is not allowed for this API key"),
        )));
    }
    // Legacy validateModelAccess with the route's model id.
    if !policy.target_allowed(model) {
        return Err(Box::new(crate::legacy_error_response(
            StatusCode::FORBIDDEN,
            &format!("Model \"{model}\" is not allowed for this API key"),
        )));
    }
    // Legacy validateRateLimitAndThrottle.
    let allowed = match policy.identity() {
        Some(identity) => match control.admit_client_request(identity).await {
            Ok(Some(allowed)) => allowed,
            Ok(None) => policy.allow_request(),
            Err(reason) => {
                eprintln!("client request rate-limit accounting failed: {reason}");
                return Err(Box::new(crate::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Client rate-limit accounting unavailable",
                )));
            }
        },
        None => policy.allow_request(),
    };
    if !allowed {
        return Err(Box::new(crate::error(
            StatusCode::TOO_MANY_REQUESTS,
            "Client rate limit exceeded",
        )));
    }
    let permit = policy.try_acquire().map_err(|()| {
        Box::new(crate::error(
            StatusCode::TOO_MANY_REQUESTS,
            "Client is at capacity",
        ))
    })?;
    let caller = RouteCaller {
        tenant_id: policy.identity().map_or_else(
            || "red".to_owned(),
            |identity| identity.tenant_id.to_string(),
        ),
        identity: policy.identity().cloned(),
        _permit: permit,
    };
    let delay = policy.runtime_limits().throttle_delay_ms;
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(
            delay.min(crate::client_key_limits::MAX_THROTTLE_DELAY_MS),
        ))
        .await;
    }
    Ok(caller)
}
