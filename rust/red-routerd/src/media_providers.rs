//! Providers whose accounts serve only media generation (the legacy
//! `specialty-media` API-key providers of the video and image registries).
//!
//! Like a web fetch or search account, such an account keeps its API key and
//! its provider's API base in the ordinary provider record with the `auto`
//! protocol. It is never a chat client: provider configuration skips the
//! chat protocol and client checks for it, the single active provider skips
//! it, and the direct pools keep it under its provider name, where a chat
//! request finds no usable protocol. The media routes read the account's key
//! and base themselves. A Kie account also speaks and transcribes through
//! the proxy path ([`proxy_protocol`]), where an attempt runs the legacy
//! `kie-audio` handler.

use serde_json::{Map, Value};

/// The Azure Document Intelligence OCR provider (legacy `ocrRegistry`).
pub(crate) const AZURE_DOCUMENT_INTELLIGENCE: &str = "azure-document-intelligence";

/// The legacy fallback when no Kie callback URL is configured.
const KIE_CALLBACK_FALLBACK: &str = "https://omniroute.local/api/kie/callback";

/// Legacy `isUcDirectVideoCredential`: a UC key of the metered uc-direct API
/// (`uai_...`), the only UC credential the native router holds.
pub(crate) fn uc_direct_key(key: &str) -> bool {
    key.trim().starts_with("uai_")
}

/// The public API base of a media-only provider (the legacy registry's).
pub(crate) fn default_base_url(provider: &str) -> Option<&'static str> {
    match provider {
        "runwayml" => Some("https://api.dev.runwayml.com/v1"),
        "kie" => Some("https://api.kie.ai"),
        "fal-ai" => Some("https://queue.fal.run"),
        "leonardo" => Some("https://cloud.leonardo.ai/api/rest/v1"),
        "haiper" => Some("https://api.haiper.ai/v1"),
        "segmind" => Some("https://api.segmind.com/v1"),
        // Image upscaling (the legacy upscale registry's API roots).
        "stability-ai" => Some("https://api.stability.ai"),
        "topaz" => Some("https://api.topazlabs.com"),
        // UC's metered uc-direct REST API (a `uai_` key); its persona web
        // session has no native credential.
        "uc" => Some("https://api.uncensored.com/api/v1"),
        // Azure Document Intelligence OCR: the account names its resource
        // endpoint (the legacy registry has no base).
        AZURE_DOCUMENT_INTELLIGENCE => Some(""),
        // The local engines (`authType: "none"`): an operator configures the
        // base, reached only when private targets are allowed (a literal
        // loopback address always is).
        "comfyui" => Some("http://localhost:8188"),
        "sdwebui" => Some("http://localhost:7860"),
        _ => None,
    }
}

/// Whether the provider's accounts serve only media generation.
pub(crate) fn is_media_only(provider: &str) -> bool {
    default_base_url(provider).is_some()
}

/// The protocol an account presents to the proxy path: a Kie media account
/// (`auto` at its API base) serves the speech and transcription routes
/// there, every other
/// account keeps its configured protocol.
pub(crate) fn proxy_protocol<'a>(provider: &str, configured: &'a str) -> &'a str {
    if provider == "kie" && configured == "auto" {
        "openai-speech"
    } else {
        configured
    }
}

/// Legacy `callbackUrlFromBaseUrl`: the callback path at a public base.
fn callback_from_base(base: Option<String>) -> Option<String> {
    let base = base?;
    if base.trim().is_empty() {
        return None;
    }
    let mut url = reqwest::Url::parse(&base).ok()?;
    url.set_path("/api/kie/callback");
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

/// Legacy `getConfiguredKieCallbackUrl`.
fn configured_kie_callback() -> String {
    let explicit = ["KIE_CALLBACK_URL", "OMNIROUTE_KIE_CALLBACK_URL"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|value| crate::audio_speech::js_trim(&value).to_owned())
        .find(|value| !value.is_empty());
    if let Some(explicit) = explicit {
        return explicit;
    }
    [
        "OMNIROUTE_PUBLIC_URL",
        "NEXT_PUBLIC_APP_URL",
        "APP_URL",
        "PUBLIC_URL",
    ]
    .into_iter()
    .find_map(|name| callback_from_base(std::env::var(name).ok()))
    .unwrap_or_else(|| KIE_CALLBACK_FALLBACK.to_owned())
}

/// Legacy `getKieCallbackUrl`: the request's `callBackUrl ?? callback_url ??
/// callbackUrl` when it is a non-blank string, otherwise the configured one.
pub(crate) fn kie_callback(body: &Map<String, Value>) -> String {
    let requested = ["callBackUrl", "callback_url", "callbackUrl"]
        .into_iter()
        .filter_map(|key| body.get(key))
        .find(|value| !value.is_null());
    match requested {
        Some(Value::String(url)) if !crate::audio_speech::js_trim(url).is_empty() => url.clone(),
        _ => configured_kie_callback(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_only_providers_are_the_specialty_media_ones() {
        assert!(is_media_only("runwayml"));
        assert_eq!(
            default_base_url("kie"),
            Some("https://api.kie.ai"),
            "the legacy registry base"
        );
        assert!(!is_media_only("novita"));
        assert!(!is_media_only("openai"));
        assert!(!is_media_only("firecrawl"));
        assert_eq!(proxy_protocol("kie", "auto"), "openai-speech");
        assert_eq!(proxy_protocol("runwayml", "auto"), "auto");
        assert_eq!(
            callback_from_base(Some("https://router.example/app?x=1#y".to_owned())).as_deref(),
            Some("https://router.example/api/kie/callback")
        );
        assert_eq!(callback_from_base(Some(" ".to_owned())), None);
    }
}
