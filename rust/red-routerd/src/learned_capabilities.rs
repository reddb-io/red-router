//! Reactive executor limits. Only canonical tiers and numeric bounds survive
//! the request. Like the TS services, these observations expire on restart.
//! An account never inherits another gateway's vocabulary, even when their
//! public provider/model pair is identical.
use crate::{control_plane::ControlPlane, ProviderProtocol, ProviderResponse};
use axum::http::StatusCode;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

mod rejection;

const MAX_SCOPES: usize = 4_096;
const BUDGET_STEPS: [u64; 3] = [32_768, 24_576, 8_192];
const TIERS: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];
const EFFORT_PATHS: [&str; 3] = [
    "/reasoning_effort",
    "/reasoning/effort",
    "/output_config/effort",
];
const BUDGET_PATHS: [&str; 4] = [
    "/generationConfig/thinkingConfig/thinkingBudget",
    "/generationConfig/thinkingConfig/thinking_budget",
    "/request/generationConfig/thinkingConfig/thinkingBudget",
    "/request/generationConfig/thinkingConfig/thinking_budget",
];

type Tier = &'static str;
type Key = [u8; 32];

fn key(tenant: &str, provider: &str, connection: &str, model: &str) -> Option<Key> {
    // Length-delimited fields avoid both colon collisions and retaining a
    // user-supplied model string (or anything from a credential) in the map.
    let mut digest = Sha256::new();
    for part in [
        tenant,
        connection,
        &provider.trim().to_ascii_lowercase(),
        &model.trim().to_ascii_lowercase(),
    ] {
        if part.trim().is_empty() {
            return None;
        }
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    Some(digest.finalize().into())
}

fn rank(value: &str) -> Option<usize> {
    TIERS
        .iter()
        .position(|tier| tier.eq_ignore_ascii_case(value.trim()))
}

fn effort(body: &Value) -> Option<Tier> {
    let raw = EFFORT_PATHS
        .iter()
        .filter_map(|path| body.pointer(path))
        .find(|v| !v.is_null())?;
    Some(TIERS[rank(raw.as_str()?)?])
}

fn clamp(sent: Tier, accepted: &[Tier]) -> Option<Tier> {
    if accepted.contains(&sent) {
        return None;
    }
    let demand = rank(sent)?;
    // Smallest accepted >= demand, or the highest tier below the demand.
    TIERS[demand..]
        .iter()
        .chain(TIERS[..demand].iter().rev())
        .find(|tier| accepted.contains(tier))
        .copied()
}

fn write_effort(body: &mut Value, value: Tier) {
    for path in EFFORT_PATHS {
        if let Some(carrier) = body.pointer_mut(path) {
            *carrier = Value::from(value);
        }
    }
}

fn next_probe(sent: Tier) -> Option<Tier> {
    let idx = rank(sent)?;
    (idx > rank("low")?).then(|| TIERS[idx - 1])
}

fn probe_enabled(provider: &str, configured: &str) -> bool {
    configured
        .split(',')
        .map(str::trim)
        .any(|v| v == "*" || (!v.is_empty() && v.eq_ignore_ascii_case(provider)))
}

fn budget(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn lower_budget(body: &mut Value, maximum: u64) -> Option<u64> {
    let mut failed = None;
    for path in BUDGET_PATHS {
        if let Some(slot) = body.pointer_mut(path) {
            if let Some(previous) = budget(slot).filter(|n| *n > maximum) {
                failed.get_or_insert(previous);
                *slot = Value::from(maximum);
            }
        }
    }
    failed
}

#[derive(Clone, Default)]
struct Limits {
    accepted: Vec<Tier>,
    budget: Option<u64>,
}

impl Limits {
    fn narrow(&mut self, incoming: Vec<Tier>) {
        // Incomparable observations can come from a stale, concurrent failure.
        // They do not justify adding tiers or clearing a known working set.
        if !incoming.is_empty()
            && (self.accepted.is_empty()
                || (incoming.len() < self.accepted.len()
                    && incoming.iter().all(|tier| self.accepted.contains(tier))))
        {
            self.accepted = incoming;
        }
    }

    fn apply(&self, body: &mut Value) -> bool {
        let mut changed = false;
        if let Some(value) = effort(body).and_then(|sent| clamp(sent, &self.accepted)) {
            write_effort(body, value);
            changed = true;
        }
        if let Some(max) = self.budget {
            changed |= lower_budget(body, max).is_some();
        }
        changed
    }
}

#[derive(Default)]
struct Table {
    entries: HashMap<Key, Limits>,
    order: VecDeque<Key>,
}

#[derive(Clone, Default)]
pub(crate) struct Memory(Arc<Mutex<Table>>);

impl Memory {
    fn record_probe(&self, key: Key, tier: Tier, status: StatusCode) {
        if status.is_success() {
            self.update(key, |limits| limits.narrow(vec![tier]));
        }
    }

    pub(crate) fn efforts(
        &self,
        tenant: &str,
        provider: &str,
        connection: &str,
        model: &str,
    ) -> Option<Vec<String>> {
        let table = self.0.lock().ok()?;
        if table.entries.is_empty() {
            return None;
        }
        let accepted = &table
            .entries
            .get(&key(tenant, provider, connection, model)?)?
            .accepted;
        (!accepted.is_empty()).then(|| accepted.iter().map(|tier| (*tier).to_owned()).collect())
    }

    fn update(&self, key: Key, change: impl FnOnce(&mut Limits)) -> Limits {
        let Ok(mut table) = self.0.lock() else {
            return Limits::default();
        };
        if !table.entries.contains_key(&key) {
            if table.entries.len() >= MAX_SCOPES {
                if let Some(oldest) = table.order.pop_front() {
                    table.entries.remove(&oldest);
                }
            }
            table.order.push_back(key);
        }
        let limits = table.entries.entry(key).or_default();
        change(limits);
        limits.clone()
    }

    fn remember_budget(&self, key: Key, failed: u64) -> Option<u64> {
        let step = BUDGET_STEPS.into_iter().find(|step| *step < failed)?;
        self.update(key, |limits| {
            limits.budget = Some(limits.budget.map_or(step, |old| old.min(step)));
        })
        .budget
    }

    fn apply(&self, key: Key, payload: &mut Vec<u8>) {
        let Some(limits) = self
            .0
            .lock()
            .ok()
            .and_then(|table| table.entries.get(&key).cloned())
        else {
            return;
        };
        // Never reserialize a pass-through body unless a carrier actually changed.
        let Ok(mut body) = serde_json::from_slice::<Value>(payload) else {
            return;
        };
        if limits.apply(&mut body) {
            if let Ok(updated) = serde_json::to_vec(&body) {
                *payload = updated;
            }
        }
    }
}

pub(crate) struct Attempt<'a> {
    control: &'a ControlPlane,
    tenant: &'a str,
    provider: &'a str,
    model: &'a str,
    key: Key,
}

/// A client may have sent its own integrity-bound Claude envelope through
/// an ordinary API-key connection. Do not alter its serialized bytes.
fn client_signed(protocol: ProviderProtocol, payload: &[u8]) -> bool {
    if !matches!(
        protocol,
        ProviderProtocol::Anthropic | ProviderProtocol::OpenAiToAnthropic
    ) {
        return false;
    }
    const HEADER: &str = "x-anthropic-billing-header:";
    if !std::str::from_utf8(payload).is_ok_and(|text| text.contains(HEADER)) {
        return false;
    }
    let Ok(body) = serde_json::from_slice::<Value>(payload) else {
        return true;
    };
    let Some(system) = body.get("system") else {
        return false;
    };
    let signed = |text: &str| text.trim_start().starts_with(HEADER);
    system.as_str().is_some_and(signed)
        || system.as_array().is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(signed)
            })
        })
}

