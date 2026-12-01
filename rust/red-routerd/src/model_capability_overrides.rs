//! Operator model capability overrides, ported from the legacy
//! `model_capability_overrides` table (`src/lib/db/modelCapabilityOverrides.ts`)
//! and its admin route (`src/app/api/model-capability-overrides/route.ts`).
//!
//! An override is keyed by an exact `provider/model` target, matched exactly
//! on the provider and model a route names: there is no inheritance by
//! suffix, effort tier or family (an override for `codex/gpt-5.6` never
//! applies to `codex/gpt-5.6-high`). The keys:
//!
//! - `max_output_tokens`: the model's output cap. It wins over the catalog
//!   and the model specification in the output-token budget (legacy
//!   `getExplicitModelOutputCap`) and is the advertised `max_output_tokens`.
//! - `max_input_tokens`: the model's input-only cap, always enforced by the
//!   budget (legacy `resolveInputTokenCapForGate`), so a combo skips a target
//!   it refuses; advertised clamped to the context window.
//! - `context_length`: the model's real context window (legacy
//!   `model_context_overrides`, `manual` source). It wins over every catalog
//!   and static window in the budget (legacy `getModelContextLimit`), is the
//!   input cap of a combo target (legacy `resolveInputTokenCapForGate`), and
//!   is the advertised `context_length`.
//! - `reasoning_efforts`: the model's reasoning-effort vocabulary. Any value
//!   makes the model reasoning-capable in the listing even when the catalog
//!   says otherwise (legacy `supportsThinking`). The legacy request path
//!   clamps efforts only against the provider registry, never against this
//!   list, so the native request path does not either.
//!
//! The overrides are instance-wide, stored as one document and served to
//! the request path with the provider model snapshot. Only an instance
//! administrator manages them. The legacy route keeps `context_length` in a
//! separate table with a source; only operator (`manual`) windows are kept
//! here, since the legacy discovery reconciler's `auto:discovery` windows
//! come natively from the synced provider inventories.
use super::*;
use crate::catalog::ModelMetadata;
use crate::storage::StoredCapabilityOverrides;

/// Legacy `REASONING_EFFORT_OVERRIDE_VALUES`.
pub(crate) const REASONING_EFFORT_VALUES: [&str; 7] =
    ["none", "low", "medium", "high", "xhigh", "max", "ultra"];
/// The most overrides one instance keeps.
const MAX_OVERRIDES: usize = 10_000;
/// JavaScript `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// The supported override keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideKey {
    ContextLength,
    MaxInputTokens,
    MaxOutputTokens,
    ReasoningEfforts,
}

impl OverrideKey {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "context_length" => Some(Self::ContextLength),
            "max_input_tokens" => Some(Self::MaxInputTokens),
            "max_output_tokens" => Some(Self::MaxOutputTokens),
            "reasoning_efforts" => Some(Self::ReasoningEfforts),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ContextLength => "context_length",
            Self::MaxInputTokens => "max_input_tokens",
            Self::MaxOutputTokens => "max_output_tokens",
            Self::ReasoningEfforts => "reasoning_efforts",
        }
    }
}

/// One stored override: a positive integer for the token keys, a non-empty
/// list of distinct efforts for `reasoning_efforts`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredOverride {
    pub provider: String,
    pub model_id: String,
    pub key: OverrideKey,
    pub value: serde_json::Value,
    /// The legacy `datetime('now')` form, `YYYY-MM-DD HH:MM:SS` in UTC.
    pub refreshed_at: String,
}

/// The overrides of one `provider/model` target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub(crate) context_length: Option<u64>,
    pub(crate) max_input_tokens: Option<u64>,
    pub(crate) max_output_tokens: Option<u64>,
    pub(crate) reasoning_efforts: Option<Vec<String>>,
}

/// The validated overrides the request path and the listing read.
#[derive(Clone, Debug, Default)]
pub(crate) struct CapabilityOverrides {
    targets: HashMap<(String, String), Capabilities>,
}

