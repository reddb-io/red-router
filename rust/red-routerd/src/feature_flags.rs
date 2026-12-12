//! Supported legacy feature flags. Store overrides alone: removing one must
//! expose the current environment, even after a restart. The TS definitions
//! supply the dashboard metadata and defaults; the fixture also checks the
//! exceptional precedence of Claude Code discovery.
use super::{ControlPlane, ProxyState};
use crate::global_settings;
use axum::{
    extract::{rejection::JsonRejection, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

pub(crate) const RADAR_ENABLED: &str = "RADAR_ENABLED";
pub(crate) const INCLUDE_NAMES: &str = "MODEL_CATALOG_INCLUDE_NAMES";
pub(crate) const PREFIX_MODE: &str = "MODELS_CATALOG_PREFIX_MODE";
pub(crate) const NO_THINKING: &str = "NO_THINKING_ALIAS_ENABLED";
pub(crate) const HIDE_EFFORT: &str = "OMNIROUTE_DISABLE_THINKING_LEVEL_VARIANTS";
pub(crate) const CC_MIRRORS: &str = "EXPOSE_CC_DISCOVERY_ALIASES";
pub(crate) const KEYS: &[&str] = &[
    RADAR_ENABLED,
    INCLUDE_NAMES,
    PREFIX_MODE,
    NO_THINKING,
    HIDE_EFFORT,
    CC_MIRRORS,
];
pub(crate) type Overrides = BTreeMap<String, String>;

static DEFINITIONS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let mut fixture: Value =
        serde_json::from_str(include_str!("catalog_feature_flags_oracle.json"))
            .expect("legacy feature flag definitions");
    serde_json::from_value(fixture["definitions"].take()).expect("feature flag list")
});

fn definition(key: &str) -> Option<&'static Value> {
    DEFINITIONS.iter().find(|entry| entry["key"] == key)
}

fn valid_value(key: &str, value: &str) -> bool {
    KEYS.contains(&key) && (key != PREFIX_MODE || Prefix::parse(value).is_some())
}

pub(crate) fn validate_map(value: Value, mirrors: bool) -> Result<Value, &'static str> {
    let valid = value.as_object().is_some_and(|entries| {
        entries.iter().all(|(key, raw)| {
            raw.as_str().is_some_and(|value| {
                if mirrors {
                    let addressed = key
                        .strip_prefix("provider:")
                        .is_some_and(|p| !p.is_empty() && !p.contains('/'))
                        || key
                            .strip_prefix("model:")
                            .and_then(|target| target.split_once('/'))
                            .is_some_and(|(p, m)| !p.is_empty() && !m.is_empty());
                    addressed && crate::valid_model_identifier(key) && matches!(value, "on" | "off")
                } else {
                    valid_value(key, value)
                }
            })
        })
    });
    valid
        .then_some(value)
        .ok_or("invalid feature flag settings")
}

fn active(value: &str) -> bool {
    matches!(value, "true" | "1" | "yes")
}

struct Resolved {
    value: String,
    source: &'static str,
}

impl Resolved {
    fn enabled(&self) -> bool {
        active(&self.value)
    }
}

fn resolve(key: &str, db: Option<&str>, env: Option<&str>) -> Resolved {
    // getCcAliasGlobalState: only an explicit env *on* wins; "yes" does
    // not force this gate. The dashboard reports a normalized boolean.
    let (value, source) = if key == CC_MIRRORS {
        if matches!(env, Some("true" | "1")) {
            ("true", "env")
        } else if let Some(value) = db {
            (
                if matches!(value, "true" | "1") {
                    "true"
                } else {
                    "false"
                },
                "db",
            )
        } else {
            ("false", "default")
        }
    } else if let Some(value) = db {
        (value, "db")
    } else if let Some(value) = env.filter(|v| !v.is_empty()) {
        (value, "env")
    } else {
        (
            definition(key)
                .and_then(|d| d["defaultValue"].as_str())
                .unwrap_or("false"),
            "default",
        )
    };
    Resolved {
        value: value.to_owned(),
        source,
    }
}

