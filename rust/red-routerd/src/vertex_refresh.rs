//! Vertex AI bearer mint (legacy `open-sse/executors/vertex.ts`
//! `getAccessToken`).
//!
//! The refresh credential is the service-account key file. Each refresh
//! signs a fresh assertion and exchanges it at the Google token endpoint.
//! The key file is the refresh credential again, and the bearer is held for
//! an hour from the mint (the legacy cache lifetime, whatever `expires_in`
//! says). The legacy throws on every failed mint and has no terminal
//! outcome: a refused exchange stays transient here too. Only a key file
//! that cannot sign is terminal, since no retry can succeed.
use super::*;

fn transient(category: &'static str, status: Option<u16>) -> OAuthExchangeFailure {
    OAuthExchangeFailure::Transient { category, status }
}

impl ControlPlane {
    pub(super) async fn exchange_vertex_token(
        &self,
        service_account: &str,
    ) -> Result<OAuthTokenPair, OAuthExchangeFailure> {
        let terminal = || OAuthExchangeFailure::Terminal {
            code: "invalid_service_account".to_owned(),
            // Refused before any call: reported as a bad request.
            status: 400,
        };
        let key =
            crate::google_service_account::parse_key(service_account).map_err(|_| terminal())?;
        let now = unix_time_seconds()
            .ok()
            .and_then(|value| i64::try_from(value).ok())
            .ok_or_else(|| transient("invalid_response", None))?;
        let assertion = crate::google_service_account::sign_assertion(
            &key,
            &crate::google_service_account::AssertionShape {
                scope: crate::vertex::OAUTH_SCOPE,
                legacy_vertex: true,
            },
            now,
        )
        .map_err(|_| terminal())?;
        let exchanged = crate::google_service_account::exchange(
            &self.0.oauth_refresh_client,
            self.0.oauth_refresh.vertex_endpoint.clone(),
            assertion.as_str(),
            OAUTH_REFRESH_MAX_BODY_BYTES,
        )
        .await
        .map_err(|error| match error {
            crate::google_service_account::ExchangeError::Unavailable { timeout } => {
                transient(if timeout { "timeout" } else { "unavailable" }, None)
            }
            crate::google_service_account::ExchangeError::Rejected { status } => transient(
                if status == 429 {
                    "rate_limited"
                } else if status >= 500 {
                    "upstream_error"
                } else {
                    "request_rejected"
                },
                Some(status),
            ),
            crate::google_service_account::ExchangeError::Unreadable { status }
            | crate::google_service_account::ExchangeError::Invalid { status } => {
                transient("invalid_response", Some(status))
            }
        })?;
        Ok(OAuthTokenPair {
            access_token: Zeroizing::new(validate_oauth_token(&exchanged.access_token)?),
            refresh_token: Zeroizing::new(service_account.to_owned()),
            expires_at_unix: now
                .saturating_add(crate::google_service_account::ASSERTION_LIFETIME_SECONDS),
        })
    }
}
