//! GitLab Duo session refresh (legacy
//! `open-sse/services/tokenRefresh/providers/gitlabDuo.ts`
//! `refreshGitLabDuoToken`).
//!
//! The token endpoint is the account's own instance (`{baseUrl}/oauth/token`,
//! kept in the session at adoption) and the grant names the OAuth client id
//! stored at login, else the operator's GitLab application. The instance host
//! is operator data: it is resolved and checked against the outbound address
//! policy before the call, and the call is pinned to the checked addresses
//! without redirects.
use super::*;

fn transient(category: &'static str, status: Option<u16>) -> OAuthExchangeFailure {
    OAuthExchangeFailure::Transient { category, status }
}

impl ControlPlane {
    async fn gitlab_duo_session(&self, provider: &StoredProvider) -> Option<serde_json::Value> {
        let session = self
            .0
            .database
            .provider_sessions()
            .await
            .ok()?
            .into_iter()
            .find(|session| {
                session.provider_id == provider.id
                    && session.revision == provider.updated_at
                    && session.provider == "gitlab-duo"
            })?;
        let aad = format!("{}:oauth-session", provider.id);
        let metadata = decrypt_async(
            &session.session_ciphertext,
            &aad,
            self.0.encryption_key.as_str(),
        )
        .await
        .ok()?;
        serde_json::from_str(metadata.as_str()).ok()
    }

    /// A client for one call to `url`, pinned to its checked addresses.
    async fn gitlab_duo_client(
        &self,
        url: &reqwest::Url,
    ) -> Result<reqwest::Client, OAuthExchangeFailure> {
        let loopback = crate::gitlab_duo::literal_loopback(url);
        let host = url
            .host_str()
            .ok_or_else(|| transient("oauth_client_unconfigured", None))?
            .trim_matches(['[', ']'])
            .to_owned();
        let port = url
            .port_or_known_default()
            .ok_or_else(|| transient("oauth_client_unconfigured", None))?;
        let addresses: Vec<std::net::SocketAddr> = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((host.as_str(), port)),
        )
        .await
        .map_err(|_| transient("timeout", None))?
        .map_err(|_| transient("unavailable", None))?
        .collect();
        if addresses.is_empty()
            || addresses.iter().any(|address| {
                !crate::allowed_address(address.ip(), self.0.allow_private || loopback)
            })
        {
            return Err(transient("forbidden_address", None));
        }
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&host, &addresses)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| transient("unavailable", None))
    }

    pub(super) async fn exchange_gitlab_duo_token(
        &self,
        provider: &StoredProvider,
        refresh_token: &str,
    ) -> Result<OAuthTokenPair, OAuthExchangeFailure> {
        let refresh_token = validate_oauth_token(refresh_token)?;
        let session = self
            .gitlab_duo_session(provider)
            .await
            .ok_or_else(|| transient("session_unavailable", None))?;
        let gitlab = session
            .get("gitlab")
            .filter(|value| value.is_object())
            .ok_or_else(|| transient("session_unavailable", None))?;
        // The adopted instance was validated; it is checked again before use.
        let root = gitlab
            .get("baseUrl")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| transient("session_unavailable", None))?;
        crate::gitlab_duo::validate_base_url(root)
            .map_err(|_| transient("oauth_client_unconfigured", None))?;
        let client_id = crate::gitlab_duo::refresh_client_id(gitlab)
            .ok_or_else(|| transient("oauth_client_unconfigured", None))?;
        let url = reqwest::Url::parse(&crate::gitlab_duo::token_url(root))
            .map_err(|_| transient("oauth_client_unconfigured", None))?;
        let client = self.gitlab_duo_client(&url).await?;
        let response = client
            .post(url)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ACCEPT, "application/json")
            .body(crate::gitlab_duo::refresh_form(&refresh_token, &client_id))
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
        let value: serde_json::Value =
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        if !(200..300).contains(&status) {
            let code = oauth_error_code(&value);
            if oauth_terminal_error("gitlab-duo", status, &code) {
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
        let access_token = validate_oauth_token(&oauth_token_field(&value, "access_token")?)?;
        // Legacy `tokens.refresh_token || refreshToken`.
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
