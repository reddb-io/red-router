//! The daemon side of the modality bridges (legacy guardrail priorities 5 to
//! 7): the proxy hands each chat-like request (Chat Completions, Responses,
//! Anthropic Messages) to the bridges its guardrail plan and the caller leave
//! on, before the other pre-call guardrails.
//!
//! A bridge reads the calling key's model listing (the same rows its
//! `/v1/models` shows) for capabilities, combos and "usable" models, and
//! makes its model calls (vision and video frame describes on
//! `/v1/chat/completions`, audio transcriptions on
//! `/v1/audio/transcriptions`) through the daemon's own
//! router in process, as the calling key (an environment key calls as
//! `env-key`), like the legacy self-loop: `x-omniroute-disabled-guardrails` keeps the sub-call from
//! re-entering the bridge, `x-omniroute-compression: off` keeps compression
//! away from the media payload, and the in-process [`BridgeCall`] marker
//! skips the client's concurrency permit the parent request already holds
//! (the legacy admission bypass). Product client keys have no per-key
//! listing, so the bridges stand aside for them.

use crate::audio_bridge::AudioHost;
use crate::control_plane::batches_api::BatchPrincipal;
use crate::vision_bridge::{CatalogRow, VisionCatalog, VisionHost};
use crate::{guardrails, policy, ProxyState};
use axum::body::{to_bytes, Body};
use axum::http::header;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

/// The largest model answer a bridge reads.
const MAX_ANSWER_BYTES: usize = 16 * 1024 * 1024;

/// Marks an in-process bridge sub-call (no HTTP client can set it).
#[derive(Clone, Copy, Debug)]
pub(crate) struct BridgeCall;

/// The router, as the calling key.
struct RouterHost<'a> {
    state: &'a ProxyState,
    principal: Arc<str>,
}

impl VisionHost for RouterHost<'_> {
    async fn complete(&self, body: Value) -> Result<(u16, String), String> {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .header(
                "x-omniroute-disabled-guardrails",
                crate::vision_bridge::GUARDRAIL,
            )
            .header("x-omniroute-compression", "off")
            .body(Body::from(body.to_string()))
            .map_err(|error| error.to_string())?;
        request
            .extensions_mut()
            .insert(BatchPrincipal(self.principal.clone()));
        request.extensions_mut().insert(BridgeCall);
        let response = match crate::router(self.state.clone()).oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), MAX_ANSWER_BYTES)
            .await
            .map_err(|_| "Vision API answer could not be read".to_owned())?;
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }

    async fn fetch_image(&self, url: &str) -> Result<(Vec<u8>, String), String> {
        crate::cursor_images::fetch(url).await
    }
}

impl AudioHost for RouterHost<'_> {
    async fn transcribe(&self, body: Vec<u8>, boundary: String) -> Result<(u16, String), String> {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/audio/transcriptions")
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header(header::ACCEPT, "application/json")
            .body(Body::from(body))
            .map_err(|error| error.to_string())?;
        request
            .extensions_mut()
            .insert(BatchPrincipal(self.principal.clone()));
        request.extensions_mut().insert(BridgeCall);
        let response = match crate::router(self.state.clone()).oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), MAX_ANSWER_BYTES)
            .await
            .map_err(|_| "Audio transcription answer could not be read".to_owned())?;
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }

    async fn fetch_clip(&self, url: &str) -> Result<(Vec<u8>, String), String> {
        crate::cursor_images::fetch_limited(url, false, crate::audio_bridge::MAX_REMOTE_BYTES).await
    }

    fn boundary_suffix(&self) -> String {
        crate::request_uuid_v4()
            .map(|id| id.replace('-', ""))
            .unwrap_or_default()
    }
}

impl crate::video_bridge::VideoHost for RouterHost<'_> {
    async fn fetch_video(&self, url: &str) -> Result<Vec<u8>, String> {
        crate::cursor_images::fetch_limited(url, false, crate::video_bridge::MAX_BYTES)
            .await
            .map(|(bytes, _)| bytes)
    }
}

