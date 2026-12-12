//! Public catalog projections. The private provider-priority view always
//! keeps canonical route ids; a display alias is never a fallback account.
use super::{
    feature_flags::{CatalogFlags, Prefix},
    ClientPolicy, ControlPlane, RouteSnapshot,
};
use crate::{model_permissions, no_thinking_alias::NO_THINKING_PREFIX, ListedModel};
use std::collections::HashSet;

pub(super) fn effort_suffix(id: &str) -> bool {
    id.rsplit_once('-').is_some_and(|(_, tier)| {
        ["low", "medium", "high", "xhigh"]
            .iter()
            .any(|s| tier.eq_ignore_ascii_case(s))
    })
}

fn leaf(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn no_thinking(row: &ListedModel) -> Option<ListedModel> {
    if row.owned_by == "combo"
        || row.id.starts_with(NO_THINKING_PREFIX)
        || row.effort_variant.is_some()
        || effort_suffix(&row.id)
    {
        return None;
    }
    let bare = leaf(&row.id);
    let spec = crate::model_specs::model_spec(bare)?;
    if !spec.no_thinking_alias.unwrap_or_else(|| {
        spec.supports_thinking == Some(true)
            && spec.rejects_thinking_disabled != Some(true)
            && bare.to_ascii_lowercase().contains("claude")
    }) {
        return None;
    }
    let mut variant = row.clone();
    variant.id = format!("{NO_THINKING_PREFIX}{}", row.id);
    variant.root = Some(format!("{NO_THINKING_PREFIX}{bare}"));
    if let Some(name) = variant.name.as_mut().filter(|s| !s.is_empty()) {
        name.push_str(" (no thinking)");
    }
    Some(variant)
}

fn mirror(row: &ListedModel, flags: &CatalogFlags) -> Option<ListedModel> {
    let id = row.id.as_str();
    if id.is_empty()
        || id.starts_with(NO_THINKING_PREFIX)
        || row.effort_variant.is_some()
        || effort_suffix(id)
    {
        return None;
    }
    let combo = row.owned_by == "combo";
    let prefix = id.split('/').next()?;
    if prefix.eq_ignore_ascii_case("claude")
        || prefix.eq_ignore_ascii_case("anthropic")
        || (combo && prefix == "auto")
    {
        return None;
    }
    let (provider, model) = if combo {
        ("combo", id)
    } else {
        id.split_once('/')?
    };
    if !flags.mirror(provider, model) {
        return None;
    }
    let mut variant = row.clone();
    variant.id = format!("claude/{provider}/{model}");
    variant.root = Some(if combo { id } else { leaf(id) }.to_owned());
    let label = row.name.as_deref().filter(|s| !s.is_empty()).unwrap_or(id);
    variant.display_name = Some(format!("{label} (RedRouter)"));
    Some(variant)
}

fn short_id(row: &ListedModel) -> Option<String> {
    if matches!(row.owned_by.as_str(), "combo" | "alias") {
        return None;
    }
    let (prefix, model) = row.id.split_once('/')?;
    let [provider, alias] = model_permissions::legacy_provider_spellings(prefix)?;
    // Do not mint compatibility spellings that dispatch to a different
    // provider, nor replace the prefix of an operator-defined route.
    if provider != prefix
        || provider != &row.owned_by
        || alias == prefix
        || model_permissions::legacy_provider_id(alias) != Some(prefix)
    {
        return None;
    }
    Some(format!("{alias}/{model}"))
}

/// All rows here passed tenant, account, endpoint and model checks already.
/// Check the new public spelling separately; no emitted id may shadow a real
/// route or expose a model omitted by the key's group or block list.
pub(crate) fn project(
    rows: &mut Vec<ListedModel>,
    flags: &CatalogFlags,
    policy: &ClientPolicy,
    claimed: impl Fn(&str) -> bool,
) {
    let mut ids: HashSet<_> = rows.iter().map(|row| row.id.clone()).collect();
    let allowed = |id: &str| {
        crate::valid_model_identifier(id)
            && !policy.model_blocked(id)
            && policy.group_lists_model(id)
            && !claimed(id)
    };
    let mut variants = Vec::new();
    if flags.prefix != Prefix::Canonical {
        rows.retain_mut(|row| {
            let Some(alias) = short_id(row) else {
                return true;
            };
            let root = row
                .id
                .split_once('/')
                .map_or(row.id.as_str(), |(_, root)| root);
            if allowed(&alias)
                && policy.model_alias_target_allowed(&alias, root, Some(&row.owned_by))
                && ids.insert(alias.clone())
            {
                let mut alternate = row.clone();
                alternate.id = alias;
                variants.push(alternate);
            }
            flags.prefix == Prefix::Dual
        });
        rows.append(&mut variants);
    }
    for row in rows.iter() {
        if flags.no_thinking && !flags.hide_no_think {
            if let Some(candidate) = no_thinking(row) {
                if allowed(&candidate.id)
                    && policy.target_allowed(&candidate.id)
                    && ids.insert(candidate.id.clone())
                {
                    variants.push(candidate);
                }
            }
        }
        if flags.has_mirrors() {
            if let Some(candidate) = mirror(row, flags) {
                if allowed(&candidate.id) && ids.insert(candidate.id.clone()) {
                    variants.push(candidate);
                }
            }
        }
    }
    rows.append(&mut variants);
}

/// Legacy stripCcDiscoveryAlias. Discovery only advertises unsuffixed
/// ids, but an explicitly requested effort id still unwraps before the
/// effort selector checks whether the concrete target supports it.
fn strip_cc_discovery_alias(
    requested: &str,
    enabled: bool,
    is_claude: impl FnOnce(&str) -> bool,
    has_combo: impl FnOnce(&str) -> bool,
    known_provider: impl FnOnce(&str) -> bool,
) -> Option<&str> {
    let inner = requested.strip_prefix("claude/")?;
    let (prefix, model) = inner.split_once('/')?;
    if !enabled || prefix.is_empty() || model.is_empty() || is_claude(inner) {
        return None;
    }
    if prefix == "combo" {
        return has_combo(model).then_some(model);
    }
    known_provider(prefix).then_some(inner)
}

/// Only unwrap a known tenant route. Explicit Claude models, combos and
/// custom aliases win. The normal pipeline still authorizes the real target.
impl ControlPlane {
    pub(crate) async fn cc_catalog_target(
        &self,
        policy: &ClientPolicy,
        requested: &str,
    ) -> Result<Option<String>, &'static str> {
        let Some(inner) = requested.strip_prefix("claude/") else {
            return Ok(None);
        };
        let Some((prefix, model)) = inner.split_once('/') else {
            return Ok(None);
        };
        let flags = self.catalog_flags().await;
        let enabled = flags.mirror(prefix, model);
        if !enabled || inner.starts_with(NO_THINKING_PREFIX) {
            return Ok(None);
        }
        let tenant = policy.identity().map_or("red", |i| i.tenant_id.as_ref());
        let routes = self.routes().await?;
        let claimed = |id: &str| {
            routes
                .as_ref()
                .and_then(|r| r.get(id))
                .is_some_and(|r| r.tenant_id.as_ref() == tenant)
        };
        if claimed(requested)
            || self
                .model_aliases_snapshot()
                .await?
                .resolve(tenant, requested)
                .is_some()
            || self
                .provider_model_overrides()
                .await?
                .configured_model(tenant, "claude", inner)
                .is_some()
            || self.model_catalog().await.model("claude", inner)?.is_some()
        {
            return Ok(None);
        }
        let routing = self.0.routes.read().await;
        let pools = match &*routing {
            RouteSnapshot::Legacy(pools) | RouteSnapshot::Current(_, pools) => pools,
            RouteSnapshot::Unavailable => return Err("provider route snapshot unavailable"),
        };
        Ok(strip_cc_discovery_alias(
            requested,
            enabled,
            |inner| {
                pools
                    .get(&(tenant.to_owned(), "claude".to_owned()))
                    .is_some_and(|pool| {
                        pool.iter().any(|account| {
                            account
                                .synced_models
                                .as_ref()
                                .is_some_and(|models| models.models.contains_key(inner))
                        })
                    })
            },
            |combo| {
                combo.starts_with("qtSd/")
                    || routes.as_ref().and_then(|r| r.get(combo)).is_some_and(|r| {
                        r.tenant_id.as_ref() == tenant
                            && r.public_model_alias.is_none()
                            && !r.provider_direct
                            && !r.targets.is_empty()
                    })
            },
            |provider| {
                let canonical = model_permissions::legacy_provider_id(provider).unwrap_or(provider);
                pools.contains_key(&(tenant.to_owned(), canonical.to_owned()))
            },
        )
        .map(str::to_owned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn cc_discovery_strip_matches_the_typescript_oracle() {
        let fixture: Value =
            serde_json::from_str(include_str!("catalog_feature_flags_oracle.json")).unwrap();
        for case in fixture["stripCases"].as_array().unwrap() {
            let id = case["requested"].as_str().unwrap();
            let resolved = strip_cc_discovery_alias(
                id,
                case["enabled"].as_bool().unwrap(),
                |id| matches!(id, "claude-fable-5" | "other/actual"),
                |name| name == "company/plan",
                |provider| provider == "other",
            );
            assert_eq!(resolved.is_some(), case["stripped"], "{case}");
            assert_eq!(resolved.unwrap_or(id), case["model"], "{case}");
        }
    }

    #[test]
    fn catalog_feature_flags_prefix_mode_respects_claims_and_per_request_selection() {
        let clients = crate::policy::ClientPolicies::single("test-catalog-prefix");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            "authorization",
            "Bearer test-catalog-prefix".parse().unwrap(),
        );
        let policy = clients
            .authenticate(&headers, crate::ProviderProtocol::OpenAi)
            .unwrap();
        let mut flags = CatalogFlags::read(&crate::global_settings::Snapshot::default());
        // Independent of this process's environment.
        flags.hide_no_think = true;
        let source = || {
            let metadata = serde_json::from_value(json!({"id":"x"})).unwrap();
            vec![crate::listed_direct_model(
                "codex/x".to_owned(),
                metadata,
                0,
            )]
        };
        for (query, expected) in [
            ("prefix=dual", vec!["codex/x", "cx/x"]),
            ("other=1&prefix=alias", vec!["cx/x"]),
            ("prefix=canonical", vec!["codex/x"]),
        ] {
            flags.prefix = Prefix::requested(Some(query)).unwrap();
            let mut rows = source();
            project(&mut rows, &flags, policy, |id| id.starts_with("claude/"));
            assert_eq!(
                rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                expected
            );
        }
        flags.prefix = Prefix::Dual;
        let mut rows = source();
        project(&mut rows, &flags, policy, |_| true);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "codex/x");
        assert!(Prefix::requested(Some("prefix=custom")).is_none());
    }

    #[test]
    fn catalog_feature_flags_synthetic_rows_match_typescript() {
        let fixture: Value =
            serde_json::from_str(include_str!("catalog_feature_flags_oracle.json")).unwrap();
        let settings = crate::global_settings::snapshot(&std::collections::BTreeMap::from([(
            crate::global_settings::FEATURE_FLAGS.to_owned(),
            json!({"EXPOSE_CC_DISCOVERY_ALIASES":"true"}),
        )]))
        .unwrap();
        let flags = CatalogFlags::read(&settings);
        let mut mirrors = Vec::new();
        let mut suppressed = Vec::new();
        for case in fixture["rows"].as_array().unwrap() {
            let id = case["id"].as_str().unwrap();
            let metadata = serde_json::from_value(json!({"id":leaf(id)})).unwrap();
            let mut row = crate::listed_direct_model(id.to_owned(), metadata, 0);
            row.owned_by = case["owned_by"].as_str().unwrap().to_owned();
            row.name = case["name"].as_str().map(str::to_owned);
            let to_json = |r: ListedModel| {
                let mut value = case.clone();
                value["id"] = json!(r.id);
                value["root"] = json!(r.root);
                if let Some(name) = r.name {
                    value["name"] = json!(name);
                }
                if let Some(name) = r.display_name {
                    value["display_name"] = json!(name);
                }
                value
            };
            if let Some(r) = mirror(&row, &flags) {
                mirrors.push(to_json(r));
            }
            if let Some(r) = no_thinking(&row) {
                suppressed.push(to_json(r));
            }
        }
        assert_eq!(json!(mirrors), fixture["mirrors"]);
        assert_eq!(json!(suppressed), fixture["noThinking"]);
    }
}
