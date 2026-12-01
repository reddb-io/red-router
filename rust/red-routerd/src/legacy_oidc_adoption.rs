//! Online adoption of the legacy OIDC settings the cutover staged
//! (`legacy_oidc`): discovery of the legacy issuer (whose document must name
//! the same issuer), then the ordinary OIDC configuration path with the
//! discovered endpoints and JWKS, the legacy client, scopes and claim
//! policy. When the legacy router admitted identities (allowed subjects or
//! required claims), adoption also turns on `oidc_jit_admin` unless the
//! operator opts out, since the legacy router signed every such identity in
//! as the instance admin.
use super::*;
use crate::legacy_oidc::{StagedOidc, DEFAULT_REDIRECT_PATH, STAGED_AAD, STAGED_ID};
use axum::body::Bytes;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdoptInput {
    /// The dashboard's public origin; the request's `Origin` when absent.
    public_origin: Option<String>,
    /// The bearer-token audience; the legacy client id when absent.
    audience: Option<String>,
    /// `false` keeps `oidc_jit_admin` off.
    jit_admin: Option<bool>,
}

enum OidcAdoptionError {
    Unavailable,
    Adopted,
    Input(&'static str),
    Refused(&'static str),
    Discovery,
    Runtime,
}

impl ControlPlane {
    /// The staged record and when it was adopted.
    async fn staged_legacy_oidc(&self) -> Result<(StagedOidc, Option<String>), OidcAdoptionError> {
        if !self.0.database.is_sqlite().await {
            return Err(OidcAdoptionError::Unavailable);
        }
        let pool = self
            .0
            .database
            .sql_pool()
            .ok_or(OidcAdoptionError::Unavailable)?;
        let present: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='redrouter_legacy_oidc_staged'",
        )
        .fetch_one(pool)
        .await
        .map_err(|_| OidcAdoptionError::Unavailable)?;
        if present != 1 {
            return Err(OidcAdoptionError::Unavailable);
        }
        let (encrypted, adopted_at) = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT encrypted_record, adopted_at FROM redrouter_legacy_oidc_staged WHERE id = $1",
        )
        .bind(STAGED_ID)
        .fetch_optional(pool)
        .await
        .map_err(|_| OidcAdoptionError::Unavailable)?
        .ok_or(OidcAdoptionError::Unavailable)?;
        let plaintext = decrypt_async(&encrypted, STAGED_AAD, self.0.encryption_key.as_str())
            .await
            .map_err(|_| OidcAdoptionError::Runtime)?;
        let staged = serde_json::from_str(plaintext.as_str())
            .map_err(|_| OidcAdoptionError::Refused("invalid staged legacy OIDC settings"))?;
        Ok((staged, adopted_at))
    }

