//! Operator curation before effort, CC and no-think aliases are projected.
//! Catalog visibility never grants access to a provider or changes billing.
use crate::{catalog::ModelMetadata, model_permissions};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Visibility {
    pub(crate) hide_paid: bool,
    pub(crate) hide_auto: bool,
    pub(crate) blocked: Arc<HashSet<String>>,
}

pub(crate) const HIDE_PAID: &str = "hide_paid_models";
pub(crate) const HIDE_AUTO: &str = "hide_auto_combos";
pub(crate) const BLOCKED: &str = "blocked_providers";

pub(crate) fn validate_blocked(value: Value) -> Result<Value, &'static str> {
    let invalid = "invalid blocked provider list";
    let rows = value.as_array().ok_or(invalid)?;
    if rows.len() > 10_000 {
        return Err(invalid);
    }
    let mut providers = Vec::with_capacity(rows.len());
    for row in rows {
        let key = row.as_str().ok_or(invalid)?;
        if key.is_empty()
            || key.len() > 256
            || key.trim() != key
            || key.chars().any(char::is_control)
        {
            return Err(invalid);
        }
        providers.push(key.to_owned());
    }
    providers.sort_unstable();
    providers.dedup();
    Ok(Value::Array(
        providers.into_iter().map(Value::String).collect(),
    ))
}

/// Some defaults are null in older snapshots. Invalid active settings
/// must be refused by both standalone settings and key migrations.
pub(crate) fn legacy(key: &str, raw: &str) -> Result<Option<(&'static str, Value)>, &'static str> {
    let native = match key {
        "hidePaidModels" => HIDE_PAID,
        "hideAutoCombos" => HIDE_AUTO,
        "blockedProviders" => BLOCKED,
        _ => return Ok(None),
    };
    let value: Value = serde_json::from_str(raw).map_err(|_| "invalid legacy model visibility")?;
    if value.is_null() {
        return Ok(None);
    }
    let value = crate::global_settings::validate(native, value)?;
    if value == false || value.as_array().is_some_and(Vec::is_empty) {
        Ok(None)
    } else {
        Ok(Some((native, value)))
    }
}

fn price(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|v| v.is_finite())
}

pub(crate) fn validate_pricing(value: &Value) -> Result<(), &'static str> {
    fn valid(v: &Value, depth: usize) -> bool {
        if depth > 4 {
            return false;
        }
        match v {
            Value::Object(o) => o.iter().all(|(k, v)| {
                !k.is_empty()
                    && k.len() <= 100
                    && !k.chars().any(char::is_control)
                    && valid(v, depth + 1)
            }),
            Value::Array(a) => a.iter().all(|v| valid(v, depth + 1)),
            Value::Null | Value::Bool(_) => true,
            _ => price(v).is_some_and(|p| p >= 0.0),
        }
    }
    (value.is_object() && value.to_string().len() <= 8192 && valid(value, 0))
        .then_some(())
        .ok_or("invalid model catalog pricing")
}

fn positive(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(positive),
        Value::Object(o) => o.iter().any(|(k, v)| {
            !matches!(
                k.as_str(),
                "discount" | "multiplier" | "coefficient" | "prompt_tokens_threshold" | "threshold"
            ) && positive(v)
        }),
        _ => price(v).is_some_and(|p| p > 0.0),
    }
}

// catalogPaidFilter.ts passes only id, pricing and isFree (never tags).
pub(crate) fn free_evidence(id: &str, flag: Option<bool>, pricing: Option<&Value>) -> bool {
    if let Some(free) = flag {
        return free;
    }
    if let Some(free) = pricing.and_then(|p| {
        ["isFree", "is_free", "free"]
            .iter()
            .find_map(|key| p.get(*key)?.as_bool())
    }) {
        return free;
    }
    if id.ends_with(":free") {
        return true;
    }
    let Some(p) = pricing else { return false };
    let zero = |a: &str, b: &str| {
        p.get(a)
            .and_then(price)
            .or_else(|| p.get(b).and_then(price))
            == Some(0.0)
    };
    !positive(p) && zero("prompt", "input") && zero("completion", "output")
}

// Only the pinned freeModelCatalog.data.ts projection. Radar's remote
// overlay is informational and must never influence this predicate.
static FREE: LazyLock<HashMap<String, HashSet<String>>> = LazyLock::new(|| {
    let baseline: Value = serde_json::from_str(include_str!("mcp_radar_baseline.json"))
        .expect("bundled free catalog");
    let mut index = HashMap::<String, HashSet<String>>::new();
    for entry in baseline["entries"].as_array().expect("catalog entries") {
        if !matches!(
            entry["freeType"].as_str(),
            Some(
                "recurring-daily"
                    | "recurring-monthly"
                    | "recurring-credit"
                    | "recurring-uncapped"
                    | "one-time-initial"
                    | "keyless"
            )
        ) {
            continue;
        }
        if let (Some(provider), Some(model)) =
            (entry["provider"].as_str(), entry["modelId"].as_str())
        {
            index
                .entry(provider.to_owned())
                .or_default()
                .insert(model.to_owned());
        }
    }
    index
});

