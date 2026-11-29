//! Bare model names and provider priority: the pure half of "non-transparent"
//! model visibility, ported from the legacy `src/lib/routing/bareModels.ts`.
//!
//! In transparent mode the catalog lists `provider/model` and the client
//! chooses the provider. When it is off, the catalog lists each model once
//! under its bare name, and a request for that name is routed to the provider
//! that ranks first in the priority order (falling through to the next on
//! failure).
//!
//! Manufacturer namespaces remain part of model identity. Legacy short names
//! remain valid only when they identify one family in the authorized catalog.
//! Routing hops are transport, not identity.
//!
//! Catalog entries are the JSON objects of `/v1/models`. Pinned to
//! `routing_policy_oracle.json`, generated from the legacy module.

use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(crate) const ROUTER_OWNER: &str = "red-router";
const ROUTER_PREFIXES: [&str; 3] = ["red", "red-router", "redrouter"];
const GATEWAY_PREFIXES: [&str; 1] = ["openrouter"];
const PROVIDER_ONLY_FIELDS: [&str; 5] =
    ["provider", "provider_id", "providerId", "parent", "route"];

/// Where a request may go: the full transparent id to dispatch to
/// (`provider/model`) and the provider it ranks under.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Target {
    pub(crate) id: String,
    pub(crate) provider: String,
}

/// Which priority models a lookup considers: chat models, or the `systemone`
/// decision models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Chat,
    Decision,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Decision => "decision",
        }
    }
}

fn js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(js_whitespace)
}

fn is_router(part: &str) -> bool {
    ROUTER_PREFIXES.contains(&part.to_lowercase().as_str())
}

fn is_gateway(part: &str) -> bool {
    GATEWAY_PREFIXES.contains(&part.to_lowercase().as_str())
}

/// Drop leading router hops, then one gateway hop, keeping at least one part.
fn strip_hops(value: &str) -> String {
    let parts: Vec<&str> = value.split('/').collect();
    let mut start = 0;
    while parts.len() - start > 1 && is_router(parts[start]) {
        start += 1;
    }
    if parts.len() - start > 1 && is_gateway(parts[start]) {
        start += 1;
    }
    parts[start..].join("/")
}

/// Legacy `stripNamespace`: remove router and gateway transport hops,
/// preserving manufacturer namespaces.
pub(crate) fn strip_namespace(id: &str) -> String {
    strip_hops(js_trim(id))
}

/// Legacy `bareKey`.
pub(crate) fn bare_key(id: &str) -> String {
    strip_namespace(id).to_lowercase()
}

fn leaf(id: &str) -> &str {
    id.rfind('/').map_or(id, |index| &id[index + 1..])
}

fn text<'a>(entry: &'a Value, field: &str) -> &'a str {
    entry.get(field).and_then(Value::as_str).unwrap_or("")
}

/// Legacy `modelIdentity`: the provider's model id. Only federated roots
/// still contain transport providers.
pub(crate) fn model_identity(entry: &Value) -> String {
    let explicit = text(entry, "model_identity");
    if !explicit.is_empty() {
        return js_trim(explicit).to_owned();
    }
    let root = text(entry, "root");
    let mut source = if root.is_empty() {
        text(entry, "id")
            .split('/')
            .skip(1)
            .collect::<Vec<_>>()
            .join("/")
    } else {
        root.to_owned()
    };
    if is_router(text(entry, "owned_by")) {
        source = strip_hops(&source);
    }
    js_trim(&source).to_owned()
}

fn is_systemone(entry: &Value) -> bool {
    entry.get("type").and_then(Value::as_str) == Some("systemone")
}

fn kind_of(entry: &Value) -> Kind {
    if is_systemone(entry) {
        Kind::Decision
    } else {
        Kind::Chat
    }
}

fn owned_by_combo(entry: &Value) -> bool {
    entry.get("owned_by").and_then(Value::as_str) == Some("combo")
}

