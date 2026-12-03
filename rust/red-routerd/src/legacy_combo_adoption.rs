//! Adoption of the legacy combos that the offline cutover stages losslessly
//! in `redrouter_legacy_combos`.
//!
//! A legacy combo has two levels: the combo strategy chooses a step
//! (`provider/model`), and the provider account rotation chooses the
//! connection inside that step. A step without a pinned connection becomes a
//! native `provider-pool` target (expanded at route reload into the adopted
//! accounts of that provider type, in account priority order); a step pinned
//! to one connection becomes a concrete target naming the adopted account;
//! a combo reference becomes a native `combo-ref` target. Only the priority
//! strategy keeps the pool order meaningful, so other strategies are refused,
//! as is any field or configuration key whose legacy behavior the native
//! combo would not reproduce. The legacy steps are read like the legacy
//! `normalizeComboStep` (`src/lib/combos/steps.ts`) reads them.
//!
//! A legacy combo mixes steps of any provider format and translates each
//! attempt. It adopts as one `openai` combo whose targets each take the
//! translation of their own account (`combo_protocols`); a step on an account
//! a chat request has no translation for (an embeddings, image, speech,
//! transcription, moderation or rerank account) is refused by name.
use super::*;
use crate::storage::StoredProviderNode;

/// Legacy combos are global; their accounts and aliases import into the
/// default tenant.
const LEGACY_COMBO_TENANT: &str = "red";

/// Why a staged legacy combo cannot adopt as a native combo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Refusal {
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

fn refuse(reason: &'static str, field: impl Into<String>) -> Refusal {
    Refusal {
        reason,
        field: Some(field.into()),
    }
}

/// A refusal of the whole record.
fn refuse_record(reason: &'static str) -> Refusal {
    Refusal {
        reason,
        field: None,
    }
}

/// One row of `redrouter_legacy_combos`, as the legacy repository reads it:
/// the `name` column is what `getComboByName` matches, the JSON `data` holds
/// the record and a `context_cache_protection` column of 1 overrides it.
#[derive(Clone, Debug)]
pub(crate) struct StagedCombo {
    pub legacy_id: String,
    pub name: String,
    pub data: String,
    pub context_cache_protection: i64,
}

/// A legacy step after `normalizeComboStep`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LegacyStep {
    Model {
        target: String,
        connection_id: Option<String>,
        allowed_connection_ids: Vec<String>,
        quota_only: bool,
    },
    ComboRef {
        name: String,
        quota_only: bool,
    },
    Wildcard,
}

/// The native view of the destination the translation resolves against.
pub(crate) struct NativeContext<'a> {
    pub providers: &'a [StoredProvider],
    pub nodes: &'a [StoredProviderNode],
}

impl NativeContext<'_> {
    /// The native provider type of a legacy step prefix: a legacy provider
    /// spelling (`cf`, `cc`...) resolves to its canonical id, an
    /// OpenAI-compatible node by id or prefix to its native prefix, and
    /// otherwise the prefix must already name adopted accounts.
    fn pool_provider(&self, prefix: &str) -> Option<String> {
        if let Some(canonical) = crate::model_permissions::legacy_provider_id(prefix) {
            // The legacy IDE-profile Antigravity accounts adopt as the native
            // `agy` provider (`legacy_providers::adopt_antigravity`).
            return Some(crate::model_permissions::native_provider_type(canonical).to_owned());
        }
        if let Some(node) = self.nodes.iter().find(|node| {
            node.tenant_id == LEGACY_COMBO_TENANT && (node.id == prefix || node.prefix == prefix)
        }) {
            return Some(node.prefix.clone());
        }
        self.providers
            .iter()
            .any(|provider| {
                provider.tenant_id == LEGACY_COMBO_TENANT && provider.provider == prefix
            })
            .then(|| prefix.to_owned())
    }

    fn account(&self, id: &str) -> Option<&StoredProvider> {
        self.providers
            .iter()
            .find(|provider| provider.id == id && provider.tenant_id == LEGACY_COMBO_TENANT)
    }
}

/// A staged combo translated into the native combo it adopts as.
#[derive(Debug)]
pub(crate) struct LegacyComboPlan {
    pub name: String,
    pub steps: usize,
    pub enabled: bool,
    pub targets: Vec<ComboTarget>,
    /// The combo's own connection-aware expansion switch, when it sets one.
    pub expansion: Option<ComboExpansionConfig>,
}

impl LegacyComboPlan {
    fn input(&self, enabled: bool) -> ComboInput {
        ComboInput {
            tenant_id: Some(LEGACY_COMBO_TENANT.to_owned()),
            protocol: "openai".to_owned(),
            strategy: "priority".to_owned(),
            // A legacy priority combo always falls through to its next step.
            fallback: true,
            targets: self.targets.clone(),
            auto: None,
            context_relay: None,
            fusion: None,
            pipeline: None,
            // The legacy default (`maxRetries` 1, `retryDelayMs` 2000): the
            // adoption refuses any other value.
            retry: Some(ComboRetryConfig {
                max_retries: 1,
                retry_delay_ms: 2000,
            }),
            connection_aware_expansion: self.expansion,
            enabled,
        }
    }
}

/// Legacy `normalizeRoutingStrategy` over `combo.strategy || "priority"`.
fn normalize_strategy(value: Option<&serde_json::Value>) -> String {
    const VALUES: &[&str] = &[
        "priority",
        "weighted",
        "round-robin",
        "context-relay",
        "fill-first",
        "p2c",
        "random",
        "least-used",
        "cost-optimized",
        "reset-aware",
        "reset-window",
        "headroom",
        "quota-weighted",
        "strict-random",
        "auto",
        "lkgp",
        "context-optimized",
        "cache-optimized",
        "fusion",
        "pipeline",
    ];
    let Some(text) = value.and_then(serde_json::Value::as_str) else {
        return "priority".to_owned();
    };
    let normalized = text.trim().to_lowercase();
    match normalized.as_str() {
        "usage" => "least-used".to_owned(),
        "context" => "context-optimized".to_owned(),
        "weekly-reset" | "reset-window-order" => "reset-window".to_owned(),
        "quota-share" => normalized,
        value if VALUES.contains(&value) => normalized,
        _ => "priority".to_owned(),
    }
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(value) => *value,
        serde_json::Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        serde_json::Value::String(value) => !value.is_empty(),
        _ => true,
    }
}

