//! The Muse Code (Meta) account (legacy registry `muse-code`,
//! `open-sse/config/museCode.ts`, `open-sse/services/museCodeAuth.ts` and
//! `open-sse/services/tokenRefresh/providers/museCode.ts`).
//!
//! Muse Code serves the OpenAI Responses API with a subscription inference
//! key. A device login keeps the durable `dca:` device token as the refresh
//! credential: there is no refresh-token grant, the inference key is minted
//! again from the device token (`POST /muse-code/key`), and the mint answer
//! also names the account's API base URL, identity and subscription tier.
//! Requests carry the Muse CLI inference `User-Agent`, and replayed reasoning
//! travels as opaque state.

use axum::http::{HeaderMap, HeaderValue};
use serde_json::{json, Map, Value};

/// Legacy `MUSE_CODE_API_BASE_URL`.
pub(crate) const API_BASE_URL: &str = "https://api.meta.ai/v1";
/// Legacy `MUSE_CODE_RESPONSES_URL` (the registry `baseUrl`).
pub(crate) const PROVIDER_URL: &str = "https://api.meta.ai/v1/responses";
/// Legacy `MUSE_CODE_MINT_URL`.
pub(crate) const MINT_URL: &str = "https://api.meta.ai/muse-code/key";
/// Legacy `MUSE_CODE_USER_AGENT`, sent by the key mint.
const AUTH_USER_AGENT: &str = "muse-code/1.0.2";
/// Legacy `MUSE_CODE_INFERENCE_USER_AGENT` (registry `extraHeaders`).
const INFERENCE_USER_AGENT: &str =
    "muse-build/1.3.0 (interactive; macos-aarch64; build ac7280f2aca67769d1455a8847bb502b617d50f6)";
/// A minted inference key names no expiry; the legacy remints it on a 401,
/// which the native request path does not observe, so it is reminted on this
/// cadence instead.
pub(crate) const MINTED_KEY_LIFETIME_SECONDS: i64 = 86_400;
/// The session fields a mint answer replaces (legacy `refreshMuseCodeToken`).
const MINTED_FIELDS: [&str; 9] = [
    "baseUrl",
    "email",
    "name",
    "subsTierName",
    "subsTierId",
    "isSubsActive",
    "hasPaymentMethod",
    "requirePayment",
    "canSubscribe",
];

/// Legacy `isMuseDcaToken`.
pub(crate) fn is_dca_token(token: &str) -> bool {
    token.trim().starts_with("dca:")
}

/// Legacy `normalizeMuseBaseUrl`: the trimmed base URL without trailing
/// slashes, or the public API base.
pub(crate) fn normalize_base_url(raw: Option<&str>) -> String {
    let trimmed = raw.map(str::trim).unwrap_or_default();
    if trimmed.is_empty() {
        API_BASE_URL.to_owned()
    } else {
        trimmed.trim_end_matches('/').to_owned()
    }
}

/// The Responses endpoint under a base URL: a credential-free HTTPS URL
/// without query or fragment (a base already ending at `/responses` is kept);
/// `None` otherwise.
pub(crate) fn responses_url(base: Option<&str>) -> Option<String> {
    let base = normalize_base_url(base);
    let parsed = reqwest::Url::parse(&base).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || base.len() > 2048
    {
        return None;
    }
    if base.ends_with("/responses") {
        Some(base)
    } else {
        Some(format!("{base}/responses"))
    }
}

/// Legacy registry `extraHeaders`: the Muse CLI inference identity.
pub(crate) fn inference_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::USER_AGENT,
        HeaderValue::from_static(INFERENCE_USER_AGENT),
    );
    headers
}

/// Legacy `museCodeHeaders` of the key mint (without the authorization).
pub(crate) fn mint_headers() -> [(&'static str, &'static str); 3] {
    [
        ("accept", "application/json"),
        ("user-agent", AUTH_USER_AGENT),
        ("content-type", "application/json"),
    ]
}

/// Legacy `mintMuseApiKey` request body.
pub(crate) fn mint_body(dca_token: &str) -> Value {
    json!({ "dca_token": dca_token.trim() })
}

/// A device token rejected by the mint can never mint again.
pub(crate) fn terminal_mint_status(status: u16) -> bool {
    status == 401
}

/// A minted inference key and the account metadata of the mint answer.
#[derive(Debug, PartialEq)]
pub(crate) struct Minted {
    pub(crate) api_key: String,
    /// The answer's account fields in the legacy session spelling.
    pub(crate) fields: Map<String, Value>,
}