/// Legacy `isChatProviderModel`: a chat model served by a provider (not a
/// combo, not another modality).
pub(crate) fn is_chat_provider_model(entry: &Value) -> bool {
    let id = text(entry, "id");
    if id.is_empty() || !id.contains('/') || owned_by_combo(entry) {
        return false;
    }
    match entry.get("type") {
        None => true,
        Some(kind) => kind.as_str() == Some("chat"),
    }
}

/// Legacy `isDecisionProviderModel`.
pub(crate) fn is_decision_provider_model(entry: &Value) -> bool {
    text(entry, "id").contains('/') && !owned_by_combo(entry) && is_systemone(entry)
}

fn is_priority_model(entry: &Value) -> bool {
    is_chat_provider_model(entry) || is_decision_provider_model(entry)
}

/// Legacy `providerKeys`: the provider ids an entry can be ranked under, its
/// owner and its id prefix.
pub(crate) fn provider_keys(entry: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    let owner = text(entry, "owned_by");
    if !owner.is_empty() {
        keys.push(owner.to_owned());
    }
    let id = text(entry, "id");
    if let Some(slash) = id.find('/').filter(|slash| *slash > 0) {
        keys.push(id[..slash].to_owned());
    }
    keys
}

/// An insertion-ordered set of family members.
type Families = HashMap<String, Vec<String>>;

fn add_member(families: &mut Families, key: String, id: &str) {
    let members = families.entry(key).or_default();
    if !members.iter().any(|member| member == id) {
        members.push(id.to_owned());
    }
}

fn family_key(kind: Kind, id: &str) -> String {
    format!("{}:{}", kind.label(), leaf(id))
}