// Even on 400/422 a gateway can include a partial completion or usage.
// Retrying such an envelope could repeat a call or charge the user twice.
fn may_have_answered(error: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(error) else {
        return false;
    };
    if value.is_array() {
        return true;
    }
    let has_output = [&value, &value["response"], &value["error"]]
        .into_iter()
        .any(|node| {
            [
                "usage",
                "usageMetadata",
                "choices",
                "output",
                "output_text",
                "candidates",
                "tool_calls",
                "content",
                "delta",
            ]
            .iter()
            .any(|key| node.get(*key).is_some_and(|v| !v.is_null()))
        });
    has_output
}

impl<'a> Attempt<'a> {
    // A validation error is also a shared dedup result. A matching URL and
    // body alone must not teach a second account about this account's limits.
    pub(crate) fn scope_dedup_key(&self, dedup: &mut String) {
        dedup.push('|');
        dedup.push_str(&hex::encode(self.key));
    }

    pub(crate) fn new(
        control: Option<&'a ControlPlane>,
        tenant: Option<&'a str>,
        provider: Option<&'a str>,
        connection: Option<&str>,
        model: &'a str,
        protocol: ProviderProtocol,
        payload: &[u8],
    ) -> Option<Self> {
        if !matches!(
            protocol,
            ProviderProtocol::OpenAi
                | ProviderProtocol::OpenAiResponses
                | ProviderProtocol::OpenAiToResponses
                | ProviderProtocol::Anthropic
                | ProviderProtocol::OpenAiToAnthropic
                | ProviderProtocol::Gemini
                | ProviderProtocol::OpenAiToGemini
                | ProviderProtocol::Antigravity
                | ProviderProtocol::OpenAiToAntigravity
        ) {
            return None;
        }
        let (control, tenant, provider) = (control?, tenant?, provider?);
        if client_signed(protocol, payload) {
            return None;
        }
        Some(Self {
            control,
            tenant,
            provider,
            model,
            key: key(tenant, provider, connection?, model)?,
        })
    }