fn answer_text<'a>(data: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| {
        data.get(*name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

/// Legacy `mintMuseApiKey` answer: `api_key` (or `apiKey`), the normalized
/// base URL, the user's email and name, and the subscription tier fields;
/// `None` without a key.
pub(crate) fn parse_mint(data: &Value) -> Option<Minted> {
    let api_key = answer_text(data, &["api_key", "apiKey"])?.to_owned();
    let mut fields = Map::new();
    // The legacy `||` falls back on an empty string, not on a blank one.
    let base = ["base_url", "baseUrl"].iter().find_map(|name| {
        data.get(*name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    });
    fields.insert("baseUrl".to_owned(), json!(normalize_base_url(base)));
    if let Some(email) = answer_text(data, &["user_email", "email"]) {
        fields.insert("email".to_owned(), json!(email));
    }
    if let Some(name) = answer_text(data, &["user_full_name", "name"]) {
        fields.insert("name".to_owned(), json!(name));
    }
    for (answer, field) in [
        ("subs_tier_name", "subsTierName"),
        ("subs_tier_id", "subsTierId"),
    ] {
        if let Some(value) = data.get(answer).filter(|value| value.is_string()) {
            fields.insert(field.to_owned(), value.clone());
        }
    }
    for (answer, field) in [
        ("is_subs_active", "isSubsActive"),
        ("has_payment_method", "hasPaymentMethod"),
        ("require_payment", "requirePayment"),
        ("can_subscribe", "canSubscribe"),
    ] {
        if let Some(value) = data.get(answer).filter(|value| value.is_boolean()) {
            fields.insert(field.to_owned(), value.clone());
        }
    }
    Some(Minted { api_key, fields })
}

/// Legacy `refreshMuseCodeToken` session update: every minted field is
/// replaced, an absent one dropped (the legacy spreads `undefined`).
pub(crate) fn merge_minted(session: &mut Map<String, Value>, minted: &Minted) {
    for field in MINTED_FIELDS {
        match minted.fields.get(field) {
            Some(value) => {
                session.insert(field.to_owned(), value.clone());
            }
            None => {
                session.remove(field);
            }
        }
    }
}

/// Legacy translator `applyReasoningInputPolicy` on a Responses body sent to
/// Muse Code (opaque transport, incompatible reasoning dropped).
pub(crate) fn apply_reasoning_policy(payload: &[u8]) -> Result<Vec<u8>, ()> {
    let mut value: Value = serde_json::from_slice(payload).map_err(|_| ())?;
    let body = value.as_object_mut().ok_or(())?;
    crate::reasoning_input_policy::apply(
        body,
        crate::reasoning_input_policy::InputFormat::Responses,
        crate::reasoning_input_policy::resolve_transport(Some("muse-code"), false),
        false,
    );
    serde_json::to_vec(&value).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls_normalize_and_reach_the_responses_endpoint() {
        assert_eq!(normalize_base_url(None), API_BASE_URL);
        assert_eq!(normalize_base_url(Some("  ")), API_BASE_URL);
        assert_eq!(
            normalize_base_url(Some(" https://api.meta.ai/v2// ")),
            "https://api.meta.ai/v2"
        );
        assert_eq!(responses_url(None).as_deref(), Some(PROVIDER_URL));
        assert_eq!(
            responses_url(Some("https://api.meta.ai/v1/responses/")).as_deref(),
            Some(PROVIDER_URL)
        );
        for refused in [
            "http://api.meta.ai/v1",
            "https://user:pass@api.meta.ai/v1",
            "https://api.meta.ai/v1?x=1",
            "not a url",
        ] {
            assert_eq!(responses_url(Some(refused)), None, "{refused}");
        }
    }

    #[test]
    fn device_tokens_and_mint_requests_follow_the_legacy() {
        assert!(is_dca_token(" dca:abc"));
        assert!(!is_dca_token("sk-meta"));
        assert_eq!(mint_body(" dca:abc "), json!({"dca_token": "dca:abc"}));
        assert!(mint_headers().contains(&("user-agent", "muse-code/1.0.2")));
        assert_eq!(
            inference_headers()[axum::http::header::USER_AGENT],
            INFERENCE_USER_AGENT
        );
        assert!(terminal_mint_status(401) && !terminal_mint_status(403));
    }

    #[test]
    fn mint_answers_are_read_like_the_legacy() {
        let minted = parse_mint(&json!({
            "api_key": " key-1 ",
            "base_url": "https://api.meta.ai/v1/",
            "user_email": "ada@example.com",
            "user_full_name": "Ada",
            "subs_tier_name": "Pro",
            "subs_tier_id": 7,
            "is_subs_active": true,
            "require_payment": "no",
        }))
        .unwrap();
        assert_eq!(minted.api_key, "key-1");
        assert_eq!(
            Value::Object(minted.fields.clone()),
            json!({"baseUrl": "https://api.meta.ai/v1", "email": "ada@example.com", "name": "Ada", "subsTierName": "Pro", "isSubsActive": true})
        );
        let camel =
            parse_mint(&json!({"apiKey": "key-2", "baseUrl": "", "email": "b@example.com"}))
                .unwrap();
        assert_eq!(camel.fields["baseUrl"], API_BASE_URL);
        assert_eq!(parse_mint(&json!({"api_key": "  "})), None);
        let mut session = json!({"baseUrl": "https://old", "subsTierId": "3", "authKind": "oauth"});
        merge_minted(session.as_object_mut().unwrap(), &camel);
        assert_eq!(
            session,
            json!({"baseUrl": API_BASE_URL, "email": "b@example.com", "authKind": "oauth"})
        );
    }

    #[test]
    fn replayed_plaintext_reasoning_is_dropped_for_the_opaque_transport() {
        let body = json!({"model": "muse-spark-1.3", "input": [
            {"type": "reasoning", "content": [{"type": "reasoning_text", "text": "thinking"}]},
            {"type": "message", "id": "msg-1", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}
        ]});
        let shaped: Value =
            serde_json::from_slice(&apply_reasoning_policy(body.to_string().as_bytes()).unwrap())
                .unwrap();
        assert_eq!(
            shaped["input"],
            json!([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}])
        );
        assert!(apply_reasoning_policy(b"[]").is_err());
    }
}
