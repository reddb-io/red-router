// The cutover stages the legacy `oidc*` settings encrypted
// (`legacy_oidc`); an operator adopts them online: discovery of the legacy
// issuer, the issuer check, the native OIDC configuration, and the
// just-in-time admin binding when the legacy router admitted identities.

/// A legacy identity provider: discovery naming itself and a JWKS.
async fn legacy_oidc_issuer() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let base = issuer.clone();
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || {
                let base = base.clone();
                async move {
                    Json(serde_json::json!({
                        "issuer":base,
                        "authorization_endpoint":format!("{base}/authorize"),
                        "token_endpoint":format!("{base}/token"),
                        "jwks_uri":format!("{base}/jwks"),
                        "scopes_supported":["openid","profile","email"],
                        "response_types_supported":["code"]
                    }))
                }
            }),
        )
        .route(
            "/jwks",
            get(|| async {
                Json(serde_json::json!({"keys":[{
                    "kty":"EC",
                    "crv":"P-256",
                    "x":"w7JAoU_gJbZJvV-zCOvU9yFJq0FNC_edCMRM78P8eQQ",
                    "y":"wQg1EytcsEmGrM70Gb53oluoDbVhCZ3Uq3hHMslHVb4",
                    "kid":"ec01",
                    "alg":"ES256",
                    "use":"sig"
                }]}))
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (issuer, task)
}

/// A native store with the given legacy settings staged, and its gateway.
async fn staged_legacy_oidc_gateway(
    directory: &TempDir,
    settings: &[(&str, String)],
) -> (Arc<Database>, String, tokio::task::JoinHandle<()>) {
    let destination = directory.path().join("oidc-native.sqlite");
    let url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&destination)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let source = directory.path().join("oidc-legacy.sqlite");
    let source_url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&source)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    let legacy = sqlx::SqlitePool::connect(&source_url).await.unwrap();
    sqlx::raw_sql(
        "CREATE TABLE key_value (namespace TEXT, key TEXT, value TEXT, PRIMARY KEY(namespace,key))",
    )
    .execute(&legacy)
    .await
    .unwrap();
    for (key, value) in settings {
        sqlx::query("INSERT INTO key_value VALUES ('settings', ?, ?)")
            .bind(key)
            .bind(value)
            .execute(&legacy)
            .await
            .unwrap();
    }
    legacy.close().await;
    let staged = red_routerd::legacy_oidc::stage(&source, &destination, STORAGE_KEY)
        .await
        .unwrap();
    assert!(staged.staged);
    let (base, task) = gateway(control).await;
    (database, base, task)
}