    pub(crate) async fn apply(&self, payload: &mut Vec<u8>) {
        self.control
            .filter_unsupported_params(self.tenant, self.provider, self.model, payload)
            .await;
        self.control.learned_capabilities().apply(self.key, payload);
    }

    /// Only before the provider answer is forwarded. Each kind of validation
    /// can trigger at most one correction; a failed opaque probe is terminal.
    /// Keep the corrected payload for any later streaming recovery/replay.
    pub(crate) async fn recover<F, Fut>(
        &self,
        mut response: ProviderResponse,
        payload: &mut Vec<u8>,
        send: F,
    ) -> Result<ProviderResponse, bool>
    where
        F: Fn(&[u8]) -> Fut,
        Fut: std::future::Future<Output = Result<reqwest::Response, bool>>,
    {
        let memory = self.control.learned_capabilities();
        if !matches!(response.status().as_u16(), 400 | 422) {
            return Ok(response);
        }
        let mut tried = Tried {
            probe_enabled: probe_enabled(
                self.provider,
                &std::env::var("OMNIROUTE_REASONING_EFFORT_PROBE_PROVIDERS").unwrap_or_default(),
            ),
            ..Tried::default()
        };
        while matches!(response.status().as_u16(), 400 | 422) {
            if response
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|header| header.to_str().ok())
                .is_some_and(|value| {
                    value
                        .split(';')
                        .next()
                        .is_some_and(|ty| ty.trim().eq_ignore_ascii_case("text/event-stream"))
                })
            {
                break;
            }
            // 422 is otherwise pass-through: inspect it only on a request
            // actually carrying effort, with the usual byte and time bounds.
            let Ok(mut body) = serde_json::from_slice::<Value>(payload) else {
                break;
            };
            if response.status() == StatusCode::UNPROCESSABLE_ENTITY {
                if tried.effort || effort(&body).is_none() {
                    break;
                }
                if let ProviderResponse::Streaming(raw) = response {
                    response = crate::buffer_provider_error(raw).await;
                }
            }
            let Some(error) = response.error_body() else {
                break;
            };
            if may_have_answered(error) {
                break;
            }
            let status = response.status().as_u16();
            let correction =
                tried.correct(memory, self.key, self.provider, status, &mut body, error);
            drop(body);
            let probe = match correction {
                Some((updated, probe)) => {
                    *payload = updated;
                    probe
                }
                None if status == 400 && !tried.parameter => {
                    tried.parameter = true;
                    if !self
                        .control
                        .learn_unsupported_param(
                            self.tenant,
                            self.provider,
                            self.model,
                            payload,
                            error,
                        )
                        .await
                    {
                        break;
                    }
                    None
                }
                None => break,
            };
            response = crate::inspect_provider_response(send(payload).await?).await;
            if let Some(confirmed) = probe {
                memory.record_probe(self.key, confirmed, response.status());
                break;
            }
        }
        Ok(response)
    }
}

#[derive(Default)]
struct Tried {
    budget: bool,
    effort: bool,
    parameter: bool,
    probe_enabled: bool,
}

impl Tried {
    fn correct(
        &mut self,
        memory: &Memory,
        key: Key,
        provider: &str,
        status: u16,
        body: &mut Value,
        error: &[u8],
    ) -> Option<(Vec<u8>, Option<Tier>)> {
        if !matches!(status, 400 | 422) {
            return None;
        }
        let diagnostic = rejection::Diagnostic::read(error)?;
        if status == 400 && !self.budget {
            if let Some(max) = diagnostic.budget_max() {
                let failed = lower_budget(body, max)?;
                self.budget = true;
                // Retry this exact URL with the advertised maximum; later
                // requests follow the TS Gemini step-down ladder.
                memory.remember_budget(key, failed);
                return Some((serde_json::to_vec(body).ok()?, None));
            }
        }
        if self.effort || provider == "deepseek" {
            return None;
        }
        let sent = effort(body)?;
        let (tier, probe) = match diagnostic.tiers(sent) {
            Some(accepted) => {
                self.effort = true;
                if accepted.contains(&sent) {
                    return None;
                }
                let known = memory.update(key, |limits| limits.narrow(accepted));
                (clamp(sent, &known.accepted)?, None)
            }
            None if self.probe_enabled && diagnostic.opaque() => {
                let tier = next_probe(sent)?;
                self.effort = true;
                (tier, Some(tier))
            }
            None => return None,
        };
        write_effort(body, tier);
        Some((serde_json::to_vec(body).ok()?, probe))
    }
}

#[cfg(test)]
mod tests;
