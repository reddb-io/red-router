//! Kiro session refresh (legacy `open-sse/services/tokenRefresh/providers/kiro.ts`
//! `refreshKiroToken` and `KiroExecutor.refreshCredentials`).
//!
//! The session (`{"kiro": {…}}`) decides the grant ([`crate::kiro::refresh_plan`]):
//! an External IdP login refreshes at its IdP token endpoint, an AWS SSO OIDC
//! login at `oidc.{region}.amazonaws.com/token` and any other login at the
//! Kiro social endpoint. A refused OIDC client that is not a terminal grant
//! error is re-registered once and the refresh retried with the new client,
//! which then replaces the old one in the session.
use super::*;

/// An OIDC client registered during a refresh.
pub(super) struct KiroClient {
    client_id: String,
    client_secret: String,
    expires_at: Option<serde_json::Value>,
}

fn unix_now() -> i64 {
    unix_time_seconds()
        .ok()
        .and_then(|value| i64::try_from(value).ok())
        .unwrap_or_default()
}

fn transient(category: &'static str, status: Option<u16>) -> OAuthExchangeFailure {
    OAuthExchangeFailure::Transient { category, status }
}

fn rejected(status: u16) -> OAuthExchangeFailure {
    transient(
        if status == 429 {
            "rate_limited"
        } else if status >= 500 {
            "upstream_error"
        } else {
            "request_rejected"
        },
        Some(status),
    )
}

