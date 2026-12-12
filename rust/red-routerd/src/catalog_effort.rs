//! Reasoning effort discovery, combo intersection and compatibility aliases.
//! The synced inventory is per account. Shortcuts never authorize a model:
//! both the requested id and the concrete base go through the client policy.
use super::{
    combo_protocols, model_aliases, provider_discovery::DiscoveredModel,
    provider_models::ModelOverrides, unix_time_ms, ClientPolicy, ControlPlane, DirectAccount,
    DirectPools, ProviderProtocol, RouteSnapshot,
};
use crate::{
    catalog::{CatalogReasoningOption, ModelMetadata},
    ListedModel, ModelRoute, ModelTarget,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

#[derive(Deserialize)]
struct Registry {
    registry: HashMap<String, HashMap<String, Vec<String>>>,
    defaults: HashMap<String, Vec<String>>,
    aliases: HashMap<String, HashMap<String, String>>,
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    serde_json::from_str(include_str!("catalog_effort_registry.json"))
        .expect("generated catalog effort declarations")
});

fn valid_tier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(super) fn valid_tiers(values: &[String]) -> bool {
    values.len() <= 32
        && values.iter().all(|value| valid_tier(value))
        && values.iter().collect::<HashSet<_>>().len() == values.len()
}

fn tiers<'a>(values: impl Iterator<Item = &'a str>) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for value in values.filter(|value| valid_tier(value)) {
        let value = if value.eq_ignore_ascii_case("extra") {
            "xhigh"
        } else {
            value
        };
        if !out.iter().any(|known| known == value) {
            if out.len() == 32 {
                return None;
            }
            out.push(value.to_owned());
        }
    }
    (!out.is_empty()).then_some(out)
}

fn intersect(mut sets: impl Iterator<Item = Vec<String>>) -> Option<Vec<String>> {
    let mut shared = sets.next()?;
    for other in sets {
        shared.retain(|item| other.contains(item));
    }
    Some(shared)
}

/// Legacy detectSupportedThinkingEfforts. A disjoint vendor vocabulary is
/// authoritative, and must not fall through to a wider generic declaration.
pub(super) fn discover(row: &Value) -> Option<Vec<String>> {
    if let Some(flat) = row
        .get("supportedThinkingEfforts")
        .and_then(Value::as_array)
    {
        let values = flat
            .iter()
            .filter_map(Value::as_str)
            .filter(|value| valid_tier(value))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        return valid_tiers(&values).then_some(values);
    }
    for path in [
        "/reasoning/supported_efforts",
        "/metadata/reasoning/supported_efforts",
    ] {
        if let Some(raw) = row.pointer(path).and_then(Value::as_array) {
            if raw.iter().all(Value::is_string) {
                if let Some(values) = tiers(raw.iter().filter_map(Value::as_str)) {
                    return Some(values);
                }
            }
        }
    }
    if let Some(vendors) = row.get("vendors").and_then(Value::as_object) {
        let sets = vendors.values().filter_map(|vendor| {
            let values = vendor
                .pointer("/capabilities/reasoning/effort_values")?
                .as_array()?;
            tiers(values.iter().filter_map(Value::as_str))
        });
        if let Some(shared) = intersect(sets) {
            return Some(shared);
        }
    }
    [
        "/capabilities/effort_tiers",
        "/supported_reasoning_levels",
        "/thinking/levels",
    ]
    .iter()
    .find_map(|path| {
        let values = row.pointer(path)?.as_array()?;
        tiers(
            values
                .iter()
                .filter_map(|v| v.as_str().or_else(|| v.get("effort")?.as_str())),
        )
    })
}

/// The public JSON contract has boolean flags plus one optional list.
#[derive(Clone, Default, Serialize)]
pub(crate) struct Capabilities {
    #[serde(flatten)]
    pub(crate) flags: BTreeMap<&'static str, bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) effort_tiers: Option<Vec<String>>,
}

impl Capabilities {
    pub(crate) fn new(
        mut flags: BTreeMap<&'static str, bool>,
        effort_tiers: Option<Vec<String>>,
    ) -> Option<Self> {
        if effort_tiers.as_ref().is_some_and(|tiers| !tiers.is_empty()) {
            for key in ["thinking", "supportsThinking", "reasoning"] {
                flags.insert(key, true);
            }
        }
        (!flags.is_empty() || effort_tiers.is_some()).then_some(Self {
            flags,
            effort_tiers,
        })
    }
}

