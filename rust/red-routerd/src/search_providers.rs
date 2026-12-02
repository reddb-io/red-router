//! Providers whose accounts serve only web fetch and search (legacy
//! `WEB_FETCH_PROVIDERS` and the search registry).
//!
//! Such an account keeps its API key and its provider's API base in the
//! ordinary provider record with the `auto` protocol. It is never a chat
//! client: provider configuration skips the chat protocol and client checks
//! for it, the single active provider skips it, and the direct pools keep it
//! under its provider name, where a chat request finds no usable protocol.

/// The public API base of a web fetch or search provider.
pub(crate) fn default_base_url(provider: &str) -> Option<&'static str> {
    match provider {
        "firecrawl" => Some("https://api.firecrawl.dev"),
        "jina-reader" => Some("https://r.jina.ai"),
        "tavily-search" => Some("https://api.tavily.com"),
        "tinyfish" => Some("https://api.fetch.tinyfish.ai"),
        "anysearch-search" => Some("https://api.anysearch.com"),
        "nimble-search" => Some("https://sdk.nimbleway.com"),
        "exa-search" => Some("https://api.exa.ai"),
        "serper-search" => Some("https://google.serper.dev"),
        "brave-search" => Some("https://api.search.brave.com/res/v1"),
        "searchapi-search" => Some("https://www.searchapi.io/api/v1"),
        "linkup-search" => Some("https://api.linkup.so/v1"),
        "youcom-search" => Some("https://ydc-index.io/v1"),
        _ => None,
    }
}

/// Whether the provider's accounts serve only web fetch or search.
pub(crate) fn is_search_only(provider: &str) -> bool {
    default_base_url(provider).is_some()
}

/// A configured API base: a credential-free HTTP or HTTPS URL with a host and
/// no query or fragment, kept without its trailing slashes (the legacy
/// firecrawl executor's `replace(/\/+$/, "")`).
pub(crate) fn normalize_base_url(raw: &str) -> Result<String, &'static str> {
    let base = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(base).map_err(|_| "invalid provider API base URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || base.chars().any(char::is_control)
    {
        return Err("invalid provider API base URL");
    }
    Ok(base.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_providers_keep_a_clean_api_base() {
        assert!(is_search_only("firecrawl"));
        assert!(!is_search_only("openrouter"));
        assert!(!is_search_only("ollama-cloud"));
        assert_eq!(
            normalize_base_url(" http://127.0.0.1:3002/// ").unwrap(),
            "http://127.0.0.1:3002"
        );
        assert_eq!(
            normalize_base_url("https://fc.internal/api").unwrap(),
            "https://fc.internal/api"
        );
        for refused in [
            "ftp://example.com",
            "https://user:pass@example.com",
            "https://example.com/?key=1",
            "https://example.com/#x",
            "not a url",
        ] {
            assert!(normalize_base_url(refused).is_err(), "{refused}");
        }
    }
}
