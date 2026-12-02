// Ported from the legacy GitLab Duo accounts (GitlabExecutor in
// open-sse/executors/gitlab.ts with gitlabResponses.ts, src/lib/oauth/gitlab.ts
// and tokenRefresh/providers/gitlabDuo.ts): a staged gitlab-duo OAuth session
// and a gitlab personal access token adopt on their own instance, the session
// refreshes at the instance's /oauth/token with its client id (a revoked
// refresh token needs re-authentication), and chat is sent as one Code
// Suggestions generation request and answered as one completion or chunks.

fn gitlab_test_sqlite_url(path: &std::path::Path) -> String {
    format!(
        "{}?mode=rwc",
        Url::from_file_path(path)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    )
}

const GITLAB_TEST_SCHEMA: &str = "CREATE TABLE provider_connections (id TEXT PRIMARY KEY,provider TEXT,auth_type TEXT,is_active INTEGER,tenant_id TEXT,name TEXT,display_name TEXT,email TEXT,access_token TEXT,refresh_token TEXT,id_token TEXT,provider_specific_data TEXT,project_id TEXT,token_type TEXT,scope TEXT,per_key_proxy_enabled INTEGER,proxy_enabled INTEGER,max_concurrent INTEGER,priority INTEGER,global_priority INTEGER,backoff_level INTEGER,rate_limit_protection INTEGER,quota_window_thresholds_json TEXT,rate_limit_overrides_json TEXT,rate_limited_until TEXT,default_model TEXT,\"group\" TEXT,api_key TEXT,test_status TEXT,error_code TEXT,last_error TEXT,last_error_type TEXT,last_error_source TEXT,expires_at TEXT,token_expires_at TEXT)";