impl CapabilityOverrides {
    pub(crate) fn from_stored(
        stored: Option<&StoredCapabilityOverrides>,
    ) -> Result<Self, &'static str> {
        let mut snapshot = Self::default();
        for entry in stored_entries(stored)? {
            let target = snapshot
                .targets
                .entry((entry.provider.clone(), entry.model_id.clone()))
                .or_default();
            match entry.key {
                OverrideKey::ContextLength => target.context_length = entry.value.as_u64(),
                OverrideKey::MaxInputTokens => target.max_input_tokens = entry.value.as_u64(),
                OverrideKey::MaxOutputTokens => target.max_output_tokens = entry.value.as_u64(),
                OverrideKey::ReasoningEfforts => {
                    target.reasoning_efforts = serde_json::from_value(entry.value.clone()).ok();
                }
            }
        }
        Ok(snapshot)
    }

    /// The exact overrides of `provider/model`.
    pub(crate) fn get(&self, provider: &str, model: &str) -> Option<&Capabilities> {
        self.targets.get(&(provider.to_owned(), model.to_owned()))
    }

    /// Advertise the overrides on a listed model's metadata, as the legacy
    /// catalog does: the context window as `context_length`, the output cap
    /// as `max_output_tokens`, the input limit clamped to the context window
    /// as `max_input_tokens`, and a reasoning vocabulary as the reasoning
    /// capability.
    pub(crate) fn advertise(&self, provider: &str, model: &str, metadata: &mut ModelMetadata) {
        let Some(capabilities) = self.get(provider, model) else {
            return;
        };
        if capabilities.context_length.is_some()
            || capabilities.max_input_tokens.is_some()
            || capabilities.max_output_tokens.is_some()
        {
            let limit = metadata.limit.get_or_insert(crate::catalog::CatalogLimit {
                context: None,
                input: None,
                output: None,
            });
            if let Some(context) = capabilities.context_length {
                limit.context = Some(context);
            }
            if let Some(input) = capabilities.max_input_tokens {
                limit.input = Some(input);
            }
            if capabilities.context_length.is_some() || capabilities.max_input_tokens.is_some() {
                if let (Some(input), Some(context)) = (limit.input, limit.context) {
                    limit.input = Some(input.min(context));
                }
            }
            if let Some(output) = capabilities.max_output_tokens {
                limit.output = Some(output);
            }
        }
        if capabilities.reasoning_efforts.is_some() {
            metadata.reasoning = Some(true);
        }
    }
}

/// Legacy `isPositiveInteger`, within JavaScript's safe integers.
fn positive_integer(value: &serde_json::Value) -> Option<u64> {
    value
        .as_u64()
        .filter(|value| (1..=MAX_SAFE_INTEGER).contains(value))
}

/// Legacy `isReasoningEfforts`: a non-empty list of distinct known efforts.
fn reasoning_efforts(value: &serde_json::Value) -> Option<Vec<String>> {
    let efforts: Vec<String> = serde_json::from_value(value.clone()).ok()?;
    let distinct: BTreeSet<&str> = efforts.iter().map(String::as_str).collect();
    (!efforts.is_empty()
        && distinct.len() == efforts.len()
        && efforts
            .iter()
            .all(|effort| REASONING_EFFORT_VALUES.contains(&effort.as_str())))
    .then_some(efforts)
}

/// The normalized value of `key`, or `None` when the legacy reader would
/// ignore it.
pub(crate) fn normalized_value(
    key: OverrideKey,
    value: &serde_json::Value,
) -> Option<serde_json::Value> {
    match key {
        OverrideKey::ContextLength | OverrideKey::MaxInputTokens | OverrideKey::MaxOutputTokens => {
            positive_integer(value).map(serde_json::Value::from)
        }
        OverrideKey::ReasoningEfforts => {
            reasoning_efforts(value).map(|efforts| serde_json::json!(efforts))
        }
    }
}

