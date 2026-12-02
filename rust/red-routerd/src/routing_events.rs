//! Routing explainability (legacy `open-sse/services/routing/{events,quality,
//! index}.ts` and `GET /v1/explain/routing`).
//!
//! Every attempt that received an upstream success, the set the legacy chat
//! core emitted a routing event for, leaves one event in a 500-event ring
//! buffer and in the operational quality tracker: an EWMA of the success
//! indicator and of latency and time to first chunk per provider and model,
//! anomaly and rate-limit counts, and a score blended toward the neutral 0.5
//! by sample confidence. Events carry only routing metadata (provider, model,
//! strategy, timing, outcome, status, connection id), never prompts, bodies,
//! headers or credentials. The math, the ring buffer, `createRoutingEvent`
//! defaults, `outcomeFromStatus` and `classifyQuality` are pinned by
//! `routing_events_oracle.json`.
//!
//! An attempt the request moved past (`superseded`) is not an answer and
//! emits nothing; a body that broke or that the client abandoned emits
//! `stream_interrupted`, and a success whose body could not be read or
//! translated emits `malformed`. Token counts, cost and the finish reason are
//! settled after the response in the usage ledger, so events carry them as
//! null. The legacy optional OTLP span exporter is not ported: `sinks` lists
//! the memory store and the quality tracker, and `otelEnabled` is false. The
//! evaluator seam (`setSemanticQuality`) has no native caller, so `semantic`
//! stays null.
use crate::request_log::Attempt;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

/// Legacy `MemoryRoutingEventStore(500)`.
const EVENT_CAPACITY: usize = 500;
/// Legacy `QUALITY_STATES_CAP`.
const QUALITY_CAP: usize = 4096;
const OPERATIONAL_ALPHA: f64 = 0.2;
const LATENCY_ALPHA: f64 = 0.1;
const CONFIDENCE_FULL_SAMPLES: f64 = 50.0;
const NEUTRAL_SCORE: f64 = 0.5;
/// Legacy default page of the explain route.
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;

/// Legacy `RoutingEvent`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoutingEvent {
    pub request_id: String,
    pub provider: String,
    pub model: String,
    pub strategy: String,
    pub latency_ms: f64,
    pub ttft_ms: Option<f64>,
    pub itl_ms: Option<f64>,
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub cost: Option<f64>,
    pub retries: u32,
    pub fallback_used: bool,
    pub outcome: &'static str,
    pub status: Option<u16>,
    pub finish_reason: Option<String>,
    pub connection_id: Option<String>,
    pub ts: i64,
}

/// Legacy `outcomeFromStatus` (the native emission points know their
/// outcome; this pins the legacy mapping the outcomes follow).
#[cfg(test)]
fn outcome_from_status(status: Option<u16>) -> &'static str {
    match status {
        Some(200 | 201) => "success",
        Some(429) => "rate_limited",
        Some(408 | 504) => "timeout",
        _ => "error",
    }
}

/// Legacy `createRoutingEvent` defaults: an empty provider or model is
/// `unknown`, a missing strategy `direct`, a negative latency 0.
fn normalized(mut event: RoutingEvent) -> RoutingEvent {
    if event.provider.is_empty() {
        event.provider = "unknown".to_owned();
    }
    if event.model.is_empty() {
        event.model = "unknown".to_owned();
    }
    if event.strategy.is_empty() {
        event.strategy = "direct".to_owned();
    }
    if event.latency_ms.is_nan() || event.latency_ms < 0.0 {
        event.latency_ms = 0.0;
    }
    event
}

#[derive(Clone, Debug)]
struct QualityState {
    success_ewma: f64,
    latency_ewma: f64,
    ttft_ewma: Option<f64>,
    samples: u64,
    anomalies: u64,
    rate_limited: u64,
    last_ts: i64,
    /// Recency order of the legacy LRU map (larger is more recent).
    touched: u64,
}

