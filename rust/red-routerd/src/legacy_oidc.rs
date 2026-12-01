//! Offline staging of the legacy OIDC sign-in settings (the `oidc*` keys of
//! `src/lib/db/settings.ts`, read by `src/app/api/auth/oidc/**`).
//!
//! The native browser OIDC login needs the identity provider's discovery
//! document (endpoints and JWKS), which an offline cutover cannot fetch. The
//! cutover therefore stages the legacy settings as one record encrypted with
//! the native storage key (the client secret decrypted with the legacy key
//! first, never stored in plain text), and an operator adopts it online
//! (`legacy_oidc_adoption`): discovery, the issuer check and the ordinary
//! OIDC configuration path.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::path::Path;

pub(crate) const CREATE_STAGED: &str = "CREATE TABLE IF NOT EXISTS redrouter_legacy_oidc_staged (id TEXT PRIMARY KEY, encrypted_record TEXT NOT NULL, adopted_at TEXT)";
pub(crate) const STAGED_ID: &str = "oidc";
/// The encryption context of the staged record.
pub(crate) const STAGED_AAD: &str = "legacy-oidc-settings";
/// The legacy default callback (`oidcRedirectPath`), also the native one.
pub(crate) const DEFAULT_REDIRECT_PATH: &str = "/api/auth/oidc/callback";

/// The legacy settings this stage consumes (`legacy_settings::CONSUMED`).
/// `oidcLastTestSucceededAt` only records the last test sign-in and is
/// dropped.
#[cfg(test)]
pub(crate) const KEYS: &[&str] = &[
    "oidcEnabled",
    "oidcDisablePasswordLogin",
    "oidcIssuer",
    "oidcClientId",
    "oidcClientSecret",
    "oidcScopes",
    "oidcRedirectPath",
    "oidcAllowedSubjects",
    "oidcRequiredClaims",
    "oidcLastTestSucceededAt",
];

#[derive(Debug, Default, Serialize)]
pub struct OidcStage {
    pub staged: bool,
}

/// The staged legacy settings, as the legacy routes read them.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct StagedOidc {
    pub(crate) enabled: bool,
    pub(crate) disable_password_login: bool,
    pub(crate) issuer: String,
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
    pub(crate) scopes: Vec<String>,
    pub(crate) redirect_path: String,
    pub(crate) allowed_subjects: Vec<String>,
    pub(crate) required_claims: Value,
}

impl StagedOidc {
    /// Legacy `hasOidcAccessPolicy`: the legacy router admitted identities
    /// only with required claims or allowed subjects configured.
    pub(crate) fn has_access_policy(&self) -> bool {
        !self.allowed_subjects.is_empty()
            || self
                .required_claims
                .as_object()
                .is_some_and(|claims| !claims.is_empty())
    }

    /// Whether anything worth adopting is configured.
    fn configured(&self) -> bool {
        self.enabled
            || !self.issuer.is_empty()
            || !self.client_id.is_empty()
            || !self.client_secret.is_empty()
            || self.has_access_policy()
    }
}

/// Legacy `getSettings` parsing: JSON when it parses, else the raw string.
fn parse_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

fn trimmed(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| text.trim().to_owned())
        .unwrap_or_default()
}

/// The staged record from the stored rows, with the legacy defaults.
fn staged_from(rows: &[(String, String)], storage_key: &str) -> Result<StagedOidc, &'static str> {
    let value = |key: &str| {
        rows.iter()
            .find(|(name, _)| name == key)
            .map(|(_, raw)| parse_value(raw))
    };
    let flag = |key: &str| value(key) == Some(Value::Bool(true));
    let strings = |key: &str| -> Option<Vec<String>> {
        value(key).and_then(|value| {
            value.as_array().map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|item| item.trim().to_owned())
                    .filter(|item| !item.is_empty())
                    .collect()
            })
        })
    };
    let stored_secret = trimmed(value("oidcClientSecret").as_ref());
    let client_secret = crate::product::decrypt(&stored_secret, Some(storage_key))
        .map_err(|_| "cannot decrypt the legacy OIDC client secret")?
        .trim()
        .to_owned();
    let redirect_path = value("oidcRedirectPath")
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| DEFAULT_REDIRECT_PATH.to_owned());
    Ok(StagedOidc {
        enabled: flag("oidcEnabled"),
        disable_password_login: flag("oidcDisablePasswordLogin"),
        issuer: trimmed(value("oidcIssuer").as_ref()),
        client_id: trimmed(value("oidcClientId").as_ref()),
        client_secret,
        scopes: strings("oidcScopes")
            .unwrap_or_else(|| ["openid", "profile", "email"].map(str::to_owned).to_vec()),
        redirect_path,
        allowed_subjects: strings("oidcAllowedSubjects").unwrap_or_default(),
        required_claims: value("oidcRequiredClaims")
            .unwrap_or_else(|| Value::Object(Default::default())),
    })
}