fn valid_model_id(value: &str) -> bool {
    crate::control_plane::model_aliases::valid_model_name(value)
}

/// The validated entries of a stored document.
fn stored_entries(
    stored: Option<&StoredCapabilityOverrides>,
) -> Result<Vec<StoredOverride>, &'static str> {
    let Some(stored) = stored else {
        return Ok(Vec::new());
    };
    let entries: Vec<StoredOverride> = serde_json::from_str(&stored.config_json)
        .map_err(|_| "invalid model capability overrides storage")?;
    validate_entries(&entries)?;
    Ok(entries)
}

/// Every entry valid, at most one per target and key, within the limit.
pub(crate) fn validate_entries(entries: &[StoredOverride]) -> Result<(), &'static str> {
    if entries.len() > MAX_OVERRIDES {
        return Err("too many model capability overrides");
    }
    let mut seen = HashSet::new();
    for entry in entries {
        validate_provider(&entry.provider)?;
        if !valid_model_id(&entry.model_id)
            || normalized_value(entry.key, &entry.value).as_ref() != Some(&entry.value)
            || entry.refreshed_at.len() > 64
            || entry.refreshed_at.chars().any(char::is_control)
            || !seen.insert((entry.provider.as_str(), entry.model_id.as_str(), entry.key))
        {
            return Err("invalid model capability overrides storage");
        }
    }
    Ok(())
}

/// The document of the entries, newest first (legacy `ORDER BY
/// refreshed_at DESC`), ties in target and key order.
pub(crate) fn document(mut entries: Vec<StoredOverride>) -> Result<String, &'static str> {
    entries.sort_by(|left, right| {
        right
            .refreshed_at
            .cmp(&left.refreshed_at)
            .then_with(|| left.provider.cmp(&right.provider))
            .then_with(|| left.model_id.cmp(&right.model_id))
            .then_with(|| left.key.cmp(&right.key))
    });
    validate_entries(&entries)?;
    serde_json::to_string(&entries).map_err(|_| "invalid model capability overrides")
}

/// Legacy `NON_ASCII_COMMA_PATTERN`.
const NON_ASCII_COMMAS: [char; 8] = [
    '\u{060C}', '\u{3001}', '\u{FE10}', '\u{FE11}', '\u{FE50}', '\u{FE51}', '\u{FF0C}', '\u{FF64}',
];

/// The Unicode `Format` characters the legacy edge pattern strips.
fn format_char(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}'
        | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}'
        | '\u{FFF9}'..='\u{FFFB}')
}

/// Legacy `parseReasoningEffortsOverride`: one ASCII-comma separated list,
/// invisible edges stripped and lowercased, each effort known and distinct.
pub(crate) fn parse_reasoning_efforts(value: &str) -> Result<Vec<String>, String> {
    if value.contains(NON_ASCII_COMMAS) {
        return Err("reasoning_efforts must use English commas".to_owned());
    }
    let mut efforts: Vec<String> = Vec::new();
    for segment in value.split(',') {
        let effort = segment
            .trim_matches(|c: char| c.is_whitespace() || c.is_control() || format_char(c))
            .to_lowercase();
        if effort.is_empty() {
            return Err("reasoning_efforts contains an empty item".to_owned());
        }
        if !REASONING_EFFORT_VALUES.contains(&effort.as_str()) {
            return Err(format!("Unsupported reasoning effort: {effort}"));
        }
        if efforts.contains(&effort) {
            return Err(format!("Duplicate reasoning effort: {effort}"));
        }
        efforts.push(effort);
    }
    Ok(efforts)
}

/// Legacy `parseModelOverrideTarget` with the provider spelling resolved:
/// `provider/model` split at the first slash, both halves trimmed and
/// non-empty; a legacy provider alias names its native provider (`cx` is
/// `codex`, `antigravity` is `agy`), any other spelling a native provider
/// or compatible definition prefix.
pub(crate) fn parse_target(target: &str) -> Option<(String, String)> {
    let (provider, model) = target.trim().split_once('/')?;
    let (provider, model) = (provider.trim(), model.trim());
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let provider = crate::model_permissions::legacy_provider_id(provider)
        .map(crate::model_permissions::native_provider_type)
        .unwrap_or(provider);
    (validate_provider(provider).is_ok() && valid_model_id(model))
        .then(|| (provider.to_owned(), model.to_owned()))
}

