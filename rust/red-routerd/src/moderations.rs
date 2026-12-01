//! Content moderation (legacy `/v1/moderations` route, `handleModeration` and
//! `moderationRegistry`).
//!
//! The route validates the body like `v1ModerationSchema`, resolves the model
//! through the legacy registry (OpenAI and Mistral, a bare registry model id
//! naming its provider) and forwards `{model, input}`, so the request travels
//! the ordinary proxy path to the account's `/moderations` endpoint.

use crate::audio_speech::{js_trim, model_id, truthy, INVALID_REQUEST};
use serde_json::{json, Value};

/// The legacy default moderation model.
const DEFAULT_MODEL: &str = "omni-moderation-latest";

/// Legacy `MODERATION_PROVIDERS`, in registry order, with their models.
const PROVIDERS: [(&str, &[&str]); 2] = [
    (
        "openai",
        &["omni-moderation-latest", "text-moderation-latest"],
    ),
    ("mistral", &["mistral-moderation-latest"]),
];

/// Legacy moderation providers: both serve `/moderations` beside their chat
/// endpoint.
pub(crate) fn serves_moderations(provider: &str) -> bool {
    PROVIDERS.iter().any(|(id, _)| *id == provider)
}

/// Legacy `hasUnsafeModelIdSyntax`.
fn unsafe_model_id(model: &str) -> bool {
    if model.contains(['?', '#', '\\']) {
        return true;
    }
    let lower = model.to_ascii_lowercase();
    if ["%2e", "%2f", "%5c", "%23", "%3f", "%00"]
        .iter()
        .any(|encoded| lower.contains(encoded))
    {
        return true;
    }
    model
        .split('/')
        .any(|segment| segment == "." || segment == "..")
}

/// Legacy `parseModerationModel`: the provider and its model id.
fn parse_model(model: &str) -> Option<(&'static str, &str)> {
    if unsafe_model_id(model) {
        return None;
    }
    for (provider, _) in PROVIDERS {
        if let Some(rest) = model
            .strip_prefix(provider)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            return Some((provider, rest));
        }
    }
    PROVIDERS
        .iter()
        .find(|(_, models)| models.contains(&model))
        .map(|(provider, _)| (*provider, model))
}

/// A refused moderation body: the legacy message (the schema's
/// `Invalid request` or the handler's).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal(pub(crate) String);

/// `v1ModerationSchema`, the handler's `input is required` and the registry
/// lookup, then the body the proxy routes: the provider-qualified model and
/// the input.
pub(crate) fn request_body(body: &Value) -> Result<Vec<u8>, Refusal> {
    let invalid = || Refusal(INVALID_REQUEST.to_owned());
    let object = body.as_object().ok_or_else(invalid)?;
    let model = match object.get("model") {
        None => None,
        Some(value) => Some(model_id(Some(value)).ok_or_else(invalid)?),
    };
    let input = object.get("input").ok_or_else(invalid)?;
    let accepted = match input {
        Value::Null => false,
        Value::String(text) => !js_trim(text).is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    };
    if !accepted {
        return Err(invalid());
    }
    if !truthy(input) {
        return Err(Refusal("input is required".to_owned()));
    }
    let model = model.unwrap_or(DEFAULT_MODEL);
    let (provider, upstream_model) = parse_model(model).ok_or_else(|| {
        Refusal(format!(
            "No moderation provider found for model \"{model}\". Available: openai"
        ))
    })?;
    serde_json::to_vec(&json!({
        "model": format!("{provider}/{upstream_model}"),
        "input": input,
    }))
    .map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moderation_bodies_follow_the_legacy_schema_and_registry() {
        let oracle: Value =
            serde_json::from_str(include_str!("media_endpoints_oracle.json")).unwrap();
        for case in oracle["moderations"].as_array().unwrap() {
            let actual = request_body(&case["body"])
                .map(|bytes| serde_json::from_slice::<Value>(&bytes).unwrap());
            match case["error"].as_str() {
                Some(message) => {
                    assert_eq!(
                        actual.err(),
                        Some(Refusal(message.to_owned())),
                        "{}",
                        case["body"]
                    )
                }
                None => {
                    let actual = actual.unwrap();
                    assert_eq!(
                        actual["model"],
                        json!(format!(
                            "{}/{}",
                            case["provider"].as_str().unwrap(),
                            case["model"].as_str().unwrap()
                        )),
                        "{}",
                        case["body"]
                    );
                    assert_eq!(actual["input"], case["body"]["input"]);
                }
            }
        }
        assert!(serves_moderations("mistral"));
        assert!(!serves_moderations("openrouter"));
    }
}
