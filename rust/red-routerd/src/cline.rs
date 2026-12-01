//! The Cline (cline.bot) OAuth account (legacy registry `cline`,
//! `src/shared/utils/clineAuth.ts` and
//! `open-sse/services/tokenRefresh/providers/cline.ts`).
//!
//! Cline serves OpenAI chat completions behind a WorkOS session: the bearer
//! token carries a `workos:` prefix, every request names the Cline client
//! (`HTTP-Referer`, `X-Title`, `X-CLIENT-*`, `X-PLATFORM*`, an optional
//! inbound `X-Task-ID`), the API only streams (a non-streaming request is sent
//! streaming and folded back), and the refresh endpoint takes a JSON body and
//! answers camelCase fields with an ISO expiry.

use axum::http::HeaderMap;
use serde_json::{json, Value};

/// Legacy registry `baseUrl`.
pub(crate) const PROVIDER_URL: &str = "https://api.cline.bot/api/v1/chat/completions";
/// Legacy registry `oauth.refreshUrl`.
pub(crate) const REFRESH_URL: &str = "https://api.cline.bot/api/v1/auth/refresh";
const DEFAULT_CLIENT_TYPE: &str = "omniroute";
/// The legacy `APP_CONFIG.version` (its package version), sent as the Cline
/// client and core version for parity.
const LEGACY_APP_VERSION: &str = "0.60.5";
/// The `process.version` the legacy reported as `X-PLATFORM-VERSION`: its
/// recommended runtime (`bin/nodeRuntimeSupport.mjs` `RECOMMENDED_NODE_VERSION`).
const LEGACY_NODE_VERSION: &str = "v24.14.1";
const HEALTH_CHECK_CLIENT_TYPE: &str = "omniroute-internal-health-check";
/// The lifetime of a refreshed session that names no expiry.
const DEFAULT_LIFETIME_SECONDS: i64 = 3_600;

/// Legacy `getClineAccessToken`: the `workos:`-prefixed access token (empty
/// for an empty token; an already prefixed one is kept).
pub(crate) fn access_token(token: &str) -> String {
    let trimmed = token.trim();
    if trimmed.is_empty() || trimmed.starts_with("workos:") {
        trimmed.to_owned()
    } else {
        format!("workos:{trimmed}")
    }
}

/// Legacy `cleanHeaderValue`.
fn clean(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && value.chars().count() <= 256 && !value.contains(['\r', '\n', '\0']))
        .then_some(value)
}

fn client_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(clean)
}

/// The daemon's platform in Node's `process.platform` spelling.
fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// Legacy `applyClineAuthHeaders` without the authorization (the stored
/// credential already carries the `workos:` prefix): the Cline client
/// identification, the health-check client type for a combo health probe, and
/// the client's own task id (never invented).
pub(crate) fn protocol_headers(client_headers: &HeaderMap) -> Vec<(&'static str, String)> {
    let version = LEGACY_APP_VERSION;
    let client_type =
        if client_header(client_headers, "x-internal-test") == Some("combo-health-check") {
            HEALTH_CHECK_CLIENT_TYPE
        } else {
            DEFAULT_CLIENT_TYPE
        };
    let mut headers = vec![
        ("http-referer", "https://cline.bot".to_owned()),
        ("x-title", "Cline".to_owned()),
        ("user-agent", format!("Cline/{version}")),
        ("x-is-multiroot", "false".to_owned()),
        ("x-client-type", client_type.to_owned()),
        ("x-client-version", version.to_owned()),
        ("x-platform", platform().to_owned()),
        ("x-platform-version", LEGACY_NODE_VERSION.to_owned()),
        ("x-core-version", version.to_owned()),
    ];
    if let Some(task) = client_header(client_headers, "x-task-id") {
        headers.push(("x-task-id", task.to_owned()));
    }
    headers
}

/// Legacy `refreshClineToken` request body.
pub(crate) fn refresh_body(refresh_token: &str) -> Value {
    json!({
        "refreshToken": refresh_token,
        "grantType": "refresh_token",
        "clientType": "extension",
    })
}

/// A refreshed Cline session: the prefixed access token, the rotated (else
/// the current) refresh token and the expiry.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refreshed {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) expires_at_unix: i64,
}