/// Legacy `z.coerce.number().int().positive()`: a number or a numeric
/// string holding a positive integer.
fn coerce_positive_integer(value: &serde_json::Value) -> Option<u64> {
    let number = match value {
        serde_json::Value::Number(number) => number.as_f64()?,
        serde_json::Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            text.parse::<f64>().ok()?
        }
        _ => return None,
    };
    (number.fract() == 0.0 && (1.0..=MAX_SAFE_INTEGER as f64).contains(&number))
        .then_some(number as u64)
}

/// The timestamp of a write, in the legacy `datetime('now')` form.
fn now_text() -> String {
    chrono::DateTime::<chrono::Utc>::from(SystemTime::now())
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// One public row (legacy `PublicOverride`).
fn public_row(entry: &StoredOverride) -> serde_json::Value {
    serde_json::json!({
        "provider": entry.provider,
        "modelId": entry.model_id,
        "target": format!("{}/{}", entry.provider, entry.model_id),
        "key": entry.key.as_str(),
        "value": entry.value,
        "refreshedAt": entry.refreshed_at,
    })
}

fn listing(entries: &[StoredOverride]) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "overrides": entries.iter().map(public_row).collect::<Vec<_>>(),
        })),
    )
        .into_response()
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({"error":{"message":message,"type":"control_plane_error"}})),
    )
        .into_response()
}

const INVALID_TARGET: &str = "Invalid or ambiguous model capability override target";

impl ControlPlane {
    /// The stored overrides, newest first.
    pub(crate) async fn model_capability_override_entries(
        &self,
    ) -> Result<Vec<StoredOverride>, &'static str> {
        stored_entries(self.0.database.model_capability_overrides().await?.as_ref())
    }

    /// Apply one change under the mutation lock, store it, refresh the
    /// provider model snapshot the request path reads, and audit it.
    async fn change_model_capability_overrides(
        &self,
        actor: &str,
        action: &'static str,
        change: impl FnOnce(&mut Vec<StoredOverride>),
    ) -> Result<Vec<StoredOverride>, &'static str> {
        validate_actor(actor)?;
        let _mutation = self.0.mutation.lock().await;
        let stored = self.0.database.model_capability_overrides().await?;
        let before = stored_entries(stored.as_ref())?;
        let mut after = before.clone();
        change(&mut after);
        if after == before {
            return Ok(before);
        }
        let config_json = document(after)?;
        let next = StoredCapabilityOverrides {
            config_json,
            revision: revision()?,
        };
        self.0
            .database
            .upsert_model_capability_overrides(&next, stored.map(|stored| stored.revision))
            .await?;
        self.refresh_provider_models().await?;
        let after = stored_entries(Some(&next))?;
        self.record_audit_event(
            AuditContext {
                action,
                actor,
                tenant_id: "red",
                target: "global",
                resource_type: "model_capability_overrides",
            },
            Some(&before),
            Some(&after),
        )
        .await;
        Ok(after)
    }
}

fn runtime_failure(error: &'static str) -> Response {
    if error.contains("changed; reload") {
        api_error(StatusCode::CONFLICT, error)
    } else if error == "too many model capability overrides" {
        api_error(StatusCode::BAD_REQUEST, error)
    } else {
        api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Model capability overrides storage unavailable",
        )
    }
}

/// `GET /api/model-capability-overrides`.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    match control.model_capability_override_entries().await {
        Ok(entries) => listing(&entries),
        Err(error) => runtime_failure(error),
    }
}

