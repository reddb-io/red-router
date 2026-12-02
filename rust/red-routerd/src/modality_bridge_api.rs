//! The modality bridge management routes (legacy
//! `src/app/api/modality-bridge/*`).
//!
//! `GET /api/modality-bridge/stats` (legacy `stats/route.ts`) shows instance
//! admins the in-memory per-modality bridge counters, reset on restart.
//!
//! `GET /api/modality-bridge/video/runtime` (legacy
//! `video/runtime/route.ts`, `handleVideoRuntimeStatus`) reports whether
//! `ffmpeg` and `ffprobe` answer on `PATH`, with their versions; like the
//! legacy route it answers only a loopback socket peer, then only an instance
//! admin. The legacy internal broker route (`video/extract`, reachable only
//! with the broker token) has no native counterpart: the video bridge calls
//! the runtime in-process.
//!
//! `GET|POST|DELETE /api/modality-bridge/video/drilldown` (legacy
//! `video/drilldown/route.ts`) stores and reads frame drill-down entries for
//! the principal a loopback caller holding the per-process broker token
//! names; nothing in the daemon holds the token yet, as in the legacy tree.
//! `GET|DELETE /api/v1/video-bridge/drilldown` (legacy
//! `v1/video-bridge/drilldown/route.ts`) serves the calling client key's
//! drill-down handles as pages when
//! `OMNIROUTE_VIDEO_BRIDGE_DRILLDOWN_REMOTE_ENABLED` is on (see
//! `video_bridge_drilldown.rs`).
use super::*;
use serde_json::json;

/// Legacy `createErrorResponse` (without its random request id).
fn error(status: StatusCode, message: &str) -> Response {
    let kind = if status == StatusCode::NOT_FOUND {
        "not_found"
    } else {
        "invalid_request"
    };
    (
        status,
        Json(json!({"error": {"message": message, "type": kind}})),
    )
        .into_response()
}