/// Legacy `refreshClineToken` answer: `data` (else the payload) with
/// `accessToken`, `refreshToken` and the ISO `expiresAt`; `None` without an
/// access token or with an unreadable expiry.
pub(crate) fn parse_refresh(
    payload: &Value,
    refresh_token: &str,
    now_unix: i64,
) -> Option<Refreshed> {
    let data = payload
        .get("data")
        .filter(|data| data.is_object())
        .unwrap_or(payload);
    let access = data.get("accessToken").and_then(Value::as_str)?;
    let access = access_token(access);
    if access.is_empty() {
        return None;
    }
    let refresh = data
        .get("refreshToken")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(refresh_token)
        .to_owned();
    // Legacy max(1, …) seconds from now; without an expiry the session is
    // treated as valid for an hour (the legacy leaves it unset).
    let expires_at_unix = match data.get("expiresAt").and_then(Value::as_str) {
        Some(expires) => chrono::DateTime::parse_from_rfc3339(expires)
            .ok()?
            .timestamp()
            .max(now_unix.saturating_add(1)),
        None => now_unix.saturating_add(DEFAULT_LIFETIME_SECONDS),
    };
    Some(Refreshed {
        access_token: access,
        refresh_token: refresh,
        expires_at_unix,
    })
}

/// Legacy `extractOAuthErrorCode` terminal codes of the Cline refresh.
pub(crate) fn terminal_refresh_error(code: &str) -> bool {
    matches!(code, "invalid_grant" | "invalid_request")
}

/// Legacy registry `forceStream`: a non-streaming chat request goes upstream
/// streaming; true when the client asked for one object (to fold back).
pub(crate) fn force_stream(body: &mut Value) -> bool {
    let Some(object) = body.as_object_mut() else {
        return false;
    };
    let folded = object.get("stream").and_then(Value::as_bool) != Some(true);
    if folded {
        object.insert("stream".to_owned(), Value::Bool(true));
    }
    folded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_carry_the_workos_prefix_once() {
        assert_eq!(access_token(" abc "), "workos:abc");
        assert_eq!(access_token("workos:abc"), "workos:abc");
        assert_eq!(access_token("  "), "");
    }

    #[test]
    fn protocol_headers_name_the_cline_client_and_keep_the_task() {
        let mut client = HeaderMap::new();
        let headers = protocol_headers(&client);
        let find = |headers: &[(&str, String)], name: &str| {
            headers
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(find(&headers, "x-title").as_deref(), Some("Cline"));
        assert_eq!(
            find(&headers, "user-agent").as_deref(),
            Some("Cline/0.60.5")
        );
        assert_eq!(
            find(&headers, "x-platform-version").as_deref(),
            Some("v24.14.1")
        );
        assert_eq!(
            find(&headers, "x-client-type").as_deref(),
            Some("omniroute")
        );
        assert_eq!(find(&headers, "x-task-id"), None);
        client.insert("x-task-id", " task-1 ".parse().unwrap());
        client.insert("x-internal-test", "combo-health-check".parse().unwrap());
        let headers = protocol_headers(&client);
        assert_eq!(find(&headers, "x-task-id").as_deref(), Some("task-1"));
        assert_eq!(
            find(&headers, "x-client-type").as_deref(),
            Some("omniroute-internal-health-check")
        );
        assert!(clean(&"x".repeat(257)).is_none());
    }

    #[test]
    fn refresh_answers_are_read_like_the_legacy() {
        let now = 1_700_000_000;
        let nested = json!({"data": {"accessToken": "new", "refreshToken": "rotated", "expiresAt": "2023-11-14T23:13:20Z"}});
        assert_eq!(
            parse_refresh(&nested, "old", now),
            Some(Refreshed {
                access_token: "workos:new".to_owned(),
                refresh_token: "rotated".to_owned(),
                expires_at_unix: 1_700_003_600,
            })
        );
        let flat = json!({"accessToken": "new", "expiresAt": "2000-01-01T00:00:00Z"});
        let refreshed = parse_refresh(&flat, "old", now).unwrap();
        assert_eq!(refreshed.refresh_token, "old");
        assert_eq!(refreshed.expires_at_unix, now + 1);
        assert_eq!(
            parse_refresh(&json!({"accessToken": "x"}), "old", now).map(|r| r.expires_at_unix),
            Some(now + 3_600)
        );
        assert_eq!(
            parse_refresh(
                &json!({"accessToken": "x", "expiresAt": "soon"}),
                "old",
                now
            ),
            None
        );
        assert_eq!(parse_refresh(&json!({"data": {}}), "old", now), None);
        assert_eq!(
            refresh_body("r"),
            json!({"refreshToken": "r", "grantType": "refresh_token", "clientType": "extension"})
        );
        assert!(terminal_refresh_error("invalid_grant") && !terminal_refresh_error("server_error"));
    }

    #[test]
    fn non_streaming_requests_are_forced_to_stream() {
        let mut body = json!({"model": "m"});
        assert!(force_stream(&mut body));
        assert_eq!(body["stream"], true);
        assert!(!force_stream(&mut body));
    }
}
