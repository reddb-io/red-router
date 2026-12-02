//! Muse Code key remint (legacy `open-sse/services/tokenRefresh/providers/museCode.ts`
//! `refreshMuseCodeToken` and `open-sse/services/museCodeAuth.ts` `mintMuseApiKey`).
//!
//! Muse Code has no refresh-token grant: the durable `dca:` device token (the
//! stored refresh credential) mints the inference key again. The device token
//! stays the refresh credential, the minted key becomes the bearer, and the
//! answer's base URL, identity and subscription fields replace the session's.
//! A device token the mint rejects (401) needs a new device login.
use super::*;

fn transient(category: &'static str, status: Option<u16>) -> OAuthExchangeFailure {
    OAuthExchangeFailure::Transient { category, status }
}

impl ControlPlane {
    pub(super) async fn exchange_muse_code_token(
        &self,
        dca_token: &str,
    ) -> Result<(OAuthTokenPair, crate::muse_code::Minted), OAuthExchangeFailure> {
        let dca_token = validate_oauth_token(dca_token.trim())?;
        if !crate::muse_code::is_dca_token(&dca_token) {
            return Err(transient("invalid_credentials", None));
        }
        let mut request = self
            .0
            .oauth_refresh_client
            .post(self.0.oauth_refresh.muse_code_endpoint.clone())
            .bearer_auth(dca_token.as_str())
            .body(crate::muse_code::mint_body(&dca_token).to_string());
        for (name, value) in crate::muse_code::mint_headers() {
            request = request.header(name, value);
        }
        let response = request.send().await.map_err(|error| {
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
            if oauth_terminal_error("muse-code", status, "") {
                let code = oauth_error_code(&value);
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
        let minted = crate::muse_code::parse_mint(&value)
            .ok_or_else(|| transient("invalid_response", Some(status)))?;
        let access_token = validate_oauth_token(&minted.api_key)?;
        if reqwest::header::HeaderValue::from_str(&access_token).is_err() {
            return Err(transient("invalid_response", Some(status)));
        }
        let now = unix_time_seconds()
            .ok()
            .and_then(|value| i64::try_from(value).ok())
            .ok_or_else(|| transient("invalid_response", Some(status)))?;
        Ok((
            OAuthTokenPair {
                access_token: Zeroizing::new(access_token),
                refresh_token: Zeroizing::new(dca_token),
                expires_at_unix: now.saturating_add(crate::muse_code::MINTED_KEY_LIFETIME_SECONDS),
            },
            minted,
        ))
    }

    /// Keeps the mint's account fields in the session. The caller holds the
    /// control-plane mutation lock; a changed revision is left alone. The
    /// connection keeps the Responses endpoint it was adopted with.
    pub(super) async fn persist_muse_code_mint(
        &self,
        provider: &StoredProvider,
        minted: &crate::muse_code::Minted,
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
        let aad = format!("{}:oauth-session", provider.id);
        let stored = self
            .0
            .database
            .provider_sessions()
            .await?
            .into_iter()
            .find(|session| {
                session.provider_id == provider.id
                    && session.revision == provider.updated_at
                    && session.provider == "muse-code"
            });
        let mut metadata = match stored {
            Some(session) => {
                let plaintext = decrypt_async(
                    &session.session_ciphertext,
                    &aad,
                    self.0.encryption_key.as_str(),
                )
                .await?;
                serde_json::from_str::<serde_json::Value>(plaintext.as_str())
                    .map_err(|_| "invalid Muse Code session metadata")?
            }
            None => serde_json::json!({"museCode": {}}),
        };
        let session = metadata
            .as_object_mut()
            .ok_or("invalid Muse Code session metadata")?
            .entry("museCode")
            .or_insert_with(|| serde_json::json!({}));
        let fields = session
            .as_object_mut()
            .ok_or("invalid Muse Code session metadata")?;
        crate::muse_code::merge_minted(fields, minted);
        let session_ciphertext =
            encrypt_async(&metadata.to_string(), &aad, self.0.encryption_key.as_str()).await?;
        self.0
            .database
            .upsert_provider_session(&StoredProviderSession {
                provider_id: provider.id.clone(),
                provider: "muse-code".to_owned(),
                session_ciphertext,
                revision: provider.updated_at,
            })
            .await
    }
}