fn literal(provider: &str) -> bool {
    matches!(
        provider,
        "devin-cli"
            | "devin-cli-agentic"
            | "devin-desktop"
            | "dv"
            | "dva"
            | "cursor"
            | "cu"
            | "cursor-api"
            | "cua"
    )
}

fn is_skipped_effort_provider(provider: &str) -> bool {
    literal(provider)
        || matches!(
            provider,
            "codex" | "codex-app-server" | "glm" | "glm-cn" | "glmt"
        )
        || provider.starts_with("kimi")
}

fn claude_levels(provider: &str, model: &str) -> Option<Vec<String>> {
    let bare = model.rsplit('/').next()?;
    if literal(provider)
        || !bare.to_ascii_lowercase().contains("claude")
        || crate::model_specs::model_spec(bare)?.supports_thinking != Some(true)
    {
        return None;
    }
    let mut levels = vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()];
    if crate::translation::supports_xhigh_effort(bare) {
        levels.push("xhigh".to_owned());
    }
    if provider == "kiro" && bare == "claude-opus-5" {
        levels.push("max".to_owned());
    }
    Some(levels)
}

fn configured_tiers(metadata: Option<&ModelMetadata>) -> Option<Vec<String>> {
    metadata?
        .reasoning_options
        .as_deref()?
        .iter()
        .find_map(|option| {
            if let CatalogReasoningOption::Effort { values } = option {
                tiers(values.iter().filter_map(Option::as_deref))
            } else {
                None
            }
        })
}

/// An operator override is exact and authoritative. A synchronized capability
/// can narrow a registry declaration, never widen it across accounts.
fn effective(
    provider: &str,
    model: &str,
    metadata: Option<&ModelMetadata>,
    declared: Option<&[String]>,
    synced: Option<&DiscoveredModel>,
    learned: Option<Vec<String>>,
) -> Option<Vec<String>> {
    if let Some(values) = declared {
        return Some(values.to_vec());
    }
    let explicit = REGISTRY
        .registry
        .get(provider)
        .and_then(|models| models.get(model));
    let kimi_k3 = provider.starts_with("kimi")
        && model.split('/').any(|name| {
            let name = name.strip_prefix("kimi-").unwrap_or(name);
            name == "k3" || name.starts_with("k3-")
        });
    if synced.is_some_and(|s| !s.supports_chat() || s.supports_thinking == Some(false)) {
        return None;
    }
    // Legacy effectiveEffortTiers: a live rejection supersedes discovery, but
    // cannot widen the registry or grant a capability excluded by the model.
    if !is_skipped_effort_provider(provider) || kimi_k3 {
        let observed = learned
            .as_ref()
            .or_else(|| synced.and_then(|s| s.supported_thinking_efforts.as_ref()));
        if let Some(values) = observed {
            let shared = match explicit {
                Some(allowed) => allowed
                    .iter()
                    .filter(|v| values.contains(v))
                    .cloned()
                    .collect(),
                None => values.clone(),
            };
            return (!shared.is_empty()).then_some(shared);
        }
    }
    if let Some(values) = configured_tiers(metadata) {
        return Some(values);
    }
    if let Some(values) = explicit {
        return Some(values.clone());
    }
    if matches!(provider, "codex" | "codex-app-server") {
        let values = super::model_capability_overrides::REASONING_EFFORT_VALUES
            .into_iter()
            .filter(|tier| registered_base(provider, &format!("{model}-{tier}")) == Some(model));
        return tiers(values);
    }
    if let Some(values) = claude_levels(provider, model) {
        return Some(values);
    }
    if metadata.and_then(|m| m.reasoning) == Some(true)
        || synced.is_some_and(|m| m.supports_thinking == Some(true))
    {
        return REGISTRY.defaults.get(provider).cloned();
    }
    None
}

/// Snapshot references are scoped to one listing/request. No inference-time
/// discovery calls and no BTreeMap of another tenant's model capabilities.
pub(crate) struct Snapshot {
    pools: Arc<DirectPools>,
    learned: crate::learned_capabilities::Memory,
    now: i64,
}