/// `PATCH /api/model-capability-overrides` with `{target, key, value}`.
pub async fn upsert(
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
    let Ok(input) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return bad_request("Invalid JSON body");
    };
    let field = |name: &str| input.get(name);
    let target = field("target")
        .and_then(serde_json::Value::as_str)
        .filter(|target| target.encode_utf16().count() >= 3);
    let key = field("key").and_then(serde_json::Value::as_str);
    let (Some(target), Some(key)) = (target, key.and_then(OverrideKey::parse)) else {
        return bad_request("target and key are required; key must be context_length, max_input_tokens, max_output_tokens or reasoning_efforts");
    };
    let value = match key {
        OverrideKey::ContextLength | OverrideKey::MaxInputTokens | OverrideKey::MaxOutputTokens => {
            match field("value").and_then(coerce_positive_integer) {
                Some(value) => serde_json::Value::from(value),
                None => return bad_request("value must be a positive integer"),
            }
        }
        OverrideKey::ReasoningEfforts => {
            let Some(text) = field("value").and_then(serde_json::Value::as_str) else {
                return bad_request("reasoning_efforts must be a string");
            };
            match parse_reasoning_efforts(text) {
                Ok(efforts) => serde_json::json!(efforts),
                Err(message) => return bad_request(&message),
            }
        }
    };
    let Some((provider, model_id)) = parse_target(target) else {
        return bad_request(INVALID_TARGET);
    };
    let entry = StoredOverride {
        provider,
        model_id,
        key,
        value,
        refreshed_at: now_text(),
    };
    match control
        .change_model_capability_overrides(&actor, "model_capability_overrides.update", |entries| {
            entries.retain(|existing| {
                (&existing.provider, &existing.model_id, existing.key)
                    != (&entry.provider, &entry.model_id, entry.key)
            });
            entries.push(entry);
        })
        .await
    {
        Ok(entries) => listing(&entries),
        Err(error) => runtime_failure(error),
    }
}

#[derive(Deserialize)]
pub struct RemoveQuery {
    target: Option<String>,
    key: Option<String>,
}