    async fn adopt_legacy_oidc(
        &self,
        input: AdoptInput,
        request_origin: Option<String>,
        actor: &str,
    ) -> Result<serde_json::Value, OidcAdoptionError> {
        let (staged, adopted_at) = self.staged_legacy_oidc().await?;
        if adopted_at.is_some() {
            return Err(OidcAdoptionError::Adopted);
        }
        if staged.issuer.is_empty() {
            return Err(OidcAdoptionError::Refused(
                "the legacy OIDC settings have no issuer",
            ));
        }
        if staged.client_id.is_empty() || staged.client_secret.is_empty() {
            return Err(OidcAdoptionError::Refused(
                "the legacy OIDC settings have no client id or secret",
            ));
        }
        let public_origin = input
            .public_origin
            .or(request_origin)
            .ok_or(OidcAdoptionError::Input("public_origin is required"))?;
        let required_claims: BTreeMap<String, Vec<String>> =
            serde_json::from_value(staged.required_claims.clone()).map_err(|_| {
                OidcAdoptionError::Refused("the legacy OIDC required claims are invalid")
            })?;
        let discovery = crate::oidc::discover(&staged.issuer, self.0.allow_private)
            .await
            .map_err(|error| {
                if error.contains("request")
                    || error.contains("DNS")
                    || error.contains("unavailable")
                    || error.contains("timed out")
                {
                    OidcAdoptionError::Discovery
                } else {
                    OidcAdoptionError::Refused(error)
                }
            })?;
        let view = self
            .configure_oidc(OidcInput {
                enabled: staged.enabled,
                issuer: discovery.issuer,
                audience: input.audience.unwrap_or_else(|| staged.client_id.clone()),
                jwks_uri: discovery.jwks_uri,
                required_claims,
                allowed_subjects: staged.allowed_subjects.clone(),
                browser: Some(OidcBrowserInput {
                    public_origin: public_origin.clone(),
                    client_id: staged.client_id.clone(),
                    client_secret: Some(staged.client_secret.clone()),
                    authorization_endpoint: discovery.authorization_endpoint,
                    token_endpoint: discovery.token_endpoint,
                    scopes: staged.scopes.clone(),
                }),
                clear_browser: false,
            })
            .await
            .map_err(|error| {
                if is_runtime_error(error) {
                    OidcAdoptionError::Runtime
                } else {
                    OidcAdoptionError::Refused(error)
                }
            })?;
        let jit_admin = staged.has_access_policy() && input.jit_admin != Some(false);
        if jit_admin {
            self.configure_global_setting_as(
                crate::global_settings::OIDC_JIT_ADMIN,
                serde_json::Value::Bool(true),
                actor,
            )
            .await
            .map_err(|_| OidcAdoptionError::Runtime)?;
        }
        if let Some(pool) = self.0.database.sql_pool() {
            sqlx::query("UPDATE redrouter_legacy_oidc_staged SET adopted_at = $1 WHERE id = $2")
                .bind(
                    unix_time_ms()
                        .map_err(|_| OidcAdoptionError::Runtime)?
                        .to_string(),
                )
                .bind(STAGED_ID)
                .execute(pool)
                .await
                .map_err(|_| OidcAdoptionError::Runtime)?;
        }
        self.record_audit_event(
            AuditContext {
                action: "legacy_oidc.adopt",
                actor,
                tenant_id: "red",
                target: "oidc",
                resource_type: "oidc",
            },
            None,
            Some(&serde_json::json!({"issuer": staged.issuer, "jit_admin": jit_admin})),
        )
        .await;
        let callback_uri = format!(
            "{}{DEFAULT_REDIRECT_PATH}",
            public_origin.trim_end_matches('/')
        );
        let mut notices = Vec::new();
        if staged.redirect_path != DEFAULT_REDIRECT_PATH {
            notices.push(format!(
                "The legacy callback path {} is not served natively: register {callback_uri} with the identity provider.",
                staged.redirect_path
            ));
        }
        if staged.disable_password_login {
            notices.push(
                "oidcDisablePasswordLogin is not adopted: the native dashboard keeps its admin-key sign-in."
                    .to_owned(),
            );
        }
        if !staged.has_access_policy() {
            notices.push(
                "The legacy settings have no allowed subjects or required claims, so the legacy router admitted no one; bind identities explicitly."
                    .to_owned(),
            );
        }
        Ok(serde_json::json!({
            "oidc": view,
            "jit_admin": jit_admin,
            "callback_uri": callback_uri,
            "notices": notices,
        }))
    }
}

fn adoption_failure(error: OidcAdoptionError) -> Response {
    match error {
        OidcAdoptionError::Unavailable => api_error_code(
            StatusCode::NOT_FOUND,
            "No staged legacy OIDC settings",
            "legacy_unavailable",
        ),
        OidcAdoptionError::Adopted => api_error_code(
            StatusCode::CONFLICT,
            "The legacy OIDC settings are already adopted",
            "legacy_oidc_adopted",
        ),
        OidcAdoptionError::Input(message) => {
            api_error_code(StatusCode::BAD_REQUEST, message, "invalid_request")
        }
        OidcAdoptionError::Refused(reason) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error":"Legacy OIDC settings require migration",
                "code":"legacy_oidc_refused",
                "reason":reason,
            })),
        )
            .into_response(),
        OidcAdoptionError::Discovery => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "OIDC discovery unavailable",
        ),
        OidcAdoptionError::Runtime => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "OIDC storage or JWKS unavailable",
        ),
    }
}

/// `GET /api/admin/legacy-oidc`: the staged legacy settings, never the
/// client secret.
pub async fn get(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    match control.staged_legacy_oidc().await {
        Ok((staged, adopted_at)) => {
            let has_access_policy = staged.has_access_policy();
            (
                [(header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({"legacy_oidc": {
                    "enabled": staged.enabled,
                    "issuer": staged.issuer,
                    "client_id": staged.client_id,
                    "has_client_secret": !staged.client_secret.is_empty(),
                    "scopes": staged.scopes,
                    "redirect_path": staged.redirect_path,
                    "allowed_subjects": staged.allowed_subjects,
                    "required_claims": staged.required_claims,
                    "disable_password_login": staged.disable_password_login,
                    "has_access_policy": has_access_policy,
                    "adopted": adopted_at.is_some(),
                }})),
            )
                .into_response()
        }
        Err(error) => adoption_failure(error),
    }
}

/// `POST /api/admin/legacy-oidc/adopt`: configure the native OIDC login from
/// the staged legacy settings.
pub async fn adopt(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let input = if body.iter().all(u8::is_ascii_whitespace) {
        AdoptInput::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(input) => input,
            Err(_) => {
                return adoption_failure(OidcAdoptionError::Input("Invalid adoption request"))
            }
        }
    };
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    match control.adopt_legacy_oidc(input, origin, &actor).await {
        Ok(view) => Json(view).into_response(),
        Err(error) => adoption_failure(error),
    }
}
