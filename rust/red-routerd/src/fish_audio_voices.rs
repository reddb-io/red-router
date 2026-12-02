//! Fish Audio voice-model management (legacy
//! `/v1/providers/{provider}/voices` and `.../voices/{voiceId}` routes over
//! `fishAudioProxy.ts`).
//!
//! The caller authenticates like `enforceClientApiRouteAuth` (a valid client
//! key; no endpoint, model or budget policy), then the request goes to Fish
//! Audio's `/model` API with the first usable `fishaudio` account of the
//! caller's tenant: the query, `Content-Type` and `Accept` are forwarded, the
//! body of a create or update passes through, and the answer keeps its status
//! and body with only the legacy allowed headers. The API base is the
//! account's TTS endpoint without its `/v1/tts` (the public API otherwise),
//! where the legacy proxy always used the public API.
use super::proxy_subscriptions::{address_blocked, fetch_url_allowed};
use super::*;
use crate::fish_audio::PROVIDER;

/// Legacy `ALLOWED_RESPONSE_HEADERS`.
const ALLOWED_RESPONSE_HEADERS: [&str; 4] = [
    "content-type",
    "content-disposition",
    "retry-after",
    "x-request-id",
];
/// Legacy `CORS_HEADERS` (`src/shared/utils/cors.ts`).
const CORS_METHODS: &str = "GET, POST, PUT, DELETE, PATCH, OPTIONS";
const CORS_ALLOWED_HEADERS: &str = "Content-Type, Authorization, x-api-key, x-connection-id, idempotency-key, prefer, anthropic-version, x-omniroute-connection, X-OmniRoute-Lease-Owner, X-OmniRoute-Lease-Generation, x-internal-test, accept";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

/// The account a voice call uses.
struct Account {
    api_base: String,
    api_key: Zeroizing<String>,
}

/// Legacy `getProviderCredentialsWithQuotaPreflight("fishaudio")`.
enum Lookup {
    Ready(Account),
    RateLimited(u64),
    Missing,
}

impl ControlPlane {
    /// The first usable Fish Audio account of the tenant, in pool order. An
    /// account with a terminal status is skipped; one cooling down makes the
    /// provider rate limited when no other is free.
    async fn fish_audio_account(&self, tenant_id: &str) -> Result<Lookup, &'static str> {
        let accounts = {
            let snapshot = self.0.routes.read().await;
            let pools = match &*snapshot {
                RouteSnapshot::Legacy(pools) | RouteSnapshot::Current(_, pools) => pools,
                RouteSnapshot::Unavailable => return Err("provider route snapshot unavailable"),
            };
            pools
                .get(&(tenant_id.to_owned(), PROVIDER.to_owned()))
                .cloned()
                .unwrap_or_default()
        };
        let now = u64::try_from(unix_time_ms()?).unwrap_or_default();
        let mut earliest: Option<u64> = None;
        for account in accounts.iter().filter(|account| account.record.enabled) {
            let status = self
                .availability_for(&account.record.id)
                .await
                .status()
                .await
                .ok();
            if status
                .as_ref()
                .is_some_and(|status| status.terminal_status.is_some())
            {
                continue;
            }
            if let Some(until) = status
                .map(|status| status.connection_cooldown_until_unix_ms)
                .filter(|until| *until > now)
            {
                earliest = Some(earliest.map_or(until, |earliest| earliest.min(until)));
                continue;
            }
            let api_key = decrypt_async(
                &account.record.credential_ciphertext,
                &account.record.id,
                self.0.encryption_key.as_str(),
            )
            .await?;
            return Ok(Lookup::Ready(Account {
                api_base: crate::fish_audio::api_base(&account.record.upstream_url).to_owned(),
                api_key,
            }));
        }
        Ok(earliest.map_or(Lookup::Missing, Lookup::RateLimited))
    }
}

fn with_cors(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        "access-control-allow-methods",
        HeaderValue::from_static(CORS_METHODS),
    );
    headers.insert(
        "access-control-allow-headers",
        HeaderValue::from_static(CORS_ALLOWED_HEADERS),
    );
    response
}

fn refusal(status: StatusCode, message: &str) -> Response {
    with_cors(crate::legacy_error_response(status, message))
}

