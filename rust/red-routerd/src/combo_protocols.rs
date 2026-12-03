//! Which provider protocols one combo may hold, and the protocol each of its
//! attempts speaks.
//!
//! A legacy combo lists steps of any provider format: every attempt
//! translates the client request to its step's format and the answer back
//! (`open-sse/translator`, hub-and-spoke through the OpenAI format). The
//! native attempt path translates per target as well (`target.protocol`), so
//! a combo whose client-facing protocol is `openai` holds any account an
//! OpenAI Chat Completions request can be translated for, and each compiled
//! target carries the translation of its own account.
//!
//! The Chat Completions client has a translator for every conversational
//! account. An Anthropic Messages client reaches the same accounts through the
//! OpenAI chat form: its attempt takes the protocol the chat client would use
//! for the account, and the client translator turns the request into that
//! form and the answer back (`client_translation`); an Anthropic account
//! keeps the untranslated passthrough. An OpenAI Responses client reaches
//! them the same way, and a Responses account keeps its passthrough.
//! `translation` lists the attempt
//! protocols by client protocol, so another client gains its accounts by
//! adding rows there. A combo of any other protocol (the explicit
//! `openai-to-*` families included) keeps to accounts of its one provider
//! protocol.
//!
//! A target whose translator refuses a request is left out of that request
//! (`translation_refusal`), so the combo falls through to the targets that
//! can carry it.
use crate::ProviderProtocol;

/// The provider protocols a conversational combo can hold.
const CONVERSATIONAL: [ProviderProtocol; 5] = [
    ProviderProtocol::OpenAi,
    ProviderProtocol::Anthropic,
    ProviderProtocol::OpenAiResponses,
    ProviderProtocol::Antigravity,
    ProviderProtocol::Gemini,
];

/// The protocols a conversational request arrives in. A combo is compiled
/// for each of them that is not its own (`retargets`).
pub(crate) const CLIENTS: [ProviderProtocol; 5] = [
    ProviderProtocol::OpenAi,
    ProviderProtocol::Anthropic,
    ProviderProtocol::OpenAiResponses,
    ProviderProtocol::Antigravity,
    ProviderProtocol::Gemini,
];

/// The attempt protocol that serves a client of `client` protocol from an
/// account of another `provider` protocol, when the request path has that
/// translation (request, answer and stream).
pub(crate) fn translation(
    client: ProviderProtocol,
    provider: ProviderProtocol,
) -> Option<ProviderProtocol> {
    match (client, provider) {
        (ProviderProtocol::OpenAi, ProviderProtocol::Anthropic) => {
            Some(ProviderProtocol::OpenAiToAnthropic)
        }
        (ProviderProtocol::OpenAi, ProviderProtocol::OpenAiResponses) => {
            Some(ProviderProtocol::OpenAiToResponses)
        }
        (ProviderProtocol::OpenAi, ProviderProtocol::Antigravity) => {
            Some(ProviderProtocol::OpenAiToAntigravity)
        }
        (ProviderProtocol::OpenAi, ProviderProtocol::Gemini) => {
            Some(ProviderProtocol::OpenAiToGemini)
        }
        // A Messages client reaches an account in the OpenAI chat form: the
        // attempt protocol is the chat client's for that account, wrapped by
        // the Messages client translator.
        (ProviderProtocol::Anthropic, ProviderProtocol::OpenAi) => Some(ProviderProtocol::OpenAi),
        (ProviderProtocol::Anthropic, provider) if provider != ProviderProtocol::Anthropic => {
            translation(ProviderProtocol::OpenAi, provider)
        }
        // A Responses client reaches an account in the OpenAI chat form too,
        // wrapped by the Responses client translator.
        (ProviderProtocol::OpenAiResponses, ProviderProtocol::OpenAi) => {
            Some(ProviderProtocol::OpenAi)
        }
        (ProviderProtocol::OpenAiResponses, provider)
            if provider != ProviderProtocol::OpenAiResponses =>
        {
            translation(ProviderProtocol::OpenAi, provider)
        }
        _ => None,
    }
}