impl ControlPlane {
    pub(crate) async fn effort_snapshot(&self) -> Result<Snapshot, &'static str> {
        let pools = match &*self.0.routes.read().await {
            RouteSnapshot::Legacy(pools) | RouteSnapshot::Current(_, pools) => pools.clone(),
            RouteSnapshot::Unavailable => return Err("provider route snapshot unavailable"),
        };
        Ok(Snapshot {
            pools,
            learned: self.learned_capabilities().clone(),
            now: unix_time_ms()?,
        })
    }
}

impl Snapshot {
    fn accounts(&self, tenant: &str, provider: &str) -> &[Arc<DirectAccount>] {
        self.pools
            .get(&(tenant.to_owned(), provider.to_owned()))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn observed<'a>(&self, account: &'a DirectAccount, model: &str) -> Option<&'a DiscoveredModel> {
        account
            .synced_models
            .as_ref()
            .filter(|s| s.fresh(self.now))?
            .models
            .get(model)
    }

    pub(crate) fn direct(
        &self,
        tenant: &str,
        id: &str,
        policy: &ClientPolicy,
        metadata: Option<&ModelMetadata>,
        overrides: &ModelOverrides,
    ) -> Option<Vec<String>> {
        let (provider, model) = id.split_once('/')?;
        let declared = overrides
            .capabilities()
            .get(provider, model)
            .and_then(|c| c.reasoning_efforts.as_deref());
        let mut levels = Vec::new();
        for account in self.accounts(tenant, provider) {
            if !policy.provider_allowed(Some(&account.record.id))
                || !account.permits_model(id, model, self.now)
            {
                continue;
            }
            let Some(attempt) = account
                .configured_protocol()
                .and_then(|p| combo_protocols::attempt_protocol(ProviderProtocol::OpenAi, p))
            else {
                continue;
            };
            if !combo_protocols::valid_target_model(attempt, provider, model) {
                continue;
            }
            levels.push(effective(
                provider,
                model,
                metadata,
                declared,
                self.observed(account, model),
                self.learned
                    .efforts(tenant, provider, &account.record.id, model),
            )?);
        }
        intersect(levels.into_iter()).filter(|v| !v.is_empty())
    }

    fn real_model(&self, tenant: &str, provider: &str, model: &str, policy: &ClientPolicy) -> bool {
        self.accounts(tenant, provider).iter().any(|account| {
            policy.provider_allowed(Some(&account.record.id))
                && self.observed(account, model).is_some()
        })
    }

    // An excluded suffix must not reappear as a generated shorthand.
    fn excluded(&self, tenant: &str, provider: &str, model: &str, policy: &ClientPolicy) -> bool {
        self.accounts(tenant, provider).iter().any(|account| {
            policy.provider_allowed(Some(&account.record.id))
                && account.model_rules.as_ref().is_some_and(|rules| {
                    rules.excludes(model) || rules.excludes(&format!("{provider}/{model}"))
                })
        })
    }
}

pub(crate) fn target_tiers(
    snapshot: Option<&Snapshot>,
    tenant: &str,
    target: &ModelTarget,
    metadata: Option<&ModelMetadata>,
    declared: Option<&[String]>,
) -> Option<Vec<String>> {
    let provider = target.provider_name.as_deref()?;
    let observed = snapshot.and_then(|snapshot| {
        let account = snapshot
            .accounts(tenant, provider)
            .iter()
            .find(|account| Some(account.record.id.as_str()) == target.provider_id.as_deref())?;
        snapshot.observed(account, &target.model)
    });
    let learned = snapshot.and_then(|snapshot| {
        snapshot.learned.efforts(
            tenant,
            provider,
            target.provider_id.as_deref()?,
            &target.model,
        )
    });
    effective(
        provider,
        &target.model,
        metadata,
        declared,
        observed,
        learned,
    )
}

pub(crate) fn combo_tiers(targets: Vec<Option<Vec<String>>>) -> Option<Vec<String>> {
    // Unknown differs from disjoint. In the latter case every member has a
    // vocabulary and the empty intersection is a real result.
    intersect(targets.into_iter().collect::<Option<Vec<_>>>()?.into_iter())
}

/// Only exact registered Codex/GLM parameter aliases collapse, and only
/// alongside a visible base in the same route. Native suffixes stay literal.
fn registered_base(provider: &str, model: &str) -> Option<&'static str> {
    let provider = if provider == "codex-app-server" {
        "codex"
    } else {
        provider
    };
    REGISTRY
        .aliases
        .get(provider)?
        .get(model)
        .map(String::as_str)
}

