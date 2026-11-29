//! The effective routing policy of a request, ported from the legacy
//! `src/lib/routing/routingPolicy.ts`: is the model list "transparent"
//! (`provider/model`, the client chooses the provider) and, when it is not, in
//! which order the router tries providers.
//!
//! Who wins: the instance owner has the last word.
//! 1. What the owner pinned for the tenant (its owner values, or the routing
//!    profile bound to the tenant) — always;
//! 2. what the tenant's admin chose — only while the owner has delegated;
//! 3. the instance policy: the profile bound to the instance (with its local
//!    overrides) over the instance settings.
//!
//! Mode and priority resolve independently, so an owner can pin the mode and
//! still let tenants order their providers. Pinned to
//! `routing_policy_oracle.json`, generated from the legacy module.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

const MAX_PROVIDERS: usize = 300;
const MAX_PROVIDER_ID_LENGTH: usize = 100;

/// A named, reusable policy (legacy `routing_profiles`); a null field leaves
/// that setting to whatever it is bound over.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoutingProfile {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) transparent: Option<bool>,
    pub(crate) provider_priority: Option<Vec<String>>,
}

/// A profile attached to the instance or to a tenant (legacy
/// `routing_profile_bindings`). The overrides are only set on the instance
/// binding.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProfileBinding {
    pub(crate) profile_id: String,
    pub(crate) transparent: Option<bool>,
    pub(crate) provider_priority: Option<Vec<String>>,
}

/// A tenant's own policy values (legacy `tenant_routing_policy`): what the
/// owner pinned and what the tenant's admin chose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TenantRoutingRow {
    pub(crate) owner_transparent: Option<bool>,
    pub(crate) owner_priority: Option<Vec<String>>,
    pub(crate) tenant_transparent: Option<bool>,
    pub(crate) tenant_priority: Option<Vec<String>>,
}

/// The instance settings the policy starts from (legacy `transparentModels`,
/// `providerPriority` and `delegateRoutingToTenants`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct InstanceSettings {
    pub(crate) transparent: bool,
    pub(crate) provider_priority: Vec<String>,
    pub(crate) delegated: bool,
}