/// Whether a route of `protocol` holds conversational accounts, or a client
/// of `protocol` asks for one.
fn conversational(protocol: ProviderProtocol) -> bool {
    CONVERSATIONAL
        .iter()
        .any(|provider| attempt_protocol(protocol, *provider).is_some())
}

/// Whether the accounts of a route compiled for `route` protocol are resolved
/// again for a client of `client` protocol: both are conversational and the
/// route's attempts are not the client's own. A model alias is such a route:
/// it names accounts, whatever protocol it was saved with.
pub(crate) fn retargets(client: ProviderProtocol, route: ProviderProtocol) -> bool {
    // A chat client's attempts on a single-family chat route are its own.
    let chat_family = client == ProviderProtocol::OpenAi
        && CONVERSATIONAL
            .iter()
            .any(|provider| translation(client, *provider) == Some(route));
    client != route && !chat_family && conversational(client) && conversational(route)
}

/// The protocol an attempt on an account of `provider` protocol speaks inside
/// a combo whose client-facing protocol is `combo`; `None` when the combo
/// cannot reach the account. An account the combo protocol serves as it is
/// keeps the combo protocol; any other takes the translation from the combo's
/// client protocol.
pub(crate) fn attempt_protocol(
    combo: ProviderProtocol,
    provider: ProviderProtocol,
) -> Option<ProviderProtocol> {
    if combo.accepts_provider(provider) {
        Some(combo)
    } else {
        translation(combo, provider)
    }
}

/// Whether a combo of `parent` protocol may flatten a nested combo of
/// `nested` protocol: every account the nested combo can hold must be
/// reachable from the parent.
pub(crate) fn accepts_nested(parent: ProviderProtocol, nested: ProviderProtocol) -> bool {
    if parent == nested {
        return true;
    }
    let mut held = CONVERSATIONAL
        .iter()
        .filter(|provider| attempt_protocol(nested, **provider).is_some())
        .peekable();
    held.peek().is_some() && held.all(|provider| attempt_protocol(parent, *provider).is_some())
}

/// `accepts_nested` over the stored protocol names.
pub(crate) fn accepts_nested_named(parent: &str, nested: &str) -> bool {
    parent == nested
        || matches!(
            (ProviderProtocol::parse(parent), ProviderProtocol::parse(nested)),
            (Ok(parent), Ok(nested)) if accepts_nested(parent, nested)
        )
}

/// Whether a target of `attempt` protocol on an account of `provider` type
/// may name `model`. The Google endpoints carry the model in the request
/// path, so a target translated to one keeps to a path-safe name; a Vertex
/// account also names Claude, Mistral and MaaS models (`vertex::route`).
pub(crate) fn valid_target_model(attempt: ProviderProtocol, provider: &str, model: &str) -> bool {
    match attempt {
        ProviderProtocol::Gemini
        | ProviderProtocol::Antigravity
        | ProviderProtocol::OpenAiToAntigravity => crate::valid_gemini_model(model),
        ProviderProtocol::OpenAiToGemini if crate::vertex::is_vertex(Some(provider)) => {
            crate::vertex::valid_model(model, false)
        }
        ProviderProtocol::OpenAiToGemini => crate::valid_gemini_model(model),
        _ => true,
    }
}