/// One admin refresh, waiting out another refresh's lease on the rotation group.
async fn gitlab_test_refresh(client: &reqwest::Client, base: &str, id: &str) -> serde_json::Value {
    for _ in 0..40 {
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

#[tokio::test]
async fn staged_gitlab_duo_accounts_refresh_and_serve_code_suggestions() {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("gitlab-legacy.sqlite");
    let destination = directory.path().join("gitlab-native.sqlite");
    let source_url = gitlab_test_sqlite_url(&source);
    let dest_url = gitlab_test_sqlite_url(&destination);
    // The instance is the fixture server: its base URL is staged with the accounts.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let instance = format!("http://{address}/");
    let source_db = sqlx::SqlitePool::connect(&source_url).await.unwrap();
    sqlx::raw_sql(GITLAB_TEST_SCHEMA)
        .execute(&source_db)
        .await
        .unwrap();
    let session_data = serde_json::json!({
        "baseUrl": instance,
        "gitlabUserId": 7,
        "gitlabUsername": "ada",
        "gitlabName": "Ada Lovelace",
        "clientId": "duo-client",
        "gitlabDirectAccess": {"token":"direct","baseUrl":"https://cloud.gitlab.com/ai","expiresAt":null,"headers":{}},
        "excludedModels": ["private-*"],
    });
    for (id, refresh) in [
        ("gitlab-duo-staged", "gitlab-refresh"),
        ("gitlab-duo-revoked", "gitlab-revoked"),
    ] {
        sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,email,access_token,refresh_token,provider_specific_data,expires_at) VALUES (?,'gitlab-duo','oauth',1,'red','GitLab Duo','ada@example.com','gitlab-initial',?,?,'2033-05-18T03:33:20Z')")
            .bind(id)
            .bind(refresh)
            .bind(session_data.to_string())
            .execute(&source_db)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,api_key,provider_specific_data) VALUES ('gitlab-pat','gitlab','apikey',1,'red','GitLab PAT','glpat-fixture',?)")
        .bind(serde_json::json!({"baseUrl": instance}).to_string())
        .execute(&source_db)
        .await
        .unwrap();
    // Refused at adoption: a file context, a plain-HTTP remote instance and an unknown key.
    for (id, data) in [
        (
            "gitlab-duo-project",
            serde_json::json!({"baseUrl": instance, "projectPath": "group/project"}),
        ),
        (
            "gitlab-duo-http",
            serde_json::json!({"baseUrl": "http://gitlab.example.com"}),
        ),
        (
            "gitlab-duo-unknown",
            serde_json::json!({"baseUrl": instance, "agentMode": true}),
        ),
    ] {
        sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data,expires_at) VALUES (?,'gitlab-duo','oauth',1,'red','GitLab Duo','gitlab-initial','gitlab-refresh',?,'2033-05-18T03:33:20Z')")
            .bind(id)
            .bind(data.to_string())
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
    for id in ["gitlab-duo-staged", "gitlab-duo-revoked", "gitlab-pat"] {
        let report = red_routerd::legacy_providers::adopt_gitlab_duo(
            &destination,
            id,
            STORAGE_KEY,
            STORAGE_KEY,
        )
        .await
        .unwrap();
        assert_eq!(
            (report.imported, report.enabled, report.source_enabled),
            (1, false, true)
        );
    }
    for (id, refusal) in [
        (
            "gitlab-duo-project",
            "legacy GitLab Duo file context requires migration",
        ),
        (
            "gitlab-duo-http",
            "GitLab instance URL must be a credential-free HTTPS origin",
        ),
        (
            "gitlab-duo-unknown",
            "legacy GitLab Duo configuration requires migration",
        ),
    ] {
        assert_eq!(
            red_routerd::legacy_providers::adopt_gitlab_duo(
                &destination,
                id,
                STORAGE_KEY,
                STORAGE_KEY
            )
            .await
            .err(),
            Some(refusal)
        );
    }
    let token_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let requests: Arc<Mutex<Vec<(HeaderMap, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let on_token = token_bodies.clone();
    let on_request = requests.clone();
    let app = Router::new()
        .route(
            "/oauth/token",
            post(move |headers: HeaderMap, body: String| {
                let observed = on_token.clone();
                async move {
                    assert_eq!(
                        headers[header::CONTENT_TYPE],
                        "application/x-www-form-urlencoded"
                    );
                    observed.lock().unwrap().push(body.clone());
                    if body.contains("refresh_token=gitlab-revoked") {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({"error":"invalid_grant","error_description":"revoked"})),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({"access_token":"gitlab-rotated","refresh_token":"gitlab-new-refresh","expires_in":7200,"token_type":"Bearer"})).into_response()
                }
            }),
        )
        .route(
            "/api/v4/code_suggestions/completions",
            post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let observed = on_request.clone();
                async move {
                    observed.lock().unwrap().push((headers, body));
                    Json(serde_json::json!({"choices":[{"text":"Duo answer","index":0}],"model":{"name":"claude-sonnet-4-6","engine":"anthropic"}}))
                }
            }),
        );
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = sqlx::SqlitePool::connect(&dest_url).await.unwrap();
    let upstreams: Vec<(String, String, String)> = sqlx::query_as("SELECT id,provider,upstream_url FROM redrouter_control_providers WHERE id LIKE 'gitlab%' ORDER BY id")
        .fetch_all(&output)
        .await
        .unwrap();
    let completions = format!("http://{address}/api/v4/code_suggestions/completions");
    assert_eq!(
        upstreams,
        vec![
            (
                "gitlab-duo-revoked".to_owned(),
                "gitlab-duo".to_owned(),
                completions.clone()
            ),
            (
                "gitlab-duo-staged".to_owned(),
                "gitlab-duo".to_owned(),
                completions.clone()
            ),
            (
                "gitlab-pat".to_owned(),
                "gitlab".to_owned(),
                completions.clone()
            ),
        ]
    );
    assert_eq!(
        sqlx::query("UPDATE redrouter_control_providers SET enabled=1 WHERE id LIKE 'gitlab%' AND enabled=0")
            .execute(&output)
            .await
            .unwrap()
            .rows_affected(),
        3
    );
    output.close().await;
    let db = Arc::new(Database::connect(Backend::Sqlite, &dest_url).await.unwrap());
    let token_endpoint = Url::parse(&format!("http://{address}/token")).unwrap();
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
    let refreshed = gitlab_test_refresh(&client, &base, "gitlab-duo-staged").await;
    assert_eq!(refreshed["refresh"]["ok"], true, "{refreshed}");
    let revoked = gitlab_test_refresh(&client, &base, "gitlab-duo-revoked").await;
    assert_eq!(revoked["refresh"]["ok"], false, "{revoked}");
    assert_eq!(
        revoked["refresh"]["category"], "reauth_required",
        "{revoked}"
    );
    assert_eq!(
        *token_bodies.lock().unwrap(),
        vec![
            "grant_type=refresh_token&refresh_token=gitlab-refresh&client_id=duo-client".to_owned(),
            "grant_type=refresh_token&refresh_token=gitlab-revoked&client_id=duo-client".to_owned(),
        ]
    );
    for (id, provider, model) in [
        ("duo-allowed", "gitlab-duo-staged", "claude-sonnet-4-6"),
        ("duo-blocked", "gitlab-duo-staged", "private-model"),
        ("duo-pat", "gitlab-pat", "claude-haiku-4-5"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/combos/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({"strategy":"priority","targets":[{"provider_id":provider,"model":model}]}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"duo-allowed","messages":[{"role":"system","content":"be brief"},{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let completion: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(completion["object"], "chat.completion");
    assert_eq!(completion["choices"][0]["message"]["content"], "Duo answer");
    assert_eq!(completion["choices"][0]["finish_reason"], "stop");
    assert!(completion["id"]
        .as_str()
        .unwrap()
        .starts_with("chatcmpl-gitlab-"));
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"duo-pat","stream":true,"messages":[{"role":"user","content":"stream it"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let events: Vec<serde_json::Value> = text
        .split("\n\n")
        .filter_map(|event| event.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .map(|data| serde_json::from_str(data).unwrap())
        .collect();
    assert_eq!(events.len(), 3, "{text}");
    assert_eq!(events[0]["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(events[1]["choices"][0]["delta"]["content"], "Duo answer");
    assert_eq!(events[2]["choices"][0]["finish_reason"], "stop");
    assert!(text.contains("data: [DONE]"), "{text}");
    // Tool calling emulation is not native: refused before GitLab is contacted.
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"duo-allowed","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "duo-blocked")
            .await
            .status(),
        StatusCode::OK
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let (headers, body) = &requests[0];
    assert_eq!(headers[header::AUTHORIZATION], "Bearer gitlab-rotated");
    assert_eq!(headers[header::ACCEPT], "application/json");
    assert_eq!(
        *body,
        serde_json::json!({
            "current_file": {
                "file_name": "snippet.txt",
                "content_above_cursor": "System instructions:\nbe brief\n\nhi",
                "content_below_cursor": "",
            },
            "intent": "generation",
            "generation_type": "small_file",
            "stream": false,
            "user_instruction": "System instructions:\nbe brief\n\nhi",
        })
    );
    let (headers, body) = &requests[1];
    assert_eq!(headers[header::AUTHORIZATION], "Bearer glpat-fixture");
    assert_eq!(body["current_file"]["content_above_cursor"], "stream it");
    assert_eq!(body["stream"], false);
    gateway_task.abort();
    fixture_task.abort();
}