impl Visibility {
    pub(crate) fn provider_blocked(&self, provider: &str) -> bool {
        if self.blocked.is_empty() {
            return false;
        }
        self.blocked.contains(provider)
            || provider
                .strip_suffix("-search")
                .is_some_and(|base| self.blocked.contains(base))
            || model_permissions::legacy_provider_spellings(provider)
                .is_some_and(|ids| ids.iter().any(|id| self.blocked.contains(id)))
    }

    pub(crate) fn visible(
        &self,
        provider: &str,
        id: &str,
        metadata: Option<&ModelMetadata>,
    ) -> bool {
        if self.provider_blocked(provider) {
            return false;
        }
        if !self.hide_paid {
            return true;
        }
        // A custom model may be explicitly marked free by its operator.
        let flag = metadata.and_then(|m| m.is_free);
        if flag == Some(true) {
            return true;
        }
        let canonical = model_permissions::legacy_provider_id(provider).unwrap_or(provider);
        [provider, canonical].iter().any(|key| {
            FREE.get(*key).is_some_and(|models| {
                models.contains(id)
                    || free_evidence(id, flag, metadata.and_then(|m| m.pricing.as_ref()))
            })
        })
    }

    pub(crate) fn combo_visible(&self, id: &str) -> bool {
        !self.hide_auto || !(id == "auto" || id.starts_with("auto/"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_visibility_typescript_prices() {
        let fixture: Value =
            serde_json::from_str(include_str!("catalog_feature_flags_oracle.json")).unwrap();
        for case in fixture["pricingCases"].as_array().unwrap() {
            let m = &case["entry"];
            assert_eq!(
                free_evidence(
                    m["id"].as_str().unwrap(),
                    m["isFree"].as_bool(),
                    m.get("pricing")
                ),
                case["free"].as_bool().unwrap(),
                "{m}"
            );
        }
    }

    #[test]
    fn catalog_visibility_operator_and_shipped_evidence() {
        let mut settings = Visibility {
            hide_paid: true,
            hide_auto: true,
            ..Default::default()
        };
        assert!(!settings.combo_visible("auto"));
        assert!(!settings.combo_visible("auto/chat"));
        assert!(settings.combo_visible("automate"));
        assert!(settings.visible("openrouter", "liquid/lfm-2.5-2.6b:free", None));
        assert!(settings.visible("openrouter", "auto", None));
        assert!(!settings.visible("openrouter", "unknown", None));
        assert!(!settings.visible("unknown", "m:free", None));
        let mut model: ModelMetadata =
            serde_json::from_value(json!({"id":"m","pricing":{"prompt":"0","completion":"0"}}))
                .unwrap();
        assert!(settings.visible("openrouter", "m", Some(&model)));
        assert!(!settings.visible("unknown", "m", Some(&model)));
        model.is_free = Some(true);
        assert!(settings.visible("unknown", "m", Some(&model)));
        settings.blocked = Arc::new(HashSet::from(["cc".into(), "unknown".into()]));
        assert!(!settings.visible("unknown", "m", Some(&model)));
        assert!(settings.provider_blocked("claude"));
        assert!(settings.provider_blocked("unknown-search"));
        assert!(validate_pricing(&json!({"input":"bad"})).is_err());
    }

    #[test]
    fn catalog_visibility_import_defaults_and_validation() {
        assert!(legacy("hidePaidModels", "false").unwrap().is_none());
        assert!(legacy("hideAutoCombos", "1").is_err());
        assert!(legacy("blockedProviders", "[1]").is_err());
        let stored = [
            ("hidePaidModels", "true"),
            ("hideAutoCombos", "true"),
            ("blockedProviders", r#"["a","a"]"#),
        ]
        .into_iter()
        .map(|(key, raw)| {
            let (k, v) = legacy(key, raw).unwrap().unwrap();
            (k.to_owned(), v)
        })
        .collect();
        let snapshot = crate::global_settings::snapshot(&stored).unwrap();
        let settings = snapshot.catalog_visibility;
        assert!(settings.hide_paid && settings.hide_auto);
        assert_eq!(settings.blocked.len(), 1);
        assert!(settings.provider_blocked("a"));
    }
}
