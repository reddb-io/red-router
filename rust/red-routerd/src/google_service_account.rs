//! Google service-account credentials: the JSON key file, the RS256-signed
//! JWT assertion and its exchange at Google's OAuth token endpoint (the RFC
//! 7523 `jwt-bearer` grant).
//!
//! Shared by the BigQuery audit and usage export and the Vertex AI account
//! (legacy `open-sse/executors/vertex.ts` `parseSAFromApiKey`,
//! `looksLikeServiceAccountJson` and `getAccessToken`). The assertion is
//! signed with the `jsonwebtoken` crate; the exchange always posts to the
//! fixed Google token endpoint (a test stands in for it), never to a URI
//! named by the key file.
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Google's OAuth token endpoint, the audience of every assertion.
pub(crate) const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
/// The RFC 7523 grant type of the exchange.
pub(crate) const JWT_BEARER_GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
/// The lifetime of an assertion and, in the legacy Vertex cache, of the
/// access token it buys (seconds).
pub(crate) const ASSERTION_LIFETIME_SECONDS: i64 = 3_600;

/// A parsed service-account key file.
pub(crate) struct ServiceAccountKey {
    pub(crate) key_type: Option<String>,
    pub(crate) client_email: String,
    pub(crate) private_key: Zeroizing<String>,
    pub(crate) private_key_id: Option<String>,
    pub(crate) project_id: Option<String>,
    pub(crate) token_uri: Option<String>,
}

/// Why a credential is not a usable service-account key.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum KeyError {
    /// Not a JSON object (legacy: not a service account at all).
    NotJson,
    /// An OAuth client file (`web` or `installed`), not a service account.
    OAuthClient,
    /// `client_email` or `private_key` is missing or empty.
    MissingFields,
}

impl KeyError {
    /// The legacy Vertex error message (pinned by the oracle).
    #[cfg(test)]
    pub(crate) fn legacy_message(&self) -> &'static str {
        match self {
            Self::NotJson => "Vertex AI requires a valid Service Account JSON as the API key",
            Self::OAuthClient => "OAuth client JSON is not a Service Account key; create a Service Account JSON key or provide an OAuth access token",
            Self::MissingFields => {
                "Service Account JSON is missing required fields (client_email or private_key)"
            }
        }
    }
}

/// Legacy `looksLikeServiceAccountJson`: the credential parses as a JSON
/// object (an Express-mode API key is an opaque non-JSON string).
pub(crate) fn looks_like_service_account_json(credential: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(credential).is_ok_and(|value| value.is_object())
}

/// Legacy `isExpressApiKey`: a non-empty credential that is not a JSON object.
pub(crate) fn is_express_api_key(credential: &str) -> bool {
    !credential.trim().is_empty() && !looks_like_service_account_json(credential)
}

/// Read a key file (legacy `parseSAFromApiKey` with the field check of
/// `getAccessToken`). The private key is kept as written.
pub(crate) fn parse_key(json: &str) -> Result<ServiceAccountKey, KeyError> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|_| KeyError::NotJson)?;
    let object = value.as_object().ok_or(KeyError::NotJson)?;
    if object.contains_key("web") || object.contains_key("installed") {
        return Err(KeyError::OAuthClient);
    }
    let text = |name: &str| {
        object
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let client_email = text("client_email")
        .filter(|value| !value.is_empty())
        .ok_or(KeyError::MissingFields)?;
    let private_key = text("private_key")
        .filter(|value| !value.is_empty())
        .ok_or(KeyError::MissingFields)?;
    Ok(ServiceAccountKey {
        key_type: text("type"),
        client_email,
        private_key: Zeroizing::new(private_key),
        private_key_id: text("private_key_id").filter(|value| !value.is_empty()),
        project_id: text("project_id").filter(|value| !value.is_empty()),
        token_uri: text("token_uri"),
    })
}

/// The shape of one assertion.
pub(crate) struct AssertionShape<'a> {
    /// The space-separated OAuth scopes.
    pub(crate) scope: &'a str,
    /// Legacy Vertex: `sub` repeats the issuer and the header carries the
    /// key id (`kid`) without a `typ`, as `jose` `SignJWT` writes it.
    pub(crate) legacy_vertex: bool,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sub: Option<&'a str>,
    aud: &'static str,
    iat: i64,
    exp: i64,
    scope: &'a str,
}

/// Why an assertion could not be signed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SignError {
    /// The private key is not an RSA PEM key.
    InvalidKey,
    /// Signing failed.
    Sign,
}