pub async fn stage(
    source: &Path,
    destination: &Path,
    storage_key: &str,
) -> Result<OidcStage, &'static str> {
    let source = std::fs::canonicalize(source).map_err(|_| "legacy database does not exist")?;
    let destination =
        std::fs::canonicalize(destination).map_err(|_| "destination database does not exist")?;
    if source == destination {
        return Err("legacy and destination databases must be different files");
    }
    let mut input = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(source).read_only(true),
    )
    .await
    .map_err(|_| "cannot open legacy database read-only")?;
    let read = async {
        let present: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='key_value'",
        )
        .fetch_one(&mut input)
        .await
        .map_err(|_| "cannot inspect legacy settings")?;
        if present == 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT key, value FROM key_value WHERE namespace = 'settings' AND key LIKE 'oidc%'",
        )
        .fetch_all(&mut input)
        .await
        .map_err(|_| "cannot read legacy OIDC settings")?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get::<String, _>("key")
                        .map_err(|_| "invalid legacy OIDC setting")?,
                    row.try_get::<Option<String>, _>("value")
                        .map_err(|_| "invalid legacy OIDC setting")?
                        .unwrap_or_default(),
                ))
            })
            .collect::<Result<Vec<_>, &'static str>>()
    }
    .await;
    let _ = input.close().await;
    let rows = read?;
    let staged = staged_from(&rows, storage_key)?;
    if !staged.configured() {
        return Ok(OidcStage::default());
    }
    let plaintext = zeroize::Zeroizing::new(
        serde_json::to_string(&staged).map_err(|_| "invalid legacy OIDC settings")?,
    );
    let encrypted = crate::control_plane::encrypt(plaintext.as_str(), STAGED_AAD, storage_key)?;
    let mut output = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(destination)
            .busy_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .map_err(|_| "cannot open destination database")?;
    let write = async {
        sqlx::query(CREATE_STAGED)
            .execute(&mut output)
            .await
            .map_err(|_| "cannot stage legacy OIDC settings")?;
        sqlx::query("INSERT INTO redrouter_legacy_oidc_staged (id, encrypted_record, adopted_at) VALUES (?, ?, NULL) ON CONFLICT (id) DO NOTHING")
            .bind(STAGED_ID)
            .bind(&encrypted)
            .execute(&mut output)
            .await
            .map_err(|_| "cannot stage legacy OIDC settings")?;
        Ok::<_, &'static str>(())
    }
    .await;
    let _ = output.close().await;
    write?;
    Ok(OidcStage { staged: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_rows_stage_like_the_legacy_settings_read_them() {
        let rows = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        let defaults = staged_from(&[], "unused").unwrap();
        assert!(!defaults.configured() && !defaults.has_access_policy());
        assert_eq!(defaults.scopes, ["openid", "profile", "email"]);
        assert_eq!(defaults.redirect_path, DEFAULT_REDIRECT_PATH);
        let staged = staged_from(
            &rows(&[
                ("oidcEnabled", "true"),
                ("oidcIssuer", "\" https://idp.example \""),
                ("oidcClientId", "\"dashboard\""),
                ("oidcClientSecret", "\"plain-secret\""),
                ("oidcAllowedSubjects", "[\" ana@example.com \", \"\", 3]"),
                ("oidcRedirectPath", "\"/custom/callback\""),
                ("oidcDisablePasswordLogin", "\"true\""),
            ]),
            "unused",
        )
        .unwrap();
        assert!(staged.enabled && staged.configured() && staged.has_access_policy());
        assert!(!staged.disable_password_login);
        assert_eq!(staged.issuer, "https://idp.example");
        assert_eq!(staged.client_secret, "plain-secret");
        assert_eq!(staged.allowed_subjects, ["ana@example.com"]);
        assert_eq!(staged.redirect_path, "/custom/callback");
        let claims_only = staged_from(
            &rows(&[("oidcRequiredClaims", r#"{"groups":["ops"]}"#)]),
            "unused",
        )
        .unwrap();
        assert!(claims_only.has_access_policy());
    }
}