#[tokio::test]
async fn staged_legacy_oidc_settings_adopt_with_discovery_and_jit_admin() {
    let directory = TempDir::new().unwrap();
    let (issuer, issuer_task) = legacy_oidc_issuer().await;
    let (database, base, gateway_task) = staged_legacy_oidc_gateway(
        &directory,
        &[
            ("oidcEnabled", "true".to_owned()),
            ("oidcIssuer", serde_json::json!(issuer).to_string()),
            ("oidcClientId", "\"red-router-dashboard\"".to_owned()),
            ("oidcClientSecret", "\"legacy-client-secret\"".to_owned()),
            (
                "oidcAllowedSubjects",
                r#"["operator@example.com"]"#.to_owned(),
            ),
            ("oidcRedirectPath", "\"/custom/oidc/callback\"".to_owned()),
            ("oidcDisablePasswordLogin", "true".to_owned()),
            (
                "oidcLastTestSucceededAt",
                "\"2026-01-01T00:00:00.000Z\"".to_owned(),
            ),
        ],
    )
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Listed without the secret.
    let listed = client
        .get(format!("{base}/api/admin/legacy-oidc"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.text().await.unwrap();
    assert!(!listed.contains("legacy-client-secret"), "{listed}");
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["legacy_oidc"]["issuer"], issuer);
    assert_eq!(listed["legacy_oidc"]["has_client_secret"], true);
    assert_eq!(listed["legacy_oidc"]["has_access_policy"], true);
    assert_eq!(listed["legacy_oidc"]["adopted"], false);
    assert_eq!(
        client
            .get(format!("{base}/api/admin/legacy-oidc"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // The public origin comes from the body or the request's Origin.
    let missing = client
        .post(format!("{base}/api/admin/legacy-oidc/adopt"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);

    let adopted = client
        .post(format!("{base}/api/admin/legacy-oidc/adopt"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"public_origin": base}))
        .send()
        .await
        .unwrap();
    assert_eq!(adopted.status(), StatusCode::OK);
    let adopted: serde_json::Value = serde_json::from_str(&adopted.text().await.unwrap()).unwrap();
    assert_eq!(adopted["jit_admin"], true);
    assert_eq!(
        adopted["callback_uri"],
        format!("{base}/api/auth/oidc/callback")
    );
    let notices = adopted["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices[0]
        .as_str()
        .unwrap()
        .contains("/custom/oidc/callback"));
    assert!(notices[1]
        .as_str()
        .unwrap()
        .contains("oidcDisablePasswordLogin"));
    assert!(!adopted.to_string().contains("legacy-client-secret"));

    // The native configuration carries the discovered endpoints.
    let oidc: serde_json::Value = serde_json::from_str(
        &client
            .get(format!("{base}/api/admin/oidc"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(oidc["oidc"]["enabled"], true);
    assert_eq!(oidc["oidc"]["jwks_uri"], format!("{issuer}/jwks"));
    assert_eq!(
        oidc["oidc"]["allowed_subjects"],
        serde_json::json!(["operator@example.com"])
    );
    assert_eq!(oidc["oidc"]["browser"]["client_id"], "red-router-dashboard");
    assert_eq!(
        oidc["oidc"]["browser"]["token_endpoint"],
        format!("{issuer}/token")
    );
    assert_eq!(oidc["oidc"]["browser"]["has_client_secret"], true);
    let settings = database.global_settings().await.unwrap();
    assert_eq!(
        settings.get("oidc_jit_admin"),
        Some(&serde_json::json!(true))
    );

    // Once only.
    let again = client
        .post(format!("{base}/api/admin/legacy-oidc/adopt"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"public_origin": base}))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), StatusCode::CONFLICT);
    let audited = database.audit_events(None).await.unwrap();
    assert!(audited
        .iter()
        .any(|event| event.action == "legacy_oidc.adopt"));
    gateway_task.abort();
    issuer_task.abort();
}

// The operator can keep the just-in-time admin binding off.
#[tokio::test]
async fn legacy_oidc_adoption_can_leave_the_jit_admin_off() {
    let directory = TempDir::new().unwrap();
    let (issuer, issuer_task) = legacy_oidc_issuer().await;
    let (database, base, gateway_task) = staged_legacy_oidc_gateway(
        &directory,
        &[
            ("oidcEnabled", "true".to_owned()),
            ("oidcIssuer", serde_json::json!(issuer).to_string()),
            ("oidcClientId", "\"red-router-dashboard\"".to_owned()),
            ("oidcClientSecret", "\"legacy-client-secret\"".to_owned()),
            ("oidcRequiredClaims", r#"{"groups":["ops"]}"#.to_owned()),
        ],
    )
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let adopted = client
        .post(format!("{base}/api/admin/legacy-oidc/adopt"))
        .bearer_auth(ADMIN_KEY)
        .header(header::ORIGIN, &base)
        .json(&serde_json::json!({"jit_admin": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(adopted.status(), StatusCode::OK);
    let adopted: serde_json::Value = serde_json::from_str(&adopted.text().await.unwrap()).unwrap();
    assert_eq!(adopted["jit_admin"], false);
    assert_eq!(adopted["notices"], serde_json::json!([]));
    let settings = database.global_settings().await.unwrap();
    assert_eq!(settings.get("oidc_jit_admin"), None);
    gateway_task.abort();
    issuer_task.abort();
}