/// Legacy `toTrimmedString`.
fn trimmed(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Legacy `parseProviderId`.
fn parse_provider_id(model: &str) -> Option<String> {
    let trimmed = model.trim();
    match trimmed.find('/') {
        None | Some(0) => None,
        Some(index) => Some(trimmed[..index].trim())
            .filter(|provider| !provider.is_empty())
            .map(str::to_owned),
    }
}

/// Legacy `parseProviderWildcardPattern`, as a predicate.
fn is_wildcard(target: &str) -> bool {
    let trimmed = target.trim();
    match trimmed.find('/') {
        None | Some(0) => false,
        Some(index) => {
            !trimmed[..index].trim().is_empty() && trimmed[index + 1..].trim().contains('*')
        }
    }
}

/// Legacy `toFullModelString`.
fn full_model(model: &str, provider: Option<&str>) -> String {
    let model = model.trim();
    if model.contains('/') {
        return model.to_owned();
    }
    match provider
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
    {
        Some(provider) => format!("{provider}/{model}"),
        None => model.to_owned(),
    }
}

/// Legacy `normalizeComboStep`; `names` holds every legacy combo name.
fn normalize_step(
    value: &serde_json::Value,
    combo_name: &str,
    names: &BTreeSet<String>,
) -> Option<LegacyStep> {
    let is_combo_name = |target: &str| names.contains(target) || target == combo_name.trim();
    if let Some(text) = value.as_str() {
        let target = text.trim();
        if target.is_empty() {
            return None;
        }
        if is_combo_name(target) {
            return Some(LegacyStep::ComboRef {
                name: target.to_owned(),
                quota_only: false,
            });
        }
        if is_wildcard(target) {
            return Some(LegacyStep::Wildcard);
        }
        return Some(LegacyStep::Model {
            target: target.to_owned(),
            connection_id: None,
            allowed_connection_ids: Vec::new(),
            quota_only: false,
        });
    }
    let object = value.as_object()?;
    let kind = object.get("kind").and_then(serde_json::Value::as_str);
    let quota_only =
        object.get("fallbackOnlyOnQuotaExhaustion") == Some(&serde_json::Value::Bool(true));
    if kind == Some("combo-ref") {
        return Some(LegacyStep::ComboRef {
            name: trimmed(object.get("comboName"))?,
            quota_only,
        });
    }
    let provider = || {
        trimmed(object.get("providerId"))
            .or_else(|| trimmed(object.get("provider")))
            .or_else(|| parse_provider_id(&trimmed(object.get("model")).unwrap_or_default()))
    };
    if kind == Some("provider-wildcard") {
        return provider().map(|_| LegacyStep::Wildcard);
    }
    let raw = trimmed(object.get("model"))?;
    let provider = provider();
    if is_wildcard(&raw) {
        return Some(LegacyStep::Wildcard);
    }
    if kind != Some("model") && provider.is_none() && is_combo_name(&raw) {
        return Some(LegacyStep::ComboRef {
            name: raw,
            quota_only: false,
        });
    }
    let connection_id = match object.get("connectionId") {
        Some(serde_json::Value::Null) => None,
        other => trimmed(other),
    };
    let allowed_connection_ids = object
        .get("allowedConnectionIds")
        .and_then(serde_json::Value::as_array)
        .map(|ids| ids.iter().filter_map(|id| trimmed(Some(id))).collect())
        .unwrap_or_default();
    Some(LegacyStep::Model {
        target: full_model(&raw, provider.as_deref()),
        connection_id,
        allowed_connection_ids,
        quota_only,
    })
}

/// The legacy `DEFAULT_COMBO_CONFIG` value of a per-combo configuration key
/// whose behavior applies to a priority combo (`open-sse/services/comboConfig.ts`).
/// The cutover refuses a stored `comboDefaults` or `providerOverrides`, so after
/// it the legacy cascade resolves every absent key to these values.
fn config_default(key: &str) -> Option<serde_json::Value> {
    Some(match key {
        "maxRetries" => serde_json::json!(1),
        "retryDelayMs" => serde_json::json!(2000),
        "fallbackDelayMs" => serde_json::json!(0),
        "maxComboDepth" => serde_json::json!(3),
        "maxGlobalAttempts" => serde_json::json!(30),
        "nestedComboMode" => serde_json::json!("flatten"),
        "reasoningTokenBufferEnabled" => serde_json::json!(true),
        "manifestRouting" => serde_json::json!(false),
        "complexityAwareRouting" => serde_json::json!(false),
        "maxSetRetries" => serde_json::json!(0),
        "setRetryDelayMs" => serde_json::json!(2000),
        "zeroLatencyOptimizationsEnabled" => serde_json::json!(false),
        "hedging" => serde_json::json!(false),
        "hedgeDelayMs" => serde_json::json!(500),
        "fallbackCompressionMode" => serde_json::json!("lite"),
        "fallbackCompressionThreshold" => serde_json::json!(1000),
        "predictiveTtftMs" => serde_json::json!(0),
        "pipeline_enabled" => serde_json::json!(false),
        "task_detection" => serde_json::json!("pattern"),
        "max_reflection_loops" => serde_json::json!(1),
        "skip_pipeline_for_tokens_under" => serde_json::json!(50),
        "pipeline_fallback" => serde_json::json!("single-provider"),
        "comboTimeoutMs" => serde_json::json!(0),
        // Unset falls back to the global setting, whose imported value is
        // the legacy default (the settings cutover refuses any other).
        "disableSessionStickiness" => serde_json::json!(false),
        // 0 is read as unset (`normalizePositiveTimeoutMs`).
        "targetTimeoutMs" => serde_json::json!(0),
        _ => return None,
    })
}

/// Per-combo configuration keys no priority combo reads: another strategy's
/// tuning, the dashboard's sort hint and metrics switch, the resilience keys
/// the legacy cascade strips (`LEGACY_COMBO_RESILIENCE_KEYS`), and
/// `config.strategy` (the combo strategy is the record's `strategy`).
const INERT_FOR_PRIORITY: &[&str] = &[
    "strategy",
    "timeoutMs",
    "healthCheckEnabled",
    "healthCheckTimeoutMs",
    "modelSort",
    "trackMetrics",
    // round-robin and weighted
    "concurrencyPerModel",
    "queueTimeoutMs",
    "queueDepth",
    "stickyRoundRobinLimit",
    "stickyWeightedLimit",
    // context-relay
    "handoffThreshold",
    "handoffModel",
    "handoffProviders",
    "maxMessagesForSummary",
    "relayMode",
    // fusion and pipeline
    "judgeModel",
    "fusionTuning",
    "agenticOrchestration",
    // auto and lkgp
    "auto",
    "decision",
    "candidatePool",
    "weights",
    "modePack",
    "budgetCap",
    "explorationRate",
    "routerStrategy",
    // reset-aware, reset-window and quota-weighted
    "resetAwareSessionWeight",
    "resetAwareWeeklyWeight",
    "resetAwareTieBandPercent",
    "resetAwareExhaustionGuardPercent",
    "resetAwareQuotaCacheTtlMs",
    "resetAwareQuotaCacheMaxStaleMs",
    "quotaWeightedFloorPercent",
    "resetWindowWindows",
    "resetWindowIncludeSession",
    "resetWindowTieBandMs",
    "resetWindowQuotaCacheTtlMs",
    "resetWindowQuotaCacheMaxStaleMs",
];

/// JSON equality with numbers compared by value (`2000` equals `2000.0`).
fn same_value(left: &serde_json::Value, right: &serde_json::Value) -> bool {
    match (left, right) {
        (serde_json::Value::Number(left), serde_json::Value::Number(right)) => {
            left.as_f64() == right.as_f64()
        }
        _ => left == right,
    }
}

/// Legacy `clampMaxPerTarget`: `Number(value)`, the default below 1 or when
/// not finite, at most 64.
fn clamp_max_per_target(value: Option<&serde_json::Value>) -> u32 {
    let number = match value {
        Some(serde_json::Value::Number(number)) => number.as_f64(),
        Some(serde_json::Value::String(text)) => text.trim().parse::<f64>().ok(),
        Some(serde_json::Value::Bool(flag)) => Some(f64::from(u8::from(*flag))),
        _ => None,
    };
    match number {
        Some(number) if number.is_finite() && number >= 1.0 => number.floor().min(64.0) as u32,
        _ => crate::control_plane::DEFAULT_EXPANSION_MAX_PER_TARGET,
    }
}

/// The combo's connection-aware expansion keys as the native switch: an
/// explicit `connectionAwareExpansion` overrides the global setting, and the
/// per-target cap carries over.
fn legacy_expansion(
    config: &serde_json::Map<String, serde_json::Value>,
) -> Result<Option<ComboExpansionConfig>, Refusal> {
    let flag = config
        .get("connectionAwareExpansion")
        .filter(|value| !value.is_null());
    let cap = config
        .get("connectionAwareExpansionMaxPerTarget")
        .filter(|value| !value.is_null());
    if flag.is_none() && cap.is_none() {
        return Ok(None);
    }
    let enabled = match flag {
        None => None,
        Some(serde_json::Value::Bool(enabled)) => Some(*enabled),
        Some(_) => {
            return Err(refuse(
                "legacy combo configuration requires migration",
                "config.connectionAwareExpansion".to_owned(),
            ))
        }
    };
    Ok(Some(ComboExpansionConfig {
        enabled,
        max_per_target: clamp_max_per_target(cap),
    }))
}

fn config_refusal(config: &serde_json::Map<String, serde_json::Value>) -> Option<Refusal> {
    for (key, value) in config {
        // The legacy cascade drops undefined and null values; the expansion
        // keys map onto the native combo (`legacy_expansion`).
        if value.is_null()
            || INERT_FOR_PRIORITY.contains(&key.as_str())
            || matches!(
                key.as_str(),
                "connectionAwareExpansion" | "connectionAwareExpansionMaxPerTarget"
            )
        {
            continue;
        }
        let accepted = match key.as_str() {
            // Shadow and eval routing do nothing unless enabled.
            "shadowRouting" | "evalRouting" => value.as_object().is_some_and(|section| {
                section.get("enabled") != Some(&serde_json::Value::Bool(true))
            }),
            key => config_default(key).is_some_and(|default| same_value(&default, value)),
        };
        if !accepted {
            return Some(refuse(
                "legacy combo configuration requires migration",
                format!("config.{key}"),
            ));
        }
    }
    None
}

/// Top-level record fields with no runtime effect on a priority combo:
/// identity, ordering and dashboard text, and the write-time provider and
/// family invariants (`validateComboInvariant`), which never filter targets.
const INERT_FIELDS: &[&str] = &[
    "id",
    "name",
    "models",
    "strategy",
    "config",
    "isActive",
    "version",
    "sortOrder",
    "createdAt",
    "updatedAt",
    "description",
    "allowedProviders",
    "allowedModelFamilies",
    "invariant",
    "overrideAllowedProviders",
];

/// Top-level fields that change the legacy behavior whenever truthy.
const BEHAVIOR_FIELDS: &[&str] = &[
    "isHidden",
    "displayName",
    "system_message",
    "tool_filter_regex",
    "context_cache_protection",
    "context_length",
    "dimensions",
    "universal_handoff",
    "universalHandoff",
];

/// Translate one staged legacy combo. `names` holds every legacy combo name.
pub(crate) fn translate(
    staged: &StagedCombo,
    names: &BTreeSet<String>,
    native: &NativeContext<'_>,
) -> Result<LegacyComboPlan, Refusal> {
    let record: serde_json::Value = serde_json::from_str(&staged.data)
        .map_err(|_| refuse_record("invalid legacy combo record"))?;
    let record = record
        .as_object()
        .ok_or_else(|| refuse_record("invalid legacy combo record"))?;
    for (key, value) in record {
        if INERT_FIELDS.contains(&key.as_str()) {
            continue;
        }
        if BEHAVIOR_FIELDS.contains(&key.as_str()) {
            if truthy(value) {
                return Err(refuse("legacy combo field requires migration", key.clone()));
            }
            continue;
        }
        return Err(refuse("legacy combo field requires migration", key.clone()));
    }
    if staged.context_cache_protection == 1 {
        return Err(refuse(
            "legacy combo field requires migration",
            "context_cache_protection".to_owned(),
        ));
    }
    if validate_id(&staged.name).is_err() || staged.name.starts_with("model-alias-") {
        return Err(refuse(
            "legacy combo name is not a native combo identifier",
            "name".to_owned(),
        ));
    }
    let strategy = normalize_strategy(record.get("strategy").filter(|value| truthy(value)));
    if strategy != "priority" {
        return Err(refuse(
            "legacy combo strategy requires migration",
            "strategy".to_owned(),
        ));
    }
    let mut expansion = None;
    match record.get("config") {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Object(config)) => {
            if let Some(refusal) = config_refusal(config) {
                return Err(refusal);
            }
            expansion = legacy_expansion(config)?;
        }
        Some(_) => {
            return Err(refuse(
                "invalid legacy combo configuration",
                "config".to_owned(),
            ))
        }
    }
    let steps: Vec<LegacyStep> = record
        .get("models")
        .and_then(serde_json::Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| normalize_step(model, &staged.name, names))
                .collect()
        })
        .unwrap_or_default();
    if steps.is_empty() {
        return Err(refuse("legacy combo has no steps", "models".to_owned()));
    }
    let mut targets = Vec::with_capacity(steps.len());
    for (index, step) in steps.iter().enumerate() {
        let field = || format!("models[{index}]");
        match step {
            LegacyStep::Wildcard => {
                return Err(refuse(
                    "legacy provider-wildcard combo steps require migration",
                    field(),
                ))
            }
            LegacyStep::ComboRef {
                quota_only: true, ..
            }
            | LegacyStep::Model {
                quota_only: true, ..
            } => {
                return Err(refuse(
                    "legacy quota-only combo fallback requires migration",
                    field(),
                ))
            }
            LegacyStep::ComboRef { name, .. } => {
                if validate_id(name).is_err() {
                    return Err(refuse(
                        "legacy combo reference is not a native combo identifier",
                        field(),
                    ));
                }
                targets.push(ComboTarget {
                    kind: Some("combo-ref".to_owned()),
                    combo_id: Some(name.clone()),
                    provider_id: String::new(),
                    model: String::new(),
                    prompt: None,
                    weight: None,
                    input_cost_per_million: None,
                    output_cost_per_million: None,
                    context_window_tokens: None,
                });
            }
            LegacyStep::Model {
                target,
                connection_id,
                allowed_connection_ids,
                ..
            } => {
                let Some((prefix, model)) = target
                    .split_once('/')
                    .map(|(prefix, model)| (prefix.trim(), model))
                    .filter(|(prefix, model)| !prefix.is_empty() && !model.is_empty())
                else {
                    return Err(refuse(
                        "legacy combo step without a provider prefix requires migration",
                        field(),
                    ));
                };
                let provider = native.pool_provider(prefix).ok_or_else(|| {
                    refuse("legacy combo step names an unknown provider", field())
                })?;
                // Legacy `implicitPinAllowlist`: an allowlist wins over the
                // pin, and a pin alone is a one-account allowlist.
                let allowlist: Vec<&String> = if !allowed_connection_ids.is_empty() {
                    allowed_connection_ids.iter().collect()
                } else {
                    connection_id.iter().collect()
                };
                let (kind, provider_id) = match allowlist.as_slice() {
                    [] => (Some(PROVIDER_POOL_TARGET.to_owned()), provider),
                    [account] => {
                        let adopted = native.account(account).ok_or_else(|| {
                            refuse(
                                "legacy combo step pins an account that is not adopted",
                                field(),
                            )
                        })?;
                        if adopted.provider != provider {
                            return Err(refuse(
                                "legacy combo step pins an account of another provider",
                                field(),
                            ));
                        }
                        (None, adopted.id.clone())
                    }
                    _ => {
                        return Err(refuse(
                            "legacy combo account allowlist requires migration",
                            field(),
                        ))
                    }
                };
                // The adopted chat combo reaches an account as it is or
                // through the translation for its protocol; the accounts the
                // step names are the pinned one, or the pool's enabled ones.
                let step_accounts: Vec<&StoredProvider> = match &kind {
                    Some(_) => native
                        .providers
                        .iter()
                        .filter(|account| {
                            account.tenant_id == LEGACY_COMBO_TENANT
                                && account.enabled
                                && account.provider == provider_id
                        })
                        .collect(),
                    None => native.account(&provider_id).into_iter().collect(),
                };
                for account in step_accounts {
                    let Some(attempt) = ProviderProtocol::from_configuration(
                        &account.upstream_url,
                        &account.protocol,
                    )
                    .ok()
                    .and_then(|protocol| {
                        combo_protocols::attempt_protocol(ProviderProtocol::OpenAi, protocol)
                    }) else {
                        return Err(refuse(
                            "legacy combo step provider has no chat translation",
                            field(),
                        ));
                    };
                    if !combo_protocols::valid_target_model(attempt, &account.provider, model) {
                        return Err(refuse(
                            "legacy combo step model is not addressable by its provider",
                            field(),
                        ));
                    }
                }
                targets.push(ComboTarget {
                    kind,
                    combo_id: None,
                    provider_id,
                    model: model.to_owned(),
                    // The step prompt only feeds the pipeline strategy.
                    prompt: None,
                    // A priority combo ignores step weights.
                    weight: None,
                    input_cost_per_million: None,
                    output_cost_per_million: None,
                    context_window_tokens: None,
                });
            }
        }
    }
    Ok(LegacyComboPlan {
        name: staged.name.clone(),
        steps: steps.len(),
        enabled: record.get("isActive") != Some(&serde_json::Value::Bool(false)),
        targets,
        expansion,
    })
}

