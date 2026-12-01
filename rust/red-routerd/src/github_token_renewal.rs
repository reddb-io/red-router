//! GitHub token renewal for GitHub Copilot accounts (legacy
//! `open-sse/services/tokenRefresh/providers/github.ts` `refreshGitHubToken`,
//! beside `refreshCopilotToken`).
//!
//! A Copilot account holds two tokens: the GitHub token, which mints the
//! short-lived Copilot token, and the Copilot token itself. A long-lived GitHub
//! token needs nothing more. An expiring GitHub user token carries its own
//! refresh token, kept in the account session (`githubRefreshToken`, with
//! `githubTokenExpiresAt` when known): when the GitHub token is due (or the
//! Copilot token endpoint refuses it) it is renewed at GitHub's OAuth token
//! endpoint with the public Copilot client id, and the Copilot token is minted
//! from the new one. The renewed GitHub token becomes the stored OAuth refresh
//! credential and its rotated refresh token replaces the old one in the
//! session; an `invalid_grant`, `invalid_request` or `bad_refresh_token`
//! answer is terminal (re-authentication required).
use super::*;

/// Legacy `OAUTH_ENDPOINTS.github.token`.
pub(super) const GITHUB_OAUTH_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
/// Legacy `EMBEDDED_DEFAULTS.github_copilot_id` (the public device-flow client).
const GITHUB_COPILOT_CLIENT_ID_MASKED: &[u8] = &[
    38, 27, 95, 71, 16, 90, 69, 67, 4, 29, 72, 22, 90, 91, 12, 0, 75, 19, 8, 87,
];
const MAX_GITHUB_TOKEN_LIFETIME_SECONDS: i64 = 400 * 86_400;

/// The renewal material of a GitHub account's session.
pub(super) struct GithubRenewal {
    refresh_token: Zeroizing<String>,
    expires_at: Option<i64>,
}

/// A renewed GitHub token.
pub(super) struct RenewedGithubToken {
    access_token: Zeroizing<String>,
    refresh_token: Zeroizing<String>,
    expires_at: Option<i64>,
}

fn unix_now() -> i64 {
    unix_time_seconds()
        .ok()
        .and_then(|value| i64::try_from(value).ok())
        .unwrap_or_default()
}

impl ControlPlane {
    async fn github_session(&self, provider: &StoredProvider) -> Option<serde_json::Value> {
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
                    && session.provider == "github"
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

    async fn github_renewal_state(&self, provider: &StoredProvider) -> Option<GithubRenewal> {
        let metadata = self.github_session(provider).await?;
        let refresh_token = metadata
            .get("githubRefreshToken")
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())?;
        Some(GithubRenewal {
            refresh_token: Zeroizing::new(refresh_token.to_owned()),
            expires_at: metadata
                .get("githubTokenExpiresAt")
                .and_then(serde_json::Value::as_i64),
        })
    }

    /// Legacy `refreshGitHubToken`.
    async fn renew_github_token(
        &self,
        refresh_token: &str,
    ) -> Result<RenewedGithubToken, OAuthExchangeFailure> {
        let form = {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            serializer.append_pair("grant_type", "refresh_token");
            serializer.append_pair("refresh_token", refresh_token);
            serializer.append_pair(
                "client_id",
                &decode_public_credential(GITHUB_COPILOT_CLIENT_ID_MASKED),
            );
            serializer.finish()
        };
        let response = self
            .0
            .oauth_refresh_client
            .post(self.0.oauth_refresh.github_oauth_endpoint.clone())
            .header(
                header::CONTENT_TYPE.as_str(),
                "application/x-www-form-urlencoded",
            )
            .header(header::ACCEPT, "application/json")
            .body(form)
            .send()
            .await
            .map_err(|error| OAuthExchangeFailure::Transient {
                category: if error.is_timeout() {
                    "timeout"
                } else {
                    "unavailable"
                },
                status: None,
            })?;
        let status = response.status().as_u16();
        let body = read_bounded_response(response, OAUTH_REFRESH_MAX_BODY_BYTES)
            .await
            .map_err(|category| OAuthExchangeFailure::Transient {
                category,
                status: Some(status),
            })?;
        let value =
            serde_json::from_slice::<serde_json::Value>(&body).unwrap_or(serde_json::Value::Null);
        // GitHub answers a refused refresh with 200 and an `error` field.
        let refused = !(200..300).contains(&status) || value.get("error").is_some();
        if refused {
            let code = oauth_error_code(&value);
            if matches!(
                code.as_str(),
                "invalid_grant" | "invalid_request" | "bad_refresh_token"
            ) {
                return Err(OAuthExchangeFailure::Terminal { code, status });
            }
            return Err(OAuthExchangeFailure::Transient {
                category: if status == 429 {
                    "rate_limited"
                } else if status >= 500 {
                    "upstream_error"
                } else {
                    "request_rejected"
                },
                status: Some(status),
            });
        }
        let access_token = oauth_token_field(&value, "access_token")?;
        let refresh_token = match value
            .get("refresh_token")
            .and_then(serde_json::Value::as_str)
        {
            Some(rotated) => validate_oauth_token(rotated)?,
            None => validate_oauth_token(refresh_token)?,
        };
        let expires_at = value
            .get("expires_in")
            .and_then(serde_json::Value::as_i64)
            .filter(|seconds| (1..=MAX_GITHUB_TOKEN_LIFETIME_SECONDS).contains(seconds))
            .map(|seconds| unix_now().saturating_add(seconds));
        Ok(RenewedGithubToken {
            access_token: Zeroizing::new(access_token),
            refresh_token: Zeroizing::new(refresh_token),
            expires_at,
        })
    }