/// The RS256 assertion `key` presents at `now_seconds`: issued now, valid for
/// an hour, addressed to the Google token endpoint.
pub(crate) fn sign_assertion(
    key: &ServiceAccountKey,
    shape: &AssertionShape<'_>,
    now_seconds: i64,
) -> Result<Zeroizing<String>, SignError> {
    let claims = Claims {
        iss: &key.client_email,
        sub: shape.legacy_vertex.then_some(key.client_email.as_str()),
        aud: TOKEN_URI,
        iat: now_seconds,
        exp: now_seconds.saturating_add(ASSERTION_LIFETIME_SECONDS),
        scope: shape.scope,
    };
    let mut header = Header::new(Algorithm::RS256);
    if shape.legacy_vertex {
        header.typ = None;
        header.kid = key.private_key_id.clone();
    }
    let encoding =
        EncodingKey::from_rsa_pem(key.private_key.as_bytes()).map_err(|_| SignError::InvalidKey)?;
    encode(&header, &claims, &encoding)
        .map(Zeroizing::new)
        .map_err(|_| SignError::Sign)
}

/// The form body of the exchange (legacy `URLSearchParams` order).
pub(crate) fn exchange_form(assertion: &str) -> Zeroizing<String> {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("grant_type", JWT_BEARER_GRANT);
    serializer.append_pair("assertion", assertion);
    Zeroizing::new(serializer.finish())
}