/// `GET /api/modality-bridge/stats`.
pub async fn stats(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = state.control_plane.clone() else {
        return error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let mut response = Json(crate::modality_bridge::bridge_stats()).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `GET /api/modality-bridge/video/runtime`.
pub async fn video_runtime(State(state): State<ProxyState>, request: Request) -> Response {
    let (parts, _) = request.into_parts();
    let loopback = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .is_some_and(|info| info.0.ip().is_loopback());
    if !loopback {
        return error(
            StatusCode::FORBIDDEN,
            "This endpoint is available only to trusted loopback requests",
        );
    }
    let Some(control) = state.control_plane.clone() else {
        return error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control
        .authorized_admin_actor(&parts.headers)
        .await
        .is_none()
    {
        return error(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let status = crate::video_bridge_runtime::probe_runtime().await;
    let mut response = Json(status).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

// ---------------------------------------------------------------------------
// The frame drill-down routes (legacy `video/drilldown/route.ts`,
// `v1/video-bridge/drilldown/route.ts` and `videoBridgeBrokerAuth.ts`).

use crate::video_bridge_drilldown::{self as drilldown, DrilldownCache, Lifecycle};
use std::sync::{LazyLock, Mutex};

const BROKER_AUTH_HEADER: &str = "x-omniroute-video-bridge-broker";
const PRINCIPAL_HEADER: &str = "x-omniroute-video-bridge-principal";

/// Legacy `brokerToken`: a per-process secret that only in-process callers
/// hold (none does yet, as in the legacy tree).
pub(crate) fn broker_token() -> &'static str {
    static TOKEN: LazyLock<String> = LazyLock::new(|| crate::request_uuid_v4().unwrap_or_default());
    TOKEN.as_str()
}

/// The internal route's cache (legacy module-level `drilldownCache`).
static INTERNAL_CACHE: LazyLock<Mutex<DrilldownCache>> =
    LazyLock::new(|| Mutex::new(DrilldownCache::new(drilldown::ROUTE_LIMITS)));

/// The public route's lifecycle (legacy `sharedLifecycle`), a separate cache.
static LIFECYCLE: LazyLock<Mutex<Lifecycle>> =
    LazyLock::new(|| Mutex::new(Lifecycle::new(DrilldownCache::new(drilldown::ROUTE_LIMITS))));

fn now_ms() -> f64 {
    crate::bridge_cache::now_ms()
}

/// Legacy `createErrorResponse` with `type: "invalid_request"`.
fn invalid(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({"error": {"message": message, "type": "invalid_request"}})),
    )
        .into_response()
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Legacy `resolveVideoBridgeDrilldownPrincipal`: a loopback peer with the
/// broker token names a printable principal.
fn internal_principal(parts: &axum::http::request::Parts) -> Option<String> {
    use subtle::ConstantTimeEq;
    let loopback = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .is_some_and(|info| info.0.ip().is_loopback());
    let expected = broker_token();
    let provided = parts
        .headers
        .get(BROKER_AUTH_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or_default();
    let token = !provided.is_empty()
        && provided.len() == expected.len()
        && bool::from(provided.as_bytes().ct_eq(expected.as_bytes()));
    if !loopback || !token {
        return None;
    }
    parts
        .headers
        .get(PRINCIPAL_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|principal| drilldown::valid_principal(principal))
        .map(str::to_owned)
}

/// The internal `GET` query: session, video reference, focus and frames.
type InternalQuery = (
    String,
    String,
    crate::video_bridge_runtime::FocusBounds,
    Option<f64>,
);

/// Legacy `DrilldownReadQuerySchema` (strict).
fn internal_query(raw: Option<&str>) -> Option<InternalQuery> {
    let query = drilldown::strict_query(raw, &["end", "frames", "sessionId", "start", "videoRef"])?;
    let number = |name: &str| match query.get(name) {
        None => Some(None),
        Some(value) => drilldown::canonical_non_negative(value).map(Some),
    };
    let frames = match query.get("frames") {
        None => None,
        Some(value) => {
            let digits =
                (1..=2).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit());
            let count: f64 = value.parse().ok().filter(|_| digits)?;
            if !(1.0..=16.0).contains(&count) {
                return None;
            }
            Some(count)
        }
    };
    let session = query.get("sessionId")?;
    let video_ref = query.get("videoRef")?;
    if !drilldown::valid_opaque_id(session, 128) || !drilldown::valid_opaque_id(video_ref, 4096) {
        return None;
    }
    Some((
        session.clone(),
        video_ref.clone(),
        crate::video_bridge_runtime::FocusBounds {
            start_seconds: number("start")?,
            end_seconds: number("end")?,
        },
        frames,
    ))
}

/// The internal `POST`: a JSON entry stored for the principal.
async fn internal_store(
    principal: String,
    headers: &HeaderMap,
    body: axum::body::Body,
) -> Response {
    let json_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("application/json"));
    if !json_type {
        return invalid(
            StatusCode::BAD_REQUEST,
            "Video Bridge drill-down requires application/json",
        );
    }
    let too_large = || {
        invalid(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Video Bridge drill-down payload is too large",
        )
    };
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok());
    if declared.is_some_and(|length| length > drilldown::MAX_BODY_BYTES as u64) {
        return too_large();
    }
    let Ok(bytes) = to_bytes(body, drilldown::MAX_BODY_BYTES).await else {
        return too_large();
    };
    let parsed = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|body| drilldown::parse_post_body(&body));
    let Some((session, video_ref, value)) = parsed else {
        return invalid(
            StatusCode::BAD_REQUEST,
            "Video Bridge drill-down payload is invalid",
        );
    };
    // Decoding and re-encoding the frames is CPU work.
    let prepared = tokio::task::spawn_blocking(move || {
        drilldown::prepare(
            &principal,
            &session,
            &video_ref,
            &value,
            drilldown::ROUTE_LIMITS,
            crate::video_bridge_media::normalize_drilldown_jpeg,
        )
    })
    .await;
    match prepared {
        Ok(Ok(prepared)) => {
            INTERNAL_CACHE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .commit(prepared, now_ms());
            no_store((StatusCode::CREATED, Json(json!({"stored": true}))).into_response())
        }
        Ok(Err(_)) => invalid(
            StatusCode::BAD_REQUEST,
            "Video Bridge drill-down payload is invalid",
        ),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": {
                "message": "Video Bridge drill-down could not be stored",
                "type": "server_error",
            }})),
        )
            .into_response(),
    }
}