impl ControlPlane {
    async fn kiro_session(&self, provider: &StoredProvider) -> Option<serde_json::Value> {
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
                    && session.provider == "kiro"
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

    /// The URL of a Kiro refresh call: the real endpoint, or the test
    /// server's `/kiro-{name}` path.
    fn kiro_endpoint(
        &self,
        real: &str,
        test_path: &str,
    ) -> Result<reqwest::Url, OAuthExchangeFailure> {
        match self.0.oauth_refresh.kiro_test_endpoint.as_ref() {
            Some(base) => {
                let mut url = base.clone();
                url.set_path(test_path);
                url.set_query(None);
                url.set_fragment(None);
                Ok(url)
            }
            None => {
                reqwest::Url::parse(real).map_err(|_| transient("oauth_client_unconfigured", None))
            }
        }
    }

    async fn kiro_post(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<(u16, serde_json::Value), OAuthExchangeFailure> {
        let response = request
            .header(header::ACCEPT, "application/json")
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
        Ok((
            status,
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
        ))
    }

    fn kiro_tokens(
        &self,
        value: &serde_json::Value,
        external_idp: bool,
        refresh_token: &str,
        status: u16,
    ) -> Result<OAuthTokenPair, OAuthExchangeFailure> {
        let refreshed = crate::kiro::parse_refresh(value, external_idp, refresh_token, unix_now())
            .ok_or_else(|| transient("invalid_response", Some(status)))?;
        Ok(OAuthTokenPair {
            access_token: Zeroizing::new(validate_oauth_token(&refreshed.access_token)?),
            refresh_token: Zeroizing::new(validate_oauth_token(&refreshed.refresh_token)?),
            expires_at_unix: refreshed.expires_at_unix,
        })
    }

    /// Legacy `refreshKiroToken`: the new tokens and, when the OIDC client was
    /// re-registered, the client to keep.
    pub(super) async fn exchange_kiro_token(
        &self,
        provider: &StoredProvider,
        refresh_token: &str,
    ) -> Result<(OAuthTokenPair, Option<KiroClient>), OAuthExchangeFailure> {
        let refresh_token = validate_oauth_token(refresh_token)?;
        let session = self
            .kiro_session(provider)
            .await
            .ok_or_else(|| transient("session_unavailable", None))?;
        let kiro = session
            .get("kiro")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| transient("session_unavailable", None))?;
        let plan = crate::kiro::refresh_plan(&refresh_token, kiro)
            .map_err(|_| transient("oauth_client_unconfigured", None))?;
        let client = &self.0.oauth_refresh_client;
        match plan {
            crate::kiro::RefreshPlan::ExternalIdp { endpoint, body } => {
                let url = self.kiro_endpoint(&endpoint, "/kiro-idp")?;
                let (status, value) = self
                    .kiro_post(
                        client
                            .post(url)
                            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                            .body(body),
                    )
                    .await?;
                if !(200..300).contains(&status) {
                    if let Some(code) = crate::kiro::terminal_refresh_error(&value, true) {
                        return Err(OAuthExchangeFailure::Terminal { code, status });
                    }
                    return Err(rejected(status));
                }
                Ok((
                    self.kiro_tokens(&value, true, &refresh_token, status)?,
                    None,
                ))
            }
            crate::kiro::RefreshPlan::Social => {
                let url = self.kiro_endpoint(crate::kiro::SOCIAL_REFRESH_URL, "/kiro-social")?;
                let (status, value) = self
                    .kiro_post(
                        client
                            .post(url)
                            .json(&serde_json::json!({"refreshToken": refresh_token})),
                    )
                    .await?;
                if !(200..300).contains(&status) {
                    if let Some(code) = crate::kiro::terminal_refresh_error(&value, false) {
                        return Err(OAuthExchangeFailure::Terminal { code, status });
                    }
                    return Err(rejected(status));
                }
                Ok((
                    self.kiro_tokens(&value, false, &refresh_token, status)?,
                    None,
                ))
            }
            crate::kiro::RefreshPlan::AwsOidc {
                region,
                client_id,
                client_secret,
            } => {
                let token_url = self.kiro_endpoint(
                    &format!("https://oidc.{region}.amazonaws.com/token"),
                    "/kiro-oidc/token",
                )?;
                let (status, value) = self
                    .kiro_post(client.post(token_url.clone()).json(
                        &crate::kiro::oidc_refresh_body(&client_id, &client_secret, &refresh_token),
                    ))
                    .await?;
                if (200..300).contains(&status) {
                    return Ok((
                        self.kiro_tokens(&value, false, &refresh_token, status)?,
                        None,
                    ));
                }
                if let Some(code) = crate::kiro::terminal_refresh_error(&value, false) {
                    return Err(OAuthExchangeFailure::Terminal { code, status });
                }
                // The client credentials may have lapsed: register a fresh client
                // and retry once.
                let register_url = self.kiro_endpoint(
                    &format!("https://oidc.{region}.amazonaws.com/client/register"),
                    "/kiro-oidc/client/register",
                )?;
                let Ok((register_status, registered)) = self
                    .kiro_post(
                        client
                            .post(register_url)
                            .json(&crate::kiro::oidc_register_body()),
                    )
                    .await
                else {
                    return Err(rejected(status));
                };
                let text = |key: &str| {
                    registered
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .filter(|value| {
                            !value.is_empty()
                                && value.len() <= 8192
                                && !value.chars().any(char::is_control)
                        })
                        .map(str::to_owned)
                };
                let (Some(new_id), Some(new_secret)) = (text("clientId"), text("clientSecret"))
                else {
                    return Err(rejected(status));
                };
                if !(200..300).contains(&register_status) {
                    return Err(rejected(status));
                }
                let Ok((retry_status, retried)) = self
                    .kiro_post(client.post(token_url).json(&crate::kiro::oidc_refresh_body(
                        &new_id,
                        &new_secret,
                        &refresh_token,
                    )))
                    .await
                else {
                    return Err(rejected(status));
                };
                if !(200..300).contains(&retry_status) {
                    return Err(rejected(status));
                }
                let tokens = self.kiro_tokens(&retried, false, &refresh_token, retry_status)?;
                Ok((
                    tokens,
                    Some(KiroClient {
                        client_id: new_id,
                        client_secret: new_secret,
                        expires_at: registered
                            .get("clientSecretExpiresAt")
                            .filter(|value| value.is_number())
                            .cloned(),
                    }),
                ))
            }
        }
    }

    /// Keeps a re-registered OIDC client in the session. The caller holds the
    /// control-plane mutation lock; a changed revision is left alone.
    pub(super) async fn persist_kiro_client(
        &self,
        provider: &StoredProvider,
        client: &KiroClient,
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
            .kiro_session(provider)
            .await
            .ok_or("Kiro session metadata is unavailable")?;
        let kiro = metadata
            .get_mut("kiro")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or("invalid Kiro session metadata")?;
        kiro.insert("clientId".to_owned(), serde_json::json!(client.client_id));
        kiro.insert(
            "clientSecret".to_owned(),
            serde_json::json!(client.client_secret),
        );
        match client.expires_at.as_ref() {
            Some(expiry) => {
                kiro.insert("clientSecretExpiresAt".to_owned(), expiry.clone());
            }
            None => {
                kiro.remove("clientSecretExpiresAt");
            }
        }
        let aad = format!("{}:oauth-session", provider.id);
        let session_ciphertext =
            encrypt_async(&metadata.to_string(), &aad, self.0.encryption_key.as_str()).await?;
        self.0
            .database
            .upsert_provider_session(&StoredProviderSession {
                provider_id: provider.id.clone(),
                provider: "kiro".to_owned(),
                session_ciphertext,
                revision: provider.updated_at,
            })
            .await
    }

    /// The Cursor sessions whose account turned privacy (ghost) mode off
    /// (legacy `providerSpecificData.ghostMode === false`): their turns go to
    /// the non-privacy agent host.
    pub(super) async fn cursor_ghost_off(
        &self,
    ) -> Result<std::collections::HashSet<(String, i64)>, &'static str> {
        let mut accounts = std::collections::HashSet::new();
        for record in self.0.database.provider_sessions().await? {
            if record.provider != "cursor" {
                continue;
            }
            let aad = format!("{}:oauth-session", record.provider_id);
            let metadata = decrypt_async(
                &record.session_ciphertext,
                &aad,
                self.0.encryption_key.as_str(),
            )
            .await?;
            let session: serde_json::Value =
                serde_json::from_str(metadata.as_str()).unwrap_or_default();
            if session["cursor"]["ghostMode"] == serde_json::Value::Bool(false) {
                accounts.insert((record.provider_id, record.revision));
            }
        }
        Ok(accounts)
    }

    /// The request settings of each Kiro session (auth method and profile ARN).
    pub(super) async fn kiro_accounts(
        &self,
    ) -> Result<HashMap<(String, i64), Arc<crate::kiro::KiroAccount>>, &'static str> {
        let mut accounts = HashMap::new();
        for record in self.0.database.provider_sessions().await? {
            if record.provider != "kiro" {
                continue;
            }
            let aad = format!("{}:oauth-session", record.provider_id);
            let metadata = decrypt_async(
                &record.session_ciphertext,
                &aad,
                self.0.encryption_key.as_str(),
            )
            .await?;
            let session: serde_json::Value =
                serde_json::from_str(metadata.as_str()).unwrap_or_default();
            accounts.insert(
                (record.provider_id, record.revision),
                Arc::new(crate::kiro::KiroAccount::from_session(&session)),
            );
        }
        Ok(accounts)
    }
}