    /// The Copilot token of a GitHub account, the GitHub token renewed first
    /// when it is due, or once after the Copilot endpoint refused it.
    pub(super) async fn exchange_github_with_renewal(
        &self,
        provider: &StoredProvider,
        github_token: &str,
    ) -> Result<(OAuthTokenPair, Option<RenewedGithubToken>), OAuthExchangeFailure> {
        let state = self.github_renewal_state(provider).await;
        let mut renewed = None;
        if let Some(state) = state.as_ref().filter(|state| {
            state.expires_at.is_some_and(|expiry| {
                expiry <= unix_now().saturating_add(OAUTH_REFRESH_LEAD_SECONDS)
            })
        }) {
            renewed = Some(self.renew_github_token(&state.refresh_token).await?);
        }
        let token = renewed
            .as_ref()
            .map_or(github_token, |renewed| renewed.access_token.as_str());
        let mut pair = match self.exchange_github_copilot_token(token).await {
            Err(OAuthExchangeFailure::Terminal { .. }) if renewed.is_none() && state.is_some() => {
                let Some(state) = state.as_ref() else {
                    return Err(OAuthExchangeFailure::Transient {
                        category: "invalid_response",
                        status: None,
                    });
                };
                let fresh = self.renew_github_token(&state.refresh_token).await?;
                let pair = self
                    .exchange_github_copilot_token(fresh.access_token.as_str())
                    .await?;
                renewed = Some(fresh);
                pair
            }
            other => other?,
        };
        // The refresh loop wakes before the GitHub token expires as well.
        let github_expiry = match renewed.as_ref() {
            Some(renewed) => renewed.expires_at,
            None => state.as_ref().and_then(|state| state.expires_at),
        };
        if let Some(expiry) = github_expiry.filter(|expiry| *expiry > unix_now()) {
            pair.expires_at_unix = pair.expires_at_unix.min(expiry);
        }
        Ok((pair, renewed))
    }

    /// Keeps a renewed GitHub token's refresh token and expiry in the session.
    /// The caller holds the control-plane mutation lock; a changed revision is
    /// left alone.
    pub(super) async fn persist_github_renewal(
        &self,
        provider: &StoredProvider,
        renewed: &RenewedGithubToken,
    ) -> Result<(), &'static str> {
        let current = self
            .0
            .database
            .providers()
            .await?
            .into_iter()
            .find(|candidate| candidate.id == provider.id);
        if current.is_none_or(|current| current.updated_at != provider.updated_at) {
            return Ok(());
        }
        let mut metadata = self
            .github_session(provider)
            .await
            .ok_or("GitHub session metadata is unavailable")?;
        let object = metadata
            .as_object_mut()
            .ok_or("invalid GitHub session metadata")?;
        object.insert(
            "githubRefreshToken".to_owned(),
            serde_json::json!(renewed.refresh_token.as_str()),
        );
        match renewed.expires_at {
            Some(expiry) => {
                object.insert("githubTokenExpiresAt".to_owned(), serde_json::json!(expiry));
            }
            None => {
                object.remove("githubTokenExpiresAt");
            }
        }
        let aad = format!("{}:oauth-session", provider.id);
        let session_ciphertext =
            encrypt_async(&metadata.to_string(), &aad, self.0.encryption_key.as_str()).await?;
        self.0
            .database
            .upsert_provider_session(&StoredProviderSession {
                provider_id: provider.id.clone(),
                provider: "github".to_owned(),
                session_ciphertext,
                revision: provider.updated_at,
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_public_copilot_client_id_decodes() {
        let client_id = decode_public_credential(GITHUB_COPILOT_CLIENT_ID_MASKED);
        assert_eq!(client_id.len(), 20);
        assert!(client_id.starts_with("Iv1."), "{client_id}");
    }
}