/// Legacy `isSafeFishAudioVoiceId`.
fn safe_voice_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Legacy `enforceClientApiRouteAuth`: the caller's tenant, or the 401.
async fn authenticate(
    control: &ControlPlane,
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<String, Box<Response>> {
    let policies = control.client_policies().await.map_err(|_| {
        Box::new(crate::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Client key policy unavailable",
        ))
    })?;
    let clients = policies.as_deref().unwrap_or(state.clients.as_ref());
    match clients.authenticate(headers, ProviderProtocol::OpenAi) {
        Some(policy) => Ok(policy.identity().map_or_else(
            || "red".to_owned(),
            |identity| identity.tenant_id.to_string(),
        )),
        None if headers.contains_key(header::AUTHORIZATION)
            || headers.contains_key("x-api-key") =>
        {
            Err(Box::new(refusal(
                StatusCode::UNAUTHORIZED,
                "Invalid API key",
            )))
        }
        None => Err(Box::new(refusal(
            StatusCode::UNAUTHORIZED,
            "Authentication required",
        ))),
    }
}

/// A client for one Fish Audio call, pinned to the checked addresses of its
/// host (a literal loopback base is allowed like a loopback chat upstream).
async fn pinned_client(url: &reqwest::Url, allow_private: bool) -> Option<reqwest::Client> {
    let allow_local = allow_private
        || match url.host() {
            Some(::url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(::url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
    if !fetch_url_allowed(url, allow_local) {
        return None;
    }
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT);
    if let Some(::url::Host::Domain(domain)) = url.host() {
        let port = url.port_or_known_default().unwrap_or(443);
        let addresses: Vec<std::net::SocketAddr> = match tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((domain, port)),
        )
        .await
        {
            Ok(Ok(found)) => found.collect(),
            _ => return None,
        };
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|address| address_blocked(address.ip(), allow_local))
        {
            return None;
        }
        builder = builder.resolve_to_addrs(domain, &addresses);
    }
    builder.build().ok()
}

/// One proxied voice-model call (legacy `proxyFishAudioRequest`).
struct Call {
    method: reqwest::Method,
    pathname: String,
    query: Option<String>,
    content_type: Option<HeaderValue>,
    accept: Option<HeaderValue>,
    body: Option<axum::body::Bytes>,
}

/// The legacy transport failure (`buildErrorBody(502, error.message)`; Node's
/// fetch reports `fetch failed`).
fn transport_failed() -> Response {
    refusal(StatusCode::BAD_GATEWAY, "fetch failed")
}

async fn forward(control: &ControlPlane, tenant_id: &str, call: Call) -> Response {
    let account = match control.fish_audio_account(tenant_id).await {
        Ok(Lookup::Ready(account)) => account,
        Ok(Lookup::RateLimited(until)) => {
            return with_cors(super::web_fetch::rate_limited(PROVIDER, until))
        }
        Ok(Lookup::Missing) => {
            return refusal(
                StatusCode::UNAUTHORIZED,
                "No credentials for provider: fishaudio",
            )
        }
        Err(_) => {
            return crate::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Provider route snapshot unavailable",
            )
        }
    };
    let Ok(mut url) = reqwest::Url::parse(&format!("{}{}", account.api_base, call.pathname)) else {
        return transport_failed();
    };
    url.set_query(call.query.as_deref());
    let Some(client) = pinned_client(&url, control.0.allow_private).await else {
        return transport_failed();
    };
    let Ok(mut authorization) =
        HeaderValue::from_str(&format!("Bearer {}", account.api_key.as_str()))
    else {
        return refusal(
            StatusCode::UNAUTHORIZED,
            "No credentials for provider: fishaudio",
        );
    };
    authorization.set_sensitive(true);
    let mut request = client
        .request(call.method, url)
        .header(header::AUTHORIZATION, authorization);
    if let Some(content_type) = call.content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    if let Some(accept) = call.accept {
        request = request.header(header::ACCEPT, accept);
    }
    if let Some(body) = call.body {
        request = request.body(body);
    }
    let Ok(upstream) = request.send().await else {
        return transport_failed();
    };
    let status = upstream.status();
    let mut headers = HeaderMap::new();
    for name in ALLOWED_RESPONSE_HEADERS {
        if let Some(value) = upstream.headers().get(name) {
            headers.insert(name, value.clone());
        }
    }
    let mut response = (
        status,
        axum::body::Body::from_stream(upstream.bytes_stream()),
    )
        .into_response();
    response.headers_mut().extend(headers);
    with_cors(response)
}