/// Why the translator of `target` cannot carry the Chat Completions request
/// `body`, when it refuses it. `antigravity_history_refused` is the request's
/// tool history failing the Antigravity translation, which no Antigravity
/// target can carry.
pub(crate) fn translation_refusal(
    target: &crate::ModelTarget,
    body: &serde_json::Value,
    antigravity_history_refused: bool,
) -> Option<&'static str> {
    match target.protocol {
        ProviderProtocol::OpenAiToAnthropic => {
            // A Kimi account maps the thinking fields the translator refuses.
            let kimi_body = crate::kimi_coding::is_kimi_coding(target.provider_name.as_deref())
                .then(|| {
                    let mut body = body.clone();
                    crate::kimi_coding::take_translated_thinking(
                        &mut body,
                        target.provider_name.as_deref(),
                    );
                    body
                });
            crate::translation::request(kimi_body.as_ref().unwrap_or(body), &target.model)
                .is_err()
                .then_some("Unsupported OpenAI request for Anthropic translation")
        }
        ProviderProtocol::OpenAiToAntigravity if antigravity_history_refused => {
            Some("Unsupported OpenAI tool history for Antigravity translation")
        }
        ProviderProtocol::OpenAiToAntigravity => {
            crate::antigravity_translation::request(body, &target.model, None, None)
                .is_err()
                .then_some("Unsupported OpenAI request for Antigravity translation")
        }
        // The mode the attempt translates in: a historical tool call with
        // no stored signature is sent as context text, never parsed.
        ProviderProtocol::OpenAiToGemini => crate::gemini_translation::request(
            body,
            &target.model,
            crate::gemini_translation::RequestOptions::gemini(false, None),
        )
        .is_err()
        .then_some("Unsupported OpenAI request for Gemini translation"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [ProviderProtocol; 18] = [
        ProviderProtocol::OpenAi,
        ProviderProtocol::OpenAiResponses,
        ProviderProtocol::OpenAiEmbeddings,
        ProviderProtocol::OpenAiImages,
        ProviderProtocol::OpenAiImageEdits,
        ProviderProtocol::AntigravityImages,
        ProviderProtocol::OpenAiTranscriptions,
        ProviderProtocol::OpenAiSpeech,
        ProviderProtocol::OpenAiTranslations,
        ProviderProtocol::OpenAiModerations,
        ProviderProtocol::CohereRerank,
        ProviderProtocol::Anthropic,
        ProviderProtocol::OpenAiToAnthropic,
        ProviderProtocol::OpenAiToResponses,
        ProviderProtocol::OpenAiToAntigravity,
        ProviderProtocol::OpenAiToGemini,
        ProviderProtocol::Gemini,
        ProviderProtocol::Antigravity,
    ];

    #[test]
    fn a_chat_combo_takes_the_translation_of_each_account() {
        let chat = ProviderProtocol::OpenAi;
        for (provider, attempt) in [
            (ProviderProtocol::OpenAi, ProviderProtocol::OpenAi),
            (
                ProviderProtocol::Anthropic,
                ProviderProtocol::OpenAiToAnthropic,
            ),
            (
                ProviderProtocol::OpenAiResponses,
                ProviderProtocol::OpenAiToResponses,
            ),
            (
                ProviderProtocol::Antigravity,
                ProviderProtocol::OpenAiToAntigravity,
            ),
            (ProviderProtocol::Gemini, ProviderProtocol::OpenAiToGemini),
        ] {
            assert!(attempt_protocol(chat, provider) == Some(attempt));
            // The explicit single-family combo reaches the same attempt.
            assert!(attempt_protocol(attempt, provider) == Some(attempt));
        }
        // An account without a chat translation stays out of a chat combo.
        for provider in ALL {
            if !CONVERSATIONAL.contains(&provider) {
                assert!(attempt_protocol(chat, provider).is_none());
            }
        }
    }

    #[test]
    fn every_other_combo_keeps_to_its_one_provider_protocol() {
        for combo in ALL {
            if matches!(
                combo,
                ProviderProtocol::OpenAi
                    | ProviderProtocol::Anthropic
                    | ProviderProtocol::OpenAiResponses
            ) {
                continue;
            }
            for provider in ALL {
                let attempt = attempt_protocol(combo, provider);
                if combo.accepts_provider(provider) {
                    assert!(attempt == Some(combo));
                } else {
                    assert!(attempt.is_none());
                }
            }
        }
        // No translator serves another client protocol from a chat account.
        for combo in [ProviderProtocol::Gemini, ProviderProtocol::Antigravity] {
            assert!(attempt_protocol(combo, ProviderProtocol::OpenAi).is_none());
        }
    }

    #[test]
    fn a_responses_combo_reaches_every_account_in_the_chat_form() {
        let responses = ProviderProtocol::OpenAiResponses;
        for (provider, attempt) in [
            // Its own accounts keep the untranslated passthrough.
            (
                ProviderProtocol::OpenAiResponses,
                ProviderProtocol::OpenAiResponses,
            ),
            (ProviderProtocol::OpenAi, ProviderProtocol::OpenAi),
            (
                ProviderProtocol::Anthropic,
                ProviderProtocol::OpenAiToAnthropic,
            ),
            (
                ProviderProtocol::Antigravity,
                ProviderProtocol::OpenAiToAntigravity,
            ),
            (ProviderProtocol::Gemini, ProviderProtocol::OpenAiToGemini),
        ] {
            assert!(attempt_protocol(responses, provider) == Some(attempt));
        }
        for provider in ALL {
            if !CONVERSATIONAL.contains(&provider) {
                assert!(attempt_protocol(responses, provider).is_none());
            }
        }
        // It flattens a chat and a Messages combo, and they flatten it.
        for other in [ProviderProtocol::OpenAi, ProviderProtocol::Anthropic] {
            assert!(accepts_nested(responses, other));
            assert!(accepts_nested(other, responses));
        }
        assert!(accepts_nested(responses, ProviderProtocol::OpenAiToGemini));
        assert!(!accepts_nested(
            responses,
            ProviderProtocol::OpenAiEmbeddings
        ));
        assert!(accepts_nested_named("openai-responses", "openai"));
        // A model alias saved for the chat client serves it too.
        assert!(retargets(responses, ProviderProtocol::OpenAi));
        assert!(retargets(ProviderProtocol::Anthropic, responses));
    }

    #[test]
    fn a_messages_combo_reaches_every_account_in_the_chat_form() {
        let messages = ProviderProtocol::Anthropic;
        for (provider, attempt) in [
            // Its own accounts keep the untranslated passthrough.
            (ProviderProtocol::Anthropic, ProviderProtocol::Anthropic),
            (ProviderProtocol::OpenAi, ProviderProtocol::OpenAi),
            (
                ProviderProtocol::OpenAiResponses,
                ProviderProtocol::OpenAiToResponses,
            ),
            (
                ProviderProtocol::Antigravity,
                ProviderProtocol::OpenAiToAntigravity,
            ),
            (ProviderProtocol::Gemini, ProviderProtocol::OpenAiToGemini),
        ] {
            assert!(attempt_protocol(messages, provider) == Some(attempt));
        }
        for provider in ALL {
            if !CONVERSATIONAL.contains(&provider) {
                assert!(attempt_protocol(messages, provider).is_none());
            }
        }
        // It flattens a chat combo, and a chat combo flattens it.
        assert!(accepts_nested(messages, ProviderProtocol::OpenAi));
        assert!(accepts_nested(ProviderProtocol::OpenAi, messages));
        assert!(accepts_nested(messages, ProviderProtocol::OpenAiToGemini));
        assert!(!accepts_nested(
            messages,
            ProviderProtocol::OpenAiEmbeddings
        ));
        assert!(accepts_nested_named("anthropic", "openai"));
    }

    #[test]
    fn a_route_is_resolved_again_for_a_client_of_another_protocol() {
        // An alias saved for the chat client, asked by a Messages client, and
        // the other way round.
        assert!(retargets(
            ProviderProtocol::Anthropic,
            ProviderProtocol::OpenAi
        ));
        assert!(retargets(
            ProviderProtocol::OpenAi,
            ProviderProtocol::Anthropic
        ));
        assert!(retargets(
            ProviderProtocol::Anthropic,
            ProviderProtocol::OpenAiToGemini
        ));
        // The route's own client, and a chat client on a single-family route.
        assert!(!retargets(
            ProviderProtocol::OpenAi,
            ProviderProtocol::OpenAi
        ));
        assert!(!retargets(
            ProviderProtocol::OpenAi,
            ProviderProtocol::OpenAiToAnthropic
        ));
        // A media route or client keeps its own resolution.
        assert!(!retargets(
            ProviderProtocol::OpenAiEmbeddings,
            ProviderProtocol::OpenAi
        ));
        assert!(!retargets(
            ProviderProtocol::Anthropic,
            ProviderProtocol::OpenAiSpeech
        ));
    }

    #[test]
    fn a_nested_combo_flattens_where_all_its_accounts_are_reachable() {
        let chat = ProviderProtocol::OpenAi;
        for nested in [
            ProviderProtocol::OpenAi,
            ProviderProtocol::OpenAiToAnthropic,
            ProviderProtocol::OpenAiToResponses,
            ProviderProtocol::OpenAiToAntigravity,
            ProviderProtocol::OpenAiToGemini,
            ProviderProtocol::Anthropic,
            ProviderProtocol::OpenAiResponses,
            ProviderProtocol::Antigravity,
            ProviderProtocol::Gemini,
        ] {
            assert!(accepts_nested(chat, nested));
        }
        assert!(!accepts_nested(chat, ProviderProtocol::OpenAiEmbeddings));
        assert!(!accepts_nested(chat, ProviderProtocol::OpenAiSpeech));
        // A single-family parent cannot take a combo that may hold others.
        assert!(!accepts_nested(ProviderProtocol::OpenAiToAnthropic, chat));
        // A Messages combo may hold accounts of every conversational protocol,
        // so a single-family parent cannot flatten it either.
        assert!(!accepts_nested(
            ProviderProtocol::OpenAiToAnthropic,
            ProviderProtocol::Anthropic
        ));
        assert!(accepts_nested(
            ProviderProtocol::Anthropic,
            ProviderProtocol::OpenAiToAnthropic
        ));
        assert!(!accepts_nested(
            ProviderProtocol::OpenAiToAnthropic,
            ProviderProtocol::OpenAiToGemini
        ));
        // A non-conversational combo nests only under its own protocol.
        assert!(accepts_nested(
            ProviderProtocol::OpenAiEmbeddings,
            ProviderProtocol::OpenAiEmbeddings
        ));
        assert!(!accepts_nested(
            ProviderProtocol::OpenAiEmbeddings,
            ProviderProtocol::CohereRerank
        ));
        assert!(accepts_nested_named("openai", "openai-to-gemini"));
        assert!(accepts_nested_named("openai", "anthropic"));
        assert!(!accepts_nested_named("openai-to-gemini", "openai"));
        assert!(!accepts_nested_named("openai", "unknown"));
    }

    #[test]
    fn google_targets_keep_path_safe_model_names() {
        assert!(valid_target_model(
            ProviderProtocol::OpenAi,
            "openrouter",
            "vendor/model"
        ));
        assert!(valid_target_model(
            ProviderProtocol::OpenAiToAnthropic,
            "anthropic",
            "vendor/model"
        ));
        for (attempt, provider) in [
            (ProviderProtocol::OpenAiToAntigravity, "agy"),
            (ProviderProtocol::OpenAiToGemini, "gemini"),
        ] {
            assert!(valid_target_model(attempt, provider, "gemini-2.5-pro"));
            assert!(!valid_target_model(attempt, provider, "../models/other"));
            assert!(!valid_target_model(attempt, provider, "meta/llama-4"));
        }
        // A Vertex account carries its MaaS models in the body.
        assert!(valid_target_model(
            ProviderProtocol::OpenAiToGemini,
            "vertex",
            "meta/llama-4"
        ));
    }
}
