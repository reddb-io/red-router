//! RedRouter's Rust proxy and production-backend migration target.
mod a2a;
mod a2a_skills;
mod account_health;
pub mod account_rotation;
pub mod accounting;
mod acp;
mod anthropic_stream;
pub mod antigravity_headers;
mod antigravity_translation;
mod audio_speech;
mod audio_transcription;
mod audio_translation;
pub mod audit_export;
mod availability;
mod body_limits;
pub mod catalog;
mod catalog_capabilities;
mod catalog_combo_routing;
mod catalog_listing;
mod catalog_order;
pub mod catalog_version;
mod catalog_visibility;
mod circuit;
pub mod claude_adaptive_thinking;
pub mod claude_classifier_compat;
pub mod client_key_catalog;
pub mod client_key_limits;
mod cline;
mod cloud_agents;
mod codebuddy;
mod codex_identity;
mod codex_images;
mod codex_request;
mod codex_stream_peek;
mod codex_tokens;
mod codex_turn_state;
mod codex_websocket;
mod compression_aggressive;
mod compression_body;
mod compression_caveman;
mod compression_ccr;
mod compression_codex_responses;
mod compression_headroom;
mod compression_lossless;
mod compression_plan;
mod compression_relevance;
mod compression_rtk;
mod compression_stats;
mod compression_ultra;
mod conductor;
mod context_compaction;
pub mod control_plane;
mod cooldown_retry;
mod credential_health;
pub mod credential_masker;
pub mod credential_patterns;
mod cursor;
mod cursor_images;
mod gemini_client_translation;
mod gemini_translation;
mod issue_agent;
mod plugin_host;
mod plugins;
#[doc(hidden)]
pub use cursor_images::allow_loopback_image_urls;
mod cursor_proto;
mod cursor_text;
mod cursor_tools;
mod daily_quota_reset;
pub mod data_paths;
pub mod error_config;
pub mod error_path_redaction;
pub mod error_sanitization;
pub mod error_text_classification;
pub mod fastllm_control;
pub mod fastllm_plan;
pub mod fastllm_supervisor;
mod fish_audio;
mod gitlab_duo;
mod global_settings;
mod google_service_account;
mod guardrail_filters;
// The Vertex AI service-account account (rows 4, 5 and 11).
mod guardrail_pii;
mod guardrails;
mod icon_url;
mod idempotency;
mod image_edit;
mod image_generation;
mod in_flight;
pub mod ip_utils;
mod jina_ai;
pub mod json_hash;
mod kafka_export;
mod kimi_coding;
mod kiro;
mod kiro_eventstream;
mod kiro_stream;
mod learned_capabilities;
pub mod legacy_a2a;
pub mod legacy_aliases;
pub mod legacy_archive;
pub mod legacy_batches;
pub mod legacy_capability_overrides;
pub mod legacy_cli_tokens;
pub mod legacy_cloud_agents;
mod legacy_compression;
pub mod legacy_cutover;
pub mod legacy_fallback_chains;
pub mod legacy_keys;
pub mod legacy_log_exports;
pub mod legacy_mcp;
pub mod legacy_memories;
mod legacy_model_index;
pub mod legacy_models;
pub mod legacy_oidc;
pub mod legacy_payload_rules;
pub mod legacy_plugins;
pub mod legacy_preflight;
pub mod legacy_prometheus;
pub mod legacy_provider_nodes;
pub mod legacy_providers;
pub mod legacy_proxy_registry;
pub mod legacy_quota;
pub mod legacy_quota_pools;
pub mod legacy_radar;
pub mod legacy_registered_keys;
pub mod legacy_relay;
pub mod legacy_routing;
pub mod legacy_session_leases;
pub mod legacy_settings;
pub mod legacy_skills;
pub mod legacy_tables;
pub mod legacy_tenant_users;
pub mod legacy_usage_sinks;
pub mod legacy_video_jobs;
pub mod legacy_webhooks;
pub mod live_events;
mod local_device_tts;
mod log_redaction;
mod login_guard;
pub mod mcp_stdio;
mod memory;
mod memory_tools;
// The client translator of an attempt, and the Anthropic Messages client
// translators it runs through the OpenAI chat hub (some of their accessors
// have no caller yet).
mod client_translation;
mod client_usage_buffer;
#[allow(dead_code)]
mod messages_client_translation;
mod mistral_ambiguous_auth;
mod model_alias_response;
mod model_endpoint_policy;
mod model_permissions;
mod model_scope_providers;
pub mod model_specs;
mod moderations;
mod muse_code;
mod muse_spark_web;
mod native_usage;
mod no_thinking_alias;
pub mod non_retryable_upstream;
mod oidc;
mod openai_content;
mod opencode_geo_block;
pub mod opencode_go;
mod tenant_password;
mod usage_store;
mod vertex;
mod web_tools;
// The preset helpers are only called by the tests; the dashboard fills presets.
#[cfg_attr(not(test), allow(dead_code))]
mod otlp_logs;
mod output_token_budget;
// Non-transparent routing (bare model names, provider priority, the tenant
// routing policy); the profile and tenant-row parts are not wired yet.
#[cfg_attr(not(test), allow(dead_code))]
mod bare_models;
pub mod gateway_presets;
mod payload_rules;
mod policy;
pub mod product;
pub mod product_combo;
pub mod product_provider;
pub mod prometheus_text;
mod provider_cooldown;
pub mod provider_error_rules;
mod provider_images;
mod provider_inference;
mod provider_quota;
mod provider_routes;
pub mod proxy_echo_target;
pub mod proxy_family;
pub mod public_error;
mod qoder;
mod qoder_cn;
pub mod quota_reset_parsing;
pub mod quota_text_cooldowns;
mod reasoning_input_policy;
mod reasoning_placeholder;
mod reasoning_replay;
pub mod reconcile;
mod request_cap;
mod request_dedup;
mod request_log;
mod request_queue;
mod request_resource_errors;
mod request_tool_loop;
mod resilience;
// The exact-match response cache rules; the fuzzy-cache helpers are not
// used yet.
mod media_providers;
#[cfg_attr(not(test), allow(dead_code))]
mod response_cache;
mod responses_adapter;
// The Responses client through the Chat hub: the translators the client
// translator runs (`client_translation`).
mod responses_client_stream;
mod responses_client_translation;
pub mod responses_helpers;
mod responses_input_sanitizer;
pub mod responses_request;
mod responses_state;
pub mod responses_stream;
pub mod responses_stream_pure;
pub mod responses_stream_state;
pub mod responses_stream_support;
pub mod responses_tool_identity;
pub mod retained_size;
mod role_normalizer;
mod route_explain;
mod routing_events;
#[cfg_attr(not(test), allow(dead_code))]
mod routing_policy;
mod search_providers;
pub mod self_service;
mod session_stickiness;
pub mod shared_budget;
pub mod shared_usage;
mod shared_wallet_credits;
mod skill_builtins;
mod skill_injection;
mod skills;
pub mod spa;
mod speech_providers;
mod spend_windows;
pub mod storage;
pub mod stream_error_format;
mod stream_failure_projection;
mod stream_recovery;
pub mod stream_terminal;
mod strict_system_hoist;
mod strip_model_prefix;
mod text_completion;
mod token_count;
mod tool_call_ids;
mod tool_fence;
mod transcription_providers;
// The loop keeps the legacy result fields (usage, termination) it does not
// report yet.
#[cfg_attr(not(test), allow(dead_code))]
mod tool_loop;
mod tool_schemas;
mod translation;
mod upstream_error_payload;
pub mod url_sanitize;
mod usage_client_filter;
pub mod usage_command;
mod usage_outbox;
mod usage_stream;
// The bridges (row 15) record their uses and read the runtime settings.
#[allow(dead_code)]
mod modality_bridge;
// The bridge guardrails (row 15) and their daemon side.
mod audio_bridge;
mod bridge_cache;
mod media_parts;
mod modality_bridge_host;
mod video_bridge;
mod video_bridge_drilldown;
mod video_bridge_media;
mod vision_bridge;
// The video bridge runtime (row 15): the bridge uses its frame half; the
// audio-track half has no caller (the legacy default path runs no
// speech-to-text).
#[allow(dead_code)]
mod video_bridge_runtime;
mod webhook_integrations;
mod wildcard_router;
mod ws_bridge;
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Path, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use control_plane::catalog_effort;
use control_plane::feature_flags::{CatalogFlags, Prefix as CatalogPrefix};
use futures_util::{stream, stream::BoxStream, stream::FuturesUnordered, StreamExt};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    sync::{
        atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_PROVIDER_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_IN_FLIGHT: usize = 64;
const MAX_ROUTE_TARGETS: usize = 8;
const NO_ROUTE_TARGET: usize = usize::MAX;
const HEADER_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_IMAGE_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const IMAGE_RESPONSE_TIMEOUT: Duration = Duration::from_secs(300);
const ANTIGRAVITY_CREDITS_RETRY_TIMEOUT: Duration = Duration::from_secs(30);
const PROVIDER_ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(2);
const RED_ROUTER_CATALOG_VERSION: &str = "x-redrouter-catalog-version";
const RED_ROUTER_SERVED_MODEL: &str = "x-redrouter-served-model";

fn public_endpoint_query(url: &reqwest::Url) -> bool {
    url.query_pairs().all(|(name, _)| {
        !matches!(
            name.to_ascii_lowercase().replace('-', "_").as_str(),
            "key"
                | "api_key"
                | "apikey"
                | "token"
                | "access_token"
                | "secret"
                | "signature"
                | "sig"
                | "credential"
                | "password"
                | "auth"
                | "authorization"
        )
    })
}
const ROUTING_STRATEGIES: &[&str] = &[
    "priority",
    "auto",
    "fill-first",
    "round-robin",
    "weighted",
    "random",
    "strict-random",
    "least-used",
    "p2c",
    "cost-optimized",
    "context-optimized",
    "cache-optimized",
    "context-relay",
    "fusion",
    "pipeline",
    "reset-aware",
    "reset-window",
    "headroom",
    "quota-weighted",
    "lkgp",
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum AntigravityCreditsMode {
    #[default]
    Off,
    Retry,
    Always,
}

struct BufferedProviderResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Option<Bytes>,
}

enum ProviderResponse {
    Streaming(reqwest::Response),
    Buffered(BufferedProviderResponse),
}

impl ProviderResponse {
    fn status(&self) -> StatusCode {
        match self {
            Self::Streaming(response) => response.status(),
            Self::Buffered(response) => response.status,
        }
    }

    fn headers(&self) -> &HeaderMap {
        match self {
            Self::Streaming(response) => response.headers(),
            Self::Buffered(response) => &response.headers,
        }
    }

    fn error_body(&self) -> Option<&[u8]> {
        match self {
            Self::Streaming(_) => None,
            Self::Buffered(response) => response.body.as_deref(),
        }
    }

    fn into_streaming(self) -> Option<reqwest::Response> {
        match self {
            Self::Streaming(response) => Some(response),
            Self::Buffered(_) => None,
        }
    }

    fn into_body_stream(self) -> Option<BoxStream<'static, Result<Bytes, reqwest::Error>>> {
        match self {
            Self::Streaming(response) => Some(response.bytes_stream().boxed()),
            Self::Buffered(response) => response
                .body
                .map(|body| stream::once(async move { Ok(body) }).boxed()),
        }
    }
}

fn inspectable_provider_error(status: StatusCode) -> bool {
    matches!(status.as_u16(), 400 | 401 | 402 | 403 | 404 | 429)
}

async fn inspect_provider_response(response: reqwest::Response) -> ProviderResponse {
    if !inspectable_provider_error(response.status()) {
        return ProviderResponse::Streaming(response);
    }
    buffer_provider_error(response).await
}

async fn buffer_provider_error(response: reqwest::Response) -> ProviderResponse {
    let status = response.status();
    let headers = response.headers().clone();
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PROVIDER_ERROR_BODY_BYTES as u64)
    {
        return ProviderResponse::Buffered(BufferedProviderResponse {
            status,
            headers,
            body: None,
        });
    }
    let read = async move {
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| ())?;
            if bytes.len().saturating_add(chunk.len()) > MAX_PROVIDER_ERROR_BODY_BYTES {
                return Err(());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok::<_, ()>(Bytes::from(bytes))
    };
    let body = match tokio::time::timeout(PROVIDER_ERROR_BODY_TIMEOUT, read).await {
        Ok(Ok(body)) => Some(body),
        _ => None,
    };
    ProviderResponse::Buffered(BufferedProviderResponse {
        status,
        headers,
        body,
    })
}

fn antigravity_payload(
    payload: &[u8],
    enabled: bool,
    session: Option<antigravity_translation::AccountSession>,
) -> Result<Vec<u8>, ()> {
    let mut value = serde_json::from_slice::<serde_json::Value>(payload).map_err(|_| ())?;
    antigravity_translation::ensure_session(&mut value, session)?;
    let object = value.as_object_mut().ok_or(())?;
    object.remove("enabledCreditTypes");
    if enabled {
        object.insert(
            "enabledCreditTypes".to_owned(),
            serde_json::json!(["GOOGLE_ONE_AI"]),
        );
    }
    serde_json::to_vec(&value).map_err(|_| ())
}

#[derive(Clone)]
pub struct ProxyState {
    client: reqwest::Client,
    upstream: reqwest::Url,
    client_key: Arc<str>,
    provider_key: HeaderValue,
    permits: Arc<Semaphore>,
    routes: Arc<HashMap<String, Arc<ModelRoute>>>,
    clients: Arc<policy::ClientPolicies>,
    product_connection: Option<product::ProductConnection>,
    product_client_keys: bool,
    product_fallbacks: Arc<Vec<ProductFallback>>,
    product_combo: Option<product_combo::ProductCombo>,
    control_plane: Option<control_plane::ControlPlane>,
    native_usage_reporting: bool,
    antigravity_credits_mode: AntigravityCreditsMode,
}

#[derive(Clone)]
pub(crate) struct LiveProvider {
    client: reqwest::Client,
    upstream: reqwest::Url,
    provider_key: HeaderValue,
    custom_headers: HeaderMap,
    provider_id: Option<Arc<str>>,
    provider_name: Option<Arc<str>>,
    antigravity_project: Option<Arc<str>>,
    antigravity_account: Option<antigravity_translation::AccountSession>,
    antigravity_profile: crate::antigravity_headers::ClientProfile,
    claude_identity: Option<Arc<ClaudeIdentity>>,
    /// The ChatGPT workspace a Codex account is bound to (legacy
    /// `providerSpecificData.workspaceId`).
    codex_account: Option<Arc<codex_request::CodexAccount>>,
    /// A Kiro account's auth method and profile ARN.
    kiro_account: Option<Arc<kiro::KiroAccount>>,
    /// A Cursor account with privacy (ghost) mode off (legacy
    /// `providerSpecificData.ghostMode === false`).
    cursor_ghost_off: bool,
    tenant_id: Arc<str>,
    protocol: ProviderProtocol,
    auth_scheme: ProviderAuthScheme,
    credential_expires_at_unix: i64,
    rate_limit_scope: resilience::RateLimitScope,
    circuit: Option<Arc<circuit::ProviderCircuit>>,
    availability: Option<Arc<availability::ProviderAvailability>>,
    in_flight: Arc<AtomicUsize>,
    /// The account's concurrency cap (legacy `max_concurrent`).
    max_concurrent: Option<usize>,
}

#[derive(Clone)]
pub(crate) struct ClaudeIdentity {
    pub(crate) device_id: Arc<str>,
    pub(crate) account_uuid: Arc<str>,
    pub(crate) session_id: Arc<str>,
}

struct ProductFallback {
    connection: product::ProductConnection,
    provider_key: HeaderValue,
}

/// The request log of one proxied request: its id, the caller and what it
/// asked for, and a counter numbering its attempts across combo passes.
struct RequestLogger {
    control: control_plane::ControlPlane,
    request_id: String,
    tenant_id: String,
    key_id: String,
    protocol: &'static str,
    requested_model: String,
    stream: bool,
    attempts: std::sync::atomic::AtomicI64,
    /// The last successful attempt, written when the response body ends.
    pending: std::sync::Arc<std::sync::Mutex<Option<request_log::Pending>>>,
    /// The routing strategy of the request's routing events.
    strategy: &'static str,
    /// The combo a combo request's dashboard events name.
    combo_name: Option<String>,
    /// When the request began (legacy combo `startTime`).
    started: std::time::Instant,
    /// The attempt the live dashboard shows in flight.
    live_attempt: std::sync::Mutex<Option<live_events::AttemptStart>>,
}

impl Drop for RequestLogger {
    fn drop(&mut self) {
        // An attempt the request abandoned before it was recorded still ends
        // on the dashboard, so its in-flight entry does not latch.
        let open = self.live_attempt.get_mut().ok().and_then(Option::take);
        if let Some(open) = open {
            live_events::attempt_finished(
                &open,
                None,
                "Request aborted",
                self.combo_name.as_deref(),
                u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            );
        }
    }
}

impl RequestLogger {
    /// Legacy chat core `request.started` and, inside a combo,
    /// `combo.target.attempt` for the attempt about to be sent.
    fn start_attempt(&self, target_index: usize, provider: Option<&str>, model: &str) {
        let start = live_events::AttemptStart {
            id: format!(
                "{}-{}",
                self.request_id,
                self.attempts.load(std::sync::atomic::Ordering::Relaxed)
            ),
            target_index,
            provider: provider.unwrap_or_default().to_owned(),
            model: model.to_owned(),
            started: std::time::Instant::now(),
        };
        live_events::attempt_started(&start, self.combo_name.as_deref(), self.strategy);
        let previous = self
            .live_attempt
            .lock()
            .ok()
            .and_then(|mut slot| slot.replace(start));
        if let Some(previous) = previous {
            live_events::attempt_finished(
                &previous,
                None,
                "Request aborted",
                self.combo_name.as_deref(),
                u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        provider: Option<&str>,
        provider_id: Option<&str>,
        model: &str,
        status: u16,
        error: &str,
        started: std::time::Instant,
        usage_event_id: Option<&str>,
    ) {
        let attempt = self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let live = self
            .live_attempt
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(live) = live {
            live_events::attempt_finished(
                &live,
                Some(status),
                error,
                self.combo_name.as_deref(),
                u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            );
        }
        // A later attempt means the earlier success was not the answer.
        let earlier = self.pending.lock().ok().and_then(|mut slot| slot.take());
        if let Some(mut earlier) = earlier {
            earlier.finish(request_log::SUPERSEDED);
        }
        let attempt = request_log::Attempt {
            id: format!("{}-{attempt}", self.request_id),
            created_at_unix_ms: unix_time_ms(),
            request_id: self.request_id.clone(),
            attempt,
            tenant_id: self.tenant_id.clone(),
            key_id: self.key_id.clone(),
            protocol: self.protocol,
            requested_model: self.requested_model.clone(),
            model: model.to_owned(),
            provider: provider.unwrap_or_default().to_owned(),
            provider_id: provider_id.unwrap_or_default().to_owned(),
            status,
            error: error.to_owned(),
            duration_ms: i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            stream: self.stream,
            usage_event_id: usage_event_id.unwrap_or_default().to_owned(),
            ttft_ms: None,
        };
        if (200..300).contains(&status) {
            if let Ok(mut slot) = self.pending.lock() {
                *slot = Some(request_log::Pending::new(
                    self.control.clone(),
                    attempt,
                    started,
                    self.strategy,
                ));
                return;
            }
        }
        self.control.record_request_attempt(attempt);
    }
}

/// Attach the pending request log row to the response the client receives.
fn observe_request_log(
    response: Response,
    pending: &std::sync::Mutex<Option<request_log::Pending>>,
) -> Response {
    let Some(mut pending) = pending.lock().ok().and_then(|mut slot| slot.take()) else {
        return response;
    };
    if !response.status().is_success() {
        pending.replaced_by(response.status().as_u16());
    }
    let (parts, body) = response.into_parts();
    Response::from_parts(parts, request_log::observe(body, pending))
}

/// The request log name of a client protocol.
fn request_log_protocol(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::OpenAi => "chat",
        ProviderProtocol::OpenAiResponses => "responses",
        ProviderProtocol::Anthropic => "messages",
        ProviderProtocol::Gemini => "gemini",
        ProviderProtocol::Antigravity => "antigravity",
        ProviderProtocol::OpenAiEmbeddings => "embeddings",
        ProviderProtocol::OpenAiImages
        | ProviderProtocol::OpenAiImageEdits
        | ProviderProtocol::AntigravityImages => "images",
        ProviderProtocol::OpenAiTranscriptions => "transcriptions",
        ProviderProtocol::OpenAiSpeech => "speech",
        ProviderProtocol::OpenAiTranslations => "translations",
        ProviderProtocol::OpenAiModerations => "moderations",
        ProviderProtocol::CohereRerank => "rerank",
        ProviderProtocol::OpenAiToAnthropic
        | ProviderProtocol::OpenAiToResponses
        | ProviderProtocol::OpenAiToAntigravity
        | ProviderProtocol::OpenAiToGemini => "chat",
    }
}

enum UsageAttempt {
    Product {
        connection: product::ProductConnection,
        model: String,
        prices: Option<accounting::TokenPrices>,
        event_id: String,
    },
    Native {
        control: control_plane::ControlPlane,
        identity: policy::ClientIdentity,
        attribution: native_usage::UsageAttribution,
        provider: String,
        model: String,
        prices: Option<accounting::TokenPrices>,
        event_id: String,
        /// The provider connection that served the attempt, for quota pools.
        connection_id: Option<String>,
    },
    /// A unit-priced attempt: rerank search units, images, speech characters
    /// or transcription seconds.
    NativeUnit {
        control: control_plane::ControlPlane,
        identity: policy::ClientIdentity,
        attribution: native_usage::UsageAttribution,
        kind: native_usage::UsageKind,
        provider: String,
        model: String,
        price: Option<native_usage::UnitPrice>,
        event_id: String,
    },
}

impl UsageAttempt {
    /// The attempt with the tier the answer reported, for native accounting.
    fn with_reported_tier(mut self, reported: Option<&'static str>) -> Self {
        if let Self::Native {
            attribution,
            provider,
            ..
        } = &mut self
        {
            native_usage::apply_reported_tier(attribution, provider, reported);
        }
        self
    }

    fn event_id(&self) -> &str {
        match self {
            Self::Product { event_id, .. }
            | Self::Native { event_id, .. }
            | Self::NativeUnit { event_id, .. } => event_id,
        }
    }

    /// A media attempt (images, speech, transcriptions), whose units the
    /// accounted media paths read from the request or the answer.
    fn is_media(&self) -> bool {
        matches!(self, Self::NativeUnit { kind, .. } if *kind != native_usage::UsageKind::Rerank)
    }

    /// Settle a unit-priced attempt with its units.
    async fn record_units(self, units: u64) -> Result<(), &'static str> {
        let Self::NativeUnit {
            control,
            identity,
            attribution,
            kind,
            provider,
            model,
            price,
            event_id,
        } = self
        else {
            return Err("not a unit usage attempt");
        };
        control
            .record_native_unit_usage(
                &event_id,
                &identity,
                control_plane::NativeUnitUsageRecord {
                    kind,
                    provider: &provider,
                    model: &model,
                    units,
                    price: price.as_ref(),
                    attribution: &attribution,
                },
            )
            .await
    }

    fn into_context(
        self,
        access: Option<&product::ProductAccess>,
    ) -> Result<usage_stream::UsageContext, &'static str> {
        match self {
            Self::Product {
                connection,
                model,
                prices,
                event_id,
            } => {
                let access = access.ok_or("usage accounting unavailable")?;
                Ok(usage_stream::UsageContext::Product {
                    connection,
                    event_id,
                    key: access.key_id.clone(),
                    model,
                    prices,
                    usage_attributes: access.usage_attributes.clone(),
                })
            }
            Self::Native {
                control,
                identity,
                attribution,
                provider,
                model,
                prices,
                event_id,
                connection_id,
            } => Ok(usage_stream::UsageContext::Native {
                control,
                identity,
                attribution,
                provider,
                model,
                prices,
                event_id,
                connection_id,
            }),
            Self::NativeUnit { .. } => Err("unit usage is not a token stream"),
        }
    }

    async fn record(
        self,
        access: Option<&product::ProductAccess>,
        usage: &accounting::ChatUsage,
    ) -> Result<(), &'static str> {
        self.into_context(access)?.record(usage).await
    }
}

pub(crate) struct ProviderLoadGuard {
    counter: Arc<AtomicUsize>,
    /// The attempt's row in the in-flight view, released with the slot.
    _in_flight: Option<in_flight::InFlightGuard>,
}

impl ProviderLoadGuard {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self {
            counter,
            _in_flight: None,
        }
    }

    fn tracked(mut self, entry: Option<in_flight::InFlightGuard>) -> Self {
        self._in_flight = entry;
        self
    }
}

impl Drop for ProviderLoadGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Lock-free quota telemetry shared by every route snapshot for one provider.
/// The sequence counter gives readers a coherent multi-field view while the
/// dashboard updates the values without rebuilding routes or touching storage
/// on the request path.
pub(crate) struct TargetQuota {
    sequence: AtomicU64,
    session_remaining_ppm: AtomicI64,
    session_reset_unix_ms: AtomicI64,
    weekly_remaining_ppm: AtomicI64,
    weekly_reset_unix_ms: AtomicI64,
    limit_reached: AtomicU64,
    expires_at_unix_ms: AtomicI64,
}

#[derive(Clone, Copy)]
struct QuotaSnapshot {
    session_remaining_ppm: i64,
    session_reset_unix_ms: i64,
    weekly_remaining_ppm: i64,
    weekly_reset_unix_ms: i64,
    limit_reached: bool,
    expires_at_unix_ms: i64,
}

impl Default for TargetQuota {
    fn default() -> Self {
        Self {
            sequence: AtomicU64::new(0),
            session_remaining_ppm: AtomicI64::new(-1),
            session_reset_unix_ms: AtomicI64::new(0),
            weekly_remaining_ppm: AtomicI64::new(-1),
            weekly_reset_unix_ms: AtomicI64::new(0),
            limit_reached: AtomicU64::new(0),
            expires_at_unix_ms: AtomicI64::new(0),
        }
    }
}

impl TargetQuota {
    pub(crate) fn update(&self, quota: &storage::StoredProviderQuota) {
        self.sequence.fetch_add(1, Ordering::AcqRel);
        self.session_remaining_ppm
            .store(quota.session_remaining_ppm, Ordering::Relaxed);
        self.session_reset_unix_ms
            .store(quota.session_reset_unix_ms, Ordering::Relaxed);
        self.weekly_remaining_ppm
            .store(quota.weekly_remaining_ppm, Ordering::Relaxed);
        self.weekly_reset_unix_ms
            .store(quota.weekly_reset_unix_ms, Ordering::Relaxed);
        self.limit_reached
            .store(u64::from(quota.limit_reached), Ordering::Relaxed);
        self.expires_at_unix_ms
            .store(quota.expires_at_unix_ms, Ordering::Relaxed);
        self.sequence.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn update_model(&self, quota: &storage::StoredProviderModelQuota) {
        self.sequence.fetch_add(1, Ordering::AcqRel);
        self.session_remaining_ppm
            .store(quota.session_remaining_ppm, Ordering::Relaxed);
        self.session_reset_unix_ms
            .store(quota.session_reset_unix_ms, Ordering::Relaxed);
        self.weekly_remaining_ppm
            .store(quota.weekly_remaining_ppm, Ordering::Relaxed);
        self.weekly_reset_unix_ms
            .store(quota.weekly_reset_unix_ms, Ordering::Relaxed);
        self.limit_reached
            .store(u64::from(quota.limit_reached), Ordering::Relaxed);
        self.expires_at_unix_ms
            .store(quota.expires_at_unix_ms, Ordering::Relaxed);
        self.sequence.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn clear(&self) {
        self.sequence.fetch_add(1, Ordering::AcqRel);
        self.session_remaining_ppm.store(-1, Ordering::Relaxed);
        self.session_reset_unix_ms.store(0, Ordering::Relaxed);
        self.weekly_remaining_ppm.store(-1, Ordering::Relaxed);
        self.weekly_reset_unix_ms.store(0, Ordering::Relaxed);
        self.limit_reached.store(0, Ordering::Relaxed);
        self.expires_at_unix_ms.store(0, Ordering::Relaxed);
        self.sequence.fetch_add(1, Ordering::Release);
    }

    fn snapshot(&self, now_unix_ms: i64) -> Option<QuotaSnapshot> {
        loop {
            let before = self.sequence.load(Ordering::Acquire);
            if before & 1 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let snapshot = QuotaSnapshot {
                session_remaining_ppm: self.session_remaining_ppm.load(Ordering::Relaxed),
                session_reset_unix_ms: self.session_reset_unix_ms.load(Ordering::Relaxed),
                weekly_remaining_ppm: self.weekly_remaining_ppm.load(Ordering::Relaxed),
                weekly_reset_unix_ms: self.weekly_reset_unix_ms.load(Ordering::Relaxed),
                limit_reached: self.limit_reached.load(Ordering::Relaxed) == 1,
                expires_at_unix_ms: self.expires_at_unix_ms.load(Ordering::Relaxed),
            };
            let after = self.sequence.load(Ordering::Acquire);
            if before == after {
                return (snapshot.expires_at_unix_ms > now_unix_ms).then_some(snapshot);
            }
        }
    }
}

pub(crate) struct ModelRoute {
    public_model_alias: Option<Arc<str>>,
    provider_direct: bool,
    tenant_id: Arc<str>,
    targets: Vec<ModelTarget>,
    protocol: ProviderProtocol,
    strategy: RouteStrategy,
    auto_weights: AutoRouteWeights,
    context_relay: control_plane::ComboContextRelayConfig,
    fusion: control_plane::ComboFusionConfig,
    pipeline: control_plane::ComboPipelineConfig,
    /// Legacy per-combo same-step retry (`maxRetries`, `retryDelayMs`).
    retry: control_plane::ComboRetryConfig,
    fallback: bool,
    /// The rotation state (`cursor`, `last_good`, `sticky`) is shared with
    /// the combo's client routes, so one combo rotates as one whatever
    /// protocol its clients ask in.
    cursor: Arc<AtomicUsize>,
    seed: usize,
    last_good: Arc<AtomicUsize>,
    /// The shared round-robin batch (legacy `rrStickyTargets`). Completing a
    /// batch updates the cursor and batch together under this lock.
    sticky: Arc<std::sync::Mutex<Option<StickyBatch>>>,
    /// A combo's targets compiled again for the conversational clients of
    /// another protocol (`combo_protocols::retargets`), one route per client
    /// protocol. A legacy combo has no protocol: any client format reaches
    /// it and each step is translated.
    client_routes: Vec<Arc<ModelRoute>>,
    /// On a client route, the combo's index of each target: `last_good` and
    /// `sticky` count in the combo's own targets, and a client route leaves
    /// out the targets its client has no translation for. Empty on the combo.
    shared_targets: Vec<usize>,
    /// Size of the shared rotation's index space. Zero for independent routes.
    shared_target_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StickyBatch {
    target: usize,
    successes: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct AutoRouteWeights {
    pub(crate) quota: f64,
    pub(crate) cost: f64,
    pub(crate) context: f64,
    pub(crate) load: f64,
}

impl Default for AutoRouteWeights {
    fn default() -> Self {
        Self {
            quota: 0.30,
            cost: 0.25,
            context: 0.15,
            load: 0.30,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RouteStrategy {
    Priority,
    Auto,
    RoundRobin,
    Weighted,
    Random,
    LeastUsed,
    P2c,
    FillFirst,
    StrictRandom,
    CostOptimized,
    ContextOptimized,
    CacheOptimized,
    ContextRelay,
    Fusion,
    Pipeline,
    ResetAware,
    ResetWindow,
    Headroom,
    QuotaWeighted,
    Lkgp,
}

impl RouteStrategy {
    /// The configured strategy name, one of [`ROUTING_STRATEGIES`].
    fn as_str(self) -> &'static str {
        match self {
            Self::Priority => "priority",
            Self::Auto => "auto",
            Self::RoundRobin => "round-robin",
            Self::Weighted => "weighted",
            Self::Random => "random",
            Self::LeastUsed => "least-used",
            Self::P2c => "p2c",
            Self::FillFirst => "fill-first",
            Self::StrictRandom => "strict-random",
            Self::CostOptimized => "cost-optimized",
            Self::ContextOptimized => "context-optimized",
            Self::CacheOptimized => "cache-optimized",
            Self::ContextRelay => "context-relay",
            Self::Fusion => "fusion",
            Self::Pipeline => "pipeline",
            Self::ResetAware => "reset-aware",
            Self::ResetWindow => "reset-window",
            Self::Headroom => "headroom",
            Self::QuotaWeighted => "quota-weighted",
            Self::Lkgp => "lkgp",
        }
    }
}

/// The largest rawPredict answer a streamed Vertex Claude request replays.
const VERTEX_CLAUDE_MAX_ANSWER_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderProtocol {
    OpenAi,
    OpenAiResponses,
    OpenAiEmbeddings,
    OpenAiImages,
    /// OpenRouter's unified Image API with reference images (`/v1/images/edits`).
    OpenAiImageEdits,
    AntigravityImages,
    OpenAiTranscriptions,
    /// OpenAI-compatible text to speech (`/v1/audio/speech`).
    OpenAiSpeech,
    /// Whisper translate-to-English, sent as a multipart upload.
    OpenAiTranslations,
    /// OpenAI-compatible content moderation (`/v1/moderations`).
    OpenAiModerations,
    CohereRerank,
    Anthropic,
    OpenAiToAnthropic,
    OpenAiToResponses,
    OpenAiToAntigravity,
    /// OpenAI Chat Completions translated to Gemini `generateContent`.
    OpenAiToGemini,
    Gemini,
    Antigravity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderAuthScheme {
    Auto,
    None,
    Bearer,
    XApiKey,
    XGoogApiKey,
    /// The key as the `key` query parameter (legacy Vertex Express).
    QueryKey,
}

#[derive(Clone)]
pub(crate) struct ModelTarget {
    client: reqwest::Client,
    upstream: reqwest::Url,
    provider_key: HeaderValue,
    custom_headers: HeaderMap,
    model: String,
    protocol: ProviderProtocol,
    auth_scheme: ProviderAuthScheme,
    credential_expires_at_unix: i64,
    product_connection: Option<product::ProductConnection>,
    product_model: Option<String>,
    provider_id: Option<Arc<str>>,
    provider_name: Option<Arc<str>>,
    model_rules: Option<Arc<control_plane::provider_rules::ModelRules>>,
    antigravity_project: Option<Arc<str>>,
    antigravity_account: Option<antigravity_translation::AccountSession>,
    antigravity_profile: crate::antigravity_headers::ClientProfile,
    claude_identity: Option<Arc<ClaudeIdentity>>,
    codex_account: Option<Arc<codex_request::CodexAccount>>,
    kiro_account: Option<Arc<kiro::KiroAccount>>,
    /// A Cursor account with privacy (ghost) mode off (legacy
    /// `providerSpecificData.ghostMode === false`).
    cursor_ghost_off: bool,
    rate_limit_scope: resilience::RateLimitScope,
    weight: u32,
    input_cost_per_million: Option<f64>,
    output_cost_per_million: Option<f64>,
    context_window_tokens: Option<u64>,
    prompt: Option<String>,
    quota: Option<Arc<TargetQuota>>,
    model_quota: Option<Arc<TargetQuota>>,
    circuit: Option<Arc<circuit::ProviderCircuit>>,
    availability: Option<Arc<availability::ProviderAvailability>>,
    in_flight: Arc<AtomicUsize>,
    /// The account's concurrency cap; at the cap the target is skipped.
    max_concurrent: Option<usize>,
    /// The model's `normalizeToolCallId` compatibility flag for this route.
    normalize_tool_call_id: bool,
    /// The model's `preserveOpenAIDeveloperRole` flag; unset uses the
    /// provider default.
    preserve_developer_role: Option<bool>,
    /// The model's `preserveVideoUrl` flag; unset uses the provider default.
    preserve_video_url: Option<bool>,
    /// The provider-pool step of a combo this account was expanded from;
    /// the step's accounts follow the provider's account strategy and the
    /// step is retried as a whole.
    pool_group: Option<u16>,
    /// The account priority (0 unset), read by the health-ranked account
    /// strategies.
    priority: i64,
}

impl ModelTarget {
    fn antigravity_session(&self) -> Option<antigravity_translation::AccountSession> {
        match self.protocol {
            ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity => {
                self.antigravity_account.or_else(|| {
                    antigravity_translation::AccountSession::derive(self.provider_id.as_deref())
                })
            }
            _ => None,
        }
    }

    fn model_excluded(&self) -> bool {
        self.model_rules.as_ref().is_some_and(|rules| {
            rules.excludes(&self.model)
                || self
                    .provider_name
                    .as_deref()
                    .is_some_and(|provider| rules.excludes(&format!("{provider}/{}", self.model)))
        })
    }
}

pub(crate) struct ControlTargetConfig {
    pub(crate) protocol: ProviderProtocol,
    pub(crate) model: String,
    pub(crate) weight: u32,
    pub(crate) input_cost_per_million: Option<f64>,
    pub(crate) output_cost_per_million: Option<f64>,
    pub(crate) context_window_tokens: Option<u64>,
    pub(crate) prompt: Option<String>,
}

#[derive(serde::Serialize)]
struct ModelListResponse {
    object: &'static str,
    data: Vec<ListedModel>,
    /// Present only when the client sent `limit` or `after`.
    #[serde(skip_serializing_if = "Option::is_none")]
    has_more: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_id: Option<String>,
    /// Always empty; present only for the Codex CLI, whose catalog decoder
    /// requires the field. A populated entry would replace Codex's built-in
    /// agent prompt for that model.
    #[serde(skip_serializing_if = "Option::is_none")]
    models: Option<[ListedModel; 0]>,
}

impl catalog_listing::CatalogEntry for ListedModel {
    fn catalog_id(&self) -> Option<&str> {
        Some(&self.id)
    }
    fn catalog_type(&self) -> &str {
        self.r#type
    }
    fn catalog_subtype(&self) -> &str {
        self.subtype.unwrap_or_default()
    }
}

impl catalog_capabilities::CatalogRoleEntry for ListedModel {
    fn catalog_owned_by(&self) -> Option<&str> {
        Some(&self.owned_by)
    }
    fn catalog_root(&self) -> Option<&str> {
        None
    }
    fn catalog_supported_endpoints(&self) -> Option<Vec<String>> {
        self.supported_endpoints.as_ref().map(|endpoints| {
            endpoints
                .iter()
                .map(|&endpoint| endpoint.to_owned())
                .collect()
        })
    }
    fn catalog_capability(&self, name: &str) -> Option<bool> {
        self.capabilities
            .as_ref()
            .and_then(|capabilities| capabilities.flags.get(name).copied())
    }
}

/// Legacy `withCatalogRoleCapabilities` for typed rows: a decision model is
/// listed as `systemone`, not probed, served by the decision endpoints, with
/// its chat and generation flags forced off.
fn apply_catalog_role(mut model: ListedModel) -> ListedModel {
    if !catalog_capabilities::catalog_model_role(&model).decision {
        return model;
    }
    model.r#type = "systemone";
    model.availability = Some(catalog_capabilities::DECISION_AVAILABILITY);
    model.supported_endpoints = Some(catalog_capabilities::DECISION_SUPPORTED_ENDPOINTS.to_vec());
    let capabilities = model.capabilities.get_or_insert_with(Default::default);
    capabilities.effort_tiers = None;
    for (name, value) in catalog_capabilities::DECISION_CAPABILITY_FLAGS {
        capabilities.flags.insert(name, value);
    }
    model
}

#[derive(Clone, serde::Serialize)]
struct ListedModel {
    id: String,
    /// Internal routing only. Literal upstream ids that look like effort
    /// variants never have this marker.
    #[serde(skip)]
    effort_variant: Option<(String, String)>,
    /// Bare rows of a non-transparent listing (see `hide_providers`).
    #[serde(skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_identity: Option<String>,
    object: &'static str,
    created: u64,
    owned_by: String,
    r#type: &'static str,
    /// Custom models only: the audio direction their endpoints name (see
    /// `apply_custom_endpoints`).
    #[serde(skip_serializing_if = "Option::is_none")]
    subtype: Option<&'static str>,
    /// Display name from the model metadata, normalized for display
    /// (legacy `MODEL_CATALOG_INCLUDE_NAMES`, on by default).
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Legacy Claude Code discovery mirrors use a distinct display label.
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    capabilities: Option<catalog_effort::Capabilities>,
    /// Decision rows only (see `apply_catalog_role`).
    #[serde(skip_serializing_if = "Option::is_none")]
    availability: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    supported_endpoints: Option<Vec<&'static str>>,
    /// Combos only: the client-facing strategy name (see
    /// `catalog_combo_routing`), the native one and the routable member ids.
    #[serde(skip_serializing_if = "Option::is_none")]
    strategy: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    routing_strategy: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    members: Option<Vec<String>>,
}

impl ModelRoute {
    /// The route of this combo for a client of `protocol`, when the combo
    /// was compiled with one.
    pub(crate) fn client_route(&self, protocol: ProviderProtocol) -> Option<&Arc<ModelRoute>> {
        self.client_routes
            .iter()
            .find(|route| route.protocol == protocol)
    }

    /// This combo for a client of `protocol`: `targets` are the combo's own
    /// index and the target compiled for that client, in the combo's order.
    /// The route keeps the combo's strategy and configuration and shares its
    /// rotation state.
    pub(crate) fn for_client(
        &self,
        protocol: ProviderProtocol,
        targets: Vec<(usize, ModelTarget)>,
    ) -> ModelRoute {
        let (shared_targets, targets): (Vec<usize>, Vec<ModelTarget>) = targets.into_iter().unzip();
        ModelRoute {
            public_model_alias: None,
            provider_direct: false,
            tenant_id: self.tenant_id.clone(),
            targets,
            protocol,
            strategy: self.strategy,
            auto_weights: self.auto_weights,
            context_relay: self.context_relay.clone(),
            fusion: self.fusion.clone(),
            pipeline: self.pipeline.clone(),
            retry: self.retry,
            fallback: self.fallback,
            cursor: self.cursor.clone(),
            seed: self.seed,
            last_good: self.last_good.clone(),
            sticky: self.sticky.clone(),
            client_routes: Vec::new(),
            shared_targets,
            shared_target_count: self.shared_target_count,
        }
    }

    /// The combo's index of this route's target `index`.
    fn shared_index(&self, index: usize) -> usize {
        self.shared_targets.get(index).copied().unwrap_or(index)
    }

    /// This route's target at the combo's `index`.
    fn shared_target(&self, index: usize) -> Option<&ModelTarget> {
        if self.shared_targets.is_empty() {
            return self.targets.get(index);
        }
        let local = self
            .shared_targets
            .iter()
            .position(|shared| *shared == index)?;
        self.targets.get(local)
    }

    /// Find the next eligible target in the combo's original order. A filtered
    /// client route can skip a slot without making another client repeat it.
    fn shared_round_robin_choice(
        &self,
        eligible: &[&ModelTarget],
        cursor: usize,
    ) -> (usize, usize) {
        let start = cursor % self.shared_target_count;
        let mut targets = self.targets.iter().enumerate();
        eligible
            .iter()
            .enumerate()
            .map(|(position, target)| {
                // Filtering preserves the order of the compiled targets.
                let (local, _) = targets
                    .find(|(_, candidate)| std::ptr::eq(*candidate, *target))
                    .expect("eligible target belongs to route");
                (position, self.shared_index(local))
            })
            .min_by_key(|&(_, slot)| (slot < start, slot))
            .expect("round robin needs an eligible target")
    }

    fn target_allowed(
        &self,
        policy: &policy::ClientPolicy,
        public_model: &str,
        target: &ModelTarget,
    ) -> bool {
        let model = target.product_model.as_deref().unwrap_or(&target.model);
        let provider = if target.product_model.is_none() {
            target.provider_name.as_deref()
        } else {
            None
        };
        if self.public_model_alias.is_some() || self.provider_direct {
            policy.model_alias_target_allowed(public_model, model, provider)
        } else {
            policy.combo_provider_target_allowed(public_model, model, provider)
        }
    }
    /// Legacy `getStickyRoundRobinStartIndex`: the sticky target while its
    /// batch is open, else the rotation counter, which only a completed
    /// batch advances.
    fn sticky_round_robin_start(&self, eligible: &[&ModelTarget], sticky_limit: u32) -> usize {
        let sticky = self.sticky.lock().unwrap();
        if let Some(batch) = sticky.filter(|batch| batch.successes < sticky_limit) {
            if let Some(position) = self.shared_target(batch.target).and_then(|target| {
                eligible
                    .iter()
                    .position(|candidate| std::ptr::eq(*candidate, target))
            }) {
                return position;
            }
        }
        let cursor = self.cursor.load(Ordering::Relaxed);
        if self.shared_target_count == 0 {
            cursor % eligible.len()
        } else {
            self.shared_round_robin_choice(eligible, cursor).0
        }
    }

    /// Legacy `recordStickyRoundRobinSuccess`: count the served target's
    /// batch and rotate past it once the batch is full.
    fn record_round_robin_success(
        &self,
        target: &ModelTarget,
        eligible: &[&ModelTarget],
        sticky_limit: u32,
    ) {
        if self.strategy != RouteStrategy::RoundRobin || sticky_limit <= 1 {
            return;
        }
        let Some(index) = self
            .targets
            .iter()
            .position(|candidate| std::ptr::eq(candidate, target))
        else {
            return;
        };
        let index = self.shared_index(index);
        let mut sticky = self.sticky.lock().unwrap();
        let successes = sticky
            .filter(|batch| batch.target == index)
            .map_or(1, |batch| batch.successes.saturating_add(1));
        if successes >= sticky_limit {
            let next = if self.shared_target_count == 0 {
                eligible
                    .iter()
                    .position(|candidate| std::ptr::eq(*candidate, target))
                    .map_or_else(
                        || self.cursor.load(Ordering::Relaxed) + 1,
                        |served| served + 1,
                    )
            } else {
                index + 1
            };
            self.cursor.store(next, Ordering::Relaxed);
            *sticky = None;
        } else {
            *sticky = Some(StickyBatch {
                target: index,
                successes,
            });
        }
    }

    fn selection_start(&self, eligible: &[&ModelTarget], sticky_limit: u32) -> usize {
        match self.strategy {
            RouteStrategy::Priority
            | RouteStrategy::FillFirst
            | RouteStrategy::ContextRelay
            | RouteStrategy::Fusion
            | RouteStrategy::Pipeline => 0,
            RouteStrategy::RoundRobin if sticky_limit > 1 => {
                self.sticky_round_robin_start(eligible, sticky_limit)
            }
            RouteStrategy::RoundRobin if self.shared_target_count == 0 => {
                self.cursor.fetch_add(1, Ordering::Relaxed) % eligible.len()
            }
            RouteStrategy::RoundRobin => {
                let mut cursor = self.cursor.load(Ordering::Relaxed);
                loop {
                    let (position, slot) = self.shared_round_robin_choice(eligible, cursor);
                    match self.cursor.compare_exchange_weak(
                        cursor,
                        slot + 1,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    ) {
                        Ok(_) => break position,
                        Err(current) => cursor = current,
                    }
                }
            }
            RouteStrategy::Random => {
                pseudo_random(self.cursor.fetch_add(1, Ordering::Relaxed)) % eligible.len()
            }
            RouteStrategy::Weighted => {
                let total: usize = eligible.iter().map(|target| target.weight as usize).sum();
                let slot = pseudo_random(self.cursor.fetch_add(1, Ordering::Relaxed)) % total;
                let mut cumulative = 0;
                eligible
                    .iter()
                    .position(|target| {
                        cumulative += target.weight as usize;
                        slot < cumulative
                    })
                    .unwrap_or(0)
            }
            RouteStrategy::LeastUsed => {
                let minimum = eligible
                    .iter()
                    .map(|target| target.in_flight.load(Ordering::Acquire))
                    .min()
                    .unwrap_or(0);
                let tied = eligible
                    .iter()
                    .filter(|target| target.in_flight.load(Ordering::Acquire) == minimum)
                    .count();
                let selected = self.cursor.fetch_add(1, Ordering::Relaxed) % tied;
                eligible
                    .iter()
                    .enumerate()
                    .filter(|(_, target)| target.in_flight.load(Ordering::Acquire) == minimum)
                    .nth(selected)
                    .map(|(index, _)| index)
                    .unwrap_or(0)
            }
            RouteStrategy::P2c => {
                if eligible.len() == 1 {
                    return 0;
                }
                let sample = pseudo_random(self.cursor.fetch_add(1, Ordering::Relaxed));
                let first = sample % eligible.len();
                let mut second = pseudo_random(sample) % (eligible.len() - 1);
                if second >= first {
                    second += 1;
                }
                let first_load = eligible[first].in_flight.load(Ordering::Acquire);
                let second_load = eligible[second].in_flight.load(Ordering::Acquire);
                if second_load < first_load {
                    second
                } else {
                    first
                }
            }
            RouteStrategy::Auto
            | RouteStrategy::StrictRandom
            | RouteStrategy::CostOptimized
            | RouteStrategy::ContextOptimized
            | RouteStrategy::CacheOptimized
            | RouteStrategy::ResetAware
            | RouteStrategy::ResetWindow
            | RouteStrategy::Headroom
            | RouteStrategy::QuotaWeighted
            | RouteStrategy::Lkgp => {
                unreachable!("strategy uses an ordered attempt deck")
            }
        }
    }

    /// Legacy `applyPromptCacheStage` (combo/targetResolution.ts) and its
    /// round-robin twin: with a prompt-cache key, a combo whose strategy does
    /// not keep the operator's order follows the rendezvous ranking of its
    /// connections; auto, lkgp and quota-weighted keep their first choice
    /// and rank the rest. Priority, weighted and fill-first only reorder the
    /// accounts of one model, and native combo targets (one connection each)
    /// never share one.
    fn attempt_order(
        &self,
        eligible: &[&ModelTarget],
        cache_affinity_key: Option<&str>,
        sticky_limit: u32,
        prompt_cache_affinity: Option<&str>,
        session_sticky: Option<usize>,
    ) -> [usize; MAX_ROUTE_TARGETS] {
        let mut order = self.strategy_order(eligible, cache_affinity_key, sticky_limit);
        // Legacy applySessionStickiness promotes the conversation's
        // connection, which the affinity ranking then keeps first.
        if let Some(position) = session_sticky.and_then(|sticky| {
            order[..eligible.len()]
                .iter()
                .position(|index| *index == sticky)
        }) {
            order[..=position].rotate_right(1);
        }
        let Some(key) = prompt_cache_affinity else {
            return order;
        };
        let protect_first = match self.strategy {
            RouteStrategy::RoundRobin
            | RouteStrategy::Random
            | RouteStrategy::StrictRandom
            | RouteStrategy::LeastUsed
            | RouteStrategy::P2c
            | RouteStrategy::CostOptimized
            | RouteStrategy::ContextOptimized
            | RouteStrategy::ResetAware
            | RouteStrategy::ResetWindow
            | RouteStrategy::Headroom => false,
            RouteStrategy::Auto | RouteStrategy::Lkgp | RouteStrategy::QuotaWeighted => true,
            _ => return order,
        };
        let fixed = usize::from(protect_first || session_sticky.is_some()).min(eligible.len());
        // A stable sort keeps the strategy's order between equal scores.
        order[fixed..eligible.len()].sort_by_cached_key(|index| {
            std::cmp::Reverse(prompt_cache_rendezvous_score(key, eligible[*index]))
        });
        order
    }

    fn strategy_order(
        &self,
        eligible: &[&ModelTarget],
        cache_affinity_key: Option<&str>,
        sticky_limit: u32,
    ) -> [usize; MAX_ROUTE_TARGETS] {
        if self.strategy == RouteStrategy::StrictRandom {
            return strict_random_order(
                eligible.len(),
                self.seed,
                self.cursor.fetch_add(1, Ordering::Relaxed),
            );
        }
        if self.strategy == RouteStrategy::Lkgp {
            let pinned = self
                .shared_target(self.last_good.load(Ordering::Acquire))
                .and_then(|target| {
                    eligible
                        .iter()
                        .position(|candidate| std::ptr::eq(*candidate, target))
                })
                .unwrap_or(0);
            let mut order = [0; MAX_ROUTE_TARGETS];
            order[0] = pinned;
            let mut output = 1;
            for index in 0..eligible.len() {
                if index != pinned {
                    order[output] = index;
                    output += 1;
                }
            }
            return order;
        }
        if self.strategy == RouteStrategy::QuotaWeighted {
            return self.quota_weighted_order(eligible);
        }
        if self.strategy == RouteStrategy::CacheOptimized {
            let Some(key) = cache_affinity_key else {
                let mut order = [0; MAX_ROUTE_TARGETS];
                for (index, slot) in order.iter_mut().take(eligible.len()).enumerate() {
                    *slot = index;
                }
                return order;
            };
            let mut order = [0; MAX_ROUTE_TARGETS];
            let mut scores = [[0_u8; 16]; MAX_ROUTE_TARGETS];
            for (index, target) in eligible.iter().enumerate() {
                order[index] = index;
                scores[index] = prompt_cache_rendezvous_score(key, target);
            }
            // Rendezvous hashing gives one stable account to the same reusable
            // prefix without storing per-conversation state. Ties retain the
            // dashboard order and fallbacks are ordered by the same affinity.
            for index in 1..eligible.len() {
                let selected = order[index];
                let mut position = index;
                while position > 0 && scores[selected] > scores[order[position - 1]] {
                    order[position] = order[position - 1];
                    position -= 1;
                }
                order[position] = selected;
            }
            return order;
        }
        if matches!(
            self.strategy,
            RouteStrategy::Auto
                | RouteStrategy::CostOptimized
                | RouteStrategy::ContextOptimized
                | RouteStrategy::ResetAware
                | RouteStrategy::ResetWindow
                | RouteStrategy::Headroom
        ) {
            let now_unix_ms = unix_time_ms();
            let mut order = [0; MAX_ROUTE_TARGETS];
            for (index, slot) in order.iter_mut().take(eligible.len()).enumerate() {
                *slot = index;
            }
            // At most eight targets are accepted. Insertion sort keeps ties in
            // dashboard order and avoids allocating on the request path.
            for index in 1..eligible.len() {
                let selected = order[index];
                let mut position = index;
                while position > 0
                    && self.target_precedes(
                        eligible[selected],
                        eligible[order[position - 1]],
                        now_unix_ms,
                    )
                {
                    order[position] = order[position - 1];
                    position -= 1;
                }
                order[position] = selected;
            }
            return order;
        }
        let start = self.selection_start(eligible, sticky_limit);
        let mut order = [0; MAX_ROUTE_TARGETS];
        for (offset, slot) in order.iter_mut().take(eligible.len()).enumerate() {
            *slot = (start + offset) % eligible.len();
        }
        order
    }

    fn target_precedes(
        &self,
        candidate: &ModelTarget,
        current: &ModelTarget,
        now_unix_ms: i64,
    ) -> bool {
        match self.strategy {
            RouteStrategy::Auto => {
                auto_route_score(candidate, now_unix_ms, self.auto_weights)
                    > auto_route_score(current, now_unix_ms, self.auto_weights)
            }
            RouteStrategy::CostOptimized => {
                let candidate_cost = candidate.input_cost_per_million.unwrap_or(f64::INFINITY)
                    + candidate.output_cost_per_million.unwrap_or(f64::INFINITY);
                let current_cost = current.input_cost_per_million.unwrap_or(f64::INFINITY)
                    + current.output_cost_per_million.unwrap_or(f64::INFINITY);
                candidate_cost.total_cmp(&current_cost).is_lt()
            }
            RouteStrategy::ContextOptimized => {
                candidate.context_window_tokens.unwrap_or(0)
                    > current.context_window_tokens.unwrap_or(0)
            }
            RouteStrategy::CacheOptimized => false,
            RouteStrategy::ResetAware | RouteStrategy::QuotaWeighted => {
                quota_score(candidate, now_unix_ms) > quota_score(current, now_unix_ms)
            }
            RouteStrategy::ResetWindow => {
                quota_reset(candidate, now_unix_ms) < quota_reset(current, now_unix_ms)
            }
            RouteStrategy::Headroom => {
                quota_headroom(candidate, now_unix_ms) > quota_headroom(current, now_unix_ms)
            }
            _ => false,
        }
    }

    fn quota_weighted_order(&self, eligible: &[&ModelTarget]) -> [usize; MAX_ROUTE_TARGETS] {
        let now_unix_ms = unix_time_ms();
        let mut order = [0; MAX_ROUTE_TARGETS];
        let mut total = 0.0;
        let mut weights = [0.0; MAX_ROUTE_TARGETS];
        for (index, target) in eligible.iter().enumerate() {
            let headroom = quota_headroom(target, now_unix_ms);
            if headroom > 0.0 {
                let load = target.in_flight.load(Ordering::Acquire) as f64;
                weights[index] = quota_score(target, now_unix_ms).max(0.0) / (1.0 + load);
                total += weights[index];
            }
        }
        let sample = pseudo_random(self.cursor.fetch_add(1, Ordering::Relaxed));
        let winner = if total > 0.0 {
            let mut slot = (sample as f64 / (usize::MAX as f64 + 1.0)) * total;
            let mut selected = 0;
            for (index, weight) in weights.iter().take(eligible.len()).enumerate() {
                if *weight <= 0.0 {
                    continue;
                }
                selected = index;
                if slot < *weight {
                    break;
                }
                slot -= *weight;
            }
            selected
        } else {
            sample % eligible.len()
        };
        order[0] = winner;
        let mut output = 1;
        for index in 0..eligible.len() {
            if index != winner {
                order[output] = index;
                output += 1;
            }
        }
        // Fallbacks remain deterministic and prefer the strongest remaining
        // quota score after the weighted primary draw.
        for index in 2..eligible.len() {
            let selected = order[index];
            let mut position = index;
            while position > 1
                && quota_score(eligible[selected], now_unix_ms)
                    > quota_score(eligible[order[position - 1]], now_unix_ms)
            {
                order[position] = order[position - 1];
                position -= 1;
            }
            order[position] = selected;
        }
        order
    }

    fn set_last_good(&self, target: &ModelTarget) -> bool {
        if self.strategy != RouteStrategy::Lkgp {
            return false;
        }
        let Some(index) = self
            .targets
            .iter()
            .position(|candidate| std::ptr::eq(candidate, target))
        else {
            return false;
        };
        let index = self.shared_index(index);
        self.last_good.swap(index, Ordering::AcqRel) != index
    }

    fn clear_last_good(&self, target: &ModelTarget) -> bool {
        if self.strategy != RouteStrategy::Lkgp {
            return false;
        }
        let Some(index) = self
            .targets
            .iter()
            .position(|candidate| std::ptr::eq(candidate, target))
        else {
            return false;
        };
        let index = self.shared_index(index);
        self.last_good
            .compare_exchange(index, NO_ROUTE_TARGET, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn target_index(&self, provider_id: &str, model: &str) -> Option<usize> {
        self.targets.iter().position(|target| {
            target.provider_id.as_deref() == Some(provider_id) && target.model == model
        })
    }

    fn set_last_good_index(&self, index: usize) -> bool {
        self.strategy == RouteStrategy::Lkgp
            && index < self.targets.len()
            && self.last_good.swap(index, Ordering::AcqRel) != index
    }

    fn clear_last_good_index(&self, index: usize) -> bool {
        self.strategy == RouteStrategy::Lkgp
            && self
                .last_good
                .compare_exchange(index, NO_ROUTE_TARGET, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    fn clear_last_good_any(&self) {
        self.last_good.store(NO_ROUTE_TARGET, Ordering::Release);
    }
}

fn unix_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|value| i64::try_from(value.as_millis()).ok())
        .unwrap_or(i64::MAX)
}

fn retry_after_hint_ms(headers: &HeaderMap) -> Option<u64> {
    if let Some(seconds) = headers
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
    {
        return seconds.checked_mul(1_000);
    }
    let now = u64::try_from(unix_time_ms()).ok()?;
    [
        "x-ratelimit-reset",
        "x-ratelimit-reset-requests",
        "x-ratelimit-reset-tokens",
    ]
    .into_iter()
    .filter_map(|name| headers.get(name))
    .filter_map(|value| value.to_str().ok())
    .filter_map(|value| reset_hint_ms(value.trim(), now))
    .min()
}

/// Legacy `detectRetryHint`, read when the cooldown profile honors upstream
/// hints: the response headers first, then a structured JSON body hint
/// (RetryInfo, a reset time, a millisecond field), then a wait written in the
/// error text ("try again in 90s").
fn upstream_retry_hint_ms(
    headers: &HeaderMap,
    error_body: Option<&[u8]>,
    provider: Option<&str>,
) -> Option<u64> {
    if let Some(hint) = retry_after_hint_ms(headers).filter(|hint| *hint > 0) {
        return Some(hint);
    }
    let text = std::str::from_utf8(error_body?).ok()?;
    let now = unix_time_ms();
    if let Some(hint) = error_text_classification::parse_detailed_retry_hint_from_json_body(
        text,
        error_text_classification::MAX_PROVIDER_COOLDOWN_MS,
        now,
    ) {
        return Some(hint.retry_after_ms);
    }
    error_text_classification::parse_retry_from_error_text(text, provider, now)
        .filter(|hint| *hint > 0)
}

fn reset_hint_ms(value: &str, now_unix_ms: u64) -> Option<u64> {
    if let Some(milliseconds) = value.strip_suffix("ms") {
        return milliseconds.trim().parse::<u64>().ok();
    }
    if let Some(seconds) = value.strip_suffix('s') {
        return seconds.trim().parse::<u64>().ok()?.checked_mul(1_000);
    }
    let value = value.parse::<u64>().ok()?;
    if value >= 1_000_000_000_000 {
        Some(value.saturating_sub(now_unix_ms))
    } else if value >= 1_000_000_000 {
        value
            .checked_mul(1_000)
            .map(|unix_ms| unix_ms.saturating_sub(now_unix_ms))
    } else {
        value.checked_mul(1_000)
    }
}

fn target_quota(target: &ModelTarget, now_unix_ms: i64) -> Option<QuotaSnapshot> {
    target
        .model_quota
        .as_ref()
        .and_then(|quota| quota.snapshot(now_unix_ms))
        .or_else(|| target.quota.as_ref()?.snapshot(now_unix_ms))
}

fn remaining_fraction(value: i64) -> Option<f64> {
    (0..=1_000_000)
        .contains(&value)
        .then_some(value as f64 / 1_000_000.0)
}

fn quota_window_score(
    remaining: f64,
    reset_at: i64,
    now_unix_ms: i64,
    window_ms: f64,
    rw: f64,
    pw: f64,
) -> f64 {
    let urgency = if reset_at <= 0 {
        0.5
    } else {
        (1.0 - (reset_at - now_unix_ms).max(0) as f64 / window_ms).clamp(0.0, 1.0)
    };
    rw * remaining + pw * urgency * (1.0 - remaining)
}

fn quota_score(target: &ModelTarget, now_unix_ms: i64) -> f64 {
    let Some(quota) = target_quota(target, now_unix_ms) else {
        return 0.5;
    };
    if quota.limit_reached {
        return f64::NEG_INFINITY;
    }
    let session = remaining_fraction(quota.session_remaining_ppm).unwrap_or(0.5);
    let weekly = remaining_fraction(quota.weekly_remaining_ppm).unwrap_or(0.5);
    let session_score = quota_window_score(
        session,
        quota.session_reset_unix_ms,
        now_unix_ms,
        5.0 * 60.0 * 60.0 * 1_000.0,
        0.45,
        0.55,
    );
    let weekly_score = quota_window_score(
        weekly,
        quota.weekly_reset_unix_ms,
        now_unix_ms,
        7.0 * 24.0 * 60.0 * 60.0 * 1_000.0,
        0.25,
        0.75,
    );
    let mut score = 0.35 * session_score + 0.65 * weekly_score;
    if session < 0.1 {
        score *= (session / 0.1).max(0.05);
    }
    score
}

fn quota_headroom(target: &ModelTarget, now_unix_ms: i64) -> f64 {
    let Some(quota) = target_quota(target, now_unix_ms) else {
        return 1.0;
    };
    if quota.limit_reached {
        return 0.0;
    }
    [
        remaining_fraction(quota.session_remaining_ppm),
        remaining_fraction(quota.weekly_remaining_ppm),
    ]
    .into_iter()
    .flatten()
    .reduce(f64::min)
    .unwrap_or(1.0)
}

/// What the health-ranked account strategies read about each target's
/// account: its priority, backoff and last failure (availability), and the
/// stored quota windows (legacy `getP2CConnectionScore` and the expiry-first
/// quota view). `threshold_ppm` is the quota preflight cutoff, when on.
pub(crate) async fn account_signals(
    targets: &[&ModelTarget],
    now_unix_ms: i64,
    threshold_ppm: Option<i64>,
) -> Vec<account_rotation::AccountSignals> {
    let mut signals = Vec::with_capacity(targets.len());
    for target in targets {
        let (backoff_level, last_status) = match target.availability.as_ref() {
            Some(availability) => availability.status().await.map_or((0, None), |status| {
                (
                    status.connection_backoff_level,
                    status.connection_last_status,
                )
            }),
            None => (0, None),
        };
        let mut signal = account_rotation::AccountSignals {
            priority: target.priority,
            backoff_level,
            last_status,
            ..account_rotation::AccountSignals::default()
        };
        if let Some(quota) = target_quota(target, now_unix_ms) {
            for (remaining, reset) in [
                (quota.session_remaining_ppm, quota.session_reset_unix_ms),
                (quota.weekly_remaining_ppm, quota.weekly_reset_unix_ms),
            ] {
                let Some(fraction) = remaining_fraction(remaining) else {
                    continue;
                };
                signal.quota_windows.push((fraction, reset.max(0)));
                // Legacy collectCachedQuotaHeadroomPercentages skips windows
                // whose reset is already past.
                if reset <= 0 || reset > now_unix_ms {
                    let percent = fraction * 100.0;
                    signal.quota_headroom_percent = Some(
                        signal
                            .quota_headroom_percent
                            .map_or(percent, |current| current.min(percent)),
                    );
                }
            }
            signal.quota_exhausted = quota.limit_reached
                || signal
                    .quota_windows
                    .iter()
                    .any(|(fraction, _)| *fraction <= 0.0);
            signal.quota_blocked = threshold_ppm
                .is_some_and(|threshold| !quota_preflight_allows(target, now_unix_ms, threshold));
        }
        signals.push(signal);
    }
    signals
}

fn quota_preflight_allows(target: &ModelTarget, now_unix_ms: i64, threshold_ppm: i64) -> bool {
    let Some(quota) = target_quota(target, now_unix_ms) else {
        return true;
    };
    if quota.limit_reached {
        return false;
    }
    [quota.session_remaining_ppm, quota.weekly_remaining_ppm]
        .into_iter()
        .filter(|remaining| *remaining >= 0)
        .all(|remaining| remaining > threshold_ppm)
}

fn quota_reset(target: &ModelTarget, now_unix_ms: i64) -> i64 {
    let Some(quota) = target_quota(target, now_unix_ms) else {
        return i64::MAX;
    };
    if quota.limit_reached {
        return i64::MAX;
    }
    // The legacy default is weekly. Providers without a weekly signal fall
    // back to their session window instead of becoming permanently unknown.
    let reset = if quota.weekly_reset_unix_ms > 0 {
        quota.weekly_reset_unix_ms
    } else {
        quota.session_reset_unix_ms
    };
    if reset > 0 {
        reset.max(now_unix_ms)
    } else {
        i64::MAX
    }
}

fn auto_route_score(target: &ModelTarget, now_unix_ms: i64, weights: AutoRouteWeights) -> f64 {
    let quota = quota_score(target, now_unix_ms);
    if !quota.is_finite() {
        return f64::NEG_INFINITY;
    }
    let cost = match (
        target.input_cost_per_million,
        target.output_cost_per_million,
    ) {
        (Some(input), Some(output)) => 1.0 / (1.0 + input + output),
        _ => 0.5,
    };
    let context = target.context_window_tokens.map_or(0.5, |tokens| {
        (tokens as f64).ln_1p() / 10_000_000_f64.ln_1p()
    });
    let load = 1.0 / (1.0 + target.in_flight.load(Ordering::Acquire) as f64);

    // Health and availability are hard gates before ordering. The remaining
    // score is deliberately small and allocation-free: quota/capacity, cost,
    // usable context and live load cover the signals the Rust snapshot owns.
    let total = weights.quota + weights.cost + weights.context + weights.load;
    (weights.quota * quota.clamp(0.0, 1.0)
        + weights.cost * cost.clamp(0.0, 1.0)
        + weights.context * context.clamp(0.0, 1.0)
        + weights.load * load)
        / total
}

fn pseudo_random(counter: usize) -> usize {
    let mut value = (counter as u64).wrapping_add(0x9e3779b97f4a7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    (value ^ (value >> 31)) as usize
}

fn route_seed(value: &str) -> usize {
    value.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    }) as usize
}

fn prompt_cache_affinity_key(body: &serde_json::Value) -> Option<String> {
    let explicit = [
        body.get("prompt_cache_key"),
        body.pointer("/metadata/prompt_cache_key"),
    ]
    .into_iter()
    .flatten()
    .filter_map(serde_json::Value::as_str)
    .map(str::trim)
    .find(|value| !value.is_empty() && value.len() <= 4_096);
    if let Some(explicit) = explicit {
        return Some(explicit.to_owned());
    }

    let messages = body
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .or_else(|| body.get("input").and_then(serde_json::Value::as_array))?;
    let mut prefix = Vec::new();
    for message in messages {
        if message.is_string() {
            break;
        }
        let Some(object) = message.as_object() else {
            continue;
        };
        let Some(role) = object.get("role").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !matches!(role, "system" | "tool" | "assistant") {
            break;
        }
        prefix.push(match object.get("content") {
            Some(serde_json::Value::String(value)) => value.clone(),
            Some(value) => serde_json::to_string(value).ok()?,
            None => "null".to_owned(),
        });
    }
    if prefix.is_empty() {
        return None;
    }
    let digest = Sha256::digest(prefix.join("\n").as_bytes());
    Some(format!("omni-{}", hex::encode(&digest[..16])))
}

fn prompt_cache_rendezvous_score(key: &str, target: &ModelTarget) -> [u8; 16] {
    let identity = target.provider_id.as_deref().map_or_else(
        || format!("route:{}\0{}", target.upstream, target.model),
        |provider_id| format!("connection:{provider_id}"),
    );
    let mut digest = Sha256::new();
    digest.update(key.as_bytes());
    digest.update([0]);
    digest.update(identity.as_bytes());
    digest.finalize()[..16]
        .try_into()
        .expect("SHA-256 rendezvous prefix has a fixed size")
}

fn secure_route_seed(value: &str) -> Result<usize, &'static str> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| "cannot seed strict-random route")?;
    Ok(route_seed(value) ^ u64::from_ne_bytes(bytes) as usize)
}

fn greatest_common_divisor(mut left: usize, mut right: usize) -> usize {
    while right != 0 {
        (left, right) = (right, left % right);
    }
    left
}

fn strict_random_order(
    target_count: usize,
    seed: usize,
    ticket: usize,
) -> [usize; MAX_ROUTE_TARGETS] {
    let mut order = [0; MAX_ROUTE_TARGETS];
    if target_count <= 1 {
        return order;
    }
    let cycle = ticket / target_count;
    let position = ticket % target_count;
    let mut step = 1 + pseudo_random(seed ^ target_count) % (target_count - 1);
    while greatest_common_divisor(step, target_count) != 1 {
        step = step % (target_count - 1) + 1;
    }
    let offset = pseudo_random(seed) % target_count;
    let rotation = if target_count == 2 {
        0
    } else {
        cycle % target_count
    };
    let primary = (offset + step * ((rotation + position) % target_count)) % target_count;

    for (index, slot) in order.iter_mut().take(target_count).enumerate() {
        *slot = index;
    }
    order.swap(0, primary);
    let mut random = pseudo_random(seed ^ ticket ^ 0xd1b54a32d192ed03_u64 as usize);
    for index in (2..target_count).rev() {
        random = pseudo_random(random);
        order.swap(index, 1 + random % index);
    }
    order
}

#[derive(Clone, Copy)]
struct EndpointPolicy {
    custom_path: bool,
    allow_public_query: bool,
}

impl ProxyState {
    pub fn with_antigravity_credits_mode(mut self, mode: &str) -> Result<Self, &'static str> {
        self.antigravity_credits_mode = match mode.trim().to_ascii_lowercase().as_str() {
            "" | "off" => AntigravityCreditsMode::Off,
            "retry" => AntigravityCreditsMode::Retry,
            "always" => AntigravityCreditsMode::Always,
            _ => return Err("ANTIGRAVITY_CREDITS must be off, retry or always"),
        };
        Ok(self)
    }

    /// Set a process-wide capacity, independent of per-client quotas.
    pub fn with_max_in_flight(mut self, limit: usize) -> Result<Self, &'static str> {
        if limit == 0 || limit > Semaphore::MAX_PERMITS {
            return Err("invalid proxy concurrency capacity");
        }
        self.permits = Arc::new(Semaphore::new(limit));
        Ok(self)
    }

    /// Validate the exact dashboard combo and connections captured when this
    /// state was built. Used before a supervised engine may accept traffic.
    pub async fn product_configuration_unchanged(&self) -> bool {
        let Some(combo) = &self.product_combo else {
            return false;
        };
        let Some(route) = self.routes.get(combo.name()) else {
            return false;
        };
        if !self.product_client_keys || route.targets.is_empty() || !combo.unchanged().await {
            return false;
        }
        let mut checks = Vec::with_capacity(route.targets.len());
        for target in &route.targets {
            let Some(connection) = &target.product_connection else {
                return false;
            };
            checks.push(connection.unchanged());
        }
        futures_util::future::join_all(checks)
            .await
            .into_iter()
            .all(|valid| valid)
    }

    /// The operator configures one endpoint. DNS is resolved and pinned at startup.
    pub async fn new(
        upstream: &str,
        client_key: &str,
        provider_key: &str,
        allow_private: bool,
    ) -> Result<Self, &'static str> {
        Self::new_for_protocol(
            upstream,
            client_key,
            provider_key,
            allow_private,
            ProviderProtocol::OpenAi,
            ProviderAuthScheme::Auto,
        )
        .await
    }

    async fn new_for_protocol(
        upstream: &str,
        client_key: &str,
        provider_key: &str,
        allow_private: bool,
        protocol: ProviderProtocol,
        auth_scheme: ProviderAuthScheme,
    ) -> Result<Self, &'static str> {
        Self::new_for_protocol_with_path(
            upstream,
            client_key,
            provider_key,
            allow_private,
            protocol,
            auth_scheme,
            EndpointPolicy {
                custom_path: false,
                allow_public_query: false,
            },
        )
        .await
    }

    async fn new_for_protocol_with_path(
        upstream: &str,
        client_key: &str,
        provider_key: &str,
        allow_private: bool,
        protocol: ProviderProtocol,
        auth_scheme: ProviderAuthScheme,
        endpoint_policy: EndpointPolicy,
    ) -> Result<Self, &'static str> {
        let upstream = reqwest::Url::parse(upstream).map_err(|_| "invalid upstream URL")?;
        let loopback = match upstream.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        // A local speech engine may be plain HTTP at a private address when
        // the operator allows private targets (every resolved address is
        // checked below, and again on each request).
        let private_http = upstream.scheme() == "http"
            && !loopback
            && allow_private
            && protocol == ProviderProtocol::OpenAiSpeech;
        if !(upstream.scheme() == "https"
            || (upstream.scheme() == "http" && (loopback || private_http)))
            || !upstream.username().is_empty()
            || upstream.password().is_some()
            || (upstream.query().is_some()
                && (!endpoint_policy.allow_public_query || !public_endpoint_query(&upstream)))
            || upstream.fragment().is_some()
            || (!endpoint_policy.custom_path
                && !upstream.path().ends_with(match protocol {
                    ProviderProtocol::OpenAi => "/chat/completions",
                    ProviderProtocol::OpenAiResponses | ProviderProtocol::OpenAiToResponses => {
                        "/responses"
                    }
                    ProviderProtocol::OpenAiEmbeddings => "/embeddings",
                    ProviderProtocol::OpenAiImages => "/images/generations",
                    ProviderProtocol::OpenAiImageEdits => "/images",
                    ProviderProtocol::OpenAiTranscriptions => "/audio/transcriptions",
                    ProviderProtocol::OpenAiSpeech => "/audio/speech",
                    ProviderProtocol::OpenAiTranslations => "/audio/translations",
                    ProviderProtocol::OpenAiModerations => "/moderations",
                    ProviderProtocol::CohereRerank => "/rerank",
                    ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic => {
                        "/messages"
                    }
                    ProviderProtocol::OpenAiToAntigravity
                    | ProviderProtocol::Antigravity
                    | ProviderProtocol::AntigravityImages => "/v1internal:streamGenerateContent",
                    ProviderProtocol::Gemini | ProviderProtocol::OpenAiToGemini => "/models",
                }))
        {
            return Err("upstream must be a credential-free HTTPS protocol endpoint (HTTP is allowed for literal loopback only)");
        }
        let host = upstream.host_str().ok_or("upstream host is missing")?;
        let bare_host = host.trim_matches(['[', ']']);
        if matches!(
            bare_host.to_ascii_lowercase().trim_end_matches('.'),
            "metadata.google.internal" | "metadata.goog"
        ) {
            return Err("metadata endpoints are not allowed");
        }
        let port = upstream
            .port_or_known_default()
            .ok_or("upstream port is missing")?;
        let addresses: Vec<_> = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((bare_host, port)),
        )
        .await
        .map_err(|_| "upstream DNS resolution timed out")?
        .map_err(|_| "upstream DNS resolution failed")?
        .collect();
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|addr| !allowed_address(addr.ip(), allow_private || loopback))
        {
            return Err("upstream resolved to a forbidden address");
        }
        if private_http && !addresses.iter().all(|addr| private_http_address(addr.ip())) {
            return Err("plain HTTP speech upstreams must resolve to private addresses");
        }
        if !(16..=512).contains(&client_key.len())
            || (auth_scheme != ProviderAuthScheme::None
                && !(1..=8192).contains(&provider_key.len()))
            || (auth_scheme == ProviderAuthScheme::None && !provider_key.is_empty())
        {
            return Err("client key must be 16-512 bytes and provider credential 1-8192 bytes");
        }
        let auth_scheme = auth_scheme.resolve(protocol)?;
        let provider_credential = match auth_scheme {
            ProviderAuthScheme::None => String::new(),
            ProviderAuthScheme::Bearer => format!("Bearer {provider_key}"),
            ProviderAuthScheme::XApiKey
            | ProviderAuthScheme::XGoogApiKey
            | ProviderAuthScheme::QueryKey => provider_key.to_owned(),
            ProviderAuthScheme::Auto => unreachable!("authentication was resolved"),
        };
        let mut provider_key =
            HeaderValue::from_str(&provider_credential).map_err(|_| "invalid provider key")?;
        provider_key.set_sensitive(true);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(bare_host, &addresses)
            .connect_timeout(Duration::from_secs(5))
            .pool_max_idle_per_host(16)
            .build()
            .map_err(|_| "could not initialize HTTP client")?;
        Ok(Self {
            client,
            upstream,
            client_key: Arc::from(client_key),
            provider_key,
            permits: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
            routes: Arc::new(HashMap::new()),
            clients: Arc::new(policy::ClientPolicies::single(client_key)),
            product_connection: None,
            product_client_keys: false,
            product_fallbacks: Arc::new(Vec::new()),
            product_combo: None,
            control_plane: None,
            native_usage_reporting: false,
            antigravity_credits_mode: AntigravityCreditsMode::Off,
        })
    }

    /// Build the network-pinned runtime representation used by the Rust-owned
    /// control plane. Provider credentials never leave sensitive header storage.
    pub(crate) async fn live_provider(
        upstream: &str,
        provider_key: &str,
        allow_private: bool,
        auth_scheme: ProviderAuthScheme,
        credential_expires_at_unix: i64,
        configured_protocol: &str,
        allow_public_query: bool,
    ) -> Result<LiveProvider, &'static str> {
        let protocol = ProviderProtocol::from_configuration(upstream, configured_protocol)?;
        let state = Self::new_for_protocol_with_path(
            upstream,
            "rust-control-plane-validation-key",
            provider_key,
            allow_private,
            protocol,
            auth_scheme,
            EndpointPolicy {
                custom_path: configured_protocol != "auto",
                allow_public_query,
            },
        )
        .await?;
        Ok(LiveProvider {
            client: state.client,
            upstream: state.upstream,
            provider_key: state.provider_key,
            custom_headers: HeaderMap::new(),
            provider_id: None,
            provider_name: None,
            antigravity_project: None,
            antigravity_account: None,
            antigravity_profile: crate::antigravity_headers::ClientProfile::Cli,
            claude_identity: None,
            codex_account: None,
            kiro_account: None,
            cursor_ghost_off: false,
            tenant_id: Arc::from("red"),
            protocol,
            auth_scheme: auth_scheme.resolve(protocol)?,
            credential_expires_at_unix,
            rate_limit_scope: resilience::RateLimitScope::Auto,
            circuit: None,
            availability: None,
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_concurrent: None,
        })
    }

    pub(crate) fn control_target(
        provider: &LiveProvider,
        config: ControlTargetConfig,
        quota: Arc<TargetQuota>,
        model_quota: Option<Arc<TargetQuota>>,
    ) -> ModelTarget {
        let mut upstream = provider.upstream.clone();
        let mut protocol = config.protocol;
        let mut auth_scheme = provider.auth_scheme;
        let mut provider_key = provider.provider_key.clone();
        // OpenCode Go serves most models at chat completions, but its Anthropic
        // Messages models are reached at /messages with an x-api-key, as the
        // legacy OpencodeExecutor does (`opencode_go::target_format`).
        if provider.provider_name.as_deref() == Some("opencode-go")
            && protocol == ProviderProtocol::OpenAi
            && opencode_go::target_format(&config.model) == opencode_go::TargetFormat::Messages
        {
            if let Some(prefix) = upstream.path().strip_suffix("/chat/completions") {
                let path = format!("{prefix}/messages");
                upstream.set_path(&path);
                protocol = ProviderProtocol::OpenAiToAnthropic;
                auth_scheme = ProviderAuthScheme::XApiKey;
                // The stored credential carries the Bearer prefix of the chat scheme.
                if let Some(raw) = provider_key.as_bytes().strip_prefix(b"Bearer ") {
                    if let Ok(mut value) = HeaderValue::from_bytes(raw) {
                        value.set_sensitive(true);
                        provider_key = value;
                    }
                }
            }
        }
        // Its Responses models are reached at /responses with the Bearer key, and
        // answer a stream the handler translates back (`responses_adapter`).
        if provider.provider_name.as_deref() == Some("opencode-go")
            && protocol == ProviderProtocol::OpenAi
            && opencode_go::target_format(&config.model) == opencode_go::TargetFormat::Responses
        {
            if let Some(prefix) = upstream.path().strip_suffix("/chat/completions") {
                let path = format!("{prefix}/responses");
                upstream.set_path(&path);
                protocol = ProviderProtocol::OpenAiToResponses;
            }
        }
        // Legacy KimiExecutor.buildUrl and buildHeaders: the Claude format posts
        // to `/messages?beta=true` with x-api-key, the OpenAI format to chat
        // completions with a bearer.
        if kimi_coding::is_kimi_coding(provider.provider_name.as_deref())
            && matches!(
                protocol,
                ProviderProtocol::OpenAi
                    | ProviderProtocol::Anthropic
                    | ProviderProtocol::OpenAiToAnthropic
            )
        {
            kimi_coding::transport(
                &mut upstream,
                protocol != ProviderProtocol::OpenAi,
                &mut auth_scheme,
                &mut provider_key,
            );
        }
        // Legacy VertexExecutor.buildUrl: a Vertex account's Gemini publisher base
        // serves Gemini models; a Claude model goes to Anthropic rawPredict, a
        // Mistral model to Mistral rawPredict and a MaaS model to the
        // OpenAI-compatible endpoint, each under its normalized model id.
        let mut model = config.model;
        // Only a chat route is rerouted: the native Gemini API serves Gemini
        // models alone.
        if vertex::is_vertex(provider.provider_name.as_deref())
            && matches!(
                protocol,
                ProviderProtocol::Gemini | ProviderProtocol::OpenAiToGemini
            )
        {
            let route = vertex::route(&upstream, &model);
            if protocol == ProviderProtocol::OpenAiToGemini
                || route.transport == vertex::Transport::Gemini
            {
                model = route.model;
                match route.transport {
                    vertex::Transport::Gemini => {}
                    vertex::Transport::Anthropic => protocol = ProviderProtocol::OpenAiToAnthropic,
                    vertex::Transport::Mistral | vertex::Transport::OpenAi => {
                        protocol = ProviderProtocol::OpenAi;
                    }
                }
                if let Some(url) = route.url {
                    upstream = url;
                }
            }
        }
        // An image request to a chat provider goes to its sibling images endpoint.
        // Antigravity generates images with its non-streaming call.
        if protocol == ProviderProtocol::AntigravityImages {
            if let Some(prefix) = upstream.path().strip_suffix(":streamGenerateContent") {
                let path = format!("{prefix}:generateContent");
                upstream.set_path(&path);
            }
        }
        if protocol == ProviderProtocol::OpenAiImages
            && provider
                .provider_name
                .as_deref()
                .is_some_and(image_generation::is_cloudflare)
        {
            // Workers AI runs a model at `.../ai/run/<model>`.
            if let Some(prefix) = upstream.path().strip_suffix("/ai/v1/chat/completions") {
                let path = format!("{prefix}/ai/run/{model}");
                upstream.set_path(&path);
            }
        } else if protocol == ProviderProtocol::OpenAiImages {
            if let Some(prefix) = upstream.path().strip_suffix("/chat/completions") {
                let path = format!("{prefix}/images/generations");
                upstream.set_path(&path);
            }
        } else if protocol == ProviderProtocol::OpenAiImageEdits {
            // Legacy handleOpenRouterImageEdit: `.../images` beside the chat URL.
            if let Some(prefix) = upstream.path().strip_suffix("/chat/completions") {
                let path = format!("{prefix}/images");
                upstream.set_path(&path);
            }
        } else if protocol == ProviderProtocol::OpenAiTranscriptions {
            if provider.provider_name.as_deref() == Some("cohere") {
                upstream.set_path(audio_transcription::COHERE_TRANSCRIPTIONS_PATH);
            } else if let Some(prefix) = upstream.path().strip_suffix("/chat/completions") {
                let path = format!("{prefix}/audio/transcriptions");
                upstream.set_path(&path);
            }
        } else if protocol == ProviderProtocol::CohereRerank {
            // Legacy rerankRegistry `jina-ai`: a Jina account reranks at
            // `/rerank` beside its embeddings endpoint.
            if let Some(prefix) = upstream.path().strip_suffix("/embeddings") {
                let path = format!("{prefix}/rerank");
                upstream.set_path(&path);
            }
        } else if let Some(sibling) = match protocol {
            // Legacy audio and moderation registries: these endpoints sit
            // beside the provider's chat endpoint.
            ProviderProtocol::OpenAiSpeech => Some("audio/speech"),
            ProviderProtocol::OpenAiTranslations => Some("audio/translations"),
            ProviderProtocol::OpenAiModerations => Some("moderations"),
            _ => None,
        } {
            if let Some(prefix) = upstream.path().strip_suffix("/chat/completions") {
                let path = format!("{prefix}/{sibling}");
                upstream.set_path(&path);
            }
        }
        ModelTarget {
            client: provider.client.clone(),
            upstream,
            provider_key,
            custom_headers: provider.custom_headers.clone(),
            model,
            protocol,
            auth_scheme,
            credential_expires_at_unix: provider.credential_expires_at_unix,
            product_connection: None,
            product_model: None,
            provider_id: provider.provider_id.clone(),
            provider_name: provider.provider_name.clone(),
            model_rules: None,
            antigravity_project: provider.antigravity_project.clone(),
            antigravity_profile: provider.antigravity_profile,
            antigravity_account: provider.antigravity_account,
            claude_identity: provider.claude_identity.clone(),
            codex_account: provider.codex_account.clone(),
            kiro_account: provider.kiro_account.clone(),
            cursor_ghost_off: provider.cursor_ghost_off,
            rate_limit_scope: provider.rate_limit_scope,
            weight: config.weight,
            input_cost_per_million: config.input_cost_per_million,
            output_cost_per_million: config.output_cost_per_million,
            context_window_tokens: config.context_window_tokens,
            prompt: config.prompt,
            quota: Some(quota),
            model_quota,
            circuit: provider.circuit.clone(),
            availability: provider.availability.clone(),
            in_flight: provider.in_flight.clone(),
            max_concurrent: provider.max_concurrent,
            normalize_tool_call_id: false,
            preserve_developer_role: None,
            preserve_video_url: None,
            pool_group: None,
            priority: 0,
        }
    }

    pub fn with_control_plane(mut self, control_plane: control_plane::ControlPlane) -> Self {
        self.control_plane = Some(control_plane);
        self
    }

    pub fn with_native_usage_reporting(mut self, enabled: bool) -> Self {
        self.native_usage_reporting = enabled;
        self
    }

    /// Fail closed when the selected product connection is edited or disabled.
    pub fn with_product_connection(mut self, connection: product::ProductConnection) -> Self {
        self.product_connection = Some(connection);
        self
    }

    pub fn with_product_client_keys(mut self) -> Result<Self, &'static str> {
        if self.product_connection.is_none() {
            return Err("product client keys require a product connection");
        }
        if !self.routes.is_empty() && self.product_combo.is_none() {
            return Err("product client keys cannot be combined with environment routes");
        }
        self.product_client_keys = true;
        Ok(self)
    }

    /// Bind a strictly parsed dashboard combo to individually guarded product
    /// connections. This must be called before enabling product client keys.
    pub fn with_product_combo(
        mut self,
        combo: product_combo::ProductCombo,
        connections: Vec<product::ProductConnection>,
    ) -> Result<Self, &'static str> {
        if self.product_client_keys
            || self.product_combo.is_some()
            || !self.product_fallbacks.is_empty()
            || self.routes.len() != 1
        {
            return Err("invalid product combo initialization");
        }
        let primary = self
            .product_connection
            .as_ref()
            .ok_or("product combo needs a connection")?;
        let routes = Arc::get_mut(&mut self.routes).ok_or("product combo state is shared")?;
        let route = routes
            .get_mut(combo.name())
            .ok_or("product combo route missing")?;
        let route = Arc::get_mut(route).ok_or("product combo route is shared")?;
        if route.protocol != ProviderProtocol::OpenAi
            || !route.fallback
            || route.strategy != RouteStrategy::Priority
            || route.targets.len() != combo.targets.len()
            || connections.len() != combo.targets.len()
        {
            return Err("invalid product combo route");
        }
        for ((target, source), connection) in route
            .targets
            .iter_mut()
            .zip(combo.targets.iter())
            .zip(connections)
        {
            let loopback = target
                .upstream
                .host_str()
                .and_then(|h| h.parse::<IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback());
            if !connection.same_database(primary)
                || target.protocol != ProviderProtocol::OpenAi
                || target.model != source.model
                || Some(connection.upstream_url()) != product_provider::chat_url(&source.provider)
                || (!loopback && target.upstream.as_str() != connection.upstream_url())
            {
                return Err("product combo target does not match stored configuration");
            }
            target.product_model = Some(source.full_model.clone());
            target.provider_name = Some(Arc::from(source.provider.as_str()));
            target.product_connection = Some(connection);
        }
        self.product_combo = Some(combo);
        Ok(self)
    }

    /// Configure same-provider product accounts for pre-stream fallback.
    pub fn with_product_fallbacks(
        mut self,
        fallbacks: Vec<(product::ProductConnection, String)>,
    ) -> Result<Self, &'static str> {
        let primary = self
            .product_connection
            .as_ref()
            .ok_or("product fallback requires a connection")?;
        if !self.product_client_keys || self.product_combo.is_some() || fallbacks.len() > 8 {
            return Err("product fallback requires product client keys and at most eight accounts");
        }
        let mut result = Vec::with_capacity(fallbacks.len());
        for (connection, key) in fallbacks {
            let key = zeroize::Zeroizing::new(key);
            if !connection.same_provider_database(primary) || !(1..=8192).contains(&key.len()) {
                return Err("invalid product fallback");
            }
            let mut provider_key = HeaderValue::from_str(&format!("Bearer {}", key.as_str()))
                .map_err(|_| "invalid provider key")?;
            provider_key.set_sensitive(true);
            result.push(ProductFallback {
                connection,
                provider_key,
            });
        }
        self.product_fallbacks = Arc::new(result);
        Ok(self)
    }

    /// Replace the default client key with explicit per-key route policies.
    pub fn with_client_policies<F>(mut self, config: &str, resolve: F) -> Result<Self, &'static str>
    where
        F: Fn(&str) -> Option<String>,
    {
        self.clients = Arc::new(policy::ClientPolicies::parse(config, resolve)?);
        Ok(self)
    }

    /// Configure explicit OpenAI-compatible targets and bounded combo behavior.
    /// Credentials are resolved separately, never from JSON or request bodies.
    pub async fn with_routes<F>(
        mut self,
        config: &str,
        key: F,
        allow_private: bool,
    ) -> Result<Self, &'static str>
    where
        F: Fn(&str) -> Option<String>,
    {
        if self.product_client_keys {
            return Err("product client keys cannot be combined with environment routes");
        }
        let value: serde_json::Value =
            serde_json::from_str(config).map_err(|_| "invalid routes JSON")?;
        let entries = value.as_array().ok_or("routes must be an array")?;
        if entries.is_empty() || entries.len() > 64 {
            return Err("routes must contain 1-64 entries");
        }
        let mut routes = HashMap::new();
        for entry in entries {
            let object = entry.as_object().ok_or("invalid route")?;
            if object.keys().any(|k| {
                !["model", "protocol", "strategy", "fallback", "targets"].contains(&k.as_str())
            }) {
                return Err("unknown route field");
            }
            let alias = object
                .get("model")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .ok_or("invalid route model")?;
            let protocol = match object.get("protocol") {
                None => ProviderProtocol::OpenAi,
                Some(value) if value.as_str() == Some("openai") => ProviderProtocol::OpenAi,
                Some(value) if value.as_str() == Some("openai-responses") => {
                    ProviderProtocol::OpenAiResponses
                }
                Some(value) if value.as_str() == Some("openai-embeddings") => {
                    ProviderProtocol::OpenAiEmbeddings
                }
                Some(value) if value.as_str() == Some("openai-images") => {
                    ProviderProtocol::OpenAiImages
                }
                Some(value) if value.as_str() == Some("openai-transcriptions") => {
                    ProviderProtocol::OpenAiTranscriptions
                }
                Some(value) if value.as_str() == Some("openai-speech") => {
                    ProviderProtocol::OpenAiSpeech
                }
                Some(value) if value.as_str() == Some("openai-translations") => {
                    ProviderProtocol::OpenAiTranslations
                }
                Some(value) if value.as_str() == Some("openai-moderations") => {
                    ProviderProtocol::OpenAiModerations
                }
                Some(value) if value.as_str() == Some("cohere-rerank") => {
                    ProviderProtocol::CohereRerank
                }
                Some(value) if value.as_str() == Some("anthropic") => ProviderProtocol::Anthropic,
                Some(value) if value.as_str() == Some("openai-to-anthropic") => {
                    ProviderProtocol::OpenAiToAnthropic
                }
                Some(value) if value.as_str() == Some("openai-to-antigravity") => {
                    ProviderProtocol::OpenAiToAntigravity
                }
                Some(value) if value.as_str() == Some("openai-to-gemini") => {
                    ProviderProtocol::OpenAiToGemini
                }
                Some(value) if value.as_str() == Some("gemini") => ProviderProtocol::Gemini,
                Some(value) if value.as_str() == Some("antigravity") => {
                    ProviderProtocol::Antigravity
                }
                _ => return Err("unsupported route protocol"),
            };
            if matches!(
                protocol,
                ProviderProtocol::Gemini
                    | ProviderProtocol::Antigravity
                    | ProviderProtocol::OpenAiToAntigravity
                    | ProviderProtocol::OpenAiToGemini
            ) && !valid_gemini_model(alias)
            {
                return Err("invalid Google route model");
            }
            let strategy = match object.get("strategy") {
                None => RouteStrategy::Priority,
                Some(v) if v.as_str() == Some("priority") => RouteStrategy::Priority,
                Some(v) if v.as_str() == Some("auto") => RouteStrategy::Auto,
                Some(v) if v.as_str() == Some("round-robin") => RouteStrategy::RoundRobin,
                Some(v) if v.as_str() == Some("weighted") => RouteStrategy::Weighted,
                Some(v) if v.as_str() == Some("random") => RouteStrategy::Random,
                Some(v) if v.as_str() == Some("least-used") => RouteStrategy::LeastUsed,
                Some(v) if v.as_str() == Some("p2c") => RouteStrategy::P2c,
                Some(v) if v.as_str() == Some("fill-first") => RouteStrategy::FillFirst,
                Some(v) if v.as_str() == Some("strict-random") => RouteStrategy::StrictRandom,
                Some(v) if v.as_str() == Some("cost-optimized") => RouteStrategy::CostOptimized,
                Some(v) if v.as_str() == Some("context-optimized") => {
                    RouteStrategy::ContextOptimized
                }
                Some(v) if v.as_str() == Some("cache-optimized") => RouteStrategy::CacheOptimized,
                Some(v) if v.as_str() == Some("context-relay") => RouteStrategy::ContextRelay,
                Some(v) if v.as_str() == Some("fusion") => RouteStrategy::Fusion,
                Some(v) if v.as_str() == Some("pipeline") => RouteStrategy::Pipeline,
                Some(v) if v.as_str() == Some("reset-aware") => RouteStrategy::ResetAware,
                Some(v) if v.as_str() == Some("reset-window") => RouteStrategy::ResetWindow,
                Some(v) if v.as_str() == Some("headroom") => RouteStrategy::Headroom,
                Some(v) if v.as_str() == Some("quota-weighted") => RouteStrategy::QuotaWeighted,
                Some(v) if v.as_str() == Some("lkgp") => RouteStrategy::Lkgp,
                _ => return Err("unsupported route strategy"),
            };
            if matches!(
                strategy,
                RouteStrategy::ContextRelay | RouteStrategy::Fusion | RouteStrategy::Pipeline
            ) && matches!(
                protocol,
                ProviderProtocol::OpenAiEmbeddings
                    | ProviderProtocol::OpenAiImages
                    | ProviderProtocol::OpenAiTranscriptions
                    | ProviderProtocol::OpenAiSpeech
                    | ProviderProtocol::OpenAiTranslations
                    | ProviderProtocol::OpenAiModerations
                    | ProviderProtocol::CohereRerank
            ) {
                return Err("strategy requires a conversational protocol");
            }
            let fallback = match object.get("fallback") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid fallback")?,
            };
            let entries = object
                .get("targets")
                .and_then(|v| v.as_array())
                .ok_or("route targets required")?;
            if entries.is_empty() || entries.len() > 8 {
                return Err("route targets must contain 1-8 entries");
            }
            let mut targets = Vec::new();
            for entry in entries {
                let target = entry.as_object().ok_or("invalid target")?;
                if target.keys().any(|k| {
                    ![
                        "url",
                        "model",
                        "api_key_env",
                        "auth",
                        "protocol",
                        "weight",
                        "input_cost_per_million",
                        "output_cost_per_million",
                        "context_window_tokens",
                        "prompt",
                    ]
                    .contains(&k.as_str())
                }) {
                    return Err("unknown target field");
                }
                let url = target
                    .get("url")
                    .and_then(|v| v.as_str())
                    .ok_or("target URL required")?;
                let model = target
                    .get("model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .ok_or("target model required")?;
                let target_protocol = match target.get("protocol") {
                    None => protocol,
                    Some(value)
                        if protocol == ProviderProtocol::OpenAi
                            && value.as_str() == Some("openai") =>
                    {
                        ProviderProtocol::OpenAi
                    }
                    Some(value)
                        if protocol == ProviderProtocol::OpenAi
                            && value.as_str() == Some("openai-to-anthropic") =>
                    {
                        ProviderProtocol::OpenAiToAnthropic
                    }
                    Some(value)
                        if protocol == ProviderProtocol::OpenAi
                            && value.as_str() == Some("openai-to-antigravity") =>
                    {
                        ProviderProtocol::OpenAiToAntigravity
                    }
                    Some(value)
                        if protocol == ProviderProtocol::OpenAi
                            && value.as_str() == Some("openai-to-gemini") =>
                    {
                        ProviderProtocol::OpenAiToGemini
                    }
                    _ => return Err("unsupported target protocol for route"),
                };
                if matches!(
                    target_protocol,
                    ProviderProtocol::Gemini
                        | ProviderProtocol::Antigravity
                        | ProviderProtocol::OpenAiToAntigravity
                        | ProviderProtocol::OpenAiToGemini
                ) && !valid_gemini_model(model)
                {
                    return Err("invalid Google target model");
                }
                let key_name = target
                    .get("api_key_env")
                    .and_then(|v| v.as_str())
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 128
                            && s.bytes()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    })
                    .ok_or("invalid target key environment variable")?;
                let secret = key(key_name).ok_or("target provider key is missing")?;
                let weight = match target.get("weight") {
                    Some(value) if strategy == RouteStrategy::Weighted => value
                        .as_u64()
                        .and_then(|value| u32::try_from(value).ok())
                        .filter(|value| (1..=100).contains(value))
                        .ok_or("invalid target weight")?,
                    None if strategy == RouteStrategy::Weighted => {
                        return Err("weighted route targets require weights")
                    }
                    None => 1,
                    Some(_) => return Err("target weights require the weighted strategy"),
                };
                let target_cost = |field: &str| -> Result<Option<f64>, &'static str> {
                    target
                        .get(field)
                        .map(|value| {
                            value
                                .as_f64()
                                .filter(|value| {
                                    value.is_finite() && (0.0..=1_000_000.0).contains(value)
                                })
                                .ok_or("invalid target cost metadata")
                        })
                        .transpose()
                };
                let input_cost_per_million = target_cost("input_cost_per_million")?;
                let output_cost_per_million = target_cost("output_cost_per_million")?;
                let context_window_tokens = target
                    .get("context_window_tokens")
                    .map(|value| {
                        value
                            .as_u64()
                            .filter(|value| (1..=10_000_000).contains(value))
                            .ok_or("invalid target context metadata")
                    })
                    .transpose()?;
                let prompt = target
                    .get("prompt")
                    .map(|value| {
                        value
                            .as_str()
                            .map(str::trim)
                            .filter(|value| {
                                !value.is_empty() && value.len() <= 20_000 && !value.contains('\0')
                            })
                            .map(str::to_owned)
                            .ok_or("invalid target prompt")
                    })
                    .transpose()?;
                if strategy == RouteStrategy::CostOptimized
                    && (input_cost_per_million.is_none() || output_cost_per_million.is_none())
                {
                    return Err("cost-optimized targets require input and output costs");
                }
                if strategy == RouteStrategy::ContextOptimized && context_window_tokens.is_none() {
                    return Err("context-optimized targets require context windows");
                }
                let auth_scheme = match target.get("auth") {
                    None => ProviderAuthScheme::Auto.resolve(target_protocol)?,
                    Some(value)
                        if matches!(
                            target_protocol,
                            ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic
                        ) && value.as_str() == Some("x-api-key") =>
                    {
                        ProviderAuthScheme::XApiKey
                    }
                    Some(value)
                        if matches!(
                            target_protocol,
                            ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic
                        ) && value.as_str() == Some("bearer") =>
                    {
                        ProviderAuthScheme::Bearer
                    }
                    Some(value)
                        if target_protocol == ProviderProtocol::OpenAiToAntigravity
                            && value.as_str() == Some("bearer") =>
                    {
                        ProviderAuthScheme::Bearer
                    }
                    _ => return Err("unsupported target authentication"),
                };
                let proxy = Self::new_for_protocol(
                    url,
                    &self.client_key,
                    &secret,
                    allow_private,
                    target_protocol,
                    auth_scheme,
                )
                .await?;
                targets.push(ModelTarget {
                    client: proxy.client,
                    upstream: proxy.upstream,
                    provider_key: proxy.provider_key,
                    custom_headers: HeaderMap::new(),
                    model: model.to_string(),
                    protocol: target_protocol,
                    auth_scheme,
                    credential_expires_at_unix: 0,
                    product_connection: None,
                    product_model: None,
                    provider_id: None,
                    provider_name: None,
                    model_rules: None,
                    antigravity_project: None,
                    antigravity_account: None,
                    antigravity_profile: crate::antigravity_headers::ClientProfile::Cli,
                    claude_identity: None,
                    codex_account: None,
                    kiro_account: None,
                    cursor_ghost_off: false,
                    rate_limit_scope: resilience::RateLimitScope::Auto,
                    weight,
                    input_cost_per_million,
                    output_cost_per_million,
                    context_window_tokens,
                    prompt,
                    quota: None,
                    model_quota: None,
                    circuit: None,
                    availability: None,
                    in_flight: Arc::new(AtomicUsize::new(0)),
                    max_concurrent: None,
                    normalize_tool_call_id: false,
                    preserve_developer_role: None,
                    preserve_video_url: None,
                    pool_group: None,
                    priority: 0,
                });
            }
            if strategy == RouteStrategy::Weighted
                && targets.iter().map(|target| target.weight).sum::<u32>() != 100
            {
                return Err("weighted route target weights must total 100");
            }
            if routes
                .insert(
                    alias.to_string(),
                    Arc::new(ModelRoute {
                        public_model_alias: None,
                        provider_direct: false,
                        tenant_id: Arc::from("red"),
                        targets,
                        protocol,
                        strategy,
                        auto_weights: AutoRouteWeights::default(),
                        context_relay: control_plane::ComboContextRelayConfig::default(),
                        fusion: control_plane::ComboFusionConfig::default(),
                        pipeline: control_plane::ComboPipelineConfig::default(),
                        retry: control_plane::ComboRetryConfig::default(),
                        fallback,
                        cursor: Arc::new(AtomicUsize::new(0)),
                        seed: if strategy == RouteStrategy::StrictRandom {
                            secure_route_seed(alias)?
                        } else {
                            route_seed(alias)
                        },
                        last_good: Arc::new(AtomicUsize::new(NO_ROUTE_TARGET)),
                        sticky: Arc::new(std::sync::Mutex::new(None)),
                        client_routes: Vec::new(),
                        shared_targets: Vec::new(),
                        shared_target_count: 0,
                    }),
                )
                .is_some()
            {
                return Err("duplicate route model");
            }
        }
        self.routes = Arc::new(routes);
        Ok(self)
    }
}

impl ProviderProtocol {
    pub(crate) fn from_configuration(
        upstream: &str,
        configured: &str,
    ) -> Result<Self, &'static str> {
        if configured == "auto" {
            return Self::from_upstream(upstream);
        }
        let protocol = Self::parse(configured)?;
        match protocol {
            Self::OpenAi
            | Self::OpenAiResponses
            | Self::OpenAiEmbeddings
            | Self::OpenAiImages
            | Self::OpenAiTranscriptions
            | Self::OpenAiSpeech
            | Self::OpenAiTranslations
            | Self::OpenAiModerations
            | Self::CohereRerank
            | Self::Anthropic
            | Self::Gemini => Ok(protocol),
            _ => Err("explicit provider protocol must be a native API format"),
        }
    }

    pub(crate) fn parse(value: &str) -> Result<Self, &'static str> {
        match value {
            "openai" => Ok(Self::OpenAi),
            "openai-responses" => Ok(Self::OpenAiResponses),
            "openai-embeddings" => Ok(Self::OpenAiEmbeddings),
            "openai-images" => Ok(Self::OpenAiImages),
            "openai-transcriptions" => Ok(Self::OpenAiTranscriptions),
            "openai-speech" => Ok(Self::OpenAiSpeech),
            "openai-translations" => Ok(Self::OpenAiTranslations),
            "openai-moderations" => Ok(Self::OpenAiModerations),
            "cohere-rerank" => Ok(Self::CohereRerank),
            "anthropic" => Ok(Self::Anthropic),
            "openai-to-anthropic" => Ok(Self::OpenAiToAnthropic),
            "openai-to-responses" => Ok(Self::OpenAiToResponses),
            "openai-to-antigravity" => Ok(Self::OpenAiToAntigravity),
            "openai-to-gemini" => Ok(Self::OpenAiToGemini),
            "gemini" => Ok(Self::Gemini),
            "antigravity" => Ok(Self::Antigravity),
            _ => Err("unsupported combo protocol"),
        }
    }

    pub(crate) fn from_upstream(upstream: &str) -> Result<Self, &'static str> {
        let parsed = reqwest::Url::parse(upstream).map_err(|_| "invalid upstream URL")?;
        let path = parsed.path().trim_end_matches('/');
        if path.ends_with("/chat/completions") {
            Ok(Self::OpenAi)
        } else if path.ends_with("/responses") {
            Ok(Self::OpenAiResponses)
        } else if path.ends_with("/images/generations") {
            Ok(Self::OpenAiImages)
        } else if path.ends_with("/audio/transcriptions") {
            Ok(Self::OpenAiTranscriptions)
        } else if path.ends_with("/audio/speech") {
            Ok(Self::OpenAiSpeech)
        } else if path.ends_with("/audio/translations") {
            Ok(Self::OpenAiTranslations)
        } else if path.ends_with("/moderations") {
            Ok(Self::OpenAiModerations)
        } else if path.ends_with("/embeddings") {
            Ok(Self::OpenAiEmbeddings)
        } else if path.ends_with("/rerank") {
            Ok(Self::CohereRerank)
        } else if path.ends_with("/messages") {
            Ok(Self::Anthropic)
        } else if path.ends_with("/models") {
            Ok(Self::Gemini)
        } else if path.ends_with("/v1internal:streamGenerateContent") {
            Ok(Self::Antigravity)
        } else {
            Err("unsupported provider endpoint protocol")
        }
    }

    pub(crate) fn accepts_provider(self, provider: Self) -> bool {
        self == provider
            || matches!(
                (self, provider),
                (Self::OpenAiToAnthropic, Self::Anthropic)
                    | (Self::OpenAiToResponses, Self::OpenAiResponses)
                    | (Self::OpenAiToAntigravity, Self::Antigravity)
                    | (Self::OpenAiToGemini, Self::Gemini)
            )
    }
}

impl ProviderAuthScheme {
    pub(crate) fn parse(value: &str) -> Result<Self, &'static str> {
        match value {
            "auto" => Ok(Self::Auto),
            "none" => Ok(Self::None),
            "bearer" => Ok(Self::Bearer),
            "x-api-key" => Ok(Self::XApiKey),
            "x-goog-api-key" => Ok(Self::XGoogApiKey),
            "query-key" => Ok(Self::QueryKey),
            _ => Err("unsupported provider authentication scheme"),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Bearer => "bearer",
            Self::XApiKey => "x-api-key",
            Self::XGoogApiKey => "x-goog-api-key",
            Self::QueryKey => "query-key",
        }
    }

    fn resolve(self, protocol: ProviderProtocol) -> Result<Self, &'static str> {
        match (self, protocol) {
            (Self::None, ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity) => {
                Err("Antigravity endpoints require bearer authentication")
            }
            (Self::None, _) => Ok(Self::None),
            (Self::Auto, ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic) => {
                Ok(Self::XApiKey)
            }
            (Self::Auto, ProviderProtocol::Gemini | ProviderProtocol::OpenAiToGemini) => {
                Ok(Self::XGoogApiKey)
            }
            (Self::Auto, _) => Ok(Self::Bearer),
            (Self::XGoogApiKey, ProviderProtocol::Gemini | ProviderProtocol::OpenAiToGemini) => {
                Ok(Self::XGoogApiKey)
            }
            (
                Self::XGoogApiKey,
                ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity,
            ) => Err("Antigravity endpoints require bearer authentication"),
            (Self::XGoogApiKey, _) => Err("x-goog-api-key requires a Gemini endpoint"),
            (Self::Bearer, _) => Ok(Self::Bearer),
            (Self::QueryKey, _) => Ok(Self::QueryKey),
            (Self::XApiKey, ProviderProtocol::Gemini | ProviderProtocol::OpenAiToGemini) => {
                Err("Gemini endpoints require bearer or x-goog-api-key authentication")
            }
            (
                Self::XApiKey,
                ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity,
            ) => Err("Antigravity endpoints require bearer authentication"),
            (Self::XApiKey, _) => Ok(Self::XApiKey),
        }
    }
}

// A model is a single URL path segment; never let route data change the
// pinned host, path hierarchy, query string, or requested operation.
fn valid_gemini_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 256
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && model != "."
        && model != ".."
}

/// An address a plain HTTP speech engine may be reached at: one only the
/// private-target setting allows (a private or loopback address), never a
/// public one.
pub(crate) fn private_http_address(ip: IpAddr) -> bool {
    allowed_address(ip, true) && !allowed_address(ip, false)
}

pub(crate) fn allowed_address(ip: IpAddr, allow_private: bool) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let octets = ip.octets();
            if ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.is_link_local()
                || octets == [100, 100, 100, 200]
                || octets == [168, 63, 129, 16]
                || octets == [192, 0, 0, 192]
                || octets[0] == 0
                || octets[0] >= 224
            {
                return false;
            }
            let shared = octets[0] == 100 && (64..=127).contains(&octets[1]);
            let benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
            let reserved = (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
                || shared
                || benchmark
                || ip.is_documentation();
            !reserved && (allow_private || !(ip.is_private() || ip.is_loopback()))
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return allowed_address(IpAddr::V4(v4), allow_private);
            }
            if ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unicast_link_local()
                || ip
                    == "fd00:ec2::254"
                        .parse::<std::net::Ipv6Addr>()
                        .expect("constant address")
            {
                return false;
            }
            if ip.is_loopback() || ip.is_unique_local() {
                return allow_private;
            }
            let segments = ip.segments();
            // Reject non-global forms, 6to4, and the documentation prefix.
            segments[0] & 0xe000 == 0x2000
                && segments[0] != 0x2002
                && !(segments[0] == 0x2001 && segments[1] == 0x0db8)
        }
    }
}

pub fn router(state: ProxyState) -> Router {
    control_plane::prometheus_metrics::mark_process_start();
    Router::new()
        .route("/healthz", get(|| async { StatusCode::OK }))
        // Legacy per-model fallback chains (dashboard API, no routing effect).
        .route(
            "/api/fallback/chains",
            get(control_plane::fallback_chains::list)
                .post(control_plane::fallback_chains::register)
                .delete(control_plane::fallback_chains::remove),
        )
        // Legacy opt-in Prometheus scrape endpoint and its token.
        .route(
            "/api/metrics",
            get(control_plane::prometheus_metrics::scrape),
        )
        .route(
            "/api/metrics/token",
            get(control_plane::prometheus_metrics::token_state)
                .post(control_plane::prometheus_metrics::mint_token)
                .delete(control_plane::prometheus_metrics::revoke_token),
        )
        .route(
            "/api/admin/prometheus",
            get(control_plane::prometheus_metrics::get_settings)
                .put(control_plane::prometheus_metrics::put_settings),
        )
        // Compatibility for the existing CLI/tray readiness probe. The Rust
        // server owns this route now; no Next.js handler is involved.
        .route(
            "/api/monitoring/health",
            get(control_plane::provider_discovery::monitoring_health),
        )
        .route("/readyz", get(ready))
        .route("/api/auth/config", get(control_plane::auth_config))
        .route(
            "/api/auth/local/setup",
            post(control_plane::local_admin_setup),
        )
        .route(
            "/api/auth/local/login",
            post(control_plane::local_admin_login),
        )
        .route("/api/auth/oidc/login", get(control_plane::oidc_login))
        .route("/api/auth/oidc/callback", get(control_plane::oidc_callback))
        .route("/api/auth/logout", post(control_plane::oidc_logout))
        .route("/api/cli/connect", post(control_plane::cli_tokens::connect))
        .route(
            "/api/cli/tokens",
            get(control_plane::cli_tokens::list).post(control_plane::cli_tokens::create),
        )
        .route(
            "/api/cli/tokens/{id}",
            delete(control_plane::cli_tokens::revoke),
        )
        .route("/api/cli/whoami", get(control_plane::cli_tokens::whoami))
        // Outbound proxy registry (legacy management and settings routes).
        .route(
            "/api/v1/management/proxies",
            get(control_plane::proxy_registry::list)
                .post(control_plane::proxy_registry::create)
                .patch(control_plane::proxy_registry::update)
                .delete(control_plane::proxy_registry::remove),
        )
        .route(
            "/api/v1/management/proxies/assignments",
            get(control_plane::proxy_registry::list_assignments)
                .put(control_plane::proxy_registry::put_assignment),
        )
        .route(
            "/api/v1/management/proxies/bulk-assign",
            put(control_plane::proxy_registry::bulk_assign),
        )
        .route(
            "/api/v1/management/proxies/health",
            get(control_plane::proxy_registry::health),
        )
        .route(
            "/api/v1/management/proxy-subscriptions",
            get(control_plane::proxy_subscriptions::list)
                .post(control_plane::proxy_subscriptions::create),
        )
        .route(
            "/api/v1/management/proxy-subscriptions/{id}",
            get(control_plane::proxy_subscriptions::get_one)
                .patch(control_plane::proxy_subscriptions::update)
                .delete(control_plane::proxy_subscriptions::remove),
        )
        .route(
            "/api/v1/management/proxy-subscriptions/{id}/refresh",
            post(control_plane::proxy_subscriptions::refresh),
        )
        .route(
            "/api/v1/management/proxy-subscriptions/{id}/nodes",
            get(control_plane::proxy_subscriptions::nodes),
        )
        .route(
            "/api/settings/proxies",
            get(control_plane::proxy_registry::list)
                .post(control_plane::proxy_registry::create)
                .patch(control_plane::proxy_registry::update)
                .delete(control_plane::proxy_registry::remove),
        )
        .route(
            "/api/settings/proxies/assignments",
            get(control_plane::proxy_registry::list_assignments)
                .put(control_plane::proxy_registry::put_assignment),
        )
        .route(
            "/api/settings/proxies/bulk-assign",
            put(control_plane::proxy_registry::bulk_assign),
        )
        .route(
            "/api/settings/proxies/health",
            get(control_plane::proxy_registry::health),
        )
        .route(
            "/api/settings/proxies/pool",
            get(control_plane::proxy_registry::get_pool)
                .put(control_plane::proxy_registry::put_pool_member)
                .delete(control_plane::proxy_registry::delete_pool_member)
                .patch(control_plane::proxy_registry::patch_pool_strategy),
        )
        .route(
            "/api/admin/proxy-settings",
            get(control_plane::proxy_registry::get_settings)
                .put(control_plane::proxy_registry::put_settings),
        )
        .route(
            "/api/oauth/{provider}/authorize",
            get(control_plane::authorize_provider_oauth),
        )
        .route(
            "/api/oauth/{provider}/exchange",
            post(control_plane::exchange_provider_oauth),
        )
        .route("/api/admin/providers", get(control_plane::list))
        .route(
            "/api/admin/oidc",
            get(control_plane::get_oidc)
                .put(control_plane::put_oidc)
                .delete(control_plane::delete_oidc),
        )
        .route(
            "/api/admin/oidc/discover",
            post(control_plane::discover_oidc),
        )
        .route(
            "/api/admin/provider-nodes",
            get(control_plane::provider_nodes::list),
        )
        .route(
            "/api/admin/provider-nodes/{id}/headers",
            get(control_plane::provider_headers::get_node_headers)
                .put(control_plane::provider_headers::put_node_headers),
        )
        .route(
            "/api/admin/provider-nodes/{id}",
            get(control_plane::provider_nodes::get_node)
                .put(control_plane::provider_nodes::put)
                .delete(control_plane::provider_nodes::remove),
        )
        .route(
            "/api/admin/providers/{id}",
            put(control_plane::put_provider).delete(control_plane::delete_provider),
        )
        .route(
            "/api/admin/providers/{id}/group",
            put(control_plane::provider_groups::put),
        )
        .route(
            "/api/admin/provider-groups",
            get(control_plane::provider_groups::list),
        )
        .route(
            "/api/admin/providers/{id}/purge",
            delete(control_plane::purge_provider),
        )
        .route(
            "/api/admin/providers/{id}/discovery",
            get(control_plane::provider_discovery::get_config)
                .put(control_plane::provider_discovery::put_config)
                .post(control_plane::provider_discovery::discover),
        )
        .route(
            "/api/admin/providers/{id}/model-rules",
            get(control_plane::provider_rules::get_rules)
                .put(control_plane::provider_rules::put_rules),
        )
        .route(
            "/api/admin/providers/{id}/discovery/adopt-legacy",
            post(control_plane::provider_discovery::adopt_legacy),
        )
        .route(
            "/api/admin/providers/{id}/headers",
            get(control_plane::provider_headers::get_headers)
                .put(control_plane::provider_headers::put_headers),
        )
        .route(
            "/api/admin/providers/{id}/test",
            post(control_plane::diagnose_provider),
        )
        .route(
            "/api/admin/credential-health",
            get(control_plane::provider_discovery::get_credential_health),
        )
        .route(
            "/api/admin/webhooks",
            get(control_plane::webhooks::list_webhooks)
                .post(control_plane::webhooks::create_webhook),
        )
        .route(
            "/api/admin/webhooks/{id}",
            get(control_plane::webhooks::get_webhook)
                .put(control_plane::webhooks::update_webhook)
                .delete(control_plane::webhooks::delete_webhook),
        )
        .route(
            "/api/admin/webhooks/{id}/deliveries",
            get(control_plane::webhooks::get_webhook_deliveries),
        )
        .route(
            "/api/admin/webhooks/{id}/test",
            post(control_plane::webhooks::test_webhook),
        )
        .route(
            "/api/admin/credential-health/sweep",
            post(control_plane::provider_discovery::sweep_credential_health),
        )
        .route(
            "/api/admin/providers/{id}/oauth/rotate",
            post(control_plane::rotate_provider_oauth),
        )
        .route(
            "/api/admin/providers/{id}/oauth/refresh",
            post(control_plane::refresh_provider_oauth),
        )
        .route(
            "/api/providers/{id}/cc-alias",
            get(control_plane::cc_discovery::get_override)
                .put(control_plane::cc_discovery::put_override),
        )
        .route(
            "/api/settings/cc-discovery-metrics",
            get(control_plane::cc_discovery::get_metrics),
        )
        .route(
            "/api/providers/{id}/param-filters",
            get(control_plane::param_filters::get_filters)
                .put(control_plane::param_filters::put_filters)
                .delete(control_plane::param_filters::delete_filters),
        )
        .route(
            "/api/providers/{id}/refresh",
            post(control_plane::refresh_provider_oauth_compat),
        )
        .route(
            "/api/providers/codex-auth/import",
            post(control_plane::import_codex_auth),
        )
        .route(
            "/api/providers/codex-auth/import-bulk",
            post(control_plane::import_codex_auth_bulk),
        )
        .route(
            "/api/providers/codex-auth/zip-extract",
            post(control_plane::extract_codex_auth_zip),
        )
        .route(
            "/api/providers/{id}/codex-auth/export",
            post(control_plane::export_codex_auth),
        )
        .route(
            "/api/providers/claude-auth/import",
            post(control_plane::import_claude_auth),
        )
        .route(
            "/api/providers/claude-auth/import-bulk",
            post(control_plane::import_claude_auth_bulk),
        )
        .route(
            "/api/providers/claude-auth/zip-extract",
            post(control_plane::extract_claude_auth_zip),
        )
        .route(
            "/api/providers/{id}/claude-auth/export",
            post(control_plane::export_claude_auth),
        )
        .route(
            "/api/providers/agy-auth/import",
            post(control_plane::import_agy_auth),
        )
        .route(
            "/api/providers/agy-auth/import-bulk",
            post(control_plane::import_agy_auth_bulk),
        )
        .route(
            "/api/providers/agy-auth/zip-extract",
            post(control_plane::extract_agy_auth_zip),
        )
        .route(
            "/api/admin/client-keys",
            get(control_plane::list_client_keys).post(control_plane::issue_client_key),
        )
        .route(
            "/api/admin/client-keys/{id}",
            put(control_plane::put_client_key).delete(control_plane::delete_client_key),
        )
        .route(
            "/api/admin/client-keys/{id}/rotate",
            post(control_plane::rotate_client_key),
        )
        .route(
            "/api/admin/request-log",
            get(control_plane::get_request_log),
        )
        .route(
            "/api/admin/request-log/summary",
            get(control_plane::get_request_log_summary),
        )
        .route(
            "/api/admin/request-log/{id}/explain",
            get(control_plane::get_request_explanation),
        )
        .route(
            "/api/admin/request-log/in-flight",
            get(control_plane::get_in_flight_requests),
        )
        .route(
            "/api/admin/budgets",
            get(control_plane::list_shared_budgets).post(control_plane::create_shared_budget),
        )
        .route(
            "/api/admin/budgets/{id}",
            put(control_plane::put_shared_budget).delete(control_plane::delete_shared_budget),
        )
        .route(
            "/api/usage/token-limits",
            get(control_plane::token_limits)
                .post(control_plane::put_token_limit)
                .delete(control_plane::delete_token_limit),
        )
        .route("/api/admin/usage", get(control_plane::get_usage_report))
        .route(
            "/api/admin/usage/breakdown",
            get(control_plane::get_usage_breakdown),
        )
        .route(
            "/api/admin/usage/analytics",
            get(control_plane::get_usage_analytics),
        )
        .route(
            "/api/usage/analytics",
            get(control_plane::get_usage_analytics),
        )
        .route(
            "/api/usage/model-latency-stats",
            get(control_plane::get_model_latency_stats),
        )
        .route(
            "/api/admin/usage/model-latency-stats",
            get(control_plane::get_model_latency_stats),
        )
        .route(
            "/api/admin/legacy-usage",
            get(control_plane::get_legacy_usage_report),
        )
        .route(
            "/api/admin/usage/maintenance",
            post(control_plane::maintain_usage),
        )
        .route(
            "/api/usage-sinks/types",
            get(control_plane::usage_export_types),
        )
        .route(
            "/api/usage-sinks",
            get(control_plane::list_usage_exports).post(control_plane::create_usage_export),
        )
        .route(
            "/api/admin/legacy-usage-sinks",
            get(control_plane::legacy_usage_sink_adoption::list),
        )
        .route(
            "/api/admin/legacy-usage-sinks/{id}/adopt",
            post(control_plane::legacy_usage_sink_adoption::adopt),
        )
        .route(
            "/api/usage-sinks/{id}",
            get(control_plane::get_usage_export)
                .patch(control_plane::update_usage_export)
                .put(control_plane::update_usage_export)
                .delete(control_plane::delete_usage_export),
        )
        .route(
            "/api/usage-sinks/{id}/test",
            post(control_plane::test_usage_export),
        )
        .route(
            "/api/log-export/otlp-templates",
            get(control_plane::otlp_templates),
        )
        .route(
            "/api/log-export/types",
            get(control_plane::log_export::list_types),
        )
        .route(
            "/api/log-export/destinations",
            get(control_plane::log_export::list_destinations)
                .post(control_plane::log_export::create_destination),
        )
        .route(
            "/api/log-export/destinations/{id}",
            get(control_plane::log_export::get_destination)
                .put(control_plane::log_export::update_destination)
                .delete(control_plane::log_export::delete_destination),
        )
        .route(
            "/api/log-export/destinations/{id}/run",
            post(control_plane::log_export::run_destination),
        )
        .route(
            "/api/log-export/destinations/{id}/test",
            post(control_plane::log_export::test_destination),
        )
        .route(
            "/api/log-export/status",
            get(control_plane::log_export::status),
        )
        .route(
            "/api/quota/groups",
            get(control_plane::quota_pools::list_groups_route)
                .post(control_plane::quota_pools::create_group_route),
        )
        .route(
            "/api/quota/groups/{id}",
            axum::routing::patch(control_plane::quota_pools::rename_group_route)
                .delete(control_plane::quota_pools::delete_group_route),
        )
        .route(
            "/api/quota/pools",
            get(control_plane::quota_pools::list_pools_route)
                .post(control_plane::quota_pools::create_pool_route),
        )
        .route(
            "/api/quota/pools/{id}",
            get(control_plane::quota_pools::get_pool_route)
                .patch(control_plane::quota_pools::update_pool_route)
                .delete(control_plane::quota_pools::delete_pool_route),
        )
        .route(
            "/api/quota/pools/{id}/usage",
            get(control_plane::quota_pools::pool_usage_route),
        )
        .route(
            "/api/quota/pools/{id}/log",
            get(control_plane::quota_pools::pool_log_route),
        )
        .route(
            "/api/quota/pools/{id}/schedules",
            get(control_plane::quota_pools::list_schedules_route)
                .put(control_plane::quota_pools::replace_schedules_route),
        )
        .route(
            "/api/quota/plans",
            get(control_plane::quota_pools::list_plans_route),
        )
        .route(
            "/api/quota/preview",
            get(control_plane::quota_pools::preview_route),
        )
        .route(
            "/api/quota/keys/{id}/models",
            get(control_plane::key_models_route),
        )
        .route(
            "/api/quota/key-scopes",
            get(control_plane::quota_share::list_key_scopes_route),
        )
        .route(
            "/api/quota/plans/{connection_id}",
            get(control_plane::quota_pools::get_plan_route)
                .put(control_plane::quota_pools::put_plan_route)
                .delete(control_plane::quota_pools::delete_plan_route),
        )
        .route(
            "/api/usage-sinks/{id}/deliveries",
            get(control_plane::get_usage_export_deliveries),
        )
        .route(
            "/api/usage-sinks/{id}/deliveries/{delivery_id}/retry",
            post(control_plane::retry_usage_export_delivery),
        )
        .route("/api/admin/tenants", get(control_plane::list_tenants))
        .route(
            "/api/admin/tenants/{id}",
            put(control_plane::put_tenant).delete(control_plane::delete_tenant),
        )
        .route(
            "/api/admin/identity-bindings",
            get(control_plane::list_identity_bindings),
        )
        .route(
            "/api/admin/identity-bindings/{id}",
            put(control_plane::put_identity_binding).delete(control_plane::delete_identity_binding),
        )
        .route(
            "/api/tenant/me",
            get(control_plane::tenant_portal::tenant_me),
        )
        .route(
            "/api/tenant/users",
            get(control_plane::tenant_portal::tenant_users),
        )
        .route(
            "/api/tenant/usage",
            get(control_plane::tenant_portal::tenant_usage),
        )
        .route(
            "/api/tenant/keys",
            get(control_plane::tenant_portal::tenant_keys),
        )
        .route(
            "/api/admin/audit-log",
            get(control_plane::list_audit_events),
        )
        .route(
            "/api/compliance/audit-log",
            get(control_plane::list_audit_events),
        )
        .route(
            "/api/provision/client-keys/{id}",
            put(control_plane::provision_client_key),
        )
        .route("/api/admin/combos", get(control_plane::list_combos))
        .route(
            "/api/admin/model-aliases",
            get(control_plane::model_aliases::list).post(control_plane::model_aliases::create),
        )
        .route(
            "/api/admin/model-aliases/{id}",
            get(control_plane::model_aliases::get_one)
                .put(control_plane::model_aliases::put)
                .delete(control_plane::model_aliases::remove),
        )
        .route(
            "/api/admin/provider-models",
            get(control_plane::provider_models::list).post(control_plane::provider_models::create),
        )
        .route(
            "/api/admin/provider-models/{id}",
            put(control_plane::provider_models::put)
                .get(control_plane::provider_models::get_one)
                .delete(control_plane::provider_models::remove),
        )
        .route(
            "/api/admin/model-capability-overrides",
            get(control_plane::model_capability_overrides::list)
                .patch(control_plane::model_capability_overrides::upsert)
                .delete(control_plane::model_capability_overrides::remove),
        )
        .route(
            "/api/keys/groups",
            get(control_plane::key_groups::list).post(control_plane::key_groups::create),
        )
        .route(
            "/api/keys/groups/{id}",
            get(control_plane::key_groups::get_one)
                .put(control_plane::key_groups::update)
                .delete(control_plane::key_groups::remove),
        )
        .route(
            "/api/keys/groups/{id}/keys",
            get(control_plane::key_groups::members)
                .post(control_plane::key_groups::add_member)
                .delete(control_plane::key_groups::remove_member),
        )
        .route(
            "/api/keys/groups/{id}/permissions",
            get(control_plane::key_groups::permissions)
                .post(control_plane::key_groups::add_permission)
                .delete(control_plane::key_groups::remove_permission),
        )
        .route(
            "/api/model-capability-overrides",
            get(control_plane::model_capability_overrides::list)
                .patch(control_plane::model_capability_overrides::upsert)
                .delete(control_plane::model_capability_overrides::remove),
        )
        .route(
            "/api/admin/payload-rules",
            get(control_plane::payload_rules_api::get).put(control_plane::payload_rules_api::put),
        )
        .route(
            "/api/admin/provider-models/{id}/headers",
            get(control_plane::provider_models::get_headers)
                .put(control_plane::provider_models::put_headers),
        )
        .route(
            "/api/admin/model-catalog",
            get(control_plane::list_model_catalog),
        )
        .route(
            "/api/admin/model-catalog/search/models",
            get(control_plane::search_model_catalog),
        )
        .route(
            "/api/admin/model-catalog/{provider}",
            get(control_plane::get_model_catalog_provider),
        )
        .route(
            "/api/admin/model-catalog/refresh",
            post(control_plane::refresh_model_catalog),
        )
        .route(
            "/api/admin/combos/{id}",
            put(control_plane::put_combo).delete(control_plane::delete_combo),
        )
        .route(
            "/api/admin/combos/{id}/lkgp",
            axum::routing::delete(control_plane::delete_combo_route_pin),
        )
        .route(
            "/api/admin/legacy-combos",
            get(control_plane::legacy_combo_adoption::list),
        )
        .route(
            "/api/admin/legacy-combos/{id}/adopt",
            post(control_plane::legacy_combo_adoption::adopt),
        )
        .route(
            "/api/admin/legacy-oidc",
            get(control_plane::legacy_oidc_adoption::get),
        )
        .route(
            "/api/admin/legacy-oidc/adopt",
            post(control_plane::legacy_oidc_adoption::adopt),
        )
        .route(
            "/api/admin/provider-health",
            get(control_plane::list_provider_health),
        )
        .route(
            "/api/admin/runtime-settings",
            get(control_plane::get_runtime_settings).put(control_plane::put_runtime_settings),
        )
        .route(
            "/api/admin/global-settings",
            get(control_plane::get_global_settings),
        )
        .route(
            "/api/admin/global-settings/{key}",
            put(control_plane::put_global_setting),
        )
        .route(
            "/api/settings/feature-flags",
            get(control_plane::feature_flags::get)
                .put(control_plane::feature_flags::put)
                .delete(control_plane::feature_flags::clear),
        )
        .route(
            "/api/cache",
            get(control_plane::response_cache_store::get_response_cache)
                .delete(control_plane::response_cache_store::delete_response_cache),
        )
        .route(
            "/api/cache/entries",
            get(control_plane::response_cache_store::list_response_cache_entries)
                .delete(control_plane::response_cache_store::delete_response_cache_entries),
        )
        .route(
            "/api/admin/translator",
            get(control_plane::translator_api::list_translator_pairs),
        )
        .route(
            "/api/admin/translator/translate",
            post(control_plane::translator_api::translate_body),
        )
        // The same cache views under the admin prefix the dashboard calls.
        .route(
            "/api/admin/cache",
            get(control_plane::response_cache_store::get_response_cache)
                .delete(control_plane::response_cache_store::delete_response_cache),
        )
        .route(
            "/api/admin/cache/entries",
            get(control_plane::response_cache_store::list_response_cache_entries)
                .delete(control_plane::response_cache_store::delete_response_cache_entries),
        )
        .route(
            "/api/analytics/compression",
            get(control_plane::compression_analytics::get_compression_analytics),
        )
        // Skills, also under the admin prefix the dashboard calls.
        .route(
            "/api/skills",
            get(control_plane::skill_registry::list_skills),
        )
        .route(
            "/api/skills/install",
            post(control_plane::skill_registry::install_skill),
        )
        .route(
            "/api/skills/marketplace/install",
            post(control_plane::skill_registry::install_marketplace_skill),
        )
        .route(
            "/api/skills/executions",
            get(control_plane::skill_registry::list_skill_executions),
        )
        .route(
            "/api/skills/{id}",
            put(control_plane::skill_registry::update_skill)
                .delete(control_plane::skill_registry::delete_skill),
        )
        .route(
            "/api/admin/skills",
            get(control_plane::skill_registry::list_skills),
        )
        .route(
            "/api/admin/skills/install",
            post(control_plane::skill_registry::install_skill),
        )
        .route(
            "/api/admin/skills/marketplace/install",
            post(control_plane::skill_registry::install_marketplace_skill),
        )
        .route(
            "/api/admin/skills/executions",
            get(control_plane::skill_registry::list_skill_executions),
        )
        .route(
            "/api/admin/skills/{id}",
            put(control_plane::skill_registry::update_skill)
                .delete(control_plane::skill_registry::delete_skill),
        )
        .route(
            "/api/guardrails",
            get(control_plane::guardrail_events::get_guardrails),
        )
        .route(
            "/api/guardrails/events",
            get(control_plane::guardrail_events::get_guardrail_events),
        )
        // The same views under the admin prefix the dashboard calls.
        .route(
            "/api/admin/guardrails",
            get(control_plane::guardrail_events::get_guardrails),
        )
        .route(
            "/api/admin/guardrails/events",
            get(control_plane::guardrail_events::get_guardrail_events),
        )
        // The A2A JSON-RPC endpoint, Agent Cards and task routes.
        .route(
            "/a2a",
            post(control_plane::a2a_tasks::json_rpc)
                .options(control_plane::a2a_tasks::json_rpc_options),
        )
        .route(
            "/.well-known/agent.json",
            get(control_plane::a2a_tasks::agent_card),
        )
        .route(
            "/.well-known/agent-card.json",
            get(control_plane::a2a_tasks::agent_card_v1),
        )
        .route("/api/a2a/status", get(control_plane::a2a_tasks::status))
        .route(
            "/api/a2a/tasks",
            get(control_plane::a2a_tasks::list_tasks).post(control_plane::a2a_tasks::delegate_task),
        )
        .route(
            "/api/a2a/tasks/history",
            get(control_plane::a2a_tasks::task_history),
        )
        .route(
            "/api/a2a/tasks/updates",
            get(control_plane::a2a_tasks::task_updates),
        )
        .route(
            "/api/a2a/tasks/{id}",
            get(control_plane::a2a_tasks::get_task),
        )
        .route(
            "/api/a2a/tasks/{id}/cancel",
            post(control_plane::a2a_tasks::cancel),
        )
        // The management MCP server.
        .route(
            "/api/mcp/stream",
            post(control_plane::mcp_server::post_stream)
                .get(control_plane::mcp_server::get_stream)
                .delete(control_plane::mcp_server::delete_stream),
        )
        .route(
            "/api/mcp/sse",
            post(control_plane::mcp_server::post_sse).get(control_plane::mcp_server::get_sse),
        )
        .route("/api/mcp/tools", get(control_plane::mcp_server::tools))
        .route("/api/openapi/spec", get(control_plane::api_catalog::get))
        .route(
            "/api/agent-skills",
            get(control_plane::mcp_server::agent_skills),
        )
        .route(
            "/api/agent-skills/coverage",
            get(control_plane::mcp_server::agent_skills_coverage),
        )
        .route(
            "/api/agent-skills/{id}",
            get(control_plane::mcp_server::agent_skill),
        )
        .route(
            "/api/agent-skills/{id}/raw",
            get(control_plane::mcp_server::agent_skill_raw),
        )
        .route(
            "/api/radar/referrals",
            get(control_plane::mcp_server::radar_referrals),
        )
        .route(
            "/api/radar/offers",
            get(control_plane::mcp_server::radar_offers),
        )
        .route(
            "/api/radar/intel",
            get(control_plane::mcp_server::radar_intel),
        )
        .route(
            "/api/radar/offers/sync",
            post(control_plane::mcp_server::sync_radar_offers),
        )
        .route(
            "/api/radar/intel/sync",
            post(control_plane::mcp_server::sync_radar_intel),
        )
        .route(
            "/api/radar/sync-all",
            post(control_plane::mcp_server::sync_radar_all),
        )
        .route(
            "/api/radar/catalog",
            get(control_plane::mcp_server::radar_catalog),
        )
        .route(
            "/api/radar/status",
            get(control_plane::mcp_server::radar_status),
        )
        .route(
            "/api/radar/settings",
            get(control_plane::mcp_server::radar_settings)
                .post(control_plane::mcp_server::update_radar_settings),
        )
        .route(
            "/api/radar/sync",
            post(control_plane::mcp_server::sync_radar),
        )
        .route(
            "/api/radar/local-model-state",
            get(control_plane::mcp_server::radar_local_state)
                .patch(control_plane::mcp_server::update_radar_local_state)
                .put(control_plane::mcp_server::update_radar_local_state)
                .delete(control_plane::mcp_server::delete_radar_local_state),
        )
        .route("/api/mcp/status", get(control_plane::mcp_server::status))
        .route("/api/mcp/restart", post(control_plane::mcp_server::restart))
        .route(
            "/api/mcp/stdio",
            post(control_plane::mcp_server::post_stdio),
        )
        .route(
            "/api/compression/retrieve",
            post(control_plane::mcp_server::compression_retrieve),
        )
        .route("/api/mcp/audit", get(control_plane::mcp_server::audit))
        .route(
            "/api/mcp/audit/stats",
            get(control_plane::mcp_server::audit_stats_route),
        )
        .route(
            "/api/settings/mcp",
            get(control_plane::mcp_server::get_settings)
                .put(control_plane::mcp_server::put_settings),
        )
        .route(
            "/api/admin/settings/mcp",
            get(control_plane::mcp_server::get_settings)
                .put(control_plane::mcp_server::put_settings),
        )
        .route(
            "/api/settings/a2a",
            get(control_plane::a2a_tasks::get_settings).put(control_plane::a2a_tasks::put_settings),
        )
        .route(
            "/api/admin/settings/a2a",
            get(control_plane::a2a_tasks::get_settings).put(control_plane::a2a_tasks::put_settings),
        )
        // The Conductor fleet (legacy src/app/api/conductor).
        .route(
            "/api/conductor/fleet",
            get(control_plane::conductor_api::fleet),
        )
        .route(
            "/api/conductor/tasks",
            post(control_plane::conductor_api::create_task),
        )
        .route(
            "/api/conductor/tasks/{id}",
            get(control_plane::conductor_api::task),
        )
        .route(
            "/api/conductor/tasks/{id}/cancel",
            post(control_plane::conductor_api::cancel_task),
        )
        .route(
            "/api/conductor/ask",
            post(control_plane::conductor_api::ask),
        )
        // Cloud agents (legacy src/app/api/v1/agents).
        .route(
            "/api/v1/agents/tasks",
            get(control_plane::cloud_agents_api::list_tasks)
                .post(control_plane::cloud_agents_api::create_task)
                .delete(control_plane::cloud_agents_api::delete_task_by_query),
        )
        .route(
            "/api/v1/agents/tasks/{id}",
            get(control_plane::cloud_agents_api::get_task)
                .post(control_plane::cloud_agents_api::task_action)
                .delete(control_plane::cloud_agents_api::delete_task),
        )
        .route(
            "/api/v1/agents/credentials",
            get(control_plane::cloud_agents_api::list_credentials)
                .post(control_plane::cloud_agents_api::save_credential),
        )
        .route(
            "/api/v1/agents/health",
            get(control_plane::cloud_agents_api::health),
        )
        // The modality bridges.
        .route(
            "/api/modality-bridge/video/runtime",
            get(control_plane::modality_bridge_api::video_runtime),
        )
        // The Issue Agent (legacy src/app/api/issue-agent and
        // src/app/api/v1/issues/report).
        .route(
            "/api/issue-agent/runs",
            get(control_plane::issue_agent_api::status).post(control_plane::issue_agent_api::run),
        )
        .route(
            "/api/v1/issues/report",
            post(control_plane::issue_agent_api::report),
        )
        // Plugins (legacy src/app/api/plugins).
        .route(
            "/api/plugins",
            get(control_plane::plugins_api::list).post(control_plane::plugins_api::install),
        )
        .route("/api/plugins/scan", post(control_plane::plugins_api::scan))
        .route(
            "/api/plugins/marketplace",
            get(control_plane::plugins_api::marketplace),
        )
        .route(
            "/api/plugins/marketplace/install",
            post(control_plane::plugins_api::marketplace_install),
        )
        .route(
            "/api/plugins/{name}",
            get(control_plane::plugins_api::detail).delete(control_plane::plugins_api::uninstall),
        )
        .route(
            "/api/plugins/{name}/activate",
            post(control_plane::plugins_api::activate),
        )
        .route(
            "/api/plugins/{name}/deactivate",
            post(control_plane::plugins_api::deactivate),
        )
        .route(
            "/api/plugins/{name}/config",
            get(control_plane::plugins_api::config).put(control_plane::plugins_api::update_config),
        )
        .route(
            "/api/modality-bridge/video/drilldown",
            get(control_plane::modality_bridge_api::video_drilldown)
                .post(control_plane::modality_bridge_api::video_drilldown)
                .delete(control_plane::modality_bridge_api::video_drilldown),
        )
        .route(
            "/api/v1/video-bridge/drilldown",
            get(control_plane::modality_bridge_api::video_drilldown_consumer)
                .delete(control_plane::modality_bridge_api::video_drilldown_consumer)
                .options(control_plane::modality_bridge_api::video_drilldown_options),
        )
        .route(
            "/api/modality-bridge/stats",
            get(control_plane::modality_bridge_api::stats),
        )
        // The ACP CLI agent registry.
        .route(
            "/api/acp/agents",
            get(control_plane::acp_agents::list)
                .post(control_plane::acp_agents::add)
                .delete(control_plane::acp_agents::remove),
        )
        .route(
            "/api/memory",
            get(control_plane::memories::list_memories)
                .post(control_plane::memories::create_memory),
        )
        .route(
            "/api/memory/retrieve-preview",
            post(control_plane::memory_vectors::retrieve_preview),
        )
        .route(
            "/api/admin/memory/retrieve-preview",
            post(control_plane::memory_vectors::retrieve_preview),
        )
        .route(
            "/api/memory/{id}",
            get(control_plane::memories::get_memory)
                .put(control_plane::memories::update_memory)
                .delete(control_plane::memories::delete_memory),
        )
        .route(
            "/api/settings/memory",
            get(control_plane::memories::get_memory_settings)
                .put(control_plane::memories::put_memory_settings),
        )
        // The same routes under the admin prefix the dashboard calls.
        .route(
            "/api/admin/memory",
            get(control_plane::memories::list_memories)
                .post(control_plane::memories::create_memory),
        )
        .route(
            "/api/admin/memory/{id}",
            get(control_plane::memories::get_memory)
                .put(control_plane::memories::update_memory)
                .delete(control_plane::memories::delete_memory),
        )
        .route(
            "/api/admin/settings/memory",
            get(control_plane::memories::get_memory_settings)
                .put(control_plane::memories::put_memory_settings),
        )
        .route(
            "/api/pricing",
            get(control_plane::pricing::get_pricing)
                .patch(control_plane::pricing::patch_pricing)
                .delete(control_plane::pricing::delete_pricing),
        )
        // The same routes under the admin prefix the dashboard calls.
        .route(
            "/api/admin/pricing",
            get(control_plane::pricing::get_pricing)
                .patch(control_plane::pricing::patch_pricing)
                .delete(control_plane::pricing::delete_pricing),
        )
        .route(
            "/api/pricing/sync",
            get(control_plane::pricing::get_sync)
                .post(control_plane::pricing::post_sync)
                .delete(control_plane::pricing::delete_sync),
        )
        .route(
            "/api/admin/pricing/sync",
            get(control_plane::pricing::get_sync)
                .post(control_plane::pricing::post_sync)
                .delete(control_plane::pricing::delete_sync),
        )
        .route(
            "/api/context/analytics/engine",
            get(control_plane::compression_analytics::get_engine_analytics),
        )
        // The same summaries under the admin prefix the dashboard calls.
        .route(
            "/api/admin/analytics/compression",
            get(control_plane::compression_analytics::get_compression_analytics),
        )
        .route(
            "/api/admin/context/analytics/engine",
            get(control_plane::compression_analytics::get_engine_analytics),
        )
        .route(
            "/api/routing",
            get(control_plane::routing_api::get_routing)
                .put(control_plane::routing_api::put_routing),
        )
        .route(
            "/api/routing/profiles",
            get(control_plane::routing_api::list_routing_profiles)
                .post(control_plane::routing_api::create_routing_profile),
        )
        .route(
            "/api/routing/profiles/{id}",
            put(control_plane::routing_api::put_routing_profile)
                .delete(control_plane::routing_api::delete_routing_profile),
        )
        .route(
            "/api/tenants/{id}/users",
            get(control_plane::tenant_users::list_tenant_users)
                .post(control_plane::tenant_users::post_tenant_user),
        )
        .route(
            "/api/tenants/{id}/users/{user_id}",
            axum::routing::patch(control_plane::tenant_users::patch_tenant_user)
                .delete(control_plane::tenant_users::delete_tenant_user),
        )
        .route(
            "/api/tenants/{id}/users/{user_id}/invite",
            post(control_plane::tenant_users::post_tenant_user_invite),
        )
        .route(
            "/api/auth/tenant/login",
            post(control_plane::tenant_users::tenant_login),
        )
        .route(
            "/api/auth/tenant/logout",
            post(control_plane::tenant_users::tenant_logout),
        )
        .route(
            "/api/auth/tenant/accept-invite",
            post(control_plane::tenant_users::accept_tenant_invite),
        )
        .route(
            "/api/tenants/{id}/users/{user_id}/sessions",
            axum::routing::delete(control_plane::tenant_users::delete_tenant_user_sessions),
        )
        .route(
            "/api/tenants/{id}/profile",
            get(control_plane::tenant_profiles::get_tenant_profile)
                .put(control_plane::tenant_profiles::put_tenant_profile),
        )
        .route(
            "/api/access/users",
            get(control_plane::tenant_profiles::list_access_users),
        )
        .route(
            "/api/tenants/{id}/routing",
            get(control_plane::routing_api::get_tenant_routing)
                .put(control_plane::routing_api::put_tenant_routing),
        )
        .route(
            "/api/tenant/routing",
            get(control_plane::tenant_portal::get_tenant_routing)
                .put(control_plane::tenant_portal::put_tenant_routing),
        )
        .route(
            "/api/admin/banned-signals",
            get(control_plane::get_banned_signals).put(control_plane::put_banned_signals),
        )
        .route(
            "/api/admin/provider-health/{id}",
            put(control_plane::put_provider_health).delete(control_plane::delete_provider_health),
        )
        .route(
            "/api/admin/provider-quotas",
            get(control_plane::list_provider_quotas),
        )
        .route(
            "/api/admin/provider-quotas/{id}",
            put(control_plane::put_provider_quota).delete(control_plane::delete_provider_quota),
        )
        .route(
            "/api/admin/provider-quotas/{id}/refresh",
            post(control_plane::refresh_provider_quota),
        )
        .route("/api/v1/models", get(models))
        .route("/v1/models", get(models))
        .route("/api/v1/models/info", get(model_info))
        .route("/v1/models/info", get(model_info))
        .route("/api/v1/models/{*model}", get(model_by_id))
        .route("/v1/models/{*model}", get(model_by_id))
        .route("/api/v1/catalog", get(catalog_discovery))
        .route("/v1/catalog", get(catalog_discovery))
        .route("/api/v1/capabilities", get(capabilities_discovery))
        .route("/v1/capabilities", get(capabilities_discovery))
        .route("/api/v1/key", get(key_discovery))
        .route("/v1/key", get(key_discovery))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/responses", post(responses))
        .route("/v1/completions", post(completions))
        .route("/v1/responses/compact", post(responses_compact))
        .route("/v1/embeddings", post(embeddings))
        // Legacy alias of `/v1/embeddings` for Jina-style clients.
        .route("/v1/multimodal-embeddings", post(embeddings))
        .route("/v1/ocr", post(control_plane::video_jobs::ocr_documents))
        .route(
            "/v1/classify",
            post(control_plane::video_jobs::classify)
                .options(control_plane::video_jobs::jina_options),
        )
        .route(
            "/v1/segment",
            post(control_plane::video_jobs::segment)
                .options(control_plane::video_jobs::jina_options),
        )
        .route("/v1/images/generations", post(images_generations))
        .route("/v1/images/edits", post(images_edits))
        .route(
            "/v1/images/upscale",
            post(control_plane::video_jobs::images_upscale),
        )
        .route(
            "/v1/files",
            post(control_plane::files_api::upload_file).get(control_plane::files_api::list_files),
        )
        .route(
            "/api/admin/playground/sessions",
            get(control_plane::playground_history::list),
        )
        .route(
            "/api/admin/playground/sessions/{id}",
            get(control_plane::playground_history::get)
                .put(control_plane::playground_history::put)
                .delete(control_plane::playground_history::delete),
        )
        .route(
            "/v1/files/{id}",
            get(control_plane::files_api::get_file).delete(control_plane::files_api::delete_file),
        )
        .route(
            "/v1/files/{id}/content",
            get(control_plane::files_api::file_content),
        )
        .route(
            "/v1/batches",
            post(control_plane::batches_api::create_batch)
                .get(control_plane::batches_api::list_batches),
        )
        .route(
            "/v1/batches/delete-completed",
            delete(control_plane::batches_api::delete_completed_batches),
        )
        .route(
            "/v1/batches/{id}",
            get(control_plane::batches_api::get_batch),
        )
        .route(
            "/v1/batches/{id}/cancel",
            post(control_plane::batches_api::cancel_batch),
        )
        .route(
            "/v1/videos/generations",
            post(control_plane::video_jobs::generations),
        )
        .route("/v1/videos/edits", post(control_plane::video_jobs::edits))
        .route(
            "/v1/videos/extensions",
            post(control_plane::video_jobs::extensions),
        )
        .route("/v1/videos/{id}", get(control_plane::video_jobs::poll))
        .route(
            "/v1/music/generations",
            post(control_plane::video_jobs::music_generations),
        )
        // Legacy serverless relay proxy and its Bifrost sidecar route.
        .route(
            "/v1/relay/chat/completions",
            post(control_plane::relay::chat_completions),
        )
        .route(
            "/api/v1/relay/chat/completions",
            post(control_plane::relay::chat_completions),
        )
        .route(
            "/v1/relay/chat/completions/bifrost",
            post(control_plane::relay::bifrost_chat_completions),
        )
        .route(
            "/api/v1/relay/chat/completions/bifrost",
            post(control_plane::relay::bifrost_chat_completions),
        )
        // Legacy relay token management.
        .route(
            "/api/relay/tokens",
            get(control_plane::relay::list_tokens).post(control_plane::relay::create_token),
        )
        .route(
            "/api/relay/tokens/{id}",
            get(control_plane::relay::get_token)
                .patch(control_plane::relay::update_token)
                .delete(control_plane::relay::delete_token),
        )
        // Legacy exclusive managed session leases, under `/v1` and `/api/v1`.
        .route(
            "/v1/session-leases",
            post(control_plane::session_leases::lifecycle),
        )
        .route(
            "/api/v1/session-leases",
            post(control_plane::session_leases::lifecycle),
        )
        .route("/v1/audio/speech", post(audio_speech_handler))
        .route("/v1/audio/transcriptions", post(audio_transcriptions))
        .route("/v1/audio/translations", post(audio_translations))
        .route("/v1/moderations", post(moderations_handler))
        .route("/v1/rerank", post(rerank))
        .route(
            "/v1/search",
            post(control_plane::search::search)
                .get(control_plane::search::list_search_providers)
                .options(control_plane::search::search_options),
        )
        .route(
            "/v1/web/fetch",
            post(control_plane::web_fetch::web_fetch)
                .options(control_plane::web_fetch::web_fetch_options),
        )
        .route("/v1/messages", post(messages))
        .route(
            "/v1/providers/{provider}/chat/completions",
            post(provider_routes::provider_chat),
        )
        .route(
            "/v1/providers/{provider}/embeddings",
            post(provider_routes::provider_embeddings),
        )
        .route(
            "/v1/providers/{provider}/models",
            get(provider_routes::provider_models).options(provider_routes::provider_models_options),
        )
        .route(
            "/api/v1/providers/{provider}/models",
            get(provider_routes::provider_models).options(provider_routes::provider_models_options),
        )
        .route("/v1/api/chat", post(provider_routes::ollama_chat))
        .route(
            "/v1/messages/count_tokens",
            post(token_count::messages_count_tokens),
        )
        .route(
            "/v1/responses/input_tokens",
            post(token_count::responses_input_tokens),
        )
        .route("/v1/me/status", get(self_service::me_status))
        // Registered key provisioning (legacy `/api/v1/registered-keys` and
        // its issuance limits), under both the `/v1` and `/api/v1` paths.
        .merge(registered_key_routes())
        .route("/v1/explain/routing", get(routing_events::explain_routing))
        // Legacy `/v1/ws`: the handshake contract and the WebSocket session.
        .route("/v1/ws", get(ws_bridge::ws_route))
        .route("/api/v1/ws", get(ws_bridge::ws_route))
        .route(
            "/v1/providers/{provider}/images/generations",
            post(provider_images::provider_images_generations),
        )
        // Legacy Fish Audio voice-model management.
        .route(
            "/v1/providers/{provider}/voices",
            get(control_plane::fish_audio_voices::list_voices)
                .post(control_plane::fish_audio_voices::create_voice)
                .options(control_plane::fish_audio_voices::voices_options),
        )
        .route(
            "/v1/providers/{provider}/voices/{voice_id}",
            get(control_plane::fish_audio_voices::get_voice)
                .patch(control_plane::fish_audio_voices::update_voice)
                .delete(control_plane::fish_audio_voices::delete_voice)
                .options(control_plane::fish_audio_voices::voices_options),
        )
        .route(
            "/api/v1/explain/routing",
            get(routing_events::explain_routing),
        )
        .route(
            "/v1/mcp",
            post(control_plane::mcp_key_server::handle)
                .get(control_plane::mcp_key_server::method_not_allowed)
                .delete(control_plane::mcp_key_server::method_not_allowed),
        )
        .route(
            "/api/v1/mcp",
            post(control_plane::mcp_key_server::handle)
                .get(control_plane::mcp_key_server::method_not_allowed)
                .delete(control_plane::mcp_key_server::method_not_allowed),
        )
        .route("/v1/antigravity", post(antigravity))
        .route("/v1beta/models/{model_action}", post(gemini))
        .route(
            "/v1beta/models/{provider}/{model_action}",
            post(gemini_scoped),
        )
        // CLI access tokens: verified and scope-checked per route before any
        // management handler sees the request.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            control_plane::cli_tokens::gate,
        ))
        .with_state(state)
}

/// Legacy registered key provisioning routes.
fn registered_key_routes() -> Router<ProxyState> {
    use control_plane::registered_keys as keys;
    let mut routes = Router::new();
    for prefix in ["/v1", "/api/v1"] {
        routes = routes
            .route(
                &format!("{prefix}/registered-keys"),
                get(keys::list).post(keys::create),
            )
            .route(
                &format!("{prefix}/registered-keys/{{id}}"),
                get(keys::get).delete(keys::revoke_key),
            )
            .route(
                &format!("{prefix}/registered-keys/{{id}}/revoke"),
                post(keys::revoke_key),
            )
            .route(&format!("{prefix}/quotas/check"), get(keys::check))
            .route(
                &format!("{prefix}/providers/{{provider}}/limits"),
                get(keys::get_provider_limits).put(keys::put_provider_limits),
            )
            .route(
                &format!("{prefix}/accounts/{{id}}/limits"),
                get(keys::get_account_limits).put(keys::put_account_limits),
            );
    }
    routes
}

/// Attach a validated static dashboard build without putting Next.js on the
/// production request path. Explicit API and inference routes always win;
/// the SPA fallback also refuses reserved API namespaces.
pub fn router_with_spa(state: ProxyState, assets: spa::SpaAssets) -> Router {
    spa::attach(router(state), assets)
}

async fn ready(State(state): State<ProxyState>) -> StatusCode {
    match &state.control_plane {
        Some(control) if !control.ready().await => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::OK,
    }
}

/// Legacy quota key refusal: `buildErrorBody(403, message, _, { code })`.
fn quota_access_error(message: String, code: &'static str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({"error": {
            "message": message,
            "type": "permission_error",
            "code": code,
        }})),
    )
        .into_response()
}

/// Legacy quota share refusal: `buildErrorBody(429, reason)` with the
/// optional `Retry-After`.
fn quota_pool_error(block: control_plane::quota_pools::PoolBlock) -> Response {
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({"error": {
            "message": block.message,
            "type": "rate_limit_error",
            "code": "rate_limit_exceeded",
        }})),
    )
        .into_response();
    if let Some(seconds) = block.retry_after_seconds {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    }
    response
}

fn error(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        Json(serde_json::json!({"error": {"message": message, "type": "proxy_error"}})),
    )
        .into_response()
}

/// The listing every `/v1/models` view reads, in the legacy order: exact
/// duplicates removed, decision roles applied, display names normalized, rows
/// grouped by provider.
fn catalog_rows(data: Vec<ListedModel>) -> Vec<ListedModel> {
    let mut data: Vec<ListedModel> = catalog_listing::dedupe_exact_catalog_ids(data)
        .into_iter()
        .map(apply_catalog_role)
        .collect();
    for model in &mut data {
        if let Some(name) = model.name.as_mut().filter(|name| !name.is_empty()) {
            *name = catalog_listing::normalize_catalog_display_name(name, Some(&model.id));
        }
    }
    catalog_order::sort_catalog_models_provider_grouped(data)
}

/// `GET /v1/models` body: the [`catalog_rows`] listing from
/// `authorized_models`, then the capability filter and the requested page. The catalog version header describes the
/// whole listing, so every page and filter of one catalog carries the same
/// version.
fn model_list_response(
    data: Vec<ListedModel>,
    capabilities: &[catalog_capabilities::CatalogCapability],
    page: &catalog_listing::CatalogPage,
    codex_client: bool,
) -> Response {
    let catalog_version = model_catalog_version(&data);
    let data = catalog_capabilities::filter_catalog_capabilities(data, capabilities);
    let paged = catalog_listing::apply_catalog_page(data, page);
    let requested = page.is_requested();
    let mut response = Json(ModelListResponse {
        object: "list",
        data: paged.models,
        has_more: requested.then_some(paged.has_more),
        last_id: if requested { paged.last_id } else { None },
        models: codex_client.then_some([]),
    })
    .into_response();
    attach_model_catalog_headers(&mut response, catalog_version.as_deref());
    response
}

/// The legacy target format a payload rule matches for a passthrough body.
/// Embeddings and rerank are outside the legacy chat body builder.
fn payload_rule_format(protocol: ProviderProtocol) -> Option<&'static str> {
    match protocol {
        ProviderProtocol::OpenAi => Some("openai"),
        ProviderProtocol::OpenAiResponses | ProviderProtocol::OpenAiToResponses => {
            Some("openai-responses")
        }
        ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic => Some("claude"),
        ProviderProtocol::Gemini | ProviderProtocol::OpenAiToGemini => Some("gemini"),
        ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity => {
            Some("antigravity")
        }
        ProviderProtocol::OpenAiEmbeddings
        | ProviderProtocol::OpenAiImages
        | ProviderProtocol::OpenAiImageEdits
        | ProviderProtocol::AntigravityImages
        | ProviderProtocol::OpenAiTranscriptions
        | ProviderProtocol::OpenAiSpeech
        | ProviderProtocol::OpenAiTranslations
        | ProviderProtocol::OpenAiModerations
        | ProviderProtocol::CohereRerank => None,
    }
}

/// Legacy `prepareUpstreamBody`: operator payload rules run on the translated
/// body, matched by its upstream model and the provider and target format.
fn apply_target_payload_rules(
    payload: &mut serde_json::Value,
    rules: Option<&payload_rules::PayloadRulesConfig>,
    target: &ModelTarget,
    target_format: Option<&str>,
) {
    apply_provider_payload_rules(
        payload,
        rules,
        target.provider_name.as_deref(),
        &target.model,
        target_format,
    );
}

fn apply_provider_payload_rules(
    payload: &mut serde_json::Value,
    rules: Option<&payload_rules::PayloadRulesConfig>,
    provider_name: Option<&str>,
    fallback_model: &str,
    target_format: Option<&str>,
) {
    let (Some(rules), Some(format)) = (rules.filter(|rules| !rules.is_empty()), target_format)
    else {
        return;
    };
    let protocols = payload_rules::resolve_payload_rule_protocols(provider_name, Some(format));
    let model = payload
        .get("model")
        .and_then(serde_json::Value::as_str)
        .filter(|model| !model.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();
    payload_rules::apply_payload_rules(payload, &model, &protocols, rules);
}

/// Per-model compatibility flags that shape an OpenAI-format request.
#[derive(Clone, Copy, Default)]
struct OpenAiModelCompat {
    normalize_tool_call_id: bool,
    preserve_developer_role: Option<bool>,
    preserve_video_url: Option<bool>,
}

/// Legacy `translateRequest` rules for a Chat Completions target. The
/// provider-dependent steps run only when the account's provider is known.
fn apply_openai_target_rules(
    payload: &mut serde_json::Value,
    provider: Option<&str>,
    model: &str,
    compat: OpenAiModelCompat,
    cache: openai_content::CachePolicy,
) {
    reasoning_replay::normalize_thinking_config(payload);
    let thinking = reasoning_replay::has_thinking_config(payload);
    // Every call gets an ID and a result, and stale results go, before the
    // role and content rules; the pass repeats on the final body.
    tool_call_ids::repair_tool_calls(payload, false);
    let reasoner = provider.map(|provider| {
        let reasoner = reasoning_replay::requires_reasoning_replay(provider, model, thinking);
        (provider, reasoner)
    });
    if let Some((provider, reasoner)) = reasoner {
        role_normalizer::normalize_roles(
            payload,
            provider,
            model,
            true,
            compat.preserve_developer_role,
        );
        strict_system_hoist::hoist_leading_system_message(payload, provider);
        openai_content::ensure_glm_user_turn(payload, provider, model);
        openai_content::filter_to_openai_format(
            payload,
            openai_content::FilterOptions {
                preserve_cache_control: cache.preserves(provider),
                preserve_video_url: openai_content::preserve_video_url(
                    compat.preserve_video_url,
                    provider,
                ),
                preserve_reasoning_content: reasoner,
            },
        );
        tool_schemas::sanitize_tools(payload);
    }
    tool_call_ids::repair_tool_calls(payload, compat.normalize_tool_call_id);
    if let Some((provider, reasoner)) = reasoner {
        if reasoner {
            let explicit =
                reasoning_replay::requires_explicit_reasoning_replay(provider, model, thinking);
            reasoning_replay::replay_reasoning(payload, provider, model, explicit);
        } else {
            openai_content::strip_echo_fields(payload);
        }
        // The filter maps `developer` to `system`; strict providers still
        // need a single leading one.
        strict_system_hoist::hoist_leading_system_message(payload, provider);
        if provider == "cloudflare-ai" {
            product_provider::flatten_text_only_content(payload);
        }
    }
}

fn attach_model_catalog_headers(response: &mut Response, catalog_version: Option<&str>) {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("authorization"));
    if let Some(version) = catalog_version.and_then(|value| HeaderValue::from_str(value).ok()) {
        response
            .headers_mut()
            .insert(RED_ROUTER_CATALOG_VERSION, version);
    }
}

fn model_catalog_version(data: &[ListedModel]) -> Option<String> {
    let serde_json::Value::Array(models) = serde_json::to_value(data).ok()? else {
        return None;
    };
    catalog_version::compute_catalog_version(&models)
}

fn validate_discovery_query(uri: &Uri) -> bool {
    let mut seen_for = false;
    let mut seen_variants = false;
    for (name, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "for" if !seen_for && value.len() <= 128 => seen_for = true,
            "variants" if !seen_variants && value == "expand" => seen_variants = true,
            _ => return false,
        }
    }
    true
}

fn normalized_discovery_headers(headers: &HeaderMap) -> HeaderMap {
    if headers.contains_key(header::AUTHORIZATION) {
        return headers.clone();
    }
    let mut api_keys = headers.get_all("x-api-key").iter();
    let mut google_keys = headers.get_all("x-goog-api-key").iter();
    let api_key = api_keys.next();
    let google_key = google_keys.next();
    if api_keys.next().is_some()
        || google_keys.next().is_some()
        || [api_key.is_some(), google_key.is_some()]
            .into_iter()
            .filter(|value| *value)
            .count()
            != 1
    {
        return headers.clone();
    }
    let Some(candidate) = api_key.or(google_key).and_then(|value| value.to_str().ok()) else {
        return headers.clone();
    };
    let Ok(mut authorization) = HeaderValue::from_str(&format!("Bearer {candidate}")) else {
        return headers.clone();
    };
    authorization.set_sensitive(true);
    let mut normalized = headers.clone();
    normalized.remove("x-api-key");
    normalized.remove("x-goog-api-key");
    normalized.insert(header::AUTHORIZATION, authorization);
    normalized
}

fn private_discovery_response(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("authorization, x-api-key, x-goog-api-key"),
    );
    if response.status() == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"red-router\""),
        );
    }
    response
}

fn discovery_response(body: serde_json::Value, version: &str) -> Response {
    let mut response = private_discovery_response(Json(body).into_response());
    if let Ok(value) = HeaderValue::from_str(version) {
        response
            .headers_mut()
            .insert(RED_ROUTER_CATALOG_VERSION, value);
    }
    response
}

async fn key_discovery(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let headers = normalized_discovery_headers(&headers);
    let identity = if state.product_client_keys {
        match authenticate_product_request(&state, &headers, ProviderProtocol::OpenAi).await {
            Ok((access, _, _)) => Some((
                access.key_id,
                access.key_name,
                "standard",
                access.key_id_format,
            )),
            Err(response) => return private_discovery_response(*response),
        }
    } else {
        let Some(control) = &state.control_plane else {
            return private_discovery_response(error(StatusCode::UNAUTHORIZED, "Invalid API key"));
        };
        let policies = match control.client_policies().await {
            Ok(Some(policies)) => policies,
            Ok(None) => {
                return private_discovery_response(error(
                    StatusCode::UNAUTHORIZED,
                    "Invalid API key",
                ))
            }
            Err(_) => {
                return private_discovery_response(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Client key identity unavailable",
                ))
            }
        };
        policies
            .authenticate(&headers, ProviderProtocol::OpenAi)
            .and_then(|policy| policy.identity())
            .map(|identity| {
                (
                    identity.id.to_string(),
                    identity.name.to_string(),
                    identity.role,
                    identity.id_format.to_string(),
                )
            })
    };
    let Some((id, name, role, id_format)) = identity else {
        return private_discovery_response(error(StatusCode::UNAUTHORIZED, "Invalid API key"));
    };
    private_discovery_response(
        Json(serde_json::json!({
            "object":"api_key",
            "id":id,
            "name":name,
            "role":role,
            "id_format":id_format,
            "persisted":true,
            "compatibility":{"baseline":"v0.33.0","complete":false}
        }))
        .into_response(),
    )
}

fn served_model_header(provider: Option<&str>, model: &str) -> Option<HeaderValue> {
    let provider = provider?.trim();
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let identity = if model
        .strip_prefix(provider)
        .is_some_and(|suffix| suffix.starts_with('/'))
    {
        model.to_owned()
    } else {
        format!("{provider}/{model}")
    };
    HeaderValue::from_str(&identity).ok()
}

fn attach_served_model(response: &mut Response, served_model: Option<&HeaderValue>) {
    if let Some(value) = served_model {
        response
            .headers_mut()
            .insert(RED_ROUTER_SERVED_MODEL, value.clone());
    }
}

fn route_category(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::OpenAiEmbeddings => "embeddings",
        ProviderProtocol::OpenAiImages | ProviderProtocol::OpenAiImageEdits => "images",
        ProviderProtocol::OpenAiTranscriptions => "audio",
        ProviderProtocol::OpenAiSpeech | ProviderProtocol::OpenAiTranslations => "audio",
        ProviderProtocol::OpenAiModerations => "moderations",
        ProviderProtocol::CohereRerank => "rerank",
        _ => "chat",
    }
}

fn route_model_type(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::OpenAiEmbeddings => "embedding",
        ProviderProtocol::OpenAiImages | ProviderProtocol::OpenAiImageEdits => "image",
        ProviderProtocol::OpenAiTranscriptions => "transcription",
        ProviderProtocol::OpenAiTranslations => "transcription",
        ProviderProtocol::OpenAiSpeech => "speech",
        ProviderProtocol::OpenAiModerations => "moderation",
        ProviderProtocol::CohereRerank => "rerank",
        _ => "chat",
    }
}

fn intersect_modalities(values: &[Vec<String>]) -> Option<Vec<String>> {
    let (first, rest) = values.split_first()?;
    let intersection = first
        .iter()
        .filter(|candidate| rest.iter().all(|value| value.contains(candidate)))
        .cloned()
        .collect::<Vec<_>>();
    (!intersection.is_empty()).then_some(intersection)
}

fn common_capability(
    metadata: &[catalog::ModelMetadata],
    read: impl Fn(&catalog::ModelMetadata) -> Option<bool>,
) -> Option<bool> {
    let first = read(metadata.first()?)?;
    metadata
        .iter()
        .skip(1)
        .all(|entry| read(entry) == Some(first))
        .then_some(first)
}

fn listed_models(
    routes: &HashMap<String, Arc<ModelRoute>>,
    policy: &policy::ClientPolicy,
    catalog: &catalog::ModelCatalog,
    overrides: Option<&control_plane::provider_models::ModelOverrides>,
    published: Option<&client_key_catalog::PublishedModels>,
    effort_snapshot: Option<&catalog_effort::Snapshot>,
) -> Result<Vec<ListedModel>, &'static str> {
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before the Unix epoch")?
        .as_secs();
    let mut route_ids = routes.keys().collect::<Vec<_>>();
    route_ids.sort_unstable();
    let mut models = Vec::with_capacity(route_ids.len());

    for id in route_ids {
        let route = &routes[id];
        let id = route.public_model_alias.as_deref().unwrap_or(id);
        // A glob alias is a routing rule, not a model a client can select.
        if route.public_model_alias.is_some() && wildcard_router::is_pattern(id) {
            continue;
        }
        // The key's catalog policy decides which kinds of row it lists.
        let listed = if route.public_model_alias.is_none() {
            policy.catalog_lists_combo(id)
        } else {
            policy.catalog_lists_models()
        };
        if !listed {
            continue;
        }
        // Public-models-only keys list only published targets, except in a
        // curated combo granted by name.
        let published = published.filter(|_| {
            !(route.public_model_alias.is_none()
                && !route.provider_direct
                && policy.combo_explicitly_granted(id))
        });
        if !policy.tenant_allowed(&route.tenant_id)
            || (route.public_model_alias.is_none() && !policy.combo_allowed(id))
            || !policy.endpoint_allowed(route_category(route.protocol))
        {
            continue;
        }
        let eligible = route
            .targets
            .iter()
            .filter(|target| {
                route.target_allowed(policy, id, target)
                    && !target.model_excluded()
                    && policy.provider_allowed(target.provider_id.as_deref())
                    && target.provider_name.as_deref().is_none_or(|provider| {
                        overrides.is_none_or(|models| {
                            !models.is_hidden(&route.tenant_id, provider, &target.model)
                        })
                    })
                    && published.is_none_or(|models| {
                        target.provider_name.as_deref().is_some_and(|provider| {
                            models.contains(&route.tenant_id, provider, &target.model)
                        })
                    })
            })
            .collect::<Vec<_>>();
        if eligible.is_empty() {
            continue;
        }
        // Combos tell clients how they route and which public provider/model
        // ids they can reach; targets without a public provider are omitted.
        let is_combo = route.public_model_alias.is_none();
        let combo_routing = is_combo.then(|| {
            let (strategy, routing_strategy) =
                catalog_combo_routing::combo_strategy_for_clients(route.strategy.as_str());
            let members = catalog_combo_routing::combo_member_ids(
                eligible.iter().filter_map(|target| {
                    target
                        .provider_name
                        .as_deref()
                        .map(|provider| (provider, target.model.as_str()))
                }),
                |provider| provider,
            );
            (strategy, routing_strategy, members)
        });

        let mut metadata = Vec::new();
        let mut context_lengths = Vec::new();
        let mut max_input_tokens = Vec::new();
        let mut max_output_tokens = Vec::new();
        let mut input_modalities = Vec::new();
        let mut output_modalities = Vec::new();
        let mut target_efforts = Vec::with_capacity(eligible.len());
        for target in eligible {
            let mut discovered = match target.provider_name.as_deref() {
                Some(provider) => match overrides {
                    Some(overrides) => {
                        overrides.model(catalog, &route.tenant_id, provider, &target.model)?
                    }
                    None => catalog.model(provider, &target.model)?,
                },
                None => None,
            };
            // Operator capability overrides (legacy model_capability_overrides).
            let capabilities =
                overrides
                    .zip(target.provider_name.as_deref())
                    .and_then(|(overrides, provider)| {
                        overrides.capabilities().get(provider, &target.model)
                    });
            if let (Some(entry), Some(overrides), Some(provider)) = (
                discovered.as_mut(),
                overrides,
                target.provider_name.as_deref(),
            ) {
                overrides
                    .capabilities()
                    .advertise(provider, &target.model, entry);
            }
            target_efforts.push(catalog_effort::target_tiers(
                effort_snapshot,
                &route.tenant_id,
                target,
                discovered.as_ref(),
                capabilities.and_then(|c| c.reasoning_efforts.as_deref()),
            ));
            let catalog_context = discovered
                .as_ref()
                .and_then(|entry| entry.limit.as_ref())
                .and_then(|limit| limit.context);
            let context = capabilities
                .and_then(|capabilities| capabilities.context_length)
                .or(target.context_window_tokens)
                .or(catalog_context);
            if let Some(value) = context {
                context_lengths.push(value);
            }
            if let Some(value) = capabilities
                .and_then(|capabilities| capabilities.max_input_tokens)
                .map(|input| context.map_or(input, |context| input.min(context)))
                .or_else(|| {
                    discovered
                        .as_ref()
                        .and_then(|entry| entry.limit.as_ref())
                        .and_then(|limit| limit.input)
                })
                .or(context)
            {
                max_input_tokens.push(value);
            }
            if let Some(value) = capabilities
                .and_then(|capabilities| capabilities.max_output_tokens)
                .or_else(|| {
                    discovered
                        .as_ref()
                        .and_then(|entry| entry.limit.as_ref())
                        .and_then(|limit| limit.output)
                })
            {
                max_output_tokens.push(value);
            }
            if let Some(entry) = discovered {
                input_modalities.push(
                    entry
                        .modalities
                        .as_ref()
                        .map(|modalities| modalities.input.clone())
                        .unwrap_or_default(),
                );
                output_modalities.push(
                    entry
                        .modalities
                        .as_ref()
                        .map(|modalities| modalities.output.clone())
                        .unwrap_or_default(),
                );
                metadata.push(entry);
            }
        }

        let mut capabilities = BTreeMap::new();
        for (name, value) in [
            (
                "tool_calling",
                common_capability(&metadata, |entry| entry.tool_call),
            ),
            (
                "reasoning",
                common_capability(&metadata, |entry| entry.reasoning),
            ),
            (
                "attachment",
                common_capability(&metadata, |entry| entry.attachment),
            ),
            (
                "structured_output",
                common_capability(&metadata, |entry| entry.structured_output),
            ),
            (
                "temperature",
                common_capability(&metadata, |entry| entry.temperature),
            ),
            (
                "vision",
                common_capability(&metadata, |entry| {
                    entry
                        .modalities
                        .as_ref()
                        .map(|modalities| modalities.input.iter().any(|value| value == "image"))
                }),
            ),
        ] {
            if let Some(value) = value {
                capabilities.insert(name, value);
            }
        }
        let (strategy, routing_strategy, members) = match combo_routing {
            Some((strategy, routing_strategy, members)) => (
                Some(strategy),
                Some(routing_strategy),
                (!members.is_empty()).then_some(members),
            ),
            None => (None, None, None),
        };
        models.push(ListedModel {
            id: id.to_owned(),
            effort_variant: None,
            display_name: None,
            root: None,
            model_identity: None,
            object: "model",
            created,
            owned_by: if is_combo { "combo" } else { "alias" }.to_owned(),
            r#type: route_model_type(route.protocol),
            subtype: None,
            name: None,
            context_length: context_lengths.into_iter().min(),
            max_input_tokens: max_input_tokens.into_iter().min(),
            max_output_tokens: max_output_tokens.into_iter().min(),
            input_modalities: intersect_modalities(&input_modalities),
            output_modalities: intersect_modalities(&output_modalities),
            capabilities: catalog_effort::Capabilities::new(
                capabilities,
                catalog_effort::combo_tiers(target_efforts),
            ),
            availability: None,
            supported_endpoints: None,
            strategy,
            routing_strategy,
            members,
        });
    }
    Ok(models)
}

/// Legacy catalog projection of a custom model's `supportedEndpoints`
/// (`classifyModelSupportedEndpoints`): the row's type and subtype follow
/// the list, and the list is shown when it names more than chat. The model
/// stays routable as chat, as in the legacy.
fn apply_custom_endpoints(model: &mut ListedModel, endpoints: &[&'static str]) {
    let has = |name: &str| endpoints.contains(&name);
    let speech = has("audio-speech");
    let transcription = has("audio-transcriptions") || has("audio");
    let (kind, subtype) = if has("embeddings") {
        (Some("embedding"), None)
    } else if has("rerank") {
        (Some("rerank"), None)
    } else if has("images") {
        (Some("image"), None)
    } else if has("videos") || has("video") {
        (Some("video"), None)
    } else if speech && transcription {
        (Some("audio"), None)
    } else if speech {
        (Some("audio"), Some("speech"))
    } else if transcription {
        (Some("audio"), Some("transcription"))
    } else {
        (None, None)
    };
    if let Some(kind) = kind {
        model.r#type = kind;
    }
    model.subtype = subtype;
    if endpoints.len() > 1 || !has("chat") {
        model.supported_endpoints = Some(endpoints.to_vec());
    }
}

fn listed_direct_model(id: String, metadata: catalog::ModelMetadata, created: u64) -> ListedModel {
    let mut capabilities = BTreeMap::new();
    for (name, value) in [
        ("tool_calling", metadata.tool_call),
        ("reasoning", metadata.reasoning),
        ("attachment", metadata.attachment),
        ("structured_output", metadata.structured_output),
        ("temperature", metadata.temperature),
        (
            "vision",
            metadata.modalities.as_ref().and_then(|modalities| {
                (!modalities.input.is_empty())
                    .then(|| modalities.input.iter().any(|value| value == "image"))
            }),
        ),
    ] {
        if let Some(value) = value {
            capabilities.insert(name, value);
        }
    }
    let context_length = metadata.limit.as_ref().and_then(|limit| limit.context);
    let owner = id
        .split_once('/')
        .map_or("unknown", |(provider, _)| provider)
        .to_owned();
    ListedModel {
        id,
        effort_variant: None,
        display_name: None,
        root: None,
        model_identity: None,
        object: "model",
        created,
        owned_by: owner,
        r#type: "chat",
        subtype: None,
        name: metadata.name.clone(),
        context_length,
        max_input_tokens: metadata
            .limit
            .as_ref()
            .and_then(|limit| limit.input)
            .or(context_length),
        max_output_tokens: metadata.limit.as_ref().and_then(|limit| limit.output),
        input_modalities: metadata
            .modalities
            .as_ref()
            .map(|value| value.input.clone())
            .filter(|value| !value.is_empty()),
        output_modalities: metadata
            .modalities
            .as_ref()
            .map(|value| value.output.clone())
            .filter(|value| !value.is_empty()),
        capabilities: catalog_effort::Capabilities::new(capabilities, None),
        availability: None,
        supported_endpoints: None,
        strategy: None,
        routing_strategy: None,
        members: None,
    }
}

async fn authenticate_product_request(
    state: &ProxyState,
    headers: &HeaderMap,
    protocol: ProviderProtocol,
) -> Result<(product::ProductAccess, usize, zeroize::Zeroizing<String>), Box<Response>> {
    let Some(candidate) = policy::extract_candidate(headers, protocol) else {
        return Err(Box::new(error(StatusCode::UNAUTHORIZED, "Invalid API key")));
    };
    let candidate = zeroize::Zeroizing::new(candidate.to_owned());
    let Some(primary) = &state.product_connection else {
        return Err(Box::new(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Product policy unavailable",
        )));
    };
    let choices = state
        .product_combo
        .as_ref()
        .and_then(|combo| state.routes.get(combo.name()))
        .map_or(1 + state.product_fallbacks.len(), |route| {
            route.targets.len()
        });
    for index in 0..choices {
        let connection = if let Some(combo) = &state.product_combo {
            let Some(connection) = state
                .routes
                .get(combo.name())
                .and_then(|route| route.targets.get(index))
                .and_then(|target| target.product_connection.as_ref())
            else {
                continue;
            };
            if !connection.unchanged().await {
                continue;
            }
            connection
        } else if index == 0 {
            primary
        } else {
            let connection = &state.product_fallbacks[index - 1].connection;
            if !connection.fallback_eligible().await {
                continue;
            }
            connection
        };
        match connection
            .client_policies(
                &candidate,
                state.product_combo.as_ref().map(|combo| combo.name()),
            )
            .await
        {
            Ok(Some(access)) => return Ok((access, index, candidate)),
            Ok(None) => continue,
            Err(_) => {
                return Err(Box::new(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Product policy unavailable or unsupported",
                )))
            }
        }
    }
    Err(Box::new(error(StatusCode::UNAUTHORIZED, "Invalid API key")))
}

async fn authorized_models(
    state: &ProxyState,
    headers: &HeaderMap,
) -> Result<Vec<ListedModel>, Box<Response>> {
    authorized_models_with_prefix(state, headers, None, false).await
}

async fn authorized_models_with_prefix(
    state: &ProxyState,
    headers: &HeaderMap,
    prefix: Option<CatalogPrefix>,
    cc_catalog_hit: bool,
) -> Result<Vec<ListedModel>, Box<Response>> {
    let catalog = match &state.control_plane {
        Some(control) => control.model_catalog().await,
        None => catalog::bundled_catalog().map_err(|_| {
            Box::new(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Model catalog unavailable",
            ))
        })?,
    };
    if state.product_client_keys {
        let (access, _, _) =
            authenticate_product_request(state, headers, ProviderProtocol::OpenAi).await?;
        let Some(policy) = access
            .policies
            .authenticate(headers, ProviderProtocol::OpenAi)
        else {
            return Err(Box::new(error(StatusCode::UNAUTHORIZED, "Invalid API key")));
        };
        if let Some(combo) = &state.product_combo {
            if !combo.unchanged().await {
                return Err(Box::new(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Product combo changed or is unavailable; restart required",
                )));
            }
            let mut rows = listed_models(state.routes.as_ref(), policy, &catalog, None, None, None)
                .map_err(|_| {
                    Box::new(error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Model catalog unavailable",
                    ))
                })?;
            if !CatalogFlags::read(&global_settings::Snapshot::default()).names {
                for row in &mut rows {
                    row.name = None;
                }
            }
            return Ok(rows);
        }
        // Direct provider mode has no durable, entitlement-scoped inventory.
        // Never turn the descriptive models.dev catalog into an allow-list.
        return Ok(Vec::new());
    }

    let control_clients = match &state.control_plane {
        Some(control) => match control.client_policies().await {
            Ok(policies) => policies,
            Err(_) => {
                return Err(Box::new(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Client key policy unavailable",
                )))
            }
        },
        None => None,
    };
    let clients = control_clients.as_deref().unwrap_or(state.clients.as_ref());
    let Some(policy) = clients.authenticate(headers, ProviderProtocol::OpenAi) else {
        return Err(Box::new(error(StatusCode::UNAUTHORIZED, "Invalid API key")));
    };
    // Count authenticated public CLI hits, never the router's private
    // inventory reads for MCP, priority routing or modality discovery.
    if let Some(control) = state.control_plane.as_ref().filter(|_| cc_catalog_hit) {
        control.count_cc_discovery(policy, None).await;
    }
    // A quota-exclusive key lists only its pools' `qtSd/` models.
    if let (Some(control), Some(identity)) = (&state.control_plane, policy.identity()) {
        match control.quota_key_listing(&identity.id).await {
            Ok(Some(scope)) => return quota_listed_models(control, policy, &catalog, &scope).await,
            Ok(None) => {}
            Err(_) => {
                return Err(Box::new(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "API key quota policy unavailable",
                )))
            }
        }
    }
    listed_models_with_prefix(state, policy, &catalog, false, prefix).await
}

/// Legacy `buildQuotaExclusiveModels`: a `qtSd/<group>/<provider>/<model>`
/// row, owned by `combo`, for each model the key can discover from a
/// provider of each of its pool groups.
async fn quota_listed_models(
    control: &control_plane::ControlPlane,
    policy: &policy::ClientPolicy,
    catalog: &catalog::ModelCatalog,
    scope: &control_plane::quota_share::KeyScope,
) -> Result<Vec<ListedModel>, Box<Response>> {
    let unavailable = || {
        Box::new(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Model catalog unavailable",
        ))
    };
    let overrides = control
        .provider_model_overrides()
        .await
        .map_err(|_| unavailable())?;
    let direct = control
        .direct_discovery_models(policy, catalog, &overrides)
        .await
        .map_err(|_| unavailable())?;
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| unavailable())?
        .as_secs();
    let mut models = Vec::new();
    let flags = control.catalog_flags().await;
    for (id, metadata) in direct {
        let Some((provider, model)) = id.split_once('/') else {
            continue;
        };
        if !flags.visibility.visible(provider, model, Some(&metadata)) {
            continue;
        }
        for (slug, _) in scope
            .group_providers
            .iter()
            .filter(|(_, candidate)| candidate == provider)
        {
            let mut listed = listed_direct_model(
                control_plane::quota_share::quota_model_name(slug, provider, model),
                metadata.clone(),
                created,
            );
            listed.owned_by = "combo".to_owned();
            models.push(listed);
        }
    }
    models.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    models.dedup_by(|left, right| left.id == right.id);
    control_plane::catalog_aliases::project(&mut models, &flags, policy, |_| false);
    if !flags.names {
        for row in &mut models {
            row.name = None;
        }
    }
    Ok(models)
}

/// The listing a key sees: its combos and aliases, then its direct provider
/// models. With `transparent` false, a policy that hides providers lists each
/// chat model once under its bare name (legacy `collapseCatalogToBare`);
/// the router's own lookups ask for the transparent view.
async fn listed_models_for(
    state: &ProxyState,
    policy: &policy::ClientPolicy,
    catalog: &catalog::ModelCatalog,
    transparent: bool,
) -> Result<Vec<ListedModel>, Box<Response>> {
    listed_models_with_prefix(state, policy, catalog, transparent, None).await
}

async fn listed_models_with_prefix(
    state: &ProxyState,
    policy: &policy::ClientPolicy,
    catalog: &catalog::ModelCatalog,
    transparent: bool,
    prefix: Option<CatalogPrefix>,
) -> Result<Vec<ListedModel>, Box<Response>> {
    let mut flags = match &state.control_plane {
        Some(control) => control.catalog_flags().await,
        None => CatalogFlags::read(&global_settings::Snapshot::default()),
    };
    if let Some(prefix) = prefix {
        flags.prefix = prefix;
    }
    let control_routes = match &state.control_plane {
        Some(control) => match control.routes().await {
            Ok(routes) => routes,
            Err(_) => {
                return Err(Box::new(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Combo routing policy unavailable",
                )))
            }
        },
        None => None,
    };
    let routes = control_routes.as_deref().unwrap_or(state.routes.as_ref());
    let overrides = match &state.control_plane {
        Some(control) => Some(control.provider_model_overrides().await.map_err(|_| {
            Box::new(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Provider model metadata unavailable",
            ))
        })?),
        None => None,
    };
    let published = match (&state.control_plane, policy.public_models_only()) {
        (Some(control), true) => Some(control.published_models().await.map_err(|_| {
            Box::new(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Model catalog unavailable",
            ))
        })?),
        _ => None,
    };
    let effort_snapshot = match &state.control_plane {
        Some(control) => Some(control.effort_snapshot().await.map_err(|_| {
            Box::new(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Model catalog unavailable",
            ))
        })?),
        None => None,
    };
    let mut models = listed_models(
        routes,
        policy,
        catalog,
        overrides.as_deref(),
        published.as_ref(),
        effort_snapshot.as_ref(),
    )
    .map_err(|_| {
        Box::new(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Model catalog unavailable",
        ))
    })?;
    if let (Some(control), Some(overrides), Some(snapshot)) = (
        &state.control_plane,
        overrides.as_deref(),
        effort_snapshot.as_ref(),
    ) {
        let aliases = control.model_aliases_snapshot().await.map_err(|_| {
            Box::new(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Model alias routing unavailable",
            ))
        })?;
        let tenant = policy
            .identity()
            .map_or("red", |identity| identity.tenant_id.as_ref());
        let direct = control
            .direct_discovery_models(policy, catalog, overrides)
            .await
            .map_err(|_| {
                Box::new(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Model catalog unavailable",
                ))
            })?;
        // Apply curation before generating effort, CC and no-think mirrors.
        // Operator combos remain curated choices. Literal aliases must not
        // bypass visibility for their underlying provider/model.
        if flags.visibility.hide_paid || !flags.visibility.blocked.is_empty() {
            let visible_aliases = routes
                .values()
                .filter_map(|route| {
                    let id = route.public_model_alias.as_deref()?;
                    (route.tenant_id.as_ref() == tenant
                        && route.targets.iter().all(|target| {
                            target.provider_name.as_deref().is_some_and(|provider| {
                                flags.visibility.visible(provider, &target.model, None)
                            })
                        }))
                    .then_some(id)
                })
                .collect::<std::collections::HashSet<_>>();
            models
                .retain(|row| row.owned_by == "combo" || visible_aliases.contains(row.id.as_str()));
        }
        models.retain(|row| row.owned_by != "combo" || flags.visibility.combo_visible(&row.id));
        if !flags.visibility.blocked.is_empty() {
            for row in &mut models {
                if let Some(members) = row.members.as_mut() {
                    members.retain(|id| {
                        id.split_once('/').is_some_and(|(provider, _)| {
                            !flags.visibility.provider_blocked(provider)
                        })
                    });
                    if members.is_empty() {
                        row.members = None;
                    }
                }
            }
        }
        let created = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| {
                Box::new(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Model catalog unavailable",
                ))
            })?
            .as_secs();
        for (id, metadata) in direct {
            if !policy.catalog_lists_models() {
                break;
            }
            if !id.split_once('/').is_some_and(|(provider, model)| {
                flags.visibility.visible(provider, model, Some(&metadata))
            }) {
                continue;
            }
            // A configured combo or alias wins dispatch, even if it is disabled.
            if aliases.resolve(tenant, &id).is_some()
                || routes
                    .get(&id)
                    .is_some_and(|route| policy.tenant_allowed(&route.tenant_id))
            {
                continue;
            }
            let levels = snapshot.direct(tenant, &id, policy, Some(&metadata), overrides);
            let mut listed = listed_direct_model(id, metadata, created);
            // A custom model's declared endpoints type its row.
            let endpoints = listed
                .id
                .split_once('/')
                .and_then(|(provider, model)| overrides.custom_endpoints(tenant, provider, model));
            if let Some(endpoints) = endpoints {
                apply_custom_endpoints(&mut listed, &endpoints);
            }
            if levels.is_some() && listed.r#type == "chat" {
                let flags = listed.capabilities.take().unwrap_or_default().flags;
                listed.capabilities = catalog_effort::Capabilities::new(flags, levels);
            }
            models.push(listed);
        }
        // An alias may only derive from a row already visible to this group.
        models.retain(|model| model.owned_by == "combo" || policy.group_lists_model(&model.id));
        catalog_effort::Listing {
            tenant,
            policy,
            snapshot,
            overrides,
            aliases: &aliases,
            routes,
        }
        .finish(&mut models, transparent || !flags.hide_effort);
        if !transparent {
            control_plane::catalog_aliases::project(&mut models, &flags, policy, |id| {
                aliases.resolve(tenant, id).is_some()
                    || routes
                        .get(id)
                        .is_some_and(|r| policy.tenant_allowed(&r.tenant_id))
            });
        }
        models.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    } else {
        models.retain(|model| model.owned_by == "combo" || policy.group_lists_model(&model.id));
    }
    // Every view (list, single model, kinds, info, discovery) reads the same
    // processed listing, so they agree on rows and on the catalog version.
    if !flags.names {
        for row in &mut models {
            row.name = None;
        }
    }
    let models = catalog_rows(models);
    if transparent {
        return Ok(models);
    }
    Ok(hide_providers(state, policy, models).await)
}

/// Legacy provider aliases (`aliasToProviderId`) for provider ranking.
fn canonical_provider(provider: &str) -> String {
    model_permissions::legacy_provider_id(provider)
        .unwrap_or(provider)
        .to_owned()
}

fn catalog_values(models: &[ListedModel]) -> Vec<serde_json::Value> {
    models
        .iter()
        .map(|model| serde_json::to_value(model).unwrap_or_default())
        .collect()
}

/// The non-transparent listing: each chat or decision model once, under its
/// bare name, from the provider that ranks first in the key's routing
/// policy. A transparent policy keeps the listing as it is.
async fn hide_providers(
    state: &ProxyState,
    policy: &policy::ClientPolicy,
    models: Vec<ListedModel>,
) -> Vec<ListedModel> {
    let Some(control) = &state.control_plane else {
        return models;
    };
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let routing = control.routing_policy(tenant).await;
    if routing.transparent {
        return models;
    }
    bare_models::collapse_plan(
        &catalog_values(&models),
        &routing.provider_priority,
        &canonical_provider,
    )
    .into_iter()
    .map(|row| match row {
        bare_models::Collapsed::Keep(index) => models[index].clone(),
        bare_models::Collapsed::Bare {
            index,
            id,
            identity,
        } => {
            let mut model = models[index].clone();
            model.id = id.clone();
            model.root = Some(id);
            model.model_identity = Some(identity);
            model.owned_by = bare_models::ROUTER_OWNER.to_owned();
            model
        }
    })
    .collect()
}

/// Legacy `resolvePriorityRoutedCombo`: when the key's routing policy hides
/// providers, a request for a model is tried at every provider that offers
/// it to this key (its transparent listing), in the policy's provider order,
/// falling through to the next on failure. `None` leaves the request to the
/// usual resolution, as an unknown or hidden id, a combo or another modality
/// does.
async fn priority_routed_route(
    state: &ProxyState,
    control: &control_plane::ControlPlane,
    policy: &policy::ClientPolicy,
    requested: &str,
    protocol: ProviderProtocol,
    body: &mut serde_json::Value,
) -> Option<Arc<ModelRoute>> {
    let tenant = policy
        .identity()
        .map_or("red", |identity| identity.tenant_id.as_ref());
    let routing = control.routing_policy(tenant).await;
    if routing.transparent {
        return None;
    }
    let catalog = control.model_catalog().await;
    let mut models = listed_models_for(state, policy, &catalog, true)
        .await
        .ok()?;
    catalog_effort::retain_priority_models(&mut models, protocol);
    let mut targets = bare_models::ordered_targets_for(
        &catalog_values(&models),
        requested,
        &routing.provider_priority,
        &canonical_provider,
        bare_models::Kind::Chat,
    );
    if targets.is_empty() {
        return None;
    }
    let effort = catalog_effort::priority_targets(&models, &mut targets);
    let route = control
        .priority_route(tenant, requested, &targets, protocol, policy)
        .await?;
    if let Some((base, level)) = effort {
        catalog_effort::apply_variant(body, &base, &level, protocol);
    }
    Some(route)
}

async fn models(State(state): State<ProxyState>, uri: Uri, headers: HeaderMap) -> Response {
    let capabilities = catalog_capabilities::parse_catalog_capabilities(uri.query());
    let cc_hit = capabilities.is_some()
        && control_plane::cc_discovery::is_cc_discovery_model_catalog_client(&headers);
    match authorized_models_with_prefix(
        &state,
        &headers,
        CatalogPrefix::requested(uri.query()),
        cc_hit,
    )
    .await
    {
        Ok(models) => {
            let Some(capabilities) = capabilities else {
                return error(
                    StatusCode::BAD_REQUEST,
                    catalog_capabilities::INVALID_CAPABILITIES_MESSAGE,
                );
            };
            model_list_response(
                models,
                &capabilities,
                &catalog_listing::parse_catalog_page(uri.query()),
                catalog_listing::is_codex_model_catalog_client(&headers),
            )
        }
        Err(response) => *response,
    }
}

fn valid_model_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1_024
        && !value.bytes().any(|byte| byte < b' ' || byte == 0x7f)
}

fn model_not_found(requested: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({
            "error": {
                "message": format!("The model '{requested}' does not exist"),
                "type": "invalid_request_error",
                "code": "model_not_found"
            }
        })),
    )
        .into_response()
}

fn find_listed_model<'a>(models: &'a [ListedModel], requested: &str) -> Option<&'a ListedModel> {
    catalog_listing::find_model_by_id(models, requested)
}

/// `GET /v1/models/{model}` and `/v1/models/{kind}` (legacy `modelById.ts`).
/// The processed listing types decision rows `systemone`, which the kind
/// listings select.
async fn model_by_id(
    State(state): State<ProxyState>,
    Path(requested): Path<String>,
    headers: HeaderMap,
) -> Response {
    let models = match authorized_models(&state, &headers).await {
        Ok(models) => models,
        Err(response) => return *response,
    };
    let requested = requested.strip_prefix('/').unwrap_or(&requested);
    if !valid_model_identifier(requested) {
        let mut response = error(StatusCode::BAD_REQUEST, "Invalid model identifier");
        let catalog_version = model_catalog_version(&models);
        attach_model_catalog_headers(&mut response, catalog_version.as_deref());
        return response;
    }
    let catalog_version = model_catalog_version(&models);
    if let Some(kind_type) = catalog_listing::model_kind_type(requested) {
        let selected = models
            .iter()
            .filter(|model| model.r#type == kind_type)
            .collect::<Vec<_>>();
        let id_format =
            catalog_listing::model_kind_id_format(selected.iter().map(|model| Some(&*model.id)));
        let mut response = Json(serde_json::json!({
            "object":"list",
            "id_format":id_format,
            "data":selected
        }))
        .into_response();
        attach_model_catalog_headers(&mut response, catalog_version.as_deref());
        return response;
    }
    let mut response = match find_listed_model(&models, requested) {
        Some(model) => Json(model).into_response(),
        None => model_not_found(requested),
    };
    attach_model_catalog_headers(&mut response, catalog_version.as_deref());
    response
}

fn parse_model_info_query(uri: &Uri) -> Option<(String, Option<String>)> {
    let mut id = None;
    let mut kind = None;
    for (name, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "id" if id.is_none() && valid_model_identifier(&value) => id = Some(value.into_owned()),
            "kind"
                if kind.is_none()
                    && matches!(
                        value.as_ref(),
                        "llm"
                            | "image"
                            | "imageToText"
                            | "tts"
                            | "stt"
                            | "embedding"
                            | "rerank"
                            | "moderation"
                            | "video"
                            | "music"
                            | "systemone"
                            | "webSearch"
                            | "webFetch"
                    ) =>
            {
                kind = Some(value.into_owned())
            }
            _ => return None,
        }
    }
    id.map(|id| (id, kind))
}

fn model_info_kind(model: &ListedModel) -> &'static str {
    match model.r#type {
        "chat" => "llm",
        value => value,
    }
}

fn model_endpoint(kind: &str) -> Option<&'static str> {
    match kind {
        "llm" | "imageToText" => Some("/v1/chat/completions"),
        "image" => Some("/v1/images/generations"),
        "tts" => Some("/v1/audio/speech"),
        "stt" => Some("/v1/audio/transcriptions"),
        "embedding" => Some("/v1/embeddings"),
        "rerank" => Some("/v1/rerank"),
        "moderation" => Some("/v1/moderations"),
        "video" => Some("/v1/videos/generations"),
        "music" => Some("/v1/music/generations"),
        "systemone" => Some("/v1/systemone"),
        "webSearch" => Some("/v1/search"),
        "webFetch" => Some("/v1/web/fetch"),
        _ => None,
    }
}

fn listed_model_info(model: &ListedModel) -> serde_json::Value {
    let kind = model_info_kind(model);
    let mut info = serde_json::json!({
        "id":model.id,
        "name":model.id,
        "kind":kind,
        "owned_by":model.owned_by,
        "endpoint":model_endpoint(kind)
    });
    let object = info
        .as_object_mut()
        .expect("model info is constructed as an object");
    if let Some(value) = model.context_length {
        object.insert("contextWindow".to_owned(), value.into());
    }
    if let Some(value) = model.max_input_tokens {
        object.insert("max_input_tokens".to_owned(), value.into());
    }
    if let Some(value) = model.max_output_tokens {
        object.insert("max_output_tokens".to_owned(), value.into());
    }
    for (name, value) in [
        ("input_modalities", model.input_modalities.as_ref()),
        ("output_modalities", model.output_modalities.as_ref()),
    ] {
        if let Some(value) = value {
            object.insert(name.to_owned(), serde_json::json!(value));
        }
    }
    if let Some(value) = &model.capabilities {
        object.insert("capabilities".to_owned(), serde_json::json!(value));
    }
    info
}

async fn model_info(State(state): State<ProxyState>, uri: Uri, headers: HeaderMap) -> Response {
    let models = match authorized_models(&state, &headers).await {
        Ok(models) => models,
        Err(response) => return *response,
    };
    let catalog_version = model_catalog_version(&models);
    let Some((requested, requested_kind)) = parse_model_info_query(&uri) else {
        let mut response = error(StatusCode::BAD_REQUEST, "Invalid model info query");
        attach_model_catalog_headers(&mut response, catalog_version.as_deref());
        return response;
    };
    let selected = find_listed_model(&models, &requested).filter(|model| {
        requested_kind
            .as_deref()
            .is_none_or(|kind| kind == model_info_kind(model))
    });
    let mut response = match selected {
        Some(model) => Json(listed_model_info(model)).into_response(),
        None => model_not_found(&requested),
    };
    attach_model_catalog_headers(&mut response, catalog_version.as_deref());
    response
}

async fn catalog_discovery(
    State(state): State<ProxyState>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let headers = normalized_discovery_headers(&headers);
    let models = match authorized_models(&state, &headers).await {
        Ok(models) => models,
        Err(response) => return private_discovery_response(*response),
    };
    if !validate_discovery_query(&uri) {
        return private_discovery_response(error(
            StatusCode::BAD_REQUEST,
            "Unsupported discovery query; only for and variants=expand are supported",
        ));
    }
    let Some(version) = model_catalog_version(&models) else {
        return private_discovery_response(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Model catalog unavailable",
        ));
    };
    let mut groups: BTreeMap<&str, Vec<&ListedModel>> = BTreeMap::new();
    let mut combos = Vec::new();
    let mut aliases = Vec::new();
    for model in &models {
        match model.owned_by.as_str() {
            "combo" => combos.push(model),
            "alias" => aliases.push(model),
            provider => groups.entry(provider).or_default().push(model),
        }
    }
    let groups: Vec<_> = groups
        .into_iter()
        .map(|(provider, models)| serde_json::json!({"provider":{"id":provider},"models":models}))
        .collect();
    discovery_response(
        serde_json::json!({
            "version":version,
            "groups":groups,
            "combos":combos,
            "aliases":aliases,
            "recommended":{},
            "compatibility":{"baseline":"v0.33.0","complete":false}
        }),
        &version,
    )
}

async fn capabilities_discovery(
    State(state): State<ProxyState>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let headers = normalized_discovery_headers(&headers);
    let models = match authorized_models(&state, &headers).await {
        Ok(models) => models,
        Err(response) => return private_discovery_response(*response),
    };
    if !validate_discovery_query(&uri) {
        return private_discovery_response(error(
            StatusCode::BAD_REQUEST,
            "Unsupported discovery query; only for and variants=expand are supported",
        ));
    }
    let Some(version) = model_catalog_version(&models) else {
        return private_discovery_response(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Model catalog unavailable",
        ));
    };
    discovery_response(
        serde_json::json!({
            "product":"red-router",
            "version":env!("CARGO_PKG_VERSION"),
            "systemone":{
                "endpoint":"/v1/systemone",
                "aliases":["/v1/decisions"],
                "models":[],
                "available":false,
                "availability":"not_implemented"
            },
            "combos":{"strategies":ROUTING_STRATEGIES},
            "served_model_header":"X-RedRouter-Served-Model",
            "catalog":{
                "version":version,
                "catalog_endpoint":"/v1/catalog",
                "variants":"expand",
                "recommendations":false,
                "account_metadata":false,
                "key_id_format_applied":false
            },
            "compatibility":{"baseline":"v0.33.0","complete":false}
        }),
        &version,
    )
}

fn circuit_open_error(retry_after_ms: u64) -> Response {
    let mut response = error(
        StatusCode::SERVICE_UNAVAILABLE,
        "All permitted provider circuits are open",
    );
    let seconds = retry_after_ms.div_ceil(1_000).max(1);
    if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

/// Legacy `resolveCircuitOpenWaitDecision` and
/// `resolveComboCooldownWaitDecision` after a failed combo pass: with nothing
/// dispatched, wait only for the open circuit; otherwise, once a failure gave
/// a retry hint, wait for the shortest rate-limit (429) lockout among the
/// pass's targets, or the hint when it is later.
async fn combo_cooldown_wait_ms<'a>(
    settings: cooldown_retry::ComboCooldownWait,
    attempt: u32,
    budget_left_ms: u64,
    targets: impl Iterator<Item = &'a ModelTarget>,
    dispatched: bool,
    retry_hint_ms: Option<u64>,
    circuit_retry_ms: Option<u64>,
) -> Option<u64> {
    if !dispatched {
        return settings.wait_ms(circuit_retry_ms?, attempt, budget_left_ms);
    }
    let hint_ms = retry_hint_ms?;
    let mut shortest: Option<u64> = None;
    for target in targets {
        let Some(availability) = target.availability.as_ref() else {
            continue;
        };
        if let Ok(availability::AvailabilityDecision::Blocked {
            retry_after_ms,
            terminal_status: None,
            last_status: Some(429),
            ..
        }) = availability.try_acquire(&target.model).await
        {
            shortest = Some(shortest.map_or(retry_after_ms, |current| current.min(retry_after_ms)));
        }
    }
    settings.wait_ms(shortest?.max(hint_ms), attempt, budget_left_ms)
}

/// Legacy local rate-limit failures: a full queue is a 429, an exhausted
/// wait budget a 503.
fn request_queue_error(rejection: request_queue::Rejection) -> Response {
    match rejection {
        request_queue::Rejection::QueueFull => error(
            StatusCode::TOO_MANY_REQUESTS,
            "The provider request queue is full",
        ),
        request_queue::Rejection::QueueTimeout => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Request exceeded the provider request queue wait budget",
        ),
    }
}

fn availability_blocked_error(
    retry_after_ms: u64,
    model_scope: bool,
    terminal_status: bool,
) -> Response {
    if terminal_status {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "All permitted provider connections require operator action",
        );
    }
    let message = if model_scope {
        "All permitted provider models are temporarily unavailable"
    } else {
        "All permitted provider connections are temporarily unavailable"
    };
    let mut response = error(StatusCode::SERVICE_UNAVAILABLE, message);
    let seconds = retry_after_ms.div_ceil(1_000).max(1);
    if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

async fn idempotency_limits(state: &ProxyState) -> idempotency::Limits {
    match &state.control_plane {
        Some(control) => idempotency::Limits {
            window_ms: control.idempotency_window_ms().await,
            body_limit: control.max_body_size_bytes().await,
        },
        None => idempotency::Limits {
            window_ms: idempotency::WINDOW_MS,
            body_limit: None,
        },
    }
}

// Chat-like routes replay a completed request for a repeated idempotency key
// (legacy chatCore idempotency).
async fn chat(State(state): State<ProxyState>, request: Request) -> Response {
    let limits = idempotency_limits(&state).await;
    idempotency::with_idempotency(request, limits, |request| {
        proxy_request(state, request, ProviderProtocol::OpenAi, None)
    })
    .await
}

async fn messages(State(state): State<ProxyState>, request: Request) -> Response {
    let limits = idempotency_limits(&state).await;
    idempotency::with_idempotency(request, limits, |request| {
        proxy_request(state, request, ProviderProtocol::Anthropic, None)
    })
    .await
}

async fn responses(State(state): State<ProxyState>, request: Request) -> Response {
    let limits = idempotency_limits(&state).await;
    idempotency::with_idempotency(request, limits, |request| {
        proxy_request(state, request, ProviderProtocol::OpenAiResponses, None)
    })
    .await
}

/// Legacy `/v1/responses/compact` (`handleResponsesPost(request, true)`): a
/// Responses request answered as one JSON object, which a Codex account sends
/// to its `/responses/compact` endpoint.
async fn responses_compact(State(state): State<ProxyState>, mut request: Request) -> Response {
    request
        .extensions_mut()
        .insert(codex_request::CompactResponses);
    responses(State(state), request).await
}

/// Legacy `/v1/completions`: a text-completion body (`prompt`) becomes a chat
/// body for the chat path, and the answer, JSON or SSE, is written back in
/// the text-completion shape (`asTextCompletionResponse`).
async fn completions(State(state): State<ProxyState>, request: Request) -> Response {
    if let Some(refusal) =
        authenticate_before_body(&state, &request, ProviderProtocol::OpenAi).await
    {
        return refusal;
    }
    let Some((parts, bytes)) = read_route_body(&state, request).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let parsed = serde_json::from_slice::<serde_json::Value>(&bytes).ok();
    let requested_model = parsed
        .as_ref()
        .and_then(|body| body.get("model"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let body = match parsed.as_ref().and_then(text_completion::chat_body) {
        Some(normalized) => normalized.to_string().into_bytes(),
        None => bytes.to_vec(),
    };
    let response = proxy_json_body(state, parts, body, ProviderProtocol::OpenAi).await;
    text_completion::response(response, requested_model).await
}

async fn embeddings(State(state): State<ProxyState>, request: Request) -> Response {
    proxy_request(state, request, ProviderProtocol::OpenAiEmbeddings, None).await
}

/// Legacy audioTranscription route: the multipart upload becomes the JSON body
/// the OpenRouter speech-to-text endpoint takes, then follows the ordinary path.
async fn audio_transcriptions(State(state): State<ProxyState>, request: Request) -> Response {
    if let Some(refusal) =
        authenticate_before_body(&state, &request, ProviderProtocol::OpenAiTranscriptions).await
    {
        return refusal;
    }
    let Some(boundary) = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(audio_transcription::boundary)
    else {
        return error(StatusCode::BAD_REQUEST, "Invalid form data");
    };
    let configured = match &state.control_plane {
        Some(control) => control.max_body_size_bytes().await,
        None => None,
    };
    let limit = body_limits::request_body_limit(request.uri().path(), configured);
    let (mut parts, body) = request.into_parts();
    let bytes = match to_bytes(body, limit).await {
        Ok(bytes) => bytes,
        Err(_) => return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large"),
    };
    let json = match audio_transcription::parse_form(&bytes, &boundary)
        .and_then(|form| audio_transcription::json_body(&form))
    {
        Ok(json) => json,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    parts.headers.remove(header::CONTENT_LENGTH);
    let request = Request::from_parts(parts, Body::from(json));
    proxy_request(state, request, ProviderProtocol::OpenAiTranscriptions, None).await
}

async fn images_generations(State(state): State<ProxyState>, request: Request) -> Response {
    if let Some(refusal) =
        authenticate_before_body(&state, &request, ProviderProtocol::OpenAiImages).await
    {
        return refusal;
    }
    let Some((parts, bytes)) = read_route_body(&state, request).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    // A body that is not JSON passes the guard and meets the route's checks
    // on the proxy path, like the legacy guard's `json().catch(() => null)`.
    if let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes) {
        if let Some(blocked) = media_injection_guard(&state, &body).await {
            return blocked;
        }
    }
    let request = Request::from_parts(parts, Body::from(bytes));
    proxy_request(state, request, ProviderProtocol::OpenAiImages, None).await
}

/// Legacy `withInjectionGuard` on the speech, moderation and image generation
/// routes: after authentication and before the route's own body checks, the
/// parsed body goes through `evaluatePromptInjection` with the configured
/// mode, and a blocked one is the SECURITY_001 400. The routes run no other
/// guardrail before their handler, so the registry is not applied here.
async fn media_injection_guard(state: &ProxyState, body: &serde_json::Value) -> Option<Response> {
    let settings = match &state.control_plane {
        Some(control) => control.guardrail_settings().await,
        None => guardrails::GuardrailSettings::default(),
    };
    let decision = guardrail_filters::evaluate_injection(
        body,
        settings.injection_guard_mode(),
        guardrail_filters::block_threshold(),
    );
    decision
        .blocked
        .then(|| injection_blocked_response(decision.detections.len()))
}

/// The legacy SECURITY_001 answer of a request the injection guard blocked.
fn injection_blocked_response(detections: usize) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({"error": {
            "message": "Request blocked: potential prompt injection detected",
            "type": "injection_detected",
            "code": "SECURITY_001",
            "detections": detections,
        }})),
    )
        .into_response()
}

/// Legacy `/v1/images/edits`: a multipart form or a JSON body with data URL
/// images becomes a Codex hosted-tool call, OpenRouter's reference image
/// request, a fal edit or a custom node's multipart edit.
async fn images_edits(State(state): State<ProxyState>, request: Request) -> Response {
    if let Some(refusal) =
        authenticate_before_body(&state, &request, ProviderProtocol::OpenAiImageEdits).await
    {
        return refusal;
    }
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let configured = match &state.control_plane {
        Some(control) => control.max_body_size_bytes().await,
        None => None,
    };
    let (mut parts, body) = request.into_parts();
    let bytes = match to_bytes(body, body_limits::upload_limit(configured)).await {
        Ok(bytes) => bytes,
        Err(_) => return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large"),
    };
    let input = if content_type.contains("multipart/form-data") {
        audio_transcription::boundary(&content_type)
            .and_then(|boundary| audio_transcription::parse_form(&bytes, &boundary).ok())
            .map(|form| image_edit::from_form(&form))
    } else if content_type.contains("application/json") {
        serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|body| image_edit::from_json(&body))
    } else {
        None
    };
    let Some(input) = input else {
        return error(StatusCode::BAD_REQUEST, image_edit::INVALID_BODY);
    };
    // The legacy edit handler checks the prompt after multipart / JSON
    // parsing, before validating references or dispatching to any provider.
    if !input.prompt.is_empty() {
        let prompt = serde_json::json!({"prompt": input.prompt});
        if let Some(blocked) = media_injection_guard(&state, &prompt).await {
            return blocked;
        }
    }
    let json = match image_edit::upstream_body(&input) {
        Ok(json) => json,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    // fal's FLUX.2 edit models run on a fal media account (legacy
    // `handleFalAIImageEdit`).
    if input
        .model
        .as_deref()
        .is_some_and(control_plane::video_jobs::fal_edit_model)
    {
        return control_plane::video_jobs::fal_image_edit(state, parts.headers, input).await;
    }
    // A model of a custom OpenAI-compatible node is forwarded to the node's
    // own edits endpoint (legacy `handleOpenAIImageEdit`).
    if !input
        .model
        .as_deref()
        .is_some_and(codex_images::names_codex)
    {
        if let Some(answer) =
            control_plane::video_jobs::custom_image_edit(&state, &parts.headers, &input).await
        {
            return answer;
        }
    }
    parts.extensions.insert(codex_images::Edit::new(&input));
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    parts.headers.remove(header::CONTENT_LENGTH);
    let request = Request::from_parts(parts, Body::from(json));
    proxy_request(state, request, ProviderProtocol::OpenAiImageEdits, None).await
}

/// Legacy authz pipeline (`clientApiPolicy`): a client API request is
/// authenticated before its route reads the body, so a missing or unknown key
/// answers 401 before any body check. The key's policy (endpoint category,
/// scope, model, budget), the legacy `enforceApiKeyPolicy` that runs after
/// the route's body validation, stays on the proxy path. A batch line (its
/// key resolved in process) and product keys authenticate there too.
/// The request itself is not held across the await (its body is not
/// `Sync`, so the handler future would not be `Send`), only its headers.
fn authenticate_before_body<'a>(
    state: &'a ProxyState,
    request: &'a Request,
    protocol: ProviderProtocol,
) -> impl std::future::Future<Output = Option<Response>> + Send + 'a {
    let skip = state.product_client_keys
        || request
            .extensions()
            .get::<control_plane::batches_api::BatchPrincipal>()
            .is_some();
    let headers = request.headers();
    async move {
        if skip {
            return None;
        }
        authenticate_headers(state, headers, protocol).await
    }
}

async fn authenticate_headers(
    state: &ProxyState,
    headers: &HeaderMap,
    protocol: ProviderProtocol,
) -> Option<Response> {
    let control_clients = match &state.control_plane {
        Some(control) => match control.client_policies().await {
            Ok(policies) => policies,
            Err(_) => {
                return Some(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Client key policy unavailable",
                ))
            }
        },
        None => None,
    };
    let clients = control_clients.as_deref().unwrap_or(state.clients.as_ref());
    if clients.authenticate(headers, protocol).is_none() {
        return Some(error(StatusCode::UNAUTHORIZED, "Invalid API key"));
    }
    None
}

/// Reads a media route's body under the configured request limit; none when
/// it is larger.
async fn read_route_body(
    state: &ProxyState,
    request: Request,
) -> Option<(axum::http::request::Parts, axum::body::Bytes)> {
    let configured = match &state.control_plane {
        Some(control) => control.max_body_size_bytes().await,
        None => None,
    };
    let limit = body_limits::request_body_limit(request.uri().path(), configured);
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, limit).await.ok()?;
    Some((parts, bytes))
}

/// Sends a route's rewritten JSON body through the ordinary proxy path.
async fn proxy_json_body(
    state: ProxyState,
    mut parts: axum::http::request::Parts,
    json: Vec<u8>,
    protocol: ProviderProtocol,
) -> Response {
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    parts.headers.remove(header::CONTENT_LENGTH);
    let request = Request::from_parts(parts, Body::from(json));
    proxy_request(state, request, protocol, None).await
}

/// Legacy `/v1/audio/speech`: the validated body, shaped per attempt for the
/// chosen provider; the provider's audio passes through.
async fn audio_speech_handler(State(state): State<ProxyState>, request: Request) -> Response {
    if let Some(refusal) =
        authenticate_before_body(&state, &request, ProviderProtocol::OpenAiSpeech).await
    {
        return refusal;
    }
    let Some((parts, bytes)) = read_route_body(&state, request).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    if let Some(blocked) = media_injection_guard(&state, &body).await {
        return blocked;
    }
    let json = match audio_speech::validated_body(&body) {
        Ok(json) => json,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    let mut parts = parts;
    // Speech providers without a native credential are refused by name
    // after the key policy, where the legacy handler finds no credentials.
    if let Some(message) = body
        .get("model")
        .and_then(serde_json::Value::as_str)
        .and_then(audio_speech::unserved_provider)
    {
        parts.extensions.insert(DeferredRouteRefusal(message));
    }
    proxy_json_body(state, parts, json, ProviderProtocol::OpenAiSpeech).await
}

/// Legacy `/v1/audio/translations`: the Whisper upload is kept as JSON for
/// routing, and each attempt sends it again as a multipart upload.
async fn audio_translations(State(state): State<ProxyState>, request: Request) -> Response {
    if let Some(refusal) =
        authenticate_before_body(&state, &request, ProviderProtocol::OpenAiTranslations).await
    {
        return refusal;
    }
    let Some(boundary) = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(audio_transcription::boundary)
    else {
        return error(StatusCode::BAD_REQUEST, "Invalid multipart form data");
    };
    let Some((parts, bytes)) = read_route_body(&state, request).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let json = match audio_transcription::parse_form(&bytes, &boundary)
        .map_err(|_| "Invalid multipart form data")
        .and_then(|form| audio_translation::json_body(&form))
    {
        Ok(json) => json,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    proxy_json_body(state, parts, json, ProviderProtocol::OpenAiTranslations).await
}

/// Legacy `/v1/moderations`: the registry model and the input.
async fn moderations_handler(State(state): State<ProxyState>, request: Request) -> Response {
    if let Some(refusal) =
        authenticate_before_body(&state, &request, ProviderProtocol::OpenAiModerations).await
    {
        return refusal;
    }
    let Some((mut parts, bytes)) = read_route_body(&state, request).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    if let Some(blocked) = media_injection_guard(&state, &body).await {
        return blocked;
    }
    let json = match moderations::request_body(&body) {
        Ok(json) => json,
        // Legacy handleModeration: `input is required` and the registry
        // refusal come after enforceApiKeyPolicy, so the proxy path answers
        // them once the key policy passed.
        Err(moderations::Refusal(message)) if message != audio_speech::INVALID_REQUEST => {
            parts.extensions.insert(DeferredRouteRefusal(message));
            bytes.to_vec()
        }
        Err(moderations::Refusal(message)) => {
            return legacy_error_response(StatusCode::BAD_REQUEST, &message)
        }
    };
    proxy_json_body(state, parts, json, ProviderProtocol::OpenAiModerations).await
}

/// A media route refusal the legacy handler makes only after the key policy
/// (`enforceApiKeyPolicy`), answered by the proxy path once the policy passed.
#[derive(Clone)]
struct DeferredRouteRefusal(String);

async fn rerank(State(state): State<ProxyState>, request: Request) -> Response {
    proxy_request(state, request, ProviderProtocol::CohereRerank, None).await
}

async fn antigravity(State(state): State<ProxyState>, request: Request) -> Response {
    proxy_request(state, request, ProviderProtocol::Antigravity, None).await
}

fn parse_context_relay_session_id(headers: &HeaderMap) -> Result<Option<String>, ()> {
    let values = ["x-omniroute-session-id", "x-session-id"]
        .into_iter()
        .flat_map(|name| headers.get_all(name).iter())
        .map(|value| value.to_str().map(str::trim).map_err(|_| ()))
        .collect::<Result<Vec<_>, _>>()?;
    if values.is_empty() {
        return Ok(None);
    }
    if values.iter().any(|value| {
        value.is_empty() || value.len() > 256 || !value.as_bytes().iter().all(u8::is_ascii_graphic)
    }) || values.iter().any(|value| *value != values[0])
    {
        return Err(());
    }
    Ok(Some(values[0].to_owned()))
}

fn context_relay_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

const CONTEXT_RELAY_SUMMARY_TTL_MS: i64 = 5 * 60 * 60 * 1_000;
const CONTEXT_RELAY_SUMMARY_MAX_RESPONSE_BYTES: usize = 256 * 1024;
const CONTEXT_RELAY_SUMMARY_MAX_HISTORY_CHARS: usize = 32_000;
const CONTEXT_RELAY_EXHAUSTION_THRESHOLD: f64 = 0.95;
const CONTEXT_RELAY_SUMMARY_DEADLINE: Duration = Duration::from_secs(45);
const CLAUDE_CLI_USER_AGENT: &str = "claude-cli/2.1.301 (external, cli)";
const CLAUDE_SENTINEL: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
const CLAUDE_OAUTH_BETA: &str = "oauth-2025-04-20";
const GITHUB_COPILOT_CLI_VERSION: &str = "1.0.88";

fn github_copilot_cli_version() -> String {
    std::env::var("GITHUB_COPILOT_CLI_VERSION")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 32
                && value.bytes().enumerate().all(|(index, byte)| {
                    byte.is_ascii_alphanumeric()
                        || (index > 0 && matches!(byte, b'.' | b'_' | b'-'))
                })
        })
        .unwrap_or_else(|| GITHUB_COPILOT_CLI_VERSION.to_owned())
}

fn github_copilot_machine_id(provider_id: Option<&str>) -> String {
    let mut bytes: [u8; 16] = Sha256::digest(provider_id.unwrap_or("github-copilot").as_bytes())
        [..16]
        .try_into()
        .expect("SHA-256 prefix is always 16 bytes");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

pub(crate) fn github_copilot_headers(
    request: reqwest::RequestBuilder,
    provider_name: Option<&str>,
    provider_id: Option<&str>,
) -> reqwest::RequestBuilder {
    if provider_name != Some("github") {
        return request;
    }
    let version = github_copilot_cli_version();
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        value => value,
    };
    request
        .header("copilot-integration-id", "copilot-developer-cli")
        .header("editor-version", format!("copilot/{version}"))
        .header(
            header::USER_AGENT,
            format!("copilot/{version} ({platform}) term/unknown"),
        )
        .header("openai-intent", "conversation-agent")
        .header("x-interaction-type", "conversation-user")
        .header("copilot-harness-id", "copilot-sdk")
        .header("x-github-api-version", "2026-08-01")
        .header(
            "x-client-machine-id",
            github_copilot_machine_id(provider_id),
        )
        .header("x-initiator", "user")
}

pub(crate) fn github_copilot_refresh_headers(
    request: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    let version = github_copilot_cli_version();
    request
        .header(header::ACCEPT, "application/json")
        .header(header::USER_AGENT, "GithubCopilot/1.0")
        .header("editor-version", format!("copilot/{version}"))
        .header("editor-plugin-version", format!("copilot/{version}"))
}

fn claude_cli_payload(payload: &[u8], identity: &ClaudeIdentity) -> Result<Vec<u8>, ()> {
    let mut value: serde_json::Value = serde_json::from_slice(payload).map_err(|_| ())?;
    let object = value.as_object_mut().ok_or(())?;
    let mut system = match object.remove("system") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::String(text)) => {
            vec![serde_json::json!({"type":"text","text":text})]
        }
        Some(serde_json::Value::Array(values)) => values,
        Some(_) => return Err(()),
    };
    system.retain(|block| {
        block
            .get("text")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|text| {
                !text.starts_with("x-anthropic-billing-header:")
                    && !text.starts_with(CLAUDE_SENTINEL)
            })
    });
    system.insert(
        0,
        serde_json::json!({"type":"text","text":"x-anthropic-billing-header: cc_version=2.1.301; cc_entrypoint=cli; cch=00000;"}),
    );
    system.insert(1, serde_json::json!({"type":"text","text":CLAUDE_SENTINEL}));
    object.insert("system".to_owned(), serde_json::Value::Array(system));
    let metadata = object
        .entry("metadata".to_owned())
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or(())?;
    metadata.insert(
        "user_id".to_owned(),
        serde_json::Value::String(
            serde_json::json!({
                "device_id": identity.device_id.as_ref(),
                "account_uuid": identity.account_uuid.as_ref(),
                "session_id": identity.session_id.as_ref(),
            })
            .to_string(),
        ),
    );
    serde_json::to_vec(&value).map_err(|_| ())
}

fn request_uuid_v4() -> Result<String, ()> {
    let mut value = [0_u8; 16];
    getrandom::fill(&mut value).map_err(|_| ())?;
    value[6] = (value[6] & 0x0f) | 0x40;
    value[8] = (value[8] & 0x3f) | 0x80;
    let value = hex::encode(value);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &value[0..8],
        &value[8..12],
        &value[12..16],
        &value[16..20],
        &value[20..32]
    ))
}

#[derive(Clone)]
struct ContextRelaySummaryTarget {
    client: reqwest::Client,
    upstream: reqwest::Url,
    provider_key: HeaderValue,
    custom_headers: HeaderMap,
    protocol: ProviderProtocol,
    auth_scheme: ProviderAuthScheme,
    tenant_id: Arc<str>,
    provider_id: Option<Arc<str>>,
    provider_name: String,
    model: String,
    antigravity_project: Option<Arc<str>>,
    antigravity_session: Option<antigravity_translation::AccountSession>,
    antigravity_profile: crate::antigravity_headers::ClientProfile,
    claude_identity: Option<Arc<ClaudeIdentity>>,
    rate_limit_scope: resilience::RateLimitScope,
    circuit: Option<Arc<circuit::ProviderCircuit>>,
    availability: Option<Arc<availability::ProviderAvailability>>,
    in_flight: Arc<AtomicUsize>,
}

struct ContextRelayGeneratedSummary {
    handoff: control_plane::ContextRelayHandoff,
    summary_model: String,
    usage: accounting::ChatUsage,
}

enum ContextRelaySummaryOutcome {
    Generated(ContextRelayGeneratedSummary),
    Rejected {
        status: StatusCode,
        headers: HeaderMap,
        error_body: Option<Bytes>,
    },
    InvalidSuccess,
    TransportFailure,
}

fn context_relay_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(value) => value.clone(),
        serde_json::Value::Array(values) => values
            .iter()
            .map(context_relay_text)
            .filter(|value| !value.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        serde_json::Value::Object(value) => ["text", "content", "parts"]
            .into_iter()
            .filter_map(|key| value.get(key))
            .map(context_relay_text)
            .find(|value| !value.trim().is_empty())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn context_relay_history(
    body: &serde_json::Value,
    maximum_messages: usize,
    schema_locked: bool,
) -> Option<(String, usize)> {
    let object = body.as_object()?;
    let messages = object
        .get("messages")
        .or_else(|| object.get("input"))
        .or_else(|| object.get("contents"));
    let mut entries = match messages {
        Some(serde_json::Value::Array(messages)) => messages
            .iter()
            .filter_map(|message| {
                let role = message
                    .get("role")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown");
                let content = message
                    .get("content")
                    .or_else(|| message.get("parts"))
                    .map(context_relay_text)
                    .unwrap_or_default();
                (!content.trim().is_empty()).then(|| (role.to_owned(), content))
            })
            .collect::<Vec<_>>(),
        Some(serde_json::Value::String(input)) if !input.trim().is_empty() => {
            vec![("user".to_owned(), input.clone())]
        }
        _ => Vec::new(),
    };
    let message_count = entries.len();
    if !schema_locked {
        if let Some(instructions) = object
            .get("instructions")
            .or_else(|| object.get("system"))
            .or_else(|| object.get("systemInstruction"))
        {
            let content = context_relay_text(instructions);
            if !content.trim().is_empty() {
                entries.insert(0, ("system".to_owned(), content));
            }
        }
    }
    let (systems, mut conversation): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|(role, _)| matches!(role.as_str(), "system" | "developer"));
    if schema_locked {
        conversation = conversation
            .into_iter()
            .rev()
            .take(maximum_messages)
            .collect::<Vec<_>>();
        conversation.reverse();
    } else {
        let mut recent = conversation
            .into_iter()
            .rev()
            .take(maximum_messages)
            .collect::<Vec<_>>();
        recent.reverse();
        conversation = systems.into_iter().chain(recent).collect();
    }
    let mut history = conversation
        .into_iter()
        .enumerate()
        .map(|(index, (role, content))| {
            format!(
                "[{}] {}:\n{}",
                index + 1,
                role.to_ascii_uppercase(),
                content
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if history.chars().count() > CONTEXT_RELAY_SUMMARY_MAX_HISTORY_CHARS {
        history = history
            .chars()
            .rev()
            .take(CONTEXT_RELAY_SUMMARY_MAX_HISTORY_CHARS)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
    }
    (!history.trim().is_empty()).then_some((history, message_count))
}

fn context_relay_summary_target(
    route: &ModelRoute,
    eligible: &[&ModelTarget],
    successful: &ModelTarget,
) -> Option<ContextRelaySummaryTarget> {
    if route.context_relay.handoff_providers.is_empty() {
        return None;
    }
    let target = if route.context_relay.handoff_model.is_empty() {
        successful
    } else {
        eligible.iter().copied().find(|target| {
            target.model == route.context_relay.handoff_model
                || target.provider_name.as_deref().is_some_and(|provider| {
                    format!("{provider}/{}", target.model) == route.context_relay.handoff_model
                })
        })?
    };
    let provider = target.provider_name.as_deref()?.to_ascii_lowercase();
    if !route
        .context_relay
        .handoff_providers
        .iter()
        .any(|allowed| allowed == &provider)
        || !matches!(
            target.protocol,
            ProviderProtocol::OpenAi
                | ProviderProtocol::OpenAiResponses
                | ProviderProtocol::Anthropic
                | ProviderProtocol::OpenAiToAnthropic
                | ProviderProtocol::Gemini
                | ProviderProtocol::Antigravity
                | ProviderProtocol::OpenAiToAntigravity
        )
    {
        return None;
    }
    Some(ContextRelaySummaryTarget {
        client: target.client.clone(),
        upstream: target.upstream.clone(),
        provider_key: target.provider_key.clone(),
        custom_headers: target.custom_headers.clone(),
        protocol: target.protocol,
        auth_scheme: target.auth_scheme.resolve(target.protocol).ok()?,
        tenant_id: route.tenant_id.clone(),
        provider_id: target.provider_id.clone(),
        provider_name: provider,
        model: target.model.clone(),
        antigravity_project: target.antigravity_project.clone(),
        antigravity_session: target.antigravity_session(),
        antigravity_profile: target.antigravity_profile,
        claude_identity: target.claude_identity.clone(),
        rate_limit_scope: target.rate_limit_scope,
        circuit: target.circuit.clone(),
        availability: target.availability.clone(),
        in_flight: target.in_flight.clone(),
    })
}

fn context_relay_target_changed(previous: &(String, String), target: &ModelTarget) -> bool {
    target.provider_id.as_deref() != Some(previous.0.as_str()) || target.model != previous.1
}

fn context_relay_quota_expiry(
    target: &ModelTarget,
    warning_threshold: f64,
    now_unix_ms: i64,
) -> Option<i64> {
    let quota = target_quota(target, now_unix_ms)?;
    if quota.limit_reached {
        return None;
    }
    let used = 1.0 - remaining_fraction(quota.session_remaining_ppm)?;
    if used < warning_threshold || used >= CONTEXT_RELAY_EXHAUSTION_THRESHOLD {
        return None;
    }
    Some(if quota.session_reset_unix_ms > now_unix_ms {
        quota.session_reset_unix_ms
    } else {
        now_unix_ms.saturating_add(CONTEXT_RELAY_SUMMARY_TTL_MS)
    })
}

fn context_relay_response_text(value: &serde_json::Value) -> String {
    if let Some(content) = value
        .pointer("/choices/0/message/content")
        .map(context_relay_text)
        .filter(|content| !content.trim().is_empty())
    {
        return content;
    }
    for pointer in ["/output", "/content", "/candidates/0/content/parts"] {
        if let Some(content) = value
            .pointer(pointer)
            .map(context_relay_text)
            .filter(|content| !content.trim().is_empty())
        {
            return content;
        }
    }
    String::new()
}

fn context_relay_bounded_string(value: &serde_json::Value, maximum: usize) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(maximum)
        .collect()
}

fn context_relay_string_list(
    value: Option<&serde_json::Value>,
    maximum_items: usize,
) -> Vec<String> {
    value
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .take(maximum_items)
        .map(|value| value.chars().take(240).collect())
        .collect()
}

fn parse_context_relay_summary(
    response: &serde_json::Value,
    source_model: &str,
    message_count: usize,
) -> Option<control_plane::ContextRelayHandoff> {
    let mut content = context_relay_response_text(response).trim().to_owned();
    if content.starts_with("```") {
        content = content
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim()
            .to_owned();
    }
    if serde_json::from_str::<serde_json::Value>(&content).is_err() {
        let start = content.find('{')?;
        let end = content.rfind('}')?;
        content = content.get(start..=end)?.to_owned();
    }
    let parsed: serde_json::Value = serde_json::from_str(&content).ok()?;
    let summary = context_relay_bounded_string(parsed.get("summary")?, 2_000);
    if summary.is_empty() {
        return None;
    }
    Some(control_plane::ContextRelayHandoff {
        summary,
        key_decisions: context_relay_string_list(parsed.get("keyDecisions"), 8),
        task_progress: parsed
            .get("taskProgress")
            .map_or_else(String::new, |value| {
                context_relay_bounded_string(value, 1_200)
            }),
        active_entities: context_relay_string_list(parsed.get("activeEntities"), 10),
        message_count,
        source_model: source_model.to_owned(),
    })
}

async fn generate_context_relay_summary(
    target: &ContextRelaySummaryTarget,
    history: String,
    source_model: String,
    message_count: usize,
) -> ContextRelaySummaryOutcome {
    let prompt = format!(
        "You are a context summarizer. Analyze the conversation below and return ONLY a JSON object with this exact structure: {{\"summary\":\"dense continuation summary, maximum 200 words\",\"keyDecisions\":[\"decision\"],\"taskProgress\":\"done, pending, and next steps\",\"activeEntities\":[\"file, feature, or topic\"]}}. Do not invent facts.\n\nCONVERSATION HISTORY:\n{history}"
    );
    let chat_body = serde_json::json!({
        "model":target.model.clone(),
        "messages":[{"role":"user","content":prompt.clone()}],
        "stream":false,
        "max_tokens":800
    });
    let mut body = match target.protocol {
        ProviderProtocol::OpenAi => {
            let mut body = serde_json::json!({
                "model":target.model.clone(),
                "messages":[{"role":"user","content":prompt}],
                "stream":false
            });
            let token_limit = if target.provider_name == "openai" {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            body[token_limit] = serde_json::json!(800);
            body
        }
        ProviderProtocol::OpenAiResponses => serde_json::json!({
            "model":target.model.clone(),
            "input":prompt,
            "stream":false,
            "max_output_tokens":800
        }),
        ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic => serde_json::json!({
            "model":target.model.clone(),
            "messages":[{"role":"user","content":prompt}],
            "stream":false,
            "max_tokens":800
        }),
        ProviderProtocol::Gemini => serde_json::json!({
            "contents":[{"role":"user","parts":[{"text":prompt}]}],
            "generationConfig":{
                "maxOutputTokens":800,
                "responseMimeType":"application/json"
            }
        }),
        ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity => {
            let Ok(body) = antigravity_translation::routed_request(
                &chat_body,
                &target.model,
                target.antigravity_project.as_deref(),
                None,
                target.antigravity_session,
            ) else {
                return ContextRelaySummaryOutcome::InvalidSuccess;
            };
            body
        }
        _ => return ContextRelaySummaryOutcome::InvalidSuccess,
    };
    let claude_request_id = if let Some(identity) = target.claude_identity.as_deref() {
        let Ok(encoded) = serde_json::to_vec(&body) else {
            return ContextRelaySummaryOutcome::InvalidSuccess;
        };
        let Ok(encoded) = claude_cli_payload(&encoded, identity) else {
            return ContextRelaySummaryOutcome::InvalidSuccess;
        };
        let Ok(cloaked) = serde_json::from_slice(&encoded) else {
            return ContextRelaySummaryOutcome::InvalidSuccess;
        };
        body = cloaked;
        match request_uuid_v4() {
            Ok(value) => Some(value),
            Err(()) => return ContextRelaySummaryOutcome::InvalidSuccess,
        }
    } else {
        None
    };
    let antigravity = matches!(
        target.protocol,
        ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity
    );
    let mut upstream = target.upstream.clone();
    if target.protocol == ProviderProtocol::Gemini {
        upstream.set_path(&format!(
            "{}/{}:generateContent",
            upstream.path(),
            target.model
        ));
    } else if antigravity {
        upstream.set_query(Some("alt=sse"));
    }
    let build_request = |include_antigravity_project: bool| {
        let mut request = target
            .client
            .post(upstream.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body);
        request = match target.auth_scheme {
            ProviderAuthScheme::Bearer => {
                request.header(header::AUTHORIZATION, target.provider_key.clone())
            }
            ProviderAuthScheme::XApiKey => request.header("x-api-key", target.provider_key.clone()),
            ProviderAuthScheme::XGoogApiKey => {
                request.header("x-goog-api-key", target.provider_key.clone())
            }
            // Legacy Vertex Express: the key travels as the `key` query parameter.
            ProviderAuthScheme::QueryKey => {
                request.query(&[("key", target.provider_key.to_str().unwrap_or_default())])
            }
            ProviderAuthScheme::None => request,
            ProviderAuthScheme::Auto => return None,
        };
        request = github_copilot_headers(
            request,
            Some(target.provider_name.as_str()),
            Some(target.provider_name.as_str()),
        );
        if matches!(
            target.protocol,
            ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic
        ) {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if let Some(identity) = target.claude_identity.as_deref() {
            request = request
                .header("anthropic-beta", CLAUDE_OAUTH_BETA)
                .header("anthropic-dangerous-direct-browser-access", "true")
                .header("x-app", "cli")
                .header(header::USER_AGENT, CLAUDE_CLI_USER_AGENT)
                .header("x-stainless-timeout", "600")
                .header("x-claude-code-session-id", identity.session_id.as_ref());
            if let Some(request_id) = claude_request_id.as_deref() {
                request = request.header("x-client-request-id", request_id);
            }
        }
        if antigravity {
            request = request.header(header::ACCEPT, "text/event-stream").header(
                header::USER_AGENT,
                antigravity_headers::request_user_agent(target.antigravity_profile),
            );
            if include_antigravity_project {
                if let Some(project) = target.antigravity_project.as_deref() {
                    request = request.header("x-goog-user-project", project);
                }
            }
        }
        Some(request.headers(target.custom_headers.clone()))
    };
    let Some(request) = build_request(true) else {
        return ContextRelaySummaryOutcome::InvalidSuccess;
    };
    let response = match tokio::time::timeout(Duration::from_secs(30), request.send()).await {
        Ok(Ok(response)) => response,
        _ => return ContextRelaySummaryOutcome::TransportFailure,
    };
    let response = if antigravity
        && response.status() == StatusCode::FORBIDDEN
        && target.antigravity_project.is_some()
    {
        let Some(request) = build_request(false) else {
            return ContextRelaySummaryOutcome::InvalidSuccess;
        };
        match tokio::time::timeout(Duration::from_secs(30), request.send()).await {
            Ok(Ok(response)) => response,
            _ => return ContextRelaySummaryOutcome::TransportFailure,
        }
    } else {
        response
    };
    if !response.status().is_success() {
        let response = inspect_provider_response(response).await;
        return ContextRelaySummaryOutcome::Rejected {
            status: response.status(),
            headers: response.headers().clone(),
            error_body: response.error_body().map(Bytes::copy_from_slice),
        };
    }
    if antigravity
        && !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/event-stream"))
    {
        return ContextRelaySummaryOutcome::InvalidSuccess;
    }
    if response
        .content_length()
        .is_some_and(|length| length > CONTEXT_RELAY_SUMMARY_MAX_RESPONSE_BYTES as u64)
    {
        return ContextRelaySummaryOutcome::InvalidSuccess;
    }
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return ContextRelaySummaryOutcome::TransportFailure;
        };
        if bytes.len().saturating_add(chunk.len()) > CONTEXT_RELAY_SUMMARY_MAX_RESPONSE_BYTES {
            return ContextRelaySummaryOutcome::InvalidSuccess;
        }
        bytes.extend_from_slice(&chunk);
    }
    let response: serde_json::Value = if antigravity {
        let Ok(response) = antigravity_translation::response(
            &bytes,
            &target.model,
            &gemini_translation::ToolNames::default(),
        ) else {
            return ContextRelaySummaryOutcome::InvalidSuccess;
        };
        response.value
    } else {
        let Ok(response) = serde_json::from_slice(&bytes) else {
            return ContextRelaySummaryOutcome::InvalidSuccess;
        };
        response
    };
    let usage = match target.protocol {
        ProviderProtocol::OpenAi
        | ProviderProtocol::Antigravity
        | ProviderProtocol::OpenAiToAntigravity => accounting::ChatUsage::from_response(&response),
        ProviderProtocol::OpenAiResponses => {
            accounting::ChatUsage::from_responses_response(&response)
        }
        ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic => {
            accounting::ChatUsage::from_anthropic_response(&response)
        }
        ProviderProtocol::Gemini => accounting::ChatUsage::from_gemini_response(&response),
        _ => return ContextRelaySummaryOutcome::InvalidSuccess,
    };
    let (Ok(usage), Some(handoff)) = (
        usage,
        parse_context_relay_summary(&response, &source_model, message_count),
    ) else {
        return ContextRelaySummaryOutcome::InvalidSuccess;
    };
    ContextRelaySummaryOutcome::Generated(ContextRelayGeneratedSummary {
        handoff,
        summary_model: target.model.clone(),
        usage,
    })
}

/// The legacy daily-quota and TPD cooldown for a failure that is not
/// already terminal (banned, expired, out of credits, retired model, moved
/// endpoint), as `checkFallbackError` orders them.
fn daily_quota_lockout(
    class: resilience::ProviderFailureClass,
    availability: &availability::ProviderAvailability,
    status: StatusCode,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Option<u64> {
    if !matches!(
        class,
        resilience::ProviderFailureClass::Transient | resilience::ProviderFailureClass::Model
    ) {
        return None;
    }
    let tpd =
        resilience::daily_quota_failure(status, body, availability.preserves_quota_signals())?;
    availability.daily_quota_lockout_ms(tpd, retry_after_hint_ms(headers))
}

/// The fixed connection cooldown of a recognized quota phrase (legacy
/// `checkFallbackError` quota text branch), unless an earlier decision owns
/// the failure or the failure is scoped to a model.
fn quota_text_lockout(
    class: resilience::ProviderFailureClass,
    availability: &availability::ProviderAvailability,
    scope: resilience::RateLimitScope,
    provider: Option<&str>,
    status: StatusCode,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Option<u64> {
    if matches!(
        class,
        resilience::ProviderFailureClass::Banned
            | resilience::ProviderFailureClass::CreditsExhausted
            | resilience::ProviderFailureClass::RetiredModel
            | resilience::ProviderFailureClass::MovedEndpoint
            | resilience::ProviderFailureClass::RequestScoped
    ) || resilience::quota_failure_scope(scope, provider, status, headers)
        != resilience::FailureScope::Connection
    {
        return None;
    }
    let hint = availability
        .uses_upstream_retry_hints()
        .then(|| upstream_retry_hint_ms(headers, body, provider))
        .flatten();
    resilience::quota_text_lockout_ms(
        status,
        provider,
        body,
        availability.preserves_quota_signals(),
        hint,
        unix_time_ms(),
    )
}

/// The fixed model lockout of a quota failure on a model-scoped account
/// (`resilience::model_quota_lockout_ms`).
fn model_quota_lockout(
    class: resilience::ProviderFailureClass,
    availability: &availability::ProviderAvailability,
    scope: resilience::RateLimitScope,
    provider: Option<&str>,
    status: StatusCode,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Option<u64> {
    let hint = availability
        .uses_upstream_retry_hints()
        .then(|| upstream_retry_hint_ms(headers, body, provider))
        .flatten();
    resilience::model_quota_lockout_ms(
        class,
        scope,
        provider,
        status,
        body,
        availability.preserves_quota_signals(),
        hint,
        unix_time_ms(),
    )
}

/// What an AgentRouter rule locks (legacy `ruleScopedResult`, honored only
/// for the providers whose rule scope is consumed): its `额度不足` 429 backs
/// off the connection rather than one model, and its `无权访问模型` 403 locks
/// only the model for the declared window, clamped to the cooldown ceiling.
enum RuleLockout {
    Connection,
    Model(u64),
}

fn agentrouter_rule_lockout(
    availability: &availability::ProviderAvailability,
    provider: Option<&str>,
    status: StatusCode,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Option<RuleLockout> {
    if !provider.is_some_and(|provider| provider.eq_ignore_ascii_case("agentrouter"))
        || !matches!(status.as_u16(), 403 | 429)
    {
        return None;
    }
    let text = String::from_utf8_lossy(body?);
    let found = provider_error_rules::get_provider_error_rule_match(
        provider,
        status.as_u16(),
        headers,
        &serde_json::Value::String(text.into_owned()),
        &[],
    )?;
    match found.scope {
        provider_error_rules::RuleScope::Model => Some(RuleLockout::Model(
            found
                .cooldown_ms
                .unwrap_or(resilience::PAYMENT_REQUIRED_COOLDOWN_MS)
                .min(availability.max_cooldown_ms()),
        )),
        _ => Some(RuleLockout::Connection),
    }
}

/// The opencode family's model-unavailable rule, clamped like the legacy
/// model lockout to the connection's cooldown ceiling.
fn opencode_model_lockout_ms(
    availability: &availability::ProviderAvailability,
    provider: Option<&str>,
    status: StatusCode,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Option<u64> {
    let text = std::str::from_utf8(body?).ok()?;
    provider_error_rules::opencode_model_unavailable_ms(provider, status.as_u16(), headers, text)
        .map(|rule| rule.min(availability.max_cooldown_ms()))
}

async fn record_internal_provider_health(
    target: &ContextRelaySummaryTarget,
    circuit_permit: Option<circuit::CircuitPermit>,
    availability_permit: Option<availability::AvailabilityPermit>,
    status: Option<StatusCode>,
    headers: Option<&HeaderMap>,
    error_body: Option<&[u8]>,
) -> Result<(), &'static str> {
    let supervisor_cooldown = status
        .and_then(|status| error_config::service_supervisor_cooldown(status.as_u16(), headers));
    if let (Some(circuit), Some(permit)) = (target.circuit.as_ref(), circuit_permit) {
        match status {
            None => circuit.record_failure(permit).await?,
            Some(_) if supervisor_cooldown.is_some() => circuit.record_ignored(permit).await,
            Some(status) if circuit::provider_failure_status(status) => {
                circuit.record_failure(permit).await?
            }
            Some(status) if status.is_success() => circuit.record_success(permit).await?,
            Some(_) => {
                circuit.record_ignored(permit).await;
            }
        }
    }
    let (Some(availability), Some(permit), Some(status)) =
        (target.availability.as_ref(), availability_permit, status)
    else {
        return Ok(());
    };
    if let Some(cooldown) = supervisor_cooldown {
        return availability
            .record_fixed_connection_cooldown(permit, status, cooldown.cooldown_ms)
            .await;
    }
    let empty_headers = HeaderMap::new();
    let headers = headers.unwrap_or(&empty_headers);
    let failure_class = resilience::classify_provider_failure_with(
        target.rate_limit_scope,
        Some(&target.provider_name),
        status,
        headers,
        error_body,
        availability.preserves_quota_signals(),
    );
    match agentrouter_rule_lockout(
        availability,
        Some(&target.provider_name),
        status,
        headers,
        error_body,
    ) {
        Some(RuleLockout::Model(lockout_ms)) => {
            return availability
                .record_fixed_model_lockout(permit, &target.model, status, lockout_ms)
                .await;
        }
        Some(RuleLockout::Connection) => {
            return availability
                .record_connection_failure(
                    permit,
                    status,
                    upstream_retry_hint_ms(headers, error_body, Some(&target.provider_name)),
                )
                .await;
        }
        None => {}
    }
    if let Some(lockout_ms) = model_quota_lockout(
        failure_class,
        availability,
        target.rate_limit_scope,
        Some(&target.provider_name),
        status,
        headers,
        error_body,
    ) {
        return availability
            .record_fixed_model_lockout(permit, &target.model, status, lockout_ms)
            .await;
    }
    if let Some(lockout_ms) =
        daily_quota_lockout(failure_class, availability, status, headers, error_body)
    {
        return availability
            .record_connection_lockout(permit, status, lockout_ms)
            .await;
    }
    if let Some(lockout_ms) = quota_text_lockout(
        failure_class,
        availability,
        target.rate_limit_scope,
        Some(&target.provider_name),
        status,
        headers,
        error_body,
    ) {
        return availability
            .record_connection_lockout(permit, status, lockout_ms)
            .await;
    }
    match failure_class {
        resilience::ProviderFailureClass::Banned => {
            availability
                .record_terminal_failure(permit, availability::TerminalStatus::Banned)
                .await
        }
        resilience::ProviderFailureClass::Expired => {
            availability
                .record_terminal_failure(permit, availability::TerminalStatus::Expired)
                .await
        }
        resilience::ProviderFailureClass::AmbiguousExpired => {
            availability
                .record_ambiguous_auth_failure(
                    permit,
                    status,
                    upstream_retry_hint_ms(headers, error_body, Some(&target.provider_name)),
                )
                .await
        }
        resilience::ProviderFailureClass::CreditsExhausted => {
            availability
                .record_terminal_failure(permit, availability::TerminalStatus::CreditsExhausted)
                .await
        }
        resilience::ProviderFailureClass::Model if status == StatusCode::NOT_FOUND => {
            let window = match target.circuit.as_ref() {
                Some(circuit) => circuit.reset_timeout_ms().await,
                None => 30 * 60 * 1_000,
            };
            availability
                .record_not_found(
                    permit,
                    &target.model,
                    resilience::per_model_failure_scope(
                        target.rate_limit_scope,
                        Some(&target.provider_name),
                    ),
                    window,
                )
                .await
        }
        resilience::ProviderFailureClass::Model => {
            availability
                .record_model_failure(
                    permit,
                    &target.model,
                    status,
                    opencode_model_lockout_ms(
                        availability,
                        Some(&target.provider_name),
                        status,
                        headers,
                        error_body,
                    )
                    .or_else(|| {
                        upstream_retry_hint_ms(headers, error_body, Some(&target.provider_name))
                    }),
                )
                .await
        }
        resilience::ProviderFailureClass::RetiredModel => {
            availability
                .record_model_failure(
                    permit,
                    &target.model,
                    status,
                    Some(resilience::PERMANENT_FAILURE_LOCKOUT_MS),
                )
                .await
        }
        resilience::ProviderFailureClass::MovedEndpoint => {
            availability
                .record_connection_lockout(permit, status, resilience::PERMANENT_FAILURE_LOCKOUT_MS)
                .await
        }
        resilience::ProviderFailureClass::Transient
            if availability::connection_failure_status(status) =>
        {
            availability
                .record_connection_failure(
                    permit,
                    status,
                    upstream_retry_hint_ms(headers, error_body, Some(&target.provider_name)),
                )
                .await
        }
        resilience::ProviderFailureClass::Transient
            if availability::model_failure_status(status) =>
        {
            availability
                .record_model_failure(
                    permit,
                    &target.model,
                    status,
                    upstream_retry_hint_ms(headers, error_body, Some(&target.provider_name)),
                )
                .await
        }
        resilience::ProviderFailureClass::Transient if status.is_success() => {
            availability.record_success(permit, &target.model).await
        }
        resilience::ProviderFailureClass::Transient
        | resilience::ProviderFailureClass::RequestScoped
        | resilience::ProviderFailureClass::RequestRefusal => Ok(()),
    }
}

#[derive(Debug)]
struct FusionPanelAnswer {
    target_index: usize,
    text: String,
}

struct FusionPreparation {
    judge_body: Option<serde_json::Value>,
    attempt_order: [usize; MAX_ROUTE_TARGETS],
}

struct FusionFailure {
    status: StatusCode,
    message: &'static str,
}

struct PipelinePreparation {
    body: serde_json::Value,
    attempt_order: [usize; MAX_ROUTE_TARGETS],
}

struct PipelineFailure {
    status: StatusCode,
    message: &'static str,
}

#[derive(Clone, Copy, Debug)]
struct InternalTargetFailure {
    status: Option<StatusCode>,
}

impl InternalTargetFailure {
    const fn internal() -> Self {
        Self { status: None }
    }

    const fn upstream(status: StatusCode) -> Self {
        Self {
            status: Some(status),
        }
    }

    fn retryable(self) -> bool {
        matches!(
            self.status,
            Some(
                StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT
            )
        )
    }
}

fn internal_target_from_model(
    route: &ModelRoute,
    target: &ModelTarget,
) -> Option<ContextRelaySummaryTarget> {
    Some(ContextRelaySummaryTarget {
        client: target.client.clone(),
        upstream: target.upstream.clone(),
        provider_key: target.provider_key.clone(),
        custom_headers: target.custom_headers.clone(),
        protocol: target.protocol,
        auth_scheme: target.auth_scheme.resolve(target.protocol).ok()?,
        tenant_id: route.tenant_id.clone(),
        provider_id: target.provider_id.clone(),
        provider_name: target
            .provider_name
            .as_deref()
            .unwrap_or("openai-compatible")
            .to_ascii_lowercase(),
        model: target.model.clone(),
        antigravity_project: target.antigravity_project.clone(),
        antigravity_session: target.antigravity_session(),
        antigravity_profile: target.antigravity_profile,
        claude_identity: target.claude_identity.clone(),
        rate_limit_scope: target.rate_limit_scope,
        circuit: target.circuit.clone(),
        availability: target.availability.clone(),
        in_flight: target.in_flight.clone(),
    })
}

/// The body an internal step (a fusion panel member, a pipeline step) sends
/// its target: the OpenAI chat form of the client's request when the attempt
/// is client-translated, like the main attempt (`client_translation`), else
/// the client's own body.
fn internal_step_body(
    client: ProviderProtocol,
    target: &ContextRelaySummaryTarget,
    body: &serde_json::Value,
) -> serde_json::Value {
    client_translation::ClientTranslator::for_attempt(client, target.protocol)
        .request(
            body,
            &target.model,
            client_translation::HubTarget {
                responses_target: target.protocol == ProviderProtocol::OpenAiToResponses,
                provider: Some(target.provider_name.as_str()).filter(|name| !name.is_empty()),
                ..Default::default()
            },
        )
        .unwrap_or_else(|| body.clone())
}

fn fusion_request_has_tools(body: &serde_json::Value) -> bool {
    body.get("tools")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|tools| !tools.is_empty())
        && body.get("tool_choice").and_then(serde_json::Value::as_str) != Some("none")
}

fn fusion_judge_prompt(answers: &[FusionPanelAnswer]) -> String {
    let panel = answers
        .iter()
        .enumerate()
        .map(|(index, answer)| format!("[Source {}]\n{}", index + 1, answer.text))
        .collect::<Vec<_>>()
        .join("\n\n");
    format!(
        "You are the JUDGE in a model-fusion panel. {} expert models independently answered the user's most recent request. Their responses are below, anonymized by source.\n\nDo not mention the panel or sources. Produce one authoritative final answer addressed directly to the user. Internally analyze consensus, contradictions, partial coverage, unique insights and shared blind spots. Use your own reasoning: override an incorrect consensus, preserve a correct minority insight, and add important facts the panel missed. Be honest about uncertainty and avoid filler.\n\n=== PANEL RESPONSES ===\n{}\n=== END PANEL RESPONSES ===\n\nNow write the best final answer to the user's original request.",
        answers.len(),
        panel
    )
}

fn fusion_append_judge_prompt(
    body: &serde_json::Value,
    prompt: String,
) -> Option<serde_json::Value> {
    let mut next = body.clone();
    let object = next.as_object_mut()?;
    if let Some(messages) = object
        .get_mut("messages")
        .and_then(serde_json::Value::as_array_mut)
    {
        messages.push(serde_json::json!({"role":"user","content":prompt}));
    } else if let Some(input) = object.get_mut("input") {
        match input {
            serde_json::Value::Array(input) => {
                input.push(serde_json::json!({"role":"user","content":prompt}));
            }
            serde_json::Value::String(previous) => {
                *input = serde_json::json!([
                    {"role":"user","content":previous.clone()},
                    {"role":"user","content":prompt}
                ]);
            }
            _ => return None,
        }
    } else if let Some(contents) = object
        .get_mut("contents")
        .and_then(serde_json::Value::as_array_mut)
    {
        contents.push(serde_json::json!({
            "role":"user",
            "parts":[{"text":prompt}]
        }));
    } else {
        object.insert(
            "messages".to_owned(),
            serde_json::json!([{"role":"user","content":prompt}]),
        );
    }
    Some(next)
}

fn fusion_attempt_order(
    eligible: &[&ModelTarget],
    judge_index: usize,
    answers: &[FusionPanelAnswer],
) -> [usize; MAX_ROUTE_TARGETS] {
    let mut order = [0; MAX_ROUTE_TARGETS];
    order[0] = judge_index;
    let mut output = 1;
    for answer in answers {
        if answer.target_index != judge_index && !order[..output].contains(&answer.target_index) {
            order[output] = answer.target_index;
            output += 1;
        }
    }
    for index in 0..eligible.len() {
        if index != judge_index && !order[..output].contains(&index) {
            order[output] = index;
            output += 1;
        }
    }
    order
}

fn pipeline_attempt_order(final_index: usize, target_count: usize) -> [usize; MAX_ROUTE_TARGETS] {
    let mut order = [0; MAX_ROUTE_TARGETS];
    order[0] = final_index;
    let mut output = 1;
    for index in 0..target_count {
        if index != final_index {
            order[output] = index;
            output += 1;
        }
    }
    order
}

fn pipeline_prepend_system_instruction(
    body: &serde_json::Value,
    prompt: Option<&str>,
    protocol: ProviderProtocol,
) -> Option<serde_json::Value> {
    let Some(prompt) = prompt.filter(|prompt| !prompt.is_empty()) else {
        return Some(body.clone());
    };
    let mut next = body.clone();
    let object = next.as_object_mut()?;
    if protocol == ProviderProtocol::Anthropic {
        let system = object
            .get("system")
            .and_then(serde_json::Value::as_str)
            .map_or_else(
                || prompt.to_owned(),
                |system| format!("{prompt}\n\n{system}"),
            );
        object.insert("system".to_owned(), serde_json::Value::String(system));
    } else if let Some(input) = object.get_mut("input") {
        match input {
            serde_json::Value::Array(input) => {
                input.insert(0, serde_json::json!({"role":"system","content":prompt}));
            }
            serde_json::Value::String(previous) => {
                *input = serde_json::json!([
                    {"role":"system","content":prompt},
                    {"role":"user","content":previous.clone()}
                ]);
            }
            _ => return None,
        }
    } else if let Some(contents) = object
        .get_mut("contents")
        .and_then(serde_json::Value::as_array_mut)
    {
        contents.insert(
            0,
            serde_json::json!({"role":"user","parts":[{"text":prompt}]}),
        );
    } else if let Some(messages) = object
        .get_mut("messages")
        .and_then(serde_json::Value::as_array_mut)
    {
        messages.insert(0, serde_json::json!({"role":"system","content":prompt}));
    } else {
        object.insert(
            "messages".to_owned(),
            serde_json::json!([{"role":"system","content":prompt}]),
        );
    }
    Some(next)
}

fn pipeline_transform_body(
    body: &serde_json::Value,
    prompt: Option<&str>,
    input: &str,
    protocol: ProviderProtocol,
) -> Option<serde_json::Value> {
    let mut next = body.clone();
    let object = next.as_object_mut()?;
    if protocol == ProviderProtocol::Anthropic {
        match prompt {
            Some(prompt) if !prompt.is_empty() => {
                object.insert(
                    "system".to_owned(),
                    serde_json::Value::String(prompt.to_owned()),
                );
            }
            _ => {
                object.remove("system");
            }
        }
        object.insert(
            "messages".to_owned(),
            serde_json::json!([{"role":"user","content":input}]),
        );
        object.remove("input");
        object.remove("contents");
    } else if object.contains_key("input") {
        let mut turns = Vec::new();
        if let Some(prompt) = prompt.filter(|prompt| !prompt.is_empty()) {
            turns.push(serde_json::json!({"role":"system","content":prompt}));
        }
        turns.push(serde_json::json!({"role":"user","content":input}));
        object.insert("input".to_owned(), serde_json::Value::Array(turns));
        object.remove("messages");
        object.remove("contents");
    } else if object.contains_key("contents") {
        let text = prompt
            .filter(|prompt| !prompt.is_empty())
            .map_or_else(|| input.to_owned(), |prompt| format!("{prompt}\n\n{input}"));
        object.insert(
            "contents".to_owned(),
            serde_json::json!([{"role":"user","parts":[{"text":text}]}]),
        );
        object.remove("messages");
        object.remove("input");
    } else {
        let mut turns = Vec::new();
        if let Some(prompt) = prompt.filter(|prompt| !prompt.is_empty()) {
            turns.push(serde_json::json!({"role":"system","content":prompt}));
        }
        turns.push(serde_json::json!({"role":"user","content":input}));
        object.insert("messages".to_owned(), serde_json::Value::Array(turns));
        object.remove("input");
        object.remove("contents");
    }
    Some(next)
}

async fn execute_fusion_panel_target(
    target_index: usize,
    target: ContextRelaySummaryTarget,
    mut body: serde_json::Value,
    control: Option<control_plane::ControlPlane>,
    identity: Option<policy::ClientIdentity>,
    attribution: native_usage::UsageAttribution,
    credits_mode: AntigravityCreditsMode,
) -> Result<FusionPanelAnswer, InternalTargetFailure> {
    let payload_rules = match &control {
        Some(control) => Some(control.payload_rules().await),
        None => None,
    };
    let object = body
        .as_object_mut()
        .ok_or_else(InternalTargetFailure::internal)?;
    object.remove("tools");
    object.remove("tool_choice");
    object.remove("stream_options");
    if matches!(
        target.protocol,
        ProviderProtocol::Gemini | ProviderProtocol::Antigravity
    ) {
        object.remove("stream");
    } else {
        object.insert("stream".to_owned(), serde_json::Value::Bool(false));
    }
    let translate_anthropic = target.protocol == ProviderProtocol::OpenAiToAnthropic;
    let translate_responses = target.protocol == ProviderProtocol::OpenAiToResponses;
    let translate_antigravity = target.protocol == ProviderProtocol::OpenAiToAntigravity;
    let translate_gemini = target.protocol == ProviderProtocol::OpenAiToGemini;
    let antigravity = matches!(
        target.protocol,
        ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity
    );
    let encoded = if translate_antigravity {
        antigravity_translation::routed_request(
            &body,
            &target.model,
            target.antigravity_project.as_deref(),
            None,
            target.antigravity_session,
        )
        .and_then(|value| serde_json::to_vec(&value).map_err(|_| ()))
    } else if translate_gemini {
        gemini_translation::request(
            &body,
            &target.model,
            gemini_translation::RequestOptions::gemini(
                vertex::is_vertex(Some(target.provider_name.as_str())),
                None,
            ),
        )
        .and_then(|translated| serde_json::to_vec(&translated.body).map_err(|_| ()))
    } else if translate_responses {
        // A Responses-only model (the OpenCode Go table): the panel member is
        // translated like the main attempt, always streamed upstream, and the
        // answer folded back into one chat completion below.
        let provider = Some(target.provider_name.as_str()).filter(|name| !name.is_empty());
        let mut value = responses_request::openai_to_responses_request(
            &serde_json::Value::String(target.model.clone()),
            &body,
            false,
            provider,
            &mut responses_request::generate_tool_call_id,
        );
        apply_provider_payload_rules(
            &mut value,
            payload_rules.as_deref(),
            provider,
            &target.model,
            payload_rule_format(target.protocol),
        );
        serde_json::to_vec(&value).map_err(|_| ())
    } else if translate_anthropic {
        translation::routed_request(
            &body,
            &target.model,
            None,
            Some(target.provider_name.as_str()),
            openai_content::CachePolicy {
                mode: match &control {
                    Some(control) => control.cache_control_mode().await,
                    None => openai_content::CacheControlMode::Auto,
                },
                claude_code_client: false,
            },
        )
        .and_then(|(value, _)| serde_json::to_vec(&value).map_err(|_| ()))
    } else {
        if !matches!(
            target.protocol,
            ProviderProtocol::Gemini | ProviderProtocol::Antigravity
        ) {
            body["model"] = serde_json::Value::String(target.model.clone());
        }
        // Each panel member is a routed request in the legacy router, with
        // the operator payload rules and the OpenAI-format rules applied.
        let provider = Some(target.provider_name.as_str()).filter(|name| !name.is_empty());
        apply_provider_payload_rules(
            &mut body,
            payload_rules.as_deref(),
            provider,
            &target.model,
            payload_rule_format(target.protocol),
        );
        if target.protocol == ProviderProtocol::OpenAi {
            apply_openai_target_rules(
                &mut body,
                provider,
                &target.model,
                OpenAiModelCompat::default(),
                openai_content::CachePolicy {
                    mode: match &control {
                        Some(control) => control.cache_control_mode().await,
                        None => openai_content::CacheControlMode::Auto,
                    },
                    claude_code_client: false,
                },
            );
        }
        serde_json::to_vec(&body).map_err(|_| ())
    };
    let mut payload = encoded.map_err(|_| InternalTargetFailure::internal())?;
    if antigravity {
        payload = antigravity_payload(
            &payload,
            credits_mode == AntigravityCreditsMode::Always,
            target.antigravity_session,
        )
        .map_err(|_| InternalTargetFailure::internal())?;
    }
    let mut upstream = target.upstream.clone();
    if matches!(
        target.protocol,
        ProviderProtocol::Gemini | ProviderProtocol::OpenAiToGemini
    ) {
        upstream.set_path(&format!(
            "{}/{}:generateContent",
            upstream.path(),
            target.model
        ));
    } else if antigravity {
        upstream.set_query(Some("alt=sse"));
    }
    let availability_permit = if let Some(availability) = &target.availability {
        match availability
            .try_acquire(&target.model)
            .await
            .map_err(|_| InternalTargetFailure::internal())?
        {
            availability::AvailabilityDecision::Permit(permit) => Some(permit),
            availability::AvailabilityDecision::Blocked { .. } => {
                return Err(InternalTargetFailure::internal())
            }
        }
    } else {
        None
    };
    let circuit_permit = if let Some(circuit) = &target.circuit {
        match circuit
            .try_acquire()
            .await
            .map_err(|_| InternalTargetFailure::internal())?
        {
            circuit::CircuitDecision::Permit(permit) => Some(permit),
            circuit::CircuitDecision::Open { .. } => return Err(InternalTargetFailure::internal()),
        }
    } else {
        None
    };
    // The judge/final step runs through the main executor. Panel members and
    // intermediate steps must consult the same per-connection memory.
    let learning = learned_capabilities::Attempt::new(
        control
            .as_ref()
            .filter(|_| target.claude_identity.is_none()),
        Some(&target.tenant_id),
        Some(&target.provider_name),
        target.provider_id.as_deref(),
        &target.model,
        target.protocol,
        &payload,
    );
    if let Some(scope) = &learning {
        scope.apply(&mut payload).await;
    }
    let accounting_attempt = match (control.clone(), identity) {
        (Some(control), Some(identity)) => {
            let (event_id, prices) = match control
                .begin_native_usage(
                    &identity,
                    &target.provider_name,
                    &target.model,
                    None,
                    &attribution,
                )
                .await
            {
                Ok(attempt) => attempt,
                Err(_) => {
                    if let (Some(circuit), Some(permit)) = (&target.circuit, circuit_permit) {
                        circuit.record_ignored(permit).await;
                    }
                    return Err(InternalTargetFailure::internal());
                }
            };
            Some(UsageAttempt::Native {
                control,
                identity,
                attribution,
                provider: target.provider_name.clone(),
                model: target.model.clone(),
                prices,
                event_id,
                connection_id: None,
            })
        }
        _ => None,
    };
    let build_request = |include_project: bool, request_payload: &[u8]| {
        let mut request = target
            .client
            .post(upstream.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .body(request_payload.to_vec());
        request = match target.auth_scheme {
            ProviderAuthScheme::Bearer => {
                request.header(header::AUTHORIZATION, target.provider_key.clone())
            }
            ProviderAuthScheme::XApiKey => request.header("x-api-key", target.provider_key.clone()),
            ProviderAuthScheme::XGoogApiKey => {
                request.header("x-goog-api-key", target.provider_key.clone())
            }
            // Legacy Vertex Express: the key travels as the `key` query parameter.
            ProviderAuthScheme::QueryKey => {
                request.query(&[("key", target.provider_key.to_str().unwrap_or_default())])
            }
            ProviderAuthScheme::None => request,
            ProviderAuthScheme::Auto => return None,
        };
        if matches!(
            target.protocol,
            ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic
        ) {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if antigravity {
            request = request.header(header::ACCEPT, "text/event-stream").header(
                header::USER_AGENT,
                antigravity_headers::request_user_agent(target.antigravity_profile),
            );
            if include_project {
                if let Some(project) = target.antigravity_project.as_deref() {
                    request = request.header("x-goog-user-project", project);
                }
            }
        }
        Some(request.headers(target.custom_headers.clone()))
    };
    let _load_guard = ProviderLoadGuard::new(target.in_flight.clone());
    let send = |include_project: bool, body: &[u8]| {
        let request = build_request(include_project, body);
        async move { request_dedup::send(None, request.ok_or(false)?).await }
    };
    let attempt = async {
        let mut include_project = true;
        let mut raw = send(true, &payload).await?;
        if antigravity
            && raw.status() == StatusCode::FORBIDDEN
            && target.antigravity_project.is_some()
        {
            include_project = false;
            raw = send(false, &payload).await?;
        }
        let response = inspect_provider_response(raw).await;
        match &learning {
            Some(scope) => {
                scope
                    .recover(response, &mut payload, |body| send(include_project, body))
                    .await
            }
            None => Ok(response),
        }
    };
    let mut response = match attempt.await {
        Ok(response) => response,
        Err(_) => {
            let _ = record_internal_provider_health(
                &target,
                circuit_permit,
                availability_permit,
                None,
                None,
                None,
            )
            .await;
            return Err(InternalTargetFailure::internal());
        }
    };
    if antigravity
        && credits_mode == AntigravityCreditsMode::Retry
        && response.status() == StatusCode::TOO_MANY_REQUESTS
        && resilience::antigravity_credits_retry_eligible(response.error_body())
    {
        let credits_payload = antigravity_payload(&payload, true, target.antigravity_session)
            .map_err(|_| InternalTargetFailure::internal())?;
        if let Some(request) = build_request(false, &credits_payload) {
            if let Ok(Ok(retry)) =
                tokio::time::timeout(ANTIGRAVITY_CREDITS_RETRY_TIMEOUT, request.send()).await
            {
                response = inspect_provider_response(retry).await;
            }
        }
    }
    if !response.status().is_success() {
        let _ = record_internal_provider_health(
            &target,
            circuit_permit,
            availability_permit,
            Some(response.status()),
            Some(response.headers()),
            response.error_body(),
        )
        .await;
        return Err(InternalTargetFailure::upstream(response.status()));
    }
    let response = response
        .into_streaming()
        .ok_or_else(InternalTargetFailure::internal)?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_BODY_BYTES as u64)
    {
        let _ = record_internal_provider_health(
            &target,
            circuit_permit,
            availability_permit,
            Some(StatusCode::OK),
            None,
            None,
        )
        .await;
        return Err(InternalTargetFailure::internal());
    }
    let read = async move {
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| ())?;
            if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                return Err(());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok::<_, ()>(bytes)
    };
    let bytes = match tokio::time::timeout(HEADER_TIMEOUT, read).await {
        Ok(Ok(bytes)) => bytes,
        _ => {
            let _ = record_internal_provider_health(
                &target,
                circuit_permit,
                availability_permit,
                None,
                None,
                None,
            )
            .await;
            return Err(InternalTargetFailure::internal());
        }
    };
    if record_internal_provider_health(
        &target,
        circuit_permit,
        availability_permit,
        Some(StatusCode::OK),
        None,
        None,
    )
    .await
    .is_err()
    {
        return Err(InternalTargetFailure::internal());
    }
    let (value, usage) = if antigravity {
        // The panel sends no tools, so no tool name was renamed.
        let translated = antigravity_translation::response(
            &bytes,
            &target.model,
            &gemini_translation::ToolNames::default(),
        )
        .map_err(|_| InternalTargetFailure::internal())?
        .value;
        let usage = accounting::ChatUsage::from_response(&translated).ok();
        (translated, usage)
    } else if translate_gemini {
        // The panel sends no tools, so no tool name was renamed.
        let translated =
            gemini_translation::response(&bytes, &gemini_translation::ToolNames::default())
                .map_err(|_| InternalTargetFailure::internal())?
                .value;
        let usage = accounting::ChatUsage::from_response(&translated).ok();
        (translated, usage)
    } else if translate_responses {
        let folded =
            responses_adapter::aggregate(&bytes).map_err(|_| InternalTargetFailure::internal())?;
        let usage = accounting::ChatUsage::from_response(&folded).ok();
        (folded, usage)
    } else {
        let raw: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| InternalTargetFailure::internal())?;
        let usage = match target.protocol {
            ProviderProtocol::OpenAiResponses => {
                accounting::ChatUsage::from_responses_response(&raw)
            }
            ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic => {
                accounting::ChatUsage::from_anthropic_response(&raw)
            }
            ProviderProtocol::Gemini => accounting::ChatUsage::from_gemini_response(&raw),
            _ => accounting::ChatUsage::from_response(&raw),
        }
        .ok();
        let value = if translate_anthropic {
            translation::response(&raw).map_err(|_| InternalTargetFailure::internal())?
        } else {
            raw
        };
        (value, usage)
    };
    if let Some(accounting) = accounting_attempt {
        let usage = usage.as_ref().ok_or_else(InternalTargetFailure::internal)?;
        if accounting.record(None, usage).await.is_err() {
            return Err(InternalTargetFailure::internal());
        }
    }
    let text = context_relay_response_text(&value).trim().to_owned();
    if text.is_empty() {
        return Err(InternalTargetFailure::internal());
    }
    Ok(FusionPanelAnswer { target_index, text })
}

async fn prepare_fusion(
    state: &ProxyState,
    route: &ModelRoute,
    eligible: &[&ModelTarget],
    body: &serde_json::Value,
    native_usage_identity: Option<&policy::ClientIdentity>,
    attribution: &native_usage::UsageAttribution,
    product_usage_accounting: bool,
) -> Result<FusionPreparation, FusionFailure> {
    let judge_index = route
        .fusion
        .judge_model
        .is_empty()
        .then_some(0)
        .or_else(|| {
            eligible.iter().position(|target| {
                target.model == route.fusion.judge_model
                    || target.provider_id.as_deref().is_some_and(|provider| {
                        format!("{provider}/{}", target.model) == route.fusion.judge_model
                    })
            })
        })
        .unwrap_or(0);
    let direct = || FusionPreparation {
        judge_body: None,
        attempt_order: fusion_attempt_order(eligible, judge_index, &[]),
    };
    if eligible.len() == 1 || fusion_request_has_tools(body) {
        return Ok(direct());
    }
    if product_usage_accounting {
        return Err(FusionFailure {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: "Fusion requires usage accounting",
        });
    }
    let mut pending = FuturesUnordered::new();
    for (target_index, target) in eligible.iter().enumerate() {
        if target.credential_expires_at_unix > 0
            && unix_time_ms() / 1_000 >= target.credential_expires_at_unix
        {
            continue;
        }
        let Some(target) = internal_target_from_model(route, target) else {
            continue;
        };
        let body = internal_step_body(route.protocol, &target, body);
        let control = state.control_plane.clone();
        let identity = native_usage_identity.cloned();
        let attribution = attribution.clone();
        let credits_mode = state.antigravity_credits_mode;
        pending.push(tokio::spawn(async move {
            execute_fusion_panel_target(
                target_index,
                target,
                body,
                control,
                identity,
                attribution,
                credits_mode,
            )
            .await
        }));
    }
    let minimum = usize::try_from(route.fusion.min_panel)
        .unwrap_or(eligible.len())
        .clamp(1, eligible.len());
    let hard_deadline =
        tokio::time::Instant::now() + Duration::from_millis(route.fusion.panel_timeout_ms);
    let mut grace_deadline = None;
    let mut answers = Vec::new();
    while !pending.is_empty() {
        let deadline = grace_deadline.unwrap_or(hard_deadline).min(hard_deadline);
        let next = match tokio::time::timeout_at(deadline, pending.next()).await {
            Ok(next) => next,
            Err(_) => break,
        };
        if let Some(Ok(Ok(answer))) = next {
            answers.push(answer);
            if answers.len() >= minimum && grace_deadline.is_none() {
                grace_deadline = Some(
                    tokio::time::Instant::now()
                        + Duration::from_millis(route.fusion.straggler_grace_ms),
                );
            }
        }
    }
    if answers.is_empty() {
        return Err(FusionFailure {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: "All fusion panel models failed",
        });
    }
    answers.sort_by_key(|answer| answer.target_index);
    let judge_index = if route.fusion.judge_model.is_empty()
        && !answers
            .iter()
            .any(|answer| answer.target_index == judge_index)
    {
        answers[0].target_index
    } else {
        judge_index
    };
    let Some(judge_body) = fusion_append_judge_prompt(body, fusion_judge_prompt(&answers)) else {
        return Err(FusionFailure {
            status: StatusCode::BAD_REQUEST,
            message: "Fusion is incompatible with this request body",
        });
    };
    Ok(FusionPreparation {
        judge_body: Some(judge_body),
        attempt_order: fusion_attempt_order(eligible, judge_index, &answers),
    })
}

async fn prepare_pipeline(
    state: &ProxyState,
    route: &ModelRoute,
    eligible: &[&ModelTarget],
    body: &serde_json::Value,
    native_usage_identity: Option<&policy::ClientIdentity>,
    attribution: &native_usage::UsageAttribution,
    product_usage_accounting: bool,
) -> Result<PipelinePreparation, PipelineFailure> {
    if product_usage_accounting && eligible.len() > 1 {
        return Err(PipelineFailure {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: "Pipeline requires usage accounting",
        });
    }
    let final_index = eligible.len() - 1;
    let attempt_order = pipeline_attempt_order(final_index, eligible.len());
    if eligible.len() == 1 {
        let body = pipeline_prepend_system_instruction(
            body,
            eligible[0].prompt.as_deref(),
            route.protocol,
        )
        .ok_or(PipelineFailure {
            status: StatusCode::BAD_REQUEST,
            message: "Pipeline is incompatible with this request body",
        })?;
        return Ok(PipelinePreparation {
            body,
            attempt_order,
        });
    }
    let mut previous = String::new();
    for (index, target) in eligible[..final_index].iter().enumerate() {
        if target.credential_expires_at_unix > 0
            && unix_time_ms() / 1_000 >= target.credential_expires_at_unix
        {
            return Err(PipelineFailure {
                status: StatusCode::SERVICE_UNAVAILABLE,
                message: "Pipeline provider credential expired",
            });
        }
        let step_body = if index == 0 {
            pipeline_prepend_system_instruction(body, target.prompt.as_deref(), route.protocol)
        } else {
            pipeline_transform_body(body, target.prompt.as_deref(), &previous, route.protocol)
        }
        .ok_or(PipelineFailure {
            status: StatusCode::BAD_REQUEST,
            message: "Pipeline is incompatible with this request body",
        })?;
        let target = internal_target_from_model(route, target).ok_or(PipelineFailure {
            status: StatusCode::BAD_GATEWAY,
            message: "Pipeline step could not be prepared",
        })?;
        let mut retry = 0;
        let answer = loop {
            match execute_fusion_panel_target(
                index,
                target.clone(),
                internal_step_body(route.protocol, &target, &step_body),
                state.control_plane.clone(),
                native_usage_identity.cloned(),
                attribution.clone(),
                state.antigravity_credits_mode,
            )
            .await
            {
                Ok(answer) => break answer,
                Err(failure) if failure.retryable() && retry < route.pipeline.max_retries => {
                    retry += 1;
                    tokio::time::sleep(Duration::from_millis(route.pipeline.retry_delay_ms)).await;
                }
                Err(failure) => {
                    return Err(PipelineFailure {
                        status: failure.status.unwrap_or(StatusCode::BAD_GATEWAY),
                        message: "Pipeline intermediate step failed",
                    });
                }
            }
        };
        previous = answer.text;
    }
    let body = pipeline_transform_body(
        body,
        eligible[final_index].prompt.as_deref(),
        &previous,
        route.protocol,
    )
    .ok_or(PipelineFailure {
        status: StatusCode::BAD_REQUEST,
        message: "Pipeline is incompatible with this request body",
    })?;
    Ok(PipelinePreparation {
        body,
        attempt_order,
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_context_relay_summary(
    control: control_plane::ControlPlane,
    combo_id: String,
    session_id: String,
    summary_target: ContextRelaySummaryTarget,
    history: String,
    source_model: String,
    message_count: usize,
    expires_at_unix_ms: i64,
    handoff_known_absent: bool,
) {
    tokio::spawn(async move {
        if !handoff_known_absent {
            match control.context_relay_handoff(&combo_id, &session_id).await {
                Ok(Some(_)) => return,
                Ok(None) => {}
                Err(_) => {
                    eprintln!("context relay handoff state unavailable");
                    return;
                }
            }
        }
        let generation_lease = match control
            .acquire_context_relay_generation(&combo_id, &session_id)
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(_) => {
                eprintln!("context relay generation state unavailable");
                return;
            }
        };
        async {
            let usage_attempt = match control
                .begin_context_relay_usage(
                    &summary_target.tenant_id,
                    &summary_target.provider_name,
                    &summary_target.model,
                )
                .await
            {
                Ok(attempt) => attempt,
                Err(_) => {
                    eprintln!("context relay usage accounting unavailable");
                    return;
                }
            };
            let availability_permit = if let Some(availability) = &summary_target.availability {
                match availability.try_acquire(&summary_target.model).await {
                    Ok(availability::AvailabilityDecision::Permit(permit)) => Some(permit),
                    Ok(availability::AvailabilityDecision::Blocked { .. }) => return,
                    Err(_) => {
                        eprintln!("context relay provider availability unavailable");
                        return;
                    }
                }
            } else {
                None
            };
            let circuit_permit = if let Some(circuit) = &summary_target.circuit {
                match circuit.try_acquire().await {
                    Ok(circuit::CircuitDecision::Permit(permit)) => Some(permit),
                    Ok(circuit::CircuitDecision::Open { .. }) => return,
                    Err(_) => {
                        eprintln!("context relay provider health unavailable");
                        return;
                    }
                }
            } else {
                None
            };
            let _provider_load = ProviderLoadGuard::new(summary_target.in_flight.clone());
            let outcome = tokio::time::timeout(
                CONTEXT_RELAY_SUMMARY_DEADLINE,
                generate_context_relay_summary(
                    &summary_target,
                    history,
                    source_model,
                    message_count,
                ),
            )
            .await
            .unwrap_or(ContextRelaySummaryOutcome::TransportFailure);
            let health = match &outcome {
                ContextRelaySummaryOutcome::Generated(_)
                | ContextRelaySummaryOutcome::InvalidSuccess => {
                    record_internal_provider_health(
                        &summary_target,
                        circuit_permit,
                        availability_permit,
                        Some(StatusCode::OK),
                        None,
                        None,
                    )
                    .await
                }
                ContextRelaySummaryOutcome::Rejected {
                    status,
                    headers,
                    error_body,
                } => {
                    record_internal_provider_health(
                        &summary_target,
                        circuit_permit,
                        availability_permit,
                        Some(*status),
                        Some(headers),
                        error_body.as_deref(),
                    )
                    .await
                }
                ContextRelaySummaryOutcome::TransportFailure => {
                    record_internal_provider_health(
                        &summary_target,
                        circuit_permit,
                        availability_permit,
                        None,
                        None,
                        None,
                    )
                    .await
                }
            };
            if health.is_err() {
                eprintln!("context relay provider health accounting unavailable");
                return;
            }
            let ContextRelaySummaryOutcome::Generated(generated) = outcome else {
                return;
            };
            if let Some(attempt) = usage_attempt {
                if control
                    .record_context_relay_usage(
                        attempt,
                        &summary_target.tenant_id,
                        &summary_target.provider_name,
                        &summary_target.model,
                        &generated.usage,
                    )
                    .await
                    .is_err()
                {
                    eprintln!("context relay usage accounting unavailable");
                    return;
                }
            }
            if control
                .record_context_relay_handoff(
                    &combo_id,
                    &session_id,
                    &generated.handoff,
                    &generated.summary_model,
                    expires_at_unix_ms,
                )
                .await
                .is_err()
            {
                eprintln!("context relay handoff persistence unavailable");
            }
        }
        .await;
        if control
            .release_context_relay_generation(&generation_lease)
            .await
            .is_err()
        {
            eprintln!("context relay generation lease release unavailable");
        }
    });
}

fn inject_context_relay_handoff(
    body: &mut serde_json::Value,
    protocol: ProviderProtocol,
    previous_model: &str,
    current_model: &str,
    handoff: Option<&control_plane::ContextRelayHandoff>,
) -> Result<(), ()> {
    let object = body.as_object_mut().ok_or(())?;
    let previous_model = context_relay_xml(previous_model);
    let current_model = context_relay_xml(current_model);
    let content = handoff.map_or_else(
        || format!(
            "<context_handoff>\n<transfer_reason>Model routing: {previous_model} â†’ {current_model}</transfer_reason>\n<previous_model>{previous_model}</previous_model>\n<current_model>{current_model}</current_model>\n<note>No prior-session summary is available for this handoff. Use only the conversation context supplied by the client and do not invent missing details.</note>\n</context_handoff>"
        ),
        |handoff| {
            let decisions = handoff
                .key_decisions
                .iter()
                .map(|decision| format!("  - {}", context_relay_xml(decision)))
                .collect::<Vec<_>>()
                .join("\n");
            let entities = handoff
                .active_entities
                .iter()
                .map(|entity| context_relay_xml(entity))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "<context_handoff>\n<transfer_reason>Model routing: {previous_model} â†’ {current_model}</transfer_reason>\n<previous_model>{previous_model}</previous_model>\n<current_model>{current_model}</current_model>\n<session_summary>{}</session_summary>\n<task_progress>{}</task_progress>\n<key_decisions>\n{decisions}\n</key_decisions>\n<active_context>{entities}</active_context>\n<messages_processed>{}</messages_processed>\n<summary_source_model>{}</summary_source_model>\n</context_handoff>\n\nContinue from the structured summary without inventing details that are not present in it or in the client conversation.",
                context_relay_xml(&handoff.summary),
                context_relay_xml(&handoff.task_progress),
                handoff.message_count,
                context_relay_xml(&handoff.source_model),
            )
        },
    );
    match protocol {
        ProviderProtocol::OpenAiResponses => {
            let existing = object
                .get("instructions")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.trim().is_empty());
            object.insert(
                "instructions".to_owned(),
                serde_json::Value::String(existing.map_or_else(
                    || content.clone(),
                    |existing| format!("{content}\n\n{existing}"),
                )),
            );
        }
        ProviderProtocol::Anthropic => {
            let block = serde_json::json!({"type":"text", "text":content});
            let system = object.remove("system");
            let next = match system {
                Some(serde_json::Value::Array(mut blocks)) => {
                    blocks.push(block);
                    serde_json::Value::Array(blocks)
                }
                Some(serde_json::Value::String(existing)) if !existing.is_empty() => {
                    serde_json::json!([{"type":"text", "text":existing}, block])
                }
                _ => serde_json::Value::Array(vec![block]),
            };
            object.insert("system".to_owned(), next);
        }
        ProviderProtocol::Gemini | ProviderProtocol::Antigravity => {
            let instruction = object
                .entry("systemInstruction")
                .or_insert_with(|| serde_json::json!({"parts":[]}));
            let parts = instruction
                .as_object_mut()
                .and_then(|instruction| {
                    instruction
                        .entry("parts")
                        .or_insert_with(|| serde_json::json!([]))
                        .as_array_mut()
                })
                .ok_or(())?;
            parts.push(serde_json::json!({"text":content}));
        }
        ProviderProtocol::OpenAi
        | ProviderProtocol::OpenAiToAnthropic
        | ProviderProtocol::OpenAiToResponses
        | ProviderProtocol::OpenAiToAntigravity
        | ProviderProtocol::OpenAiToGemini => {
            let messages = object
                .entry("messages")
                .or_insert_with(|| serde_json::json!([]))
                .as_array_mut()
                .ok_or(())?;
            messages.insert(0, serde_json::json!({"role":"system", "content":content}));
        }
        ProviderProtocol::OpenAiEmbeddings
        | ProviderProtocol::OpenAiImages
        | ProviderProtocol::OpenAiImageEdits
        | ProviderProtocol::AntigravityImages
        | ProviderProtocol::OpenAiTranscriptions
        | ProviderProtocol::OpenAiSpeech
        | ProviderProtocol::OpenAiTranslations
        | ProviderProtocol::OpenAiModerations
        | ProviderProtocol::CohereRerank => return Err(()),
    }
    Ok(())
}

async fn gemini(
    State(state): State<ProxyState>,
    Path(model_action): Path<String>,
    request: Request,
) -> Response {
    gemini_action(state, None, &model_action, request).await
}

// A direct account uses /models/provider/model:action. Keep each segment
// subject to the existing model grammar. Only the resolved account's model
// may later be appended to a native Google endpoint.
async fn gemini_scoped(
    State(state): State<ProxyState>,
    Path((provider, model_action)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !valid_gemini_model(&provider) {
        return error(StatusCode::BAD_REQUEST, "Invalid Gemini provider");
    }
    gemini_action(state, Some(&provider), &model_action, request).await
}

async fn gemini_action(
    state: ProxyState,
    provider: Option<&str>,
    model_action: &str,
    request: Request,
) -> Response {
    let Some((model, action)) = model_action.split_once(':') else {
        return error(StatusCode::NOT_FOUND, "Unknown Gemini operation");
    };
    let stream = match action {
        "generateContent" => false,
        "streamGenerateContent" => true,
        _ => return error(StatusCode::NOT_FOUND, "Unknown Gemini operation"),
    };
    let query_allowed = match request.uri().query() {
        None => true,
        Some("alt=sse") => stream,
        Some(_) => false,
    };
    if !valid_gemini_model(model) || !query_allowed {
        return error(
            StatusCode::BAD_REQUEST,
            "Invalid Gemini request path or query",
        );
    }
    proxy_request(
        state,
        request,
        ProviderProtocol::Gemini,
        Some((
            provider.map_or_else(|| model.to_owned(), |name| format!("{name}/{model}")),
            stream,
        )),
    )
    .await
}

fn usage_attribution(
    headers: &HeaderMap,
    body: &serde_json::Value,
) -> Result<native_usage::UsageAttribution, ()> {
    fn bounded(value: &str, max_bytes: usize) -> &str {
        if value.len() <= max_bytes {
            return value;
        }
        let mut end = max_bytes;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        &value[..end]
    }

    fn normalized(value: &str, max_bytes: usize, lowercase: bool) -> Result<Option<String>, ()> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        if value.chars().any(char::is_control) {
            return Err(());
        }
        let value = if lowercase {
            value.to_lowercase()
        } else {
            value.to_owned()
        };
        Ok(Some(bounded(&value, max_bytes).to_owned()))
    }

    let body_user = body.get("user").and_then(serde_json::Value::as_str);
    let header_user = headers
        .get("x-red-router-end-user")
        .map(|value| value.to_str().map_err(|_| ()))
        .transpose()?;
    let end_user = body_user
        .or(header_user)
        .map(|value| normalized(value, 128, false))
        .transpose()?
        .flatten();

    let mut tags = Vec::new();
    let body_tags = body
        .pointer("/metadata/tags")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str);
    let header_tags = headers
        .get("x-red-router-tags")
        .map(|value| value.to_str().map_err(|_| ()))
        .transpose()?
        .into_iter()
        .flat_map(|value| value.split(','));
    for tag in body_tags.chain(header_tags) {
        let Some(tag) = normalized(tag, 32, true)? else {
            continue;
        };
        if !tags.iter().any(|existing| existing == &tag) {
            tags.push(tag);
            if tags.len() == 20 {
                break;
            }
        }
    }
    Ok(native_usage::UsageAttribution {
        end_user,
        tags,
        service_tier: None,
    })
}

/// A request log id (`rq_` and 24 hex digits).
fn new_request_log_id() -> Option<String> {
    let mut id = [0_u8; 12];
    getrandom::fill(&mut id).ok()?;
    Some(format!("rq_{}", hex::encode(id)))
}

/// The catalog the output-token budget reads model limits from.
struct BudgetCatalog {
    catalog: Arc<catalog::ModelCatalog>,
    models: Option<Arc<control_plane::provider_models::ModelOverrides>>,
}

/// One destination the output-token budget checks: a routed target, or the
/// active provider of an unrouted request.
struct BudgetSubject<'a> {
    provider: Option<&'a str>,
    model: &'a str,
    context_window_tokens: Option<u64>,
    protocol: ProviderProtocol,
}

/// What the output-token budget knows about the request.
struct BudgetScope<'a> {
    tenant: &'a str,
    catalog: Option<&'a BudgetCatalog>,
    combo_target: bool,
    checks_disabled: bool,
    /// With context compaction on, the client key the compaction anchors of
    /// its conversations are kept under.
    compaction: Option<(&'a str, f64)>,
}

/// What the budget accepted for one destination.
struct BudgetOutcome {
    adjustments: Vec<output_token_budget::Adjustment>,
    output_cap: Option<u64>,
    /// The body the context compaction rewrote, when it did.
    compacted: Option<serde_json::Value>,
}

/// What the destination and the catalog know about its model limits.
fn budget_model_limits(
    subject: &BudgetSubject<'_>,
    scope: &BudgetScope<'_>,
) -> output_token_budget::ModelLimits {
    let model = subject.model;
    let (catalog, provider) = match (scope.catalog, subject.provider) {
        (Some(catalog), Some(provider)) => (Some(catalog), provider),
        _ => (None, ""),
    };
    let metadata = catalog.and_then(|catalog| match &catalog.models {
        Some(models) => models
            .model(&catalog.catalog, scope.tenant, provider, model)
            .ok()
            .flatten(),
        None => catalog.catalog.model(provider, model).ok().flatten(),
    });
    let limit = metadata
        .as_ref()
        .and_then(|metadata| metadata.limit.as_ref());
    // Legacy getModelCapabilityOverride: the exact provider/model target.
    let capabilities = catalog
        .and_then(|catalog| catalog.models.as_ref())
        .and_then(|models| models.capabilities().get(provider, model));
    output_token_budget::ModelLimits {
        catalog_context: subject
            .context_window_tokens
            .or_else(|| limit.and_then(|limit| limit.context)),
        catalog_input: limit.and_then(|limit| limit.input),
        catalog_output: limit.and_then(|limit| limit.output),
        input_override: capabilities.and_then(|capabilities| capabilities.max_input_tokens),
        output_override: capabilities.and_then(|capabilities| capabilities.max_output_tokens),
        context_override: capabilities.and_then(|capabilities| capabilities.context_length),
        combo_target: scope.combo_target,
    }
}

/// Legacy `enforceOutputTokenBudget` for one destination, after the
/// proactive and last-resort context compaction passes against its window:
/// the output field adjustments, the model's output cap and the compacted
/// body, or the refusal message.
fn budget_for(
    subject: &BudgetSubject<'_>,
    scope: &BudgetScope<'_>,
    body: &serde_json::Value,
    estimated_input_tokens: u64,
) -> Result<BudgetOutcome, String> {
    let provider = subject.provider.unwrap_or("unknown");
    let limits = budget_model_limits(subject, scope);
    let figures = output_token_budget::target_budget(
        provider,
        subject.model,
        &limits,
        scope.checks_disabled,
        &output_token_budget::process_env,
    );
    // The compaction passes use the real window even with the checks off,
    // and never touch a native Codex Responses passthrough.
    let codex_passthrough =
        subject.protocol == ProviderProtocol::OpenAiResponses && subject.provider == Some("codex");
    let compacted = scope
        .compaction
        .filter(|_| !codex_passthrough)
        .and_then(|(key, ratio)| {
            let window = if scope.checks_disabled {
                output_token_budget::target_budget(
                    provider,
                    subject.model,
                    &limits,
                    false,
                    &output_token_budget::process_env,
                )
                .context_limit
            } else {
                figures.context_limit
            };
            let anchor = context_compaction::conversation_key(key, provider, subject.model, body);
            context_compaction::compact_for_target(body, window, Some(&anchor), ratio)
        });
    let (checked, estimated_input_tokens) = match &compacted {
        Some(compacted) => (
            compacted,
            output_token_budget::estimate_final_input_tokens(compacted),
        ),
        None => (body, estimated_input_tokens),
    };
    // Legacy DEFAULT_MAX_TOKENS rule: an OpenAI request translated for a
    // Claude target gets the translator's default output.
    let default_output = if subject.protocol == ProviderProtocol::OpenAiToAnthropic {
        translation::DEFAULT_MAX_TOKENS
    } else {
        0
    };
    match output_token_budget::enforce(
        checked.as_object(),
        estimated_input_tokens,
        figures.context_limit,
        default_output,
        figures.output_cap,
        figures.input_cap,
    ) {
        output_token_budget::Budget::Accepted { adjustments, .. } => Ok(BudgetOutcome {
            adjustments,
            output_cap: figures.output_cap,
            compacted,
        }),
        output_token_budget::Budget::Rejected(rejection) => {
            Err(rejection.message(provider, subject.model))
        }
    }
}

/// The legacy local refusal of a prompt no target can hold (400
/// `context_length_exceeded`, `invalid_request_error`).
fn context_length_exceeded(message: &str) -> Response {
    let body = public_error::build_error_body(
        StatusCode::BAD_REQUEST.as_u16(),
        message,
        None,
        &public_error::Classification {
            error_type: Some("invalid_request_error"),
            code: Some("context_length_exceeded"),
            ..public_error::Classification::default()
        },
    );
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

async fn proxy_request(
    state: ProxyState,
    request: Request,
    protocol: ProviderProtocol,
    gemini: Option<(String, bool)>,
) -> Response {
    let pending = std::sync::Arc::new(std::sync::Mutex::new(None));
    let hooks = std::sync::Arc::new(AnswerHooks::default());
    // Headers the attempts add to the answer (the compression plan, the
    // Codex turn state).
    let extra_headers = std::sync::Arc::new(std::sync::Mutex::new(HeaderMap::new()));
    let shape = request_tool_loop::RequestShape::of(&request);
    let loop_state = state.clone();
    let response = proxy_attempts(
        state,
        request,
        protocol,
        gemini,
        pending.clone(),
        hooks.clone(),
        extra_headers.clone(),
    )
    .await;
    // A client-translated attempt answers in the OpenAI chat form: the client
    // translator turns it back before the loop, the cache and the hooks.
    let response = client_translation::translate_answer(response, &hooks.client).await;
    // Legacy applyServerOwnedToolLoopIfNeeded: an armed request whose
    // answering connection is known runs the loop instead of the
    // single-shot calls.
    let armed = hooks.tool_loop.lock().ok().and_then(|mut slot| slot.take());
    let answered_by = hooks.answered_by.lock().ok().and_then(|slot| slot.clone());
    let server_loop = armed.is_some() && answered_by.is_some();
    let response = if server_loop {
        if let Ok(mut slot) = hooks.skills.lock() {
            *slot = None;
        }
        request_tool_loop::run(response, armed, answered_by, loop_state, protocol, shape).await
    } else {
        response
    };
    let response = store_cached_response(response, &hooks.cache).await;
    let response = tap_memory_extraction(response, &hooks.memory);
    let response = run_skill_calls(response, &hooks.skills).await;
    let mut response = tap_plugin_response(response, &hooks.plugin_response);
    if let Ok(mut extra) = extra_headers.lock() {
        for (name, value) in std::mem::take(&mut *extra) {
            if let Some(name) = name {
                response.headers_mut().insert(name, value);
            }
        }
    }
    let response = observe_request_log(response, &pending);
    // The raw usage already reached accounting, cache and observers. A
    // server-owned loop can aggregate several different providers' answers.
    if server_loop {
        response
    } else {
        client_usage_buffer::deliver(response, &hooks.client_usage).await
    }
}

/// An answer to store once the request succeeds (legacy
/// `semanticCacheStore`): the key and the requested model.
struct CacheWrite {
    control: control_plane::ControlPlane,
    key: String,
    model: String,
    /// A chat stream, folded into its completion before it is stored.
    stream: bool,
}

/// What the attempts arrange for a successful answer: a response cache
/// write and a memory extraction.
#[derive(Default)]
struct AnswerHooks {
    cache: std::sync::Mutex<Option<CacheWrite>>,
    memory: std::sync::Mutex<Option<control_plane::memories::ExtractionWrite>>,
    skills: std::sync::Mutex<Option<SkillCalls>>,
    /// The server-owned tool loop, when the request is armed for it.
    tool_loop: std::sync::Mutex<Option<request_tool_loop::Armed>>,
    /// The connection and model that answered.
    answered_by: std::sync::Mutex<Option<(Arc<str>, String)>>,
    /// The plugin onResponse context of the answering attempt.
    plugin_response: std::sync::Mutex<Option<PluginResponse>>,
    /// The client translator seams of the answering attempt.
    client: std::sync::Mutex<Option<client_translation::ClientAnswer>>,
    client_usage: std::sync::Mutex<Option<client_usage_buffer::Presentation>>,
}

/// The control plane and context the plugin onResponse hooks hear.
type PluginResponse = (
    control_plane::ControlPlane,
    serde_json::Map<String, serde_json::Value>,
);

/// The longest answer copied for the plugin onResponse hooks.
const MAX_PLUGIN_ANSWER_BYTES: usize = 8 << 20;

/// Legacy chatCore runPluginOnResponseHook on a successful answer: a stream
/// is announced as `{status: 200, streamed: true}` right away, a JSON answer
/// is passed as `data` once read (without it past the copy limit). The
/// client gets the same bytes.
fn tap_plugin_response(
    response: Response,
    slot: &std::sync::Mutex<Option<PluginResponse>>,
) -> Response {
    let Some((control, ctx)) = slot.lock().ok().and_then(|mut slot| slot.take()) else {
        return response;
    };
    if response.status() != StatusCode::OK {
        return response;
    }
    let media = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|media| media.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if media == "text/event-stream" {
        control.plugin_on_response(ctx, serde_json::json!({"status": 200, "streamed": true}));
        return response;
    }
    if media != "application/json" {
        return response;
    }
    let (parts, body) = response.into_parts();
    let copy = std::sync::Arc::new(std::sync::Mutex::new(Some(Vec::new())));
    let tee = copy.clone();
    let passthrough = body.into_data_stream().map(move |chunk| {
        if let Ok(mut buffered) = tee.lock() {
            match (&chunk, buffered.as_mut()) {
                (Ok(bytes), Some(buffer))
                    if buffer.len() + bytes.len() <= MAX_PLUGIN_ANSWER_BYTES =>
                {
                    buffer.extend_from_slice(bytes);
                }
                _ => *buffered = None,
            }
        }
        chunk
    });
    let finish = futures_util::stream::once(async move {
        let bytes = copy.lock().ok().and_then(|mut buffered| buffered.take());
        let mut answer = serde_json::json!({"status": 200});
        if let Some(data) =
            bytes.and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        {
            answer["data"] = data;
        }
        control.plugin_on_response(ctx, answer);
        None::<Result<axum::body::Bytes, axum::Error>>
    })
    .filter_map(std::future::ready);
    Response::from_parts(parts, Body::from_stream(passthrough.chain(finish)))
}

/// A non-streaming chat answer whose skill calls run server-side.
struct SkillCalls {
    control: control_plane::ControlPlane,
    api_key_id: String,
    session_id: String,
    provider: skill_injection::ToolProvider,
    /// Memory is on: the memory tools' calls run too.
    memory_tools: bool,
    /// The calling client key.
    identity: policy::ClientIdentity,
    /// The daemon, for the memory tools' embeddings.
    state: ProxyState,
}

/// The longest answer read for skill calls; a longer one passes untouched.
const MAX_SKILL_ANSWER_BYTES: usize = 8 << 20;

/// Legacy `handleToolCallExecution` on a successful non-streaming answer:
/// the calls of skills the key sees run and their results join the answer
/// (after the answer guardrails, which the legacy ran afterwards).
async fn run_skill_calls(
    response: Response,
    slot: &std::sync::Mutex<Option<SkillCalls>>,
) -> Response {
    let Some(calls) = slot.lock().ok().and_then(|mut slot| slot.take()) else {
        return response;
    };
    let json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim_start().starts_with("application/json"));
    if response.status() != StatusCode::OK || !json {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let mut stream = body.into_data_stream();
    let mut buffered = Vec::new();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
        };
        buffered.extend_from_slice(&chunk);
        if buffered.len() > MAX_SKILL_ANSWER_BYTES {
            let head = futures_util::stream::once(std::future::ready(Ok::<_, axum::Error>(
                Bytes::from(buffered),
            )));
            return Response::from_parts(parts, Body::from_stream(head.chain(stream)));
        }
    }
    let Ok(mut answer) = serde_json::from_slice::<serde_json::Value>(&buffered) else {
        return Response::from_parts(parts, Body::from(buffered));
    };
    if !calls
        .control
        .run_skill_calls(
            &mut answer,
            calls.provider,
            (&calls.api_key_id, &calls.session_id),
            calls.memory_tools,
            Some(&calls.identity),
            Some(&calls.state),
        )
        .await
    {
        return Response::from_parts(parts, Body::from(buffered));
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    let body = serde_json::to_vec(&answer).unwrap_or(buffered);
    Response::from_parts(parts, Body::from(body))
}

/// The longest answer copied for memory extraction.
const MAX_MEMORY_ANSWER_BYTES: usize = 8 << 20;

/// Legacy `runMemoryExtractionGate` on a successful answer: once the answer
/// has been read, the facts of the request and of the answer text are
/// stored. The client gets the same bytes; an answer over the copy limit
/// (or cut by an error) only gives the request's facts.
fn tap_memory_extraction(
    response: Response,
    slot: &std::sync::Mutex<Option<control_plane::memories::ExtractionWrite>>,
) -> Response {
    let Some(write) = slot.lock().ok().and_then(|mut slot| slot.take()) else {
        return response;
    };
    if response.status() != StatusCode::OK {
        return response;
    }
    let media = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|media| media.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let stream = media == "text/event-stream";
    if !stream && media != "application/json" {
        return response;
    }
    let (parts, body) = response.into_parts();
    let copy = std::sync::Arc::new(std::sync::Mutex::new(Some(Vec::new())));
    let tee = copy.clone();
    let passthrough = body.into_data_stream().map(move |chunk| {
        if let Ok(mut buffered) = tee.lock() {
            match (&chunk, buffered.as_mut()) {
                (Ok(bytes), Some(buffer))
                    if buffer.len() + bytes.len() <= MAX_MEMORY_ANSWER_BYTES =>
                {
                    buffer.extend_from_slice(bytes);
                }
                _ => *buffered = None,
            }
        }
        chunk
    });
    let finish = futures_util::stream::once(async move {
        let bytes = copy.lock().ok().and_then(|mut buffered| buffered.take());
        let text = match bytes {
            Some(bytes) if stream => memory::stream_response_text(&bytes),
            Some(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
                .map(|value| memory::response_text(&value))
                .unwrap_or_default(),
            None => String::new(),
        };
        write.finish(text);
        None::<Result<axum::body::Bytes, axum::Error>>
    })
    .filter_map(std::future::ready);
    Response::from_parts(parts, Body::from_stream(passthrough.chain(finish)))
}

/// A cache hit (legacy `checkSemanticCache`): the stored answer with
/// `X-OmniRoute-Cache: HIT`, its synthetic latency and the saved tokens.
/// A streaming request gets the stored completion replayed as SSE (legacy
/// `synthesizeOpenAiSseFromJson`); `None` when it cannot be.
fn cached_hit_response(
    entry: control_plane::response_cache_store::Entry,
    stream: bool,
) -> Option<Response> {
    let (body, content_type) = if stream {
        let sse = response_cache::synthesize_openai_sse(std::str::from_utf8(&entry.body).ok()?);
        if sse.is_empty() {
            return None;
        }
        (Body::from(sse), "text/event-stream")
    } else {
        (Body::from(entry.body), "application/json")
    };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert("x-omniroute-cache", HeaderValue::from_static("HIT"));
    headers.insert(
        "x-omniroute-cache-latency",
        HeaderValue::from_static("synthetic"),
    );
    if let Ok(saved) = HeaderValue::from_str(&entry.tokens_saved.to_string()) {
        headers.insert("x-omniroute-savings-tokens", saved);
    }
    Some(response)
}

/// The most SSE text a streamed answer is buffered for the cache.
const MAX_CACHED_STREAM_BYTES: usize = 1024 * 1024;

/// Pass a chat stream through unchanged while keeping a copy; once it ends
/// cleanly, the folded completion is stored like a non-streaming answer. An
/// error, an overflow or a client that leaves early stores nothing.
fn tee_cached_stream(
    parts: axum::http::response::Parts,
    body: Body,
    write: CacheWrite,
) -> Response {
    let copy = std::sync::Arc::new(std::sync::Mutex::new(Some(Vec::new())));
    let tee = copy.clone();
    let passthrough = body.into_data_stream().map(move |chunk| {
        if let Ok(mut buffered) = tee.lock() {
            match (&chunk, buffered.as_mut()) {
                (Ok(bytes), Some(buffer))
                    if buffer.len() + bytes.len() <= MAX_CACHED_STREAM_BYTES =>
                {
                    buffer.extend_from_slice(bytes);
                }
                _ => *buffered = None,
            }
        }
        chunk
    });
    let finish = futures_util::stream::once(async move {
        let bytes = copy.lock().ok().and_then(|mut buffered| buffered.take());
        if let Some(value) = bytes.and_then(|bytes| response_cache::fold_chat_sse(&bytes)) {
            if !response_cache::is_truncated_completion(&value) {
                if let Ok(body) = serde_json::to_vec(&value) {
                    if body.len() <= control_plane::response_cache_store::MAX_RESPONSE_BYTES {
                        let saved = control_plane::response_cache_store::tokens_saved(&value);
                        write
                            .control
                            .store_response(&write.key, &write.model, body.into(), saved)
                            .await;
                    }
                }
            }
        }
        None::<Result<axum::body::Bytes, axum::Error>>
    })
    .filter_map(std::future::ready);
    Response::from_parts(parts, Body::from_stream(passthrough.chain(finish)))
}

/// Store a successful JSON answer the request arranged to cache, unless it
/// was cut short or is larger than the cache takes; the client gets the same
/// bytes either way.
async fn store_cached_response(
    response: Response,
    slot: &std::sync::Mutex<Option<CacheWrite>>,
) -> Response {
    let Some(write) = slot.lock().ok().and_then(|mut slot| slot.take()) else {
        return response;
    };
    // Owned, so no borrow of the (not `Sync`) response lives across an await.
    let media = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|media| media.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if response.status() != StatusCode::OK {
        return response;
    }
    if write.stream {
        if media != "text/event-stream" {
            return response;
        }
        let (parts, body) = response.into_parts();
        return tee_cached_stream(parts, body, write);
    }
    if media != "application/json" {
        return response;
    }
    let (parts, body) = response.into_parts();
    let mut stream = body.into_data_stream();
    let mut buffered = Vec::new();
    while let Some(chunk) = stream.next().await {
        let passthrough = match chunk {
            Ok(chunk) => {
                buffered.extend_from_slice(&chunk);
                if buffered.len() <= control_plane::response_cache_store::MAX_RESPONSE_BYTES {
                    continue;
                }
                None
            }
            Err(error) => Some(error),
        };
        let prefix = futures_util::stream::once(std::future::ready(Ok::<_, axum::Error>(
            axum::body::Bytes::from(std::mem::take(&mut buffered)),
        )));
        let rest = match passthrough {
            None => Body::from_stream(prefix.chain(stream)),
            Some(error) => Body::from_stream(
                prefix.chain(futures_util::stream::once(std::future::ready(Err(error)))),
            ),
        };
        return Response::from_parts(parts, rest);
    }
    let bytes = axum::body::Bytes::from(buffered);
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
        if !response_cache::is_truncated_completion(&value) {
            let saved = control_plane::response_cache_store::tokens_saved(&value);
            let body = bytes.clone();
            tokio::spawn(async move {
                write
                    .control
                    .store_response(&write.key, &write.model, body, saved)
                    .await;
            });
        }
    }
    Response::from_parts(parts, Body::from(bytes))
}

/// The 400 a guardrail block answers with (legacy `errorResponse` /
/// `createErrorResult`; the content filter carries `content_policy_violation`).
fn guardrail_block_response(blocked: &guardrails::Blocked) -> Response {
    let classification = if blocked.guardrail == guardrails::CONTENT_FILTER {
        public_error::Classification {
            error_type: Some("invalid_request_error"),
            code: Some("content_policy_violation"),
            ..Default::default()
        }
    } else {
        public_error::Classification::default()
    };
    (
        StatusCode::BAD_REQUEST,
        Json(public_error::build_error_body(
            400,
            blocked.message,
            None,
            &classification,
        )),
    )
        .into_response()
}

/// Store a request's guardrail events off the request path.
fn record_guardrail_events(
    control: Option<&control_plane::ControlPlane>,
    events: Vec<guardrails::Event>,
    key_id: Option<&str>,
) {
    if let Some(control) = control {
        control.record_guardrail_events(events, key_id.map(str::to_owned), None);
    }
}

async fn proxy_attempts(
    state: ProxyState,
    request: Request,
    protocol: ProviderProtocol,
    gemini: Option<(String, bool)>,
    pending_log: std::sync::Arc<std::sync::Mutex<Option<request_log::Pending>>>,
    answer_hooks: std::sync::Arc<AnswerHooks>,
    response_headers: std::sync::Arc<std::sync::Mutex<HeaderMap>>,
) -> Response {
    let request_started = std::time::Instant::now();
    let original_headers = request.headers().clone();
    // A server-owned tool loop follow-up leg (`request_tool_loop`).
    let follow_up = request
        .extensions()
        .get::<request_tool_loop::FollowUpLeg>()
        .cloned();
    let responses_compact = request
        .extensions()
        .get::<codex_request::CompactResponses>()
        .is_some();
    let claude_code_client = openai_content::is_claude_code_client(
        original_headers
            .get(header::USER_AGENT)
            .and_then(|value| value.to_str().ok()),
    );
    let cache_policy = openai_content::CachePolicy {
        mode: match &state.control_plane {
            Some(control) => control.cache_control_mode().await,
            None => openai_content::CacheControlMode::Auto,
        },
        claude_code_client,
    };
    let signature_cache_mode = match &state.control_plane {
        Some(control) => control.signature_cache_mode().await,
        None => antigravity_translation::SignatureCacheMode::default(),
    };
    let model_lockout_policy = match &state.control_plane {
        Some(control) => control.model_lockout_policy().await,
        None => availability::ModelLockoutPolicy::default(),
    };
    let codex_service_tier = match &state.control_plane {
        Some(control) => control.codex_service_tier().await,
        None => codex_request::CodexServiceTier::default(),
    };
    let claude_fast_mode = match &state.control_plane {
        Some(control) => control.claude_fast_mode().await,
        None => global_settings::ClaudeFastMode::default(),
    };
    let wait_for_cooldown = match &state.control_plane {
        Some(control) => control.wait_for_cooldown().await,
        None => cooldown_retry::WaitForCooldown::default(),
    };
    let combo_cooldown_wait = match &state.control_plane {
        Some(control) => control.combo_cooldown_wait().await,
        None => cooldown_retry::ComboCooldownWait::default(),
    };
    let provider_cooldown = match &state.control_plane {
        Some(control) => control.provider_cooldown().await,
        None => provider_cooldown::ProviderCooldown::default(),
    };
    let stream_recovery = match &state.control_plane {
        Some(control) => control.stream_recovery().await,
        None => stream_recovery::StreamRecovery::default(),
    };
    let combo_sticky_limit = match &state.control_plane {
        Some(control) => control.combo_sticky_limit().await,
        // Static route configuration keeps its per-request rotation.
        None => 1,
    };
    let prompt_cache_affinity = match &state.control_plane {
        Some(control) => control.prompt_cache_affinity().await,
        None => false,
    };
    let session_stickiness_enabled = match &state.control_plane {
        Some(control) => control.session_stickiness().await,
        None => false,
    };
    let (selected_product, product_candidate, product_access) = if state.product_client_keys {
        match authenticate_product_request(&state, request.headers(), protocol).await {
            Ok((access, index, candidate)) => (index, Some(candidate), Some(access)),
            Err(response) => return *response,
        }
    } else {
        (0, None, None)
    };
    let control_clients = if product_access.is_none() {
        match &state.control_plane {
            Some(control) => match control.client_policies().await {
                Ok(policies) => policies,
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Client key policy unavailable",
                    )
                }
            },
            None => None,
        }
    } else {
        None
    };
    let clients = product_access.as_ref().map_or_else(
        || control_clients.as_deref().unwrap_or(state.clients.as_ref()),
        |access| &access.policies,
    );
    // A batch line runs as the key that created the batch (an in-process
    // extension no HTTP client can set); everything else presents its key.
    let batch_owner = request
        .extensions()
        .get::<control_plane::batches_api::BatchPrincipal>()
        .map(|principal| principal.0.clone());
    let authenticated = match &batch_owner {
        Some(owner) => clients.by_owner(owner),
        None => clients.authenticate(request.headers(), protocol),
    };
    let Some(policy) = authenticated else {
        return error(StatusCode::UNAUTHORIZED, "Invalid API key");
    };
    let live_provider = match &state.control_plane {
        Some(control) => control.current().await,
        None => None,
    };
    let payload_rules = match &state.control_plane {
        Some(control) => Some(control.payload_rules().await),
        None => None,
    };
    let connection_changed = match (&state.product_connection, &state.product_combo) {
        (Some(connection), None) => !connection.unchanged().await,
        _ => false,
    };
    if connection_changed {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Product connection changed or is unavailable; restart required",
        );
    }
    if let Some(combo) = &state.product_combo {
        if !combo.unchanged().await {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Product combo changed or is unavailable; restart required",
            );
        }
    }
    let category = match protocol {
        ProviderProtocol::OpenAiEmbeddings => "embeddings",
        ProviderProtocol::OpenAiImages | ProviderProtocol::OpenAiImageEdits => "images",
        ProviderProtocol::OpenAiTranscriptions => "audio",
        ProviderProtocol::OpenAiSpeech | ProviderProtocol::OpenAiTranslations => "audio",
        ProviderProtocol::OpenAiModerations => "moderations",
        ProviderProtocol::CohereRerank => "rerank",
        _ => "chat",
    };
    // Legacy validateKeyScheduleAndUsage: a key's daily or weekly spend
    // limit is checked right after its status and schedule.
    let spend_limits = policy.spend_limits();
    if spend_limits.enabled() {
        let now_ms = unix_time_ms();
        let exceeded = match (policy.identity(), &state.control_plane) {
            (Some(identity), Some(control)) => {
                control
                    .key_spend_exceeded(identity, spend_limits, now_ms)
                    .await
            }
            _ => Err("client key spend windows unavailable"),
        };
        match exceeded {
            Ok(None) => {}
            Ok(Some(exceeded)) => {
                return spend_windows::rejection(
                    &exceeded,
                    spend_windows::anthropic_messages_request(
                        request.headers(),
                        request.uri().path(),
                    ),
                    now_ms,
                )
            }
            Err(reason) => {
                // Legacy blocks the request when the check fails.
                eprintln!("client key spend window check failed: {reason}");
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "API key usage limit unavailable",
                );
            }
        }
    }
    if !policy.endpoint_allowed(category) {
        return error(StatusCode::FORBIDDEN, "Endpoint category is not allowed");
    }
    let anthropic_headers = if protocol == ProviderProtocol::Anthropic {
        let mut version = request.headers().get_all("anthropic-version").iter();
        let version_value = version
            .next()
            .cloned()
            .unwrap_or_else(|| HeaderValue::from_static("2023-06-01"));
        let mut beta = request.headers().get_all("anthropic-beta").iter();
        let beta_value = beta.next().cloned();
        if version.next().is_some()
            || beta.next().is_some()
            || version_value.is_empty()
            || version_value.len() > 128
            || beta_value
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > 512)
        {
            return error(StatusCode::BAD_REQUEST, "Invalid provider protocol headers");
        }
        Some((version_value, beta_value))
    } else {
        None
    };
    let permit = match state.permits.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => return error(StatusCode::TOO_MANY_REQUESTS, "Proxy is at capacity"),
    };
    // A modality bridge sub-call runs inside its parent request, which
    // already holds the client's concurrency permit.
    let client_permit = if request
        .extensions()
        .get::<modality_bridge_host::BridgeCall>()
        .is_some()
    {
        None
    } else {
        match policy.try_acquire() {
            Ok(permit) => permit,
            Err(()) => return error(StatusCode::TOO_MANY_REQUESTS, "Client is at capacity"),
        }
    };
    // A route refusal the legacy handler makes after the key policy.
    if let Some(DeferredRouteRefusal(message)) = request.extensions().get::<DeferredRouteRefusal>()
    {
        return legacy_error_response(StatusCode::BAD_REQUEST, message);
    }
    let accept = request.headers().get(header::ACCEPT).cloned();
    let codex_client_version = codex_request::client_version_from_headers(request.headers());
    let codex_edit = request.extensions().get::<codex_images::Edit>().cloned();
    let configured_body_limit = match &state.control_plane {
        Some(control) => control.max_body_size_bytes().await,
        None => None,
    };
    let body_limit = body_limits::request_body_limit(request.uri().path(), configured_body_limit);
    let body = match to_bytes(request.into_body(), body_limit).await {
        Ok(body) => body,
        Err(_) => return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large"),
    };
    let mut parsed: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid JSON request"),
    };
    // Legacy handleResponsesPost(request, true): compaction never streams.
    if responses_compact {
        if let Some(object) = parsed.as_object_mut() {
            object.insert("stream".to_owned(), serde_json::Value::Bool(false));
        }
    }
    // Legacy internalUsageCommand: `@@om-usage` as the last user text is
    // answered locally with the key's provider quota, never upstream.
    if matches!(
        protocol,
        ProviderProtocol::OpenAi | ProviderProtocol::Anthropic | ProviderProtocol::OpenAiResponses
    ) && usage_command::is_usage_command(&parsed)
    {
        let now = i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        )
        .unwrap_or_default();
        let text = if !policy.has_scope(usage_command::USAGE_COMMAND_SCOPE) {
            usage_command::USAGE_COMMAND_DISABLED_MESSAGE.to_owned()
        } else {
            match (&state.control_plane, policy.identity()) {
                (Some(control), Some(identity)) => {
                    let accounts = match control.tenant_quota_accounts(&identity.tenant_id).await {
                        Ok(accounts) => accounts,
                        Err(_) => {
                            return error(
                                StatusCode::SERVICE_UNAVAILABLE,
                                "Provider quota unavailable",
                            )
                        }
                    };
                    let allowed = policy.allowed_provider_ids();
                    let accounts: Vec<_> = accounts
                        .into_iter()
                        .filter(|(id, _, _)| allowed.is_empty() || allowed.contains(id))
                        .collect();
                    usage_command::usage_text(
                        &accounts,
                        control.quota_threshold_percent().await,
                        now,
                    )
                }
                _ => usage_command::usage_text(&[], 2.0, now),
            }
        };
        return usage_command::local_text_response(
            protocol == ProviderProtocol::Anthropic,
            &parsed,
            &text,
            now,
        );
    }
    // Legacy chat handler: a Responses continuation needs the stored
    // conversation, which only the legacy call-log artifacts keep.
    let previous_response_id_mode = match &state.control_plane {
        Some(control) => control.previous_response_id_mode().await,
        None => responses_state::PreviousResponseIdMode::default(),
    };
    // Legacy guardrail registry pre-call (runPreCallHooks): the guardrails
    // the plan and the caller leave on run in order; a credential masked by
    // CredentialMaskerGuardrail never reaches the upstream.
    let credential_redaction = credential_masker::enabled(match &state.control_plane {
        Some(control) => control.credential_redaction().await,
        None => false,
    });
    let guardrail_settings = match &state.control_plane {
        Some(control) => control.guardrail_settings().await,
        None => guardrails::GuardrailSettings::default(),
    };
    let guardrail_key_id = policy.identity().map(|identity| identity.id.to_string());
    let guardrail_recorder = state.control_plane.clone();
    let guardrail_context = guardrails::Context::new(
        &guardrail_settings,
        guardrail_key_id.as_deref(),
        policy.key_groups(),
        &parsed,
        &original_headers,
        credential_redaction,
    );
    // Legacy createInjectionGuard on the chat, completions and Responses
    // routes: evaluated before the registry, never opted out by the caller.
    if matches!(
        protocol,
        ProviderProtocol::OpenAi | ProviderProtocol::OpenAiResponses
    ) {
        let decision = guardrail_filters::evaluate_injection(
            &parsed,
            guardrail_settings.injection_guard_mode(),
            guardrail_filters::block_threshold(),
        );
        if decision.blocked {
            return injection_blocked_response(decision.detections.len());
        }
    }
    // The media bridges (legacy priorities 5 to 7) call models, so they run
    // here, before the synchronous pre-call guardrails.
    let bridged = if matches!(
        protocol,
        ProviderProtocol::OpenAi | ProviderProtocol::Anthropic | ProviderProtocol::OpenAiResponses
    ) {
        modality_bridge_host::run_bridges(&state, policy, &guardrail_context, &mut parsed).await
    } else {
        modality_bridge_host::Bridged::default()
    };
    // Legacy x-omniroute-modality-bridge: the describe passes of the request.
    if let (Some(value), Ok(mut headers)) = (
        bridged
            .header
            .as_deref()
            .and_then(|value| HeaderValue::from_str(value).ok()),
        response_headers.lock(),
    ) {
        headers.insert("x-omniroute-modality-bridge", value);
    }
    let pre_guardrails = guardrails::check_request(&mut parsed, &guardrail_context);
    // Legacy streaming pipeline: with PII_RESPONSE_SANITIZATION every
    // streamed answer passes the PII stream masker.
    let pii_stream_mode = guardrail_settings
        .pii_response_sanitization()
        .then(|| guardrail_settings.pii_response_mode());
    let body_redacted = pre_guardrails.modified || bridged.modified;
    record_guardrail_events(
        guardrail_recorder.as_ref(),
        pre_guardrails.events,
        guardrail_key_id.as_deref(),
    );
    if let Some(blocked) = &pre_guardrails.blocked {
        return guardrail_block_response(blocked);
    }
    if previous_response_id_mode
        .rejects_continuation(protocol == ProviderProtocol::OpenAiResponses, &parsed)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(responses_state::not_found_body()),
        )
            .into_response();
    }
    // Legacy claudeClassifierCompat: Claude Code's auto-mode security
    // classifier gets a synthetic ALLOW answer without calling the upstream.
    let classifier_mode = match &state.control_plane {
        Some(control) => control.claude_classifier_compat().await,
        None => claude_classifier_compat::ClaudeClassifierCompatMode::default(),
    };
    if claude_classifier_compat::should_default_allow(
        classifier_mode,
        protocol == ProviderProtocol::Anthropic,
        &parsed,
    ) {
        let Ok(id) = request_uuid_v4() else {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Request identity unavailable",
            );
        };
        let message = claude_classifier_compat::default_allow_message(
            &id.replace('-', ""),
            parsed.get("model").and_then(serde_json::Value::as_str),
            claude_classifier_compat::severity_format(&parsed),
        );
        let mut response = (StatusCode::OK, Json(message)).into_response();
        response
            .headers_mut()
            .insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        return response;
    }
    // A no-thinking alias resolves to the real model with reasoning suppressed
    // before routing sees it (legacy chat handler).
    let no_thinking_shape = match protocol {
        ProviderProtocol::Anthropic => Some(no_thinking_alias::ReasoningShape::Messages),
        ProviderProtocol::OpenAi => Some(no_thinking_alias::ReasoningShape::ChatCompletions),
        ProviderProtocol::OpenAiResponses => Some(no_thinking_alias::ReasoningShape::Responses),
        _ => None,
    };
    if let Some(shape) = no_thinking_shape {
        if let Some(id) = parsed
            .get("model")
            .and_then(serde_json::Value::as_str)
            .filter(|id| id.starts_with(no_thinking_alias::NO_THINKING_PREFIX))
        {
            let enabled = match &state.control_plane {
                Some(control) => {
                    control
                        .feature_enabled(control_plane::feature_flags::NO_THINKING)
                        .await
                }
                None => CatalogFlags::read(&global_settings::Snapshot::default()).no_thinking,
            };
            if !enabled {
                return model_not_found(id);
            }
            if policy.model_blocked(id) {
                return error(StatusCode::FORBIDDEN, "Model is not allowed");
            }
            no_thinking_alias::apply_no_thinking_alias(&mut parsed, shape);
        }
    }
    let mut cc_alias_target = None;
    if let (Some(control), Some(id)) = (
        &state.control_plane,
        parsed
            .get("model")
            .and_then(serde_json::Value::as_str)
            .filter(|id| id.starts_with("claude/") && id["claude/".len()..].contains('/')),
    ) {
        match control.cc_catalog_target(policy, id).await {
            Ok(Some(_)) if policy.model_blocked(id) => {
                return error(StatusCode::FORBIDDEN, "Model is not allowed")
            }
            Ok(Some(real)) => {
                parsed["model"] = serde_json::Value::String(real.clone());
                cc_alias_target = Some(real);
            }
            Ok(None) => {}
            Err(_) => return error(StatusCode::SERVICE_UNAVAILABLE, "Model catalog unavailable"),
        }
    }
    // The operator's custom system prompt (legacy chatCore) on chat-like requests.
    if matches!(
        protocol,
        ProviderProtocol::OpenAi | ProviderProtocol::Anthropic | ProviderProtocol::OpenAiResponses
    ) {
        let prompt = match &state.control_plane {
            Some(control) => control.custom_system_prompt().await,
            None => None,
        };
        if let Some(prompt) = prompt {
            global_settings::inject_custom_system_prompt(&mut parsed, &prompt);
        }
    }
    let product_usage_accounting = state
        .product_connection
        .as_ref()
        .is_some_and(|c| c.usage_accounting_enabled());
    let native_usage_identity = policy
        .identity()
        .filter(|identity| {
            identity.usage_quota.is_some()
                || state.native_usage_reporting
                // Spend windows read the ledger, so their keys always record it.
                || policy.spend_limits().enabled()
        })
        .cloned();
    let native_usage_attribution = if native_usage_identity.is_some() {
        match usage_attribution(&original_headers, &parsed) {
            Ok(attribution) => attribution,
            Err(()) => return error(StatusCode::BAD_REQUEST, "Invalid usage attribution"),
        }
    } else {
        native_usage::UsageAttribution::default()
    };
    let usage_accounting = product_usage_accounting || native_usage_identity.is_some();
    // Unit-priced protocols under native accounting: rerank search units and
    // the legacy media costs (calculateModalCost: images, speech characters;
    // transcriptions and translations were never priced, so their seconds are
    // recorded at a zero price).
    let native_unit_kind = match protocol {
        ProviderProtocol::CohereRerank => Some(native_usage::UsageKind::Rerank),
        ProviderProtocol::OpenAiImages | ProviderProtocol::OpenAiImageEdits => {
            Some(native_usage::UsageKind::Image)
        }
        ProviderProtocol::OpenAiSpeech => Some(native_usage::UsageKind::Speech),
        ProviderProtocol::OpenAiTranscriptions | ProviderProtocol::OpenAiTranslations => {
            Some(native_usage::UsageKind::Transcription)
        }
        _ => None,
    }
    .filter(|_| native_usage_identity.is_some() && !product_usage_accounting);
    if product_usage_accounting && !state.product_client_keys {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Usage accounting requires product client keys",
        );
    }
    let accounting_stream = match protocol {
        ProviderProtocol::OpenAi
        | ProviderProtocol::OpenAiResponses
        | ProviderProtocol::Anthropic => {
            parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true)
        }
        ProviderProtocol::Gemini => gemini.as_ref().is_some_and(|(_, stream)| *stream),
        ProviderProtocol::Antigravity => true,
        _ => false,
    };
    let usage_protocol_supported = matches!(
        protocol,
        ProviderProtocol::OpenAi
            | ProviderProtocol::OpenAiResponses
            | ProviderProtocol::OpenAiEmbeddings
            | ProviderProtocol::Anthropic
            | ProviderProtocol::Gemini
            | ProviderProtocol::Antigravity
    ) || native_unit_kind.is_some();
    if usage_accounting
        && (!usage_protocol_supported
            || (protocol == ProviderProtocol::OpenAi
                && (!matches!(
                    parsed.get("stream"),
                    None | Some(serde_json::Value::Bool(_))
                ) || (accounting_stream
                    && parsed
                        .pointer("/stream_options/include_usage")
                        .and_then(serde_json::Value::as_bool)
                        != Some(true))))
            || (protocol == ProviderProtocol::OpenAiResponses
                && !matches!(
                    parsed.get("stream"),
                    None | Some(serde_json::Value::Bool(_))
                ))
            || (protocol == ProviderProtocol::OpenAiEmbeddings && parsed.get("stream").is_some())
            || (protocol == ProviderProtocol::Anthropic
                && !matches!(
                    parsed.get("stream"),
                    None | Some(serde_json::Value::Bool(_))
                ))
            // Native accounting prices a non-default tier like the legacy
            // router; product accounting stays on the default tier.
            || (product_usage_accounting
                && parsed
                    .get("service_tier")
                    .is_some_and(|v| !v.is_null() && v.as_str() != Some("default"))))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "Usage accounting requires a supported protocol with verifiable terminal usage, all on the default tier",
        );
    }
    let model = gemini.as_ref().map(|(model, _)| model.clone()).or_else(|| {
        parsed
            .get("model")
            .and_then(|model| model.as_str())
            .filter(|model| !model.is_empty())
            .map(str::to_owned)
    });
    if protocol == ProviderProtocol::Gemini
        && (!parsed.is_object() || parsed.get("model").is_some())
    {
        return error(StatusCode::BAD_REQUEST, "Invalid Gemini request body");
    }
    let Some(model) = model else {
        return error(StatusCode::BAD_REQUEST, "A model is required");
    };
    let product_target = if let Some(combo) = &state.product_combo {
        if model != combo.name() {
            return error(StatusCode::NOT_FOUND, "Unknown product combo");
        }
        None
    } else if state.product_client_keys {
        let Some(primary) = &state.product_connection else {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Product policy unavailable",
            );
        };
        let connection = if selected_product == 0 {
            primary
        } else {
            &state.product_fallbacks[selected_product - 1].connection
        };
        match connection.direct_model(&model).await {
            Ok(Some(target)) => Some(target),
            Ok(None) => {
                return error(
                    StatusCode::FORBIDDEN,
                    "Model does not select the configured product provider or uses an unsupported route",
                )
            }
            Err(_) => {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Product routing policy unavailable",
                )
            }
        }
    } else {
        None
    };
    let direct_product_model = product_target.is_some();
    let control_routes = if state.product_combo.is_none() && !state.product_client_keys {
        match &state.control_plane {
            Some(control) => match control.routes().await {
                Ok(routes) => routes,
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Combo routing policy unavailable",
                    )
                }
            },
            None => None,
        }
    } else {
        None
    };
    let control_routes_authoritative = control_routes.is_some();
    // Resolve the historical combo/name spelling to the durable combo ID before
    // affinity, relay, quota and accounting use it. Keep the original for policy checks.
    let has_route = |name: &str| {
        control_routes.as_ref().is_some_and(|routes| {
            routes
                .get(name)
                .is_some_and(|route| policy.tenant_allowed(&route.tenant_id))
        }) || state
            .routes
            .get(name)
            .is_some_and(|route| policy.tenant_allowed(&route.tenant_id))
    };
    let (model, effort_resolved) = match &state.control_plane {
        Some(control)
            if no_thinking_shape.is_some()
                && !state.product_client_keys
                && state.product_combo.is_none() =>
        {
            match control
                .resolve_catalog_effort(policy, &model, protocol, &mut parsed, has_route)
                .await
            {
                Ok(Some(base)) => (base, true),
                Ok(None) => (model, false),
                Err("provider route forbidden") => {
                    return error(StatusCode::FORBIDDEN, "Model is not allowed")
                }
                Err(_) => {
                    return error(StatusCode::SERVICE_UNAVAILABLE, "Model catalog unavailable")
                }
            }
        }
        _ => (model, false),
    };
    let requested_model = model.clone();
    // Legacy stripModelPrefix: a `provider/model` request no combo claims
    // drops its prefix (unless it names a custom compatible connection) and
    // the rest resolves as a bare name below, through the aliases and the
    // provider inference. The legacy key gate checks the name as sent; the
    // native gates below then also check the bare name and its target.
    let stripped = match &state.control_plane {
        Some(control)
            if state.product_combo.is_none()
                && !state.product_client_keys
                && !has_route(&model)
                && !control_plane::quota_share::is_quota_model(&model)
                && !matches!(model.strip_prefix("combo/"), Some(name) if has_route(name)) =>
        {
            match control
                .strip_model_prefix(
                    policy
                        .identity()
                        .map_or("red", |identity| identity.tenant_id.as_ref()),
                    &model,
                )
                .await
            {
                Ok(stripped) => stripped,
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Model prefix stripping unavailable",
                    )
                }
            }
        }
        _ => None,
    };
    let prefix_stripped = stripped.is_some();
    let (model, requested_model) = match stripped {
        Some(bare) => {
            if !policy.target_allowed(&model) {
                return error(StatusCode::FORBIDDEN, "Model is not allowed");
            }
            (bare.clone(), bare)
        }
        None => (model, requested_model),
    };
    let alias_route =
        if !has_route(&model) && state.product_combo.is_none() && !state.product_client_keys {
            match &state.control_plane {
                Some(control) => match control.model_aliases_snapshot().await {
                    Ok(aliases) => aliases
                        .resolve_route(
                            policy
                                .identity()
                                .map_or("red", |identity| identity.tenant_id.as_ref()),
                            &model,
                        )
                        .map(|found| (found.id.to_owned(), found.by_pattern)),
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Model alias routing unavailable",
                        )
                    }
                },
                None => None,
            }
        } else {
            None
        };
    let alias_was_resolved = alias_route.is_some();
    // A glob alias answers under the requested name, not its pattern.
    let alias_by_pattern = alias_route
        .as_ref()
        .is_some_and(|(_, by_pattern)| *by_pattern);
    let model = if let Some((alias, _)) = alias_route {
        alias
    } else if !has_route(&model) {
        model
            .strip_prefix("combo/")
            .filter(|name| has_route(name))
            .map(str::to_owned)
            .unwrap_or(model)
    } else {
        model
    };
    // Legacy validateQuotaAccess: a quota-exclusive key reaches only its
    // pools' `qtSd/` models, resolved here from the pools, and a `qtSd/`
    // model needs such a key.
    let quota_route = match (&state.control_plane, policy.identity()) {
        (Some(control), Some(identity))
            if state.product_combo.is_none() && !state.product_client_keys =>
        {
            match control.quota_access(&identity.id, &requested_model).await {
                Ok(control_plane::quota_share::QuotaAccess::Standard) => None,
                Ok(control_plane::quota_share::QuotaAccess::Refused { message, code }) => {
                    return quota_access_error(message, code);
                }
                Ok(control_plane::quota_share::QuotaAccess::Exclusive) => match control
                    .quota_share_route(
                        identity.tenant_id.as_ref(),
                        &requested_model,
                        protocol,
                        policy,
                    )
                    .await
                {
                    Ok(route) => route,
                    Err("provider route forbidden") => {
                        return error(StatusCode::FORBIDDEN, "Provider route is not allowed");
                    }
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Quota share route unavailable",
                        )
                    }
                },
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "API key quota policy unavailable",
                    )
                }
            }
        }
        _ => None,
    };
    let configured_route = control_routes
        .as_ref()
        .and_then(|routes| routes.get(&model))
        .or_else(|| state.routes.get(&model))
        .filter(|route| policy.tenant_allowed(&route.tenant_id));
    // Legacy media combos (`executeSpeechCombo`, `executeImageCombo`, the
    // edit combo and the audio upload `handleComboChat` fan-out): a combo
    // named by a media request serves it through its targets whatever the
    // combo's own protocol, each target resolved like a `provider/model`
    // request for the media protocol and tried in order, skipping the targets
    // that cannot serve it; none left is the legacy `no usable targets` 400.
    // Moderations have no combos in the legacy.
    let media_combo_route = match (&state.control_plane, configured_route) {
        (Some(control), Some(combo))
            if combo.protocol != protocol
                && !combo.provider_direct
                && matches!(
                    protocol,
                    ProviderProtocol::OpenAiImages
                        | ProviderProtocol::OpenAiImageEdits
                        | ProviderProtocol::OpenAiSpeech
                        | ProviderProtocol::OpenAiTranscriptions
                        | ProviderProtocol::OpenAiTranslations
                ) =>
        {
            let tenant = policy
                .identity()
                .map_or("red", |identity| identity.tenant_id.as_ref());
            let mut targets = Vec::new();
            for target in &combo.targets {
                let Some(provider) = target.provider_name.as_deref() else {
                    continue;
                };
                let requested = format!("{provider}/{}", target.model);
                if let Ok(Some(found)) = control
                    .direct_provider_targets(tenant, &requested, protocol, policy)
                    .await
                {
                    // A target pinned to a connection keeps to it, and each
                    // account keeps its combo target's weight for the weighted
                    // strategies.
                    targets.extend(
                        found
                            .into_iter()
                            .filter(|account| {
                                target.provider_id.is_none()
                                    || account.provider_id == target.provider_id
                            })
                            .map(|mut account| {
                                account.weight = target.weight;
                                account
                            }),
                    );
                }
            }
            if targets.is_empty() {
                return legacy_error_response(
                    StatusCode::BAD_REQUEST,
                    &format!("Combo \"{model}\" has no usable targets"),
                );
            }
            // Still the combo for the key policy (`combo_allowed`), ordered by
            // the combo's own strategy like any combo (the conversational
            // strategies keep the priority order). The combo's counter advances
            // once per media request, so round robin and the sampled
            // strategies move on across requests.
            let mut route = control_plane::direct_model_route(tenant, &model, targets, protocol);
            route.provider_direct = false;
            if !matches!(
                combo.strategy,
                RouteStrategy::ContextRelay | RouteStrategy::Fusion | RouteStrategy::Pipeline
            ) {
                route.strategy = combo.strategy;
                route.auto_weights = combo.auto_weights;
                route.retry = combo.retry;
                route.fallback = combo.fallback;
                route.seed = combo.seed;
                route.cursor = Arc::new(AtomicUsize::new(
                    combo.cursor.fetch_add(1, Ordering::Relaxed),
                ));
            }
            Some(Arc::new(route))
        }
        _ => None,
    };
    let configured_route = media_combo_route.as_ref().or(configured_route);
    // A model alias names its accounts whatever the client asks in (the
    // legacy aliases have no protocol). Its route is compiled for the
    // protocol the alias was saved with, the chat one by default; a
    // conversational client of another protocol takes the same accounts and
    // models, each resolved like a `provider/model` request of that client,
    // so every attempt carries the client's own translation
    // (`client_translation`). The key policy still judges the alias name.
    let client_alias_route = match (&state.control_plane, configured_route) {
        (Some(control), Some(alias))
            if alias.public_model_alias.is_some()
                && control_plane::combo_protocols::retargets(protocol, alias.protocol) =>
        {
            // One resolution per provider and model: an alias pool holds
            // many accounts of one model.
            let mut resolved: Vec<(String, Vec<ModelTarget>)> = Vec::new();
            let mut targets = Vec::new();
            for target in &alias.targets {
                let Some(provider) = target.provider_name.as_deref() else {
                    continue;
                };
                let named = format!("{provider}/{}", target.model);
                let position = match resolved.iter().position(|(name, _)| *name == named) {
                    Some(position) => position,
                    None => {
                        let found = control
                            .alias_provider_targets(
                                &alias.tenant_id,
                                &requested_model,
                                &named,
                                protocol,
                                policy,
                            )
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                        resolved.push((named, found));
                        resolved.len() - 1
                    }
                };
                // The alias keeps its own account order and models.
                targets.extend(
                    resolved[position]
                        .1
                        .iter()
                        .filter(|account| account.provider_id == target.provider_id)
                        .cloned(),
                );
            }
            (!targets.is_empty()).then(|| {
                let mut route =
                    control_plane::direct_model_route(&alias.tenant_id, &model, targets, protocol);
                route.provider_direct = false;
                route.public_model_alias = alias.public_model_alias.clone();
                Arc::new(route)
            })
        }
        _ => None,
    };
    let configured_route = client_alias_route.as_ref().or(configured_route);
    // A combo serves every conversational client, as a legacy combo does: it
    // has no protocol, and each step is translated for the client's format
    // (`handleComboChat`). A native combo keeps the protocol it was saved
    // with and carries one more route per other client protocol, compiled
    // with it (`ModelRoute::client_route`): the same targets in the same
    // order, each with the attempt protocol of that client, on the combo's
    // own rotation state. The key policy still judges the combo name. A
    // client whose every target was left out gets the legacy answer of a
    // combo with no executable target, once the key policy has allowed the
    // combo. A combo of the static route file keeps to its own protocol.
    let mut combo_without_client_targets = false;
    let configured_route = match configured_route {
        Some(combo)
            if combo.public_model_alias.is_none()
                && !combo.provider_direct
                && control_plane::combo_protocols::retargets(protocol, combo.protocol)
                && control_routes
                    .as_ref()
                    .and_then(|routes| routes.get(&model))
                    .is_some_and(|stored| Arc::ptr_eq(stored, combo)) =>
        {
            let route = combo.client_route(protocol);
            combo_without_client_targets = route.is_none();
            route.or(Some(combo))
        }
        route => route,
    };
    // Non-transparent model visibility (legacy `priorityRouting.ts`): only
    // when no combo or alias claimed the request and the policy hides
    // providers. An already resolved provider alias (e.g. GLM) is not a
    // priority request for the base model across unrelated providers.
    let priority_route = match &state.control_plane {
        Some(control)
            if configured_route.is_none()
                && quota_route.is_none()
                && !alias_was_resolved
                && !effort_resolved
                && state.product_combo.is_none()
                && !state.product_client_keys =>
        {
            priority_routed_route(&state, control, policy, &model, protocol, &mut parsed).await
        }
        _ => None,
    };
    let direct_route = if configured_route.is_none()
        && quota_route.is_none()
        && priority_route.is_none()
        && !alias_was_resolved
        && state.product_combo.is_none()
        && !state.product_client_keys
    {
        if !policy.route_allowed(&requested_model) {
            return error(StatusCode::FORBIDDEN, "Model is not allowed");
        }
        match &state.control_plane {
            Some(control) => match control
                .direct_provider_route(
                    policy
                        .identity()
                        .map_or("red", |identity| identity.tenant_id.as_ref()),
                    &requested_model,
                    protocol,
                    policy,
                    prefix_stripped,
                )
                .await
            {
                Ok(route) => route,
                Err("invalid provider model") => {
                    return error(StatusCode::BAD_REQUEST, "Invalid provider model");
                }
                Err("provider route forbidden") => {
                    return error(StatusCode::FORBIDDEN, "Provider route is not allowed");
                }
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Provider route unavailable",
                    )
                }
            },
            None => None,
        }
    } else {
        None
    };
    let route = quota_route
        .as_ref()
        .or(configured_route)
        .or(priority_route.as_ref())
        .or(direct_route.as_ref());
    if !alias_by_pattern
        && route.is_some_and(|route| {
            route
                .public_model_alias
                .as_deref()
                .is_some_and(|name| name != requested_model)
        })
    {
        return error(StatusCode::NOT_FOUND, "Unknown model alias");
    }
    if state.product_combo.is_none()
        && priority_route.is_none()
        && quota_route.is_none()
        && !if route
            .is_some_and(|route| route.public_model_alias.is_some() || route.provider_direct)
        {
            policy.route_allowed(&requested_model)
        } else if route.is_some() {
            policy.combo_allowed(&requested_model)
        } else {
            policy.route_allowed(&model)
        }
    {
        return error(StatusCode::FORBIDDEN, "Model or combo is not allowed");
    }
    if combo_without_client_targets && quota_route.is_none() {
        return legacy_error_response(StatusCode::NOT_FOUND, "Combo has no executable targets");
    }
    if let (Some(control), Some(real)) = (&state.control_plane, cc_alias_target.as_deref()) {
        if route.is_some() && follow_up.is_none() {
            control.count_cc_discovery(policy, Some(real)).await;
        }
    }
    let context_relay_config = route
        .filter(|route| route.strategy == RouteStrategy::ContextRelay)
        .map(|route| &route.context_relay);
    let context_relay_session_id = if context_relay_config.is_some() {
        if state.control_plane.is_none() {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Context relay persistence is unavailable",
            );
        }
        match parse_context_relay_session_id(&original_headers) {
            Ok(session_id) => session_id,
            Err(()) => return error(StatusCode::BAD_REQUEST, "Invalid context relay session id"),
        }
    } else {
        None
    };
    if (route.is_none()
        && (control_routes_authoritative
            || !state.routes.is_empty()
            || (protocol != ProviderProtocol::OpenAi && !direct_product_model)))
        || route.is_some_and(|route| {
            route.protocol != protocol
                && !(protocol == ProviderProtocol::OpenAi
                    && matches!(
                        route.protocol,
                        ProviderProtocol::OpenAiToAnthropic
                            | ProviderProtocol::OpenAiToAntigravity
                            | ProviderProtocol::OpenAiToResponses
                            | ProviderProtocol::OpenAiToGemini
                    ))
        })
    {
        return error(StatusCode::NOT_FOUND, "Unknown model route");
    }
    let provider_id = if route.is_none() {
        live_provider
            .as_ref()
            .and_then(|provider| provider.provider_id.as_deref())
    } else {
        None
    };
    if route.is_none()
        && live_provider
            .as_ref()
            .is_some_and(|provider| !policy.tenant_allowed(&provider.tenant_id))
    {
        return error(StatusCode::NOT_FOUND, "Unknown model route");
    }
    if route.is_none() && !policy.provider_allowed(provider_id) {
        return error(StatusCode::FORBIDDEN, "Provider connection is not allowed");
    }
    if route.is_none()
        && live_provider
            .as_ref()
            .is_some_and(|provider| provider.protocol != protocol)
    {
        return error(
            StatusCode::NOT_FOUND,
            "Provider does not support this protocol",
        );
    }
    let activation = if state.product_combo.is_none() && !state.product_client_keys {
        match &state.control_plane {
            Some(control) => match control.provider_model_overrides().await {
                Ok(snapshot) => Some(snapshot),
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Model activation unavailable",
                    )
                }
            },
            None => None,
        }
    } else {
        None
    };
    if route.is_none()
        && live_provider.as_ref().is_some_and(|provider| {
            provider.provider_name.as_deref().is_some_and(|name| {
                activation
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.is_inactive(&provider.tenant_id, name, &model))
            })
        })
    {
        return error(StatusCode::FORBIDDEN, "Model is inactive");
    }
    if route.is_none() && state.product_combo.is_none() && !state.product_client_keys {
        if let (Some(control), Some(provider)) = (&state.control_plane, live_provider.as_ref()) {
            if let (Some(id), Some(name)) = (
                provider.provider_id.as_deref(),
                provider.provider_name.as_deref(),
            ) {
                match control
                    .provider_permits_model(&provider.tenant_id, name, id, &model)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => return error(StatusCode::FORBIDDEN, "Model is not allowed"),
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Provider route unavailable",
                        )
                    }
                }
            }
        }
    }
    let mut eligible: Vec<_> = route.map_or_else(Vec::new, |route| {
        route
            .targets
            .iter()
            .filter(|target| {
                (if state.product_combo.is_some() {
                    policy.target_allowed(target.product_model.as_deref().unwrap_or(&target.model))
                } else {
                    route.target_allowed(policy, &requested_model, target)
                }) && !target.model_excluded()
                    && policy.provider_allowed(target.provider_id.as_deref())
                    && target.provider_name.as_deref().is_none_or(|provider| {
                        activation.as_ref().is_none_or(|snapshot| {
                            !snapshot.is_inactive(&route.tenant_id, provider, &target.model)
                        })
                    })
            })
            .collect()
    });
    if route.is_none() && !policy.target_allowed(&model) {
        return error(StatusCode::FORBIDDEN, "Model is not allowed");
    }
    if route.is_some() && eligible.is_empty() {
        return error(StatusCode::FORBIDDEN, "No permitted route target");
    }
    if let (Some(route), Some(control)) = (route, state.control_plane.as_ref()) {
        if !route.provider_direct && state.product_combo.is_none() {
            if control
                .filter_local_route_targets(&route.tenant_id, &mut eligible, unix_time_ms())
                .await
                .is_err()
            {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Provider route unavailable",
                );
            }
            if eligible.is_empty() {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Provider route unavailable",
                );
            }
        }
    }
    // A key restricted to public models reaches only published ones (legacy
    // `disableNonPublicModels`); a curated combo granted by name is admitted
    // without judging its targets, as in the legacy combo gate.
    if policy.public_models_only()
        && !route.is_some_and(|route| {
            route.public_model_alias.is_none()
                && !route.provider_direct
                && policy.combo_explicitly_granted(&requested_model)
        })
    {
        let (Some(route), Some(control)) = (route, state.control_plane.as_ref()) else {
            return error(StatusCode::FORBIDDEN, "Model is not allowed");
        };
        let Ok(published) = control.published_models().await else {
            return error(StatusCode::SERVICE_UNAVAILABLE, "Model catalog unavailable");
        };
        eligible.retain(|target| {
            target.provider_name.as_deref().is_some_and(|provider| {
                published.contains(&route.tenant_id, provider, &target.model)
            })
        });
        if eligible.is_empty() {
            return error(StatusCode::FORBIDDEN, "Model is not allowed");
        }
    }
    // Legacy exclusive session leases (`applyExclusiveConnectionLeasePolicy`):
    // a managed key's chat request is claimed once its attempt order is
    // known; every other request skips the accounts other owners lease.
    let mut pending_lease = None;
    if let Some(control) = state
        .control_plane
        .as_ref()
        .filter(|_| state.product_combo.is_none() && !state.product_client_keys)
    {
        let chat_route = matches!(
            protocol,
            ProviderProtocol::OpenAi
                | ProviderProtocol::OpenAiResponses
                | ProviderProtocol::Anthropic
                | ProviderProtocol::Gemini
                | ProviderProtocol::Antigravity
        );
        match control_plane::session_leases::apply_to_targets(
            control,
            policy,
            &original_headers,
            route.map(|route| route.as_ref()),
            chat_route,
            &mut eligible,
        )
        .await
        {
            Ok(pending) => pending_lease = pending,
            Err(refusal) => return *refusal,
        }
    }
    // Legacy exact-match response cache (`checkSemanticCache`): a
    // deterministic request is answered from the cache after every
    // permission check and before quotas, limits and upstreams; a miss
    // arranges the write. The key is per client key and protocol. Streaming
    // is served and stored for chat completions, whose stream folds back into
    // the stored completion.
    let wants_stream = gemini.as_ref().map_or_else(
        || parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true),
        |(_, stream)| *stream,
    );
    let chat_output = (protocol == ProviderProtocol::OpenAi)
        .then(|| translation::chat_output::Options::read(&original_headers));
    if let (Some(control), Some(identity)) = (&state.control_plane, policy.identity()) {
        if !policy.runtime_limits().response_cache_bypass
            // The cache signature has no headers. Never share a folded marker
            // or a reasoning-stripped answer with a default Chat request.
            && !chat_output.is_some_and(|options| options.custom_output(wants_stream))
            && !bridged.video_observed
            && follow_up.is_none()
            // A managed request is not answered before its lease is checked.
            && pending_lease.is_none()
            && (!wants_stream || protocol == ProviderProtocol::OpenAi)
            && response_cache::can_use_exact_cache(&original_headers)
            && response_cache::cacheable_for_read(&parsed, &original_headers)
            && control.response_cache_enabled().await
        {
            let key = format!(
                "{}|{}",
                request_log_protocol(protocol),
                response_cache::signature(&requested_model, &parsed, Some(identity.id.as_ref()))
            );
            if let Some(hit) = control
                .cached_response(&key)
                .await
                .and_then(|entry| cached_hit_response(entry, wants_stream))
            {
                return hit;
            }
            if response_cache::cacheable_for_write(&parsed, &original_headers) {
                if let Ok(mut slot) = answer_hooks.cache.lock() {
                    *slot = Some(CacheWrite {
                        control: control.clone(),
                        key,
                        model: requested_model.clone(),
                        stream: wants_stream,
                    });
                }
            }
        }
    }
    // Legacy injectMemoryAndSkills and runMemoryExtractionGate (chatCore): a
    // client key's memories are retrieved once and injected per target, and
    // facts are extracted once the answer succeeds; `x-omniroute-no-memory`
    // opts out of both.
    let memory_injection = match (&state.control_plane, policy.identity()) {
        (Some(control), Some(identity))
            if matches!(
                protocol,
                ProviderProtocol::OpenAi
                    | ProviderProtocol::Anthropic
                    | ProviderProtocol::OpenAiResponses
            ) && !memory::no_memory_requested(&original_headers) =>
        {
            match control
                .request_memory(&state, identity.id.as_ref(), &parsed)
                .await
            {
                Some(request) => {
                    // Legacy pipelineSessionId: the caller's session, else a
                    // fresh request id.
                    let session_id = original_headers
                        .get("x-omniroute-session-id")
                        .and_then(|value| value.to_str().ok())
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                        .or_else(|| request_uuid_v4().ok());
                    // Legacy videoBridgeObserved: a rendered video
                    // transcript populates no memory.
                    if let (Some(session_id), Ok(mut slot)) = (
                        session_id.filter(|_| !bridged.video_observed),
                        answer_hooks.memory.lock(),
                    ) {
                        *slot = Some(control_plane::memories::ExtractionWrite {
                            control: control.clone(),
                            api_key_id: identity.id.to_string(),
                            session_id,
                            request_text: request.request_text,
                        });
                    }
                    request.injection
                }
                None => None,
            }
        }
        _ => None,
    };
    let mut memory_unrouted_injected = false;
    // Legacy injectMemoryAndSkills (chatCore): with memory on, the memory
    // tools (`memory_save`, `memory_update`, `memory_search`,
    // `memory_delete`) and, with skills on, the skills a client key sees
    // are offered as tools on its non-streaming chat requests and their
    // calls run server-side on the answer (`x-omniroute-no-memory` opts
    // out, as it clears the legacy memory owner); every request's tools are
    // then sorted by name. Responses requests are not offered these tools
    // (the legacy wrote chat-format tools into their body).
    let mut tool_loop_armed: Option<request_tool_loop::Armed> = None;
    if matches!(
        protocol,
        ProviderProtocol::OpenAi | ProviderProtocol::Anthropic | ProviderProtocol::OpenAiResponses
    ) {
        if let (Some(control), Some(identity)) = (&state.control_plane, policy.identity()) {
            if protocol != ProviderProtocol::OpenAiResponses
                && parsed.get("stream").and_then(serde_json::Value::as_bool) != Some(true)
                && !memory::no_memory_requested(&original_headers)
                && follow_up.is_none()
            {
                let format = if protocol == ProviderProtocol::Anthropic {
                    "claude"
                } else {
                    "openai"
                };
                let memory_on = control.memory_settings().await.enabled;
                let memory_names = if memory_on {
                    memory_tools::inject_into(
                        &mut parsed,
                        skill_injection::ToolProvider::for_format(format),
                    )
                } else {
                    Vec::new()
                };
                let mut skill_names = Vec::new();
                let skills = control
                    .offered_skills(identity.id.as_ref())
                    .await
                    .filter(|skills| !skills.is_empty());
                if let Some(skills) = &skills {
                    let visible: Vec<&control_plane::skill_registry::Skill> =
                        skills.iter().collect();
                    skill_names = skill_injection::inject_into(
                        &mut parsed,
                        &visible,
                        format,
                        Some(requested_model.as_str()),
                    );
                }
                if memory_on || skills.is_some() {
                    // Legacy pipelineSessionId: the caller's session, else a
                    // fresh request id.
                    let session_id = original_headers
                        .get("x-omniroute-session-id")
                        .and_then(|value| value.to_str().ok())
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                        .or_else(|| request_uuid_v4().ok());
                    // Legacy shouldRunServerOwnedToolLoop: with the flag on,
                    // the loop owns the injected tools' calls.
                    if let Some(session_id) = &session_id {
                        if control.skills_settings().await.server_tool_loop_enabled() {
                            tool_loop_armed = Some(request_tool_loop::Armed {
                                control: control.clone(),
                                format: if format == "claude" {
                                    tool_loop::SourceFormat::Claude
                                } else {
                                    tool_loop::SourceFormat::OpenAi
                                },
                                ownership: tool_loop::Ownership {
                                    builtin_names: memory_names.clone(),
                                    custom_names: skill_names.clone(),
                                    custom_enabled: skills.is_some(),
                                },
                                tools: control_plane::skill_registry::LoopTools {
                                    api_key_id: identity.id.to_string(),
                                    session_id: session_id.clone(),
                                    request_identity: String::new(),
                                    identity: Some(identity.clone()),
                                    memory_tools: memory_on,
                                    skills: skills.clone().unwrap_or_default(),
                                },
                                source_body: serde_json::Value::Null,
                            });
                        }
                    }
                    if let (Some(session_id), Ok(mut slot)) =
                        (session_id, answer_hooks.skills.lock())
                    {
                        *slot = Some(SkillCalls {
                            control: control.clone(),
                            api_key_id: identity.id.to_string(),
                            session_id,
                            provider: skill_injection::ToolProvider::for_format(format),
                            memory_tools: memory_on,
                            identity: identity.clone(),
                            state: state.clone(),
                        });
                    }
                }
            }
        }
        if let Some(tools) = parsed
            .get_mut("tools")
            .and_then(serde_json::Value::as_array_mut)
        {
            skill_injection::sort_tools(tools);
        }
    }
    // The loop resumes from the post-injection body, which also keys its
    // execution fence (legacy derivePostInjectionRequestIdentity).
    if let Some(mut armed) = tool_loop_armed {
        if let Ok(request_id) = request_uuid_v4() {
            armed.tools.request_identity = tool_loop::request_identity(
                &armed.tools.api_key_id,
                request_tool_loop::stable_request_id(&original_headers),
                &request_id,
                &parsed,
            );
            armed.source_body = parsed.clone();
            if let Ok(mut slot) = answer_hooks.tool_loop.lock() {
                *slot = Some(armed);
            }
        }
    }
    // Legacy prompt compression (chatCore): with the setting on, a
    // `messages[]` body (or a Responses `input`, through the legacy body
    // adaptation) runs the plan's engines before translation, after the
    // response cache read (which keys the original body). The key opt-out
    // and the model exclusions turn it off. A run is recorded in the
    // compression analytics under the request log id of this request.
    let mut compression_request_id = None;
    // Use one settings snapshot for the entire request, including fallback targets.
    let mut compaction_ratio = None;
    if let Some(control) = &state.control_plane {
        let settings = control.compression_settings().await;
        if settings.enabled && !compression_plan::excluded(&settings, &requested_model) {
            compaction_ratio = Some(settings.proactive_config.threshold_ratio.0);
        }
        if settings.enabled && compression_plan::compressible(&parsed) {
            let routing_combo = route
                .is_some_and(|route| !route.provider_direct && route.public_model_alias.is_none())
                .then_some(requested_model.as_str());
            let plan = if policy.runtime_limits().compression_disabled || compaction_ratio.is_none()
            {
                compression_plan::resolve(&compression_plan::CompressionSettings::default(), None)
            } else {
                compression_plan::resolve_for_request(
                    &settings,
                    compression_plan::request_header(&original_headers).as_deref(),
                    routing_combo,
                    || context_compaction::all_messages_tokens(&parsed),
                )
            };
            // The client key is the CCR store's principal.
            let principal = policy.identity().map(|identity| identity.id.to_string());
            let outcome = compression_plan::apply_body_for(
                &settings,
                &plan,
                &mut parsed,
                principal.as_deref(),
            );
            // Legacy X-OmniRoute-Compression: the plan of a compressed request.
            if let (Ok(value), Ok(mut headers)) = (
                HeaderValue::from_str(&outcome.header(&plan)),
                response_headers.lock(),
            ) {
                headers.insert("x-omniroute-compression", value);
            }
            if outcome.stats.is_some() {
                let request_id = new_request_log_id();
                compression_request_id = request_id.clone();
                // Legacy comboName: the routing combo the request named.
                let combo_id = routing_combo.map(str::to_owned);
                control.record_compression(control_plane::compression_analytics::Run {
                    unix_ms: unix_time_ms(),
                    combo_id,
                    provider: eligible
                        .first()
                        .and_then(|target| target.provider_name.as_deref().map(str::to_owned)),
                    mode: plan.mode,
                    request_id: request_id.unwrap_or_default(),
                    plan,
                    outcome,
                });
            }
        }
    }
    if let Some(threshold_ppm) = match &state.control_plane {
        Some(control) => control.quota_preflight_threshold_ppm().await,
        None => None,
    } {
        let now = unix_time_ms();
        eligible.retain(|target| quota_preflight_allows(target, now, threshold_ppm));
        if route.is_some() && eligible.is_empty() {
            return error(
                StatusCode::TOO_MANY_REQUESTS,
                "All permitted route targets are below the quota cutoff",
            );
        }
    }
    // An account at its concurrency cap is skipped before dispatch, like the
    // legacy combo gate (concurrencyCaps.ts), so routing falls through to the
    // next account instead of overloading one.
    eligible.retain(|target| {
        target
            .max_concurrent
            .is_none_or(|cap| target.in_flight.load(Ordering::Acquire) < cap)
    });
    if route.is_some() && eligible.is_empty() {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "All permitted route targets are at their concurrency cap",
        );
    }
    // A tool loop follow-up leg stays on the connection and model that
    // answered the first leg (legacy LEASE_CONNECTION_MISMATCH otherwise).
    if let Some(leg) = &follow_up {
        eligible.retain(|target| {
            target.provider_id.as_deref() == Some(&*leg.provider_id) && target.model == leg.model
        });
        if eligible.is_empty() {
            return error(
                StatusCode::CONFLICT,
                "Follow-up connection does not match initial connection",
            );
        }
    }
    if let Some(target) = product_target {
        parsed["model"] = serde_json::Value::String(target);
    }
    // Validate translation before sending any attempt. A target whose
    // translator refuses the request cannot carry it: it is left out, never
    // sent with fields silently discarded, and routing falls through to the
    // targets that can, as a legacy combo moves on to its next step. The
    // refusal answers only when no target is left.
    // A client-translated attempt translates from the OpenAI chat form of the
    // request (`client_translation`), so the translators are asked about it.
    let hub_translator = client_translation::ClientTranslator::for_attempts(
        protocol,
        eligible.iter().map(|target| target.protocol),
    );
    // Build the preflight form once. Translating a large tool history or an
    // inline image a second time just to check for a refusal is expensive.
    let hub_parsed = hub_translator.request(
        &parsed,
        "",
        client_translation::HubTarget {
            gemini_stream: accounting_stream,
            ..Default::default()
        },
    );
    if hub_translator.is_active() && hub_parsed.is_none() {
        // A provider-specific option may still be served by a native target.
        eligible.retain(|target| {
            !client_translation::ClientTranslator::for_attempt(protocol, target.protocol)
                .is_active()
        });
        if eligible.is_empty() {
            return match hub_translator.refusal(&parsed) {
                Some(refusal) => refusal.into_response(),
                None => error(StatusCode::BAD_REQUEST, "Invalid client request"),
            };
        }
    }
    let translator_parsed = hub_parsed.as_ref().unwrap_or(&parsed);
    let messages_client = hub_translator == client_translation::ClientTranslator::Messages;
    let antigravity_history = eligible
        .iter()
        .any(|target| target.protocol == ProviderProtocol::OpenAiToAntigravity)
        .then(|| {
            antigravity_translation::historical_tool_call_ids(translator_parsed, messages_client)
        });
    let antigravity_history_refused = matches!(antigravity_history, Some(Err(())));
    let mut translation_refusal = None;
    // One translator run per protocol, provider and model: an alias pool
    // holds many accounts of one model.
    let mut translation_checks: Vec<(&ModelTarget, Option<&'static str>)> = Vec::new();
    eligible.retain(|target| {
        if !matches!(
            target.protocol,
            ProviderProtocol::OpenAiToAnthropic
                | ProviderProtocol::OpenAiToAntigravity
                | ProviderProtocol::OpenAiToGemini
        ) {
            return true;
        }
        let refusal = match translation_checks.iter().find(|(checked, _)| {
            checked.protocol == target.protocol
                && checked.model == target.model
                && checked.provider_name == target.provider_name
        }) {
            Some((_, refusal)) => *refusal,
            None => {
                let refusal = control_plane::combo_protocols::translation_refusal(
                    target,
                    translator_parsed,
                    antigravity_history_refused,
                );
                translation_checks.push((*target, refusal));
                refusal
            }
        };
        if translation_refusal.is_none() {
            translation_refusal = refusal;
        }
        refusal.is_none()
    });
    if let Some(message) = translation_refusal.filter(|_| eligible.is_empty()) {
        return error(StatusCode::BAD_REQUEST, message);
    }
    let antigravity_history_ids = antigravity_history.and_then(Result::ok).unwrap_or_default();
    // Legacy geminiThoughtSignatureStore: the tool calls of the history whose
    // stored signatures a Gemini target replays, read off the chat form a
    // client-translated attempt sends.
    let gemini_history_ids = eligible
        .iter()
        .any(|target| target.protocol == ProviderProtocol::OpenAiToGemini)
        .then(|| {
            antigravity_translation::historical_tool_call_ids(translator_parsed, messages_client)
        })
        .and_then(Result::ok)
        .unwrap_or_default();
    let request_allowed = if let (Some(identity), Some(control)) =
        (policy.identity(), state.control_plane.as_ref())
    {
        match control.admit_client_request(identity).await {
            Ok(Some(allowed)) => allowed,
            Ok(None) => policy.allow_request(),
            Err(reason) => {
                eprintln!("client request rate-limit accounting failed: {reason}");
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Client rate-limit accounting unavailable",
                );
            }
        }
    } else {
        policy.allow_request()
    };
    if !request_allowed {
        return error(StatusCode::TOO_MANY_REQUESTS, "Client rate limit exceeded");
    }
    let limits = policy.runtime_limits();
    // Per-key active-session cap on chat requests (legacy chat handler).
    if category == "chat" && limits.max_sessions > 0 {
        if let (Some(identity), Some(session)) = (
            policy.identity(),
            client_key_limits::session_id(&original_headers, &parsed),
        ) {
            if !client_key_limits::KEY_SESSIONS.admit(
                &identity.id,
                &session,
                limits.max_sessions,
                u64::try_from(unix_time_ms()).unwrap_or_default(),
            ) {
                let message = format!(
                    "You have reached the maximum number of active sessions ({}). Please close unused sessions or wait for them to expire.",
                    limits.max_sessions
                );
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({"error": {"message": message, "type": "proxy_error"}})),
                )
                    .into_response();
            }
        }
    }
    // Legacy per-key throttle: wait before forwarding an admitted request.
    if limits.throttle_delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(
            limits
                .throttle_delay_ms
                .min(client_key_limits::MAX_THROTTLE_DELAY_MS),
        ))
        .await;
    }
    if let (Some(access), Some(connection)) = (&product_access, &state.product_connection) {
        match connection.reserve_rpm(&access.key_id).await {
            Ok(true) => {}
            Ok(false) => return error(StatusCode::TOO_MANY_REQUESTS, "Client RPM quota exceeded"),
            Err(reason) => {
                eprintln!("product RPM accounting failed: {reason}");
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Client quota accounting unavailable",
                );
            }
        }
    }
    let fusion_preparation = match route.filter(|route| route.strategy == RouteStrategy::Fusion) {
        Some(route) => match prepare_fusion(
            &state,
            route,
            &eligible,
            &parsed,
            native_usage_identity.as_ref(),
            &native_usage_attribution,
            product_usage_accounting,
        )
        .await
        {
            Ok(preparation) => Some(preparation),
            Err(failure) => return error(failure.status, failure.message),
        },
        None => None,
    };
    let pipeline_preparation = match route.filter(|route| route.strategy == RouteStrategy::Pipeline)
    {
        Some(route) => match prepare_pipeline(
            &state,
            route,
            &eligible,
            &parsed,
            native_usage_identity.as_ref(),
            &native_usage_attribution,
            product_usage_accounting,
        )
        .await
        {
            Ok(preparation) => Some(preparation),
            Err(failure) => return error(failure.status, failure.message),
        },
        None => None,
    };
    if let Some(judge_body) = fusion_preparation
        .as_ref()
        .and_then(|preparation| preparation.judge_body.clone())
    {
        parsed = judge_body;
    }
    if let Some(preparation) = pipeline_preparation.as_ref() {
        parsed = preparation.body.clone();
    }
    let cache_affinity_key = route
        .filter(|route| route.strategy == RouteStrategy::CacheOptimized)
        .and_then(|_| prompt_cache_affinity_key(&parsed));
    let combo_prompt_cache_key = route
        .filter(|route| {
            prompt_cache_affinity
                && route.strategy != RouteStrategy::CacheOptimized
                && route.public_model_alias.is_none()
                && !route.provider_direct
        })
        .and_then(|_| prompt_cache_affinity_key(&parsed));
    // Legacy applySessionStickiness: a combo conversation (keyed by its first
    // user message) goes back to the connection that last served it while
    // that connection stays available.
    let session_namespace = route
        .filter(|route| {
            state.product_combo.is_none()
                && product_access.is_none()
                && route.public_model_alias.is_none()
                && !route.provider_direct
                && !matches!(
                    route.strategy,
                    RouteStrategy::Fusion | RouteStrategy::Pipeline | RouteStrategy::ContextRelay
                )
                && !(route.strategy == RouteStrategy::CacheOptimized
                    && cache_affinity_key.is_some())
        })
        .map(|route| format!("{}\0{model}", route.tenant_id));
    if !session_stickiness_enabled {
        if let Some(namespace) = &session_namespace {
            session_stickiness::clear_namespace(namespace);
        }
    }
    let session_key = session_namespace
        .as_deref()
        .filter(|_| session_stickiness_enabled)
        .and_then(|namespace| session_stickiness::request_key(namespace, &parsed));
    let mut session_sticky = None;
    if let Some(key) = session_key.as_deref().filter(|_| eligible.len() > 1) {
        let now_ms = u64::try_from(unix_time_ms()).unwrap_or_default();
        if let Some(connection) = session_stickiness::bound_connection(key, now_ms) {
            let found = eligible
                .iter()
                .position(|target| target.provider_id.as_deref() == Some(connection.as_str()));
            let available = match found {
                Some(index) => match eligible[index].availability.as_ref() {
                    Some(availability) => matches!(
                        availability.try_acquire(&eligible[index].model).await,
                        Ok(availability::AvailabilityDecision::Permit(_))
                    ),
                    None => true,
                },
                None => false,
            };
            if available {
                session_stickiness::touch(key, now_ms);
                session_sticky = found;
            } else {
                session_stickiness::clear(key);
            }
        }
    }
    // Alias pools are direct priority lists, not the fixed-size combo strategy deck.
    let direct_alias =
        route.is_some_and(|route| route.public_model_alias.is_some() || route.provider_direct);
    let mut attempt_order = route
        .filter(|route| route.public_model_alias.is_none() && !route.provider_direct)
        .map(|route| {
            route.attempt_order(
                &eligible,
                cache_affinity_key.as_deref(),
                combo_sticky_limit,
                combo_prompt_cache_key.as_deref(),
                session_sticky,
            )
        });
    if let Some(preparation) = fusion_preparation {
        attempt_order = Some(preparation.attempt_order);
    }
    if let Some(preparation) = pipeline_preparation {
        attempt_order = Some(preparation.attempt_order);
    }
    // Legacy getProviderCredentials inside a combo step: the accounts of a
    // provider-pool step follow the provider's account strategy.
    if let (Some(order), Some(route), Some(control)) = (
        attempt_order.as_mut(),
        route.filter(|route| route.strategy == RouteStrategy::Priority),
        state.control_plane.as_ref(),
    ) {
        control
            .order_pool_steps(&route.tenant_id, &eligible, &mut order[..eligible.len()])
            .await;
    }
    let context_relay_previous = match (
        route.filter(|route| route.strategy == RouteStrategy::ContextRelay),
        context_relay_session_id.as_deref(),
        state.control_plane.as_ref(),
    ) {
        (Some(_), Some(session_id), Some(control)) => {
            match control.context_relay_session(&model, session_id).await {
                Ok(previous) => previous,
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Context relay state unavailable",
                    )
                }
            }
        }
        _ => None,
    };
    let context_relay_handoff = match (
        context_relay_previous.as_ref().is_some_and(|previous| {
            eligible
                .iter()
                .any(|target| context_relay_target_changed(previous, target))
        }),
        context_relay_session_id.as_deref(),
        state.control_plane.as_ref(),
    ) {
        (true, Some(session_id), Some(control)) => {
            match control.context_relay_handoff(&model, session_id).await {
                Ok(handoff) => handoff,
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Context relay handoff state unavailable",
                    )
                }
            }
        }
        _ => None,
    };
    let attempts = if route.is_some_and(|route| route.strategy == RouteStrategy::Pipeline) {
        1
    } else if state.product_combo.is_some() {
        eligible.len()
    } else if product_access.is_some() {
        1 + state.product_fallbacks.len() - selected_product
    } else {
        route.map_or(1, |route| if route.fallback { eligible.len() } else { 1 })
    };
    let mut final_response = None;
    let mut last_retry_response = None;
    let mut final_anthropic_names = None;
    let mut final_antigravity_translated = false;
    let mut final_gemini_translated = false;
    // The client translator of the answering attempt and its chat request.
    let mut final_client: Option<(client_translation::ClientTranslator, serde_json::Value)> = None;
    let mut final_responses_translated = false;
    // A Codex answer streamed for a client that asked for one object.
    let mut final_codex_folded = false;
    // The answering attempt's own upstream request, kept for stream recovery.
    let mut final_replay: Option<(reqwest::RequestBuilder, Vec<u8>)> = None;
    let mut final_cline_folded = false;
    // The connection and model that answered, for combo auto-promotion.
    let mut final_target_identity: Option<(Arc<str>, String)> = None;
    let mut final_accounting = None;
    let mut final_served_model = None;
    // The answer of an Antigravity image attempt has the Gemini shape.
    let mut final_antigravity_image = false;
    // The provider that answered, for the legacy upstream error parse.
    let mut final_provider_name: Option<String> = None;
    let mut final_load_guard = None;
    let mut final_signature_context = None;
    let mut last_retry_load_guard = None;
    let mut saw_open_circuit = false;
    let mut closest_circuit_retry_ms: Option<u64> = None;
    let mut saw_availability_block = false;
    let mut closest_availability_retry_ms: Option<u64> = None;
    let mut availability_model_scope = true;
    let mut saw_terminal_availability = false;
    let mut closest_availability_status: Option<u16> = None;
    // Legacy waitForCooldown: a direct provider route whose connections are
    // all cooling down waits for the earliest to recover and selects again
    // (combos have their own wait in the legacy combo loop).
    let cooldown_wait_eligible = state.product_combo.is_none()
        && product_access.is_none()
        && route.is_none_or(|route| route.provider_direct || route.public_model_alias.is_some());
    // Legacy comboCooldownWait: a failed combo pass waits out a short
    // rate-limit lockout of a target, or the open circuit that skipped
    // every target, and runs again.
    let combo_wait_eligible = state.product_combo.is_none()
        && product_access.is_none()
        && route.is_some_and(|route| {
            !route.provider_direct
                && route.public_model_alias.is_none()
                && !matches!(
                    route.strategy,
                    RouteStrategy::Fusion | RouteStrategy::Pipeline
                )
        });
    let mut combo_wait_attempt = 0_u32;
    let mut combo_wait_budget_ms = combo_cooldown_wait.budget_ms;
    let mut combo_pass_dispatched = false;
    let mut combo_pass_retry_hint_ms: Option<u64> = None;
    let mut saw_queue_rejection: Option<request_queue::Rejection> = None;
    // An Antigravity account skipped for lacking a Cloud Code project; true
    // when Google asked for a manually entered project.
    let mut saw_missing_agy_project: Option<bool> = None;
    let mut saw_vertex_express_refusal = false;
    // Legacy enforceQuotaShare: the last quota pool refusal, answered when
    // no other target serves.
    let mut quota_pool_block: Option<control_plane::quota_pools::PoolBlock> = None;
    // Legacy providerCooldown applies to combo targets only.
    let provider_cooldown_applies = provider_cooldown.enabled
        && state.product_combo.is_none()
        && product_access.is_none()
        && route.is_some_and(|route| !route.provider_direct && route.public_model_alias.is_none());
    let mut cooldown_wait_attempt = 0_u32;
    let mut cooldown_wait_restarts = 0_u32;
    let mut cooldown_wait_budget_ms = wait_for_cooldown.budget_ms;
    let mut saw_expired_credential = false;
    let mut saw_credential_gate = false;
    // Legacy credentialGate: only combo targets are gated.
    let combo_route = route
        .as_ref()
        .is_some_and(|route| !route.provider_direct && route.public_model_alias.is_none());
    if state.control_plane.is_some() && route.is_none() && live_provider.is_none() {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "No active provider configuration",
        );
    }
    let mut offsets: std::collections::VecDeque<usize> = (0..attempts).collect();
    // Same-step retries spent per combo step (pool step or single target).
    let mut step_retries: HashMap<(Option<u16>, usize), u32> = HashMap::new();
    let request_logger = state.control_plane.as_ref().and_then(|control| {
        let request_id = compression_request_id.take().or_else(new_request_log_id)?;
        let identity = policy.identity();
        Some(RequestLogger {
            control: control.clone(),
            request_id,
            tenant_id: identity.map_or_else(
                || "red".to_owned(),
                |identity| identity.tenant_id.to_string(),
            ),
            key_id: identity.map_or_else(String::new, |identity| identity.id.to_string()),
            protocol: request_log_protocol(protocol),
            requested_model: requested_model.clone(),
            stream: parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true),
            attempts: std::sync::atomic::AtomicI64::new(0),
            pending: pending_log.clone(),
            // Legacy `isCombo ? comboStrategy : "direct"`.
            strategy: match route {
                Some(route) if combo_route => route.strategy.as_str(),
                _ => "direct",
            },
            combo_name: combo_route.then(|| requested_model.clone()),
            started: request_started,
            live_attempt: std::sync::Mutex::new(None),
        })
    });
    // Legacy enforceOutputTokenBudget: a chat-like request is checked against
    // each target's context window right before translation; a target that
    // cannot hold it is skipped, and the refusal answers when none can.
    let budget_input_tokens = (!responses_compact
        && matches!(
            protocol,
            ProviderProtocol::OpenAi
                | ProviderProtocol::OpenAiResponses
                | ProviderProtocol::Anthropic
                | ProviderProtocol::Gemini
                | ProviderProtocol::Antigravity
        ))
    .then(|| output_token_budget::estimate_final_input_tokens(&parsed));
    let budget_checks_disabled = output_token_budget::checks_disabled(
        match &state.control_plane {
            Some(control) => control.context_window_checks_disabled().await,
            None => None,
        },
        &output_token_budget::process_env,
    );
    let budget_catalog = match (&state.control_plane, budget_input_tokens) {
        (Some(control), Some(_)) => Some(BudgetCatalog {
            catalog: control.model_catalog().await,
            models: control.provider_model_overrides().await.ok(),
        }),
        _ => None,
    };
    let budget_tenant = route.map_or("red", |route| &*route.tenant_id);
    // Legacy reactive context compaction: on with prompt compression, unless
    // the model is excluded (the key's own opt-out does not turn it off).
    let budget_compaction = compaction_ratio
        .filter(|_| budget_input_tokens.is_some())
        .map(|ratio| {
            let key = policy
                .identity()
                .map_or("", |identity| identity.id.as_ref());
            (key, ratio)
        });
    let mut budget_rejection: Option<String> = None;
    let target_at = |offset: usize| {
        if direct_alias {
            eligible.get(offset).copied()
        } else {
            attempt_order.map(|order| eligible[order[offset]])
        }
    };
    // Forget what the last selection pass saw and select from the start.
    macro_rules! restart_selection {
        () => {
            saw_availability_block = false;
            closest_availability_retry_ms = None;
            closest_availability_status = None;
            availability_model_scope = true;
            saw_open_circuit = false;
            closest_circuit_retry_ms = None;
            combo_pass_dispatched = false;
            combo_pass_retry_hint_ms = None;
            saw_queue_rejection = None;
            offsets = (0..attempts).collect();
        };
    }
    // A managed request binds through the attempt order, without the
    // accounts in their provider cooldown, and tries its leased account first.
    let mut managed_lease = None;
    if let (Some(pending), Some(control)) = (pending_lease.take(), state.control_plane.as_ref()) {
        let now = u64::try_from(unix_time_ms()).unwrap_or_default();
        let ordered: Vec<&ModelTarget> = (0..eligible.len()).filter_map(target_at).collect();
        let cooled = |target: &&ModelTarget| {
            provider_cooldown_applies
                && target
                    .provider_name
                    .as_deref()
                    .zip(target.provider_id.as_deref())
                    .is_some_and(|(provider, connection)| {
                        provider_cooldown::remaining_ms(
                            provider,
                            connection,
                            &provider_cooldown,
                            now,
                        )
                        .is_some()
                    })
        };
        let available: Vec<&ModelTarget> = ordered
            .iter()
            .copied()
            .filter(|target| !cooled(target))
            .collect();
        let candidates = if available.is_empty() {
            &ordered
        } else {
            &available
        };
        let lease = match pending.bind(control, candidates.iter().copied()).await {
            Ok(lease) => lease,
            Err(refusal) => return *refusal,
        };
        let (mine, rest): (Vec<usize>, Vec<usize>) = (0..eligible.len()).partition(|offset| {
            target_at(*offset).and_then(|target| target.provider_id.as_deref())
                == Some(lease.account())
        });
        offsets = mine.into_iter().chain(rest).take(attempts).collect();
        managed_lease = Some(lease);
    }
    while let Some(offset) = offsets.pop_front() {
        let product_index = selected_product + offset;
        if state.product_combo.is_none() && product_access.is_some() && offset > 0 {
            let Some(primary) = &state.product_connection else {
                break;
            };
            let fallback = &state.product_fallbacks[product_index - 1];
            let Some(candidate) = &product_candidate else {
                break;
            };
            if !primary.unchanged().await || !fallback.connection.fallback_eligible().await {
                continue;
            }
            let access = match fallback.connection.client_policies(candidate, None).await {
                Ok(Some(access)) => access,
                _ => continue,
            };
            let Some(rechecked) = access.policies.authenticate(&original_headers, protocol) else {
                continue;
            };
            if !rechecked.endpoint_allowed(category)
                || !rechecked.route_allowed(&model)
                || !rechecked.target_allowed(&model)
            {
                continue;
            }
        }
        let target = target_at(offset);
        // Apply plan restrictions only after scope, model and connection
        // filtering. Never use another target's workspace or plan metadata.
        let codex_image = matches!(
            protocol,
            ProviderProtocol::OpenAiImages | ProviderProtocol::OpenAiImageEdits
        ) && match target {
            Some(target) => target.provider_name.as_deref(),
            None => live_provider
                .as_ref()
                .and_then(|live| live.provider_name.as_deref()),
        } == Some("codex");
        let image_account = match target {
            Some(target) => target.codex_account.as_deref(),
            None => live_provider
                .as_ref()
                .and_then(|live| live.codex_account.as_deref()),
        };
        if codex_image && image_account.is_some_and(|account| account.free_plan) {
            // An ineligible fallback must not mask a paid account's 429/5xx.
            if !offsets.is_empty() || last_retry_response.is_some() {
                continue;
            }
            let (status, message) =
                codex_images::free_plan_error(protocol == ProviderProtocol::OpenAiImageEdits);
            return legacy_error_response(status, message);
        }
        // The outbound proxy registry: an account's attempt goes through the
        // proxy its account, provider or global pool resolves to, and is
        // skipped when an assigned pool is entirely dead.
        let proxied_target;
        // The picked proxy entry, for the Cursor HTTP/2 stream's tunnel.
        let mut attempt_proxy = None;
        // The registry proxy this attempt goes through, for its health and
        // set-aside feedback.
        let mut attempt_egress: Option<control_plane::proxy_health::ProxyEgress> = None;
        let target = match (target, state.control_plane.as_ref()) {
            (Some(candidate), Some(control)) if candidate.provider_id.is_some() => {
                match control
                    .account_proxy(
                        candidate.provider_id.as_deref().unwrap_or_default(),
                        candidate.provider_name.as_deref(),
                    )
                    .await
                {
                    control_plane::proxy_registry::AccountProxy::Direct => Some(candidate),
                    control_plane::proxy_registry::AccountProxy::Via(proxied, egress) => {
                        attempt_proxy = Some(proxied.endpoint);
                        attempt_egress = Some(egress);
                        proxied_target = ModelTarget {
                            client: proxied.client,
                            ..candidate.clone()
                        };
                        Some(&proxied_target)
                    }
                    control_plane::proxy_registry::AccountProxy::Blocked => continue,
                }
            }
            (target, _) => target,
        };
        // A request served by the current account (no model target) goes
        // through that account's proxy the same way.
        let live_proxy_client = match (target, state.control_plane.as_ref(), live_provider.as_ref())
        {
            (None, Some(control), Some(live)) if live.provider_id.is_some() => {
                match control
                    .account_proxy(
                        live.provider_id.as_deref().unwrap_or_default(),
                        live.provider_name.as_deref(),
                    )
                    .await
                {
                    control_plane::proxy_registry::AccountProxy::Direct => None,
                    control_plane::proxy_registry::AccountProxy::Via(proxied, egress) => {
                        attempt_proxy = Some(proxied.endpoint);
                        attempt_egress = Some(egress);
                        Some(proxied.client)
                    }
                    control_plane::proxy_registry::AccountProxy::Blocked => continue,
                }
            }
            _ => None,
        };
        // Legacy executeTargetGates: skip a combo target whose connection
        // is in its provider cooldown.
        if let Some((provider, connection)) =
            target
                .filter(|_| provider_cooldown_applies)
                .and_then(|target| {
                    target
                        .provider_name
                        .as_deref()
                        .zip(target.provider_id.as_deref())
                })
        {
            if let Some(remaining_ms) = provider_cooldown::remaining_ms(
                provider,
                connection,
                &provider_cooldown,
                u64::try_from(unix_time_ms()).unwrap_or_default(),
            ) {
                saw_availability_block = true;
                availability_model_scope = false;
                closest_availability_retry_ms = Some(
                    closest_availability_retry_ms
                        .map_or(remaining_ms, |current| current.min(remaining_ms)),
                );
                continue;
            }
        }
        // A managed request runs on its leased account; after a failed
        // attempt there the lease moves to the next free account.
        if let (Some(lease), Some(control), Some(candidate)) =
            (managed_lease.as_mut(), state.control_plane.as_ref(), target)
        {
            let remaining: Vec<&ModelTarget> = offsets
                .iter()
                .filter_map(|offset| target_at(*offset))
                .collect();
            match lease.admit(control, candidate, &remaining).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(refusal) => return *refusal,
            }
        }
        if offset > 0 && activation.is_some() {
            if let (Some(control), Some(route), Some(target)) =
                (&state.control_plane, route, target)
            {
                let latest = match control.provider_model_overrides().await {
                    Ok(snapshot) => snapshot,
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Model activation unavailable",
                        )
                    }
                };
                if target.provider_name.as_deref().is_some_and(|provider| {
                    latest.is_inactive(&route.tenant_id, provider, &target.model)
                }) {
                    continue;
                }
            }
        }
        if let Some(combo) = &state.product_combo {
            let Some(target) = target else { break };
            let Some(connection) = &target.product_connection else {
                continue;
            };
            let Some(candidate) = &product_candidate else {
                break;
            };
            // These are independent read-only guards. Poll them concurrently,
            // while still requiring all of them before sending to the target.
            let (combo_ok, connection_ok, access) = tokio::join!(
                combo.unchanged(),
                connection.unchanged(),
                connection.client_policies(candidate, Some(combo.name()))
            );
            if !combo_ok || !connection_ok {
                continue;
            }
            let access = match access {
                Ok(Some(access)) => access,
                _ => continue,
            };
            let Some(rechecked) = access.policies.authenticate(&original_headers, protocol) else {
                continue;
            };
            if !rechecked.endpoint_allowed(category)
                || !rechecked
                    .target_allowed(target.product_model.as_deref().unwrap_or(&target.model))
            {
                continue;
            }
        }
        let credential_expires_at_unix = target
            .map(|target| target.credential_expires_at_unix)
            .or_else(|| {
                live_provider
                    .as_ref()
                    .map(|provider| provider.credential_expires_at_unix)
            })
            .unwrap_or(0);
        if credential_expires_at_unix > 0 && unix_time_ms() / 1_000 >= credential_expires_at_unix {
            saw_expired_credential = true;
            if target.is_some() {
                continue;
            }
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Provider credential expired",
            );
        }
        // A combo skips an account whose credential failed its last health
        // check within the cache window (legacy checkCredentialGate).
        if combo_route {
            if let (Some(control), Some(provider_id)) = (
                state.control_plane.as_ref(),
                target.and_then(|target| target.provider_id.as_deref()),
            ) {
                if control.credential_known_bad(provider_id) {
                    saw_credential_gate = true;
                    continue;
                }
            }
        }
        // An unrouted request is checked against the active provider and the
        // model it names, as the legacy handler checks every request.
        let budget_subject = match target {
            Some(target) => Some(BudgetSubject {
                provider: target.provider_name.as_deref(),
                model: &target.model,
                context_window_tokens: target.context_window_tokens,
                protocol: target.protocol,
            }),
            None => live_provider
                .as_ref()
                .and_then(|provider| provider.provider_name.as_deref())
                .map(|provider| BudgetSubject {
                    provider: Some(provider),
                    model: model.as_str(),
                    context_window_tokens: None,
                    protocol,
                }),
        };
        let (budget_adjustments, budget_output_cap, budget_body) =
            match (budget_input_tokens, budget_subject) {
                (Some(estimated), Some(subject)) => {
                    let scope = BudgetScope {
                        tenant: budget_tenant,
                        catalog: budget_catalog.as_ref(),
                        combo_target: combo_route,
                        checks_disabled: budget_checks_disabled,
                        compaction: budget_compaction,
                    };
                    match budget_for(&subject, &scope, &parsed, estimated) {
                        Ok(outcome) => (outcome.adjustments, outcome.output_cap, outcome.compacted),
                        Err(message) => {
                            budget_rejection.get_or_insert(message);
                            continue;
                        }
                    }
                }
                _ => (Vec::new(), None, None),
            };
        let target_model = target.map_or(model.as_str(), |target| target.model.as_str());
        // Legacy enforceQuotaShare: a key allocated to a quota pool with this
        // connection as a member is checked against its share first; a
        // refused attempt moves on to the next target. A request without a
        // route target is served by the live provider.
        let attempt_connection = match target {
            Some(target) => (
                target.provider_id.as_deref(),
                target.provider_name.as_deref(),
            ),
            None => live_provider.as_ref().map_or((None, None), |provider| {
                (
                    provider.provider_id.as_deref(),
                    provider.provider_name.as_deref(),
                )
            }),
        };
        if let (Some(control), Some(identity)) = (state.control_plane.as_ref(), policy.identity()) {
            if let (Some(connection_id), Some(provider)) = attempt_connection {
                let attempt = control_plane::quota_pools::Attempt {
                    api_key_id: &identity.id,
                    connection_id,
                    provider,
                    model: Some(target_model),
                };
                if let Some(block) = control.quota_pool_check(attempt).await {
                    quota_pool_block = Some(block);
                    continue;
                }
            }
        }
        let availability = target
            .and_then(|target| target.availability.as_ref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.availability.as_ref())
            });
        let availability_permit = if let Some(availability) = availability {
            match availability.try_acquire(target_model).await {
                Ok(availability::AvailabilityDecision::Permit(permit)) => Some(permit),
                Ok(availability::AvailabilityDecision::Blocked {
                    retry_after_ms,
                    model_scope,
                    terminal_status,
                    last_status,
                }) => {
                    if let Some(target) = target {
                        record_route_outcome(
                            &state,
                            route.map(|route| route.as_ref()),
                            target,
                            &model,
                            control_routes_authoritative,
                            false,
                        )
                        .await;
                    }
                    saw_availability_block = true;
                    availability_model_scope &= model_scope;
                    saw_terminal_availability |= terminal_status.is_some();
                    if !matches!(closest_availability_retry_ms, Some(current) if current <= retry_after_ms)
                    {
                        closest_availability_status = last_status;
                    }
                    closest_availability_retry_ms = Some(
                        closest_availability_retry_ms
                            .map_or(retry_after_ms, |current| current.min(retry_after_ms)),
                    );
                    // Every candidate was blocked: wait for the earliest
                    // cooldown when it is short enough, then select again.
                    if offset + 1 == attempts
                        && cooldown_wait_eligible
                        && !saw_expired_credential
                        && !saw_open_circuit
                        && !saw_terminal_availability
                    {
                        if let Some(wait_ms) = wait_for_cooldown.wait_ms(
                            closest_availability_retry_ms.unwrap_or_default(),
                            cooldown_wait_attempt,
                            cooldown_wait_budget_ms,
                            closest_availability_status,
                        ) {
                            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                            cooldown_wait_attempt += 1;
                            cooldown_wait_budget_ms =
                                cooldown_wait_budget_ms.saturating_sub(wait_ms);
                            restart_selection!();
                        }
                    }
                    if offset + 1 == attempts && combo_wait_eligible {
                        if let Some(wait_ms) = combo_cooldown_wait_ms(
                            combo_cooldown_wait,
                            combo_wait_attempt,
                            combo_wait_budget_ms,
                            (0..attempts).filter_map(target_at),
                            combo_pass_dispatched,
                            combo_pass_retry_hint_ms,
                            closest_circuit_retry_ms,
                        )
                        .await
                        {
                            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                            combo_wait_attempt += 1;
                            combo_wait_budget_ms = combo_wait_budget_ms.saturating_sub(wait_ms);
                            restart_selection!();
                            continue;
                        }
                    }
                    continue;
                }
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Provider availability accounting unavailable",
                    )
                }
            }
        } else {
            None
        };
        let mut accounting_attempt = if product_usage_accounting {
            let connection = if let Some(target) = target {
                target.product_connection.as_ref()
            } else if product_index > 0 {
                state
                    .product_fallbacks
                    .get(product_index - 1)
                    .map(|f| &f.connection)
            } else {
                state.product_connection.as_ref()
            };
            let Some(connection) = connection else {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Usage accounting unavailable",
                );
            };
            let target_model = target
                .map(|t| t.model.as_str())
                .or_else(|| parsed.get("model").and_then(serde_json::Value::as_str));
            let Some(target_model) = target_model else {
                return error(StatusCode::BAD_REQUEST, "A model is required");
            };
            let prices = match connection.usage_prices(target_model).await {
                Ok(prices) => Some(prices),
                Err(_) if connection.reports_all_usage() => None,
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Explicit model pricing unavailable",
                    )
                }
            };
            let Some(access) = &product_access else {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Usage accounting unavailable",
                );
            };
            let event_id = match connection
                .begin_usage(
                    &access.key_id,
                    target_model,
                    prices.as_ref(),
                    &access.usage_attributes,
                )
                .await
            {
                Ok(id) => id,
                Err("usage reservation denied") => {
                    return error(
                        StatusCode::TOO_MANY_REQUESTS,
                        "Client token or spend quota unavailable or exceeded",
                    )
                }
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Usage reservation unavailable",
                    )
                }
            };
            Some(UsageAttempt::Product {
                connection: connection.clone(),
                model: target_model.to_owned(),
                prices,
                event_id,
            })
        } else if let Some(identity) = native_usage_identity.as_ref() {
            let Some(control) = state.control_plane.as_ref() else {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Native usage accounting unavailable",
                );
            };
            let provider = target
                .and_then(|target| target.provider_name.as_deref())
                .or_else(|| {
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_name.as_deref())
                });
            let Some(provider) = provider else {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Native usage provider unavailable",
                );
            };
            let target_model = target.map_or(model.as_str(), |target| target.model.as_str());
            if let Some(kind) = native_unit_kind {
                // The legacy image edit, transcription and translation routes
                // never priced their answers.
                let legacy_free = matches!(
                    protocol,
                    ProviderProtocol::OpenAiImageEdits
                        | ProviderProtocol::OpenAiTranscriptions
                        | ProviderProtocol::OpenAiTranslations
                );
                let (event_id, price) = match control
                    .begin_native_unit_usage(
                        identity,
                        (provider, target_model),
                        kind,
                        legacy_free,
                        &native_usage_attribution,
                    )
                    .await
                {
                    Ok(attempt) => attempt,
                    Err("native usage quota exceeded") => {
                        return error(
                            StatusCode::TOO_MANY_REQUESTS,
                            "Client token or spend quota exceeded",
                        )
                    }
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            if kind == native_usage::UsageKind::Rerank {
                                "Native rerank usage reservation unavailable"
                            } else {
                                "Native media usage reservation unavailable"
                            },
                        )
                    }
                };
                Some(UsageAttempt::NativeUnit {
                    control: control.clone(),
                    identity: identity.clone(),
                    attribution: native_usage_attribution.clone(),
                    kind,
                    provider: provider.to_owned(),
                    model: target_model.to_owned(),
                    price,
                    event_id,
                })
            } else {
                let (event_id, prices) = match control
                    .begin_native_usage(
                        identity,
                        provider,
                        target_model,
                        (requested_model != target_model).then_some(requested_model.as_str()),
                        &native_usage_attribution,
                    )
                    .await
                {
                    Ok(attempt) => attempt,
                    Err("native usage quota exceeded") => {
                        return error(
                            StatusCode::TOO_MANY_REQUESTS,
                            "Client token or spend quota exceeded",
                        )
                    }
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Native usage reservation unavailable",
                        )
                    }
                };
                Some(UsageAttempt::Native {
                    control: control.clone(),
                    identity: identity.clone(),
                    attribution: native_usage_attribution.clone(),
                    provider: provider.to_owned(),
                    model: target_model.to_owned(),
                    prices,
                    event_id,
                    connection_id: attempt_connection.0.map(str::to_owned),
                })
            }
        } else {
            None
        };
        let translate_anthropic =
            target.is_some_and(|target| target.protocol == ProviderProtocol::OpenAiToAnthropic);
        let translate_responses =
            target.is_some_and(|target| target.protocol == ProviderProtocol::OpenAiToResponses);
        let translate_antigravity =
            target.is_some_and(|target| target.protocol == ProviderProtocol::OpenAiToAntigravity);
        let translate_gemini =
            target.is_some_and(|target| target.protocol == ProviderProtocol::OpenAiToGemini);
        let attempt_signature_context = if translate_antigravity || translate_gemini {
            match (
                state.control_plane.as_ref(),
                target.and_then(|target| target.provider_id.as_deref()),
            ) {
                (Some(control), Some(provider_id)) => {
                    let tenant = policy
                        .identity()
                        .map_or(budget_tenant, |identity| identity.tenant_id.as_ref());
                    match antigravity_translation::SignatureContext::new(
                        control.clone(),
                        provider_id.to_owned(),
                        messages_client.then_some(tenant),
                    ) {
                        Ok(context) => Some(context),
                        Err(()) => {
                            return error(
                                StatusCode::SERVICE_UNAVAILABLE,
                                "Messages tool identity unavailable",
                            )
                        }
                    }
                }
                // A Gemini target without a stored account has no signature
                // store: its tool history is sent as context text.
                (Some(_), None) if translate_gemini => None,
                (Some(_), None) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Antigravity provider identity unavailable",
                    )
                }
                (None, _) => None,
            }
        } else {
            None
        };
        // Legacy geminiThoughtSignatureStore: the signatures an earlier answer
        // of this account stored for the tool calls in the history.
        let attempt_signatures = if let Some(context) = attempt_signature_context.as_ref() {
            let history_ids = if translate_gemini {
                &gemini_history_ids
            } else {
                &antigravity_history_ids
            };
            match context.load(history_ids).await {
                Ok(signatures) => Some(signatures),
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Antigravity thought signature storage unavailable",
                    )
                }
            }
        } else {
            translate_antigravity.then(HashMap::new)
        };
        let attempt_protocol = target.map_or(protocol, |target| target.protocol);
        let client_translator =
            client_translation::ClientTranslator::for_attempt(protocol, attempt_protocol);
        // Legacy isCopilotClient: any header name or value naming Copilot.
        let copilot_client = client_translator.is_active()
            && original_headers.iter().any(|(name, value)| {
                let names = |text: &str| text.to_ascii_lowercase().contains("copilot");
                names(name.as_str()) || value.to_str().is_ok_and(names)
            });
        // The OpenAI chat form of this attempt's request, when it has one.
        let mut attempt_hub = None;
        let mut anthropic_names = None;
        let attempt_antigravity = matches!(
            attempt_protocol,
            ProviderProtocol::Antigravity | ProviderProtocol::OpenAiToAntigravity
        );
        // An unbound target must never inherit a different active account's
        // session. Re-evaluate the binding on every fallback attempt.
        let attempt_agy_session = match target {
            Some(target) => target.antigravity_session(),
            None if attempt_antigravity => live_provider.as_ref().and_then(|live| {
                live.antigravity_account.or_else(|| {
                    antigravity_translation::AccountSession::derive(live.provider_id.as_deref())
                })
            }),
            None => None,
        };
        // Legacy AntigravityExecutor.transformRequest: an account without a
        // stored Cloud Code project (and no client project) discovers it now;
        // one that still has none is skipped, and the legacy typed 422 answers
        // when no other target does.
        let attempt_agy_project = if attempt_antigravity {
            match antigravity_request_project(state.control_plane.as_ref(), target, &parsed).await {
                Ok(project) => project,
                Err(requires_manual) => {
                    saw_missing_agy_project =
                        Some(requires_manual || saw_missing_agy_project == Some(true));
                    continue;
                }
            }
        } else {
            None
        };
        // Legacy buildExpressGeminiUrl: a Vertex Express key without a project
        // serves Gemini models only; the legacy refusal answers when no other
        // target does.
        if matches!(
            attempt_protocol,
            ProviderProtocol::OpenAiToAnthropic | ProviderProtocol::OpenAi
        ) && target.is_some_and(|target| {
            target.auth_scheme == ProviderAuthScheme::QueryKey
                && vertex::is_vertex(target.provider_name.as_deref())
                && vertex::is_express_base(&target.upstream)
        }) {
            saw_vertex_express_refusal = true;
            continue;
        }
        let (client, url, provider_key, mut payload) = match target {
            Some(target) => {
                let mut attempt_parsed = budget_body.unwrap_or_else(|| parsed.clone());
                output_token_budget::apply(&mut attempt_parsed, &budget_adjustments);
                // Legacy chatCore runPluginOnRequestHook: the active plugins
                // may block the attempt (403) or rewrite its body; the
                // onResponse hooks hear the answer with the same context.
                if let Some(control) = state.control_plane.as_ref().filter(|control| {
                    control.plugins_listen("onRequest") || control.plugins_listen("onResponse")
                }) {
                    let ctx = control_plane::plugins_api::request_context(
                        request_logger
                            .as_ref()
                            .map(|logger| logger.request_id.as_str()),
                        &attempt_parsed,
                        &target.model,
                        target.provider_name.as_deref(),
                        policy
                            .identity()
                            .map(|identity| (&*identity.id, &*identity.name)),
                        &original_headers,
                    );
                    let ctx = if control.plugins_listen("onRequest") {
                        match control.plugin_on_request(ctx.clone()).await {
                            control_plane::plugins_api::RequestGate::Blocked(body) => {
                                return (StatusCode::FORBIDDEN, Json(body)).into_response();
                            }
                            control_plane::plugins_api::RequestGate::Continue(Some(body)) => {
                                attempt_parsed = body;
                                let mut ctx = ctx;
                                ctx.insert("body".to_owned(), attempt_parsed.clone());
                                ctx
                            }
                            control_plane::plugins_api::RequestGate::Continue(None) => ctx,
                        }
                    } else {
                        ctx
                    };
                    if control.plugins_listen("onResponse") {
                        if let Ok(mut slot) = answer_hooks.plugin_response.lock() {
                            *slot = Some((control.clone(), ctx));
                        }
                    }
                }
                if let Some((text, cache_safe)) = &memory_injection {
                    memory::inject(
                        &mut attempt_parsed,
                        text,
                        target.provider_name.as_deref(),
                        *cache_safe,
                    );
                }
                if let Some((_, previous_model)) = context_relay_previous
                    .as_ref()
                    .filter(|previous| context_relay_target_changed(previous, target))
                {
                    if inject_context_relay_handoff(
                        &mut attempt_parsed,
                        protocol,
                        previous_model,
                        &target.model,
                        context_relay_handoff.as_ref(),
                    )
                    .is_err()
                    {
                        return error(
                            StatusCode::BAD_REQUEST,
                            "Context relay is incompatible with this request body",
                        );
                    }
                }
                if attempt_protocol == ProviderProtocol::Antigravity {
                    if let Some(project) = attempt_agy_project
                        .as_deref()
                        .or(target.antigravity_project.as_deref())
                    {
                        attempt_parsed["project"] = serde_json::Value::String(project.to_owned());
                    }
                }
                // Seam 1 of the client translator: the attempt translates
                // from the OpenAI chat form of the client's request.
                if let Some(hub) = client_translator.request(
                    &attempt_parsed,
                    &target.model,
                    client_translation::HubTarget {
                        preserve_cache_control: attempt_protocol == ProviderProtocol::OpenAi
                            && cache_policy
                                .preserves(target.provider_name.as_deref().unwrap_or_default()),
                        responses_target: translate_responses,
                        provider: target.provider_name.as_deref(),
                        copilot_client,
                        gemini_stream: accounting_stream,
                    },
                ) {
                    attempt_parsed = hub;
                    attempt_hub = Some(attempt_parsed.clone());
                } else if client_translator.is_active() {
                    // The body this attempt rewrote has no chat form: it is
                    // never sent in the client's own form to a chat account.
                    return match client_translator.refusal(&attempt_parsed) {
                        Some(refusal) => refusal.into_response(),
                        None => error(StatusCode::BAD_REQUEST, "Invalid JSON request"),
                    };
                }
                let encoded = if translate_antigravity {
                    antigravity_translation::routed_request(
                        &attempt_parsed,
                        &target.model,
                        attempt_agy_project
                            .as_deref()
                            .or(target.antigravity_project.as_deref()),
                        attempt_signatures.as_ref().map(|stored| {
                            antigravity_translation::Signatures {
                                stored,
                                mode: signature_cache_mode,
                            }
                        }),
                        attempt_agy_session,
                    )
                    .and_then(|mut value| {
                        apply_target_payload_rules(
                            &mut value,
                            payload_rules.as_deref(),
                            target,
                            Some("antigravity"),
                        );
                        serde_json::to_vec(&value).map_err(|_| ())
                    })
                } else if translate_gemini {
                    // Legacy openaiToGeminiRequest as the legacy registers it:
                    // a tool call is replayed with its stored thought signature,
                    // and one without is sent as context text. Vertex's function
                    // call and response messages take no id.
                    gemini_translation::request(
                        &attempt_parsed,
                        &target.model,
                        gemini_translation::RequestOptions::gemini(
                            vertex::is_vertex(target.provider_name.as_deref()),
                            attempt_signatures.as_ref().map(|stored| {
                                antigravity_translation::Signatures {
                                    stored,
                                    mode: signature_cache_mode,
                                }
                            }),
                        ),
                    )
                    .and_then(|translated| {
                        let mut value = translated.body;
                        apply_target_payload_rules(
                            &mut value,
                            payload_rules.as_deref(),
                            target,
                            Some("gemini"),
                        );
                        serde_json::to_vec(&value).map_err(|_| ())
                    })
                } else if translate_responses {
                    // Legacy openaiToOpenAIResponsesRequest: the upstream is always
                    // streamed, and the answer is folded or translated back.
                    let mut value = responses_request::openai_to_responses_request(
                        &serde_json::Value::String(target.model.clone()),
                        &attempt_parsed,
                        false,
                        target.provider_name.as_deref(),
                        &mut responses_request::generate_tool_call_id,
                    );
                    apply_target_payload_rules(
                        &mut value,
                        payload_rules.as_deref(),
                        target,
                        Some("openai-responses"),
                    );
                    serde_json::to_vec(&value).map_err(|_| ())
                } else if translate_anthropic {
                    // Legacy applyKimiCodingThinking: a Kimi account maps the
                    // client's thinking fields onto the Messages body.
                    let kimi_thinking = kimi_coding::take_translated_thinking(
                        &mut attempt_parsed,
                        target.provider_name.as_deref(),
                    );
                    translation::routed_request(
                        &attempt_parsed,
                        &target.model,
                        budget_output_cap,
                        target.provider_name.as_deref(),
                        cache_policy,
                    )
                    .and_then(|(mut value, names)| {
                        anthropic_names = Some(names);
                        kimi_coding::apply_translated_thinking(&mut value, kimi_thinking.as_ref());
                        claude_adaptive_thinking::normalize_attempt_body(
                            &mut value,
                            &target.model,
                            target.provider_name.as_deref(),
                        );
                        apply_target_payload_rules(
                            &mut value,
                            payload_rules.as_deref(),
                            target,
                            Some("claude"),
                        );
                        serde_json::to_vec(&value).map_err(|_| ())
                    })
                } else {
                    if attempt_protocol != ProviderProtocol::Gemini {
                        attempt_parsed["model"] = serde_json::Value::String(target.model.clone());
                    }
                    // Legacy normalizeAttemptBody: the model-keyed thinking and
                    // tool-choice guards for the model actually called.
                    claude_adaptive_thinking::normalize_attempt_body(
                        &mut attempt_parsed,
                        &target.model,
                        target.provider_name.as_deref(),
                    );
                    apply_target_payload_rules(
                        &mut attempt_parsed,
                        payload_rules.as_deref(),
                        target,
                        payload_rule_format(attempt_protocol),
                    );
                    if attempt_protocol == ProviderProtocol::OpenAi {
                        apply_openai_target_rules(
                            &mut attempt_parsed,
                            target.provider_name.as_deref(),
                            &target.model,
                            OpenAiModelCompat {
                                normalize_tool_call_id: target.normalize_tool_call_id,
                                preserve_developer_role: target.preserve_developer_role,
                                preserve_video_url: target.preserve_video_url,
                            },
                            cache_policy,
                        );
                    }
                    serde_json::to_vec(&attempt_parsed).map_err(|_| ())
                };
                let payload = match encoded {
                    Ok(value) => value,
                    Err(_) => {
                        // Legacy chatCore runOnError on a translation failure.
                        if let Some(control) = state
                            .control_plane
                            .as_ref()
                            .filter(|control| control.plugins_listen("onError"))
                        {
                            let ctx = control_plane::plugins_api::request_context(
                                request_logger
                                    .as_ref()
                                    .map(|logger| logger.request_id.as_str()),
                                &attempt_parsed,
                                &target.model,
                                target.provider_name.as_deref(),
                                policy
                                    .identity()
                                    .map(|identity| (&*identity.id, &*identity.name)),
                                &original_headers,
                            );
                            control.plugin_on_error(ctx, "Invalid JSON request").await;
                        }
                        return error(StatusCode::BAD_REQUEST, "Invalid JSON request");
                    }
                };
                (
                    &target.client,
                    &target.upstream,
                    &target.provider_key,
                    payload,
                )
            }
            None => {
                // The budget's adjustments of an unrouted request.
                let budget_rewrote = !budget_adjustments.is_empty() || budget_body.is_some();
                if let Some(compacted) = budget_body {
                    parsed = compacted;
                }
                output_token_budget::apply(&mut parsed, &budget_adjustments);
                if let Some((text, cache_safe)) = memory_injection
                    .as_ref()
                    .filter(|_| !memory_unrouted_injected)
                {
                    memory::inject(
                        &mut parsed,
                        text,
                        live_provider
                            .as_ref()
                            .and_then(|provider| provider.provider_name.as_deref()),
                        *cache_safe,
                    );
                    memory_unrouted_injected = true;
                }
                if protocol == ProviderProtocol::Antigravity {
                    if let Some(project) = live_provider
                        .as_ref()
                        .and_then(|provider| provider.antigravity_project.as_deref())
                    {
                        parsed["project"] = serde_json::Value::String(project.to_owned());
                    }
                }
                // The active provider's Chat Completions requests get the same
                // legacy rules as routed targets, without per-model flags.
                let live_openai_provider = live_provider
                    .as_ref()
                    .filter(|_| protocol == ProviderProtocol::OpenAi)
                    .and_then(|provider| provider.provider_name.as_deref());
                let payload = if let Some(provider) = live_openai_provider {
                    let mut live_parsed = parsed.clone();
                    let model = live_parsed
                        .get("model")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    apply_provider_payload_rules(
                        &mut live_parsed,
                        payload_rules.as_deref(),
                        Some(provider),
                        &model,
                        payload_rule_format(protocol),
                    );
                    apply_openai_target_rules(
                        &mut live_parsed,
                        Some(provider),
                        &model,
                        OpenAiModelCompat::default(),
                        cache_policy,
                    );
                    match serde_json::to_vec(&live_parsed) {
                        Ok(payload) => payload,
                        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid JSON request"),
                    }
                } else if state.product_client_keys
                    || body_redacted
                    || budget_rewrote
                    || memory_unrouted_injected
                {
                    match serde_json::to_vec(&parsed) {
                        Ok(payload) => payload,
                        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid JSON request"),
                    }
                } else {
                    body.to_vec()
                };
                if let Some(live) = &live_provider {
                    (
                        live_proxy_client.as_ref().unwrap_or(&live.client),
                        &live.upstream,
                        &live.provider_key,
                        payload,
                    )
                } else {
                    let provider_key = if product_access.is_some() && product_index > 0 {
                        &state.product_fallbacks[product_index - 1].provider_key
                    } else {
                        &state.provider_key
                    };
                    (&state.client, &state.upstream, provider_key, payload)
                }
            }
        };
        if attempt_antigravity {
            payload = match antigravity_payload(
                &payload,
                state.antigravity_credits_mode == AntigravityCreditsMode::Always,
                attempt_agy_session,
            ) {
                Ok(payload) => payload,
                Err(()) => {
                    return error(StatusCode::BAD_REQUEST, "Invalid Antigravity JSON request")
                }
            };
        }
        // Legacy applyResponsesPreviousResponseIdPolicy on this attempt's body.
        if parsed.get("previous_response_id").is_some() {
            if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&payload) {
                if previous_response_id_mode.apply(
                    &mut value,
                    protocol == ProviderProtocol::OpenAiResponses,
                    attempt_protocol == ProviderProtocol::OpenAiResponses,
                    target
                        .and_then(|target| target.codex_account.as_deref())
                        .or_else(|| {
                            live_provider
                                .as_ref()
                                .and_then(|provider| provider.codex_account.as_deref())
                        })
                        .is_some_and(|account| account.store_enabled),
                ) {
                    match serde_json::to_vec(&value) {
                        Ok(stripped) => payload = stripped,
                        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid JSON request"),
                    }
                }
            }
        }
        // A Codex account serves Responses requests natively and Chat Completions
        // requests translated to Responses.
        let codex_attempt = matches!(
            attempt_protocol,
            ProviderProtocol::OpenAiResponses | ProviderProtocol::OpenAiToResponses
        ) && target
            .and_then(|target| target.provider_name.as_deref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.provider_name.as_deref())
            })
            == Some("codex");
        let codex_account = target
            .and_then(|target| target.codex_account.as_deref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.codex_account.as_deref())
            });
        let codex_account_id = codex_account.and_then(|account| account.account_id.as_deref());
        // Legacy withCodexFingerprintCredentials: one client identity for the
        // attempt's headers and body, keyed by the connection.
        let codex_connection = target
            .and_then(|target| target.provider_id.as_deref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.provider_id.as_deref())
            });
        let codex_fingerprint =
            codex_account.map_or(&serde_json::Value::Null, |account| &account.fingerprint);
        let attempt_identity = codex_attempt
            .then(|| {
                codex_identity::for_attempt(
                    &original_headers,
                    codex_fingerprint,
                    codex_connection,
                    responses_compact,
                )
            })
            .flatten();
        // Legacy CodexExecutor: the backend only streams, so a client that
        // asked for one object gets the stream folded back.
        // A compaction answer is already one JSON object.
        let codex_translated =
            codex_attempt && attempt_protocol == ProviderProtocol::OpenAiToResponses;
        // A translated answer goes back through the Responses adapter instead.
        let codex_folded = codex_attempt
            && !codex_translated
            && !responses_compact
            && parsed.get("stream").and_then(serde_json::Value::as_bool) != Some(true);
        if codex_attempt {
            let mut recorded_tier = "standard";
            let shaped = serde_json::from_slice::<serde_json::Value>(&payload)
                .map_err(|_| ())
                .and_then(|mut value| {
                    let routed = target.map_or(model.as_str(), |target| target.model.as_str());
                    let shape = if responses_compact {
                        codex_request::shape_compact_passthrough
                    } else if codex_translated {
                        codex_request::shape_translated
                    } else {
                        codex_request::shape_passthrough
                    };
                    shape(&mut value, routed, codex_account, &codex_service_tier)?;
                    recorded_tier = codex_request::recorded_service_tier(&value);
                    if let (Some(body), Some(identity)) =
                        (value.as_object_mut(), attempt_identity.as_ref())
                    {
                        codex_identity::apply_client_metadata(body, identity);
                    }
                    serde_json::to_vec(&value).map_err(|_| ())
                });
            payload = match shaped {
                Ok(payload) => payload,
                Err(()) => return error(StatusCode::BAD_REQUEST, "Invalid Codex request body"),
            };
            // Legacy resolveEffectiveServiceTier: the outbound Codex tier is
            // what the usage ledger records.
            if let Some(UsageAttempt::Native { attribution, .. }) = accounting_attempt.as_mut() {
                attribution.service_tier = Some(recorded_tier);
            }
        }
        // Legacy registry forceStream: the Cline API only streams, so a client
        // that asked for one object is sent streaming and folded back.
        let cline_attempt = attempt_protocol == ProviderProtocol::OpenAi
            && target
                .and_then(|target| target.provider_name.as_deref())
                .or_else(|| {
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_name.as_deref())
                })
                == Some("cline");
        let mut cline_folded = false;
        if cline_attempt {
            if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&payload) {
                if cline::force_stream(&mut value) {
                    match serde_json::to_vec(&value) {
                        Ok(forced) => {
                            payload = forced;
                            cline_folded = true;
                        }
                        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid request body"),
                    }
                }
            }
        }
        // Legacy CodeBuddy executors: both gateways only stream, so the shaped
        // request goes streaming and a client that asked for one object gets
        // the stream folded back like a Cline answer.
        let codebuddy_edition = if attempt_protocol == ProviderProtocol::OpenAi {
            codebuddy::Edition::of(
                target
                    .and_then(|target| target.provider_name.as_deref())
                    .or_else(|| {
                        live_provider
                            .as_ref()
                            .and_then(|provider| provider.provider_name.as_deref())
                    }),
            )
        } else {
            None
        };
        if let Some(edition) = codebuddy_edition {
            let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                return error(StatusCode::BAD_REQUEST, "Invalid request body");
            };
            cline_folded |= edition.shape(&mut value);
            payload = match serde_json::to_vec(&value) {
                Ok(shaped) => shaped,
                Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid request body"),
            };
        }
        let codebuddy_headers = codebuddy_edition.map(|edition| {
            edition.headers(parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true))
        });
        // Legacy KiroExecutor: the chat request is translated to a
        // CodeWhisperer conversation and the event stream answer back; a
        // client that asked for one object gets the stream folded.
        let kiro_attempt = attempt_protocol == ProviderProtocol::OpenAi
            && target
                .and_then(|target| target.provider_name.as_deref())
                .or_else(|| {
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_name.as_deref())
                })
                == Some("kiro");
        let kiro_account = target
            .and_then(|target| target.kiro_account.clone())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.kiro_account.clone())
            })
            .unwrap_or_default();
        let kiro_model = target.map_or(model.as_str(), |target| target.model.as_str());
        let mut kiro_folded = false;
        let mut kiro_thinking = false;
        let mut kiro_tool_names: Vec<(String, String)> = Vec::new();
        if kiro_attempt {
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                return error(StatusCode::BAD_REQUEST, "Invalid request body");
            };
            // The client's member order, which re-serialized tool results keep.
            let ordered = serde_json::from_slice::<kiro_eventstream::JsJson>(&payload).ok();
            kiro_folded = value.get("stream").and_then(serde_json::Value::as_bool) != Some(true);
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| {
                    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
                });
            let mut translated = match kiro::build_payload(
                &value,
                kiro_model,
                kiro_account.profile_arn.as_deref(),
                now_ms,
                Some(attempt_hub.as_ref().unwrap_or(&parsed)),
                ordered.as_ref(),
            ) {
                Ok(translated) => translated,
                Err(message) => return error(StatusCode::BAD_REQUEST, message),
            };
            kiro_tool_names = kiro::sanitize_tools(&mut translated);
            kiro_thinking = kiro::thinking_expected(&translated);
            payload = match serde_json::to_vec(&translated) {
                Ok(payload) => payload,
                Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid request body"),
            };
        }
        // Legacy CursorExecutor: the chat request becomes one agent.v1 run
        // request over Cursor's bidirectional HTTP/2 Connect RPC, answered as
        // OpenAI chunks or one completion.
        let cursor_attempt = attempt_protocol == ProviderProtocol::OpenAi
            && target
                .and_then(|target| target.provider_name.as_deref())
                .or_else(|| {
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_name.as_deref())
                })
                == Some("cursor");
        let mut cursor_turn = None;
        let cursor_ghost_off = target.map_or_else(
            || {
                live_provider
                    .as_ref()
                    .is_some_and(|provider| provider.cursor_ghost_off)
            },
            |target| target.cursor_ghost_off,
        );
        if cursor_attempt {
            // Legacy resolveCursorImages: the user turns' image_url parts,
            // decoded or fetched through the outbound guard and prepared; an
            // unusable image is the legacy sanitized 400.
            let images = match cursor_images::resolve(&payload).await {
                Ok(images) => images,
                Err(message) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({"error": {"message": message, "type": "invalid_request_error"}})),
                    )
                        .into_response()
                }
            };
            match cursor::prepare(
                &payload,
                target.map_or(model.as_str(), |target| target.model.as_str()),
                &images,
            ) {
                Ok(turn) => cursor_turn = Some(turn),
                Err(message) => return error(StatusCode::BAD_REQUEST, message),
            }
        }
        // Legacy KimiExecutor.transformRequest: the tool message names and the
        // thinking policy of the protocol the Kimi account is reached with.
        let kimi_attempt = matches!(
            attempt_protocol,
            ProviderProtocol::OpenAi
                | ProviderProtocol::Anthropic
                | ProviderProtocol::OpenAiToAnthropic
        ) && kimi_coding::is_kimi_coding(
            target
                .and_then(|target| target.provider_name.as_deref())
                .or_else(|| {
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_name.as_deref())
                }),
        );
        if kimi_attempt {
            payload = match kimi_coding::shape_payload(
                &payload,
                attempt_protocol == ProviderProtocol::OpenAi,
                target.map_or(model.as_str(), |target| target.model.as_str()),
            ) {
                Ok(payload) => payload,
                Err(()) => return error(StatusCode::BAD_REQUEST, "Invalid request body"),
            };
        }
        // Legacy GitlabExecutor: the chat request becomes one Code Suggestions
        // generation request (the messages flattened into one prompt), and the
        // completion is answered as OpenAI chunks or one completion.
        let gitlab_attempt = attempt_protocol == ProviderProtocol::OpenAi
            && matches!(
                target
                    .and_then(|target| target.provider_name.as_deref())
                    .or_else(|| {
                        live_provider
                            .as_ref()
                            .and_then(|provider| provider.provider_name.as_deref())
                    }),
                Some("gitlab-duo" | "gitlab")
            )
            && url.path().ends_with(gitlab_duo::COMPLETIONS_PATH);
        let mut gitlab_stream = false;
        if gitlab_attempt {
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                return error(StatusCode::BAD_REQUEST, "Invalid request body");
            };
            if let Some(message) = gitlab_duo::refusal(&value) {
                return error(StatusCode::BAD_REQUEST, message);
            }
            gitlab_stream = value.get("stream").and_then(serde_json::Value::as_bool) == Some(true);
            // The adopted account carries no file context: the legacy defaults apply.
            payload = match serde_json::to_vec(&gitlab_duo::request_body(
                &value,
                &serde_json::Value::Null,
            )) {
                Ok(payload) => payload,
                Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid request body"),
            };
        }
        // Legacy buildMonolithHeaders: a JSON answer, assigned over the client's Accept.
        let gitlab_headers = gitlab_attempt.then(|| {
            let mut headers = HeaderMap::new();
            headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
            headers
        });
        // Legacy QoderExecutor: a DashScope key goes to DashScope's
        // OpenAI-compatible endpoint with the Qwen Code identity, the model
        // mapped and a forced tool choice neutralised while thinking.
        let qoder_provider = target
            .and_then(|target| target.provider_name.as_deref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.provider_name.as_deref())
            });
        let qoder_attempt =
            attempt_protocol == ProviderProtocol::OpenAi && qoder_provider == Some("qoder");
        if qoder_attempt {
            let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                return error(StatusCode::BAD_REQUEST, "Invalid request body");
            };
            qoder::shape_body(
                &mut value,
                target.map_or(model.as_str(), |target| target.model.as_str()),
            );
            payload = match serde_json::to_vec(&value) {
                Ok(payload) => payload,
                Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid request body"),
            };
        }
        // Legacy VertexExecutor.execute: a Claude model's rawPredict body names
        // anthropic_version and no model; a streamed request answered with one
        // JSON body is replayed as the Anthropic event stream.
        let vertex_claude_attempt = attempt_protocol == ProviderProtocol::OpenAiToAnthropic
            && vertex::is_vertex(qoder_provider);
        let mut vertex_claude_stream = false;
        if vertex_claude_attempt {
            let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                return error(StatusCode::BAD_REQUEST, "Invalid request body");
            };
            vertex_claude_stream =
                value.get("stream").and_then(serde_json::Value::as_bool) == Some(true);
            vertex::shape_claude_body(
                &mut value,
                target.map_or(model.as_str(), |target| target.model.as_str()),
            );
            payload = match serde_json::to_vec(&value) {
                Ok(payload) => payload,
                Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid request body"),
            };
        }
        // A Vertex Mistral model streams at streamRawPredict.
        let vertex_stream_attempt = attempt_protocol == ProviderProtocol::OpenAi
            && vertex::is_vertex(qoder_provider)
            && serde_json::from_slice::<serde_json::Value>(&payload)
                .ok()
                .and_then(|value| value.get("stream").and_then(serde_json::Value::as_bool))
                == Some(true);
        // Legacy QoderCnExecutor: the chat request becomes one signed,
        // Encode=1 agent-chat payload built from the account's live model
        // config; the envelope stream answers as OpenAI chunks or one
        // completion.
        let qoder_cn_attempt =
            attempt_protocol == ProviderProtocol::OpenAi && qoder_provider == Some("qoder-cn");
        let mut qoder_cn_request: Option<(HeaderMap, String, bool)> = None;
        if qoder_cn_attempt {
            let provider_id = target
                .and_then(|target| target.provider_id.as_deref())
                .or_else(|| {
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_id.as_deref())
                })
                .unwrap_or_default();
            let account = match &state.control_plane {
                Some(control) => control.qoder_cn_account(provider_id).await,
                None => qoder_cn::Account::default(),
            };
            match qoder_cn::prepare(
                client,
                url,
                provider_key.to_str().unwrap_or_default(),
                &account,
                &payload,
                target.map_or(model.as_str(), |target| target.model.as_str()),
            )
            .await
            {
                Ok(prepared) => {
                    payload = prepared.body;
                    qoder_cn_request = Some((prepared.headers, prepared.model, prepared.fold));
                }
                Err(failure) => {
                    if failure.status != 400 && offset + 1 < attempts {
                        continue;
                    }
                    return error(
                        StatusCode::from_u16(failure.status).unwrap_or(StatusCode::BAD_GATEWAY),
                        failure.message,
                    );
                }
            }
        }
        // Legacy MuseSparkWebExecutor: a Meta AI web session answers over
        // GraphQL and the gateway WebSocket.
        let mut muse_spark_turn = None;
        if attempt_protocol == ProviderProtocol::OpenAi
            && target
                .and_then(|target| target.provider_name.as_deref())
                .or_else(|| {
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_name.as_deref())
                })
                == Some("muse-spark-web")
        {
            match muse_spark_web::prepare(
                &payload,
                target.map_or(model.as_str(), |target| target.model.as_str()),
            ) {
                Ok(turn) => muse_spark_turn = Some(turn),
                Err(message) => return error(StatusCode::BAD_REQUEST, message),
            }
        }
        let kiro_headers = if kiro_attempt {
            match request_uuid_v4() {
                Ok(invocation) => Some(kiro_account.headers(&invocation)),
                Err(()) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Kiro request identity unavailable",
                    )
                }
            }
        } else {
            None
        };
        if attempt_protocol == ProviderProtocol::AntigravityImages {
            let routed = target.map_or(model.as_str(), |target| target.model.as_str());
            let project = target.and_then(|target| target.antigravity_project.as_deref());
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis());
            let Some(request_id) = image_generation::antigravity_request_id(now) else {
                return error(StatusCode::SERVICE_UNAVAILABLE, "Random source unavailable");
            };
            let shaped = serde_json::from_slice::<serde_json::Value>(&payload)
                .map_err(|_| "Invalid JSON body".to_owned())
                .and_then(|value| {
                    image_generation::antigravity_request_body(
                        &value,
                        routed,
                        project,
                        &requested_model,
                        &request_id,
                    )
                });
            payload = match shaped {
                Ok(payload) => payload,
                Err(message) => return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error": {"message": message, "type": "proxy_error"}})),
                )
                    .into_response(),
            };
        }
        let mut codex_image_output = None;
        if codex_image {
            let routed = target.map_or(model.as_str(), |target| target.model.as_str());
            let edit = if protocol == ProviderProtocol::OpenAiImageEdits {
                let Some(edit) = codex_edit.as_ref() else {
                    return error(StatusCode::BAD_REQUEST, image_edit::INVALID_BODY);
                };
                Some(edit)
            } else {
                None
            };
            match codex_images::shape(&payload, routed, &requested_model, edit) {
                Ok((body, output)) => {
                    payload = body;
                    codex_image_output = Some(output);
                }
                Err(message) => return legacy_error_response(StatusCode::BAD_REQUEST, &message),
            }
        } else if attempt_protocol == ProviderProtocol::OpenAiImages {
            let routed = target.map_or(model.as_str(), |target| target.model.as_str());
            let shaped = serde_json::from_slice::<serde_json::Value>(&payload)
                .map_err(|_| "Invalid JSON body".to_owned())
                .and_then(|value| {
                    if target
                        .and_then(|target| target.provider_name.as_deref())
                        .is_some_and(image_generation::is_cloudflare)
                    {
                        image_generation::cloudflare_request_body(&value, &requested_model)
                    } else {
                        image_generation::request_body(&value, routed, &requested_model)
                    }
                });
            payload = match shaped {
                Ok(payload) => payload,
                Err(message) => return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error": {"message": message, "type": "proxy_error"}})),
                )
                    .into_response(),
            };
        }
        if !codex_image && attempt_protocol == ProviderProtocol::OpenAiImageEdits {
            let routed = target.map_or(model.as_str(), |target| target.model.as_str());
            payload = match image_edit::attempt_body(&payload, routed) {
                Ok(payload) => payload,
                Err(message) => return error(StatusCode::BAD_REQUEST, message),
            };
        }
        // Legacy handleAudioTranslation: the upload goes upstream as a
        // multipart form naming the routed model.
        let mut upstream_content_type = HeaderValue::from_static("application/json");
        // Legacy handleAudioTranscription: OpenRouter takes its JSON, the
        // OpenAI-compatible providers the upload again as multipart, and the
        // other provider formats run their own exchange in place of the send.
        let mut transcription_flow = None;
        if attempt_protocol == ProviderProtocol::OpenAiTranscriptions {
            let routed = target.map_or(model.as_str(), |target| target.model.as_str());
            let transcription_provider = target
                .and_then(|target| target.provider_name.as_deref())
                .or_else(|| {
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_name.as_deref())
                });
            let multipart =
                transcription_provider.is_some_and(audio_transcription::serves_multipart);
            if let Some(provider) =
                transcription_provider.filter(|&provider| transcription_providers::serves(provider))
            {
                let Some(base_url) = transcription_providers::base_url(provider, url) else {
                    return error(StatusCode::BAD_REQUEST, "Invalid multipart body");
                };
                let key = provider_key.to_str().unwrap_or_default();
                // A Vertex Express account sends its key as the `key` query.
                let query_key = target
                    .map(|target| target.auth_scheme)
                    .or_else(|| live_provider.as_ref().map(|provider| provider.auth_scheme))
                    == Some(ProviderAuthScheme::QueryKey);
                transcription_flow = Some(transcription_providers::Request {
                    provider: provider.to_owned(),
                    base_url,
                    key: key.strip_prefix("Bearer ").unwrap_or(key).to_owned(),
                    model: routed.to_owned(),
                    payload: payload.clone(),
                    query_key,
                });
            }
            let (body, content_type) =
                match audio_transcription::attempt_body(&payload, routed, multipart) {
                    Ok(built) => built,
                    Err(message) => return error(StatusCode::BAD_REQUEST, message),
                };
            if let Some(content_type) = content_type {
                let Ok(content_type) = HeaderValue::from_str(&content_type) else {
                    return error(StatusCode::BAD_REQUEST, "Invalid multipart body");
                };
                upstream_content_type = content_type;
            }
            payload = body;
        }
        if attempt_protocol == ProviderProtocol::OpenAiTranslations {
            let routed = target.map_or(model.as_str(), |target| target.model.as_str());
            let built = audio_translation::boundary()
                .and_then(|boundary| audio_translation::attempt_body(&payload, routed, &boundary));
            let (body, content_type) = match built {
                Ok(built) => built,
                Err(message) => return error(StatusCode::BAD_REQUEST, message),
            };
            let Ok(content_type) = HeaderValue::from_str(&content_type) else {
                return error(StatusCode::BAD_REQUEST, "Invalid multipart form data");
            };
            payload = body;
            upstream_content_type = content_type;
        }
        let claude_identity = target
            .and_then(|target| target.claude_identity.as_deref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.claude_identity.as_deref())
            });
        let attempt_provider_name = target
            .and_then(|target| target.provider_name.as_deref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.provider_name.as_deref())
            });
        let attempt_provider_id = target
            .and_then(|target| target.provider_id.as_deref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.provider_id.as_deref())
            });
        // Legacy handleAudioSpeech: the validated request becomes the chosen
        // provider's request, a speech-only provider's own body, URL and
        // authentication, else the OpenAI-compatible default for the routed
        // model.
        let mut speech_attempt = None;
        let mut speech_headers = None;
        // Legacy handleAudioSpeech branches whose request or answer the router
        // shapes itself (Hyperbolic, NVIDIA, Hugging Face, Inworld).
        let mut speech_flow = None;
        if attempt_protocol == ProviderProtocol::OpenAiSpeech {
            let routed = target.map_or(model.as_str(), |target| target.model.as_str());
            let key = provider_key.to_str().unwrap_or_default();
            let key = key.strip_prefix("Bearer ").unwrap_or(key);
            // A Vertex Express account sends its key as the `key` query.
            let query_key = target
                .map(|target| target.auth_scheme)
                .or_else(|| live_provider.as_ref().map(|provider| provider.auth_scheme))
                == Some(ProviderAuthScheme::QueryKey);
            let shaped = attempt_provider_name.and_then(|provider| {
                if provider == "vertex" {
                    Some(speech_providers::vertex_flow(
                        &payload, routed, key, query_key, url,
                    ))
                } else {
                    speech_providers::flow(provider, &payload, routed, key, url)
                }
            });
            match shaped {
                Some(Ok(shaped)) => speech_flow = Some(shaped),
                Some(Err((status, message))) => {
                    return legacy_error_response(
                        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
                        &message,
                    )
                }
                None => {}
            }
            match attempt_provider_name
                .filter(|_| speech_flow.is_none())
                .and_then(|provider| speech_providers::attempt(provider, &payload, routed, key))
            {
                Some(Ok(mut shaped)) => {
                    let Some(headers) = shaped.header_map() else {
                        return error(StatusCode::BAD_REQUEST, audio_speech::INVALID_REQUEST);
                    };
                    payload = std::mem::take(&mut shaped.body);
                    speech_headers = Some(headers);
                    speech_attempt = Some(shaped);
                }
                Some(Err(message)) => {
                    return legacy_error_response(StatusCode::BAD_REQUEST, &message)
                }
                None => {
                    payload = match audio_speech::attempt_body(&payload, routed) {
                        Ok(payload) => payload,
                        Err(message) => return error(StatusCode::BAD_REQUEST, message),
                    };
                }
            }
        }
        // Legacy translator applyReasoningInputPolicy: the Responses body sent
        // to Muse Code carries replayed reasoning as opaque state only.
        if attempt_provider_name == Some("muse-code")
            && matches!(
                attempt_protocol,
                ProviderProtocol::OpenAiResponses | ProviderProtocol::OpenAiToResponses
            )
        {
            payload = match muse_code::apply_reasoning_policy(&payload) {
                Ok(payload) => payload,
                Err(()) => return error(StatusCode::BAD_REQUEST, "Invalid Muse Code request body"),
            };
        }
        if let Some(identity) = claude_identity {
            if !matches!(
                attempt_protocol,
                ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic
            ) {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Claude OAuth protocol is incompatible with this route",
                );
            }
            payload = match claude_cli_payload(&payload, identity) {
                Ok(payload) => payload,
                Err(()) => {
                    return error(
                        StatusCode::BAD_REQUEST,
                        "Claude OAuth requires a compatible Anthropic request body",
                    )
                }
            };
        }
        let claude_request_id = if claude_identity.is_some() {
            match request_uuid_v4() {
                Ok(value) => Some(value),
                Err(()) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Claude request identity unavailable",
                    )
                }
            }
        } else {
            None
        };
        let mut target_url = url.clone();
        // Legacy speech handlers: ElevenLabs' voice path, Deepgram's model query.
        if let Some(shaped) = &speech_attempt {
            shaped.apply_url(&mut target_url);
        }
        // Legacy CHAT_URL: the CN agent chat answers on its fixed query.
        if qoder_cn_attempt {
            target_url.set_query(Some(qoder_cn::CHAT_QUERY));
        }
        // Legacy CodexExecutor.buildUrl: compaction goes to /responses/compact.
        if codex_attempt && responses_compact {
            let base = target_url.path().trim_end_matches('/').to_owned();
            let path = if base.ends_with("/responses") {
                format!("{base}/compact")
            } else {
                format!("{base}/responses/compact")
            };
            target_url.set_path(&path);
        }
        if direct_product_model && protocol == ProviderProtocol::OpenAiEmbeddings {
            let Some(prefix) = target_url.path().strip_suffix("/chat/completions") else {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Product provider does not expose a compatible embeddings endpoint",
                );
            };
            target_url.set_path(&format!("{prefix}/embeddings"));
        }
        if let (Some(target), Some((_, stream))) = (
            target.filter(|_| attempt_protocol == ProviderProtocol::Gemini),
            &gemini,
        ) {
            let action = if *stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            };
            target_url.set_path(&format!("{}/{}:{action}", url.path(), target.model));
            if *stream {
                target_url.set_query(Some("alt=sse"));
            }
        }
        // Legacy buildUrl of a Gemini-format provider: generateContent, or the
        // event stream of a streamed request.
        if let Some(target) = target.filter(|_| translate_gemini) {
            // A model is one path segment of the pinned endpoint.
            if target.model.contains('/')
                || matches!(target.model.as_str(), "." | "..")
                || !vertex::valid_model(&target.model, false)
            {
                return error(StatusCode::BAD_REQUEST, "Invalid Google target model");
            }
            let stream = parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true);
            let action = if stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            };
            target_url.set_path(&format!("{}/{}:{action}", url.path(), target.model));
            if stream {
                target_url.set_query(Some("alt=sse"));
            }
        }
        if attempt_antigravity {
            target_url.set_query(Some("alt=sse"));
        }
        if vertex_stream_attempt {
            vertex::apply_stream(&mut target_url, true);
        }
        // Legacy Kiro candidate endpoints: the branded gateway first where it
        // serves the account, then the account's CodeWhisperer runtime.
        let kiro_fallback = if kiro_attempt {
            kiro_account
                .gateway_before(&target_url)
                .map(|gateway| std::mem::replace(&mut target_url, gateway))
        } else {
            None
        };
        let auth_scheme = target
            .map(|target| target.auth_scheme)
            .or_else(|| live_provider.as_ref().map(|provider| provider.auth_scheme))
            .unwrap_or_else(|| {
                ProviderAuthScheme::Auto
                    .resolve(attempt_protocol)
                    .expect("built-in authentication must resolve")
            });
        let antigravity_project = attempt_antigravity
            .then(|| {
                attempt_agy_project
                    .as_deref()
                    .or_else(|| target.and_then(|target| target.antigravity_project.as_deref()))
                    .or_else(|| parsed.get("project").and_then(serde_json::Value::as_str))
                    .filter(|value| {
                        !value.is_empty()
                            && value.len() <= 256
                            && !value.chars().any(char::is_control)
                            && *value != "test-project"
                            && *value != "project-id"
                    })
                    .map(str::to_owned)
            })
            .flatten();
        let antigravity_profile = target
            .map(|target| target.antigravity_profile)
            .or_else(|| {
                live_provider
                    .as_ref()
                    .map(|provider| provider.antigravity_profile)
            })
            .unwrap_or(antigravity_headers::ClientProfile::Cli);
        // Keep the finite JSON upload replayable. Antigravity's official CLI
        // retries a project-scoped 403 once without x-goog-user-project because
        // consumer accounts can have a valid session but no permission to bill
        // the bootstrapped project.
        let build_upstream = |include_antigravity_project: bool, request_payload: &[u8]| {
            let mut upstream = client
                .post(target_url.clone())
                .header(header::CONTENT_TYPE, upstream_content_type.clone())
                .body(request_payload.to_vec());
            // A speech-only provider authenticates with its own headers.
            if speech_headers.is_none() {
                upstream = match auth_scheme {
                    ProviderAuthScheme::Bearer => {
                        upstream.header(header::AUTHORIZATION, provider_key.clone())
                    }
                    ProviderAuthScheme::XApiKey => {
                        upstream.header("x-api-key", provider_key.clone())
                    }
                    ProviderAuthScheme::XGoogApiKey => {
                        upstream.header("x-goog-api-key", provider_key.clone())
                    }
                    // Legacy Vertex Express: the key travels as the `key` query parameter.
                    ProviderAuthScheme::QueryKey => {
                        upstream.query(&[("key", provider_key.to_str().unwrap_or_default())])
                    }
                    ProviderAuthScheme::None => upstream,
                    ProviderAuthScheme::Auto => unreachable!("authentication was resolved"),
                };
            }
            upstream = github_copilot_headers(upstream, attempt_provider_name, attempt_provider_id);
            // Legacy applyClineAuthHeaders: the Cline client identification.
            if attempt_provider_name == Some("cline") {
                for (name, value) in cline::protocol_headers(&original_headers) {
                    upstream = upstream.header(name, value);
                }
            }
            if claude_identity.is_none() {
                match &anthropic_headers {
                    Some((version, beta)) => {
                        upstream = upstream.header("anthropic-version", version.clone());
                        if let Some(beta) = beta {
                            upstream = upstream.header("anthropic-beta", beta.clone());
                        }
                    }
                    None if translate_anthropic => {
                        upstream = upstream.header("anthropic-version", "2023-06-01");
                    }
                    None => {}
                }
            }
            if let Some(identity) = claude_identity {
                let mut beta = anthropic_headers
                    .as_ref()
                    .and_then(|(_, beta)| beta.as_ref())
                    .and_then(|beta| beta.to_str().ok())
                    .unwrap_or("")
                    .split(',')
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                if !beta.iter().any(|value| value == CLAUDE_OAUTH_BETA) {
                    beta.push(CLAUDE_OAUTH_BETA.to_owned());
                }
                upstream = upstream
                    .header("anthropic-version", "2023-06-01")
                    .header("anthropic-beta", beta.join(","))
                    .header("anthropic-dangerous-direct-browser-access", "true")
                    .header("x-app", "cli")
                    .header(header::USER_AGENT, CLAUDE_CLI_USER_AGENT)
                    .header("x-stainless-timeout", "600")
                    .header("x-claude-code-session-id", identity.session_id.as_ref());
                if let Some(request_id) = claude_request_id.as_deref() {
                    upstream = upstream.header("x-client-request-id", request_id);
                }
            }
            if attempt_antigravity {
                upstream = upstream.header(header::ACCEPT, "text/event-stream").header(
                    header::USER_AGENT,
                    antigravity_headers::request_user_agent(antigravity_profile),
                );
                if include_antigravity_project {
                    if let Some(project) = antigravity_project.as_deref() {
                        upstream = upstream.header("x-goog-user-project", project);
                    }
                }
            } else if attempt_protocol == ProviderProtocol::AntigravityImages {
                upstream = upstream.header(
                    header::USER_AGENT,
                    antigravity_headers::request_user_agent(antigravity_profile),
                );
            } else if codex_image {
                let workspace = image_account.and_then(|account| account.account_id.as_deref());
                for (name, value) in codex_request::headers(None, workspace) {
                    upstream = upstream.header(name, value);
                }
            } else if let Some(accept) = accept.as_ref().filter(|_| !codex_attempt) {
                upstream = upstream.header(header::ACCEPT, accept.clone());
            }
            // The Codex executor sends its own Accept and identity headers.
            if codex_attempt {
                for (name, value) in
                    codex_request::headers(codex_client_version.as_deref(), codex_account_id)
                {
                    // Legacy buildHeaders(stream = false) for compaction.
                    if responses_compact && name == "accept" {
                        upstream = upstream.header(header::ACCEPT, "application/json");
                        continue;
                    }
                    upstream = upstream.header(name, value);
                }
                // Legacy buildHeaders: the client's identity headers (`off`
                // mode), the converged identity, then the turn-state echo
                // unless another account minted it.
                let mut identity_headers = codex_identity::original_headers(
                    &original_headers,
                    codex_fingerprint,
                    responses_compact,
                );
                if let Some(identity) = attempt_identity.as_ref() {
                    codex_identity::apply_headers(&mut identity_headers, identity);
                }
                if let Some(echo) = codex_turn_state::echo(&original_headers, codex_connection) {
                    identity_headers.push((codex_turn_state::HEADER, echo));
                }
                // Assigned like the legacy header record: an identity value
                // replaces the one set above (session_id).
                let mut assigned = HeaderMap::new();
                for (name, value) in identity_headers {
                    if let Ok(value) = HeaderValue::from_str(&value) {
                        assigned.insert(name, value);
                    }
                }
                upstream = upstream.headers(assigned);
            }
            // Assigned: a speech-only provider's headers (PlayHT's Accept
            // replaces the client's).
            if let Some(headers) = speech_headers.as_ref() {
                upstream = upstream.headers(headers.clone());
            }
            // Assigned, so the Kiro event-stream Accept replaces the client's.
            if let Some(headers) = kiro_headers.as_ref() {
                upstream = upstream.headers(headers.clone());
            }
            // Assigned: the CodeBuddy client identity replaces the client's.
            if let Some(headers) = codebuddy_headers.as_ref() {
                upstream = upstream.headers(headers.clone());
            }
            // Legacy registry extraHeaders: the Muse CLI inference User-Agent.
            if attempt_provider_name == Some("muse-code") {
                upstream = upstream.headers(muse_code::inference_headers());
            }
            if let Some(headers) = gitlab_headers.as_ref() {
                upstream = upstream.headers(headers.clone());
            }
            // Assigned: the COSY Authorization replaces the bearer.
            if let Some((headers, _, _)) = qoder_cn_request.as_ref() {
                upstream = upstream.headers(headers.clone());
            }
            if qoder_attempt {
                upstream = upstream.headers(qoder::headers());
            }
            if let Some(headers) = target
                .map(|t| &t.custom_headers)
                .or_else(|| live_provider.as_ref().map(|p| &p.custom_headers))
            {
                upstream = upstream.headers(headers.clone());
            }
            // Legacy claudeFastMode: ask a paired CLIProxyAPI to route a
            // supported `claude` model to Anthropic Fast Mode.
            let (fast_provider, fast_model) = match target {
                Some(target) => (target.provider_name.as_deref(), target.model.as_str()),
                None => (
                    live_provider
                        .as_ref()
                        .and_then(|provider| provider.provider_name.as_deref()),
                    model.as_str(),
                ),
            };
            if fast_provider == Some("claude") && claude_fast_mode.applies_to(fast_model) {
                upstream = upstream.header("X-CPA-Force-Fast-Mode", "1");
            }
            upstream
        };
        let circuit = target
            .and_then(|target| target.circuit.as_ref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.circuit.as_ref())
            });
        // Legacy withRateLimit: an API-key connection waits for its turn in
        // its request queue; the slot is held until the upstream answers.
        // Legacy acquireConcurrencyGates and withRateLimit: the process-wide
        // and provider caps, the provider's default window and the
        // connection queue; each slot is held until the upstream answers.
        let admission = match &state.control_plane {
            Some(control) => {
                let connection = target.and_then(|target| target.provider_id.as_deref());
                let provider = target.and_then(|target| target.provider_name.as_deref());
                match control
                    .request_admission(connection, provider)
                    .await
                    .admit(connection, provider)
                    .await
                {
                    Ok(admission) => Some(admission),
                    Err(rejection) => {
                        saw_queue_rejection = Some(rejection);
                        continue;
                    }
                }
            }
            None => None,
        };
        let circuit_permit = if let Some(circuit) = circuit {
            match circuit.try_acquire().await {
                Ok(circuit::CircuitDecision::Permit(permit)) => Some(permit),
                Ok(circuit::CircuitDecision::Open { retry_after_ms }) => {
                    if let Some(target) = target {
                        record_route_outcome(
                            &state,
                            route.map(|route| route.as_ref()),
                            target,
                            &model,
                            control_routes_authoritative,
                            false,
                        )
                        .await;
                    }
                    saw_open_circuit = true;
                    closest_circuit_retry_ms = Some(
                        closest_circuit_retry_ms
                            .map_or(retry_after_ms, |current| current.min(retry_after_ms)),
                    );
                    if offset + 1 == attempts && combo_wait_eligible {
                        if let Some(wait_ms) = combo_cooldown_wait_ms(
                            combo_cooldown_wait,
                            combo_wait_attempt,
                            combo_wait_budget_ms,
                            (0..attempts).filter_map(target_at),
                            combo_pass_dispatched,
                            combo_pass_retry_hint_ms,
                            closest_circuit_retry_ms,
                        )
                        .await
                        {
                            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                            combo_wait_attempt += 1;
                            combo_wait_budget_ms = combo_wait_budget_ms.saturating_sub(wait_ms);
                            restart_selection!();
                            continue;
                        }
                    }
                    continue;
                }
                Err(_) => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Provider health accounting unavailable",
                    )
                }
            }
        } else {
            None
        };
        // Legacy pendingRequests: the attempt shows in the in-flight view
        // while it holds its provider slot.
        let in_flight_entry = request_logger.as_ref().and_then(|logger| {
            let (provider_id, provider_name) = match target {
                Some(target) => (
                    target.provider_id.as_deref()?,
                    target.provider_name.as_deref(),
                ),
                None => {
                    let provider = live_provider.as_ref()?;
                    (
                        provider.provider_id.as_deref()?,
                        provider.provider_name.as_deref(),
                    )
                }
            };
            Some(logger.control.enter_in_flight(
                &logger.tenant_id,
                provider_id,
                provider_name,
                target.map_or(model.as_str(), |target| target.model.as_str()),
            ))
        });
        let load_guard = target
            .map(|target| target.in_flight.clone())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .map(|provider| provider.in_flight.clone())
            })
            .map(|counter| ProviderLoadGuard::new(counter).tracked(in_flight_entry));
        let mut include_antigravity_project = true;
        let attempt_started = std::time::Instant::now();
        if let Some(logger) = request_logger.as_ref() {
            logger.start_attempt(
                offset,
                target
                    .and_then(|target| target.provider_name.as_deref())
                    .or_else(|| {
                        live_provider
                            .as_ref()
                            .and_then(|provider| provider.provider_name.as_deref())
                    }),
                target.map_or(model.as_str(), |target| target.model.as_str()),
            );
        }
        // Legacy codexTransport = "websocket": the shaped request goes over the
        // Codex Responses WebSocket (not for compaction).
        let codex_websocket_attempt = codex_attempt
            && !responses_compact
            && codex_account.is_some_and(|account| account.websocket_transport);
        // Only regular JSON executor calls can safely be corrected and sent
        // again. Keep signed bodies and transport-specific frames untouched.
        let learning = if codex_websocket_attempt
            || (codex_attempt && responses_compact)
            || kiro_attempt
            || cursor_attempt
            || gitlab_attempt
            || qoder_cn_attempt
            || qoder_attempt
            || muse_spark_turn.is_some()
            || claude_identity.is_some()
        {
            None
        } else {
            learned_capabilities::Attempt::new(
                state.control_plane.as_ref(),
                route
                    .map(|r| &*r.tenant_id)
                    .or_else(|| live_provider.as_ref().map(|p| &*p.tenant_id)),
                attempt_connection.1,
                attempt_connection.0,
                target_model,
                attempt_protocol,
                &payload,
            )
        };
        if let Some(scope) = &learning {
            scope.apply(&mut payload).await;
        }
        let send_http = |include_project: bool, body: &[u8]| {
            let mut key = request_dedup::key(
                policy.identity().map(|identity| identity.id.as_ref()),
                target_url.as_str(),
                wants_stream,
                body,
            );
            if let (Some(scope), Some(key)) = (&learning, key.as_mut()) {
                scope.scope_dedup_key(key);
            }
            request_dedup::send(key, build_upstream(include_project, body))
        };
        let response = if let Some(output) = codex_image_output {
            let cap = match target {
                Some(target) => target.max_concurrent,
                None => live_provider.as_ref().and_then(|live| live.max_concurrent),
            };
            codex_images::execute(
                build_upstream(include_antigravity_project, &payload),
                output,
                load_guard.as_ref().map(|guard| guard.counter.clone()),
                cap,
            )
            .await
        } else if codex_websocket_attempt {
            Ok(codex_websocket::open(
                build_upstream(include_antigravity_project, &payload),
                HEADER_TIMEOUT,
            )
            .await)
        } else if let Some(flow) = speech_flow.take() {
            let allow_private = state
                .control_plane
                .as_ref()
                .is_some_and(|control| control.allows_private_targets());
            speech_providers::execute(flow, allow_private).await
        } else if let Some(flow) = transcription_flow.take() {
            let allow_private = state
                .control_plane
                .as_ref()
                .is_some_and(|control| control.allows_private_targets());
            transcription_providers::execute(flow, allow_private).await
        } else if let Some(turn) = cursor_turn.take() {
            let (cursor_client, built) =
                build_upstream(include_antigravity_project, &payload).build_split();
            match built {
                Ok(request) => {
                    let authorization = request
                        .headers()
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    // Legacy mergeUpstreamExtraHeaders on the HTTP/2 request.
                    let custom_headers = target
                        .map(|t| &t.custom_headers)
                        .or_else(|| live_provider.as_ref().map(|p| &p.custom_headers))
                        .cloned()
                        .unwrap_or_default();
                    cursor::execute(
                        &cursor_client,
                        request.url(),
                        attempt_provider_id.unwrap_or_default(),
                        &authorization,
                        turn,
                        HEADER_TIMEOUT,
                        cursor::Transport {
                            ghost: !cursor_ghost_off,
                            headers: custom_headers,
                            proxy: attempt_proxy.clone(),
                        },
                    )
                    .await
                }
                Err(_) => Err(false),
            }
        } else if let Some(turn) = muse_spark_turn.take() {
            let (muse_client, built) =
                build_upstream(include_antigravity_project, &payload).build_split();
            match built {
                Ok(request) => {
                    let authorization = request
                        .headers()
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    muse_spark_web::execute(
                        &muse_client,
                        request.url(),
                        attempt_provider_id.unwrap_or_default(),
                        &authorization,
                        turn,
                        HEADER_TIMEOUT,
                    )
                    .await
                }
                Err(_) => Err(false),
            }
        } else {
            send_http(include_antigravity_project, &payload).await
        };
        let response = match response {
            Ok(response)
                if response.status() == StatusCode::FORBIDDEN && antigravity_project.is_some() =>
            {
                include_antigravity_project = false;
                match tokio::time::timeout(
                    HEADER_TIMEOUT,
                    build_upstream(include_antigravity_project, &payload).send(),
                )
                .await
                {
                    Ok(Ok(response)) => Ok(response),
                    Ok(Err(_)) => Err(false),
                    Err(_) => Err(true),
                }
            }
            response => response,
        };
        // Legacy Kiro endpoint fallback: 401, 403, 404 or the gateway's
        // "profileArn is required" 400 retries at the CodeWhisperer runtime.
        let response = match (response, kiro_fallback.as_ref()) {
            (Ok(response), Some(regional)) if !response.status().is_success() => {
                let status = response.status();
                let mut retry = kiro::fallback_status(status.as_u16());
                let mut kept = Some(response);
                if !retry && status == StatusCode::BAD_REQUEST {
                    if let Some(original) = kept.take() {
                        let headers = original.headers().clone();
                        let body = original.bytes().await.unwrap_or_default();
                        retry = kiro::profile_arn_rejection(status.as_u16(), &body);
                        let mut rebuilt = axum::http::Response::new(reqwest::Body::from(body));
                        *rebuilt.status_mut() = status;
                        *rebuilt.headers_mut() = headers;
                        kept = Some(reqwest::Response::from(rebuilt));
                    }
                }
                match kept {
                    Some(kept) if !retry => Ok(kept),
                    _ => {
                        let (client, built) =
                            build_upstream(include_antigravity_project, &payload).build_split();
                        match built {
                            Ok(mut request) => {
                                *request.url_mut() = regional.clone();
                                match tokio::time::timeout(HEADER_TIMEOUT, client.execute(request))
                                    .await
                                {
                                    Ok(Ok(response)) => Ok(response),
                                    Ok(Err(_)) => Err(false),
                                    Err(_) => Err(true),
                                }
                            }
                            Err(_) => Err(false),
                        }
                    }
                }
            }
            (response, _) => response,
        };
        // Legacy noteProxyOutcome and the proxy dispatcher's transport
        // hooks: what the upstream answered through a registry proxy feeds
        // its health counters and set-aside memory.
        if let (Some(control), Some(egress)) =
            (state.control_plane.as_ref(), attempt_egress.as_ref())
        {
            let outcome = match &response {
                Ok(response) => {
                    control_plane::proxy_health::Outcome::Status(response.status().as_u16())
                }
                Err(false) => control_plane::proxy_health::Outcome::TransportFailure,
                Err(true) => control_plane::proxy_health::Outcome::Timeout,
            };
            control.note_proxy_outcome(
                egress,
                attempt_provider_name,
                target_url.host_str(),
                outcome,
                attempt_started.elapsed().as_secs_f64() * 1000.0,
            );
        }
        let response = match response {
            Ok(response) if gitlab_attempt && response.status().is_success() => {
                Ok(gitlab_duo::translate_response(
                    response,
                    target.map_or(model.as_str(), |target| target.model.as_str()),
                    gitlab_stream,
                    HEADER_TIMEOUT,
                )
                .await)
            }
            Ok(response) if kiro_attempt && response.status().is_success() => {
                Ok(kiro_stream::translate_response(
                    response,
                    kiro_model,
                    kiro_thinking,
                    kiro_tool_names.clone(),
                ))
            }
            response => response,
        };
        let response = match response {
            Ok(response) if qoder_attempt && response.status().is_success() => {
                Ok(qoder::unwrap_envelope(response).await)
            }
            Ok(response) if response.status().is_success() => match qoder_cn_request.as_ref() {
                Some((_, label, fold)) => {
                    Ok(qoder_cn::translate_response(response, label, *fold).await)
                }
                None => Ok(response),
            },
            response => response,
        };
        // The Codex image marker belongs to the raw HTTP response, before
        // validation errors are buffered for either recovery or classification.
        let partial_images = codex_image
            && response.as_ref().is_ok_and(|response| {
                response
                    .extensions()
                    .get::<codex_images::PartialBatch>()
                    .is_some()
            });
        let response = match response {
            Ok(raw) => {
                let inspected = inspect_provider_response(raw).await;
                match &learning {
                    Some(scope) => {
                        scope
                            .recover(inspected, &mut payload, |body| {
                                send_http(include_antigravity_project, body)
                            })
                            .await
                    }
                    None => Ok(inspected),
                }
            }
            Err(timed_out) => Err(timed_out),
        };
        let mut response = match response {
            Ok(response) => response,
            Err(false) => {
                if let Some(logger) = request_logger.as_ref() {
                    logger.record(
                        attempt_provider_name,
                        attempt_provider_id,
                        target_model,
                        502,
                        "upstream_unavailable",
                        attempt_started,
                        accounting_attempt.as_ref().map(UsageAttempt::event_id),
                    );
                }
                if let Some(target) = target {
                    record_route_outcome(
                        &state,
                        route.map(|route| route.as_ref()),
                        target,
                        &model,
                        control_routes_authoritative,
                        false,
                    )
                    .await;
                }
                if let (Some(circuit), Some(permit)) = (circuit, circuit_permit) {
                    if circuit.record_failure(permit).await.is_err() {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Provider health accounting unavailable",
                        );
                    }
                }
                if offset + 1 < attempts {
                    continue;
                }
                return error(StatusCode::BAD_GATEWAY, "Upstream unavailable");
            }
            Err(true) => {
                if let Some(logger) = request_logger.as_ref() {
                    logger.record(
                        attempt_provider_name,
                        attempt_provider_id,
                        target_model,
                        504,
                        "upstream_timeout",
                        attempt_started,
                        accounting_attempt.as_ref().map(UsageAttempt::event_id),
                    );
                }
                if let Some(target) = target {
                    record_route_outcome(
                        &state,
                        route.map(|route| route.as_ref()),
                        target,
                        &model,
                        control_routes_authoritative,
                        false,
                    )
                    .await;
                }
                if let (Some(circuit), Some(permit)) = (circuit, circuit_permit) {
                    if circuit.record_failure(permit).await.is_err() {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Provider health accounting unavailable",
                        );
                    }
                }
                if offset + 1 < attempts {
                    continue;
                }
                return error(StatusCode::GATEWAY_TIMEOUT, "Upstream response timed out");
            }
        };
        // Vertex Claude returns one JSON answer. Convert the final response
        // only, including a success after an executor validation correction.
        if vertex_claude_stream {
            response = match response {
                ProviderResponse::Streaming(raw) if raw.status().is_success() => {
                    ProviderResponse::Streaming(
                        vertex::synthesize_stream(raw, VERTEX_CLAUDE_MAX_ANSWER_BYTES).await,
                    )
                }
                other => other,
            };
        }
        // Legacy peekCodexSseTransientError: a capacity or overload rejection
        // inside a 200 Codex stream becomes a 503 the fallback can act on.
        if codex_attempt && !responses_compact {
            response = match response {
                ProviderResponse::Streaming(streaming) => codex_stream_peek::peek(streaming).await,
                other => other,
            };
        }
        // Legacy readCodexReasoningReplayRejection: Codex refusing a replayed
        // reasoning item gets the stable invalid_encrypted_content code.
        if codex_attempt {
            response = codex_stream_peek::rewrite_reasoning_replay_rejection(response);
        }
        let credits_retry = attempt_antigravity
            && state.antigravity_credits_mode == AntigravityCreditsMode::Retry
            && response.status() == StatusCode::TOO_MANY_REQUESTS
            && resilience::antigravity_credits_retry_eligible(response.error_body());
        if credits_retry {
            let credits_payload = match antigravity_payload(&payload, true, attempt_agy_session) {
                Ok(payload) => payload,
                Err(()) => {
                    return error(StatusCode::BAD_REQUEST, "Invalid Antigravity JSON request")
                }
            };
            if let Ok(Ok(credits_response)) = tokio::time::timeout(
                ANTIGRAVITY_CREDITS_RETRY_TIMEOUT,
                build_upstream(include_antigravity_project, &credits_payload).send(),
            )
            .await
            {
                response = inspect_provider_response(credits_response).await;
            }
        }
        // The attempt's own upstream request, kept for stream recovery.
        // A WebSocket answer is not replayed over HTTP.
        // A Kiro replay would answer an untranslated event stream, and a
        // Cursor turn is not an HTTP request.
        let attempt_replay = (stream_recovery.active()
            && !codex_websocket_attempt
            && !kiro_attempt
            && !qoder_cn_attempt
            && !cursor_attempt)
            .then(|| {
                (
                    build_upstream(include_antigravity_project, &payload),
                    payload.clone(),
                )
            });
        // Legacy updateFromHeaders: the upstream's rate headers tune the queue.
        if let Some((settings, rpm_overridden)) = admission.as_ref().and_then(|admission| {
            admission
                .queue
                .map(|queue| (queue, admission.rpm_overridden))
        }) {
            if let Some(target) = target {
                if let Some(connection) = target.provider_id.as_deref() {
                    request_queue::limiter(connection).learn_from_headers(
                        target.provider_name.as_deref(),
                        response.status().as_u16(),
                        response.headers(),
                        &settings,
                        response.error_body(),
                        rpm_overridden,
                    );
                }
            }
        }
        // Legacy G-02: a 503 the embedded service supervisor marks with
        // X-Omni-Fallback-Hint: connection_cooldown is local state changing, not
        // the upstream failing, so it must not count against the provider breaker.
        let supervisor_cooldown = error_config::service_supervisor_cooldown(
            response.status().as_u16(),
            Some(response.headers()),
        );
        if let (Some(circuit), Some(permit)) = (circuit, circuit_permit) {
            let recorded = if supervisor_cooldown.is_some() {
                circuit.record_ignored(permit).await;
                Ok(())
            } else if circuit::provider_failure_status(response.status()) {
                circuit.record_failure(permit).await
            } else if response.status().is_success() {
                circuit.record_success(permit).await
            } else {
                circuit.record_ignored(permit).await;
                Ok(())
            };
            if recorded.is_err() {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Provider health accounting unavailable",
                );
            }
        }
        let rate_limit_scope = target
            .map(|target| target.rate_limit_scope)
            .or_else(|| {
                live_provider
                    .as_ref()
                    .map(|provider| provider.rate_limit_scope)
            })
            .unwrap_or_default();
        let provider_name = target
            .and_then(|target| target.provider_name.as_deref())
            .or_else(|| {
                live_provider
                    .as_ref()
                    .and_then(|provider| provider.provider_name.as_deref())
            });
        let failure_class = resilience::classify_provider_failure_with(
            rate_limit_scope,
            provider_name,
            response.status(),
            response.headers(),
            response.error_body(),
            availability.is_none_or(|availability| availability.preserves_quota_signals()),
        );
        if let Some(logger) = request_logger.as_ref() {
            let error = if response.status().is_success() {
                String::new()
            } else {
                failure_class.log_label().to_owned()
            };
            logger.record(
                provider_name,
                attempt_provider_id,
                target_model,
                response.status().as_u16(),
                &error,
                attempt_started,
                accounting_attempt.as_ref().map(UsageAttempt::event_id),
            );
        }
        // A quota phrase parks the connection and moves on (legacy shouldFallback).
        let mut quota_text_parked = false;
        if let (Some(availability), Some(permit)) = (availability, availability_permit) {
            let rule_lockout = agentrouter_rule_lockout(
                availability,
                provider_name,
                response.status(),
                response.headers(),
                response.error_body(),
            );
            let model_quota = model_quota_lockout(
                failure_class,
                availability,
                rate_limit_scope,
                provider_name,
                response.status(),
                response.headers(),
                response.error_body(),
            );
            let daily_lockout = daily_quota_lockout(
                failure_class,
                availability,
                response.status(),
                response.headers(),
                response.error_body(),
            );
            let text_lockout = quota_text_lockout(
                failure_class,
                availability,
                rate_limit_scope,
                provider_name,
                response.status(),
                response.headers(),
                response.error_body(),
            );
            quota_text_parked = text_lockout.is_some();
            // Legacy executeTargetAttempt: with the opt-in model lockout policy, a
            // combo target failing with a configured status locks its model first,
            // so the native model lockout below leaves it in place.
            let combo_target = route
                .is_some_and(|route| !route.provider_direct && route.public_model_alias.is_none());
            if combo_target
                && model_lockout_policy.applies(response.status())
                && !matches!(
                    failure_class,
                    resilience::ProviderFailureClass::RequestScoped
                        | resilience::ProviderFailureClass::RequestRefusal
                )
            {
                let window = match circuit {
                    Some(circuit) => circuit.reset_timeout_ms().await,
                    None => 30 * 60 * 1_000,
                };
                if availability
                    .record_policy_model_lockout(
                        permit,
                        target_model,
                        response.status(),
                        &model_lockout_policy,
                        retry_after_hint_ms(response.headers()),
                        window,
                    )
                    .await
                    .is_err()
                {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Provider health accounting unavailable",
                    );
                }
            }
            let recorded = match failure_class {
                _ if supervisor_cooldown.is_some() => {
                    availability
                        .record_fixed_connection_cooldown(
                            permit,
                            response.status(),
                            supervisor_cooldown
                                .as_ref()
                                .map_or(0, |cooldown| cooldown.cooldown_ms),
                        )
                        .await
                }
                _ if matches!(rule_lockout, Some(RuleLockout::Model(_))) => {
                    let lockout_ms = match rule_lockout {
                        Some(RuleLockout::Model(lockout_ms)) => lockout_ms,
                        _ => 0,
                    };
                    availability
                        .record_fixed_model_lockout(
                            permit,
                            target_model,
                            response.status(),
                            lockout_ms,
                        )
                        .await
                }
                _ if matches!(rule_lockout, Some(RuleLockout::Connection)) => {
                    availability
                        .record_connection_failure(
                            permit,
                            response.status(),
                            upstream_retry_hint_ms(
                                response.headers(),
                                response.error_body(),
                                provider_name,
                            ),
                        )
                        .await
                }
                _ if model_quota.is_some() => {
                    availability
                        .record_fixed_model_lockout(
                            permit,
                            target_model,
                            response.status(),
                            model_quota.unwrap_or_default(),
                        )
                        .await
                }
                _ if daily_lockout.is_some() => {
                    availability
                        .record_connection_lockout(
                            permit,
                            response.status(),
                            daily_lockout.unwrap_or_default(),
                        )
                        .await
                }
                _ if text_lockout.is_some() => {
                    availability
                        .record_connection_lockout(
                            permit,
                            response.status(),
                            text_lockout.unwrap_or_default(),
                        )
                        .await
                }
                resilience::ProviderFailureClass::Banned => {
                    availability
                        .record_terminal_failure(permit, availability::TerminalStatus::Banned)
                        .await
                }
                resilience::ProviderFailureClass::Expired => {
                    availability
                        .record_terminal_failure(permit, availability::TerminalStatus::Expired)
                        .await
                }
                resilience::ProviderFailureClass::AmbiguousExpired => {
                    availability
                        .record_ambiguous_auth_failure(
                            permit,
                            response.status(),
                            upstream_retry_hint_ms(
                                response.headers(),
                                response.error_body(),
                                provider_name,
                            ),
                        )
                        .await
                }
                resilience::ProviderFailureClass::CreditsExhausted => {
                    availability
                        .record_terminal_failure(
                            permit,
                            availability::TerminalStatus::CreditsExhausted,
                        )
                        .await
                }
                resilience::ProviderFailureClass::Model
                    if response.status() == StatusCode::NOT_FOUND =>
                {
                    let window = match circuit.as_ref() {
                        Some(circuit) => circuit.reset_timeout_ms().await,
                        None => 30 * 60 * 1_000,
                    };
                    availability
                        .record_not_found(
                            permit,
                            target_model,
                            resilience::per_model_failure_scope(rate_limit_scope, provider_name),
                            window,
                        )
                        .await
                }
                resilience::ProviderFailureClass::Model => {
                    availability
                        .record_model_failure(
                            permit,
                            target_model,
                            response.status(),
                            opencode_model_lockout_ms(
                                availability,
                                provider_name,
                                response.status(),
                                response.headers(),
                                response.error_body(),
                            )
                            .or_else(|| {
                                upstream_retry_hint_ms(
                                    response.headers(),
                                    response.error_body(),
                                    provider_name,
                                )
                            }),
                        )
                        .await
                }
                resilience::ProviderFailureClass::RetiredModel => {
                    availability
                        .record_model_failure(
                            permit,
                            target_model,
                            response.status(),
                            Some(resilience::PERMANENT_FAILURE_LOCKOUT_MS),
                        )
                        .await
                }
                resilience::ProviderFailureClass::MovedEndpoint => {
                    availability
                        .record_connection_lockout(
                            permit,
                            response.status(),
                            resilience::PERMANENT_FAILURE_LOCKOUT_MS,
                        )
                        .await
                }
                resilience::ProviderFailureClass::Transient
                    if availability::connection_failure_status(response.status()) =>
                {
                    availability
                        .record_connection_failure(
                            permit,
                            response.status(),
                            upstream_retry_hint_ms(
                                response.headers(),
                                response.error_body(),
                                provider_name,
                            ),
                        )
                        .await
                }
                resilience::ProviderFailureClass::Transient
                    if availability::model_failure_status(response.status()) =>
                {
                    availability
                        .record_model_failure(
                            permit,
                            target_model,
                            response.status(),
                            upstream_retry_hint_ms(
                                response.headers(),
                                response.error_body(),
                                provider_name,
                            ),
                        )
                        .await
                }
                resilience::ProviderFailureClass::Transient if response.status().is_success() => {
                    availability.record_success(permit, target_model).await
                }
                resilience::ProviderFailureClass::Transient
                | resilience::ProviderFailureClass::RequestScoped
                | resilience::ProviderFailureClass::RequestRefusal => Ok(()),
            };
            if recorded.is_err() {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Provider availability accounting unavailable",
                );
            }
        }
        let retryable = !partial_images
            && failure_class != resilience::ProviderFailureClass::RequestScoped
            && (failure_class.semantic_fallback()
                || quota_text_parked
                || response.status() == StatusCode::TOO_MANY_REQUESTS
                || response.status().is_server_error()
                || response.status() == StatusCode::REQUEST_TIMEOUT
                || (availability.is_some()
                    && (availability::connection_failure_status(response.status())
                        || availability::model_failure_status(response.status()))));
        if let Some(target) = target {
            if response.status().is_success() {
                if let Some(route) = route {
                    route.record_round_robin_success(target, &eligible, combo_sticky_limit);
                }
                if let (Some(key), Some(namespace), Some(connection)) = (
                    session_key.as_deref(),
                    session_namespace.as_deref(),
                    target.provider_id.as_deref(),
                ) {
                    session_stickiness::record(
                        key,
                        namespace,
                        connection,
                        u64::try_from(unix_time_ms()).unwrap_or_default(),
                    );
                }
                record_route_outcome(
                    &state,
                    route.map(|route| route.as_ref()),
                    target,
                    &model,
                    control_routes_authoritative,
                    true,
                )
                .await;
                if route.is_some_and(|route| route.strategy == RouteStrategy::ContextRelay) {
                    if let (Some(control), Some(session_id)) = (
                        state.control_plane.as_ref(),
                        context_relay_session_id.as_deref(),
                    ) {
                        if control
                            .record_context_relay_session(&model, session_id, target)
                            .await
                            .is_err()
                        {
                            eprintln!("context relay session persistence unavailable");
                        }
                        if let Some(route) =
                            route.filter(|route| route.strategy == RouteStrategy::ContextRelay)
                        {
                            let switched_source = context_relay_previous
                                .as_ref()
                                .filter(|previous| context_relay_target_changed(previous, target))
                                .map(|(_, previous_model)| previous_model.clone());
                            let now_unix_ms = unix_time_ms();
                            let quota_expiry = context_relay_quota_expiry(
                                target,
                                route.context_relay.handoff_threshold,
                                now_unix_ms,
                            );
                            let generation = switched_source
                                .map(|source_model| {
                                    (
                                        source_model,
                                        now_unix_ms.saturating_add(CONTEXT_RELAY_SUMMARY_TTL_MS),
                                        true,
                                    )
                                })
                                .or_else(|| {
                                    quota_expiry
                                        .map(|expires_at| (target.model.clone(), expires_at, false))
                                });
                            if context_relay_handoff.is_none() {
                                if let (
                                    Some((source_model, expires_at, handoff_known_absent)),
                                    Some(summary_target),
                                    Some((history, message_count)),
                                ) = (
                                    generation,
                                    context_relay_summary_target(route, &eligible, target),
                                    context_relay_history(
                                        &parsed,
                                        route.context_relay.max_messages_for_summary as usize,
                                        route.context_relay.relay_mode == "schema-locked",
                                    ),
                                ) {
                                    spawn_context_relay_summary(
                                        control.clone(),
                                        model.clone(),
                                        session_id.to_owned(),
                                        summary_target,
                                        history,
                                        source_model,
                                        message_count,
                                        expires_at,
                                        handoff_known_absent,
                                    );
                                }
                            }
                        }
                    }
                }
            } else if retryable {
                record_route_outcome(
                    &state,
                    route.map(|route| route.as_ref()),
                    target,
                    &model,
                    control_routes_authoritative,
                    false,
                )
                .await;
            }
        }
        if !response.status().is_success() {
            combo_pass_dispatched = true;
            if let Some(hint_ms) = retry_after_hint_ms(response.headers()) {
                combo_pass_retry_hint_ms =
                    Some(combo_pass_retry_hint_ms.map_or(hint_ms, |current| current.min(hint_ms)));
            }
        }
        // Legacy recordProviderCooldown and recordProviderSuccess.
        if let Some((provider, connection)) =
            target
                .filter(|_| provider_cooldown_applies)
                .and_then(|target| {
                    target
                        .provider_name
                        .as_deref()
                        .zip(target.provider_id.as_deref())
                })
        {
            if response.status().is_success() {
                provider_cooldown::record_success(provider, connection);
            } else if provider_cooldown::counts_as_failure(
                provider,
                response.status().as_u16(),
                failure_class,
                response.error_body(),
            ) {
                provider_cooldown::record_failure(
                    provider,
                    connection,
                    &provider_cooldown,
                    u64::try_from(unix_time_ms()).unwrap_or_default(),
                );
            }
        }
        // Legacy executeTargetAttempt: a combo step whose attempts all failed
        // transiently (408, 429 or 5xx) runs again after `retryDelayMs`, up
        // to `maxRetries` times, before the combo falls back.
        if let Some(retry) = route
            .map(|route| route.retry)
            .filter(|retry| retry.max_retries > 0)
        {
            let step_key = |candidate: usize| {
                target_at(candidate).map(|target| match target.pool_group {
                    Some(group) => (Some(group), 0),
                    None => (None, candidate),
                })
            };
            let current = step_key(offset);
            let transient = retryable
                && failure_class == resilience::ProviderFailureClass::Transient
                && matches!(
                    response.status().as_u16(),
                    408 | 429 | 500 | 502 | 503 | 504
                );
            let step_done = offsets.front().copied().and_then(step_key) != current;
            if let Some(key) = current.filter(|_| transient && step_done) {
                let spent = step_retries.entry(key).or_insert(0);
                if *spent < retry.max_retries {
                    *spent += 1;
                    tokio::time::sleep(Duration::from_millis(retry.retry_delay_ms)).await;
                    for again in (0..attempts)
                        .rev()
                        .filter(|candidate| step_key(*candidate) == Some(key))
                    {
                        offsets.push_front(again);
                    }
                    last_retry_response = Some(response);
                    last_retry_load_guard = load_guard;
                    continue;
                }
            }
        }
        if retryable && offset + 1 == attempts && combo_wait_eligible {
            if let Some(wait_ms) = combo_cooldown_wait_ms(
                combo_cooldown_wait,
                combo_wait_attempt,
                combo_wait_budget_ms,
                (0..attempts).filter_map(target_at),
                combo_pass_dispatched,
                combo_pass_retry_hint_ms,
                closest_circuit_retry_ms,
            )
            .await
            {
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                combo_wait_attempt += 1;
                combo_wait_budget_ms = combo_wait_budget_ms.saturating_sub(wait_ms);
                last_retry_response = Some(response);
                last_retry_load_guard = load_guard;
                restart_selection!();
                continue;
            }
        }
        // A failure on the last candidate that leaves it cooling down selects
        // again, so the legacy cooldown wait applies before answering.
        if retryable
            && offset + 1 == attempts
            && cooldown_wait_eligible
            && cooldown_wait_restarts < wait_for_cooldown.max_retries
        {
            if let Some(availability) = availability {
                if let Ok(availability::AvailabilityDecision::Blocked {
                    retry_after_ms,
                    terminal_status: None,
                    last_status,
                    ..
                }) = availability.try_acquire(target_model).await
                {
                    if wait_for_cooldown
                        .wait_ms(
                            retry_after_ms,
                            cooldown_wait_attempt,
                            cooldown_wait_budget_ms,
                            last_status,
                        )
                        .is_some()
                    {
                        cooldown_wait_restarts += 1;
                        last_retry_response = Some(response);
                        last_retry_load_guard = load_guard;
                        offsets = (0..attempts).collect();
                        continue;
                    }
                }
            }
        }
        if retryable && offset + 1 < attempts {
            last_retry_response = Some(response);
            last_retry_load_guard = load_guard;
            continue;
        }
        // Only arm translated, non-streaming client answers, never a failed
        // attempt, cache hit, internal tool leg, or native passthrough.
        if !wants_stream
            && follow_up.is_none()
            && response.status().is_success()
            && ((protocol == ProviderProtocol::OpenAi && translate_anthropic)
                || (protocol == ProviderProtocol::OpenAiResponses && attempt_hub.is_some()))
        {
            let presentation = client_usage_buffer::Presentation::new(
                payload,
                protocol == ProviderProtocol::OpenAiResponses,
                translate_anthropic,
                provider_name,
            )
            .configured(state.control_plane.as_ref())
            .await;
            if let Ok(mut slot) = answer_hooks.client_usage.lock() {
                *slot = Some(presentation);
            }
        }
        // Retain only the answering attempt's aliases, after any plugin rewrites.
        final_anthropic_names = anthropic_names.map(|names| (names, target_model.to_owned()));
        final_antigravity_translated = translate_antigravity;
        final_gemini_translated = translate_gemini;
        final_client = attempt_hub.map(|hub| (client_translator, hub));
        final_responses_translated = translate_responses;
        final_antigravity_image = attempt_protocol == ProviderProtocol::AntigravityImages;
        final_codex_folded = codex_folded;
        final_replay = attempt_replay;
        final_cline_folded = cline_folded || kiro_folded;
        final_target_identity = target.and_then(|target| {
            target
                .provider_id
                .clone()
                .map(|provider_id| (provider_id, target.model.clone()))
        });
        if let Ok(mut slot) = answer_hooks.answered_by.lock() {
            slot.clone_from(&final_target_identity);
        }
        final_accounting = accounting_attempt;
        final_provider_name = provider_name.map(str::to_ascii_lowercase);
        final_served_model = response
            .status()
            .is_success()
            .then(|| served_model_header(provider_name, target_model))
            .flatten();
        // Legacy chatCore: the Codex turn state is relayed with the answer and
        // its minting connection recorded at this commit point.
        if codex_attempt {
            if let Some(turn_state) = codex_turn_state::read(response.headers()) {
                codex_turn_state::note(
                    codex_identity::client_session_id(&original_headers).as_deref(),
                    codex_connection,
                );
                if let (Ok(value), Ok(mut headers)) =
                    (HeaderValue::from_str(&turn_state), response_headers.lock())
                {
                    headers.insert(codex_turn_state::HEADER, value);
                }
            }
        }
        final_response = Some(response);
        final_load_guard = load_guard;
        final_signature_context = attempt_signature_context;
        break;
    }
    // A client-translated attempt answered in the OpenAI chat form: the rest
    // of the answer path reads that form, and the client translator turns the
    // answer back (`proxy_request`).
    let client_protocol = protocol;
    let (protocol, parsed) = match final_client {
        Some((translator, hub)) => {
            if let Ok(mut slot) = answer_hooks.client.lock() {
                // The Gemini client named the public model in the URL.
                let source = if translator == client_translation::ClientTranslator::Gemini {
                    serde_json::json!({"model":model})
                } else {
                    parsed
                };
                *slot = translator.answer(source, final_provider_name.as_deref());
            }
            (ProviderProtocol::OpenAi, hub)
        }
        None => (protocol, parsed),
    };
    let (response, provider_load_guard) = if let Some(response) = final_response {
        (response, final_load_guard)
    } else if let Some(response) = last_retry_response {
        (response, last_retry_load_guard)
    } else {
        // Legacy request.failed: a combo that reached no upstream.
        if combo_route && saw_queue_rejection.is_none() {
            if let Some(logger) = request_logger
                .as_ref()
                .filter(|logger| logger.attempts.load(std::sync::atomic::Ordering::Relaxed) == 0)
            {
                logger.control.notify_request_failed(
                    requested_model.clone(),
                    if saw_availability_block {
                        "ALL_ACCOUNTS_INACTIVE"
                    } else {
                        "ALL_TARGETS_SKIPPED"
                    },
                    u64::try_from(request_started.elapsed().as_millis()).unwrap_or(u64::MAX),
                );
            }
        }
        if saw_expired_credential {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Provider credentials expired",
            );
        }
        if saw_credential_gate && !saw_availability_block && !saw_open_circuit {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Provider credentials failed their health check",
            );
        }
        if let Some(block) = quota_pool_block {
            return quota_pool_error(block);
        }
        if let Some(requires_manual) = saw_missing_agy_project {
            return antigravity_missing_project_error(requires_manual);
        }
        if saw_vertex_express_refusal {
            return legacy_error_response(StatusCode::BAD_GATEWAY, vertex::EXPRESS_PARTNER_MODELS);
        }
        if let Some(rejection) = saw_queue_rejection {
            return request_queue_error(rejection);
        }
        if saw_availability_block {
            return availability_blocked_error(
                closest_availability_retry_ms.unwrap_or(1_000),
                availability_model_scope,
                saw_terminal_availability,
            );
        }
        if saw_open_circuit {
            return circuit_open_error(closest_circuit_retry_ms.unwrap_or(1_000));
        }
        if let Some(message) = budget_rejection {
            return context_length_exceeded(&message);
        }
        return error(StatusCode::BAD_GATEWAY, "Upstream unavailable");
    };
    // Redirects are intentionally not followed or relayed to the client.
    if response.status().is_redirection() {
        return error(StatusCode::BAD_GATEWAY, "Upstream redirect refused");
    }
    // Legacy createRecoverableStream (opt-in), on the upstream stream before it
    // is relayed, translated or settled: chat, Messages and Responses upstreams,
    // whose streams end with a terminal marker.
    let response = match (response, final_replay) {
        (ProviderResponse::Streaming(streaming), Some((replay, payload)))
            if stream_recovery.active()
                && streaming.status().is_success()
                && !final_antigravity_translated
                && !final_gemini_translated
                && matches!(
                    protocol,
                    ProviderProtocol::OpenAi
                        | ProviderProtocol::Anthropic
                        | ProviderProtocol::OpenAiResponses
                )
                && streaming
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.starts_with("text/event-stream")) =>
        {
            ProviderResponse::Streaming(stream_recovery::recover_response(
                streaming,
                stream_recovery,
                replay,
                payload,
                HEADER_TIMEOUT,
            ))
        }
        (response, _) => response,
    };
    // Legacy request.completed: a combo target answered.
    if response.status().is_success() && combo_route {
        if let Some(logger) = request_logger.as_ref() {
            let (account_id, model) = final_target_identity
                .clone()
                .map(|(provider_id, model)| (provider_id.to_string(), model))
                .unwrap_or_default();
            logger
                .control
                .notify_request_completed(control_plane::webhooks::RequestCompleted {
                    combo: requested_model.clone(),
                    provider: final_provider_name.clone().unwrap_or_default(),
                    model,
                    account_id,
                    latency_ms: u64::try_from(request_started.elapsed().as_millis())
                        .unwrap_or(u64::MAX),
                    fallback_count: logger
                        .attempts
                        .load(std::sync::atomic::Ordering::Relaxed)
                        .saturating_sub(1),
                });
        }
    }
    // Legacy promoteSuccessfulComboModel: with the opt-in flag, the combo
    // target that answered moves to the front of the stored combo. Best
    // effort: it never delays or fails the answer.
    if response.status().is_success()
        && route.is_some_and(|route| !route.provider_direct && route.public_model_alias.is_none())
    {
        if let (Some(control), Some((provider_id, target_model))) =
            (state.control_plane.clone(), final_target_identity.clone())
        {
            if control.combo_auto_promote().await {
                let combo_id = requested_model.clone();
                tokio::spawn(async move {
                    let _ = control
                        .promote_combo_target(&combo_id, &provider_id, &target_model)
                        .await;
                });
            }
        }
    }
    let response = if (final_codex_folded || final_cline_folded) && response.status().is_success() {
        let status = response.status();
        let Some(stream) = response.into_body_stream() else {
            return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
        };
        let read = async {
            let mut bytes = Vec::new();
            let mut stream = stream;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| ())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                    return Err(());
                }
                bytes.extend_from_slice(&chunk);
            }
            let value = if final_cline_folded {
                response_cache::fold_chat_sse(&bytes)
            } else {
                codex_request::responses_from_sse(&bytes, &model)
            };
            serde_json::to_vec(&value.ok_or(())?).map_err(|_| ())
        };
        let body = match tokio::time::timeout(HEADER_TIMEOUT, read).await {
            Ok(Ok(body)) => body,
            _ if final_cline_folded => {
                return error(StatusCode::BAD_GATEWAY, "Invalid provider response stream")
            }
            _ => return error(StatusCode::BAD_GATEWAY, "Invalid Codex response stream"),
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        ProviderResponse::Buffered(BufferedProviderResponse {
            status,
            headers,
            body: Some(Bytes::from(body)),
        })
    } else {
        response
    };
    // Legacy runPostCallHooks on a passthrough JSON answer. Legacy chatCore
    // records the usage before the post-call hooks run, so a blocked
    // passthrough answer under token accounting is still billed: the block is
    // held until the accounting below has recorded the answer.
    let mut passthrough_block = None;
    let response = if guardrail_context.response_guardrails_active()
        && response.status().is_success()
        && final_anthropic_names.is_none()
        && !final_antigravity_translated
        && !final_gemini_translated
        && !final_responses_translated
        && parsed.get("stream").and_then(serde_json::Value::as_bool) != Some(true)
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.trim_start().starts_with("application/json"))
    {
        let status = response.status();
        let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
        let Some(mut stream) = response.into_body_stream() else {
            return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
        };
        let read = async {
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| ())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                    return Err(());
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok::<_, ()>(bytes)
        };
        let bytes = match tokio::time::timeout(HEADER_TIMEOUT, read).await {
            Ok(Ok(bytes)) => bytes,
            _ => return error(StatusCode::BAD_GATEWAY, "Invalid provider response"),
        };
        let bytes = match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(mut value) => {
                let post_guardrails = guardrails::check_response(&mut value, &guardrail_context);
                record_guardrail_events(
                    guardrail_recorder.as_ref(),
                    post_guardrails.events,
                    guardrail_key_id.as_deref(),
                );
                if let Some(blocked) = post_guardrails.blocked {
                    match &final_accounting {
                        Some(attempt) if !attempt.is_media() => {
                            passthrough_block = Some(blocked);
                            bytes
                        }
                        _ => return guardrail_block_response(&blocked),
                    }
                } else if post_guardrails.modified {
                    serde_json::to_vec(&value).unwrap_or(bytes)
                } else {
                    bytes
                }
            }
            Err(_) => bytes,
        };
        let mut headers = HeaderMap::new();
        if let Some(content_type) = content_type {
            headers.insert(header::CONTENT_TYPE, content_type);
        }
        ProviderResponse::Buffered(BufferedProviderResponse {
            status,
            headers,
            body: Some(Bytes::from(bytes)),
        })
    } else {
        response
    };
    let response_alias = if alias_by_pattern {
        Some(requested_model.as_str())
    } else {
        route.and_then(|route| route.public_model_alias.as_deref())
    };
    if final_antigravity_translated && response.status().is_success() {
        let mut signature_context = final_signature_context;
        // Cloud Code answers with the names the request sent, often in lower
        // case; the client hears its own.
        let tool_names = antigravity_translation::tool_names(&parsed, &model);
        let Some(response) = response.into_streaming() else {
            return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
        };
        let event_stream = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(';')
                    .next()
                    .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"))
            });
        if !event_stream {
            return error(
                StatusCode::BAD_GATEWAY,
                "Invalid Antigravity stream content type",
            );
        }
        if parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true) {
            let include_usage = parsed
                .pointer("/stream_options/include_usage")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let body = if let Some(accounting) = final_accounting {
                let context = match accounting.into_context(product_access.as_ref()) {
                    Ok(context) => context,
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Usage accounting unavailable",
                        )
                    }
                };
                antigravity_translation::forward_accounted(
                    response,
                    antigravity_translation::StreamOptions {
                        model: model.clone(),
                        include_usage,
                        signature_context,
                        tool_names,
                    },
                    context,
                    (permit, client_permit),
                    provider_load_guard,
                )
            } else {
                let stream = antigravity_translation::translate(
                    response,
                    antigravity_translation::StreamOptions {
                        model: model.clone(),
                        include_usage,
                        signature_context,
                        tool_names,
                    },
                )
                .map(move |chunk| {
                    let _keep_alive = (&permit, &client_permit, &provider_load_guard);
                    chunk
                });
                Body::from_stream(stream)
            };
            let mut result = Response::new(body);
            result.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            result
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            result
                .headers_mut()
                .insert("x-accel-buffering", HeaderValue::from_static("no"));
            attach_served_model(&mut result, final_served_model.as_ref());
            return model_alias_response::rewrite(
                guardrail_pii::wrap_stream(result, pii_stream_mode),
                response_alias,
            )
            .await;
        }
        let read = async {
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| ())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                    return Err(());
                }
                bytes.extend_from_slice(&chunk);
            }
            let response = antigravity_translation::response(&bytes, &model, &tool_names)?;
            response.persist(signature_context.as_mut()).await
        };
        let mut value = match tokio::time::timeout(HEADER_TIMEOUT, read).await {
            Ok(Ok(value)) => value,
            _ => return error(StatusCode::BAD_GATEWAY, "Invalid Antigravity response"),
        };
        let post_guardrails = guardrails::check_response(&mut value, &guardrail_context);
        record_guardrail_events(
            guardrail_recorder.as_ref(),
            post_guardrails.events,
            guardrail_key_id.as_deref(),
        );
        if let Some(accounting) = final_accounting {
            let usage = match accounting::ChatUsage::from_response(&value) {
                Ok(usage) => usage,
                Err(_) => {
                    return error(
                        StatusCode::BAD_GATEWAY,
                        "Provider response is missing valid token usage",
                    )
                }
            };
            if accounting
                .record(product_access.as_ref(), &usage)
                .await
                .is_err()
            {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Usage accounting unavailable",
                );
            }
        }
        let mut result = match &post_guardrails.blocked {
            Some(blocked) => guardrail_block_response(blocked),
            None => (StatusCode::OK, Json(value)).into_response(),
        };
        attach_served_model(&mut result, final_served_model.as_ref());
        return model_alias_response::rewrite(
            guardrail_pii::wrap_stream(result, pii_stream_mode),
            response_alias,
        )
        .await;
    }
    if final_gemini_translated && response.status().is_success() {
        let Some(response) = response.into_streaming() else {
            return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
        };
        // Gemini answers with the names the request sent; the client hears its own.
        let tool_names = gemini_translation::tool_names(&parsed, &model, false);
        let mut signature_context = final_signature_context;
        if parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true) {
            // The translated frames are Chat Completions SSE whose last chunk has the usage,
            // so the usage wrapper settles the reservation on the translated stream.
            let body = if let Some(accounting) = final_accounting {
                let context = match accounting.into_context(product_access.as_ref()) {
                    Ok(context) => context,
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Usage accounting unavailable",
                        )
                    }
                };
                usage_stream::forward_source(
                    Box::pin(gemini_translation::translate(
                        response,
                        tool_names,
                        signature_context,
                    )),
                    ProviderProtocol::OpenAi,
                    context,
                    (permit, client_permit),
                    provider_load_guard,
                )
            } else {
                let stream = gemini_translation::translate(response, tool_names, signature_context)
                    .map(move |chunk| {
                        let _keep_alive = (&permit, &client_permit, &provider_load_guard);
                        chunk
                    });
                Body::from_stream(stream)
            };
            let mut result = (
                [
                    (header::CONTENT_TYPE, "text/event-stream"),
                    (header::CACHE_CONTROL, "no-cache"),
                    (header::HeaderName::from_static("x-accel-buffering"), "no"),
                ],
                body,
            )
                .into_response();
            attach_served_model(&mut result, final_served_model.as_ref());
            return model_alias_response::rewrite(
                guardrail_pii::wrap_stream(result, pii_stream_mode),
                response_alias,
            )
            .await;
        }
        let read = async {
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| ())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                    return Err(());
                }
                bytes.extend_from_slice(&chunk);
            }
            let mut answer = gemini_translation::response(&bytes, &tool_names)?;
            // A store failure costs the replay, not the answer.
            if let Some(context) = signature_context.as_mut() {
                context.issue_ids(
                    std::slice::from_mut(&mut answer.value),
                    &mut answer.signatures,
                );
                let _ = context.store(&answer.signatures).await;
            }
            Ok::<_, ()>(answer.value)
        };
        return match tokio::time::timeout(HEADER_TIMEOUT, read).await {
            Ok(Ok(mut value)) => {
                let post_guardrails = guardrails::check_response(&mut value, &guardrail_context);
                record_guardrail_events(
                    guardrail_recorder.as_ref(),
                    post_guardrails.events,
                    guardrail_key_id.as_deref(),
                );
                if let Some(accounting) = final_accounting {
                    let Ok(usage) = accounting::ChatUsage::from_response(&value) else {
                        return error(
                            StatusCode::BAD_GATEWAY,
                            "Provider response is missing valid token usage",
                        );
                    };
                    if accounting
                        .record(product_access.as_ref(), &usage)
                        .await
                        .is_err()
                    {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Usage accounting unavailable",
                        );
                    }
                }
                let mut result = match &post_guardrails.blocked {
                    Some(blocked) => guardrail_block_response(blocked),
                    None => (StatusCode::OK, Json(value)).into_response(),
                };
                attach_served_model(&mut result, final_served_model.as_ref());
                model_alias_response::rewrite(
                    guardrail_pii::wrap_stream(result, pii_stream_mode),
                    response_alias,
                )
                .await
            }
            _ => error(StatusCode::BAD_GATEWAY, "Invalid Gemini response"),
        };
    }
    if final_responses_translated && response.status().is_success() {
        let Some(response) = response.into_streaming() else {
            return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
        };
        if parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true) {
            // The translated frames are Chat Completions SSE ending in a usage chunk,
            // so the usage wrapper settles the reservation on the translated stream.
            let body = if let Some(accounting) = final_accounting {
                let context = match accounting.into_context(product_access.as_ref()) {
                    Ok(context) => context,
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Usage accounting unavailable",
                        )
                    }
                };
                usage_stream::forward_source(
                    Box::pin(responses_adapter::translate(response)),
                    ProviderProtocol::OpenAi,
                    context,
                    (permit, client_permit),
                    provider_load_guard,
                )
            } else {
                let stream = responses_adapter::translate(response).map(move |chunk| {
                    let _keep_alive = (&permit, &client_permit, &provider_load_guard);
                    chunk
                });
                Body::from_stream(stream)
            };
            let mut result = (
                [
                    (header::CONTENT_TYPE, "text/event-stream"),
                    (header::CACHE_CONTROL, "no-cache"),
                    (header::HeaderName::from_static("x-accel-buffering"), "no"),
                ],
                body,
            )
                .into_response();
            attach_served_model(&mut result, final_served_model.as_ref());
            return model_alias_response::rewrite(
                guardrail_pii::wrap_stream(result, pii_stream_mode),
                response_alias,
            )
            .await;
        }
        let read = async {
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| ())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                    return Err(());
                }
                bytes.extend_from_slice(&chunk);
            }
            responses_adapter::aggregate(&bytes)
        };
        return match tokio::time::timeout(HEADER_TIMEOUT, read).await {
            Ok(Ok(mut value)) => {
                let post_guardrails = guardrails::check_response(&mut value, &guardrail_context);
                record_guardrail_events(
                    guardrail_recorder.as_ref(),
                    post_guardrails.events,
                    guardrail_key_id.as_deref(),
                );
                if let Some(accounting) = final_accounting {
                    let Ok(usage) = accounting::ChatUsage::from_response(&value) else {
                        return error(
                            StatusCode::BAD_GATEWAY,
                            "Provider response is missing valid token usage",
                        );
                    };
                    if accounting
                        .record(product_access.as_ref(), &usage)
                        .await
                        .is_err()
                    {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Usage accounting unavailable",
                        );
                    }
                }
                let mut result = match &post_guardrails.blocked {
                    Some(blocked) => guardrail_block_response(blocked),
                    None => (StatusCode::OK, Json(value)).into_response(),
                };
                attach_served_model(&mut result, final_served_model.as_ref());
                model_alias_response::rewrite(
                    guardrail_pii::wrap_stream(result, pii_stream_mode),
                    response_alias,
                )
                .await
            }
            _ => error(StatusCode::BAD_GATEWAY, "Invalid Responses stream"),
        };
    }
    if let Some((tool_names, target_model)) =
        final_anthropic_names.filter(|_| response.status().is_success())
    {
        let Some(response) = response.into_streaming() else {
            return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
        };
        if parsed.get("stream").and_then(serde_json::Value::as_bool) == Some(true) {
            let event_stream = response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| {
                    value
                        .split(';')
                        .next()
                        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"))
                });
            if !event_stream {
                return error(
                    StatusCode::BAD_GATEWAY,
                    "Invalid Anthropic stream content type",
                );
            }
            let include_usage = parsed
                .pointer("/stream_options/include_usage")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            // The translated frames are Chat Completions SSE ending in a usage chunk
            // (accounted clients must ask for it), so the usage wrapper settles the
            // reservation on the translated stream.
            let translated = anthropic_stream::translate(
                response,
                include_usage,
                tool_names,
                chat_output,
                final_provider_name.unwrap_or_default(),
            );
            let body = if let Some(accounting) = final_accounting {
                let context = match accounting.into_context(product_access.as_ref()) {
                    Ok(context) => context,
                    Err(_) => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Usage accounting unavailable",
                        )
                    }
                };
                usage_stream::forward_source(
                    Box::pin(translated),
                    ProviderProtocol::OpenAi,
                    context,
                    (permit, client_permit),
                    provider_load_guard,
                )
            } else {
                let stream = translated.map(move |chunk| {
                    let _keep_alive = (&permit, &client_permit, &provider_load_guard);
                    chunk
                });
                Body::from_stream(stream)
            };
            let mut result = (
                [
                    (header::CONTENT_TYPE, "text/event-stream"),
                    (header::CACHE_CONTROL, "no-cache"),
                    (header::HeaderName::from_static("x-accel-buffering"), "no"),
                ],
                body,
            )
                .into_response();
            attach_served_model(&mut result, final_served_model.as_ref());
            return model_alias_response::rewrite(
                guardrail_pii::wrap_stream(result, pii_stream_mode),
                response_alias,
            )
            .await;
        }
        let read = async {
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| ())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                    return Err(());
                }
                bytes.extend_from_slice(&chunk);
            }
            let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
            let mut answer = translation::response_with_tools(&value, &tool_names)?;
            if value
                .pointer("/usage/estimated")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                if let Ok(mut slot) = answer_hooks.client_usage.lock() {
                    if let Some(context) = slot.as_mut() {
                        context.note_estimate();
                    }
                }
            }
            if let Some(options) = chat_output {
                options.sanitize(
                    &mut answer,
                    final_provider_name.as_deref().unwrap_or(""),
                    &target_model,
                );
                // A textual tool envelope represents a client-side call only.
                // It must never enter a server-owned loop or the replay cache.
                if follow_up.is_none()
                    && answer_hooks
                        .tool_loop
                        .lock()
                        .is_ok_and(|slot| slot.is_none())
                    && answer_hooks.skills.lock().is_ok_and(|slot| slot.is_none())
                    && translation::textual_tools::promote(&mut answer, &tool_names, &body)
                {
                    if let Ok(mut cache) = answer_hooks.cache.lock() {
                        *cache = None;
                    }
                }
            }
            Ok::<_, ()>(answer)
        };
        return match tokio::time::timeout(HEADER_TIMEOUT, read).await {
            Ok(Ok(mut value)) => {
                let post_guardrails = guardrails::check_response(&mut value, &guardrail_context);
                record_guardrail_events(
                    guardrail_recorder.as_ref(),
                    post_guardrails.events,
                    guardrail_key_id.as_deref(),
                );
                if let Some(accounting) = final_accounting {
                    let Ok(usage) = accounting::ChatUsage::from_response(&value) else {
                        return error(
                            StatusCode::BAD_GATEWAY,
                            "Provider response is missing valid token usage",
                        );
                    };
                    if accounting
                        .record(product_access.as_ref(), &usage)
                        .await
                        .is_err()
                    {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Usage accounting unavailable",
                        );
                    }
                }
                let mut result = match &post_guardrails.blocked {
                    Some(blocked) => guardrail_block_response(blocked),
                    None => (StatusCode::OK, Json(value)).into_response(),
                };
                attach_served_model(&mut result, final_served_model.as_ref());
                model_alias_response::rewrite(
                    guardrail_pii::wrap_stream(result, pii_stream_mode),
                    response_alias,
                )
                .await
            }
            _ => error(StatusCode::BAD_GATEWAY, "Invalid Anthropic response"),
        };
    }
    // Media under native accounting: the units come from the request (speech)
    // or the answer (images, transcription seconds), settled on the media paths.
    let (final_accounting, mut media_accounting) = match final_accounting {
        Some(attempt) if attempt.is_media() && response.status().is_success() => {
            (None, Some(attempt))
        }
        other => (other, None),
    };
    // Legacy speech route: TTS is billed per input character (the UTF-16
    // length of `input`), and the audio passes through untouched.
    if protocol == ProviderProtocol::OpenAiSpeech {
        if let Some(attempt) = media_accounting.take() {
            let characters = parsed
                .get("input")
                .and_then(serde_json::Value::as_str)
                .map_or(0, |input| input.encode_utf16().count() as u64);
            if attempt.record_units(characters).await.is_err() {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Usage accounting unavailable",
                );
            }
        }
    }
    if matches!(
        protocol,
        ProviderProtocol::OpenAiTranscriptions | ProviderProtocol::OpenAiTranslations
    ) {
        if let Some(attempt) = media_accounting.take() {
            return accounted_transcription(
                response,
                attempt,
                final_served_model.as_ref(),
                response_alias,
            )
            .await;
        }
    }
    if response.status().is_success() {
        if let Some(accounting_attempt) = final_accounting {
            let status = response.status();
            let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
            if accounting_stream {
                if let Some(blocked) = &passthrough_block {
                    return guardrail_block_response(blocked);
                }
                let Some(response) = response.into_streaming() else {
                    return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
                };
                let event_stream = content_type
                    .as_ref()
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| {
                        v.split(';').next().is_some_and(|media| {
                            media.trim().eq_ignore_ascii_case("text/event-stream")
                        })
                    });
                if !event_stream {
                    return error(
                        StatusCode::BAD_GATEWAY,
                        "Invalid provider stream content type",
                    );
                }
                let usage_context = match accounting_attempt {
                    UsageAttempt::Product {
                        connection,
                        model,
                        prices,
                        event_id,
                    } => {
                        let Some(access) = &product_access else {
                            return error(
                                StatusCode::SERVICE_UNAVAILABLE,
                                "Usage accounting unavailable",
                            );
                        };
                        usage_stream::UsageContext::Product {
                            connection,
                            event_id,
                            key: access.key_id.clone(),
                            model,
                            prices,
                            usage_attributes: access.usage_attributes.clone(),
                        }
                    }
                    UsageAttempt::Native {
                        control,
                        identity,
                        attribution,
                        provider,
                        model,
                        prices,
                        event_id,
                        connection_id,
                    } => usage_stream::UsageContext::Native {
                        control,
                        identity,
                        attribution,
                        provider,
                        model,
                        prices,
                        event_id,
                        connection_id,
                    },
                    UsageAttempt::NativeUnit { .. } => {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Unit usage cannot be streamed",
                        )
                    }
                };
                let body = usage_stream::forward(
                    response,
                    protocol,
                    usage_context,
                    (permit, client_permit),
                    provider_load_guard,
                );
                let mut result = Response::new(body);
                *result.status_mut() = status;
                result.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                result
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                result
                    .headers_mut()
                    .insert("x-accel-buffering", HeaderValue::from_static("no"));
                attach_served_model(&mut result, final_served_model.as_ref());
                return model_alias_response::rewrite(
                    guardrail_pii::wrap_stream(result, pii_stream_mode),
                    response_alias,
                )
                .await;
            }
            let Some(mut stream) = response.into_body_stream() else {
                return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
            };
            let read = async {
                let mut bytes = Vec::new();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(|_| ())?;
                    if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                        return Err(());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok::<_, ()>(bytes)
            };
            let bytes = match tokio::time::timeout(HEADER_TIMEOUT, read).await {
                Ok(Ok(bytes)) => bytes,
                _ => return error(StatusCode::BAD_GATEWAY, "Invalid provider response"),
            };
            let recorded = match accounting_attempt {
                rerank @ UsageAttempt::NativeUnit { .. } => {
                    let priced = matches!(&rerank, UsageAttempt::NativeUnit { price: Some(_), .. });
                    let value = match serde_json::from_slice::<serde_json::Value>(&bytes) {
                        Ok(value) => value,
                        Err(_) => return error(StatusCode::BAD_GATEWAY, "Invalid rerank response"),
                    };
                    let search_units = match value.pointer("/meta/billed_units/search_units") {
                        Some(value) => match value.as_u64() {
                            Some(units) => units,
                            None => {
                                return error(
                                    StatusCode::BAD_GATEWAY,
                                    "Provider response contains invalid rerank usage",
                                )
                            }
                        },
                        None if priced => {
                            return error(
                                StatusCode::BAD_GATEWAY,
                                "Priced rerank response is missing billed search units",
                            )
                        }
                        None => 0,
                    };
                    rerank.record_units(search_units).await
                }
                token_attempt @ (UsageAttempt::Product { .. } | UsageAttempt::Native { .. }) => {
                    let native = matches!(token_attempt, UsageAttempt::Native { .. });
                    let mut reported_tier = None;
                    let usage = serde_json::from_slice::<serde_json::Value>(&bytes)
                        .ok()
                        .and_then(|v| {
                            if v.get("service_tier").is_some_and(|tier| {
                                !tier.is_null() && tier.as_str() != Some("default")
                            }) && !native
                            {
                                return None;
                            }
                            reported_tier = codex_request::reported_service_tier(&v);
                            match protocol {
                                ProviderProtocol::OpenAiEmbeddings => {
                                    accounting::ChatUsage::from_embedding_response(&v).ok()
                                }
                                ProviderProtocol::OpenAiResponses => {
                                    accounting::ChatUsage::from_responses_response(&v).ok()
                                }
                                ProviderProtocol::Anthropic => {
                                    accounting::ChatUsage::from_anthropic_response(&v).ok()
                                }
                                ProviderProtocol::Gemini => {
                                    accounting::ChatUsage::from_gemini_response(&v).ok()
                                }
                                ProviderProtocol::Antigravity => {
                                    accounting::ChatUsage::from_gemini_response(
                                        v.get("response").unwrap_or(&v),
                                    )
                                    .ok()
                                }
                                _ => accounting::ChatUsage::from_response(&v).ok(),
                            }
                        });
                    let Some(usage) = usage else {
                        return error(
                            StatusCode::BAD_GATEWAY,
                            "Provider response is missing valid token usage",
                        );
                    };
                    token_attempt
                        .with_reported_tier(reported_tier)
                        .record(product_access.as_ref(), &usage)
                        .await
                }
            };
            if recorded.is_err() {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Usage accounting unavailable",
                );
            }
            if let Some(blocked) = &passthrough_block {
                return guardrail_block_response(blocked);
            }
            // Legacy filterUsageForFormat: internal usage fields never reach the client.
            let bytes = usage_client_filter::json_body(&bytes).unwrap_or(bytes);
            let mut result = Response::new(Body::from(bytes));
            *result.status_mut() = status;
            if let Some(content_type) = content_type {
                result
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, content_type);
            }
            attach_served_model(&mut result, final_served_model.as_ref());
            return model_alias_response::rewrite(
                guardrail_pii::wrap_stream(result, pii_stream_mode),
                response_alias,
            )
            .await;
        }
    }
    // Legacy fetchImageEndpoint: an image answer is reduced to {created, data}, and
    // a 2xx without a usable image is a retryable 502.
    if matches!(
        protocol,
        ProviderProtocol::OpenAiImages | ProviderProtocol::OpenAiImageEdits
    ) && response.status().is_success()
    {
        let Some(response) = response.into_streaming() else {
            return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
        };
        let read = async {
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| ())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_IMAGE_RESPONSE_BYTES {
                    return Err(());
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(bytes)
        };
        let bytes = match tokio::time::timeout(IMAGE_RESPONSE_TIMEOUT, read).await {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(())) => return error(StatusCode::BAD_GATEWAY, "Invalid image response"),
            Err(_) => return error(StatusCode::GATEWAY_TIMEOUT, "Image provider timed out"),
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let prompt = parsed["prompt"].as_str().map(str::to_owned);
        let normalized = if final_antigravity_image {
            image_generation::normalize_antigravity_response(&bytes, now, prompt.as_deref())
        } else {
            image_generation::normalize_response(&bytes, now, prompt.as_deref())
        };
        return match normalized {
            Ok(value) => {
                if let Some(attempt) = media_accounting.take() {
                    let returned = value
                        .get("data")
                        .and_then(serde_json::Value::as_array)
                        .map_or(0, Vec::len);
                    let images = image_units(parsed.get("n"), returned);
                    if attempt.record_units(images).await.is_err() {
                        return error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Usage accounting unavailable",
                        );
                    }
                }
                let mut result = (StatusCode::OK, Json(value)).into_response();
                attach_served_model(&mut result, final_served_model.as_ref());
                model_alias_response::rewrite(
                    guardrail_pii::wrap_stream(result, pii_stream_mode),
                    response_alias,
                )
                .await
            }
            Err(message) => error(StatusCode::BAD_GATEWAY, message),
        };
    }
    // Legacy embeddings handler (handleUpstreamFailure, then toJsonErrorPayload in
    // the embeddings service): a failed embedding keeps the upstream status and
    // answers the error body normalized to an {error} payload.
    if !response.status().is_success() && protocol == ProviderProtocol::OpenAiEmbeddings {
        return embedding_upstream_failure(response).await;
    }
    // Legacy rerank handler: the provider's message (or "Provider returned HTTP
    // N") in the public error body, with the upstream status.
    if !response.status().is_success() && protocol == ProviderProtocol::CohereRerank {
        return rerank_upstream_failure(response).await;
    }
    // Legacy shaped speech handlers: their own errorResponse (a MiniMax
    // envelope error, a failed Kie task), else upstreamErrorResponse.
    if !response.status().is_success()
        && protocol == ProviderProtocol::OpenAiSpeech
        && final_provider_name
            .as_deref()
            .is_some_and(speech_providers::shapes)
        && response
            .headers()
            .contains_key(transcription_providers::LOCAL_ERROR_HEADER)
    {
        let status = response.status();
        let text = provider_error_text(response).await;
        return legacy_error_response(status, &transcription_providers::local_error_message(&text));
    }
    if !response.status().is_success()
        && matches!(
            protocol,
            ProviderProtocol::OpenAiSpeech
                | ProviderProtocol::OpenAiTranslations
                | ProviderProtocol::OpenAiModerations
        )
    {
        return media_upstream_failure(response, protocol).await;
    }
    // Legacy transcription provider formats: the handler's own
    // errorResponse (a failed or timed-out job), else upstreamErrorResponse.
    if !response.status().is_success()
        && protocol == ProviderProtocol::OpenAiTranscriptions
        && final_provider_name
            .as_deref()
            .is_some_and(transcription_providers::serves)
    {
        if response
            .headers()
            .contains_key(transcription_providers::LOCAL_ERROR_HEADER)
        {
            let status = response.status();
            let text = provider_error_text(response).await;
            return legacy_error_response(
                status,
                &transcription_providers::local_error_message(&text),
            );
        }
        return media_upstream_failure(response, ProviderProtocol::OpenAiSpeech).await;
    }
    // Legacy default transcription branch: upstreamErrorResponse, as speech.
    if !response.status().is_success()
        && protocol == ProviderProtocol::OpenAiTranscriptions
        && final_provider_name
            .as_deref()
            .is_some_and(audio_transcription::serves_multipart)
    {
        return media_upstream_failure(response, ProviderProtocol::OpenAiSpeech).await;
    }
    // Legacy chatCore createErrorResult: a failed chat, messages or responses
    // request answers with the sanitized public envelope, never the raw
    // provider body; a Claude-format client keeps an eligible 4xx shape. The
    // native Gemini and Antigravity routes go through the same legacy chat
    // handler, which hands its error response back unchanged.
    if !response.status().is_success()
        && matches!(
            protocol,
            ProviderProtocol::OpenAi
                | ProviderProtocol::Anthropic
                | ProviderProtocol::Gemini
                | ProviderProtocol::Antigravity
                | ProviderProtocol::OpenAiResponses
                | ProviderProtocol::OpenAiImages
                | ProviderProtocol::OpenAiImageEdits
                | ProviderProtocol::OpenAiTranscriptions
        )
    {
        return public_upstream_failure(
            response,
            client_protocol == ProviderProtocol::Anthropic,
            final_provider_name.as_deref().unwrap_or_default(),
        )
        .await;
    }
    let status = response.status();
    let mut headers = HeaderMap::new();
    for name in [
        header::CONTENT_TYPE,
        header::CACHE_CONTROL,
        header::RETRY_AFTER,
    ] {
        if let Some(value) = response.headers().get(&name) {
            headers.insert(name, value.clone());
        }
    }
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    // The permit is retained until the upstream stream finishes or the client drops it.
    let Some(stream) = response.into_body_stream() else {
        return error(StatusCode::BAD_GATEWAY, "Invalid provider error response");
    };
    // Legacy passthroughTailProcessor: a failure event after the first byte of
    // a passthrough stream reaches the client from its public pieces only.
    let event_stream = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    let passthrough_event_stream = status.is_success()
        && event_stream
        && matches!(
            protocol,
            ProviderProtocol::OpenAi
                | ProviderProtocol::Anthropic
                | ProviderProtocol::OpenAiResponses
        );
    let stream = if passthrough_event_stream {
        stream_failure_projection::project(stream)
    } else if status.is_success()
        && passthrough_json_answer(&headers)
        && matches!(
            protocol,
            ProviderProtocol::OpenAi
                | ProviderProtocol::Anthropic
                | ProviderProtocol::OpenAiResponses
                | ProviderProtocol::Gemini
        )
    {
        // Legacy filterUsageForFormat: internal usage fields never reach the client.
        usage_client_filter::json_stream(stream, MAX_BODY_BYTES)
    } else {
        stream
    };
    let stream = stream.map(move |chunk| {
        let _keep_alive = (&permit, &client_permit, &provider_load_guard);
        chunk
    });
    let mut result = Response::new(Body::from_stream(stream));
    *result.status_mut() = status;
    *result.headers_mut() = headers;
    attach_served_model(&mut result, final_served_model.as_ref());
    model_alias_response::rewrite(
        guardrail_pii::wrap_stream(result, pii_stream_mode),
        response_alias,
    )
    .await
}

/// Whether a passthrough answer is JSON (`application/json` or `+json`).
fn passthrough_json_answer(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|media| media.trim().to_ascii_lowercase())
        .is_some_and(|media| media == "application/json" || media.ends_with("+json"))
}

/// The upstream Retry-After header in milliseconds (legacy
/// parseUpstreamError: whole seconds or a future HTTP date).
fn retry_after_header_ms(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    // parseInt: the leading digits.
    let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
    if let Some(seconds) = digits.parse::<u64>().ok().filter(|seconds| *seconds > 0) {
        return Some(seconds.saturating_mul(1000));
    }
    let at = httpdate_to_system_time(value)?;
    at.duration_since(SystemTime::now())
        .ok()
        .map(|remaining| remaining.as_millis() as u64)
        .filter(|ms| *ms > 0)
}

fn httpdate_to_system_time(value: &str) -> Option<SystemTime> {
    let parsed = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let millis = u64::try_from(parsed.timestamp_millis()).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_millis(millis))
}

/// Legacy `AntigravityExecutor.transformRequest` project gate for one target:
/// `Ok(Some)` a project discovered now, `Ok(None)` nothing to do (a stored or
/// client project, or no control plane), `Err(requires_manual)` no project.
async fn antigravity_request_project(
    control: Option<&control_plane::ControlPlane>,
    target: Option<&ModelTarget>,
    parsed: &serde_json::Value,
) -> Result<Option<String>, bool> {
    let (Some(control), Some(target)) = (control, target) else {
        return Ok(None);
    };
    let client_project = parsed
        .get("project")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .is_some_and(|project| !project.is_empty() && project != "__REQUIRES_GCP_PROJECT__");
    if target.antigravity_project.is_some() || client_project {
        return Ok(None);
    }
    let Some(provider_id) = target.provider_id.as_deref() else {
        return Ok(None);
    };
    match control.agy_request_project(provider_id).await {
        control_plane::AgyRequestProject::Project(project) => Ok(Some(project)),
        control_plane::AgyRequestProject::RequiresManualProject => Err(true),
        control_plane::AgyRequestProject::Missing => Err(false),
    }
}

/// The legacy typed 422 of an Antigravity account without a Cloud Code
/// project: `gcp_project_required` when Google asked for a manually entered
/// project, else `missing_project_id`.
fn antigravity_missing_project_error(requires_manual: bool) -> Response {
    let body = if requires_manual {
        serde_json::json!({"error": {
            "message": "GCP_PROJECT_REQUIRED: Google Antigravity now requires a free GCP Project ID. Create one at console.cloud.google.com and enter it in Providers → Antigravity (connection settings → Project ID). Automatic project creation is no longer available for personal accounts.",
            "type": "gcp_project_required",
            "code": "gcp_project_required",
        }})
    } else {
        serde_json::json!({"error": {
            "message": "Missing Google projectId for Antigravity account. Auto-discovery via loadCodeAssist found no Cloud Code project. Please reconnect OAuth in Providers → Antigravity (and ensure the Google account has completed Gemini Code Assist onboarding).",
            "type": "oauth_missing_project_id",
            "code": "missing_project_id",
        }})
    };
    (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
}

/// The error body of a failed provider answer as text (bounded in size and time;
/// empty when unreadable).
async fn provider_error_text(response: ProviderResponse) -> String {
    match response.error_body() {
        Some(body) => String::from_utf8_lossy(body).into_owned(),
        None => match response.into_body_stream() {
            Some(mut stream) => {
                let read = async {
                    let mut bytes = Vec::new();
                    while let Some(chunk) = stream.next().await {
                        let chunk = chunk.map_err(|_| ())?;
                        if bytes.len().saturating_add(chunk.len()) > MAX_PROVIDER_ERROR_BODY_BYTES {
                            return Err(());
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok::<_, ()>(bytes)
                };
                match tokio::time::timeout(PROVIDER_ERROR_BODY_TIMEOUT, read).await {
                    Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                    _ => String::new(),
                }
            }
            None => String::new(),
        },
    }
}

/// The images an accounted image answer is charged for, like the legacy
/// generations route: `Math.max(Number(body.n) || 1, data.length)`, floored
/// and never negative like `computeImageCost`.
fn image_units(requested: Option<&serde_json::Value>, returned: usize) -> u64 {
    let requested = match requested {
        Some(serde_json::Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(serde_json::Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(serde_json::Value::Bool(true)) => 1.0,
        _ => 0.0,
    };
    let requested = if requested == 0.0 || requested.is_nan() {
        1.0
    } else {
        requested
    };
    let units = requested.max(returned as f64).floor();
    if units <= 0.0 {
        0
    } else {
        units as u64
    }
}

/// The audio seconds of a transcription or translation answer: the OpenAI
/// `usage.seconds`, else the verbose `duration`, rounded up; a text answer
/// carries none.
fn transcription_seconds(body: &[u8]) -> u64 {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return 0;
    };
    value
        .pointer("/usage/seconds")
        .and_then(serde_json::Value::as_f64)
        .or_else(|| value.get("duration").and_then(serde_json::Value::as_f64))
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map_or(0, |seconds| seconds.ceil() as u64)
}

/// A successful transcription or translation under native accounting: the
/// answer is read, its seconds recorded at the legacy zero price, and passed
/// on with its content type.
async fn accounted_transcription(
    response: ProviderResponse,
    attempt: UsageAttempt,
    served_model: Option<&HeaderValue>,
    alias: Option<&str>,
) -> Response {
    let status = response.status();
    let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
    let Some(mut stream) = response.into_body_stream() else {
        return error(StatusCode::BAD_GATEWAY, "Invalid provider response");
    };
    let read = async {
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| ())?;
            if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                return Err(());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok::<_, ()>(bytes)
    };
    let bytes = match tokio::time::timeout(HEADER_TIMEOUT, read).await {
        Ok(Ok(bytes)) => bytes,
        _ => return error(StatusCode::BAD_GATEWAY, "Invalid provider response"),
    };
    if attempt
        .record_units(transcription_seconds(&bytes))
        .await
        .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Usage accounting unavailable",
        );
    }
    let mut result = Response::new(Body::from(bytes));
    *result.status_mut() = status;
    if let Some(content_type) = content_type {
        result
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
    }
    attach_served_model(&mut result, served_model);
    model_alias_response::rewrite(result, alias).await
}

/// The answer to a failed rerank (legacy `handleRerank`): the provider's
/// `message`, else its `error.message`, else "Provider returned HTTP N",
/// sanitized into the public error body with the upstream status.
async fn rerank_upstream_failure(response: ProviderResponse) -> Response {
    let status = response.status();
    let text = provider_error_text(response).await;
    let body = serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default();
    let non_empty = |value: Option<&serde_json::Value>| {
        value
            .and_then(serde_json::Value::as_str)
            .filter(|message| !message.is_empty())
            .map(str::to_owned)
    };
    let message = non_empty(body.get("message"))
        .or_else(|| non_empty(body.get("error").and_then(|error| error.get("message"))))
        .unwrap_or_else(|| format!("Provider returned HTTP {}", status.as_u16()));
    legacy_error_response(status, &message)
}

/// Legacy `errorResponse`: the sanitized message in the public error body,
/// with the routing reason headers of that body.
fn legacy_error_response(status: StatusCode, message: &str) -> Response {
    let payload = public_error::build_error_body(
        status.as_u16(),
        &error_sanitization::sanitize_error_message(message),
        None,
        &public_error::Classification::default(),
    );
    let routing = public_error::routing_error_headers(status.as_u16(), &payload);
    let mut result = (status, Json(payload)).into_response();
    for (name, value) in routing {
        if let Ok(value) = HeaderValue::from_str(&value) {
            result.headers_mut().insert(name, value);
        }
    }
    result
}

/// The answer to a failed speech, translation or moderation request: the
/// legacy `upstreamErrorResponse` body for speech (`{error: {message, code}}`),
/// `errorResponse` with the handler's message for translations, and
/// `buildSanitizedUpstreamErrorResponse` for moderations.
async fn media_upstream_failure(
    response: ProviderResponse,
    protocol: ProviderProtocol,
) -> Response {
    let status = response.status();
    let text = provider_error_text(response).await;
    match protocol {
        ProviderProtocol::OpenAiSpeech => {
            let message = error_sanitization::sanitize_error_message(
                &audio_speech::failure_message(&text, status.as_u16()),
            );
            (
                status,
                Json(serde_json::json!({"error": {"message": message, "code": status.as_u16()}})),
            )
                .into_response()
        }
        ProviderProtocol::OpenAiTranslations => legacy_error_response(
            status,
            &audio_translation::failure_message(&text, status.as_u16()),
        ),
        _ => (
            status,
            Json(public_error::sanitized_upstream_error_body(
                status.as_u16(),
                &text,
                &format!("Moderation provider returned HTTP {}", status.as_u16()),
            )),
        )
            .into_response(),
    }
}

/// The answer to a failed embedding (legacy embeddings service): the upstream
/// status and Retry-After with the body normalized by `toJsonErrorPayload`.
async fn embedding_upstream_failure(response: ProviderResponse) -> Response {
    let status = response.status();
    let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
    let text = provider_error_text(response).await;
    let payload = upstream_error_payload::from_text(&text, "Embedding provider error");
    let mut result = (status, Json(payload)).into_response();
    if let Some(value) = retry_after {
        result.headers_mut().insert(header::RETRY_AFTER, value);
    }
    result
}

/// The public answer to a provider failure (legacy createErrorResult over
/// parseUpstreamError), with the upstream Retry-After kept.
async fn public_upstream_failure(
    response: ProviderResponse,
    claude_client: bool,
    provider: &str,
) -> Response {
    let status = response.status();
    let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
    let header_ms = retry_after_header_ms(response.headers());
    let text = provider_error_text(response).await;
    let upstream = public_error::parse_upstream_error(status.as_u16(), &text, provider);
    let retry_after_ms = public_error::upstream_retry_after_ms(
        status.as_u16(),
        provider,
        &upstream.message,
        header_ms,
    );
    let failure =
        public_error::upstream_failure(status.as_u16(), &upstream, retry_after_ms, claude_client);
    let mut result = (status, Json(failure.body)).into_response();
    if let Some(seconds) = failure.retry_after_seconds {
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            result.headers_mut().insert(header::RETRY_AFTER, value);
        }
    } else if let Some(value) = retry_after {
        result.headers_mut().insert(header::RETRY_AFTER, value);
    }
    result
}

async fn record_route_outcome(
    state: &ProxyState,
    route: Option<&ModelRoute>,
    target: &ModelTarget,
    combo_id: &str,
    control_authoritative: bool,
    success: bool,
) {
    let Some(route) = route.filter(|route| route.strategy == RouteStrategy::Lkgp) else {
        return;
    };
    if control_authoritative {
        let Some(control) = &state.control_plane else {
            return;
        };
        let result = if success {
            control.record_route_success(combo_id, target).await
        } else {
            control.record_route_failure(combo_id, target).await
        };
        if result.is_err() {
            eprintln!("LKGP route pin persistence unavailable");
        }
    } else if success {
        route.set_last_good(target);
    } else {
        route.clear_last_good(target);
    }
}

#[cfg(test)]
mod address_tests {
    use super::*;

    // Legacy classifyModelSupportedEndpoints and the catalog's
    // supported_endpoints rule for a custom model row.
    #[test]
    fn custom_model_endpoints_type_the_catalog_row() {
        let row = |endpoints: &[&'static str]| {
            let metadata: catalog::ModelMetadata =
                serde_json::from_value(serde_json::json!({"id":"example"})).unwrap();
            let mut listed = listed_direct_model("node/example".to_owned(), metadata, 0);
            apply_custom_endpoints(&mut listed, endpoints);
            let row = serde_json::to_value(&listed).unwrap();
            (
                row["type"].clone(),
                row.get("subtype").cloned(),
                row.get("supported_endpoints").cloned(),
            )
        };
        let text = |value: &str| serde_json::Value::from(value);
        assert_eq!(row(&["chat"]), (text("chat"), None, None));
        assert_eq!(
            row(&["videos"]),
            (text("video"), None, Some(serde_json::json!(["videos"])))
        );
        assert_eq!(
            row(&["chat", "images"]),
            (
                text("image"),
                None,
                Some(serde_json::json!(["chat", "images"]))
            )
        );
        assert_eq!(
            row(&["rerank", "embeddings"]).0,
            text("embedding"),
            "embeddings rank first"
        );
        assert_eq!(
            row(&["audio-speech"]),
            (
                text("audio"),
                Some(text("speech")),
                Some(serde_json::json!(["audio-speech"]))
            )
        );
        assert_eq!(row(&["audio"]).1, Some(text("transcription")));
        assert_eq!(row(&["audio-speech", "audio-transcriptions"]).1, None);
        // An endpoint the classifier does not rank keeps the chat type.
        assert_eq!(
            row(&["images-generations"]),
            (
                text("chat"),
                None,
                Some(serde_json::json!(["images-generations"]))
            )
        );
    }

    #[test]
    fn missing_input_modalities_do_not_claim_vision_is_unsupported() {
        let metadata: catalog::ModelMetadata = serde_json::from_value(serde_json::json!({
            "id":"example", "modalities":{"input":[],"output":["text"]}
        }))
        .unwrap();
        let listed = listed_direct_model("test/example".to_owned(), metadata, 0);
        assert!(listed.capabilities.is_none());
    }

    // tests/redrouter/native/catalog-display-names.test.ts
    #[test]
    fn listed_names_are_normalized_for_display_without_changing_ids() {
        let named = |id: &str, name: Option<&str>| -> catalog::ModelMetadata {
            serde_json::from_value(serde_json::json!({"id": id, "name": name})).unwrap()
        };
        let rows = catalog_rows(vec![
            listed_direct_model(
                "openrouter/z-ai/glm-5.3".to_owned(),
                named("z-ai/glm-5.3", Some("Z.ai: GLM 5.3")),
                0,
            ),
            listed_direct_model(
                "zai/glm-5.3-flash".to_owned(),
                named("glm-5.3-flash", Some("glm-5.3-flash")),
                0,
            ),
            listed_direct_model("openai/gpt-5".to_owned(), named("gpt-5", None), 0),
        ]);
        let names: BTreeMap<&str, Option<&str>> = rows
            .iter()
            .map(|row| (row.id.as_str(), row.name.as_deref()))
            .collect();
        assert_eq!(names["openrouter/z-ai/glm-5.3"], Some("GLM 5.3"));
        assert_eq!(names["zai/glm-5.3-flash"], Some("GLM 5.3 Flash"));
        assert_eq!(names["openai/gpt-5"], None);
        let serialized = serde_json::to_value(&rows).unwrap();
        assert!(serialized
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "openai/gpt-5" && row.get("name").is_none()));
    }

    // tests/redrouter/native/catalog-capabilities.test.ts
    #[test]
    fn decision_rows_list_as_systemone_with_their_endpoints() {
        let metadata = |id: &str| -> catalog::ModelMetadata {
            serde_json::from_value(serde_json::json!({"id": id, "tool_call": true})).unwrap()
        };
        let rows = catalog_rows(vec![
            listed_direct_model("openai/gpt-5".to_owned(), metadata("gpt-5"), 0),
            listed_direct_model(
                "openrouter/typesafe/jev-1.13".to_owned(),
                metadata("typesafe/jev-1.13"),
                0,
            ),
        ]);
        let rows = serde_json::to_value(&rows).unwrap();
        let decision = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "openrouter/typesafe/jev-1.13")
            .unwrap();
        assert_eq!(decision["type"], "systemone");
        assert_eq!(decision["availability"], "not_probed");
        assert_eq!(
            decision["supported_endpoints"],
            serde_json::json!(["systemone", "decisions"])
        );
        assert_eq!(decision["capabilities"]["chat"], false);
        assert_eq!(decision["capabilities"]["decision"], true);
        assert_eq!(decision["capabilities"]["tool_calling"], false);
        let chat = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "openai/gpt-5")
            .unwrap();
        assert_eq!(chat["type"], "chat");
        assert!(chat.get("availability").is_none());
        assert!(chat.get("supported_endpoints").is_none());
        assert_eq!(
            catalog_listing::model_kind_id_format(
                rows.as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| row["type"] == "systemone")
                    .map(|row| row["id"].as_str())
            ),
            "prefixed"
        );
    }

    #[test]
    fn usage_attribution_prefers_body_user_and_normalizes_tags() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-red-router-end-user",
            HeaderValue::from_static("header-user"),
        );
        headers.insert(
            "x-red-router-tags",
            HeaderValue::from_static("Team-A, production"),
        );
        let body = serde_json::json!({
            "user": "body-user",
            "metadata": {"tags": ["TEAM-A", " analytics "]}
        });
        let attribution = usage_attribution(&headers, &body).unwrap();
        assert_eq!(attribution.end_user.as_deref(), Some("body-user"));
        assert_eq!(attribution.tags, vec!["team-a", "analytics", "production"]);
    }

    #[test]
    fn context_relay_rejects_ambiguous_or_unsafe_session_headers() {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", HeaderValue::from_static("session-one"));
        assert_eq!(
            parse_context_relay_session_id(&headers).unwrap().as_deref(),
            Some("session-one")
        );
        headers.insert(
            "x-omniroute-session-id",
            HeaderValue::from_static("session-two"),
        );
        assert!(parse_context_relay_session_id(&headers).is_err());

        let mut oversized = HeaderMap::new();
        oversized.insert(
            "x-session-id",
            HeaderValue::from_str(&"x".repeat(257)).unwrap(),
        );
        assert!(parse_context_relay_session_id(&oversized).is_err());
    }

    #[test]
    fn context_relay_uses_each_protocols_native_system_channel() {
        let mut responses = serde_json::json!({"input":"hello","instructions":"existing"});
        inject_context_relay_handoff(
            &mut responses,
            ProviderProtocol::OpenAiResponses,
            "old<&",
            "new",
            None,
        )
        .unwrap();
        let instructions = responses["instructions"].as_str().unwrap();
        assert!(instructions.contains("<previous_model>old&lt;&amp;</previous_model>"));
        assert!(instructions.ends_with("existing"));

        let mut anthropic = serde_json::json!({
            "system":"existing",
            "messages":[{"role":"user","content":"hello"}]
        });
        inject_context_relay_handoff(
            &mut anthropic,
            ProviderProtocol::Anthropic,
            "old",
            "new",
            None,
        )
        .unwrap();
        assert_eq!(anthropic["system"][0]["text"], "existing");
        assert!(anthropic["system"][1]["text"]
            .as_str()
            .unwrap()
            .contains("<current_model>new</current_model>"));
        assert_eq!(anthropic["messages"][0]["content"], "hello");

        let mut gemini = serde_json::json!({"contents":[]});
        inject_context_relay_handoff(&mut gemini, ProviderProtocol::Gemini, "old", "new", None)
            .unwrap();
        assert!(gemini["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .contains("<context_handoff>"));

        let mut chat = serde_json::json!({"messages":[{"role":"user","content":"next"}]});
        let handoff = control_plane::ContextRelayHandoff {
            summary: "Migrating <Next> to Rust".to_owned(),
            key_decisions: vec!["Rust owns persistence".to_owned()],
            task_progress: "Relay storage is ready".to_owned(),
            active_entities: vec!["red-routerd".to_owned()],
            message_count: 7,
            source_model: "old".to_owned(),
        };
        inject_context_relay_handoff(
            &mut chat,
            ProviderProtocol::OpenAi,
            "old",
            "new",
            Some(&handoff),
        )
        .unwrap();
        let content = chat["messages"][0]["content"].as_str().unwrap();
        assert!(content.contains("<session_summary>Migrating &lt;Next&gt; to Rust"));
        assert!(content.contains("<messages_processed>7</messages_processed>"));
        assert_eq!(chat["messages"][1]["content"], "next");
    }

    #[test]
    fn context_relay_accepts_only_structured_provider_summaries() {
        let response = serde_json::json!({
            "choices":[{"message":{"content":"```json\n{\"summary\":\"Continue the Rust port.\",\"keyDecisions\":[\"SQLite remains the default\"],\"taskProgress\":\"Persistence is migrated.\",\"activeEntities\":[\"red-routerd\"]}\n```"}}]
        });
        let parsed = parse_context_relay_summary(&response, "source-model", 4).unwrap();
        assert_eq!(parsed.summary, "Continue the Rust port.");
        assert_eq!(parsed.key_decisions, ["SQLite remains the default"]);
        assert_eq!(parsed.message_count, 4);
        assert!(parse_context_relay_summary(
            &serde_json::json!({"choices":[{"message":{"content":"invented prose"}}]}),
            "source-model",
            4,
        )
        .is_none());
    }

    #[test]
    fn fusion_preserves_native_message_shapes_and_tool_bypass_semantics() {
        let prompt = fusion_judge_prompt(&[
            FusionPanelAnswer {
                target_index: 0,
                text: "first answer".to_owned(),
            },
            FusionPanelAnswer {
                target_index: 1,
                text: "second answer".to_owned(),
            },
        ]);
        assert!(prompt.contains("[Source 1]\nfirst answer"));
        assert!(prompt.contains("[Source 2]\nsecond answer"));

        let gemini = fusion_append_judge_prompt(
            &serde_json::json!({
                "contents":[{"role":"user","parts":[{"text":"question"}]}]
            }),
            prompt.clone(),
        )
        .unwrap();
        assert_eq!(gemini["contents"][0]["parts"][0]["text"], "question");
        assert_eq!(gemini["contents"][1]["role"], "user");
        assert_eq!(gemini["contents"][1]["parts"][0]["text"], prompt);

        let responses = fusion_append_judge_prompt(
            &serde_json::json!({"input":"question"}),
            "judge".to_owned(),
        )
        .unwrap();
        assert_eq!(responses["input"][0]["content"], "question");
        assert_eq!(responses["input"][1]["content"], "judge");

        assert!(fusion_request_has_tools(&serde_json::json!({
            "tools":[{"type":"function"}],
            "tool_choice":"auto"
        })));
        assert!(!fusion_request_has_tools(&serde_json::json!({
            "tools":[{"type":"function"}],
            "tool_choice":"none"
        })));
    }

    #[test]
    fn pipeline_threads_protocol_native_bodies_and_preserves_final_contract() {
        let chat = serde_json::json!({
            "messages":[{"role":"user","content":"original"}],
            "stream":true,
            "tools":[{"type":"function"}]
        });
        let first =
            pipeline_prepend_system_instruction(&chat, Some("draft"), ProviderProtocol::OpenAi)
                .unwrap();
        assert_eq!(first["messages"][0]["role"], "system");
        assert_eq!(first["messages"][1]["content"], "original");
        let final_chat =
            pipeline_transform_body(&chat, Some("polish"), "drafted", ProviderProtocol::OpenAi)
                .unwrap();
        assert_eq!(final_chat["messages"][0]["content"], "polish");
        assert_eq!(final_chat["messages"][1]["content"], "drafted");
        assert_eq!(final_chat["stream"], true);
        assert_eq!(final_chat["tools"][0]["type"], "function");

        let responses = pipeline_prepend_system_instruction(
            &serde_json::json!({"input":"original","stream":true}),
            Some("draft"),
            ProviderProtocol::OpenAiResponses,
        )
        .unwrap();
        assert_eq!(responses["input"][0]["role"], "system");
        assert_eq!(responses["input"][1]["content"], "original");
        let responses = pipeline_transform_body(
            &responses,
            Some("polish"),
            "drafted",
            ProviderProtocol::OpenAiResponses,
        )
        .unwrap();
        assert_eq!(responses["input"][0]["content"], "polish");
        assert_eq!(responses["input"][1]["content"], "drafted");

        let gemini = pipeline_transform_body(
            &serde_json::json!({
                "contents":[{"role":"user","parts":[{"text":"original"}]}]
            }),
            Some("polish"),
            "drafted",
            ProviderProtocol::Gemini,
        )
        .unwrap();
        assert_eq!(
            gemini["contents"][0]["parts"][0]["text"],
            "polish\n\ndrafted"
        );

        let anthropic = pipeline_prepend_system_instruction(
            &serde_json::json!({
                "system":"existing",
                "messages":[{"role":"user","content":"original"}]
            }),
            Some("draft"),
            ProviderProtocol::Anthropic,
        )
        .unwrap();
        assert_eq!(anthropic["system"], "draft\n\nexisting");
        assert_eq!(anthropic["messages"][0]["role"], "user");
        let anthropic = pipeline_transform_body(
            &anthropic,
            Some("polish"),
            "drafted",
            ProviderProtocol::Anthropic,
        )
        .unwrap();
        assert_eq!(anthropic["system"], "polish");
        assert_eq!(anthropic["messages"][0]["content"], "drafted");

        assert_eq!(pipeline_attempt_order(2, 3)[..3], [2, 0, 1]);
    }

    #[tokio::test]
    async fn context_relay_generates_native_gemini_and_antigravity_summaries() {
        let gemini_bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_gemini = gemini_bodies.clone();
        let antigravity_bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_antigravity = antigravity_bodies.clone();
        let antigravity_requests = Arc::new(AtomicUsize::new(0));
        let observed_antigravity_requests = antigravity_requests.clone();
        let app = Router::new()
            .route(
                "/v1beta/models/gemini-2.5-flash:generateContent",
                post(
                    move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                        let observed = observed_gemini.clone();
                        async move {
                            assert_eq!(
                                headers["x-goog-api-key"].to_str().unwrap(),
                                "gemini-secret"
                            );
                            observed.lock().unwrap().push(body);
                            Json(serde_json::json!({
                                "candidates":[{"content":{"role":"model","parts":[{"text":serde_json::json!({
                                    "summary":"Gemini generated the relay summary.",
                                    "keyDecisions":["Use the native Gemini endpoint"],
                                    "taskProgress":"Gemini generation is covered.",
                                    "activeEntities":["gemini-2.5-flash"]
                                }).to_string()}]}}],
                                "usageMetadata":{
                                    "promptTokenCount":7,
                                    "candidatesTokenCount":3,
                                    "totalTokenCount":10
                                }
                            }))
                        }
                    },
                ),
            )
            .route(
                "/v1internal:streamGenerateContent",
                post(
                    move |uri: Uri,
                          headers: HeaderMap,
                          Json(body): Json<serde_json::Value>| {
                        let observed = observed_antigravity.clone();
                        let requests = observed_antigravity_requests.clone();
                        async move {
                            let attempt = requests.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(uri.query(), Some("alt=sse"));
                            assert_eq!(
                                headers[header::AUTHORIZATION].to_str().unwrap(),
                                "Bearer agy-secret"
                            );
                            assert_eq!(
                                headers[header::ACCEPT].to_str().unwrap(),
                                "text/event-stream"
                            );
                            assert_eq!(
                                headers[header::USER_AGENT].to_str().unwrap(),
                                antigravity_headers::request_user_agent(
                                    antigravity_headers::ClientProfile::Cli
                                )
                            );
                            observed.lock().unwrap().push(body);
                            if attempt == 0 {
                                assert_eq!(
                                    headers["x-goog-user-project"].to_str().unwrap(),
                                    "relay-project"
                                );
                                return Response::builder()
                                    .status(StatusCode::FORBIDDEN)
                                    .body(Body::empty())
                                    .unwrap();
                            }
                            assert!(headers.get("x-goog-user-project").is_none());
                            let summary = serde_json::json!({
                                "summary":"Antigravity generated the relay summary.",
                                "keyDecisions":["Use the official CLI envelope"],
                                "taskProgress":"Antigravity SSE decoding is covered.",
                                "activeEntities":["antigravity"]
                            })
                            .to_string();
                            let event = serde_json::json!({"response":{
                                "responseId":"relay-summary",
                                "candidates":[{
                                    "content":{"role":"model","parts":[{"text":summary}]},
                                    "finishReason":"STOP"
                                }],
                                "usageMetadata":{
                                    "promptTokenCount":5,
                                    "candidatesTokenCount":5,
                                    "totalTokenCount":10
                                }
                            }});
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
                                .body(Body::from(format!("data: {event}\n\n")))
                                .unwrap()
                        }
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let gemini_target = ContextRelaySummaryTarget {
            provider_id: None,
            client: client.clone(),
            upstream: reqwest::Url::parse(&format!("http://{address}/v1beta/models")).unwrap(),
            provider_key: HeaderValue::from_static("gemini-secret"),
            custom_headers: HeaderMap::new(),
            protocol: ProviderProtocol::Gemini,
            auth_scheme: ProviderAuthScheme::XGoogApiKey,
            tenant_id: Arc::from("red"),
            provider_name: "google".to_owned(),
            model: "gemini-2.5-flash".to_owned(),
            antigravity_project: None,
            antigravity_session: None,
            antigravity_profile: crate::antigravity_headers::ClientProfile::Cli,
            claude_identity: None,
            rate_limit_scope: resilience::RateLimitScope::Auto,
            circuit: None,
            availability: None,
            in_flight: Arc::new(AtomicUsize::new(0)),
        };
        let ContextRelaySummaryOutcome::Generated(gemini) = generate_context_relay_summary(
            &gemini_target,
            "USER: continue the Rust migration".to_owned(),
            "gemini-source".to_owned(),
            3,
        )
        .await
        else {
            panic!("Gemini context relay summary was not generated");
        };
        assert_eq!(
            gemini.handoff.summary,
            "Gemini generated the relay summary."
        );
        assert_eq!(gemini.summary_model, "gemini-2.5-flash");
        assert_eq!((gemini.usage.input, gemini.usage.output), (7, 3));
        let gemini_body = gemini_bodies.lock().unwrap()[0].clone();
        assert_eq!(
            gemini_body["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert!(gemini_body["contents"][0]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CONVERSATION HISTORY"));

        let antigravity_target = ContextRelaySummaryTarget {
            provider_id: None,
            client,
            upstream: reqwest::Url::parse(&format!(
                "http://{address}/v1internal:streamGenerateContent"
            ))
            .unwrap(),
            provider_key: HeaderValue::from_static("Bearer agy-secret"),
            custom_headers: HeaderMap::new(),
            protocol: ProviderProtocol::Antigravity,
            auth_scheme: ProviderAuthScheme::Bearer,
            tenant_id: Arc::from("red"),
            provider_name: "agy".to_owned(),
            model: "gemini-2.5-pro".to_owned(),
            antigravity_project: Some(Arc::from("relay-project")),
            antigravity_session: antigravity_translation::AccountSession::derive(Some(
                "relay-account",
            )),
            antigravity_profile: crate::antigravity_headers::ClientProfile::Cli,
            claude_identity: None,
            rate_limit_scope: resilience::RateLimitScope::Auto,
            circuit: None,
            availability: None,
            in_flight: Arc::new(AtomicUsize::new(0)),
        };
        let ContextRelaySummaryOutcome::Generated(antigravity) = generate_context_relay_summary(
            &antigravity_target,
            "USER: preserve the agent context".to_owned(),
            "antigravity-source".to_owned(),
            4,
        )
        .await
        else {
            panic!("Antigravity context relay summary was not generated");
        };
        assert_eq!(
            antigravity.handoff.summary,
            "Antigravity generated the relay summary."
        );
        assert_eq!(antigravity.summary_model, "gemini-2.5-pro");
        assert_eq!((antigravity.usage.input, antigravity.usage.output), (5, 5));
        assert_eq!(antigravity_requests.load(Ordering::SeqCst), 2);
        let bodies = antigravity_bodies.lock().unwrap();
        assert_eq!(bodies[0]["request"]["sessionId"], "-745282284913086044");
        let antigravity_body = &bodies[1];
        assert_eq!(
            antigravity_body["request"]["sessionId"],
            "-745282284913086044"
        );
        assert_eq!(antigravity_body["project"], "relay-project");
        assert_eq!(antigravity_body["model"], "gemini-2.5-pro");
        assert_eq!(
            antigravity_body["request"]["generationConfig"]["maxOutputTokens"],
            800
        );
        assert!(
            antigravity_body["request"]["contents"][0]["parts"][0]["text"]
                .as_str()
                .unwrap()
                .contains("CONVERSATION HISTORY")
        );
        server.abort();
    }

    #[test]
    fn metadata_and_private_addresses_are_not_public() {
        for ip in [
            "169.254.169.254",
            "100.100.100.200",
            "fd00:ec2::254",
            "::ffff:169.254.169.254",
        ] {
            assert!(!allowed_address(ip.parse().unwrap(), true));
        }
        assert!(!allowed_address("10.0.0.1".parse().unwrap(), false));
        assert!(allowed_address("10.0.0.1".parse().unwrap(), true));
        assert!(allowed_address("8.8.8.8".parse().unwrap(), false));
    }

    #[test]
    fn antigravity_native_session_prefers_an_explicit_id_and_survives_billing_retry() {
        let account = antigravity_translation::AccountSession::derive(Some("conn_123"));
        for (request, expected) in [
            (serde_json::json!({"sessionId": " native-1 "}), "native-1"),
            (
                serde_json::json!({"sessionId": " "}),
                "-5764421864206458320",
            ),
            (serde_json::json!({"sessionId": 12}), "-5764421864206458320"),
            (serde_json::json!({}), "-5764421864206458320"),
        ] {
            let payload = serde_json::to_vec(&serde_json::json!({"request": request})).unwrap();
            let sent = antigravity_payload(&payload, false, account).unwrap();
            let body: serde_json::Value = serde_json::from_slice(&sent).unwrap();
            assert_eq!(body["request"]["sessionId"], expected);
        }
        let first = antigravity_payload(br#"{"request":{}}"#, false, None).unwrap();
        let retry = antigravity_payload(&first, true, None).unwrap();
        let first: serde_json::Value = serde_json::from_slice(&first).unwrap();
        let retry: serde_json::Value = serde_json::from_slice(&retry).unwrap();
        assert!(first["request"]["sessionId"].is_string());
        assert_eq!(retry["request"]["sessionId"], first["request"]["sessionId"]);
    }

    #[test]
    fn antigravity_credit_fields_are_owned_by_the_operator_policy() {
        let supplied = br#"{"model":"m","enabledCreditTypes":["CLIENT_VALUE"]}"#;
        let off: serde_json::Value =
            serde_json::from_slice(&antigravity_payload(supplied, false, None).unwrap()).unwrap();
        assert!(off.get("enabledCreditTypes").is_none());
        let always: serde_json::Value =
            serde_json::from_slice(&antigravity_payload(supplied, true, None).unwrap()).unwrap();
        assert_eq!(
            always["enabledCreditTypes"],
            serde_json::json!(["GOOGLE_ONE_AI"])
        );
    }

    #[test]
    fn claude_oauth_payload_preserves_one_cli_identity_prefix() {
        let identity = ClaudeIdentity {
            device_id: Arc::from(
                "abababababababababababababababababababababababababababababababab",
            ),
            account_uuid: Arc::from("123e4567-e89b-42d3-a456-426614174000"),
            session_id: Arc::from("123e4567-e89b-42d3-a456-426614174001"),
        };
        let first = claude_cli_payload(
            br#"{"model":"claude-sonnet","system":"operator prompt","messages":[]}"#,
            &identity,
        )
        .unwrap();
        let second = claude_cli_payload(&first, &identity).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&second).unwrap();
        let system = body["system"].as_array().unwrap();
        assert_eq!(system.len(), 3);
        assert!(system[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("x-anthropic-billing-header:"));
        assert_eq!(system[1]["text"], CLAUDE_SENTINEL);
        assert_eq!(system[2]["text"], "operator prompt");
        let user_id: serde_json::Value =
            serde_json::from_str(body["metadata"]["user_id"].as_str().unwrap()).unwrap();
        assert_eq!(user_id["device_id"], identity.device_id.as_ref());
        assert_eq!(user_id["account_uuid"], identity.account_uuid.as_ref());
        assert_eq!(user_id["session_id"], identity.session_id.as_ref());
    }

    #[test]
    fn model_quota_overrides_provider_quota_without_locking_the_hot_path() {
        let provider_quota = Arc::new(TargetQuota::default());
        provider_quota.update(&storage::StoredProviderQuota {
            provider_id: "agy".into(),
            session_remaining_ppm: 900_000,
            session_reset_unix_ms: 0,
            weekly_remaining_ppm: 800_000,
            weekly_reset_unix_ms: 0,
            limit_reached: false,
            observed_at_unix_ms: 1,
            expires_at_unix_ms: i64::MAX,
            revision: 1,
        });
        let model_quota = Arc::new(TargetQuota::default());
        model_quota.update_model(&storage::StoredProviderModelQuota {
            provider_id: "agy".into(),
            model_id: "gemini-3.1-pro".into(),
            session_remaining_ppm: 0,
            session_reset_unix_ms: 0,
            weekly_remaining_ppm: 600_000,
            weekly_reset_unix_ms: 0,
            limit_reached: true,
            observed_at_unix_ms: 1,
            expires_at_unix_ms: i64::MAX,
            revision: 2,
        });
        let target = ModelTarget {
            client: reqwest::Client::new(),
            upstream: reqwest::Url::parse("https://example.com/v1/chat/completions").unwrap(),
            provider_key: HeaderValue::from_static("secret"),
            custom_headers: HeaderMap::new(),
            model: "gemini-3.1-pro".into(),
            protocol: ProviderProtocol::OpenAi,
            auth_scheme: ProviderAuthScheme::Bearer,
            credential_expires_at_unix: 0,
            product_connection: None,
            product_model: None,
            provider_id: Some(Arc::from("agy")),
            provider_name: Some(Arc::from("antigravity")),
            model_rules: None,
            antigravity_project: None,
            antigravity_account: None,
            antigravity_profile: crate::antigravity_headers::ClientProfile::Cli,
            claude_identity: None,
            codex_account: None,
            kiro_account: None,
            cursor_ghost_off: false,
            rate_limit_scope: resilience::RateLimitScope::Model,
            weight: 1,
            input_cost_per_million: None,
            output_cost_per_million: None,
            context_window_tokens: None,
            prompt: None,
            quota: Some(provider_quota.clone()),
            model_quota: Some(model_quota.clone()),
            circuit: None,
            availability: None,
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_concurrent: None,
            normalize_tool_call_id: false,
            preserve_developer_role: None,
            preserve_video_url: None,
            pool_group: None,
            priority: 0,
        };
        assert!(target_quota(&target, 2).unwrap().limit_reached);
        assert!(!quota_preflight_allows(&target, 2, 20_000));
        model_quota.clear();
        assert_eq!(
            target_quota(&target, 2).unwrap().session_remaining_ppm,
            900_000
        );
        assert_eq!(context_relay_quota_expiry(&target, 0.8, 2), None);
        provider_quota.update(&storage::StoredProviderQuota {
            provider_id: "agy".into(),
            session_remaining_ppm: 150_000,
            session_reset_unix_ms: 10_000,
            weekly_remaining_ppm: 600_000,
            weekly_reset_unix_ms: 20_000,
            limit_reached: false,
            observed_at_unix_ms: 2,
            expires_at_unix_ms: i64::MAX,
            revision: 3,
        });
        assert_eq!(context_relay_quota_expiry(&target, 0.8, 2), Some(10_000));
        provider_quota.update(&storage::StoredProviderQuota {
            provider_id: "agy".into(),
            session_remaining_ppm: 40_000,
            session_reset_unix_ms: 10_000,
            weekly_remaining_ppm: 600_000,
            weekly_reset_unix_ms: 20_000,
            limit_reached: false,
            observed_at_unix_ms: 3,
            expires_at_unix_ms: i64::MAX,
            revision: 4,
        });
        assert_eq!(context_relay_quota_expiry(&target, 0.8, 2), None);
        assert!(quota_preflight_allows(&target, 2, 20_000));
        assert!(!quota_preflight_allows(&target, 2, 40_000));
    }

    #[test]
    fn strict_random_deck_is_complete_and_never_repeats_at_cycle_boundaries() {
        for target_count in 2..=MAX_ROUTE_TARGETS {
            for seed in [route_seed("alpha"), route_seed("beta"), route_seed("gamma")] {
                let selections: Vec<_> = (0..target_count * 6)
                    .map(|ticket| {
                        let order = strict_random_order(target_count, seed, ticket);
                        let mut fallback = order[..target_count].to_vec();
                        fallback.sort_unstable();
                        assert_eq!(fallback, (0..target_count).collect::<Vec<_>>());
                        order[0]
                    })
                    .collect();
                for cycle in selections.chunks_exact(target_count) {
                    let mut complete = cycle.to_vec();
                    complete.sort_unstable();
                    assert_eq!(complete, (0..target_count).collect::<Vec<_>>());
                }
                assert!(selections.windows(2).all(|pair| pair[0] != pair[1]));
            }
        }
    }
}

#[cfg(test)]
mod opencode_go_target_tests {
    use super::*;

    async fn target_for(model: &str, provider: &str) -> ModelTarget {
        let mut live = ProxyState::live_provider(
            "http://127.0.0.1:9/zen/go/v1/chat/completions",
            "go-key",
            true,
            ProviderAuthScheme::Bearer,
            0,
            "auto",
            false,
        )
        .await
        .unwrap();
        live.provider_name = Some(Arc::from(provider));
        ProxyState::control_target(
            &live,
            ControlTargetConfig {
                protocol: ProviderProtocol::OpenAi,
                model: model.to_owned(),
                weight: 1,
                input_cost_per_million: None,
                output_cost_per_million: None,
                context_window_tokens: None,
                prompt: None,
            },
            Arc::new(TargetQuota::default()),
            None,
        )
    }

    // Legacy OpencodeExecutor: the claude format posts to /messages with x-api-key.
    #[tokio::test]
    async fn opencode_go_messages_models_use_the_anthropic_endpoint_and_key_header() {
        let messages = target_for("minimax-m3", "opencode-go").await;
        assert_eq!(messages.upstream.path(), "/zen/go/v1/messages");
        assert!(messages.protocol == ProviderProtocol::OpenAiToAnthropic);
        assert!(messages.auth_scheme == ProviderAuthScheme::XApiKey);
        let other_provider = target_for("minimax-m3", "openrouter").await;
        assert_eq!(
            other_provider.upstream.path(),
            "/zen/go/v1/chat/completions"
        );
        assert!(other_provider.protocol == ProviderProtocol::OpenAi);
    }
}

#[cfg(test)]
mod client_route_tests {
    use super::*;

    /// A combo of three targets on one account.
    async fn combo(strategy: RouteStrategy) -> ModelRoute {
        let live = ProxyState::live_provider(
            "http://127.0.0.1:9/v1/chat/completions",
            "combo-key",
            true,
            ProviderAuthScheme::Bearer,
            0,
            "auto",
            false,
        )
        .await
        .unwrap();
        let targets = ["first", "second", "third"]
            .into_iter()
            .map(|model| {
                ProxyState::control_target(
                    &live,
                    ControlTargetConfig {
                        protocol: ProviderProtocol::OpenAi,
                        model: model.to_owned(),
                        weight: 1,
                        input_cost_per_million: None,
                        output_cost_per_million: None,
                        context_window_tokens: None,
                        prompt: None,
                    },
                    Arc::new(TargetQuota::default()),
                    None,
                )
            })
            .collect();
        let mut route =
            control_plane::direct_model_route("red", "combo", targets, ProviderProtocol::OpenAi);
        route.provider_direct = false;
        route.strategy = strategy;
        route.shared_target_count = route.targets.len();
        route
    }

    /// The combo for a client with no translation for its first target.
    fn client_route(combo: &ModelRoute) -> ModelRoute {
        combo.for_client(
            ProviderProtocol::Anthropic,
            vec![(1, combo.targets[1].clone()), (2, combo.targets[2].clone())],
        )
    }

    #[tokio::test]
    async fn a_client_route_shares_the_round_robin_batch_of_its_combo() {
        let combo = combo(RouteStrategy::RoundRobin).await;
        let client = client_route(&combo);
        assert!(client.protocol == ProviderProtocol::Anthropic);
        assert!(client.strategy == RouteStrategy::RoundRobin);
        assert!(Arc::ptr_eq(&client.cursor, &combo.cursor));
        let combo_eligible: Vec<&ModelTarget> = combo.targets.iter().collect();
        let client_eligible: Vec<&ModelTarget> = client.targets.iter().collect();
        // The client's first target is the combo's second: the batch opens
        // there for both.
        client.record_round_robin_success(&client.targets[0], &client_eligible, 3);
        assert_eq!(
            *combo.sticky.lock().unwrap(),
            Some(StickyBatch {
                target: 1,
                successes: 1
            })
        );
        assert_eq!(combo.sticky_round_robin_start(&combo_eligible, 3), 1);
        assert_eq!(client.sticky_round_robin_start(&client_eligible, 3), 0);
        // The combo serves the same target: one batch, counted together.
        combo.record_round_robin_success(&combo.targets[1], &combo_eligible, 3);
        assert_eq!(
            *combo.sticky.lock().unwrap(),
            Some(StickyBatch {
                target: 1,
                successes: 2
            })
        );
        // The batch is full: the rotation moves past the served target.
        client.record_round_robin_success(&client.targets[0], &client_eligible, 3);
        assert!(combo.sticky.lock().unwrap().is_none());
        assert_eq!(combo.cursor.load(Ordering::Relaxed), 2);
        assert_eq!(combo.sticky_round_robin_start(&combo_eligible, 3), 2);
        assert_eq!(client.sticky_round_robin_start(&client_eligible, 3), 1);
        // A batch open on a target the client leaves out: the client follows
        // the shared counter.
        combo.record_round_robin_success(&combo.targets[0], &combo_eligible, 3);
        assert_eq!(combo.sticky_round_robin_start(&combo_eligible, 3), 0);
        assert_eq!(client.sticky_round_robin_start(&client_eligible, 3), 1);
    }

    #[tokio::test]
    async fn a_round_robin_client_without_the_next_slot_advances_past_the_target_it_uses() {
        let combo = combo(RouteStrategy::RoundRobin).await;
        let client = client_route(&combo);
        let combo_eligible: Vec<_> = combo.targets.iter().collect();
        let client_eligible: Vec<_> = client.targets.iter().collect();

        // The alternate route cannot serve slot zero and selects slot one.
        // The full route continues on slot two, then wraps to zero.
        assert_eq!(client.selection_start(&client_eligible, 1), 0);
        assert_eq!(combo.selection_start(&combo_eligible, 1), 2);
        assert_eq!(combo.selection_start(&combo_eligible, 1), 0);
        assert_eq!(client.selection_start(&client_eligible, 1), 0);
    }

    #[tokio::test]
    async fn concurrent_successes_from_both_client_routes_complete_one_batch() {
        const SUCCESSES: u32 = 8;
        let combo = combo(RouteStrategy::RoundRobin).await;
        let client = client_route(&combo);
        let gate = std::sync::Barrier::new(SUCCESSES as usize);
        std::thread::scope(|scope| {
            for (route, position) in [(&combo, 1), (&client, 0)]
                .into_iter()
                .cycle()
                .take(SUCCESSES as usize)
            {
                let gate = &gate;
                scope.spawn(move || {
                    let eligible: Vec<_> = route.targets.iter().collect();
                    gate.wait();
                    route.record_round_robin_success(eligible[position], &eligible, SUCCESSES);
                });
            }
        });
        assert!(combo.sticky.lock().unwrap().is_none());
        assert_eq!(combo.cursor.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn a_client_route_follows_the_last_good_target_of_its_combo() {
        let combo = combo(RouteStrategy::Lkgp).await;
        let client = client_route(&combo);
        let client_eligible: Vec<&ModelTarget> = client.targets.iter().collect();
        // The combo's third target answered: it is the client's second.
        assert!(combo.set_last_good(&combo.targets[2]));
        assert_eq!(
            client.strategy_order(&client_eligible, None, 1)[..2],
            [1, 0]
        );
        // The client's first target answers: it is the combo's second.
        assert!(client.set_last_good(&client.targets[0]));
        assert_eq!(combo.last_good.load(Ordering::Acquire), 1);
        assert_eq!(
            client.strategy_order(&client_eligible, None, 1)[..2],
            [0, 1]
        );
        // A last good target the client leaves out keeps the client's order,
        // and a failure of another target does not clear it.
        assert!(combo.set_last_good(&combo.targets[0]));
        assert_eq!(
            client.strategy_order(&client_eligible, None, 1)[..2],
            [0, 1]
        );
        assert!(!client.clear_last_good(&client.targets[0]));
        assert_eq!(combo.last_good.load(Ordering::Acquire), 0);
        assert!(combo.clear_last_good(&combo.targets[0]));
        assert_eq!(combo.last_good.load(Ordering::Acquire), NO_ROUTE_TARGET);
    }
}