fn hide_registered_effort_aliases(rows: &mut Vec<ListedModel>) {
    let visible: HashSet<_> = rows
        .iter()
        .filter(|m| m.r#type == "chat")
        .map(|m| (m.owned_by.clone(), m.id.clone(), m.subtype))
        .collect();
    rows.retain(|row| {
        if row.r#type != "chat" {
            return true;
        }
        let (prefix, root) = row
            .id
            .rsplit_once('/')
            .map_or(("", row.id.as_str()), |(_, root)| {
                (&row.id[..row.id.len() - root.len()], root)
            });
        registered_base(&row.owned_by, root).is_none_or(|base| {
            !visible.contains(&(row.owned_by.clone(), format!("{prefix}{base}"), row.subtype))
        })
    });
}

fn simple_suffix(id: &str) -> Option<(&str, &str)> {
    let (base, tier) = id.rsplit_once('-')?;
    (!base.is_empty() && valid_tier(tier)).then_some((base, tier))
}

fn should_expose_synced_effort_variants(model: &ListedModel) -> bool {
    !matches!(model.owned_by.as_str(), "combo" | "alias")
        && model.r#type == "chat"
        && !is_skipped_effort_provider(&model.owned_by)
        && !model.id.starts_with("no-think/")
        && !super::catalog_aliases::effort_suffix(&model.id)
        && !simple_suffix(&model.id)
            .is_some_and(|(_, tier)| matches!(tier, "none" | "max" | "ultra"))
        && crate::catalog_capabilities::catalog_model_role(model).chat
}

fn append_synced_effort_variants(
    rows: &mut Vec<ListedModel>,
    mut allowed: impl FnMut(&str, &str, &str) -> bool,
) {
    let mut existing: HashSet<_> = rows.iter().map(|m| m.id.clone()).collect();
    let mut variants = Vec::new();
    for base in rows
        .iter()
        .filter(|m| should_expose_synced_effort_variants(m))
    {
        let Some(levels) = base
            .capabilities
            .as_ref()
            .and_then(|c| c.effort_tiers.as_ref())
        else {
            continue;
        };
        let root = base
            .root
            .as_deref()
            .unwrap_or_else(|| base.id.split_once('/').map_or(base.id.as_str(), |(_, m)| m));
        let claude = root.to_ascii_lowercase().contains("claude");
        for tier in levels {
            let id = format!("{}-{tier}", base.id);
            let variant_root = format!("{root}-{tier}");
            if !model_aliases::valid_model_name(&variant_root)
                || !crate::valid_model_identifier(&id)
                || existing.contains(&id)
                || !allowed(&base.owned_by, &variant_root, &id)
            {
                continue;
            }
            existing.insert(id.clone());
            let mut row = base.clone();
            row.id = id;
            row.effort_variant = Some((base.id.clone(), tier.clone()));
            row.root = Some(variant_root);
            if claude {
                if let Some(name) = row.name.as_mut().filter(|name| !name.is_empty()) {
                    let label = if tier == "xhigh" {
                        "XHigh".to_owned()
                    } else {
                        let mut label = tier.clone();
                        if let Some(initial) = label.get_mut(..1) {
                            initial.make_ascii_uppercase();
                        }
                        label
                    };
                    name.push_str(&format!(" ({label})"));
                }
            }
            variants.push(row);
        }
    }
    rows.extend(variants);
}

pub(crate) struct Listing<'a> {
    pub(crate) tenant: &'a str,
    pub(crate) policy: &'a ClientPolicy,
    pub(crate) snapshot: &'a Snapshot,
    pub(crate) overrides: &'a ModelOverrides,
    pub(crate) aliases: &'a model_aliases::AliasSnapshot,
    pub(crate) routes: &'a HashMap<String, Arc<ModelRoute>>,
}