/// The legacy route checks in their order: the provider, the voice id, the
/// caller, the create content type; then the proxied call.
async fn handle(
    state: ProxyState,
    provider: &str,
    voice_id: Option<&str>,
    method: reqwest::Method,
    request: Request,
) -> Response {
    let Some(control) = state.control_plane.clone() else {
        return crate::error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if provider != PROVIDER {
        return refusal(
            StatusCode::BAD_REQUEST,
            &format!("Voice-model management is not supported for provider: {provider}"),
        );
    }
    if voice_id.is_some_and(|id| !safe_voice_id(id)) {
        return refusal(StatusCode::BAD_REQUEST, "Invalid Fish Audio voice ID");
    }
    let tenant_id = match authenticate(&control, &state, request.headers()).await {
        Ok(tenant_id) => tenant_id,
        Err(refused) => return *refused,
    };
    let content_type = request.headers().get(header::CONTENT_TYPE).cloned();
    if voice_id.is_none()
        && method == reqwest::Method::POST
        && !content_type
            .as_ref()
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .to_ascii_lowercase()
                    .starts_with("multipart/form-data")
            })
    {
        return refusal(
            StatusCode::BAD_REQUEST,
            "Fish Audio voice creation requires multipart/form-data",
        );
    }
    let accept = request.headers().get(header::ACCEPT).cloned();
    let query = request.uri().query().map(str::to_owned);
    let pathname = voice_id.map_or_else(|| "/model".to_owned(), |id| format!("/model/{id}"));
    let body = if matches!(method, reqwest::Method::POST | reqwest::Method::PATCH) {
        let Some((_, bytes)) = crate::read_route_body(&state, request).await else {
            return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
        };
        Some(bytes)
    } else {
        None
    };
    forward(
        &control,
        &tenant_id,
        Call {
            method,
            pathname,
            query,
            content_type,
            accept,
            body,
        },
    )
    .await
}

/// Legacy `OPTIONS` of the voice routes.
pub async fn voices_options() -> Response {
    with_cors(StatusCode::NO_CONTENT.into_response())
}

/// Legacy `GET /v1/providers/{provider}/voices`: the voice-model listing.
pub async fn list_voices(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    request: Request,
) -> Response {
    handle(state, &provider, None, reqwest::Method::GET, request).await
}

/// Legacy `POST /v1/providers/{provider}/voices`: a persistent clone from
/// Fish's multipart fields.
pub async fn create_voice(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    request: Request,
) -> Response {
    handle(state, &provider, None, reqwest::Method::POST, request).await
}

/// Legacy `GET /v1/providers/{provider}/voices/{voiceId}`.
pub async fn get_voice(
    State(state): State<ProxyState>,
    Path((provider, voice_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    handle(
        state,
        &provider,
        Some(&voice_id),
        reqwest::Method::GET,
        request,
    )
    .await
}

/// Legacy `PATCH /v1/providers/{provider}/voices/{voiceId}`.
pub async fn update_voice(
    State(state): State<ProxyState>,
    Path((provider, voice_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    handle(
        state,
        &provider,
        Some(&voice_id),
        reqwest::Method::PATCH,
        request,
    )
    .await
}

/// Legacy `DELETE /v1/providers/{provider}/voices/{voiceId}`.
pub async fn delete_voice(
    State(state): State<ProxyState>,
    Path((provider, voice_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    handle(
        state,
        &provider,
        Some(&voice_id),
        reqwest::Method::DELETE,
        request,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_ids_follow_the_legacy_pattern() {
        assert!(safe_voice_id("abc_DEF-123"));
        for refused in ["", "a/b", "a.b", "a b", "..", "é"] {
            assert!(!safe_voice_id(refused), "{refused}");
        }
    }
}
