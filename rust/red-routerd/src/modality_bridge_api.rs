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
