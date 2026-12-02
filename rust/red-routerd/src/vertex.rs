//! Vertex AI account (legacy `vertex` and `vertex-partner` providers,
//! `open-sse/executors/vertex.ts`).
//!
//! A service-account account keeps the key file as its refresh credential.
//! The OAuth refresh mints the bearer with an RS256 assertion
//! (`google_service_account`), like the legacy `getAccessToken`: the scopes
//! of `VERTEX_OAUTH_SCOPES`, `sub` repeating the issuer, the key id in the
//! header, and an access token held for an hour from the mint whatever the
//! endpoint reports. The legacy mints on demand and reuses the token until
//! 60 seconds before that hour. Natively, the background refresh renews it
//! within the refresh lead (five minutes) before then, so the bearer is
//! renewed earlier, never later.
//!
//! The project and region follow the legacy `buildUrl`. The key file's
//! `project_id` wins over the connection's project (`project_id`, then
//! `providerSpecificData.projectId` or `.project`). The region is
//! `providerSpecificData.region`, else `us-central1`. A Gemini model is
//! served at the project-scoped publisher endpoint on the global host.
use crate::google_service_account::{self, KeyError};
use zeroize::Zeroizing;

/// Legacy `VERTEX_OAUTH_SCOPES`, space separated as the assertion carries them.
pub(crate) const OAUTH_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/generative-language.retriever";
/// The legacy default region.
pub(crate) const DEFAULT_REGION: &str = "us-central1";
/// The bearer an adopted account holds until its first mint; it is expired
/// at once, so it is never sent.
pub(crate) const PENDING_ACCESS_TOKEN: &str = "vertex-access-token-pending";
/// The provider name the native account carries in its OAuth row.
pub(crate) const OAUTH_PROVIDER: &str = "vertex";

/// The project-scoped Gemini publisher base the Gemini protocol appends
/// `/{model}:generateContent` (or `:streamGenerateContent?alt=sse`) to
/// (legacy `buildProjectScopedVertexUrl`).
pub(crate) fn gemini_base_url(project: &str, region: &str) -> String {
    format!(
        "https://aiplatform.googleapis.com/v1/projects/{project}/locations/{region}/publishers/google/models"
    )
}

/// A project id as a URL path segment: Google project ids, including the
/// domain-scoped `example.com:project` form.
pub(crate) fn valid_project(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b':' | b'_'))
}