fn effective(key: &str, flags: &Overrides) -> Resolved {
    resolve(
        key,
        flags.get(key).map(String::as_str),
        std::env::var(key).ok().as_deref(),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prefix {
    Alias,
    Canonical,
    Dual,
}

impl Prefix {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "alias" => Some(Self::Alias),
            "canonical" => Some(Self::Canonical),
            "dual" => Some(Self::Dual),
            _ => None,
        }
    }

    pub(crate) fn requested(query: Option<&str>) -> Option<Self> {
        let (_, value) =
            url::form_urlencoded::parse(query?.as_bytes()).find(|(k, _)| k == "prefix")?;
        Self::parse(&value)
    }
}

/// One snapshot per listing. Never read a setting once per model.
pub(crate) struct CatalogFlags {
    pub(crate) visibility: crate::catalog_visibility::Visibility,
    pub(crate) names: bool,
    pub(crate) prefix: Prefix,
    pub(crate) hide_effort: bool,
    pub(crate) no_thinking: bool,
    pub(crate) hide_no_think: bool,
    cc: bool,
    cc_overrides: Arc<Overrides>,
}

impl CatalogFlags {
    pub(crate) fn read(settings: &global_settings::Snapshot) -> Self {
        let flags = &settings.feature_flags;
        Self {
            names: effective(INCLUDE_NAMES, flags).enabled(),
            visibility: settings.catalog_visibility.clone(),
            prefix: Prefix::parse(&effective(PREFIX_MODE, flags).value).unwrap_or(Prefix::Dual),
            hide_effort: effective(HIDE_EFFORT, flags).enabled(),
            no_thinking: effective(NO_THINKING, flags).enabled(),
            hide_no_think: settings.hide_no_think_variants,
            cc: effective(CC_MIRRORS, flags).enabled(),
            cc_overrides: settings.cc_discovery_aliases.clone(),
        }
    }

    pub(crate) fn has_mirrors(&self) -> bool {
        self.cc || !self.cc_overrides.is_empty()
    }

    pub(crate) fn mirror(&self, provider: &str, model: &str) -> bool {
        if self.cc_overrides.is_empty() {
            return self.cc;
        }
        self.cc_overrides
            .get(&format!("model:{provider}/{model}"))
            .or_else(|| self.cc_overrides.get(&format!("provider:{provider}")))
            .map_or(self.cc, |v| v == "on")
    }
}

impl ControlPlane {
    pub(crate) async fn feature_enabled(&self, key: &str) -> bool {
        KEYS.contains(&key)
            && effective(key, &self.0.global_settings.read().await.feature_flags).enabled()
    }

    pub(crate) async fn catalog_flags(&self) -> CatalogFlags {
        CatalogFlags::read(&*self.0.global_settings.read().await)
    }
}

fn failure(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error":message}))).into_response()
}