/// Legacy `identityIndex`: each priority model's lowercased identity (direct
/// unqualified models resolve to a manufacturer id only when the owner
/// agrees), and the identities of each `kind:leaf` family.
fn identity_index(
    models: &[Value],
    canonical: &dyn Fn(&str) -> String,
) -> (Vec<Option<String>>, Families) {
    let mut qualified = Families::new();
    for entry in models.iter().filter(|entry| is_priority_model(entry)) {
        let id = model_identity(entry).to_lowercase();
        if id.contains('/') {
            add_member(&mut qualified, family_key(kind_of(entry), &id), &id);
        }
    }
    let mut identities = vec![None; models.len()];
    let mut families = Families::new();
    for (index, entry) in models.iter().enumerate() {
        if !is_priority_model(entry) {
            continue;
        }
        let mut id = model_identity(entry).to_lowercase();
        let kind = kind_of(entry);
        if !id.contains('/') {
            let providers = provider_keys(entry);
            let matching: Vec<&String> = qualified
                .get(&format!("{}:{}", kind.label(), id))
                .map(|members| {
                    members
                        .iter()
                        .filter(|candidate| {
                            let owner =
                                canonical(candidate.split('/').next().unwrap_or("")).to_lowercase();
                            providers
                                .iter()
                                .any(|provider| canonical(provider).to_lowercase() == owner)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let [only] = matching.as_slice() {
                id = (*only).clone();
            }
        }
        add_member(&mut families, family_key(kind, &id), &id);
        identities[index] = Some(id);
    }
    (identities, families)
}

/// Legacy `makeRanker`: the index of the first listed provider that matches
/// one of the entry's provider keys; unlisted providers all share the rank
/// after the last listed one.
fn ranker<'a>(
    priority: &'a [String],
    canonical: &'a dyn Fn(&str) -> String,
) -> impl Fn(&Value) -> usize + 'a {
    let mut order = HashMap::new();
    for (index, id) in priority.iter().enumerate() {
        order.entry(canonical(id).to_lowercase()).or_insert(index);
    }
    move |entry| {
        provider_keys(entry)
            .iter()
            .find_map(|key| order.get(&canonical(key).to_lowercase()).copied())
            .unwrap_or(priority.len())
    }
}

fn display_id(entry: &Value, identity: &str, families: &Families) -> String {
    let original = model_identity(entry);
    let single = families
        .get(&family_key(kind_of(entry), identity))
        .is_some_and(|members| members.len() == 1);
    if single {
        leaf(&original).to_owned()
    } else {
        identity.to_owned()
    }
}

/// One row of a collapsed catalog: an entry kept as it is, or the entry
/// chosen for a priority model, listed under its bare id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Collapsed {
    Keep(usize),
    Bare {
        index: usize,
        id: String,
        identity: String,
    },
}

/// The plan of [`collapse_catalog_to_bare`], for a caller whose rows are
/// not JSON values: which entry each output row comes from.
pub(crate) fn collapse_plan(
    models: &[Value],
    priority: &[String],
    canonical: &dyn Fn(&str) -> String,
) -> Vec<Collapsed> {
    let rank = ranker(priority, canonical);
    let (identities, families) = identity_index(models, canonical);
    let priority_key = |index: usize| {
        format!(
            "{}:{}",
            kind_of(&models[index]).label(),
            identities[index].as_deref().unwrap_or("")
        )
    };
    let mut best: HashMap<String, (usize, usize)> = HashMap::new();
    for (index, entry) in models.iter().enumerate() {
        if !is_priority_model(entry) {
            continue;
        }
        let entry_rank = rank(entry);
        let key = priority_key(index);
        match best.get(&key) {
            Some((_, current)) if *current <= entry_rank => {}
            _ => {
                best.insert(key, (index, entry_rank));
            }
        }
    }
    let mut emitted = HashSet::new();
    let mut plan = Vec::with_capacity(models.len());
    for (index, entry) in models.iter().enumerate() {
        if !is_priority_model(entry) {
            plan.push(Collapsed::Keep(index));
            continue;
        }
        let key = priority_key(index);
        if !emitted.insert(key.clone()) {
            continue;
        }
        let chosen = best[&key].0;
        let identity = identities[chosen].clone().unwrap_or_default();
        plan.push(Collapsed::Bare {
            index: chosen,
            id: display_id(&models[chosen], &identity, &families),
            identity,
        });
    }
    plan
}

/// Legacy `collapseCatalogToBare`: the catalog with each chat or decision
/// model listed once under its bare name, taken from the provider that ranks
/// first. Chat and decisions remain separate; combos and other modalities
/// keep their ids.
pub(crate) fn collapse_catalog_to_bare(
    models: &[Value],
    priority: &[String],
    canonical: &dyn Fn(&str) -> String,
) -> Vec<Value> {
    collapse_plan(models, priority, canonical)
        .into_iter()
        .map(|row| match row {
            Collapsed::Keep(index) => models[index].clone(),
            Collapsed::Bare {
                index,
                id,
                identity,
            } => {
                let mut rewritten = models[index].clone();
                if let Some(object) = rewritten.as_object_mut() {
                    object.insert("id".to_owned(), id.clone().into());
                    object.insert("root".to_owned(), id.into());
                    object.insert("model_identity".to_owned(), identity.into());
                    object.insert("owned_by".to_owned(), ROUTER_OWNER.into());
                    for field in PROVIDER_ONLY_FIELDS {
                        object.remove(field);
                    }
                }
                rewritten
            }
        })
        .collect()
}

/// Legacy `orderedTargetsFor`: where a request for `requested` may go, best
/// provider first: every listed model of the kind whose identity matches,
/// ordered by provider priority (ties keep catalog order), one target per
/// full id.
pub(crate) fn ordered_targets_for(
    models: &[Value],
    requested: &str,
    priority: &[String],
    canonical: &dyn Fn(&str) -> String,
    kind: Kind,
) -> Vec<Target> {
    let (identities, families) = identity_index(models, canonical);
    let eligible = |entry: &Value| match kind {
        Kind::Chat => is_chat_provider_model(entry),
        Kind::Decision => is_decision_provider_model(entry),
    };
    let input = js_trim(requested).to_lowercase();
    if input.is_empty() {
        return Vec::new();
    }
    let exact = models
        .iter()
        .position(|entry| eligible(entry) && text(entry, "id").to_lowercase() == input);
    let mut key = exact.and_then(|index| identities[index].clone());
    if key.is_none() {
        let normalized = bare_key(requested);
        let is_root = models.iter().enumerate().any(|(index, entry)| {
            eligible(entry) && identities[index].as_deref() == Some(normalized.as_str())
        });
        if is_root {
            key = Some(normalized);
        } else if !normalized.contains('/') {
            // Only an unqualified legacy id may use the short-name fallback.
            // Unknown namespaces never select another manufacturer's family,
            // and ambiguous names do not pick a provider silently.
            if let Some([only]) = families
                .get(&family_key(kind, &normalized))
                .map(Vec::as_slice)
            {
                key = Some(only.clone());
            }
        }
    }
    let Some(key) = key else {
        return Vec::new();
    };
    // An unqualified name shared by several families must stay ambiguous
    // even when one root is bare.
    if !input.contains('/')
        && families
            .get(&format!("{}:{}", kind.label(), input))
            .is_some_and(|members| members.len() > 1)
    {
        return Vec::new();
    }
    let rank = ranker(priority, canonical);
    let mut matches: Vec<usize> = (0..models.len())
        .filter(|index| {
            eligible(&models[*index]) && identities[*index].as_deref() == Some(key.as_str())
        })
        .collect();
    matches.sort_by_key(|index| rank(&models[*index]));
    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    for index in matches {
        let entry = &models[index];
        let id = text(entry, "id");
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let provider = provider_keys(entry)
            .into_iter()
            .next()
            .unwrap_or_else(|| id[..id.find('/').unwrap_or(0)].to_owned());
        targets.push(Target {
            id: id.to_owned(),
            provider,
        });
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("routing_policy_oracle.json")).unwrap()
    }

    fn strings(value: &Value) -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn namespaces_are_stripped_like_the_legacy_helpers() {
        let oracle = oracle();
        for case in oracle["stringCases"].as_array().unwrap() {
            let value = case["value"].as_str().unwrap();
            assert_eq!(strip_namespace(value), case["strip"], "{value:?}");
            assert_eq!(bare_key(value), case["bare"], "{value:?}");
        }
    }

    #[test]
    fn catalogs_collapse_and_route_like_the_legacy_module() {
        let oracle = oracle();
        let aliases = oracle["aliases"].as_object().unwrap().clone();
        let canonical = move |provider: &str| {
            aliases
                .get(provider)
                .and_then(Value::as_str)
                .unwrap_or(provider)
                .to_owned()
        };
        for (number, case) in oracle["catalogCases"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let catalog = case["catalog"].as_array().unwrap();
            for (index, entry) in catalog.iter().enumerate() {
                assert_eq!(
                    model_identity(entry),
                    case["identities"][index],
                    "case {number} entry {index}"
                );
                assert_eq!(
                    Value::from(provider_keys(entry)),
                    case["providerKeys"][index],
                    "case {number} entry {index}"
                );
            }
            for run in case["runs"].as_array().unwrap() {
                let priority = strings(&run["priority"]);
                assert_eq!(
                    Value::from(collapse_catalog_to_bare(catalog, &priority, &canonical)),
                    run["collapsed"],
                    "case {number} priority {priority:?}"
                );
                for target in run["targets"].as_array().unwrap() {
                    let requested = target["requested"].as_str().unwrap();
                    for (kind, expected) in [
                        (Kind::Chat, &target["chat"]),
                        (Kind::Decision, &target["decision"]),
                    ] {
                        assert_eq!(
                            serde_json::to_value(ordered_targets_for(
                                catalog, requested, &priority, &canonical, kind
                            ))
                            .unwrap(),
                            *expected,
                            "case {number} priority {priority:?} {requested:?} {kind:?}"
                        );
                    }
                }
            }
        }
    }
}