/// The calling key's principal for in-process calls.
fn principal(policy: &policy::ClientPolicy) -> Arc<str> {
    policy
        .identity()
        .map_or_else(|| Arc::from("env-key"), |identity| identity.id.clone())
}

/// The calling key's listed models as the vision bridge sees them.
async fn vision_catalog(state: &ProxyState, policy: &policy::ClientPolicy) -> VisionCatalog {
    let catalog = match &state.control_plane {
        Some(control) => Some(control.model_catalog().await),
        None => crate::catalog::bundled_catalog().ok(),
    };
    let rows = match catalog {
        Some(catalog) => crate::listed_models_for(state, policy, &catalog, false)
            .await
            .ok(),
        None => None,
    };
    VisionCatalog {
        principal: principal(policy).to_string(),
        rows: rows.map(|models| {
            models
                .into_iter()
                .map(|model| CatalogRow {
                    audio: model
                        .input_modalities
                        .as_ref()
                        .map(|inputs| inputs.iter().any(|input| input == "audio")),
                    video: model
                        .input_modalities
                        .as_ref()
                        .map(|inputs| inputs.iter().any(|input| input == "video")),
                    vision: model
                        .capabilities
                        .as_ref()
                        .and_then(|capabilities| capabilities.flags.get("vision").copied()),
                    id: model.id,
                    members: model.members,
                })
                .collect()
        }),
    }
}

/// What the bridges did to one request.
#[derive(Default)]
pub(crate) struct Bridged {
    /// Whether a bridge rewrote the body.
    pub(crate) modified: bool,
    /// The legacy `x-omniroute-modality-bridge` answer header.
    pub(crate) header: Option<String>,
    /// A video description rendered a transcript (legacy
    /// `videoBridgeObserved`).
    pub(crate) video_observed: bool,
}

/// Runs the bridges the guardrail context leaves on, in its order.
pub(crate) async fn run_bridges(
    state: &ProxyState,
    policy: &policy::ClientPolicy,
    context: &guardrails::Context,
    body: &mut Value,
) -> Bridged {
    let bridges = context.bridges();
    if bridges.is_empty() || state.product_client_keys {
        return Bridged::default();
    }
    let settings = match &state.control_plane {
        Some(control) => control.modality_bridge_settings().await,
        None => crate::modality_bridge::ModalityBridgeSettings::default(),
    };
    let mut modified = false;
    let mut video_observed = false;
    let mut segments = Vec::new();
    let mut catalog = None;
    let host = RouterHost {
        state,
        principal: principal(policy),
    };
    for bridge in bridges {
        let wanted = match bridge {
            guardrails::VISION_BRIDGE => crate::vision_bridge::wants(body, &settings),
            guardrails::AUDIO_BRIDGE => crate::audio_bridge::wants(body, &settings),
            guardrails::VIDEO_BRIDGE => crate::video_bridge::wants(body, &settings),
            _ => false,
        };
        if !wanted {
            continue;
        }
        if catalog.is_none() {
            catalog = Some(vision_catalog(state, policy).await);
        }
        let Some(catalog) = catalog.as_ref() else {
            continue;
        };
        match bridge {
            guardrails::VISION_BRIDGE => {
                let outcome = crate::vision_bridge::run(body, &settings, catalog, &host).await;
                modified |= outcome.modified();
                segments.extend(outcome.header_segment());
            }
            guardrails::AUDIO_BRIDGE => {
                let outcome = crate::audio_bridge::run(body, &settings, catalog, &host).await;
                modified |= outcome != crate::audio_bridge::AudioOutcome::Unchanged;
                segments.extend(outcome.header_segment());
            }
            _ => {
                // The video runtime runs in process (no broker).
                let runtime = crate::video_bridge::Runtime(
                    crate::video_bridge_runtime::SystemRunner::default(),
                );
                let outcome =
                    crate::video_bridge::run(body, &settings, catalog, &host, &runtime).await;
                modified |= outcome.modified();
                video_observed |= outcome.observed();
                segments.extend(outcome.header_segment());
            }
        }
    }
    Bridged {
        modified,
        header: (!segments.is_empty()).then(|| segments.join(", ")),
        video_observed,
    }
}