#[derive(Deserialize)]
struct TokenAnswer {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

/// An access token bought with an assertion.
pub(crate) struct ExchangedToken {
    pub(crate) access_token: Zeroizing<String>,
    /// The lifetime the endpoint reported, if any (seconds).
    pub(crate) expires_in: Option<i64>,
}

/// Why an exchange failed.
#[derive(Debug)]
pub(crate) enum ExchangeError {
    /// The endpoint could not be reached.
    Unavailable { timeout: bool },
    /// The endpoint answered with a non-success status.
    Rejected { status: u16 },
    /// The answer was larger than allowed or could not be read.
    Unreadable { status: u16 },
    /// The answer carried no usable access token.
    Invalid { status: u16 },
}

/// Post `assertion` to `endpoint` and read the access token of the answer
/// (at most `max_body` bytes; a token of at most 16 KiB).
pub(crate) async fn exchange(
    client: &reqwest::Client,
    endpoint: reqwest::Url,
    assertion: &str,
    max_body: usize,
) -> Result<ExchangedToken, ExchangeError> {
    let response = client
        .post(endpoint)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(exchange_form(assertion).to_string())
        .send()
        .await
        .map_err(|error| ExchangeError::Unavailable {
            timeout: error.is_timeout(),
        })?;
    let status = response.status().as_u16();
    if !response.status().is_success() {
        return Err(ExchangeError::Rejected { status });
    }
    let body = response
        .bytes()
        .await
        .map_err(|_| ExchangeError::Unreadable { status })?;
    if body.len() > max_body {
        return Err(ExchangeError::Unreadable { status });
    }
    let answer: TokenAnswer =
        serde_json::from_slice(&body).map_err(|_| ExchangeError::Invalid { status })?;
    let access_token = answer
        .access_token
        .filter(|value| !value.is_empty() && value.len() <= 16 * 1024)
        .ok_or(ExchangeError::Invalid { status })?;
    Ok(ExchangedToken {
        access_token: Zeroizing::new(access_token),
        expires_in: answer.expires_in,
    })
}

/// Test keys generated per test (no key material is committed).
#[cfg(test)]
pub(crate) mod test_support {
    use aws_lc_rs::encoding::AsDer;
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    /// A fresh RSA key pair for one test: the PKCS#8 PEM private key and the
    /// DER public key.
    pub(crate) fn test_key_pair() -> (String, Vec<u8>) {
        let pair =
            aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).expect("RSA key");
        let der: aws_lc_rs::encoding::Pkcs8V1Der<'static> = pair.as_der().expect("PKCS#8 key");
        let body = STANDARD.encode(der.as_ref());
        let mut pem = String::from("-----BEGIN PRIVATE KEY-----\n");
        for line in body.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(line).expect("base64"));
            pem.push('\n');
        }
        pem.push_str("-----END PRIVATE KEY-----\n");
        let public = aws_lc_rs::signature::KeyPair::public_key(&pair)
            .as_ref()
            .to_vec();
        (pem, public)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::test_key_pair;
    use super::*;
    use base64::Engine as _;

    fn decoded(jwt: &str, public: &[u8]) -> (serde_json::Value, serde_json::Value) {
        let mut validation = jsonwebtoken::Validation::new(Algorithm::RS256);
        validation.validate_exp = false;
        validation.set_audience(&[TOKEN_URI]);
        validation.required_spec_claims.clear();
        let data = jsonwebtoken::decode::<serde_json::Value>(
            jwt,
            &jsonwebtoken::DecodingKey::from_rsa_der(public),
            &validation,
        )
        .expect("a valid RS256 assertion");
        let header = jwt.split('.').next().expect("header");
        let header: serde_json::Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(header)
                .expect("header encoding"),
        )
        .expect("header JSON");
        (header, data.claims)
    }

    #[derive(Deserialize)]
    struct Oracle {
        cases: Vec<serde_json::Value>,
    }

    fn oracle() -> Vec<serde_json::Value> {
        serde_json::from_str::<Oracle>(include_str!("vertex_oracle.json"))
            .expect("vertex oracle")
            .cases
    }

    fn case<'a>(cases: &'a [serde_json::Value], name: &str) -> &'a serde_json::Value {
        cases
            .iter()
            .find(|case| case["name"] == name)
            .unwrap_or_else(|| panic!("oracle case {name}"))
    }

    #[test]
    fn credential_kinds_follow_the_legacy_checks() {
        for case in oracle()
            .iter()
            .filter(|case| case["kind"] == "credential-kind")
        {
            let input = case["input"].as_str().expect("input");
            assert_eq!(
                looks_like_service_account_json(input),
                case["looksLikeServiceAccountJson"] == true,
                "{input}"
            );
            assert_eq!(
                is_express_api_key(input),
                case["isExpressApiKey"] == true,
                "{input}"
            );
        }
    }

    #[test]
    fn key_errors_carry_the_legacy_messages() {
        for case in oracle().iter().filter(|case| case["kind"] == "parse-error") {
            let input = case["input"].as_str().expect("input");
            let error = parse_key(input).err().expect("a refused key");
            assert_eq!(
                error.legacy_message(),
                case["error"].as_str().expect("error"),
                "{input}"
            );
        }
    }

    // The legacy assertion at the oracle's fixed clock: the claims and the
    // header `jose` signs, verified here with the generated public key.
    #[test]
    fn the_vertex_assertion_matches_the_legacy_claims() {
        let cases = oracle();
        let mint = case(&cases, "mint");
        let (pem, public) = test_key_pair();
        let key = ServiceAccountKey {
            key_type: Some("service_account".to_owned()),
            client_email: mint["clientEmail"].as_str().expect("email").to_owned(),
            private_key: Zeroizing::new(pem),
            private_key_id: mint["privateKeyId"].as_str().map(str::to_owned),
            project_id: None,
            token_uri: None,
        };
        let now = mint["nowMs"].as_i64().expect("clock") / 1_000;
        let jwt = sign_assertion(
            &key,
            &AssertionShape {
                scope: crate::vertex::OAUTH_SCOPE,
                legacy_vertex: true,
            },
            now,
        )
        .expect("assertion");
        let (header, claims) = decoded(&jwt, &public);
        assert_eq!(header, mint["header"]);
        assert_eq!(claims, mint["payload"]);
        assert_eq!(
            mint["exchange"]["url"], TOKEN_URI,
            "the legacy posts to the fixed endpoint"
        );
        let form = exchange_form(mint["assertionStub"].as_str().expect("stub"));
        assert_eq!(form.as_str(), mint["exchange"]["body"]);
    }

    #[test]
    fn the_bigquery_assertion_keeps_its_claims() {
        let (pem, public) = test_key_pair();
        let key = ServiceAccountKey {
            key_type: None,
            client_email: "audit@project.iam.gserviceaccount.com".to_owned(),
            private_key: Zeroizing::new(pem),
            private_key_id: Some("ignored".to_owned()),
            project_id: None,
            token_uri: None,
        };
        let jwt = sign_assertion(
            &key,
            &AssertionShape {
                scope: "https://www.googleapis.com/auth/bigquery",
                legacy_vertex: false,
            },
            1_000,
        )
        .expect("assertion");
        let (header, claims) = decoded(&jwt, &public);
        assert_eq!(header, serde_json::json!({"alg":"RS256","typ":"JWT"}));
        assert_eq!(
            claims,
            serde_json::json!({"iss":"audit@project.iam.gserviceaccount.com","aud":TOKEN_URI,"iat":1_000,"exp":4_600,"scope":"https://www.googleapis.com/auth/bigquery"})
        );
    }

    #[test]
    fn a_key_that_is_not_rsa_pem_is_refused() {
        let key = ServiceAccountKey {
            key_type: None,
            client_email: "svc@example.iam.gserviceaccount.com".to_owned(),
            private_key: Zeroizing::new("not a key".to_owned()),
            private_key_id: None,
            project_id: None,
            token_uri: None,
        };
        assert_eq!(
            sign_assertion(
                &key,
                &AssertionShape {
                    scope: "s",
                    legacy_vertex: true
                },
                0
            )
            .err(),
            Some(SignError::InvalidKey)
        );
    }
}