#[derive(Debug, Serialize)]
struct StagedComboView {
    legacy_id: String,
    name: String,
    strategy: String,
    enabled: bool,
    adopted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    steps: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<Refusal>,
}

#[derive(Debug)]
enum AdoptionError {
    Unavailable,
    NotFound,
    Tenant,
    Conflict,
    Refused(Refusal),
    Configure(&'static str),
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdoptionInput {
    enabled: Option<bool>,
}

impl ControlPlane {
    async fn staged_legacy_combos(&self) -> Result<Vec<StagedCombo>, AdoptionError> {
        if !self.0.database.is_sqlite().await {
            return Err(AdoptionError::Unavailable);
        }
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or(AdoptionError::Unavailable)?;
        let staged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='redrouter_legacy_combos'",
        )
        .fetch_one(pool)
        .await
        .map_err(|_| AdoptionError::Unavailable)?;
        if staged != 1 {
            return Err(AdoptionError::Unavailable);
        }
        let rows = sqlx::query("SELECT CAST(id AS TEXT) AS id, CAST(name AS TEXT) AS name, CAST(data AS TEXT) AS data, CAST(COALESCE(context_cache_protection,0) AS INTEGER) AS context_cache_protection FROM redrouter_legacy_combos ORDER BY sort_order ASC, name COLLATE NOCASE ASC")
            .fetch_all(pool)
            .await
            .map_err(|_| AdoptionError::Unavailable)?;
        rows.iter()
            .map(|row| {
                Ok(StagedCombo {
                    legacy_id: row.try_get("id").map_err(|_| AdoptionError::Unavailable)?,
                    name: row
                        .try_get("name")
                        .map_err(|_| AdoptionError::Unavailable)?,
                    data: row
                        .try_get("data")
                        .map_err(|_| AdoptionError::Unavailable)?,
                    context_cache_protection: row
                        .try_get("context_cache_protection")
                        .map_err(|_| AdoptionError::Unavailable)?,
                })
            })
            .collect()
    }

    async fn legacy_combo_views(&self) -> Result<Vec<StagedComboView>, AdoptionError> {
        let staged = self.staged_legacy_combos().await?;
        let providers = self
            .0
            .database
            .providers()
            .await
            .map_err(AdoptionError::Configure)?;
        let nodes = self
            .0
            .database
            .provider_nodes()
            .await
            .map_err(AdoptionError::Configure)?;
        let combos = self
            .0
            .database
            .combos()
            .await
            .map_err(AdoptionError::Configure)?;
        let names: BTreeSet<String> = staged
            .iter()
            .map(|row| row.name.trim().to_owned())
            .collect();
        let native = NativeContext {
            providers: &providers,
            nodes: &nodes,
        };
        Ok(staged
            .iter()
            .map(|row| {
                let record: Option<serde_json::Value> = serde_json::from_str(&row.data).ok();
                let plan = translate(row, &names, &native);
                StagedComboView {
                    legacy_id: row.legacy_id.clone(),
                    name: row.name.clone(),
                    strategy: normalize_strategy(
                        record
                            .as_ref()
                            .and_then(|record| record.get("strategy"))
                            .filter(|value| truthy(value)),
                    ),
                    enabled: record.as_ref().and_then(|record| record.get("isActive"))
                        != Some(&serde_json::Value::Bool(false)),
                    adopted: combos.iter().any(|combo| combo.id == row.name),
                    steps: plan.as_ref().ok().map(|plan| plan.steps),
                    refusal: plan.err(),
                }
            })
            .collect())
    }

    async fn adopt_legacy_combo(
        &self,
        legacy_id: &str,
        input: AdoptionInput,
        scope: &ManagementScope,
    ) -> Result<ComboView, AdoptionError> {
        if scope
            .tenant_id
            .as_deref()
            .is_some_and(|tenant| tenant != LEGACY_COMBO_TENANT)
        {
            return Err(AdoptionError::Tenant);
        }
        let staged = self.staged_legacy_combos().await?;
        let row = staged
            .iter()
            .find(|row| row.legacy_id == legacy_id)
            .ok_or(AdoptionError::NotFound)?;
        let providers = self
            .0
            .database
            .providers()
            .await
            .map_err(AdoptionError::Configure)?;
        let nodes = self
            .0
            .database
            .provider_nodes()
            .await
            .map_err(AdoptionError::Configure)?;
        let names: BTreeSet<String> = staged
            .iter()
            .map(|row| row.name.trim().to_owned())
            .collect();
        let plan = translate(
            row,
            &names,
            &NativeContext {
                providers: &providers,
                nodes: &nodes,
            },
        )
        .map_err(AdoptionError::Refused)?;
        if self
            .0
            .database
            .combos()
            .await
            .map_err(AdoptionError::Configure)?
            .iter()
            .any(|combo| combo.id == plan.name)
        {
            return Err(AdoptionError::Conflict);
        }
        let combo = self
            .configure_combo_as(
                &plan.name,
                plan.input(input.enabled.unwrap_or(plan.enabled)),
                &scope.actor,
                scope.tenant_id.as_deref(),
            )
            .await
            .map_err(AdoptionError::Configure)?;
        self.record_audit_event(
            AuditContext {
                action: "combo.adopt_legacy",
                actor: &scope.actor,
                tenant_id: LEGACY_COMBO_TENANT,
                target: &plan.name,
                resource_type: "combo",
            },
            None,
            Some(&serde_json::json!({"legacy_id":legacy_id,"steps":plan.steps,"enabled":combo.enabled})),
        )
        .await;
        Ok(combo)
    }
}

fn adoption_failure(error: AdoptionError) -> Response {
    match error {
        AdoptionError::Unavailable => api_error_code(
            StatusCode::NOT_FOUND,
            "No staged legacy combos",
            "legacy_unavailable",
        ),
        AdoptionError::NotFound => api_error_code(
            StatusCode::NOT_FOUND,
            "Legacy combo not found",
            "legacy_combo_not_found",
        ),
        AdoptionError::Tenant => api_error_code(
            StatusCode::FORBIDDEN,
            "Legacy combos belong to the default tenant",
            "legacy_combo_tenant",
        ),
        AdoptionError::Conflict => api_error_code(
            StatusCode::CONFLICT,
            "A combo with this name already exists",
            "legacy_combo_conflict",
        ),
        AdoptionError::Refused(refusal) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error":"Legacy combo requires migration",
                "code":"legacy_combo_refused",
                "refusal":refusal,
            })),
        )
            .into_response(),
        AdoptionError::Configure(error) if is_runtime_error(error) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Combo storage or runtime unavailable",
        ),
        AdoptionError::Configure(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error":"Invalid combo configuration",
                "code":"legacy_combo_invalid",
                "refusal":{"reason":error},
            })),
        )
            .into_response(),
    }
}