impl Default for InstanceSettings {
    fn default() -> Self {
        Self {
            transparent: true,
            provider_priority: Vec::new(),
            delegated: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PolicySource {
    Instance,
    Owner,
    Tenant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ProfileOrigin {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Sources {
    pub(crate) transparent: PolicySource,
    pub(crate) provider_priority: PolicySource,
}

/// Which profile a resolved value came from, when it came from one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Origins {
    pub(crate) transparent: Option<ProfileOrigin>,
    pub(crate) provider_priority: Option<ProfileOrigin>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoutingPolicy {
    /// true (default): `provider/model` ids, the client picks the provider.
    pub(crate) transparent: bool,
    /// Provider ids, first = tried first. Providers not listed follow, in
    /// the catalog's own order.
    pub(crate) provider_priority: Vec<String>,
    pub(crate) source: Sources,
    /// Whether tenant admins may currently override the instance policy.
    pub(crate) delegated: bool,
    pub(crate) profiles: Origins,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Defaults {
    pub(crate) transparent: bool,
    pub(crate) provider_priority: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Local {
    pub(crate) transparent: Option<bool>,
    pub(crate) provider_priority: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstanceRoutingPolicy {
    pub(crate) transparent: bool,
    pub(crate) provider_priority: Vec<String>,
    pub(crate) delegated: bool,
    pub(crate) profile_id: Option<String>,
    /// The instance's own values: the profile overrides while a profile is
    /// attached, the settings otherwise.
    pub(crate) local: Local,
    pub(crate) defaults: Defaults,
    pub(crate) profiles: Origins,
}

fn js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn normalize<'a>(items: impl IntoIterator<Item = Option<&'a str>>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items.into_iter().flatten() {
        let id = item.trim_matches(js_whitespace);
        if id.is_empty()
            || id.encode_utf16().count() > MAX_PROVIDER_ID_LENGTH
            || !seen.insert(id.to_lowercase())
        {
            continue;
        }
        out.push(id.to_owned());
        if out.len() >= MAX_PROVIDERS {
            break;
        }
    }
    out
}

/// Legacy `normalizeProviderPriority` of an untrusted value: unique (case
/// insensitive), trimmed, non-empty provider ids in the order given.
pub(crate) fn normalize_provider_priority(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| normalize(items.iter().map(Value::as_str)))
        .unwrap_or_default()
}

/// [`normalize_provider_priority`] of a stored list.
pub(crate) fn normalize_list(items: &[String]) -> Vec<String> {
    normalize(items.iter().map(|item| Some(item.as_str())))
}

fn origin(profile: Option<&RoutingProfile>) -> Option<ProfileOrigin> {
    profile.map(|profile| ProfileOrigin {
        id: profile.id.clone(),
        name: profile.name.clone(),
    })
}

/// Legacy `getInstanceRoutingPolicy`. `profile` is the profile the binding
/// names, `None` when there is no binding or the profile is gone.
pub(crate) fn instance_policy(
    settings: &InstanceSettings,
    binding: Option<&ProfileBinding>,
    profile: Option<&RoutingProfile>,
) -> InstanceRoutingPolicy {
    let profile = binding.and(profile);
    let transparent = binding
        .and_then(|binding| binding.transparent)
        .or_else(|| profile.and_then(|profile| profile.transparent))
        .unwrap_or(settings.transparent);
    let provider_priority = binding
        .and_then(|binding| binding.provider_priority.as_deref())
        .or_else(|| profile.and_then(|profile| profile.provider_priority.as_deref()))
        .map_or_else(
            || normalize_list(&settings.provider_priority),
            normalize_list,
        );
    let local = match (profile, binding) {
        (Some(_), Some(binding)) => Local {
            transparent: binding.transparent,
            provider_priority: binding.provider_priority.clone(),
        },
        _ => Local {
            transparent: Some(settings.transparent),
            provider_priority: Some(normalize_list(&settings.provider_priority)),
        },
    };
    let from_profile = |bound: bool, own: bool| if bound && own { origin(profile) } else { None };
    let profiles = match (profile, binding) {
        (Some(profile), Some(binding)) => Origins {
            transparent: from_profile(binding.transparent.is_none(), profile.transparent.is_some()),
            provider_priority: from_profile(
                binding.provider_priority.is_none(),
                profile.provider_priority.is_some(),
            ),
        },
        _ => Origins::default(),
    };
    InstanceRoutingPolicy {
        transparent,
        provider_priority,
        delegated: settings.delegated,
        profile_id: profile.map(|profile| profile.id.clone()),
        local,
        defaults: Defaults {
            transparent: settings.transparent,
            provider_priority: normalize_list(&settings.provider_priority),
        },
        profiles,
    }
}

/// What a tenant adds to the instance policy: its own row and the profile
/// bound to it (`profile` is `None` without a binding or once it is gone).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TenantPolicy<'a> {
    pub(crate) row: Option<&'a TenantRoutingRow>,
    pub(crate) binding: Option<&'a ProfileBinding>,
    pub(crate) profile: Option<&'a RoutingProfile>,
}

/// Legacy `resolveRoutingPolicy`: the policy for a tenant. The default tenant
/// (and a request with no tenant) passes `None` and follows the instance
/// policy.
pub(crate) fn resolve(
    instance: &InstanceRoutingPolicy,
    tenant: Option<TenantPolicy<'_>>,
) -> RoutingPolicy {
    let mut policy = RoutingPolicy {
        transparent: instance.transparent,
        provider_priority: instance.provider_priority.clone(),
        source: Sources {
            transparent: PolicySource::Instance,
            provider_priority: PolicySource::Instance,
        },
        delegated: instance.delegated,
        profiles: instance.profiles.clone(),
    };
    let Some(tenant) = tenant else {
        return policy;
    };
    let row = tenant.row;
    let profile = tenant.binding.and(tenant.profile);
    let owner_transparent = row
        .and_then(|row| row.owner_transparent)
        .or_else(|| profile.and_then(|profile| profile.transparent));
    let owner_priority = row
        .and_then(|row| row.owner_priority.as_deref())
        .or_else(|| profile.and_then(|profile| profile.provider_priority.as_deref()));

    if let Some(transparent) = owner_transparent {
        policy.transparent = transparent;
        policy.source.transparent = PolicySource::Owner;
        policy.profiles.transparent = if row.is_some_and(|row| row.owner_transparent.is_some()) {
            None
        } else {
            origin(profile)
        };
    } else if let Some(transparent) = row
        .and_then(|row| row.tenant_transparent)
        .filter(|_| instance.delegated)
    {
        policy.transparent = transparent;
        policy.source.transparent = PolicySource::Tenant;
        policy.profiles.transparent = None;
    }

    if let Some(priority) = owner_priority {
        policy.provider_priority = normalize_list(priority);
        policy.source.provider_priority = PolicySource::Owner;
        policy.profiles.provider_priority = if row.is_some_and(|row| row.owner_priority.is_some()) {
            None
        } else {
            origin(profile)
        };
    } else if let Some(priority) = row
        .and_then(|row| row.tenant_priority.as_deref())
        .filter(|_| instance.delegated)
    {
        policy.provider_priority = normalize_list(priority);
        policy.source.provider_priority = PolicySource::Tenant;
        policy.profiles.provider_priority = None;
    }
    policy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("routing_policy_oracle.json")).unwrap()
    }

    fn parse<T: serde::de::DeserializeOwned>(value: &Value) -> Option<T> {
        (!value.is_null()).then(|| serde_json::from_value(value.clone()).unwrap())
    }

    #[test]
    fn provider_priorities_are_normalized_like_the_legacy_helper() {
        let oracle = oracle();
        for case in oracle["normalizeCases"].as_array().unwrap() {
            assert_eq!(
                Value::from(normalize_provider_priority(&case["value"])),
                case["out"],
                "{}",
                case["value"]
            );
        }
    }

    #[test]
    fn policies_resolve_like_the_legacy_module() {
        let oracle = oracle();
        for (number, case) in oracle["policyCases"].as_array().unwrap().iter().enumerate() {
            let settings: InstanceSettings = parse(&case["settings"]).unwrap();
            let profile: Option<RoutingProfile> = parse(&case["profile"]);
            let instance_binding: Option<ProfileBinding> = parse(&case["instanceBinding"]);
            let tenant_binding: Option<ProfileBinding> = parse(&case["tenantBinding"]);
            let row: Option<TenantRoutingRow> = parse(&case["row"]);
            let profile_for = |binding: Option<&ProfileBinding>| {
                binding.and_then(|binding| {
                    profile
                        .as_ref()
                        .filter(|profile| profile.id == binding.profile_id)
                })
            };
            let instance = instance_policy(
                &settings,
                instance_binding.as_ref(),
                profile_for(instance_binding.as_ref()),
            );
            assert_eq!(
                serde_json::to_value(&instance).unwrap(),
                case["instance"],
                "case {number}"
            );
            assert_eq!(
                serde_json::to_value(resolve(&instance, None)).unwrap(),
                case["defaultTenant"],
                "case {number}"
            );
            let tenant = TenantPolicy {
                row: row.as_ref(),
                binding: tenant_binding.as_ref(),
                profile: profile_for(tenant_binding.as_ref()),
            };
            assert_eq!(
                serde_json::to_value(resolve(&instance, Some(tenant))).unwrap(),
                case["tenant"],
                "case {number}"
            );
        }
    }
}
