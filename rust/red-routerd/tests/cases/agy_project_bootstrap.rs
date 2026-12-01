// Ported from the legacy Antigravity project bootstrap
// (open-sse/services/antigravityProjectBootstrap.ts) and its use in the token
// refresh (open-sse/services/tokenRefresh.ts): an imported account whose
// loadCodeAssist names no project is onboarded (onboardUser polled while it
// answers `done: false`, with the tier from loadCodeAssist), an account Google
// settles without a project (bring your own project) imports without one and
// is not polled, and a later token refresh discovers and keeps the project.
#[tokio::test]
async fn agy_accounts_without_a_project_are_onboarded_at_import_and_refresh() {
    const CLI_AGENT: &str =
        "antigravity/cli/1.1.5 (aidev_client; os_type=darwin; arch=arm64; auth_method=consumer)";
    let observations = Arc::new(Mutex::new(Vec::<String>::new()));
    let onboard_polls = Arc::new(AtomicUsize::new(0));
    let bearer = |headers: &HeaderMap| {
        headers[header::AUTHORIZATION]
            .to_str()
            .unwrap()
            .trim_start_matches("Bearer ")
            .to_owned()
    };
    let app = Router::new()
        .route(
            "/userinfo",
            get(move |headers: HeaderMap| async move {
                let email = match bearer(&headers).as_str() {
                    "agy-onboard-access" => "onboard@example.com",
                    "agy-byop-access" => "byop@example.com",
                    other => panic!("unexpected userinfo token {other}"),
                };
                Json(serde_json::json!({ "email": email }))
            }),
        )
        .route(
            "/load-code-assist",
            post({
                let observations = observations.clone();
                let onboard_polls = onboard_polls.clone();
                move |headers: HeaderMap, body: String| {
                    let observations = observations.clone();
                    let onboard_polls = onboard_polls.clone();
                    async move {
                        assert_eq!(headers[header::USER_AGENT], CLI_AGENT);
                        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
                        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
                        assert_eq!(body["metadata"]["ideType"], 9);
                        assert_eq!(body["metadata"]["pluginType"], 2);
                        let token = bearer(&headers);
                        observations
                            .lock()
                            .unwrap()
                            .push(format!("load:{token}"));
                        let tiers = serde_json::json!([
                            {"id":"free-tier","isDefault":true},
                            {"id":"standard-tier"}
                        ]);
                        match token.as_str() {
                            "agy-onboard-access" if onboard_polls.load(Ordering::SeqCst) >= 2 => {
                                Json(serde_json::json!({
                                    "cloudaicompanionProject":{"id":"onboarded-project"}
                                }))
                            }
                            "agy-onboard-access" | "agy-byop-access" => {
                                Json(serde_json::json!({ "allowedTiers": tiers }))
                            }
                            "agy-byop-rotated" => Json(serde_json::json!({
                                "cloudaicompanionProject":"discovered-at-refresh"
                            })),
                            other => panic!("unexpected loadCodeAssist token {other}"),
                        }
                    }
                }
            }),
        )
        .route(
            "/onboard-user",
            post({
                let observations = observations.clone();
                let onboard_polls = onboard_polls.clone();
                move |headers: HeaderMap, body: String| {
                    let observations = observations.clone();
                    let onboard_polls = onboard_polls.clone();
                    async move {
                        assert_eq!(headers[header::USER_AGENT], CLI_AGENT);
                        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
                        assert_eq!(body["tier_id"], "free-tier");
                        assert_eq!(body["metadata"]["ideType"], 9);
                        let token = bearer(&headers);
                        observations
                            .lock()
                            .unwrap()
                            .push(format!("onboard:{token}"));
                        match token.as_str() {
                            "agy-onboard-access" => {
                                // The operation settles on the second poll.
                                if onboard_polls.fetch_add(1, Ordering::SeqCst) == 0 {
                                    Json(serde_json::json!({"done":false}))
                                } else {
                                    Json(serde_json::json!({
                                        "done":true,
                                        "response":{"cloudaicompanionProject":{"id":"onboarded-project"}}
                                    }))
                                }
                            }
                            // Settled without a project: bring your own project.
                            "agy-byop-access" => Json(serde_json::json!({"done":true})),
                            other => panic!("unexpected onboardUser token {other}"),
                        }
                    }
                }
            }),
        )
        .route(
            "/token",
            post({
                let observations = observations.clone();
                move |headers: HeaderMap, body: String| {
                    let observations = observations.clone();
                    async move {
                        // Legacy AntigravityExecutor.refreshCredentials headers.
                        assert_eq!(headers[header::USER_AGENT], CLI_AGENT);
                        assert_eq!(headers[header::ACCEPT], "application/json");
                        let form = url::form_urlencoded::parse(body.as_bytes())
                            .into_owned()
                            .collect::<std::collections::HashMap<_, _>>();
                        assert_eq!(
                            form.get("refresh_token").map(String::as_str),
                            Some("agy-byop-refresh")
                        );
                        observations.lock().unwrap().push("refresh".to_owned());
                        Json(serde_json::json!({
                            "access_token":"agy-byop-rotated",
                            "expires_in":3600
                        }))
                    }
                }
            }),
        )
        .route(
            "/agy-quota",
            post({
                let observations = observations.clone();
                move |headers: HeaderMap| {
                    let observations = observations.clone();
                    async move {
                        let project = headers["x-goog-user-project"].to_str().unwrap().to_owned();
                        observations
                            .lock()
                            .unwrap()
                            .push(format!("quota:{}:{project}", bearer(&headers)));
                        Json(serde_json::json!({"buckets":[
                            {"modelId":"gemini-3.1-pro","remainingFraction":0.5,"resetTime":"2099-09-10T14:00:00Z"}
                        ]}))
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let token_endpoint = Url::parse(&format!("http://{address}/token")).unwrap();
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("agy-bootstrap.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new_with_oauth_refresh_endpoints(
        database.clone(),
        ADMIN_KEY,
        STORAGE_KEY,
        false,
        token_endpoint.clone(),
        token_endpoint,
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let import = |access: &'static str, refresh: &'static str| {
        let client = client.clone();
        let base = base.clone();
        let expiry_ms = expires * 1000;
        async move {
            let response = client
                .post(format!("{base}/api/providers/agy-auth/import"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "source":{"kind":"json","json":{"token":{
                        "access_token":access,
                        "refresh_token":refresh,
                        "token_type":"Bearer",
                        "expiry_date":expiry_ms
                    },"auth_method":"consumer"}}
                }))
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{body}");
            let body: serde_json::Value = serde_json::from_str(&body).unwrap();
            body["connection"]["id"].as_str().unwrap().to_owned()
        }
    };
    let refresh_quota = |id: String| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let response = client
                .post(format!("{base}/api/admin/provider-quotas/{id}/refresh"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response.json::<serde_json::Value>().await.unwrap()
        }
    };

    // Onboarding at import: done:false is polled again, then the project is
    // read back from loadCodeAssist and kept in the session.
    let onboarded = import("agy-onboard-access", "agy-onboard-refresh").await;
    assert_eq!(onboard_polls.load(Ordering::SeqCst), 2);
    let quota = refresh_quota(onboarded.clone()).await;
    assert_eq!(quota["refresh"]["refreshed"], true, "{quota}");
    assert_eq!(
        observations.lock().unwrap().as_slice(),
        [
            "load:agy-onboard-access",
            "onboard:agy-onboard-access",
            "onboard:agy-onboard-access",
            "load:agy-onboard-access",
            "quota:agy-onboard-access:onboarded-project",
        ]
    );
    observations.lock().unwrap().clear();

    // Bring your own project: one settled onboarding, no polling, no project.
    let byop = import("agy-byop-access", "agy-byop-refresh").await;
    assert_eq!(
        observations.lock().unwrap().as_slice(),
        ["load:agy-byop-access", "onboard:agy-byop-access"]
    );
    observations.lock().unwrap().clear();

    // The refresh discovers the project with the new token (it runs only for a
    // session without a usable project) and keeps it.
    let refreshed = client
        .post(format!("{base}/api/providers/{byop}/refresh"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    let refreshed: serde_json::Value = refreshed.json().await.unwrap();
    assert_eq!(refreshed["success"], true, "{refreshed}");
    let quota = refresh_quota(byop.clone()).await;
    assert_eq!(quota["refresh"]["refreshed"], true, "{quota}");
    assert_eq!(
        observations.lock().unwrap().as_slice(),
        [
            "refresh",
            "load:agy-byop-rotated",
            "quota:agy-byop-rotated:discovered-at-refresh",
        ]
    );
    let sessions = database.provider_sessions().await.unwrap();
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().all(|session| {
        !session.session_ciphertext.contains("onboarded-project")
            && !session.session_ciphertext.contains("discovered-at-refresh")
    }));

    gateway_task.abort();
    upstream_task.abort();
}