/// `GET /api/admin/legacy-combos`: the staged legacy combos, whether each is
/// adopted, and why one that is not cannot adopt yet.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    if scope
        .tenant_id
        .as_deref()
        .is_some_and(|tenant| tenant != LEGACY_COMBO_TENANT)
    {
        return adoption_failure(AdoptionError::Tenant);
    }
    match control.legacy_combo_views().await {
        Ok(combos) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({"combos":combos})),
        )
            .into_response(),
        Err(error) => adoption_failure(error),
    }
}

/// `POST /api/admin/legacy-combos/{id}/adopt`: adopt one staged legacy combo
/// (by legacy id) as the native priority combo named like it. The body may
/// set `enabled`; by default the legacy `isActive` flag carries over, and an
/// enabled combo needs its pool accounts adopted and enabled first.
pub async fn adopt(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(scope) = control.management_scope(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    if id.is_empty() || id.len() > 200 || id.chars().any(char::is_control) {
        return adoption_failure(AdoptionError::NotFound);
    }
    let input = if body.iter().all(u8::is_ascii_whitespace) {
        AdoptionInput::default()
    } else {
        match serde_json::from_slice::<AdoptionInput>(&body) {
            Ok(input) => input,
            Err(_) => return api_error(StatusCode::BAD_REQUEST, "Invalid adoption request"),
        }
    };
    match control.adopt_legacy_combo(&id, input, &scope).await {
        Ok(combo) => Json(serde_json::json!({"legacy_id":id,"combo":combo})).into_response(),
        Err(error) => adoption_failure(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(id: &str, kind: &str) -> StoredProvider {
        StoredProvider {
            node_id: None,
            protocol: "openai".into(),
            priority: 0,
            default_model: None,
            max_concurrent: None,
            health_check_interval_minutes: None,
            id: id.into(),
            tenant_id: LEGACY_COMBO_TENANT.into(),
            provider: kind.into(),
            upstream_url: "https://example.invalid/v1/chat/completions".into(),
            credential_ciphertext: String::new(),
            enabled: true,
            updated_at: 1,
        }
    }

    fn staged(name: &str, data: serde_json::Value) -> StagedCombo {
        StagedCombo {
            legacy_id: format!("{name}-id"),
            name: name.into(),
            data: data.to_string(),
            context_cache_protection: 0,
        }
    }

    fn names(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn strategies_normalize_like_the_legacy_router() {
        let strategy = |value: serde_json::Value| normalize_strategy(Some(&value));
        assert_eq!(normalize_strategy(None), "priority");
        assert_eq!(strategy(serde_json::json!(" Priority ")), "priority");
        assert_eq!(strategy(serde_json::json!("fallback")), "priority");
        assert_eq!(strategy(serde_json::json!(5)), "priority");
        assert_eq!(strategy(serde_json::json!("usage")), "least-used");
        assert_eq!(strategy(serde_json::json!("context")), "context-optimized");
        assert_eq!(strategy(serde_json::json!("weekly-reset")), "reset-window");
        assert_eq!(strategy(serde_json::json!("quota-share")), "quota-share");
        assert_eq!(strategy(serde_json::json!("round-robin")), "round-robin");
    }

    #[test]
    fn steps_normalize_like_the_legacy_router() {
        let known = names(&["team", "my-combo"]);
        let step = |value: serde_json::Value| normalize_step(&value, "my-combo", &known);
        let model = |target: &str| LegacyStep::Model {
            target: target.into(),
            connection_id: None,
            allowed_connection_ids: Vec::new(),
            quota_only: false,
        };
        assert_eq!(
            step(serde_json::json!("  cf/llama ")),
            Some(model("cf/llama"))
        );
        assert_eq!(step(serde_json::json!("   ")), None);
        assert_eq!(step(serde_json::json!(7)), None);
        assert_eq!(
            step(serde_json::json!("team")),
            Some(LegacyStep::ComboRef {
                name: "team".into(),
                quota_only: false
            })
        );
        // A string naming the combo itself is a (cyclic) reference.
        assert_eq!(
            step(serde_json::json!("my-combo")),
            Some(LegacyStep::ComboRef {
                name: "my-combo".into(),
                quota_only: false
            })
        );
        assert_eq!(
            step(serde_json::json!("openrouter/*")),
            Some(LegacyStep::Wildcard)
        );
        assert_eq!(
            step(serde_json::json!({"provider":"openrouter","model":"gpt-5"})),
            Some(model("openrouter/gpt-5"))
        );
        // A model that already holds a slash keeps its own prefix.
        assert_eq!(
            step(serde_json::json!({"providerId":"openrouter","model":"anthropic/claude"})),
            Some(model("anthropic/claude"))
        );
        // Without a provider, an object model naming a combo is a reference,
        // unless the step is an explicit model step.
        assert_eq!(
            step(serde_json::json!({"model":"team","fallbackOnlyOnQuotaExhaustion":true})),
            Some(LegacyStep::ComboRef {
                name: "team".into(),
                quota_only: false
            })
        );
        assert_eq!(
            step(serde_json::json!({"kind":"model","model":"team"})),
            Some(model("team"))
        );
        assert_eq!(
            step(
                serde_json::json!({"kind":"combo-ref","comboName":" team ","fallbackOnlyOnQuotaExhaustion":true})
            ),
            Some(LegacyStep::ComboRef {
                name: "team".into(),
                quota_only: true
            })
        );
        assert_eq!(step(serde_json::json!({"kind":"combo-ref"})), None);
        assert_eq!(
            step(serde_json::json!({"kind":"provider-wildcard","providerId":"openrouter"})),
            Some(LegacyStep::Wildcard)
        );
        assert_eq!(
            step(serde_json::json!({
                "model":"cf/llama",
                "connectionId":" conn-1 ",
                "allowedConnectionIds":["a", " ", 3, "b"]
            })),
            Some(LegacyStep::Model {
                target: "cf/llama".into(),
                connection_id: Some("conn-1".into()),
                allowed_connection_ids: vec!["a".into(), "b".into()],
                quota_only: false,
            })
        );
        assert_eq!(step(serde_json::json!({"model":"  "})), None);
    }

    #[test]
    fn a_priority_combo_adopts_with_pool_pinned_and_nested_targets() {
        let providers = [
            provider("cf-1", "cloudflare-ai"),
            provider("agy-1", "agy"),
            provider("node-1", "my-node"),
        ];
        let native = NativeContext {
            providers: &providers,
            nodes: &[],
        };
        let combo = staged(
            "fast",
            serde_json::json!({
                "id":"fast-id","name":"fast","strategy":"priority","version":2,
                "isHidden":false,"sortOrder":3,"description":"Fast models",
                "allowedProviders":["cloudflare-ai"],
                "models":[
                    "cf/llama",
                    {"kind":"model","providerId":"antigravity","model":"gemini-3","connectionId":"agy-1","weight":40,"label":"Main","tags":["x"]},
                    {"provider":"my-node","model":"local","allowedConnectionIds":["node-1"]},
                    {"kind":"combo-ref","comboName":"base"}
                ],
                "config":{"maxRetries":1,"retryDelayMs":2000.0,"concurrencyPerModel":5,"trackMetrics":false,"shadowRouting":{"enabled":false,"sampleRate":0.5},"timeoutMs":9000,"handoffModel":null}
            }),
        );
        let plan = translate(&combo, &names(&["fast", "base"]), &native).unwrap();
        assert_eq!(plan.name, "fast");
        assert!(plan.enabled);
        assert_eq!(plan.steps, 4);
        let targets: Vec<_> = plan
            .targets
            .iter()
            .map(|target| {
                (
                    target.kind.as_deref(),
                    target.combo_id.as_deref(),
                    target.provider_id.as_str(),
                    target.model.as_str(),
                    target.weight,
                )
            })
            .collect();
        assert_eq!(
            targets,
            vec![
                (
                    Some(PROVIDER_POOL_TARGET),
                    None,
                    "cloudflare-ai",
                    "llama",
                    None
                ),
                (None, None, "agy-1", "gemini-3", None),
                (None, None, "node-1", "local", None),
                (Some("combo-ref"), Some("base"), "", "", None),
            ]
        );
        let input = plan.input(false);
        assert_eq!(input.strategy, "priority");
        assert!(input.fallback);
        assert!(!input.enabled);
        assert_eq!(
            input.retry,
            Some(ComboRetryConfig {
                max_retries: 1,
                retry_delay_ms: 2000
            })
        );
        assert_eq!(input.tenant_id.as_deref(), Some(LEGACY_COMBO_TENANT));
    }

    #[test]
    fn legacy_behavior_without_a_native_equivalent_is_refused() {
        let providers = [
            provider("or-1", "openrouter"),
            provider("cf-1", "cloudflare-ai"),
        ];
        let native = NativeContext {
            providers: &providers,
            nodes: &[],
        };
        let known = names(&["c"]);
        let refusal =
            |data: serde_json::Value| translate(&staged("c", data), &known, &native).unwrap_err();
        let base = |extra: serde_json::Value| {
            let mut record = serde_json::json!({"name":"c","models":["openrouter/gpt-5"]});
            for (key, value) in extra.as_object().unwrap() {
                record[key] = value.clone();
            }
            record
        };
        assert_eq!(
            refusal(base(serde_json::json!({"strategy":"round-robin"}))),
            refuse(
                "legacy combo strategy requires migration",
                "strategy".to_owned()
            )
        );
        assert_eq!(
            refusal(base(serde_json::json!({"config":{"maxRetries":3}}))),
            refuse(
                "legacy combo configuration requires migration",
                "config.maxRetries".to_owned()
            )
        );
        assert_eq!(
            refusal(base(
                serde_json::json!({"config":{"failoverBeforeRetry":true}})
            )),
            refuse(
                "legacy combo configuration requires migration",
                "config.failoverBeforeRetry".to_owned()
            )
        );
        assert_eq!(
            refusal(base(
                serde_json::json!({"config":{"shadowRouting":{"enabled":true}}})
            )),
            refuse(
                "legacy combo configuration requires migration",
                "config.shadowRouting".to_owned()
            )
        );
        assert_eq!(
            refusal(base(serde_json::json!({"isHidden":true}))),
            refuse(
                "legacy combo field requires migration",
                "isHidden".to_owned()
            )
        );
        assert_eq!(
            refusal(base(serde_json::json!({"system_message":"Be brief"}))),
            refuse(
                "legacy combo field requires migration",
                "system_message".to_owned()
            )
        );
        assert_eq!(
            refusal(base(serde_json::json!({"somethingNew":1}))),
            refuse(
                "legacy combo field requires migration",
                "somethingNew".to_owned()
            )
        );
        assert_eq!(
            refusal(base(serde_json::json!({"models":["gpt-5"]}))),
            refuse(
                "legacy combo step without a provider prefix requires migration",
                "models[0]".to_owned()
            )
        );
        assert_eq!(
            refusal(base(serde_json::json!({"models":["nowhere/gpt-5"]}))),
            refuse(
                "legacy combo step names an unknown provider",
                "models[0]".to_owned()
            )
        );
        assert_eq!(
            refusal(base(serde_json::json!({"models":["openrouter/*"]}))),
            refuse(
                "legacy provider-wildcard combo steps require migration",
                "models[0]".to_owned()
            )
        );
        assert_eq!(
            refusal(base(
                serde_json::json!({"models":[{"model":"openrouter/gpt-5","connectionId":"missing"}]})
            )),
            refuse(
                "legacy combo step pins an account that is not adopted",
                "models[0]".to_owned()
            )
        );
        assert_eq!(
            refusal(base(
                serde_json::json!({"models":[{"model":"openrouter/gpt-5","connectionId":"cf-1"}]})
            )),
            refuse(
                "legacy combo step pins an account of another provider",
                "models[0]".to_owned()
            )
        );
        assert_eq!(
            refusal(base(
                serde_json::json!({"models":[{"model":"openrouter/gpt-5","allowedConnectionIds":["or-1","or-2"]}]})
            )),
            refuse(
                "legacy combo account allowlist requires migration",
                "models[0]".to_owned()
            )
        );
        assert_eq!(
            refusal(base(
                serde_json::json!({"models":[{"kind":"combo-ref","comboName":"c","fallbackOnlyOnQuotaExhaustion":true}]})
            )),
            refuse(
                "legacy quota-only combo fallback requires migration",
                "models[0]".to_owned()
            )
        );
        assert_eq!(
            refusal(base(serde_json::json!({"models":[]}))),
            refuse("legacy combo has no steps", "models".to_owned())
        );
        assert_eq!(
            translate(
                &staged("has.dot", base(serde_json::json!({}))),
                &known,
                &native
            )
            .unwrap_err(),
            refuse(
                "legacy combo name is not a native combo identifier",
                "name".to_owned()
            )
        );
        let mut protected = staged("c", base(serde_json::json!({})));
        protected.context_cache_protection = 1;
        assert_eq!(
            translate(&protected, &known, &native).unwrap_err(),
            refuse(
                "legacy combo field requires migration",
                "context_cache_protection".to_owned()
            )
        );
        // An inactive legacy combo adopts disabled by default.
        let plan = translate(
            &staged("c", base(serde_json::json!({"isActive":false}))),
            &known,
            &native,
        )
        .unwrap();
        assert!(!plan.enabled);
    }

    #[test]
    fn connection_aware_expansion_keys_map_onto_the_combo() {
        let providers = [provider("or-1", "openrouter")];
        let native = NativeContext {
            providers: &providers,
            nodes: &[],
        };
        let known = names(&["c"]);
        let adopt = |config: serde_json::Value| {
            translate(
                &staged(
                    "c",
                    serde_json::json!({"name":"c","models":["openrouter/gpt-5"],"config":config}),
                ),
                &known,
                &native,
            )
        };
        assert_eq!(adopt(serde_json::json!({})).unwrap().expansion, None);
        assert_eq!(
            adopt(serde_json::json!({"connectionAwareExpansion":true,"connectionAwareExpansionMaxPerTarget":"3.7"}))
                .unwrap()
                .expansion,
            Some(ComboExpansionConfig {
                enabled: Some(true),
                max_per_target: 3
            })
        );
        // Only the cap: the global setting decides; a bad cap is the default.
        assert_eq!(
            adopt(serde_json::json!({"connectionAwareExpansionMaxPerTarget":0}))
                .unwrap()
                .expansion,
            Some(ComboExpansionConfig {
                enabled: None,
                max_per_target: 8
            })
        );
        assert_eq!(clamp_max_per_target(Some(&serde_json::json!(500))), 64);
        assert_eq!(
            adopt(serde_json::json!({"connectionAwareExpansion":"yes"})).unwrap_err(),
            refuse(
                "legacy combo configuration requires migration",
                "config.connectionAwareExpansion".to_owned()
            )
        );
    }

    #[test]
    fn steps_of_any_translated_protocol_adopt_and_the_rest_are_refused_by_name() {
        let account = |id: &str, kind: &str, protocol: &str, path: &str| {
            let mut account = provider(id, kind);
            account.protocol = protocol.into();
            account.upstream_url = format!("https://example.invalid{path}");
            account
        };
        let providers = [
            account("cc-1", "claude", "auto", "/v1/messages"),
            provider("or-1", "openrouter"),
            account("agy-1", "agy", "auto", "/v1internal:streamGenerateContent"),
            account("cx-1", "codex", "auto", "/backend-api/codex/responses"),
            account("gm-1", "gemini", "auto", "/v1beta/models"),
            account("emb-1", "voyage-ai", "auto", "/v1/embeddings"),
            account("tts-1", "elevenlabs", "openai-speech", "/v1/text-to-speech"),
            // A disabled account never joins the pool the step expands into.
            {
                let mut disabled = account("or-emb", "openrouter", "auto", "/v1/embeddings");
                disabled.enabled = false;
                disabled
            },
        ];
        let native = NativeContext {
            providers: &providers,
            nodes: &[],
        };
        let known = names(&["mixed"]);
        let plan = translate(
            &staged(
                "mixed",
                serde_json::json!({"name":"mixed","models":[
                    "cc/claude-sonnet-4-5",
                    "openrouter/openai/gpt-5",
                    {"provider":"antigravity","model":"gemini-3-pro","connectionId":"agy-1"},
                    "codex/gpt-5.5",
                    "gemini/gemini-2.5-pro"
                ]}),
            ),
            &known,
            &native,
        )
        .unwrap();
        assert_eq!(plan.steps, 5);
        assert_eq!(plan.input(true).protocol, "openai");
        assert_eq!(
            plan.targets
                .iter()
                .map(|target| (target.provider_id.as_str(), target.model.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("claude", "claude-sonnet-4-5"),
                ("openrouter", "openai/gpt-5"),
                ("agy-1", "gemini-3-pro"),
                ("codex", "gpt-5.5"),
                ("gemini", "gemini-2.5-pro"),
            ]
        );
        let refusal = |models: serde_json::Value| {
            translate(
                &staged("mixed", serde_json::json!({"name":"mixed","models":models})),
                &known,
                &native,
            )
            .unwrap_err()
        };
        // The step names the account a chat request cannot be translated for.
        assert_eq!(
            refusal(serde_json::json!([
                "cc/claude-sonnet-4-5",
                "voyage-ai/voyage-3"
            ])),
            refuse(
                "legacy combo step provider has no chat translation",
                "models[1]"
            )
        );
        assert_eq!(
            refusal(serde_json::json!([
                {"provider":"elevenlabs","model":"eleven_v3","connectionId":"tts-1"},
                "openrouter/openai/gpt-5"
            ])),
            refuse(
                "legacy combo step provider has no chat translation",
                "models[0]"
            )
        );
        // A Google endpoint carries the model in its path.
        assert_eq!(
            refusal(serde_json::json!([
                "openrouter/openai/gpt-5",
                "gemini/models/gemini-2.5-pro"
            ])),
            refuse(
                "legacy combo step model is not addressable by its provider",
                "models[1]"
            )
        );
    }

    #[test]
    fn legacy_provider_spellings_resolve_to_native_provider_types() {
        let providers = [provider("p-1", "openai-compatible")];
        let nodes: [StoredProviderNode; 1] = [serde_json::from_value(serde_json::json!({
            "id":"openai-compatible-chat-abc",
            "tenant_id":LEGACY_COMBO_TENANT,
            "name":"Local",
            "prefix":"local",
            "protocol":"openai",
            "base_url":"https://example.invalid/v1",
            "chat_path":"/chat/completions",
            "upstream_url":"https://example.invalid/v1/chat/completions",
            "models_path":null,
            "revision":1
        }))
        .unwrap()];
        let native = NativeContext {
            providers: &providers,
            nodes: &nodes,
        };
        assert_eq!(native.pool_provider("cf").as_deref(), Some("cloudflare-ai"));
        assert_eq!(native.pool_provider("cc").as_deref(), Some("claude"));
        assert_eq!(native.pool_provider("antigravity").as_deref(), Some("agy"));
        assert_eq!(
            native
                .pool_provider("openai-compatible-chat-abc")
                .as_deref(),
            Some("local")
        );
        assert_eq!(native.pool_provider("local").as_deref(), Some("local"));
        assert_eq!(
            native.pool_provider("openai-compatible").as_deref(),
            Some("openai-compatible")
        );
        assert_eq!(native.pool_provider("nowhere"), None);
    }
}