/// `GET|POST|DELETE /api/modality-bridge/video/drilldown`.
pub async fn video_drilldown(request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let Some(principal) = internal_principal(&parts) else {
        return invalid(
            StatusCode::FORBIDDEN,
            "This endpoint requires an authenticated internal loopback request",
        );
    };
    let raw = parts.uri.query();
    if parts.method == axum::http::Method::GET {
        let Some((session, video_ref, focus, frames)) = internal_query(raw) else {
            return invalid(
                StatusCode::BAD_REQUEST,
                "Invalid Video Bridge drill-down query",
            );
        };
        let found = INTERNAL_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&principal, &session, &video_ref, focus, frames, now_ms());
        return match found {
            Some(found) => no_store(Json(found.to_json()).into_response()),
            None => invalid(
                StatusCode::NOT_FOUND,
                "Video Bridge drill-down result was not found",
            ),
        };
    }
    if parts.method == axum::http::Method::DELETE {
        let session = drilldown::strict_query(raw, &["sessionId"])
            .and_then(|query| query.get("sessionId").cloned())
            .filter(|session| drilldown::valid_opaque_id(session, 128));
        let Some(session) = session else {
            return invalid(StatusCode::BAD_REQUEST, "A canonical sessionId is required");
        };
        let removed = INTERNAL_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear_session(&principal, &session, now_ms());
        return Json(json!({"removed": removed})).into_response();
    }
    if parts.method != axum::http::Method::POST {
        return invalid(
            StatusCode::METHOD_NOT_ALLOWED,
            "Invalid Video Bridge drill-down method",
        );
    }
    internal_store(principal, &parts.headers, body).await
}

/// Legacy `CORS_HEADERS`.
fn cors(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        "access-control-allow-methods",
        HeaderValue::from_static("GET, POST, PUT, DELETE, PATCH, OPTIONS"),
    );
    headers.insert(
        "access-control-allow-headers",
        HeaderValue::from_static(
            "Content-Type, Authorization, x-api-key, x-connection-id, idempotency-key, prefer, anthropic-version, x-omniroute-connection, X-OmniRoute-Lease-Owner, X-OmniRoute-Lease-Generation, x-internal-test, accept",
        ),
    );
    response
}

/// Legacy `corsJson`.
fn cors_json(status: StatusCode, body: serde_json::Value) -> Response {
    cors(no_store((status, Json(body)).into_response()))
}

/// Legacy `corsError` (`buildErrorBody` with a type).
fn cors_error(status: StatusCode, message: &str, kind: &str) -> Response {
    let code = crate::public_error::error_info(status.as_u16()).1;
    cors_json(
        status,
        json!({"error": {"message": message, "type": kind, "code": code}}),
    )
}