/// `DELETE /api/model-capability-overrides?target=&key=`.
pub async fn remove(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<RemoveQuery>,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let (Some((provider, model_id)), Some(key)) = (
        query.target.as_deref().and_then(parse_target),
        query.key.as_deref().and_then(OverrideKey::parse),
    ) else {
        return bad_request(
            "target and key are required; target must be a valid model override target",
        );
    };
    match control
        .change_model_capability_overrides(&actor, "model_capability_overrides.delete", |entries| {
            entries.retain(|existing| {
                (&existing.provider, &existing.model_id, existing.key)
                    != (&provider, &model_id, key)
            });
        })
        .await
    {
        Ok(entries) => listing(&entries),
        Err(error) => runtime_failure(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reasoning_efforts_parse_like_the_legacy_parser() {
        assert_eq!(
            parse_reasoning_efforts(" High,\u{200B}low ,MAX"),
            Ok(vec!["high".to_owned(), "low".to_owned(), "max".to_owned()])
        );
        assert_eq!(
            parse_reasoning_efforts("high，low"),
            Err("reasoning_efforts must use English commas".to_owned())
        );
        assert_eq!(
            parse_reasoning_efforts("high,,low"),
            Err("reasoning_efforts contains an empty item".to_owned())
        );
        assert_eq!(
            parse_reasoning_efforts("high,turbo"),
            Err("Unsupported reasoning effort: turbo".to_owned())
        );
        assert_eq!(
            parse_reasoning_efforts("high,HIGH"),
            Err("Duplicate reasoning effort: high".to_owned())
        );
    }

    #[test]
    fn targets_split_at_the_first_slash_and_resolve_legacy_provider_aliases() {
        assert_eq!(
            parse_target(" openrouter / meta-llama/llama-4 "),
            Some(("openrouter".to_owned(), "meta-llama/llama-4".to_owned()))
        );
        assert_eq!(parse_target("/model"), None);
        assert_eq!(parse_target("provider/"), None);
        assert_eq!(parse_target("noslash"), None);
        assert_eq!(parse_target("Bad_Provider/model"), None);
        assert_eq!(
            parse_target("antigravity/gemini-3-pro").map(|(provider, _)| provider),
            Some("agy".to_owned())
        );
    }

    #[test]
    fn values_are_coerced_and_validated_like_the_legacy_schema() {
        assert_eq!(coerce_positive_integer(&json!(128000)), Some(128_000));
        assert_eq!(coerce_positive_integer(&json!(" 4096 ")), Some(4096));
        assert_eq!(coerce_positive_integer(&json!("1e3")), Some(1000));
        assert_eq!(coerce_positive_integer(&json!(0)), None);
        assert_eq!(coerce_positive_integer(&json!(12.5)), None);
        assert_eq!(coerce_positive_integer(&json!("")), None);
        assert_eq!(coerce_positive_integer(&json!(true)), None);
        assert_eq!(
            normalized_value(OverrideKey::ReasoningEfforts, &json!(["low", "low"])),
            None
        );
        assert_eq!(
            normalized_value(OverrideKey::ReasoningEfforts, &json!([])),
            None
        );
        assert_eq!(
            normalized_value(OverrideKey::MaxOutputTokens, &json!(-1)),
            None
        );
    }

    #[test]
    fn overrides_match_exact_targets_and_advertise_their_limits() {
        let entries = vec![
            StoredOverride {
                provider: "codex".to_owned(),
                model_id: "gpt-5.6".to_owned(),
                key: OverrideKey::MaxInputTokens,
                value: json!(300_000),
                refreshed_at: "2026-12-01 08:00:00".to_owned(),
            },
            StoredOverride {
                provider: "codex".to_owned(),
                model_id: "gpt-5.6".to_owned(),
                key: OverrideKey::MaxOutputTokens,
                value: json!(64_000),
                refreshed_at: "2026-12-01 08:00:01".to_owned(),
            },
            StoredOverride {
                provider: "codex".to_owned(),
                model_id: "gpt-5.6".to_owned(),
                key: OverrideKey::ReasoningEfforts,
                value: json!(["low", "high"]),
                refreshed_at: "2026-12-01 08:00:02".to_owned(),
            },
        ];
        let config_json = document(entries).unwrap();
        let stored = StoredCapabilityOverrides {
            config_json,
            revision: 1,
        };
        let parsed: Vec<StoredOverride> = serde_json::from_str(&stored.config_json).unwrap();
        assert_eq!(parsed[0].key, OverrideKey::ReasoningEfforts, "newest first");
        let snapshot = CapabilityOverrides::from_stored(Some(&stored)).unwrap();
        assert_eq!(
            snapshot.get("codex", "gpt-5.6"),
            Some(&Capabilities {
                context_length: None,
                max_input_tokens: Some(300_000),
                max_output_tokens: Some(64_000),
                reasoning_efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
            })
        );
        assert_eq!(snapshot.get("codex", "gpt-5.6-high"), None);
        assert_eq!(snapshot.get("openai", "gpt-5.6"), None);
        let mut metadata: ModelMetadata = serde_json::from_value(json!({
            "id": "gpt-5.6",
            "reasoning": false,
            "limit": {"context": 272000, "output": 128000}
        }))
        .unwrap();
        snapshot.advertise("codex", "gpt-5.6", &mut metadata);
        let limit = metadata.limit.unwrap();
        assert_eq!(
            (limit.context, limit.input, limit.output),
            (Some(272_000), Some(272_000), Some(64_000))
        );
        assert_eq!(metadata.reasoning, Some(true));
        // A duplicate target and key is invalid storage.
        let duplicate = serde_json::to_string(&vec![parsed[1].clone(), parsed[1].clone()]).unwrap();
        assert!(
            CapabilityOverrides::from_stored(Some(&StoredCapabilityOverrides {
                config_json: duplicate,
                revision: 1
            }))
            .is_err()
        );
    }
}