pub(super) async fn authorize<'a>(
    state: &'a ProxyState,
    headers: &HeaderMap,
) -> Result<(&'a ControlPlane, String), Response> {
    let Some(control) = state.control_plane.as_ref() else {
        return Err(failure(StatusCode::NOT_FOUND, "Management API is disabled"));
    };
    let Some(actor) = control.authorized_admin_actor(headers).await else {
        return Err(failure(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    Ok((control, actor))
}

pub(crate) async fn get(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = match authorize(&state, &headers).await {
        Ok(admin) => admin,
        Err(error) => return error,
    };
    let settings = control.0.global_settings.read().await;
    let mut active = 0;
    let mut db = 0;
    let mut env = 0;
    let mut flags = Vec::new();
    for definition in DEFINITIONS.iter() {
        let mut entry = definition.clone();
        let key = definition["key"].as_str().expect("flag key");
        let resolved = effective(key, &settings.feature_flags);
        active += usize::from(resolved.enabled());
        db += usize::from(resolved.source == "db");
        env += usize::from(resolved.source == "env");
        entry["source"] = resolved.source.into();
        entry["effectiveValue"] = resolved.value.into();
        flags.push(entry);
    }
    let total = flags.len();
    Json(
        json!({"flags":flags,"summary":{"total":total,"active":active,"inactive":total-active,
        "overriddenByDb":db,"overriddenByEnv":env}}),
    )
    .into_response()
}

pub(crate) async fn put(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let (control, actor) = match authorize(&state, &headers).await {
        Ok(admin) => admin,
        Err(error) => return error,
    };
    let Ok(Json(body)) = body else {
        return failure(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let Some(key) = body["key"].as_str().filter(|s| !s.is_empty()) else {
        return failure(StatusCode::BAD_REQUEST, "Invalid feature flag key");
    };
    let Some(definition) = definition(key) else {
        return failure(
            StatusCode::BAD_REQUEST,
            &format!("Unknown feature flag key: {key}"),
        );
    };
    let value = match body.get("value") {
        Some(Value::String(value)) if valid_value(key, value) => Some(value),
        Some(Value::String(value)) if key == PREFIX_MODE => {
            return failure(
                StatusCode::BAD_REQUEST,
                &format!(
                "Invalid value \"{value}\" for enum flag {key}. Allowed: dual, alias, canonical"
            ),
            )
        }
        Some(_) => return failure(StatusCode::BAD_REQUEST, "Invalid feature flag value"),
        None => None,
    };
    let mut previous = None;
    let mut current = None;
    let saved = control
        .update_global_setting_as(global_settings::FEATURE_FLAGS, &actor, |before| {
            let mut flags = before.cloned().unwrap_or_else(|| json!({}));
            let entries = flags.as_object_mut().ok_or("invalid feature flags")?;
            let env = std::env::var(key).ok();
            previous = Some(resolve(
                key,
                entries.get(key).and_then(Value::as_str),
                env.as_deref(),
            ));
            current = Some(resolve(key, value.map(String::as_str), env.as_deref()));
            if let Some(value) = value {
                entries.insert(key.to_owned(), Value::String(value.clone()));
            } else {
                entries.remove(key);
            }
            Ok(flags)
        })
        .await;
    match (saved, previous, current) {
        (Ok(_), Some(previous), Some(current)) => Json(json!({
            "key":key, "effectiveValue":current.value, "source":current.source,
            "previousValue":previous.value, "previousSource":previous.source,
            "requiresRestart":definition["requiresRestart"]
        }))
        .into_response(),
        _ => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Feature flag storage unavailable",
        ),
    }
}

pub(crate) async fn clear(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, actor) = match authorize(&state, &headers).await {
        Ok(admin) => admin,
        Err(error) => return error,
    };
    let mut count = 0;
    let saved = control
        .update_global_setting_as(global_settings::FEATURE_FLAGS, &actor, |before| {
            count = before
                .and_then(Value::as_object)
                .map_or(0, |entries| entries.len());
            Ok(json!({}))
        })
        .await;
    if saved.is_err() {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Feature flag storage unavailable",
        );
    }
    let plural = if count == 1 { "" } else { "s" };
    Json(
        json!({"cleared":count,"message":format!("Cleared {count} feature flag override{plural}")}),
    )
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_feature_flags_match_the_typescript_precedence_oracle() {
        let fixture: Value =
            serde_json::from_str(include_str!("catalog_feature_flags_oracle.json")).unwrap();
        assert_eq!(DEFINITIONS.len(), KEYS.len());
        for key in KEYS {
            assert!(definition(key).is_some());
        }
        for case in fixture["cases"].as_array().unwrap() {
            let flag = resolve(
                case["key"].as_str().unwrap(),
                case["db"].as_str(),
                case["env"].as_str(),
            );
            assert_eq!(flag.value, case["effectiveValue"], "{case}");
            assert_eq!(flag.source, case["source"], "{case}");
            assert_eq!(flag.enabled(), case["enabled"], "{case}");
        }
    }

    #[test]
    fn catalog_feature_flags_reject_unsupported_overrides() {
        for invalid in [
            json!({"UNKNOWN":"true"}),
            json!({PREFIX_MODE:"invalid"}),
            json!({NO_THINKING:true}),
        ] {
            assert!(validate_map(invalid, false).is_err());
        }
        assert!(validate_map(
            json!({"provider:openai":"on","model:openai/gpt":"off"}),
            true
        )
        .is_ok());
        assert!(validate_map(json!({"provider:openai":"true"}), true).is_err());
    }
}
