//! The legacy `stripModelPrefix` setting (`getModelInfo`,
//! `src/sse/services/model.ts`): when it is on, a `provider/model` request
//! drops its prefix and the rest resolves like a bare model name, through
//! the aliases and then the provider inference, so even a built-in prefix
//! (`openai/gpt-4o`) can land on another provider. A prefix naming a custom
//! compatible connection keeps its request, as do known model ids that
//! contain a slash themselves (legacy `shouldTreatAsExactModelId`).

/// The bare model a prefixed request re-resolves as, or none when the
/// request keeps its prefix. `custom_prefix` says whether a prefix names a
/// custom compatible connection (its prefix or its id).
pub(crate) fn stripped_model(
    requested: &str,
    custom_prefix: impl Fn(&str) -> bool,
) -> Option<&str> {
    let (prefix, model) = requested.split_once('/')?;
    let (prefix, model) = (prefix.trim(), model.trim());
    if prefix.is_empty() || model.is_empty() || exact_model_id(requested, prefix, model) {
        return None;
    }
    (!custom_prefix(prefix)).then_some(model)
}

/// Legacy `shouldTreatAsExactModelId`: a registry model id containing a
/// slash whose first segment is not a provider serving the rest.
fn exact_model_id(requested: &str, prefix: &str, model: &str) -> bool {
    let provider = crate::model_permissions::legacy_provider_id(prefix).unwrap_or(prefix);
    crate::legacy_model_index::is_known_model(requested)
        && !crate::legacy_model_index::static_providers_for_model(model)
            .iter()
            .any(|serving| serving == provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_prefixes_are_dropped() {
        assert_eq!(stripped_model("openai/gpt-4o", |_| false), Some("gpt-4o"));
        assert_eq!(
            stripped_model("anthropic/claude-sonnet-4-5", |_| false),
            Some("claude-sonnet-4-5")
        );
        // Only the first segment is the prefix.
        assert_eq!(
            stripped_model("openrouter/meta/llama", |_| false),
            Some("meta/llama")
        );
    }

    #[test]
    fn custom_compatible_prefixes_keep_the_request() {
        let custom = |prefix: &str| prefix == "team-gw";
        assert_eq!(stripped_model("team-gw/node-model", custom), None);
        assert_eq!(
            stripped_model("openai/node-model", custom),
            Some("node-model")
        );
    }

    #[test]
    fn bare_names_and_exact_registry_ids_are_left_alone() {
        assert_eq!(stripped_model("gpt-4o", |_| false), None);
        assert_eq!(stripped_model("/gpt-4o", |_| false), None);
        assert_eq!(stripped_model("openai/", |_| false), None);
        // A Cloudflare model id carries its own slashes.
        assert_eq!(
            stripped_model("@cf/meta/llama-3.2-3b-instruct", |_| false),
            None
        );
    }
}