/// Legacy `ProviderQuality`, with the explain route's `classification`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderQuality {
    pub provider: String,
    pub model: String,
    pub operational: f64,
    pub semantic: Option<f64>,
    pub confidence: f64,
    pub semantic_confidence: Option<f64>,
    pub samples: u64,
    pub anomalies: u64,
    pub rate_limited: u64,
    pub success_ewma: f64,
    pub latency_ewma_ms: f64,
    pub ttft_ewma_ms: Option<f64>,
    pub recency_ms: Option<i64>,
    pub last_ts: i64,
    pub classification: &'static str,
}

/// The event ring buffer and the quality tracker.
#[derive(Default)]
struct Observability {
    events: VecDeque<RoutingEvent>,
    states: HashMap<String, QualityState>,
    clock: u64,
}

fn finite_non_negative(value: f64) -> Option<f64> {
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// Legacy `isOperationalAnomaly`.
fn anomaly(event: &RoutingEvent) -> bool {
    matches!(event.outcome, "malformed" | "stream_interrupted")
        || (event.outcome == "success"
            && (event.finish_reason.as_deref() == Some("length")
                || event.output_tokens == Some(0.0)))
}

/// Legacy `successIndicator`.
fn success_indicator(event: &RoutingEvent) -> f64 {
    if event.outcome == "success" {
        1.0
    } else if event.outcome == "rate_limited" || event.status == Some(429) {
        0.5
    } else {
        0.0
    }
}

fn confidence_of(samples: u64) -> f64 {
    (samples as f64 / CONFIDENCE_FULL_SAMPLES).clamp(0.0, 1.0)
}

/// Legacy `rawOperationalScore`.
fn raw_operational(state: &QualityState) -> f64 {
    let mut score = state.success_ewma;
    score -= (state.latency_ewma / 60_000.0).min(0.2);
    let anomaly_rate = state.anomalies as f64 / (state.samples.max(1) as f64);
    score -= (anomaly_rate * 0.5).min(0.25);
    score.clamp(0.0, 1.0)
}

/// Legacy `classifyQuality`.
fn classify(samples: u64, confidence: f64, operational: f64) -> &'static str {
    if samples == 0 {
        "cold"
    } else if confidence < 0.5 {
        "warming"
    } else if operational < 0.5 {
        "degraded"
    } else {
        "healthy"
    }
}

