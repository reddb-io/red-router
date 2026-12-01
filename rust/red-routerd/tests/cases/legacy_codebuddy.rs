// Ported from the legacy CodeBuddy accounts (registry `codebuddy-cn` / `cbcn`
// and `codebuddy-intl` / `cbai`, executors codebuddy-cn.ts and
// codebuddy-intl.ts, tokenRefresh/providers/codebuddyCn.ts and
// codebuddyIntl.ts): staged device sessions adopt, refresh through the
// X-Refresh-Token POST of each gateway, and serve chat with the CLI (CN) or
// IDE (international) identity, the request shaped by each executor and sent
// streaming, a non-streaming client getting the stream folded back. A refresh
// the gateway answers without a token stays retryable, as the legacy null.
#[tokio::test]
async fn staged_codebuddy_sessions_refresh_and_serve_shaped_chat() {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("codebuddy-legacy.sqlite");
    let destination = directory.path().join("codebuddy-native.sqlite");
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
    for (id, provider, refresh, specific) in [
        (
            "cb-cn",
            "codebuddy-cn",
            "cn-refresh",
            serde_json::json!({"expiredRetry":{"count":1,"at":"2026-01-01T00:00:00Z"},"excludedModels":["private-*"]}),
        ),
        (
            "cb-intl",
            "codebuddy-intl",
            "intl-refresh",
            serde_json::json!({}),
        ),
        (
            "cb-intl-dead",
            "codebuddy-intl",
            "intl-dead-refresh",
            serde_json::json!({}),
        ),
        (
            "cb-cn-odd",
            "codebuddy-cn",
            "odd-refresh",
            serde_json::json!({"region":"cn"}),
        ),
    ] {
        sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data,expires_at) VALUES (?,?,'oauth',1,'red',?,'initial-access',?,?,'2033-05-18T03:33:20Z')")
            .bind(id)
            .bind(provider)
            .bind(format!("{id} account"))
            .bind(refresh)
            .bind(specific.to_string())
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
    let report = red_routerd::legacy_providers::adopt_codebuddy_cn(
        &destination,
        "cb-cn",
        STORAGE_KEY,
        STORAGE_KEY,
    )
    .await
    .unwrap();
    assert_eq!(
        (report.imported, report.enabled, report.source_enabled),
        (1, false, true)
    );
    for id in ["cb-intl", "cb-intl-dead"] {
        red_routerd::legacy_providers::adopt_codebuddy_intl(
            &destination,
            id,
            STORAGE_KEY,
            STORAGE_KEY,
        )
        .await
        .unwrap();
    }
    // Unknown metadata needs review; an account adopts only as its own gateway.
    assert_eq!(
        red_routerd::legacy_providers::adopt_codebuddy_cn(
            &destination,
            "cb-cn-odd",
            STORAGE_KEY,
            STORAGE_KEY
        )
        .await
        .err(),
        Some("legacy CodeBuddy configuration requires migration")
    );
    assert_eq!(
        red_routerd::legacy_providers::adopt_codebuddy_intl(
            &destination,
            "cb-cn-odd",
            STORAGE_KEY,
            STORAGE_KEY
        )
        .await
        .err(),
        Some("staged provider is not the expected OAuth session")
    );
    let refreshes: Arc<Mutex<Vec<(String, HeaderMap, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let requests: Arc<Mutex<Vec<(String, HeaderMap, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let refresh_route = |gateway: &'static str| {
        let observed = refreshes.clone();
        post(move |headers: HeaderMap, body: String| {
            let observed = observed.clone();
            async move {
                let token = headers["x-refresh-token"].to_str().unwrap().to_owned();
                observed
                    .lock()
                    .unwrap()
                    .push((gateway.to_owned(), headers, body));
                let answer = match token.as_str() {
                    "cn-refresh" => {
                        serde_json::json!({"code":0,"data":{"accessToken":"cn-rotated","refreshToken":"cn-new-refresh","expiresIn":3600}})
                    }
                    "intl-refresh" => {
                        serde_json::json!({"code":0,"data":{"accessToken":"intl-rotated","expiresIn":3600}})
                    }
                    _ => serde_json::json!({"code":11,"msg":"refresh token invalid"}),
                };
                Json(answer)
            }
        })
    };
    let chat_route = |gateway: &'static str| {
        let observed = requests.clone();
        post(
            move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let observed = observed.clone();
                async move {
                    observed
                        .lock()
                        .unwrap()
                        .push((gateway.to_owned(), headers, body));
                    let chunk = |delta: serde_json::Value, finish: serde_json::Value| serde_json::json!({"id":"cb-1","object":"chat.completion.chunk","created":1,"model":"glm-5.1","choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
                    let events = [
                        chunk(
                            serde_json::json!({"role":"assistant","content":"folded "}),
                            serde_json::Value::Null,
                        ),
                        chunk(
                            serde_json::json!({"content":"answer"}),
                            serde_json::json!("stop"),
                        ),
                    ];
                    let mut sse = events
                        .iter()
                        .map(|event| format!("data: {event}\n\n"))
                        .collect::<String>();
                    sse.push_str("data: [DONE]\n\n");
                    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                }
            },
        )
    };
    let app = Router::new()
        .route("/codebuddy-cn-refresh", refresh_route("cn"))
        .route("/codebuddy-intl-refresh", refresh_route("intl"))
        .route("/cn/v2/chat/completions", chat_route("cn"))
        .route("/intl/v2/chat/completions", chat_route("intl"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = sqlx::SqlitePool::connect(&dest_url).await.unwrap();
    for (id, gateway) in [
        ("cb-cn", "cn"),
        ("cb-intl", "intl"),
        ("cb-intl-dead", "intl"),
    ] {
        assert_eq!(
            sqlx::query("UPDATE redrouter_control_providers SET enabled=1,upstream_url=? WHERE id=? AND enabled=0")
                .bind(format!("http://{address}/{gateway}/v2/chat/completions"))
                .bind(id)
                .execute(&output)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
    }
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
    // The two international accounts share one refresh lane.
    let mut outcomes = Vec::new();
    for id in ["cb-cn", "cb-intl", "cb-intl-dead"] {
        let mut refreshed = None;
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
                refreshed = Some(body);
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        outcomes.push(refreshed.expect("the refresh lease never settled"));
    }
    assert_eq!(outcomes[0]["refresh"]["ok"], true, "{}", outcomes[0]);
    assert_eq!(outcomes[1]["refresh"]["ok"], true, "{}", outcomes[1]);
    assert_eq!(outcomes[2]["refresh"]["ok"], false, "{}", outcomes[2]);
    assert_eq!(
        outcomes[2]["refresh"]["category"], "invalid_response",
        "{}",
        outcomes[2]
    );
    {
        let refreshes = refreshes.lock().unwrap();
        assert_eq!(refreshes.len(), 3);
        for (gateway, headers, body) in refreshes.iter() {
            assert_eq!(body, "{}");
            assert_eq!(headers["x-auth-refresh-source"], "plugin");
            assert_eq!(headers["x-product"], "SaaS");
            assert_eq!(headers[header::CONTENT_TYPE], "application/json");
            let (domain, agent) = if gateway == "cn" {
                ("copilot.tencent.com", "CLI/2.108.1 CodeBuddy/2.108.1")
            } else {
                ("www.codebuddy.ai", "IDE/2.63.2 CodeBuddy/2.63.2")
            };
            assert_eq!(headers["x-domain"], domain);
            assert_eq!(headers[header::USER_AGENT], agent);
        }
        assert_eq!(refreshes[0].1["x-refresh-token"], "cn-refresh");
    }
    for (id, provider, model) in [
        ("cb-cn-allowed", "cb-cn", "glm-5.1"),
        ("cb-cn-blocked", "cb-cn", "private-model"),
        ("cb-intl-chat", "cb-intl", "glm-5.1"),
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
    // CN: a non-streaming client with a CLI agent system prompt and an
    // explicit reasoning effort.
    let response = chat_model_with_body(
        &client,
        &base,
        CLIENT_KEY,
        serde_json::json!({"model":"cb-cn-allowed","reasoning_effort":"high","messages":[{"role":"system","content":"You are Claude Code, Anthropic's official CLI for Claude."},{"role":"user","content":"hi"}]}),
    )
    .await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let folded: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(folded["object"], "chat.completion");
    assert_eq!(folded["choices"][0]["message"]["content"], "folded answer");
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "cb-cn-blocked")
            .await
            .status(),
        StatusCode::OK
    );
    // International: a streaming client is answered with the stream.
    let response = chat_model_with_body(
        &client,
        &base,
        CLIENT_KEY,
        serde_json::json!({"model":"cb-intl-chat","stream":true,"reasoning_effort":"none","messages":[{"role":"developer","content":"Be brief."},{"role":"user","content":"hi"}]}),
    )
    .await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        text.contains("folded ") && text.contains("[DONE]"),
        "{text}"
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let (gateway, headers, body) = &requests[0];
    assert_eq!(gateway, "cn");
    assert_eq!(headers[header::AUTHORIZATION], "Bearer cn-rotated");
    assert_eq!(headers[header::USER_AGENT], "CLI/2.108.1 CodeBuddy/2.108.1");
    assert_eq!(headers["x-ide-type"], "CLI");
    assert_eq!(headers["x-ide-name"], "CLI");
    assert_eq!(headers["x-product"], "SaaS");
    assert_eq!(headers["x-requested-with"], "XMLHttpRequest");
    assert_eq!(headers["x-codebuddy-request"], "1");
    assert_eq!(headers[header::ACCEPT], "application/json");
    assert_eq!(body["stream"], true);
    assert_eq!(body["model"], "glm-5.1");
    assert_eq!(body["reasoning_effort"], "high");
    assert_eq!(body["reasoning_summary"], "auto");
    assert_eq!(
        body["messages"][0],
        serde_json::json!({"role":"system","content":"You are a helpful AI assistant that helps with software engineering tasks."})
    );
    let (gateway, headers, body) = &requests[1];
    assert_eq!(gateway, "intl");
    assert_eq!(headers[header::AUTHORIZATION], "Bearer intl-rotated");
    assert_eq!(headers[header::USER_AGENT], "IDE/2.108.1 CodeBuddy/2.108.1");
    assert_eq!(headers["x-ide-type"], "IDE");
    assert_eq!(headers[header::ACCEPT], "text/event-stream");
    assert_eq!(body["stream"], true);
    assert!(body.get("reasoning_effort").is_none(), "{body}");
    assert!(body.get("reasoning_summary").is_none(), "{body}");
    assert_eq!(
        body["messages"],
        serde_json::json!([
            {"role":"system","content":"You are CodeBuddy Code."},
            {"role":"user","content":[{"type":"text","text":"hi"}]}
        ])
    );
    gateway_task.abort();
    fixture_task.abort();
}
