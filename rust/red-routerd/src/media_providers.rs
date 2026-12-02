//! Providers whose accounts serve only media generation (the legacy
//! `specialty-media` API-key providers of the video and image registries).
//!
//! Like a web fetch or search account, such an account keeps its API key and
//! its provider's API base in the ordinary provider record with the `auto`
//! protocol. It is never a chat client: provider configuration skips the
//! chat protocol and client checks for it, the single active provider skips
//! it, and the direct pools keep it under its provider name, where a chat
//! request finds no usable protocol. The media routes read the account's key
//! and base themselves.

/// The public API base of a media-only provider (the legacy registry's).
pub(crate) fn default_base_url(provider: &str) -> Option<&'static str> {
    match provider {
        "runwayml" => Some("https://api.dev.runwayml.com/v1"),
        "kie" => Some("https://api.kie.ai"),
        "fal-ai" => Some("https://queue.fal.run"),
        "leonardo" => Some("https://cloud.leonardo.ai/api/rest/v1"),
        "haiper" => Some("https://api.haiper.ai/v1"),
        "segmind" => Some("https://api.segmind.com/v1"),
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
    }
}