impl Observability {
    /// Legacy `dispatchRoutingEvent` over the memory store and the quality
    /// sink.
    fn record(&mut self, event: RoutingEvent) {
        self.record_quality(&event);
        if self.events.len() == EVENT_CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    /// Legacy `recordQualityEvent`.
    fn record_quality(&mut self, event: &RoutingEvent) {
        self.clock += 1;
        let touched = self.clock;
        let key = format!("{}/{}", event.provider, event.model);
        if !self.states.contains_key(&key) && self.states.len() >= QUALITY_CAP {
            // The least recently used pair restarts cold.
            if let Some(oldest) = self
                .states
                .iter()
                .min_by_key(|(_, state)| state.touched)
                .map(|(key, _)| key.clone())
            {
                self.states.remove(&oldest);
            }
        }
        let state = self.states.entry(key).or_insert(QualityState {
            success_ewma: 1.0,
            latency_ewma: 0.0,
            ttft_ewma: None,
            samples: 0,
            anomalies: 0,
            rate_limited: 0,
            last_ts: 0,
            touched,
        });
        state.touched = touched;
        state.samples += 1;
        if anomaly(event) {
            state.anomalies += 1;
        }
        if event.outcome == "rate_limited" || event.status == Some(429) {
            state.rate_limited += 1;
        }
        let indicator = success_indicator(event);
        state.success_ewma = if state.samples == 1 {
            indicator
        } else {
            state.success_ewma + OPERATIONAL_ALPHA * (indicator - state.success_ewma)
        };
        let latency = finite_non_negative(event.latency_ms).unwrap_or(0.0);
        state.latency_ewma = if state.samples == 1 {
            latency
        } else {
            state.latency_ewma + LATENCY_ALPHA * (latency - state.latency_ewma)
        };
        if let Some(ttft) = event.ttft_ms.and_then(finite_non_negative) {
            state.ttft_ewma = Some(match state.ttft_ewma {
                None => ttft,
                Some(previous) => previous + LATENCY_ALPHA * (ttft - previous),
            });
        }
        state.last_ts = event.ts;
    }

    /// Legacy `recent`: newest first.
    fn recent(&self, limit: usize) -> Vec<RoutingEvent> {
        self.events.iter().rev().take(limit).cloned().collect()
    }

    /// Legacy `getQualitySnapshot`: most recently observed first, ties in
    /// the map's recency order.
    fn snapshot(&self, limit: usize, now_ms: i64) -> Vec<ProviderQuality> {
        let mut entries: Vec<(&String, &QualityState)> = self.states.iter().collect();
        entries.sort_by_key(|(_, state)| state.touched);
        entries.sort_by_key(|(_, state)| std::cmp::Reverse(state.last_ts));
        entries
            .into_iter()
            .take(limit)
            .map(|(key, state)| {
                let (provider, model) = key.split_once('/').unwrap_or((key.as_str(), key.as_str()));
                let confidence = confidence_of(state.samples);
                let operational =
                    NEUTRAL_SCORE + confidence * (raw_operational(state) - NEUTRAL_SCORE);
                ProviderQuality {
                    provider: provider.to_owned(),
                    model: model.to_owned(),
                    operational,
                    semantic: None,
                    confidence,
                    semantic_confidence: None,
                    samples: state.samples,
                    anomalies: state.anomalies,
                    rate_limited: state.rate_limited,
                    success_ewma: state.success_ewma,
                    latency_ewma_ms: state.latency_ewma,
                    ttft_ewma_ms: state.ttft_ewma,
                    recency_ms: Some(now_ms.saturating_sub(state.last_ts).max(0)),
                    last_ts: state.last_ts,
                    classification: classify(state.samples, confidence, operational),
                }
            })
            .collect()
    }
}

static OBSERVABILITY: LazyLock<Mutex<Observability>> =
    LazyLock::new(|| Mutex::new(Observability::default()));

/// Legacy `emitRoutingEvent`.
fn emit(event: RoutingEvent) {
    if let Ok(mut observability) = OBSERVABILITY.lock() {
        observability.record(normalized(event));
    }
}

/// The routing event of a finished upstream success (legacy chat core
/// emission points), or none for an attempt the request moved past.
pub(crate) fn event_for_attempt(
    attempt: &Attempt,
    strategy: &str,
    itl_ms: Option<f64>,
    now_ms: i64,
) -> Option<RoutingEvent> {
    let outcome = match attempt.error.as_str() {
        "" if (200..300).contains(&attempt.status) => "success",
        crate::request_log::SUPERSEDED => return None,
        crate::request_log::STREAM_INTERRUPTED | crate::request_log::CLIENT_DISCONNECTED => {
            "stream_interrupted"
        }
        _ => "malformed",
    };
    Some(RoutingEvent {
        request_id: attempt.request_id.clone(),
        provider: attempt.provider.clone(),
        model: attempt.model.clone(),
        strategy: strategy.to_owned(),
        latency_ms: attempt.duration_ms as f64,
        ttft_ms: attempt.ttft_ms.map(|value| value as f64),
        itl_ms,
        input_tokens: None,
        output_tokens: None,
        cost: None,
        retries: 0,
        fallback_used: false,
        outcome,
        status: Some(if outcome == "success" {
            200
        } else {
            attempt.status
        }),
        finish_reason: None,
        connection_id: (!attempt.provider_id.is_empty()).then(|| attempt.provider_id.clone()),
        ts: now_ms,
    })
}

/// Feed a finished upstream success into the ring buffer and the tracker.
pub(crate) fn observe_attempt(attempt: &Attempt, strategy: &str, itl_ms: Option<f64>) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        });
    if let Some(event) = event_for_attempt(attempt, strategy, itl_ms, now_ms) {
        emit(event);
    }
}