/// Legacy `isVideoBridgeDrilldownRemoteAccessEnabled`.
fn remote_access_enabled() -> bool {
    std::env::var("OMNIROUTE_VIDEO_BRIDGE_DRILLDOWN_REMOTE_ENABLED").is_ok_and(|value| {
        matches!(
            value.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// The calling client key's id (legacy `resolvePrincipal`).
async fn consumer_principal(
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<String, Box<Response>> {
    let required = || {
        Box::new(cors_error(
            StatusCode::UNAUTHORIZED,
            "Authentication is required",
            "authentication_required",
        ))
    };
    if crate::policy::extract_candidate(headers, ProviderProtocol::OpenAi).is_none() {
        return Err(required());
    }
    let control_clients = match &state.control_plane {
        Some(control) => match control.client_policies().await {
            Ok(policies) => policies,
            Err(_) => {
                return Err(Box::new(cors_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Client key policy unavailable",
                    "server_error",
                )))
            }
        },
        None => None,
    };
    let clients = control_clients.as_deref().unwrap_or(state.clients.as_ref());
    let Some(policy) = clients.authenticate(headers, ProviderProtocol::OpenAi) else {
        return Err(Box::new(cors_error(
            StatusCode::UNAUTHORIZED,
            "The provided API key is invalid",
            "authentication_required",
        )));
    };
    policy
        .identity()
        .map(|identity| identity.id.to_string())
        .ok_or_else(required)
}

/// Legacy `NonNegativeNumberSchema` of the public route.
fn query_number(value: &str) -> Option<f64> {
    let parsed = drilldown::js_number_text(value);
    ((1..=64).contains(&value.encode_utf16().count()) && parsed.is_finite() && parsed >= 0.0)
        .then_some(parsed)
}

/// Legacy `BoundedIntSchema`.
fn query_integer(value: &str) -> Option<usize> {
    if (1..=9).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit()) {
        value.parse().ok()
    } else {
        None
    }
}

/// Legacy `ReadQuerySchema` (strict) of the public route.
fn consumer_query(
    query: &std::collections::HashMap<String, String>,
    handle: String,
) -> Option<(String, drilldown::PageQuery)> {
    let allowed = ["end", "frames", "handle", "page", "start", "variant"];
    if query.keys().any(|key| !allowed.contains(&key.as_str())) {
        return None;
    }
    let number = |name: &str| match query.get(name) {
        None => Some(None),
        Some(value) => query_number(value).map(Some),
    };
    let frame_count = match query.get("frames") {
        None => None,
        Some(value) => Some(query_integer(value).filter(|count| (1..=8).contains(count))?),
    };
    let page = match query.get("page") {
        None => 0,
        Some(value) => query_integer(value)?,
    };
    let variant = match query.get("variant") {
        None => None,
        Some(value) => Some(drilldown::Variant::parse(value)?),
    };
    Some((
        handle,
        drilldown::PageQuery {
            focus: crate::video_bridge_runtime::FocusBounds {
                start_seconds: number("start")?,
                end_seconds: number("end")?,
            },
            frame_count,
            page,
            variant,
        },
    ))
}

/// `GET|DELETE /api/v1/video-bridge/drilldown`.
pub async fn video_drilldown_consumer(
    State(state): State<ProxyState>,
    request: Request,
) -> Response {
    if !remote_access_enabled() {
        return cors_error(
            StatusCode::FORBIDDEN,
            "Video Bridge drill-down remote access is disabled",
            "feature_disabled",
        );
    }
    let (parts, _) = request.into_parts();
    if parts.method != axum::http::Method::GET && parts.method != axum::http::Method::DELETE {
        return cors_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method not allowed",
            "invalid_request",
        );
    }
    let principal = match consumer_principal(&state, &parts.headers).await {
        Ok(principal) => principal,
        Err(refusal) => return *refusal,
    };
    // Legacy `queryRecord`: the last value of a repeated name wins.
    let query: std::collections::HashMap<String, String> =
        url::form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let handle = query.get("handle").cloned().filter(|handle| {
        handle.len() == 64
            && handle
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    });
    if parts.method == axum::http::Method::DELETE {
        let Some(handle) = handle.filter(|_| query.len() == 1) else {
            return cors_error(
                StatusCode::BAD_REQUEST,
                "A valid drill-down handle is required",
                "invalid_request",
            );
        };
        let removed = LIFECYCLE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .delete(&principal, &handle, now_ms());
        return cors_json(StatusCode::OK, json!({"removed": removed}));
    }
    let Some((handle, page_query)) = handle.and_then(|handle| consumer_query(&query, handle))
    else {
        return cors_error(
            StatusCode::BAD_REQUEST,
            "Invalid Video Bridge drill-down query",
            "invalid_request",
        );
    };
    let page = tokio::task::spawn_blocking(move || {
        LIFECYCLE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .resolve(&principal, &handle, page_query, now_ms())
    })
    .await
    .ok()
    .flatten();
    match page {
        Some(page) => cors_json(StatusCode::OK, page.to_json()),
        None => cors_error(
            StatusCode::NOT_FOUND,
            "Video Bridge drill-down result was not found",
            "not_found",
        ),
    }
}

/// `OPTIONS /api/v1/video-bridge/drilldown` (legacy `handleCorsOptions`).
pub async fn video_drilldown_options() -> Response {
    cors(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod drilldown_route_tests {
    use super::*;

    #[test]
    fn internal_queries_follow_the_legacy_schema() {
        let (session, video_ref, focus, frames) =
            internal_query(Some("sessionId=s1&videoRef=v1&start=1.5&frames=4")).unwrap();
        assert_eq!((session.as_str(), video_ref.as_str()), ("s1", "v1"));
        assert_eq!(focus.start_seconds, Some(1.5));
        assert_eq!(focus.end_seconds, None);
        assert_eq!(frames, Some(4.0));
        assert!(internal_query(Some("sessionId=s1")).is_none());
        assert!(internal_query(Some("sessionId=s1&videoRef=v1&frames=17")).is_none());
        assert!(internal_query(Some("sessionId=s1&videoRef=v1&frames=04x")).is_none());
        assert!(internal_query(Some("sessionId=s1&videoRef=v1&start=-1")).is_none());
        assert!(internal_query(Some("sessionId=s1&videoRef=v1&extra=1")).is_none());
        assert!(internal_query(Some("sessionId=s1&sessionId=s2&videoRef=v1")).is_none());
    }

    #[test]
    fn consumer_queries_follow_the_legacy_schema() {
        let handle = "a".repeat(64);
        let parse = |raw: &str| {
            let query: std::collections::HashMap<String, String> =
                url::form_urlencoded::parse(raw.as_bytes())
                    .into_owned()
                    .collect();
            consumer_query(&query, handle.clone())
        };
        let (_, query) = parse("frames=8&page=2&variant=preview&start=1").unwrap();
        assert_eq!(query.frame_count, Some(8));
        assert_eq!(query.page, 2);
        assert_eq!(query.variant, Some(drilldown::Variant::Preview));
        assert_eq!(query.focus.start_seconds, Some(1.0));
        assert!(parse("frames=9").is_none());
        assert!(parse("frames=0").is_none());
        assert!(parse("page=-1").is_none());
        assert!(parse("variant=huge").is_none());
        assert!(parse("end=abc").is_none());
        assert!(parse("unknown=1").is_none());
        assert_eq!(query_number(" 2"), Some(2.0));
    }

    #[tokio::test]
    async fn the_internal_route_answers_only_token_holders_on_loopback() {
        let request = |token: Option<&str>, peer: [u8; 4]| {
            let mut builder = axum::http::Request::builder()
                .method("GET")
                .uri("/api/modality-bridge/video/drilldown?sessionId=s&videoRef=v")
                .header(PRINCIPAL_HEADER, "principal-1");
            if let Some(token) = token {
                builder = builder.header(BROKER_AUTH_HEADER, token);
            }
            let mut request = builder.body(axum::body::Body::empty()).unwrap();
            request.extensions_mut().insert(axum::extract::ConnectInfo(
                std::net::SocketAddr::from((peer, 4000)),
            ));
            request
        };
        let status = |response: Response| response.status();
        assert_eq!(
            status(video_drilldown(request(None, [127, 0, 0, 1])).await),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(video_drilldown(request(Some(broker_token()), [10, 0, 0, 1])).await),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(video_drilldown(request(Some("wrong"), [127, 0, 0, 1])).await),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(video_drilldown(request(Some(broker_token()), [127, 0, 0, 1])).await),
            StatusCode::NOT_FOUND
        );
    }
}