/// A region as a URL path segment and a host label (`us-central1`,
/// `europe-west4`, `global`).
pub(crate) fn valid_region(value: &str) -> bool {
    (1..=63).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// A legacy service-account connection ready to adopt.
pub(crate) struct Adopted {
    /// The key file, compacted (the refresh credential).
    pub(crate) service_account: Zeroizing<String>,
    pub(crate) project: String,
    pub(crate) region: String,
    pub(crate) client_email: String,
}

impl Adopted {
    /// The session the account keeps beside its credentials.
    pub(crate) fn session(&self) -> serde_json::Value {
        serde_json::json!({"vertex":{"projectId":self.project,"region":self.region}})
    }
}

/// Read a legacy Vertex connection: its credential (`api_key`, a
/// service-account key file), the connection project and the remaining
/// provider data (the model rules already taken out).
pub(crate) fn adopt(
    credential: &str,
    connection_project: Option<&str>,
    specific: &serde_json::Map<String, serde_json::Value>,
) -> Result<Adopted, &'static str> {
    // Legacy execute trims a pasted credential.
    let credential = credential.trim();
    if google_service_account::is_express_api_key(credential) {
        return Err("legacy Vertex Express API key requires migration");
    }
    let key = google_service_account::parse_key(credential).map_err(|error| match error {
        KeyError::OAuthClient => {
            "legacy Vertex credential is an OAuth client, not a service account"
        }
        KeyError::NotJson | KeyError::MissingFields => "legacy Vertex service account is invalid",
    })?;
    if key.client_email.len() > 320 || key.client_email.chars().any(char::is_control) {
        return Err("legacy Vertex service account is invalid");
    }
    // The key must sign: a key that cannot would fail every mint.
    google_service_account::sign_assertion(
        &key,
        &google_service_account::AssertionShape {
            scope: OAUTH_SCOPE,
            legacy_vertex: true,
        },
        0,
    )
    .map_err(|_| "legacy Vertex service account key is invalid")?;
    if specific
        .keys()
        .any(|name| !matches!(name.as_str(), "projectId" | "project" | "region"))
    {
        return Err("legacy Vertex configuration requires migration");
    }
    let optional = |name: &str| -> Result<Option<&str>, &'static str> {
        match specific.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(value)) => {
                Ok(Some(value.as_str()).filter(|value| !value.is_empty()))
            }
            Some(_) => Err("invalid legacy Vertex configuration"),
        }
    };
    // Legacy `projectIdFromServiceAccount || configuredVertexProjectId`.
    let configured = connection_project
        .filter(|value| !value.is_empty())
        .or(optional("projectId")?)
        .or(optional("project")?);
    let project = key
        .project_id
        .clone()
        .or(configured.map(str::to_owned))
        .ok_or("legacy Vertex project is missing")?;
    if !valid_project(&project) {
        return Err("invalid legacy Vertex project");
    }
    let region = optional("region")?
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_REGION)
        .to_owned();
    if !valid_region(&region) {
        return Err("invalid legacy Vertex region");
    }
    // The key file is kept compact: the refresh credential holds no control
    // characters (the private key's line breaks stay escaped).
    let value: serde_json::Value =
        serde_json::from_str(credential).map_err(|_| "legacy Vertex service account is invalid")?;
    let service_account = Zeroizing::new(
        serde_json::to_string(&value).map_err(|_| "legacy Vertex service account is invalid")?,
    );
    if service_account.len() > 8192 {
        return Err("legacy Vertex service account is too large");
    }
    Ok(Adopted {
        service_account,
        project,
        region,
        client_email: key.client_email,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google_service_account::test_support::test_key_pair;

    fn key_file(pem: &str, project: Option<&str>) -> String {
        let mut value = serde_json::json!({
            "type":"service_account",
            "private_key_id":"kid-1",
            "private_key":pem,
            "client_email":"svc@sa-project.iam.gserviceaccount.com",
            "token_uri":"https://oauth2.googleapis.com/token",
        });
        if let Some(project) = project {
            value["project_id"] = serde_json::json!(project);
        }
        serde_json::to_string_pretty(&value).expect("key file")
    }

    fn specific(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        value.as_object().expect("object").clone()
    }

    #[test]
    fn the_scope_is_the_legacy_scope_list() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("vertex_oracle.json")).expect("oracle");
        let mint = cases["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .find(|case| case["kind"] == "mint")
            .expect("mint");
        let scopes: Vec<&str> = mint["scopes"]
            .as_array()
            .expect("scopes")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_eq!(OAUTH_SCOPE, scopes.join(" "));
    }

    // Legacy buildUrl for a Gemini model: the key file's project wins, then
    // the connection's, and the region defaults to us-central1.
    #[test]
    fn the_project_and_region_follow_the_legacy_url() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("vertex_oracle.json")).expect("oracle");
        let (pem, _) = test_key_pair();
        let urls = cases["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .filter(|case| {
                case["kind"] == "url"
                    && case["model"] == "gemini-2.5-pro"
                    && case["stream"] == false
                    && case["set"]
                        .as_str()
                        .is_some_and(|set| set.starts_with("sa"))
            })
            .collect::<Vec<_>>();
        assert_eq!(urls.len(), 4);
        for case in urls {
            let legacy_key: serde_json::Value =
                serde_json::from_str(case["credentials"]["apiKey"].as_str().expect("key"))
                    .expect("key JSON");
            let file = key_file(&pem, legacy_key["project_id"].as_str());
            let data = case["credentials"]
                .get("providerSpecificData")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let outcome = adopt(&file, None, &specific(data));
            if case["set"] == "saNothing" {
                // The legacy falls back to `unknown-project`, which no
                // request can reach: adoption refuses it instead.
                assert_eq!(
                    case["url"]
                        .as_str()
                        .map(|url| url.contains("/projects/unknown-project/")),
                    Some(true)
                );
                assert_eq!(outcome.err(), Some("legacy Vertex project is missing"));
                continue;
            }
            let adopted = outcome.expect("adopted");
            assert_eq!(
                format!(
                    "{}/gemini-2.5-pro:generateContent",
                    gemini_base_url(&adopted.project, &adopted.region)
                ),
                case["url"].as_str().expect("url"),
                "{}",
                case["set"]
            );
        }
    }

    #[test]
    fn adoption_refuses_what_it_cannot_carry() {
        let (pem, _) = test_key_pair();
        let file = key_file(&pem, Some("sa-project"));
        assert_eq!(
            adopt("AIzaSyExpress", None, &specific(serde_json::json!({}))).err(),
            Some("legacy Vertex Express API key requires migration")
        );
        assert_eq!(
            adopt(
                r#"{"web":{"client_id":"x"}}"#,
                None,
                &specific(serde_json::json!({}))
            )
            .err(),
            Some("legacy Vertex credential is an OAuth client, not a service account")
        );
        assert_eq!(
            adopt(
                &key_file("not a key", Some("p")),
                None,
                &specific(serde_json::json!({}))
            )
            .err(),
            Some("legacy Vertex service account key is invalid")
        );
        assert_eq!(
            adopt(&file, None, &specific(serde_json::json!({"location":"x"}))).err(),
            Some("legacy Vertex configuration requires migration")
        );
        assert_eq!(
            adopt(
                &file,
                None,
                &specific(serde_json::json!({"region":"us central"}))
            )
            .err(),
            Some("invalid legacy Vertex region")
        );
        let adopted = adopt(
            &format!("  {file}\n"),
            Some("ignored"),
            &specific(serde_json::json!({"region":" europe-west4 "})),
        )
        .expect("adopted");
        assert_eq!(adopted.project, "sa-project");
        assert_eq!(adopted.region, "europe-west4");
        assert!(!adopted.service_account.contains('\n'));
        assert_eq!(
            adopted.session(),
            serde_json::json!({"vertex":{"projectId":"sa-project","region":"europe-west4"}})
        );
        let key = crate::google_service_account::parse_key(&adopted.service_account)
            .expect("compact key file");
        assert_eq!(key.private_key.as_str(), pem);
    }
}