/// `Number(value) || 50`, clamped to 1..=500 (legacy explain `limit`).
pub(crate) fn explain_limit(raw: Option<&str>) -> usize {
    let parsed = raw.and_then(js_number).filter(|number| *number != 0.0);
    match parsed {
        None => DEFAULT_LIMIT,
        Some(number) => number.clamp(1.0, MAX_LIMIT as f64) as usize,
    }
}

/// JavaScript `Number(text)` for the forms a query parameter takes; `None`
/// for NaN.
fn js_number(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(0.0);
    }
    let unsigned = trimmed.trim_start_matches(['+', '-']);
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            return u64::from_str_radix(digits, radix)
                .ok()
                .map(|value| value as f64);
        }
    }
    if unsigned == "Infinity" {
        return Some(if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if trimmed.len() - unsigned.len() > 1
        || !unsigned
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return None;
    }
    trimmed.parse::<f64>().ok()
}

/// The explain payload (legacy `GET /v1/explain/routing`).
pub(crate) fn explain(limit: usize, now_ms: i64) -> serde_json::Value {
    let (events, quality) = match OBSERVABILITY.lock() {
        Ok(observability) => (
            observability.recent(limit),
            observability.snapshot(limit, now_ms),
        ),
        Err(_) => (Vec::new(), Vec::new()),
    };
    serde_json::json!({
        "object": "routing_explain",
        "sinks": ["memory", "quality"],
        "otelEnabled": false,
        "events": events,
        "quality": quality,
        "otel": null,
    })
}

