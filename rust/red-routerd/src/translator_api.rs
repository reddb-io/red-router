//! The protocol translator workbench (legacy `/api/translator/translate`):
//! runs the request path's own translators on a pasted body so an operator
//! can see what a provider receives or what a client gets back. Only the
//! translations the request path implements are offered; anything else is
//! refused rather than approximated.
use super::*;

/// One translation the request path implements.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct TranslatorPair {
    pub(crate) kind: &'static str,
    pub(crate) from: &'static str,
    pub(crate) to: &'static str,
    pub(crate) description: &'static str,
    /// Whether the translation needs a target model.
    pub(crate) needs_model: bool,
}

pub(crate) const TRANSLATOR_PAIRS: &[TranslatorPair] = &[
    TranslatorPair {
        kind: "request",
        from: "openai",
        to: "claude",
        description: "Chat Completions request to the Anthropic Messages request a Claude provider receives",
        needs_model: true,
    },
    TranslatorPair {
        kind: "request",
        from: "openai",
        to: "responses",
        description: "Chat Completions request to the OpenAI Responses request a Responses-only model receives",
        needs_model: false,
    },
    TranslatorPair {
        kind: "request",
        from: "openai",
        to: "antigravity",
        description: "Chat Completions request to the Cloud Code Gemini request an Antigravity account receives",
        needs_model: true,
    },
    TranslatorPair {
        kind: "response",
        from: "claude",
        to: "openai",
        description: "Anthropic Messages response to the Chat Completions response a client receives",
        needs_model: false,
    },
];

/// A `POST /api/admin/translator/translate` body.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslateInput {
    pub kind: String,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub model: Option<String>,
    pub body: serde_json::Value,
}

/// Translate a body with the request path's translator for the pair.
pub(crate) fn translate(input: &TranslateInput) -> Result<serde_json::Value, &'static str> {
    let pair = TRANSLATOR_PAIRS
        .iter()
        .find(|pair| pair.kind == input.kind && pair.from == input.from && pair.to == input.to)
        .ok_or("This translation is not available")?;
    if !input.body.is_object() {
        return Err("The body must be a JSON object");
    }
    let model = input
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .or_else(|| {
            input
                .body
                .get("model")
                .and_then(serde_json::Value::as_str)
                .filter(|model| !model.is_empty())
        });
    if pair.needs_model && model.is_none() {
        return Err("A target model is required for this translation");
    }
    let model = model.unwrap_or_default();
    match (pair.kind, pair.to) {
        ("request", "claude") => crate::translation::request(&input.body, model)
            .map_err(|()| "The Anthropic translator refuses this request (unsupported field or content)"),
        ("request", "responses") => {
            let model = if model.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(model.to_owned())
            };
            Ok(crate::responses_request::openai_to_responses_request(
                &model,
                &input.body,
                false,
                None,
                &mut crate::responses_request::generate_tool_call_id,
            ))
        }
        ("request", "antigravity") => {
            crate::antigravity_translation::request(&input.body, model, None, None)
                .map_err(|()| "The Antigravity translator refuses this request (unsupported field or content)")
        }
        ("response", "openai") => crate::translation::response(&input.body)
            .map_err(|()| "The Anthropic response translator refuses this response (unsupported block, stop reason or usage)"),
        _ => Err("This translation is not available"),
    }
}

/// `GET /api/admin/translator`: the translations the workbench offers.
pub async fn list_translator_pairs(
    State(state): State<ProxyState>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    Json(serde_json::json!({"pairs": TRANSLATOR_PAIRS})).into_response()
}

/// `POST /api/admin/translator/translate`: translate one pasted body. Nothing
/// is sent upstream or stored.
pub async fn translate_body(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let Ok(input) = serde_json::from_slice::<TranslateInput>(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "Invalid translation request");
    };
    match translate(&input) {
        Ok(translated) => Json(serde_json::json!({
            "kind": input.kind,
            "from": input.from,
            "to": input.to,
            "body": translated,
        }))
        .into_response(),
        Err(message) => api_error(StatusCode::UNPROCESSABLE_ENTITY, message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(
        kind: &str,
        from: &str,
        to: &str,
        model: Option<&str>,
        body: serde_json::Value,
    ) -> TranslateInput {
        TranslateInput {
            kind: kind.to_owned(),
            from: from.to_owned(),
            to: to.to_owned(),
            model: model.map(str::to_owned),
            body,
        }
    }

    #[test]
    fn requests_are_translated_by_the_request_path_translators() {
        let chat = json!({"model":"alias","messages":[{"role":"system","content":"Be brief"},{"role":"user","content":"hello"}]});
        let claude = translate(&input(
            "request",
            "openai",
            "claude",
            Some("claude-target"),
            chat.clone(),
        ))
        .unwrap();
        assert_eq!(
            claude,
            crate::translation::request(&chat, "claude-target").unwrap()
        );
        assert_eq!(claude["model"], "claude-target");
        let responses =
            translate(&input("request", "openai", "responses", None, chat.clone())).unwrap();
        // Without an explicit model the body's own model is the target.
        assert_eq!(responses["model"], "alias");
        assert_eq!(responses["store"], false);
        assert!(responses["input"].is_array());
        let named = translate(&input(
            "request",
            "openai",
            "responses",
            Some("gpt-target"),
            chat.clone(),
        ))
        .unwrap();
        assert_eq!(named["model"], "gpt-target");
        let antigravity = translate(&input(
            "request",
            "openai",
            "antigravity",
            None,
            chat.clone(),
        ))
        .unwrap();
        // The envelope carries a fresh request and session id each time.
        let expected = crate::antigravity_translation::request(&chat, "alias", None, None).unwrap();
        assert_eq!(antigravity["model"], "alias");
        assert_eq!(antigravity["requestType"], "agent");
        assert_eq!(
            antigravity["request"]["contents"],
            expected["request"]["contents"]
        );
        assert_eq!(
            antigravity["request"]["systemInstruction"],
            expected["request"]["systemInstruction"]
        );
    }

    #[test]
    fn responses_are_translated_back_to_chat_completions() {
        let message = json!({"id":"msg_1","model":"claude-target","content":[{"type":"text","text":"Hi"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":1}});
        let chat = translate(&input("response", "claude", "openai", None, message)).unwrap();
        assert_eq!(chat["choices"][0]["message"]["content"], "Hi");
        assert_eq!(chat["choices"][0]["finish_reason"], "stop");
        assert_eq!(chat["usage"]["total_tokens"], 4);
    }

    #[test]
    fn unsupported_translations_and_bodies_are_refused() {
        let chat = json!({"messages":[{"role":"user","content":"hello"}]});
        assert_eq!(
            translate(&input("request", "claude", "openai", None, chat.clone())),
            Err("This translation is not available")
        );
        assert_eq!(
            translate(&input(
                "request",
                "openai",
                "claude",
                Some(" "),
                chat.clone()
            )),
            Err("A target model is required for this translation")
        );
        assert_eq!(
            translate(&input("request", "openai", "responses", None, json!([1]))),
            Err("The body must be a JSON object")
        );
        // The Anthropic translator refuses what the legacy handler refuses.
        let unsupported = json!({"messages":[]});
        assert!(translate(&input(
            "request",
            "openai",
            "claude",
            Some("m"),
            unsupported
        ))
        .is_err());
        assert!(translate(&input(
            "response",
            "claude",
            "openai",
            None,
            json!({"id":"x"})
        ))
        .is_err());
    }
}
