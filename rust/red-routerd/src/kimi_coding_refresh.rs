//! Kimi Coding session refresh (legacy
//! `open-sse/services/tokenRefresh/providers/kimiCoding.ts`
//! `refreshKimiCodingToken`) and the session's request identity.
//!
//! The session (`{"kimiCoding": {…}}`) keeps the Kimi Code device the legacy
//! login stored (`deviceId`, `deviceName`, `deviceModel`, `osVersion`); the
//! refresh posts the form grant with that identity and every request names
//! the device ([`crate::kimi_coding::request_headers`]).
use super::*;

fn transient(category: &'static str, status: Option<u16>) -> OAuthExchangeFailure {
    OAuthExchangeFailure::Transient { category, status }
}

impl ControlPlane {
    /// The device identity of an adopted Kimi Coding session (empty without
    /// one, as the legacy reads an empty `providerSpecificData`).
    async fn kimi_coding_identity(
        &self,
        provider: &StoredProvider,
    ) -> serde_json::Map<String, serde_json::Value> {
        let Ok(sessions) = self.0.database.provider_sessions().await else {
            return serde_json::Map::new();
        };
        let Some(session) = sessions.into_iter().find(|session| {
            session.provider_id == provider.id
                && session.revision == provider.updated_at
                && session.provider == crate::kimi_coding::PROVIDER
        }) else {
            return serde_json::Map::new();
        };
        let aad = format!("{}:oauth-session", provider.id);
        let Ok(metadata) = decrypt_async(
            &session.session_ciphertext,
            &aad,
            self.0.encryption_key.as_str(),
        )
        .await
        else {
            return serde_json::Map::new();
        };
        serde_json::from_str::<serde_json::Value>(metadata.as_str())
            .ok()
            .and_then(|session| {
                session
                    .get("kimiCoding")
                    .and_then(|v| v.as_object())
                    .cloned()
            })
            .unwrap_or_default()
    }

    /// Legacy `KimiExecutor.buildHeaders`: a Kimi Coding OAuth account sends
    /// its device identity and the Kimi Code CLI user agent over the account's
    /// own request headers; the API key variant sends neither.
    pub(super) async fn with_kimi_coding_identity(
        &self,
        provider: &StoredProvider,
        mut headers: HeaderMap,
    ) -> HeaderMap {
        if provider.provider != crate::kimi_coding::PROVIDER {
            return headers;
        }
        let identity = self.kimi_coding_identity(provider).await;
        for (name, value) in crate::kimi_coding::request_headers(&identity).iter() {
            headers.insert(name.clone(), value.clone());
        }
        headers
    }

    /// The refresh endpoint: the real one, or the test server's
    /// `/kimi-coding-refresh` path (the test base every Kiro refresh uses).
    fn kimi_coding_refresh_endpoint(&self) -> Result<reqwest::Url, OAuthExchangeFailure> {
        match self.0.oauth_refresh.kiro_test_endpoint.as_ref() {
            Some(base) => {
                let mut url = base.clone();
                url.set_path("/kimi-coding-refresh");
                url.set_query(None);
                url.set_fragment(None);
                Ok(url)
            }
            None => reqwest::Url::parse(crate::kimi_coding::REFRESH_URL)
                .map_err(|_| transient("oauth_client_unconfigured", None)),
        }
    }

    /// Legacy `refreshKimiCodingToken`: the form grant with the session's
    /// device identity; `invalid_grant` and `invalid_request` need
    /// re-authentication.
    pub(super) async fn exchange_kimi_coding_token(
        &self,
        provider: &StoredProvider,
        refresh_token: &str,
    ) -> Result<OAuthTokenPair, OAuthExchangeFailure> {
        let refresh_token = validate_oauth_token(refresh_token)?;
        let identity = self.kimi_coding_identity(provider).await;
        let endpoint = self.kimi_coding_refresh_endpoint()?;
        let response = self
            .0
            .oauth_refresh_client
            .post(endpoint)
            .headers(crate::kimi_coding::refresh_headers(
                &identity,
                &refresh_token,
            ))
            .body(crate::kimi_coding::refresh_form(
                &refresh_token,
                &crate::kimi_coding::client_id(),
            ))
            .send()
            .await
            .map_err(|error| {
                transient(
                    if error.is_timeout() {
                        "timeout"
                    } else {
                        "unavailable"
                    },
                    None,
                )
            })?;
        let status = response.status().as_u16();
        let body = read_bounded_response(response, OAUTH_REFRESH_MAX_BODY_BYTES)
            .await
            .map_err(|category| transient(category, Some(status)))?;
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        if !(200..300).contains(&status) {
            let code = oauth_error_code(&value);
            if oauth_terminal_error(crate::kimi_coding::PROVIDER, status, &code) {
                return Err(OAuthExchangeFailure::Terminal { code, status });
            }
            return Err(transient(
                if status == 429 {
                    "rate_limited"
                } else if status >= 500 {
                    "upstream_error"
                } else {
                    "request_rejected"
                },
                Some(status),
            ));
        }
        let access_token = oauth_token_field(&value, "access_token")?;
        // Kimi rotates the refresh token; the current one stands when none is
        // returned.
        let refresh_token = match value
            .get("refresh_token")
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())
        {
            Some(rotated) => validate_oauth_token(rotated)?,
            None => refresh_token,
        };
        let expires_in = value
            .get("expires_in")
            .and_then(serde_json::Value::as_i64)
            .filter(|value| (1..=2_678_400).contains(value))
            .ok_or_else(|| transient("invalid_response", Some(status)))?;
        let now = unix_time_seconds()
            .ok()
            .and_then(|value| i64::try_from(value).ok())
            .ok_or_else(|| transient("invalid_response", Some(status)))?;
        Ok(OAuthTokenPair {
            access_token: Zeroizing::new(access_token),
            refresh_token: Zeroizing::new(refresh_token),
            expires_at_unix: now.saturating_add(expires_in),
        })
    }
}