impl Listing<'_> {
    pub(crate) fn finish(&self, rows: &mut Vec<ListedModel>, variants: bool) {
        if !variants {
            hide_registered_effort_aliases(rows);
            return;
        }
        append_synced_effort_variants(rows, |provider, root, id| {
            self.policy
                .model_alias_target_allowed(id, root, Some(provider))
                && self.policy.group_lists_model(id)
                && !self.overrides.is_hidden(self.tenant, provider, root)
                && self
                    .overrides
                    .configured_model(self.tenant, provider, root)
                    .is_none()
                && self.aliases.resolve(self.tenant, id).is_none()
                && !self
                    .routes
                    .get(id)
                    .is_some_and(|r| self.policy.tenant_allowed(&r.tenant_id))
                && !self
                    .snapshot
                    .real_model(self.tenant, provider, root, self.policy)
                && !self
                    .snapshot
                    .excluded(self.tenant, provider, root, self.policy)
        });
    }
}

/// Explicit client intent beats the shorthand. A native Messages request
/// owns its own thinking configuration. Responses uses the nested shape.
pub(crate) fn apply_variant(body: &mut Value, base: &str, level: &str, protocol: ProviderProtocol) {
    body["model"] = Value::String(base.to_owned());
    if matches!(protocol, ProviderProtocol::Anthropic)
        || [
            "/reasoning_effort",
            "/reasoning/effort",
            "/output_config/effort",
            "/effort",
        ]
        .iter()
        .any(|key| {
            body.pointer(key)
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        })
    {
        return;
    }
    if protocol == ProviderProtocol::OpenAiResponses {
        if body["reasoning"].is_null() || body["reasoning"].is_object() {
            body["reasoning"]["effort"] = Value::String(level.to_owned());
        }
    } else {
        body["reasoning_effort"] = Value::String(level.to_owned());
    }
}

/// Registered GLM OpenAI aliases choose a fixed tier, unlike generated
/// shorthands. Keep unrelated thinking fields as in the legacy GLM executor.
fn apply_glm_alias(body: &mut Value, base: &str, level: &str) {
    body["model"] = Value::String(base.to_owned());
    if !body["thinking"].is_object() {
        body["thinking"] = serde_json::json!({});
    }
    body["thinking"]["type"] = Value::String("enabled".to_owned());
    body["reasoning_effort"] = Value::String(level.to_owned());
}

/// Match direct dispatch before grouping and ranking bare ids. A native
/// Gemini request carries the model in its URL. Neither Gemini nor media
/// requests can use generated chat effort ids, even as fallback targets.
pub(crate) fn retain_priority_models(models: &mut Vec<ListedModel>, protocol: ProviderProtocol) {
    if !matches!(
        protocol,
        ProviderProtocol::OpenAi | ProviderProtocol::OpenAiResponses | ProviderProtocol::Anthropic
    ) {
        models.retain(|model| model.effort_variant.is_none());
    }
}

/// The private bare-model resolver can see generated ids even when the client
/// catalog hides them. Never send an effort derived from one provider to a
/// literal model with the same name on a different provider, or vice versa.
pub(crate) fn priority_targets(
    models: &[ListedModel],
    targets: &mut Vec<crate::bare_models::Target>,
) -> Option<(String, String)> {
    let first = targets.first()?;
    simple_suffix(&first.id)?;
    let generated: HashMap<_, _> = models
        .iter()
        .filter_map(|m| Some((m.id.as_str(), m.effort_variant.as_ref()?)))
        .collect();
    let selected = generated.get(first.id.as_str()).copied();
    targets.retain_mut(
        |target| match (selected, generated.get(target.id.as_str())) {
            (Some((_, expected)), Some((base, level))) if expected == level => {
                target.id.clone_from(base);
                true
            }
            (None, None) => true,
            _ => false,
        },
    );
    selected.cloned()
}

