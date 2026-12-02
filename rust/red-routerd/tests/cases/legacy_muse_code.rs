// Ported from the legacy Muse Code account (registry `muse-code` on the
// default executor, museCode.ts, museCodeAuth.ts and
// tokenRefresh/providers/museCode.ts): a staged device login whose bearer is
// still its `dca:` device token adopts due for the key mint, mints the
// inference key from the device token (keeping the device token as the
// refresh credential), and serves Responses requests and translated chat at
// the Responses endpoint with the Muse CLI inference User-Agent and replayed
// plaintext reasoning dropped (opaque transport). A pasted META_API_KEY
// adopts as a static bearer with no refresh, a device token the mint rejects
// needs re-authentication, and unreviewed metadata or a non-HTTPS base URL
// are refused.
#[tokio::test]
async fn staged_muse_code_logins_mint_keys_and_serve_responses() {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("muse-legacy.sqlite");
    let destination = directory.path().join("muse-native.sqlite");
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
    // A device login whose mint at login failed: the bearer is the device token.
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,email,access_token,refresh_token,provider_specific_data,expires_at) VALUES ('muse-device','muse-code','oauth',1,'red','Muse device','ada@example.com','dca:device-1','dca:device-1',?,'2033-05-18T03:33:20Z')")
        .bind(serde_json::json!({"dcaToken":"dca:device-1","authKind":"oauth","dcaExpiresAt":"2033-05-18T03:33:20.000Z","excludedModels":["private-*"]}).to_string())
        .execute(&source_db)
        .await
        .unwrap();
    // A minted key whose device token the mint no longer accepts.
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data) VALUES ('muse-revoked','muse-code','oauth',1,'red','Muse revoked','muse-old-key','dca:revoked',?)")
        .bind(serde_json::json!({"baseUrl":"https://api.meta.ai/v1","subsTierName":"Pro","isSubsActive":true}).to_string())
        .execute(&source_db)
        .await
        .unwrap();
    // A pasted META_API_KEY.
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,api_key,provider_specific_data) VALUES ('muse-key','muse-code','apikey',1,'red','Muse key','meta-api-key','{}')")
        .execute(&source_db)
        .await
        .unwrap();
    for (id, specific) in [
        (
            "muse-unreviewed",
            serde_json::json!({"dcaToken":"dca:x","customUserAgent":"other"}),
        ),
        (
            "muse-plain-http",
            serde_json::json!({"dcaToken":"dca:x","baseUrl":"http://api.meta.ai/v1"}),
        ),
    ] {
        sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data) VALUES (?,'muse-code','oauth',1,'red','Muse refused','dca:x','dca:x',?)")
            .bind(id)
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
    for (id, refusal) in [
        (
            "muse-unreviewed",
            "legacy Muse Code configuration requires migration",
        ),
        (
            "muse-plain-http",
            "legacy Muse Code base URL requires migration",
        ),
    ] {
        assert_eq!(
            red_routerd::legacy_providers::adopt_muse_code(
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
    for id in ["muse-device", "muse-revoked", "muse-key"] {
        let report = red_routerd::legacy_providers::adopt_muse_code(
            &destination,
            id,
            STORAGE_KEY,
            STORAGE_KEY,
        )
        .await
        .unwrap();
        assert_eq!(
            (report.imported, report.enabled, report.source_enabled),
            (1, false, true),
            "{id}"
        );
    }
    let mints: Arc<Mutex<Vec<(HeaderMap, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let requests: Arc<Mutex<Vec<(HeaderMap, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let on_mint = mints.clone();
    let on_request = requests.clone();
    let app = Router::new()
        .route(
            "/muse-code-key",
            post(move |headers: HeaderMap, body: Bytes| {
                let observed = on_mint.clone();
                async move {
                    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let revoked = headers[header::AUTHORIZATION] == "Bearer dca:revoked";
                    observed.lock().unwrap().push((headers, body));
                    if revoked {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(serde_json::json!({"error":"invalid_token"})),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({
                        "api_key":"muse-minted-1",
                        "base_url":"https://api.meta.ai/v1/",
                        "user_email":"ada@example.com",
                        "user_full_name":"Ada",
                        "subs_tier_name":"Pro",
                        "is_subs_active":true
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/v1/responses",
            post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let observed = on_request.clone();
                async move {
                    let stream = body["stream"] == true;
                    observed.lock().unwrap().push((headers, body));
                    if stream {
                        let events = [
                            serde_json::json!({"type":"response.created","response":{"model":"muse-spark-1.3"}}),
                            serde_json::json!({"type":"response.output_text.delta","delta":"translated "}),
                            serde_json::json!({"type":"response.output_text.delta","delta":"muse"}),
                            serde_json::json!({"type":"response.completed","response":{"model":"muse-spark-1.3","usage":{"input_tokens":4,"output_tokens":2,"total_tokens":6}}}),
                        ];
                        return (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            events
                                .iter()
                                .map(|event| format!("data: {event}\n\n"))
                                .collect::<String>(),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({
                        "id":"resp_muse",
                        "object":"response",
                        "status":"completed",
                        "model":"muse-spark-1.3",
                        "output":[{"type":"message","id":"msg_muse","role":"assistant","status":"completed","content":[{"type":"output_text","text":"muse answer","annotations":[]}]}],
                        "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
                    }))
                    .into_response()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = sqlx::SqlitePool::connect(&dest_url).await.unwrap();
    // Every adopted account calls its Responses path; the static bearers have no refresh.
    let upstreams: Vec<(String, String)> = sqlx::query_as(
        "SELECT id,upstream_url FROM redrouter_control_providers WHERE provider='muse-code' ORDER BY id",
    )
    .fetch_all(&output)
    .await
    .unwrap();
    assert_eq!(
        upstreams,
        ["muse-device", "muse-key", "muse-revoked"]
            .map(|id| (id.to_owned(), "https://api.meta.ai/v1/responses".to_owned()))
            .to_vec()
    );
    let refreshable: Vec<String> = sqlx::query_scalar(
        "SELECT provider_id FROM redrouter_control_provider_oauth ORDER BY provider_id",
    )
    .fetch_all(&output)
    .await
    .unwrap();
    assert_eq!(refreshable, ["muse-device", "muse-revoked"]);
    let expiries: Vec<(String, i64)> = sqlx::query_as(
        "SELECT provider_id,expires_at_unix FROM redrouter_control_provider_auth ORDER BY provider_id",
    )
    .fetch_all(&output)
    .await
    .unwrap();
    assert_eq!(expiries[0], ("muse-device".to_owned(), 1));
    assert_eq!(expiries[1], ("muse-key".to_owned(), 0));
    assert!(expiries[2].1 > 1_700_000_000, "{expiries:?}");
    assert_eq!(
        sqlx::query("UPDATE redrouter_control_providers SET enabled=1,upstream_url=? WHERE provider='muse-code' AND enabled=0")
            .bind(format!("http://{address}/v1/responses"))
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
    // Both refreshes share the Muse Code lane; each waits out the previous one.
    let mut outcomes = Vec::new();
    for id in ["muse-device", "muse-revoked"] {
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
    assert_eq!(outcomes[1]["refresh"]["ok"], false, "{}", outcomes[1]);
    assert_eq!(
        outcomes[1]["refresh"]["category"], "reauth_required",
        "{}",
        outcomes[1]
    );
    {
        let mints = mints.lock().unwrap();
        let (headers, body) = mints
            .iter()
            .find(|(headers, _)| headers[header::AUTHORIZATION] == "Bearer dca:device-1")
            .expect("the device token minted a key");
        assert_eq!(body, &serde_json::json!({"dca_token":"dca:device-1"}));
        assert_eq!(headers[header::USER_AGENT], "muse-code/1.0.2");
        assert_eq!(headers[header::ACCEPT], "application/json");
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    }
    // The device token stays the refresh credential: a second mint presents it again.
    let mut second = None;
    for _ in 0..40 {
        let response = client
            .post(format!(
                "{base}/api/admin/providers/muse-device/oauth/refresh"
            ))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap();
        let body: serde_json::Value = response.json().await.unwrap();
        if body["refresh"]["category"] != "refresh_in_progress" {
            second = Some(body);
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let second = second.expect("the refresh lease never settled");
    assert_eq!(second["refresh"]["ok"], true, "{second}");
    assert!(
        mints
            .lock()
            .unwrap()
            .iter()
            .filter(|(headers, _)| headers[header::AUTHORIZATION] == "Bearer dca:device-1")
            .count()
            >= 2
    );
    for (id, provider, protocol) in [
        ("muse-native", "muse-device", "openai-responses"),
        ("muse-chat", "muse-device", "openai-to-responses"),
        ("muse-pasted", "muse-key", "openai-responses"),
    ] {
        let response = client
            .put(format!("{base}/api/admin/combos/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"protocol":protocol,"strategy":"priority","targets":[{"provider_id":provider,"model":"muse-spark-1.3"}]}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{id}: {text}");
    }
    // A Responses client: passed through with the minted key, the Muse CLI
    // identity and the replayed plaintext reasoning dropped.
    let response = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"muse-native",
            "input":[
                {"type":"reasoning","content":[{"type":"reasoning_text","text":"earlier thoughts"}]},
                {"type":"message","role":"user","content":[{"type":"input_text","text":"hi muse"}]}
            ]
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        answer["output"][0]["content"][0]["text"], "muse answer",
        "{text}"
    );
    // A chat client: translated to Responses, streamed upstream and folded back.
    let folded = chat_model_with_body(
        &client,
        &base,
        CLIENT_KEY,
        serde_json::json!({"model":"muse-chat","messages":[{"role":"user","content":"hello"}]}),
    )
    .await;
    let status = folded.status();
    let text = folded.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let folded: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        folded["choices"][0]["message"]["content"], "translated muse",
        "{text}"
    );
    // The pasted key is the bearer as stored.
    let response = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"muse-pasted","input":"hi"}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let inference_agent =
        "muse-build/1.3.0 (interactive; macos-aarch64; build ac7280f2aca67769d1455a8847bb502b617d50f6)";
    for (index, bearer) in [
        (0, "Bearer muse-minted-1"),
        (1, "Bearer muse-minted-1"),
        (2, "Bearer meta-api-key"),
    ] {
        let (headers, _) = &requests[index];
        assert_eq!(headers[header::AUTHORIZATION], bearer, "{index}");
        assert_eq!(headers[header::USER_AGENT], inference_agent, "{index}");
    }
    let (_, native) = &requests[0];
    assert_eq!(native["model"], "muse-spark-1.3");
    assert_eq!(
        native["input"],
        serde_json::json!([{"type":"message","role":"user","content":[{"type":"input_text","text":"hi muse"}]}])
    );
    let (_, translated) = &requests[1];
    assert_eq!(translated["stream"], true);
    assert!(translated.get("messages").is_none(), "{translated}");
    gateway_task.abort();
    fixture_task.abort();
}
