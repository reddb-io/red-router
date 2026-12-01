// Ported from the legacy GitHub Copilot token refresh (open-sse/services/tokenRefresh
// refreshGitHubToken then refreshCopilotToken): an adopted GitHub account whose
// GitHub user token expires renews it with its own refresh token before the
// Copilot token is minted, keeps the renewed and rotated tokens, and a refused
// GitHub refresh token requires re-authentication.
#[tokio::test]
async fn expiring_github_tokens_are_renewed_before_the_copilot_token() {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("github-renewal-legacy.sqlite");
    let destination = directory.path().join("github-renewal-native.sqlite");
    let sqlite_url = |path: &std::path::Path| {
        format!(
            "{}?mode=rwc",
            Url::from_file_path(path)
                .unwrap()
                .as_str()
                .replacen("file:", "sqlite:", 1)
        )
    };
    let (source_url, dest_url) = (sqlite_url(&source), sqlite_url(&destination));
    let source_db = sqlx::SqlitePool::connect(&source_url).await.unwrap();
    sqlx::raw_sql("CREATE TABLE provider_connections (id TEXT PRIMARY KEY,provider TEXT,auth_type TEXT,is_active INTEGER,tenant_id TEXT,name TEXT,display_name TEXT,email TEXT,access_token TEXT,refresh_token TEXT,id_token TEXT,provider_specific_data TEXT,project_id TEXT,token_type TEXT,scope TEXT,per_key_proxy_enabled INTEGER,proxy_enabled INTEGER,max_concurrent INTEGER,priority INTEGER,global_priority INTEGER,backoff_level INTEGER,rate_limit_protection INTEGER,quota_window_thresholds_json TEXT,rate_limit_overrides_json TEXT,rate_limited_until TEXT,default_model TEXT,\"group\" TEXT,api_key TEXT,test_status TEXT,error_code TEXT,last_error TEXT,last_error_type TEXT,last_error_source TEXT,expires_at TEXT,token_expires_at TEXT)")
        .execute(&source_db)
        .await
        .unwrap();
    // The GitHub user tokens expired in the past; their Copilot tokens are valid.
    for (id, access, refresh) in [
        (
            "github-expiring",
            "github-expired-token",
            "github-legacy-refresh",
        ),
        (
            "github-revoked",
            "github-revoked-token",
            "github-dead-refresh",
        ),
    ] {
        sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data,expires_at) VALUES (?,'github','oauth',1,'red','GitHub account',?,?,?,'2020-01-01T00:00:00Z')")
            .bind(id)
            .bind(access)
            .bind(refresh)
            .bind(serde_json::json!({"copilotToken":"copilot-initial","copilotTokenExpiresAt":2000000000,"githubLogin":"fixture"}).to_string())
            .execute(&source_db)
            .await
            .unwrap();
    }
    source_db.close().await;
    Database::connect(Backend::Sqlite, &dest_url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    red_routerd::legacy_providers::stage(&source, &destination, STORAGE_KEY)
        .await
        .unwrap();
    for id in ["github-expiring", "github-revoked"] {
        red_routerd::legacy_providers::adopt_github(&destination, id, STORAGE_KEY, STORAGE_KEY)
            .await
            .unwrap();
    }

    let renewals = Arc::new(Mutex::new(
        Vec::<std::collections::HashMap<String, String>>::new(),
    ));
    let copilot_tokens = Arc::new(Mutex::new(Vec::<String>::new()));
    let copilot_expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3_600;
    let app = Router::new()
        .route(
            "/github-oauth-token",
            post({
                let renewals = renewals.clone();
                move |headers: HeaderMap, body: String| {
                    let renewals = renewals.clone();
                    async move {
                        assert_eq!(headers[header::ACCEPT], "application/json");
                        let form = url::form_urlencoded::parse(body.as_bytes())
                            .into_owned()
                            .collect::<std::collections::HashMap<_, _>>();
                        renewals.lock().unwrap().push(form.clone());
                        match form.get("refresh_token").map(String::as_str) {
                            Some("github-legacy-refresh") => Json(serde_json::json!({
                                "access_token":"github-renewed-token",
                                "refresh_token":"github-rotated-refresh",
                                "expires_in":28800,
                                "token_type":"bearer"
                            })),
                            // GitHub refuses with 200 and an error field.
                            _ => Json(serde_json::json!({"error":"bad_refresh_token"})),
                        }
                    }
                }
            }),
        )
        .route(
            "/copilot-token",
            get({
                let copilot_tokens = copilot_tokens.clone();
                move |headers: HeaderMap| {
                    let copilot_tokens = copilot_tokens.clone();
                    async move {
                        let authorization =
                            headers[header::AUTHORIZATION].to_str().unwrap().to_owned();
                        copilot_tokens.lock().unwrap().push(authorization.clone());
                        if authorization != "Bearer github-renewed-token" {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(serde_json::json!({"message":"Bad credentials"})),
                            )
                                .into_response();
                        }
                        Json(serde_json::json!({
                            "token":"copilot-renewed",
                            "expires_at":copilot_expiry
                        }))
                        .into_response()
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let token_endpoint = Url::parse(&format!("http://{address}/token")).unwrap();
    let output = sqlx::SqlitePool::connect(&dest_url).await.unwrap();
    sqlx::query("UPDATE redrouter_control_providers SET enabled=1 WHERE id IN ('github-expiring','github-revoked')")
        .execute(&output)
        .await
        .unwrap();
    output.close().await;
    let db = Arc::new(Database::connect(Backend::Sqlite, &dest_url).await.unwrap());
    let session_of = |id: &'static str| {
        let db = db.clone();
        async move {
            db.provider_sessions()
                .await
                .unwrap()
                .into_iter()
                .find(|session| session.provider_id == id)
                .unwrap()
                .session_ciphertext
        }
    };
    let session_before = session_of("github-expiring").await;
    let control = ControlPlane::new_with_oauth_refresh_endpoints(
        db.clone(),
        ADMIN_KEY,
        STORAGE_KEY,
        true,
        token_endpoint.clone(),
        token_endpoint,
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let refresh = |id: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            // A refresh right after another one waits for the settle lease.
            for _ in 0..10 {
                let response = client
                    .post(format!("{base}/api/admin/providers/{id}/oauth/refresh"))
                    .bearer_auth(ADMIN_KEY)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let body: serde_json::Value = response.json().await.unwrap();
                if body["refresh"]["category"] != "refresh_in_progress" {
                    return body;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            panic!("the refresh lease never settled");
        }
    };

    // Due: the GitHub token is renewed first, then the Copilot token is minted from it.
    let renewed = refresh("github-expiring").await;
    assert_eq!(renewed["refresh"]["ok"], true, "{renewed}");
    {
        let renewals = renewals.lock().unwrap();
        assert_eq!(renewals.len(), 1);
        assert_eq!(renewals[0]["grant_type"], "refresh_token");
        assert_eq!(renewals[0]["refresh_token"], "github-legacy-refresh");
        assert!(renewals[0]["client_id"].starts_with("Iv1."));
        assert!(!renewals[0].contains_key("client_secret"));
    }
    assert_eq!(
        copilot_tokens.lock().unwrap().as_slice(),
        ["Bearer github-renewed-token"]
    );
    assert_ne!(session_of("github-expiring").await, session_before);

    // The renewed GitHub token is now the stored one and is not renewed again.
    let again = refresh("github-expiring").await;
    assert_eq!(again["refresh"]["ok"], true, "{again}");
    assert_eq!(renewals.lock().unwrap().len(), 1);
    assert_eq!(
        copilot_tokens.lock().unwrap().as_slice(),
        ["Bearer github-renewed-token", "Bearer github-renewed-token"]
    );

    // A refused GitHub refresh token requires re-authentication.
    let refused = refresh("github-revoked").await;
    assert_eq!(refused["refresh"]["ok"], false, "{refused}");
    assert_eq!(
        refused["refresh"]["category"], "reauth_required",
        "{refused}"
    );
    assert_eq!(renewals.lock().unwrap().len(), 2);

    gateway_task.abort();
    upstream_task.abort();
}
