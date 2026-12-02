//! Provider-scoped image generation (legacy
//! `src/app/api/v1/providers/[provider]/images/generations/route.ts`).
//!
//! The path names an image provider of the legacy `imageRegistry.ts` by id
//! or alias (`Unknown image provider` otherwise). The body follows the
//! legacy `v1ImageGenerationSchema` (a trimmed `model` of 1 to 200
//! characters, an optional trimmed non-empty `prompt`, other fields kept), a
//! bare model takes the path's provider as its prefix, and after the client
//! key is checked a model of another provider is refused. The request then
//! runs the ordinary `/v1/images/generations` path (injection guard,
//! key policy, routing to the provider's accounts), so the providers and
//! answers are the ones that route serves; a provider without a native
//! image account answers that route's routing error rather than the legacy
//! `No credentials for image provider`.
use crate::{ProviderProtocol, ProxyState};
use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::Value;

/// Legacy `IMAGE_PROVIDERS` ids with their aliases.
const IMAGE_PROVIDERS: &[(&str, Option<&str>)] = &[
    ("agnes", None),
    ("qwen-cloud-token-plan", Some("qct")),
    ("openai", None),
    ("codex", Some("cx")),
    ("cursor", Some("cu")),
    ("maxai", Some("mx")),
    ("xai", None),
    ("vercel-ai-gateway", Some("vag")),
    ("together", None),
    ("fireworks", None),
    ("antigravity", None),
    ("nebius", None),
    ("hyperbolic", None),
    ("nanobanana", None),
    ("kie", None),
    ("haiper", None),
    ("minimax", None),
    ("leonardo", None),
    ("ideogram", None),
    ("sdwebui", None),
    ("comfyui", None),
    ("openrouter", None),
    ("pollinations", Some("pol")),
    ("fal-ai", None),
    ("stability-ai", None),
    ("black-forest-labs", None),
    ("recraft", None),
    ("topaz", None),
    ("nanogpt", None),
    ("nvidia", None),
    ("sensenova", None),
    ("huggingface", None),
    ("lmarena", Some("lma")),
    ("adobe-firefly", Some("firefly")),
    ("bailian-coding-plan", Some("bcp")),
    ("alibaba", Some("ali")),
    ("qwen-cloud", Some("qwc")),
    ("uc", None),
    ("cloudflare-ai", Some("cf")),
];

/// Legacy `getImageProvider`: by id, then by alias.
fn image_provider(name: &str) -> bool {
    IMAGE_PROVIDERS
        .iter()
        .any(|(id, alias)| *id == name || *alias == Some(name))
}

/// Legacy `errorResponse` for a 400.
fn bad_request(message: &str) -> Response {
    let body = crate::public_error::build_error_body(
        400,
        message,
        None,
        &crate::public_error::Classification::default(),
    );
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

/// JavaScript `String.prototype.trim` whitespace.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|character: char| character.is_whitespace() || character == '\u{feff}')
}

/// Legacy `v1ImageGenerationSchema`: the body with `model` (and `prompt`)
/// trimmed, or none when it does not validate.
fn validated(mut body: Value) -> Option<Value> {
    let object = body.as_object_mut()?;
    let model = js_trim(object.get("model")?.as_str()?).to_owned();
    let length = model.chars().count();
    if length == 0 || length > 200 {
        return None;
    }
    object.insert("model".to_owned(), Value::String(model));
    if let Some(prompt) = object.get("prompt") {
        let prompt = js_trim(prompt.as_str()?).to_owned();
        if prompt.is_empty() {
            return None;
        }
        object.insert("prompt".to_owned(), Value::String(prompt));
    }
    Some(body)
}

/// Legacy `POST /v1/providers/{provider}/images/generations`.
pub(crate) async fn provider_images_generations(
    State(state): State<ProxyState>,
    Path(provider): Path<String>,
    request: Request,
) -> Response {
    if !image_provider(&provider) {
        return bad_request(&format!("Unknown image provider: {provider}"));
    }
    let Some((parts, bytes)) = crate::read_route_body(&state, request).await else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return bad_request("Invalid JSON body");
    };
    let Some(mut body) = validated(body) else {
        return bad_request("Invalid request");
    };
    let mut model = body["model"].as_str().unwrap_or_default().to_owned();
    if !model.contains('/') {
        model = format!("{provider}/{model}");
        body["model"] = Value::String(model.clone());
    }
    let request = Request::from_parts(parts, Body::empty());
    if let Some(refusal) =
        crate::authenticate_before_body(&state, &request, ProviderProtocol::OpenAiImages).await
    {
        return refusal;
    }
    if model.split('/').next() != Some(provider.as_str()) {
        return bad_request(&format!(
            "Model \"{model}\" does not belong to image provider \"{provider}\""
        ));
    }
    if let Some(blocked) = crate::media_injection_guard(&state, &body).await {
        return blocked;
    }
    let (mut parts, _) = request.into_parts();
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    let request = Request::from_parts(parts, Body::from(body.to_string()));
    crate::proxy_request(state, request, ProviderProtocol::OpenAiImages, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn image_providers_resolve_by_id_or_alias() {
        assert!(image_provider("openai"));
        assert!(image_provider("cf"));
        assert!(image_provider("cloudflare-ai"));
        assert!(!image_provider("anthropic"));
        assert!(!image_provider(""));
    }

    #[test]
    fn bodies_follow_the_legacy_schema() {
        assert_eq!(
            validated(json!({"model": " dall-e-3 ", "prompt": " a cat ", "n": 1})),
            Some(json!({"model": "dall-e-3", "prompt": "a cat", "n": 1}))
        );
        assert_eq!(
            validated(json!({"model": "m"})),
            Some(json!({"model": "m"}))
        );
        for invalid in [
            json!({"prompt": "a cat"}),
            json!({"model": "   "}),
            json!({"model": "x".repeat(201)}),
            json!({"model": 5}),
            json!({"model": "m", "prompt": ""}),
            json!({"model": "m", "prompt": null}),
            json!([]),
        ] {
            assert_eq!(validated(invalid.clone()), None, "{invalid}");
        }
    }
}
