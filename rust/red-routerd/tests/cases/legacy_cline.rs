// Ported from the legacy Cline account (registry `cline` with forceStream,
// clineAuth.ts and tokenRefresh/providers/cline.ts): a staged Cline session
// adopts with its model exclusions, refreshes through the JSON WorkOS grant,
// and serves chat with the workos:-prefixed bearer and the Cline client
// headers, a non-streaming request sent streaming and folded back.
#[tokio::test]
async fn staged_cline_session_refreshes_and_serves_folded_chat() {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("cline-legacy.sqlite");
    let destination = directory.path().join("cline-native.sqlite");
    let source_url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&source)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    let dest_url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&destination)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    let source_db = sqlx::SqlitePool::connect(&source_url).await.unwrap();
    sqlx::raw_sql("CREATE TABLE provider_connections (id TEXT PRIMARY KEY,provider TEXT,auth_type TEXT,is_active INTEGER,tenant_id TEXT,name TEXT,display_name TEXT,email TEXT,access_token TEXT,refresh_token TEXT,id_token TEXT,provider_specific_data TEXT,project_id TEXT,token_type TEXT,scope TEXT,per_key_proxy_enabled INTEGER,proxy_enabled INTEGER,max_concurrent INTEGER,priority INTEGER,global_priority INTEGER,backoff_level INTEGER,rate_limit_protection INTEGER,quota_window_thresholds_json TEXT,rate_limit_overrides_json TEXT,rate_limited_until TEXT,default_model TEXT,\"group\" TEXT,api_key TEXT,test_status TEXT,error_code TEXT,last_error TEXT,last_error_type TEXT,last_error_source TEXT,expires_at TEXT,token_expires_at TEXT)")
        .execute(&source_db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,email,access_token,refresh_token,provider_specific_data,expires_at) VALUES ('cline-staged','cline','oauth',1,'red','Cline account','cline@example.com','cline-initial','cline-refresh',?,'2033-05-18T03:33:20Z')")
        .bind(serde_json::json!({"firstName":"Ada","lastName":"Lovelace","excludedModels":["private-*"]}).to_string())
        .execute(&source_db)
        .await
        .unwrap();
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
    let report = red_routerd::legacy_providers::adopt_cline(
        &destination,
        "cline-staged",
        STORAGE_KEY,
        STORAGE_KEY,
    )
    .await
    .unwrap();
    assert_eq!(
        (report.imported, report.enabled, report.source_enabled),
        (1, false, true)
    );
    let refreshes = Arc::new(AtomicUsize::new(0));
    let requests: Arc<Mutex<Vec<(HeaderMap, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let on_refresh = refreshes.clone();
    let on_request = requests.clone();
    let app = Router::new()
        .route(
            "/cline-refresh",
            post(move |Json(body): Json<serde_json::Value>| {
                let observed = on_refresh.clone();
                async move {
                    assert_eq!(
                        body,
                        serde_json::json!({"refreshToken":"cline-refresh","grantType":"refresh_token","clientType":"extension"})
                    );
                    observed.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({"success":true,"data":{"accessToken":"cline-rotated","refreshToken":"cline-new-refresh","expiresAt":"2033-05-18T03:33:20Z"}}))
                }
            }),
        )
        .route(
            "/api/v1/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let observed = on_request.clone();
                async move {
                    observed.lock().unwrap().push((headers, body));
                    let chunk = |delta: serde_json::Value, finish: serde_json::Value| {
                        serde_json::json!({"id":"cline-1","object":"chat.completion.chunk","created":1,"model":"public-model","choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
                    };
                    let usage = serde_json::json!({"id":"cline-1","object":"chat.completion.chunk","created":1,"model":"public-model","choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}});
                    let events = [
                        chunk(serde_json::json!({"role":"assistant","content":"folded "}), serde_json::Value::Null),
                        chunk(serde_json::json!({"content":"answer"}), serde_json::json!("stop")),
                        usage,
                    ];
                    let mut sse = events
                        .iter()
                        .map(|event| format!("data: {event}\n\n"))
                        .collect::<String>();
                    sse.push_str("data: [DONE]\n\n");
                    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = sqlx::SqlitePool::connect(&dest_url).await.unwrap();
    assert_eq!(
        sqlx::query("UPDATE redrouter_control_providers SET enabled=1,upstream_url=? WHERE id='cline-staged' AND enabled=0")
            .bind(format!("http://{address}/api/v1/chat/completions"))
            .execute(&output)
            .await
            .unwrap()
            .rows_affected(),
        1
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
    let response = client
        .post(format!(
            "{base}/api/admin/providers/cline-staged/oauth/refresh"
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    for (id, model) in [
        ("cline-allowed", "public-model"),
        ("cline-blocked", "private-model"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/combos/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({"strategy":"priority","targets":[{"provider_id":"cline-staged","model":model}]}))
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
        .header("x-task-id", "task-42")
        .json(&serde_json::json!({"model":"cline-allowed","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let folded: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(folded["object"], "chat.completion");
    assert_eq!(folded["choices"][0]["message"]["content"], "folded answer");
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "cline-blocked")
            .await
            .status(),
        StatusCode::OK
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let (headers, body) = &requests[0];
    assert_eq!(
        headers[header::AUTHORIZATION],
        "Bearer workos:cline-rotated"
    );
    assert_eq!(headers["x-title"], "Cline");
    assert_eq!(headers["http-referer"], "https://cline.bot");
    assert_eq!(headers["x-client-type"], "omniroute");
    assert_eq!(headers["x-task-id"], "task-42");
    assert_eq!(body["stream"], true);
    gateway_task.abort();
    fixture_task.abort();
}
