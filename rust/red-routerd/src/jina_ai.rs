//! Jina AI Foundation API accounts (legacy `jina-ai` provider,
//! `src/lib/providers/jina.ts`).
//!
//! One Jina key serves embeddings, rerank, classification and segmentation.
//! The account keeps its API key and its embeddings endpoint
//! (`https://api.jina.ai/v1/embeddings` unless configured) under the
//! `openai-embeddings` protocol, so embeddings travel the ordinary provider
//! route. A rerank request reaches the same account at `/rerank` beside that
//! endpoint (the legacy `rerankRegistry` entry, a Cohere-compatible body);
//! `/v1/classify` and `/v1/segment` read the account's key and endpoint
//! themselves (see `jina_foundation.rs`). The legacy `JINA_AI_API_KEY`
//! environment fallback has no native equivalent: an account is required.

/// The legacy provider id.
pub(crate) const PROVIDER: &str = "jina-ai";
/// The legacy `embeddingRegistry` endpoint, the account's default.
pub(crate) const EMBEDDINGS_URL: &str = "https://api.jina.ai/v1/embeddings";
/// The legacy `JINA_SEGMENT_BASE_URL` route target.
const SEGMENT_URL: &str = "https://segment.jina.ai/";

/// Whether a configured endpoint is an embeddings endpoint, as the account's
/// protocol requires.
pub(crate) fn valid_endpoint(upstream: &str) -> bool {
    reqwest::Url::parse(upstream).is_ok_and(|url| url.path().ends_with("/embeddings"))
}

/// The endpoint beside the account's embeddings endpoint.
fn beside(upstream: &str, name: &str) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(upstream).ok()?;
    let path = format!("{}/{name}", url.path().strip_suffix("/embeddings")?);
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

/// The classification endpoint (legacy `${JINA_FOUNDATION_BASE_URL}/v1/classify`).
pub(crate) fn classify_url(upstream: &str) -> Option<reqwest::Url> {
    beside(upstream, "classify")
}

/// The segmenter endpoint: the legacy `segment.jina.ai` host for an account
/// at the public API, else `/segment` beside a configured endpoint.
pub(crate) fn segment_url(upstream: &str) -> Option<reqwest::Url> {
    if upstream == EMBEDDINGS_URL {
        reqwest::Url::parse(SEGMENT_URL).ok()
    } else {
        beside(upstream, "segment")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jina_endpoints_sit_beside_the_embeddings_endpoint() {
        assert!(valid_endpoint(EMBEDDINGS_URL));
        assert!(!valid_endpoint("https://api.jina.ai/v1/rerank"));
        assert_eq!(
            classify_url(EMBEDDINGS_URL).unwrap().as_str(),
            "https://api.jina.ai/v1/classify"
        );
        assert_eq!(
            segment_url(EMBEDDINGS_URL).unwrap().as_str(),
            "https://segment.jina.ai/"
        );
        assert_eq!(
            segment_url("http://127.0.0.1:9/v1/embeddings")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:9/v1/segment"
        );
        assert_eq!(classify_url("https://api.jina.ai/v1/other"), None);
    }
}