impl ControlPlane {
    /// Resolve only a suffix for which a concrete, allowed base has evidence.
    /// An exact upstream model, configured alias or combo always wins.
    pub(crate) async fn resolve_catalog_effort(
        &self,
        policy: &ClientPolicy,
        requested: &str,
        protocol: ProviderProtocol,
        body: &mut Value,
        claimed: impl Fn(&str) -> bool,
    ) -> Result<Option<String>, &'static str> {
        let Some((base, level)) = simple_suffix(requested) else {
            return Ok(None);
        };
        if claimed(requested)
            || claimed(base)
            || requested.starts_with("combo/")
            || requested.starts_with("qtSd/")
        {
            return Ok(None);
        }
        let tenant = policy.identity().map_or("red", |i| i.tenant_id.as_ref());
        // In priority mode the original id, including the effort suffix, must
        // be ranked against every authorized provider's actual capabilities.
        let transparent = self.routing_policy(tenant).await.transparent;
        let inferred;
        let (prefix, model) = if let Some(parts) = base.split_once('/') {
            parts
        } else {
            if !transparent
                || !matches!(
                    level,
                    "low" | "medium" | "high" | "xhigh" | "none" | "max" | "ultra"
                )
            {
                return Ok(None);
            }
            let Some(found) = self
                .infer_bare_model_provider(tenant, base, policy, false)
                .await?
            else {
                return Ok(None);
            };
            inferred = found;
            (inferred.0.as_str(), inferred.1.as_str())
        };
        let provider = crate::model_permissions::legacy_provider_id(prefix).unwrap_or(prefix);
        let glm_alias = matches!(provider, "glm" | "glm-cn" | "glmt")
            && registered_base(provider, &format!("{model}-{level}")) == Some(model)
            && protocol == ProviderProtocol::OpenAi;
        if (!glm_alias && (!transparent || is_skipped_effort_provider(provider)))
            || !model_aliases::valid_model_name(model)
        {
            return Ok(None);
        }
        let aliases = self.model_aliases_snapshot().await?;
        if aliases.resolve(tenant, requested).is_some() || aliases.resolve(tenant, base).is_some() {
            return Ok(None);
        }
        let snapshot = self.effort_snapshot().await?;
        let name = format!("{model}-{level}");
        let overrides = self.provider_model_overrides().await?;
        if (!glm_alias && snapshot.real_model(tenant, provider, &name, policy))
            || overrides
                .configured_model(tenant, provider, &name)
                .is_some()
        {
            return Ok(None);
        }
        let catalog = self.model_catalog().await;
        if !glm_alias && catalog.model(provider, &name)?.is_some() {
            return Ok(None);
        }
        let metadata = overrides.model(&catalog, tenant, provider, model)?;
        let qualified = format!("{provider}/{model}");
        let Some(levels) =
            snapshot.direct(tenant, &qualified, policy, metadata.as_ref(), &overrides)
        else {
            return Ok(None);
        };
        if !levels.iter().any(|e| e == level) {
            return Ok(None);
        }
        if !policy.model_alias_target_allowed(requested, &name, Some(provider))
            || !policy.model_alias_target_allowed(base, model, Some(provider))
            || !policy.group_lists_model(requested)
            || !policy.group_lists_model(&qualified)
            || snapshot.excluded(tenant, provider, &name, policy)
            || overrides.is_inactive(tenant, provider, &name)
            || overrides.is_inactive(tenant, provider, model)
        {
            return Err("provider route forbidden");
        }
        if glm_alias {
            apply_glm_alias(body, base, level);
        } else {
            apply_variant(body, base, level, protocol);
        }
        Ok(Some(base.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn listed(id: &str, levels: Option<Vec<String>>) -> ListedModel {
        let metadata =
            serde_json::from_value(json!({"id":id.split_once('/').map_or(id,|(_,m)|m)})).unwrap();
        let mut row = crate::listed_direct_model(id.to_owned(), metadata, 0);
        row.capabilities = Capabilities::new(BTreeMap::new(), levels);
        row
    }

    #[test]
    fn catalog_effort_never_stacks_mixed_case_synced_tiers() {
        for suffix in ["HIGH", "xHigh", "Medium", "Low"] {
            let id = format!("claude/claude-opus-4-6-{suffix}");
            let mut rows = vec![listed(&id, Some(vec!["low".to_owned()]))];
            append_synced_effort_variants(&mut rows, |_, _, _| true);
            assert_eq!(rows.len(), 1, "{id}");
        }
    }

    #[test]
    fn catalog_effort_variants_match_typescript_oracle() {
        let oracle: Value =
            serde_json::from_str(include_str!("catalog_effort_registry.json")).unwrap();
        let mut rows: Vec<_> = oracle["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|case| {
                let id = case["id"].as_str().unwrap();
                let owner = case["owned_by"].as_str().unwrap();
                let mut row = listed(id, discover(case).or_else(|| claude_levels(owner, id)));
                row.owned_by = owner.to_owned();
                row.name = case["name"].as_str().map(str::to_owned);
                row
            })
            .collect();
        let base_count = rows.len();
        append_synced_effort_variants(&mut rows, |_, _, _| true);
        let expected = oracle["expected"].as_array().unwrap();
        assert_eq!(rows.len() - base_count, expected.len());
        for want in expected {
            let row = rows[base_count..]
                .iter()
                .find(|row| want["id"] == row.id)
                .unwrap_or_else(|| panic!("missing {want}"));
            assert_eq!(json!(row.name), want["name"]);
            assert_eq!(json!(row.root), want["root"]);
            assert_eq!(json!(row.owned_by), want["owned_by"]);
        }
        let mut scoped = rows[..base_count].to_vec();
        append_synced_effort_variants(&mut scoped, |_, _, _| false);
        assert_eq!(scoped.len(), base_count);
    }

    #[test]
    fn catalog_effort_priority_never_rewrites_native_gemini_or_media_models() {
        let mut rows = vec![
            listed("vendor/reasoner", Some(vec!["high".into()])),
            listed("native/reasoner-high", None),
        ];
        append_synced_effort_variants(&mut rows, |_, _, _| true);
        assert_eq!(rows.len(), 3);
        for protocol in [
            ProviderProtocol::Gemini,
            ProviderProtocol::OpenAiImages,
            ProviderProtocol::OpenAiImageEdits,
            ProviderProtocol::OpenAiSpeech,
        ] {
            let mut candidates = rows.clone();
            retain_priority_models(&mut candidates, protocol);
            assert_eq!(candidates.len(), 2);
            assert_eq!(candidates[0].id, "vendor/reasoner");
            assert_eq!(candidates[1].id, "native/reasoner-high");
        }
        for protocol in [
            ProviderProtocol::OpenAi,
            ProviderProtocol::OpenAiResponses,
            ProviderProtocol::Anthropic,
        ] {
            let mut candidates = rows.clone();
            retain_priority_models(&mut candidates, protocol);
            assert_eq!(candidates.len(), 3);
            assert_eq!(candidates[2].id, "vendor/reasoner-high");
        }
    }

    #[test]
    fn catalog_effort_priority_keeps_literal_and_generated_ids_separate() {
        let mut rows = vec![
            listed("vendor/reasoner", Some(vec!["high".into()])),
            listed("native/reasoner-high", None),
        ];
        append_synced_effort_variants(&mut rows, |_, _, _| true);
        let target = |provider: &str| crate::bare_models::Target {
            provider: provider.to_owned(),
            id: format!("{provider}/reasoner-high"),
        };
        let mut synthesized = vec![target("vendor"), target("native")];
        assert_eq!(
            priority_targets(&rows, &mut synthesized),
            Some(("vendor/reasoner".to_owned(), "high".to_owned()))
        );
        assert_eq!(synthesized.len(), 1);
        assert_eq!(synthesized[0].id, "vendor/reasoner");
        let mut literal = vec![target("native"), target("vendor")];
        assert_eq!(priority_targets(&rows, &mut literal), None);
        assert_eq!(literal.len(), 1);
        assert_eq!(literal[0].id, "native/reasoner-high");
    }

    #[test]
    fn catalog_effort_only_registered_aliases_collapse_with_their_visible_base() {
        let mut rows = [
            "codex/gpt-6-astra",
            "codex/gpt-6-astra-ultra",
            "glm/glm-5.3",
            "glm/glm-5.3-high",
            "glm/glm-5.2",
            "glm/glm-5.2-high",
            "cursor/claude-fable-5",
            "cursor/claude-fable-5-high",
            "openrouter/vendor/model",
            "openrouter/vendor/model-high",
            "codex/gpt-6-sol-high",
        ]
        .map(|id| listed(id, None))
        .to_vec();
        hide_registered_effort_aliases(&mut rows);
        assert_eq!(
            rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            [
                "codex/gpt-6-astra",
                "glm/glm-5.3",
                "glm/glm-5.2",
                "glm/glm-5.2-high",
                "cursor/claude-fable-5",
                "cursor/claude-fable-5-high",
                "openrouter/vendor/model",
                "openrouter/vendor/model-high",
                "codex/gpt-6-sol-high"
            ]
        );
    }

    #[test]
    fn catalog_effort_inventory_precedence_and_conservative_intersection() {
        assert_eq!(
            discover(
                &json!({"supportedThinkingEfforts":["medium"],"reasoning":{"supported_efforts":["low"]}})
            ),
            Some(vec!["medium".into()])
        );
        assert_eq!(
            discover(&json!({"reasoning":{"supported_efforts":["low","extra","xhigh"]}})),
            Some(vec!["low".into(), "xhigh".into()])
        );
        assert_eq!(
            discover(&json!({"metadata":{"reasoning":{"supported_efforts":["ultra"]}}})),
            Some(vec!["ultra".into()])
        );
        assert_eq!(
            discover(&json!({"vendors":{
            "a":{"capabilities":{"reasoning":{"effort_values":["high"]}}},
            "b":{"capabilities":{"reasoning":{"effort_values":["low"]}}}
        },"capabilities":{"effort_tiers":["low","high"]}})),
            Some(vec![])
        );
        assert_eq!(
            discover(&json!({"thinking":{"levels":[{"effort":"extra"},"bad/route","low",null]}})),
            Some(vec!["xhigh".into(), "low".into()])
        );
        let both = Some(vec!["high".into(), "low".into()]);
        let low = Some(vec!["low".into()]);
        assert_eq!(combo_tiers(vec![both.clone(), low.clone()]), low);
        assert_eq!(combo_tiers(vec![both, None]), None);
        assert_eq!(
            combo_tiers(vec![low, Some(vec!["max".into()])]),
            Some(vec![])
        );
        let observed = serde_json::from_value::<DiscoveredModel>(
            json!({"id":"m","supported_thinking_efforts":["high"]}),
        )
        .unwrap();
        let learned = Some(vec!["medium".into()]);
        assert_eq!(
            effective("glm", "m", None, None, Some(&observed), learned.clone()),
            None
        );
        assert_eq!(
            effective(
                "private",
                "m",
                None,
                Some(&["low".into()]),
                Some(&observed),
                learned.clone()
            ),
            Some(vec!["low".into()])
        );
        assert_eq!(
            effective("kimi-coding", "k3", None, None, Some(&observed), None),
            Some(vec!["high".into()])
        );
        assert_eq!(
            effective("private", "m", None, None, Some(&observed), None),
            Some(vec!["high".into()])
        );
        assert_eq!(
            effective("private", "m", None, None, Some(&observed), learned.clone()),
            learned
        );
    }

    #[test]
    fn catalog_effort_glm_alias_forces_its_tier_but_claude_preserves_client_effort() {
        let original = json!({
            "reasoning_effort":"low",
            "thinking":{"type":"disabled","budget_tokens":2048}
        });
        let mut glm = original.clone();
        apply_glm_alias(&mut glm, "glm/glm-5.3", "high");
        assert_eq!(
            glm,
            json!({
                "model":"glm/glm-5.3",
                "reasoning_effort":"high",
                "thinking":{"type":"enabled","budget_tokens":2048}
            })
        );
        let mut claude = original.clone();
        apply_variant(
            &mut claude,
            "claude/claude-opus-4-6",
            "high",
            ProviderProtocol::OpenAi,
        );
        assert_eq!(claude["reasoning_effort"], original["reasoning_effort"]);
        assert_eq!(claude["thinking"], original["thinking"]);
    }

    #[test]
    fn catalog_effort_uses_the_client_shape_and_preserves_explicit_intent() {
        for mut body in [
            json!({"reasoning_effort":"low"}),
            json!({"reasoning":{"effort":"low"}}),
            json!({"output_config":{"effort":"low"}}),
        ] {
            let mut expected = body.clone();
            expected["model"] = json!("base");
            apply_variant(&mut body, "base", "high", ProviderProtocol::OpenAi);
            assert_eq!(body, expected);
        }
        let mut responses = json!({"reasoning":{"summary":"auto"}});
        apply_variant(
            &mut responses,
            "base",
            "high",
            ProviderProtocol::OpenAiResponses,
        );
        assert_eq!(
            responses,
            json!({"model":"base","reasoning":{"effort":"high","summary":"auto"}})
        );
        let mut native = json!({"thinking":{"type":"adaptive"}});
        apply_variant(&mut native, "base", "high", ProviderProtocol::Anthropic);
        assert_eq!(
            native,
            json!({"model":"base","thinking":{"type":"adaptive"}})
        );
    }
}