/// Legacy `GET /v1/explain/routing`: a management credential or a client
/// key of the default tenant (the events cover every tenant's traffic).
pub(crate) async fn explain_routing(
    axum::extract::State(state): axum::extract::State<crate::ProxyState>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let admitted = match &state.control_plane {
        Some(control) => {
            crate::control_plane::registered_keys::instance_caller(control, &state, &headers)
                .await
                .unwrap_or(false)
        }
        None => state
            .clients
            .authenticate(&headers, crate::ProviderProtocol::OpenAi)
            .is_some(),
    };
    if !admitted {
        let body = crate::public_error::build_error_body(
            401,
            "Authentication required",
            None,
            &crate::public_error::Classification::default(),
        );
        return (axum::http::StatusCode::UNAUTHORIZED, axum::Json(body)).into_response();
    }
    let limit = explain_limit(
        url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
            .find(|(key, _)| key == "limit")
            .map(|(_, value)| value.into_owned())
            .as_deref(),
    );
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        });
    (
        [(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        )],
        axum::Json(explain(limit, now_ms)),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn number(value: &Value) -> Option<f64> {
        value.as_f64()
    }

    fn close(left: f64, right: f64) -> bool {
        (left - right).abs() <= 1e-9 * right.abs().max(1.0)
    }

    fn event_from(input: &Value, now: i64) -> RoutingEvent {
        let text = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
        RoutingEvent {
            request_id: text("requestId"),
            provider: text("provider"),
            model: text("model"),
            strategy: text("strategy"),
            latency_ms: number(&input["latencyMs"]).unwrap_or(0.0),
            ttft_ms: number(&input["ttftMs"]),
            itl_ms: number(&input["itlMs"]),
            input_tokens: number(&input["inputTokens"]),
            output_tokens: number(&input["outputTokens"]),
            cost: number(&input["cost"]),
            retries: input["retries"].as_u64().unwrap_or(0) as u32,
            fallback_used: input["fallbackUsed"].as_bool().unwrap_or(false),
            outcome: match input["outcome"].as_str().unwrap() {
                "success" => "success",
                "error" => "error",
                "malformed" => "malformed",
                "timeout" => "timeout",
                "rate_limited" => "rate_limited",
                "stream_interrupted" => "stream_interrupted",
                other => panic!("unexpected outcome {other}"),
            },
            status: input["status"].as_u64().map(|status| status as u16),
            finish_reason: input["finishReason"].as_str().map(str::to_owned),
            connection_id: input["connectionId"].as_str().map(str::to_owned),
            ts: input["ts"].as_i64().unwrap_or(now),
        }
    }

    fn assert_same(actual: &Value, expected: &Value, context: &str) {
        match (actual, expected) {
            (Value::Number(left), Value::Number(right)) => assert!(
                close(left.as_f64().unwrap(), right.as_f64().unwrap()),
                "{context}: {actual} != {expected}"
            ),
            (Value::Object(left), Value::Object(right)) => {
                assert_eq!(left.len(), right.len(), "{context}: {actual} != {expected}");
                for (key, value) in right {
                    assert_same(&left[key], value, &format!("{context}.{key}"));
                }
            }
            (Value::Array(left), Value::Array(right)) => {
                assert_eq!(left.len(), right.len(), "{context}");
                for (index, (left, right)) in left.iter().zip(right).enumerate() {
                    assert_same(left, right, &format!("{context}[{index}]"));
                }
            }
            _ => assert_eq!(actual, expected, "{context}"),
        }
    }

    #[test]
    fn routing_events_and_quality_match_the_legacy_tracker() {
        let oracle: Value =
            serde_json::from_str(include_str!("routing_events_oracle.json")).unwrap();
        let now = oracle["now"].as_i64().unwrap();
        for case in oracle["outcomes"].as_array().unwrap() {
            let status = case["status"].as_u64().map(|status| status as u16);
            assert_eq!(outcome_from_status(status), case["outcome"], "{case}");
        }
        for case in oracle["created"].as_array().unwrap() {
            let event = normalized(event_from(&case["input"], now));
            assert_same(
                &serde_json::to_value(&event).unwrap(),
                &case["event"],
                "created",
            );
        }
        for case in oracle["ring"].as_array().unwrap() {
            let capacity = case["capacity"].as_u64().unwrap() as usize;
            let mut ring = VecDeque::new();
            for index in 0..case["count"].as_u64().unwrap() {
                if ring.len() == capacity {
                    ring.pop_front();
                }
                ring.push_back(format!("e{index}"));
            }
            let limit = case["limit"].as_u64().unwrap() as usize;
            let ids: Vec<String> = ring.iter().rev().take(limit).cloned().collect();
            assert_eq!(serde_json::json!(ids), case["ids"], "{case}");
        }
        for case in oracle["quality"].as_array().unwrap() {
            let mut observability = Observability::default();
            for input in case["events"].as_array().unwrap() {
                observability.record(normalized(event_from(input, now)));
            }
            let snapshot = serde_json::to_value(observability.snapshot(200, now)).unwrap();
            assert_same(&snapshot, &case["snapshot"], case["name"].as_str().unwrap());
            let limited: Vec<String> = observability
                .snapshot(1, now)
                .iter()
                .map(|quality| format!("{}/{}", quality.provider, quality.model))
                .collect();
            assert_eq!(serde_json::json!(limited), case["limited"]);
        }
    }

    #[test]
    fn the_ring_keeps_the_newest_five_hundred_events() {
        let mut observability = Observability::default();
        for index in 0..(EVENT_CAPACITY + 3) {
            observability.record(normalized(RoutingEvent {
                request_id: format!("r{index}"),
                provider: "p".to_owned(),
                model: "m".to_owned(),
                strategy: String::new(),
                latency_ms: 1.0,
                ttft_ms: None,
                itl_ms: None,
                input_tokens: None,
                output_tokens: None,
                cost: None,
                retries: 0,
                fallback_used: false,
                outcome: "success",
                status: Some(200),
                finish_reason: None,
                connection_id: None,
                ts: index as i64,
            }));
        }
        let recent = observability.recent(MAX_LIMIT);
        assert_eq!(recent.len(), EVENT_CAPACITY);
        assert_eq!(recent[0].request_id, "r502");
        assert_eq!(recent[EVENT_CAPACITY - 1].request_id, "r3");
        assert_eq!(recent[0].strategy, "direct");
    }

    #[test]
    fn the_quality_tracker_drops_the_least_recently_used_pair() {
        let mut observability = Observability::default();
        let event = |model: String| RoutingEvent {
            request_id: String::new(),
            provider: "p".to_owned(),
            model,
            strategy: "direct".to_owned(),
            latency_ms: 1.0,
            ttft_ms: None,
            itl_ms: None,
            input_tokens: None,
            output_tokens: None,
            cost: None,
            retries: 0,
            fallback_used: false,
            outcome: "success",
            status: Some(200),
            finish_reason: None,
            connection_id: None,
            ts: 1,
        };
        for index in 0..QUALITY_CAP {
            observability.record_quality(&event(format!("m{index}")));
        }
        observability.record_quality(&event("m0".to_owned()));
        observability.record_quality(&event("new".to_owned()));
        assert_eq!(observability.states.len(), QUALITY_CAP);
        assert!(observability.states.contains_key("p/m0"));
        assert!(!observability.states.contains_key("p/m1"));
        assert!(observability.states.contains_key("p/new"));
    }

    #[test]
    fn attempts_map_to_the_legacy_emission_points() {
        let attempt = |status: u16, error: &str| Attempt {
            id: "r-0".to_owned(),
            created_at_unix_ms: 0,
            request_id: "r".to_owned(),
            attempt: 0,
            tenant_id: "red".to_owned(),
            key_id: String::new(),
            protocol: "chat",
            requested_model: "combo".to_owned(),
            model: "gpt".to_owned(),
            provider: "openai".to_owned(),
            provider_id: "acct".to_owned(),
            status,
            error: error.to_owned(),
            duration_ms: 120,
            stream: true,
            usage_event_id: String::new(),
            ttft_ms: Some(30),
        };
        let event = event_for_attempt(&attempt(200, ""), "priority", Some(4.5), 9).unwrap();
        assert_eq!(
            (event.outcome, event.status, event.strategy.as_str()),
            ("success", Some(200), "priority")
        );
        assert_eq!(
            (event.ttft_ms, event.itl_ms, event.connection_id.as_deref()),
            (Some(30.0), Some(4.5), Some("acct"))
        );
        assert_eq!(
            event_for_attempt(&attempt(200, "stream_interrupted"), "direct", None, 9)
                .unwrap()
                .outcome,
            "stream_interrupted"
        );
        assert_eq!(
            event_for_attempt(&attempt(200, "client_disconnected"), "direct", None, 9)
                .unwrap()
                .outcome,
            "stream_interrupted"
        );
        let malformed = event_for_attempt(
            &attempt(502, "invalid_upstream_response"),
            "direct",
            None,
            9,
        )
        .unwrap();
        assert_eq!(
            (malformed.outcome, malformed.status),
            ("malformed", Some(502))
        );
        assert!(event_for_attempt(&attempt(200, "superseded"), "direct", None, 9).is_none());
    }

    #[test]
    fn the_limit_follows_number_or_fifty() {
        for (raw, expected) in [
            (None, 50),
            (Some(""), 50),
            (Some("0"), 50),
            (Some("abc"), 50),
            (Some("-5"), 1),
            (Some("7"), 7),
            (Some(" 7 "), 7),
            (Some("1e2"), 100),
            (Some("0x10"), 16),
            (Some("9999"), 500),
            (Some("Infinity"), 500),
            (Some("2.9"), 2),
        ] {
            assert_eq!(explain_limit(raw), expected, "{raw:?}");
        }
    }
}
