// Ported from the legacy Kiro account (registry `kiro`, KiroExecutor,
// kiroRegion.ts and tokenRefresh/providers/kiro.ts): a staged IAM Identity
// Center session adopts onto its profile region's CodeWhisperer runtime,
// refreshes through AWS SSO OIDC (re-registering a refused client once and
// keeping the new one), and serves chat as a CodeWhisperer conversation whose
// AWS EventStream answer is translated back, streamed or folded; tool calls
// and results travel as Kiro toolUses/toolResults, and a tool name too long
// for Kiro is hash-truncated upstream and named back in the answer. A Kiro
// API key login adopts too: a non-expiring bearer with no refresh, sent with
// `tokentype: API_KEY`.

fn kiro_test_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xffff_ffff
}

fn kiro_test_frame(event_type: &str, payload: serde_json::Value) -> Vec<u8> {
    let mut headers = Vec::new();
    for (name, value) in [
        (":event-type", event_type),
        (":content-type", "application/json"),
        (":message-type", "event"),
    ] {
        headers.push(name.len() as u8);
        headers.extend_from_slice(name.as_bytes());
        headers.push(7);
        headers.extend_from_slice(&(value.len() as u16).to_be_bytes());
        headers.extend_from_slice(value.as_bytes());
    }
    let body = payload.to_string().into_bytes();
    let total = (12 + headers.len() + body.len() + 4) as u32;
    let mut frame = Vec::new();
    frame.extend_from_slice(&total.to_be_bytes());
    frame.extend_from_slice(&(headers.len() as u32).to_be_bytes());
    let prelude_crc = kiro_test_crc32(&frame);
    frame.extend_from_slice(&prelude_crc.to_be_bytes());
    frame.extend_from_slice(&headers);
    frame.extend_from_slice(&body);
    let message_crc = kiro_test_crc32(&frame);
    frame.extend_from_slice(&message_crc.to_be_bytes());
    frame
}

fn kiro_upstream_us_east_1() -> &'static str {
    "https://codewhisperer.us-east-1.amazonaws.com/generateAssistantResponse"
}

#[tokio::test]
async fn staged_kiro_session_refreshes_and_serves_translated_chat() {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("kiro-legacy.sqlite");
    let destination = directory.path().join("kiro-native.sqlite");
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
    let profile = "arn:aws:codewhisperer:eu-central-1:123456789012:profile/KIRO";
    for (id, specific) in [
        (
            "kiro-staged",
            serde_json::json!({"authMethod":"idc","provider":"Enterprise","profileArn":profile,"clientId":"old-client","clientSecret":"old-secret","region":"eu-north-1"}),
        ),
        (
            "kiro-api-key",
            serde_json::json!({"authMethod":"api_key","region":"us-east-1"}),
        ),
        (
            "kiro-idp-elsewhere",
            serde_json::json!({"authMethod":"external_idp","clientId":"c","scope":"s","tokenEndpoint":"https://idp.example.com/token"}),
        ),
    ] {
        sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,email,access_token,refresh_token,provider_specific_data,expires_at) VALUES (?,'kiro','oauth',1,'red','Kiro account','kiro@example.com','kiro-initial','kiro-refresh',?,'2033-05-18T03:33:20Z')")
            .bind(id)
            .bind(specific.to_string())
            .execute(&source_db)
            .await
            .unwrap();
    }
    // The legacy API key import stores an API key connection.
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,email,api_key,access_token,refresh_token,provider_specific_data,expires_at) VALUES ('kiro-key-typed','kiro','apikey',1,'red','Kiro key',NULL,'kiro-api-key-secret','kiro-api-key-secret',NULL,?,'2027-12-01T00:00:00Z')")
        .bind(serde_json::json!({"profileArn":null,"region":"us-east-1","authMethod":"api_key","provider":"API Key"}).to_string())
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
    for (id, refusal) in [(
        "kiro-idp-elsewhere",
        "legacy Kiro External IdP configuration requires migration",
    )] {
        assert_eq!(
            red_routerd::legacy_providers::adopt_kiro(&destination, id, STORAGE_KEY, STORAGE_KEY)
                .await
                .err(),
            Some(refusal)
        );
    }
    let report = red_routerd::legacy_providers::adopt_kiro(
        &destination,
        "kiro-staged",
        STORAGE_KEY,
        STORAGE_KEY,
    )
    .await
    .unwrap();
    assert_eq!(
        (report.imported, report.enabled, report.source_enabled),
        (1, false, true)
    );
    for id in ["kiro-api-key", "kiro-key-typed"] {
        let report =
            red_routerd::legacy_providers::adopt_kiro(&destination, id, STORAGE_KEY, STORAGE_KEY)
                .await
                .unwrap();
        assert_eq!(
            (report.imported, report.enabled, report.source_enabled),
            (1, false, true),
            "{id}"
        );
    }
    let output = sqlx::SqlitePool::connect(&dest_url).await.unwrap();
    let key_refresh_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM redrouter_control_provider_oauth WHERE provider_id IN ('kiro-api-key','kiro-key-typed')")
        .fetch_one(&output)
        .await
        .unwrap();
    assert_eq!(key_refresh_rows, 0);
    let key_expiry: i64 = sqlx::query_scalar(
        "SELECT expires_at_unix FROM redrouter_control_provider_auth WHERE provider_id='kiro-key-typed'",
    )
    .fetch_one(&output)
    .await
    .unwrap();
    assert_eq!(key_expiry, 0);
    let key_upstream: String = sqlx::query_scalar(
        "SELECT upstream_url FROM redrouter_control_providers WHERE id='kiro-key-typed'",
    )
    .fetch_one(&output)
    .await
    .unwrap();
    assert_eq!(key_upstream, kiro_upstream_us_east_1());
    let upstream: String = sqlx::query_scalar(
        "SELECT upstream_url FROM redrouter_control_providers WHERE id='kiro-staged'",
    )
    .fetch_one(&output)
    .await
    .unwrap();
    assert_eq!(
        upstream,
        "https://q.eu-central-1.amazonaws.com/generateAssistantResponse"
    );

    let token_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let registrations = Arc::new(AtomicUsize::new(0));
    let requests: Arc<Mutex<Vec<(HeaderMap, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let on_token = token_bodies.clone();
    let on_register = registrations.clone();
    let on_request = requests.clone();
    let app = Router::new()
        .route(
            "/kiro-oidc/token",
            post(move |Json(body): Json<serde_json::Value>| {
                let observed = on_token.clone();
                async move {
                    observed.lock().unwrap().push(body.clone());
                    if body["clientId"] == "new-client" {
                        Json(serde_json::json!({"accessToken":"kiro-rotated","refreshToken":"kiro-new-refresh","expiresIn":3600})).into_response()
                    } else {
                        (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error":"invalid_client"}))).into_response()
                    }
                }
            }),
        )
        .route(
            "/kiro-oidc/client/register",
            post(move |Json(body): Json<serde_json::Value>| {
                let observed = on_register.clone();
                async move {
                    assert_eq!(body["clientName"], "kiro-oauth-client");
                    observed.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({"clientId":"new-client","clientSecret":"new-secret","clientSecretExpiresAt":2_000_000_000}))
                }
            }),
        )
        .route(
            "/generateAssistantResponse",
            post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let observed = on_request.clone();
                async move {
                    let tool = body["conversationState"]["currentMessage"]["userInputMessage"]
                        ["userInputMessageContext"]["tools"][0]["toolSpecification"]["name"]
                        .as_str()
                        .map(str::to_owned);
                    observed.lock().unwrap().push((headers, body));
                    let mut stream = Vec::new();
                    if let Some(name) = tool {
                        stream.extend(kiro_test_frame("toolUseEvent", serde_json::json!({"name":name,"toolUseId":"tool-1","input":"{\"q\":1}"})));
                        stream.extend(kiro_test_frame("toolUseEvent", serde_json::json!({"name":name,"toolUseId":"tool-1","stop":true})));
                        return ([(header::CONTENT_TYPE, "application/vnd.amazon.eventstream")], stream).into_response();
                    }
                    stream.extend(kiro_test_frame("assistantResponseEvent", serde_json::json!({"content":"Hello"})));
                    stream.extend(kiro_test_frame("assistantResponseEvent", serde_json::json!({"content":" Kiro"})));
                    stream.extend(kiro_test_frame("metadataEvent", serde_json::json!({"usage":{"inputTokens":11,"outputTokens":2}})));
                    stream.extend(kiro_test_frame("meteringEvent", serde_json::json!({"usage":0.01})));
                    ([(header::CONTENT_TYPE, "application/vnd.amazon.eventstream")], stream).into_response()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(
        sqlx::query("UPDATE redrouter_control_providers SET enabled=1,upstream_url=? WHERE id IN ('kiro-staged','kiro-key-typed') AND enabled=0")
            .bind(format!("http://{address}/generateAssistantResponse"))
            .execute(&output)
            .await
            .unwrap()
            .rows_affected(),
        2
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
    for expected_tokens in [2, 3] {
        // A refresh waits out the previous one's settle window.
        let mut refreshed = None;
        for _ in 0..40 {
            let response = client
                .post(format!(
                    "{base}/api/admin/providers/kiro-staged/oauth/refresh"
                ))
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
        let refreshed = refreshed.expect("the refresh lease never settled");
        assert_eq!(refreshed["refresh"]["ok"], true, "{refreshed}");
        assert_eq!(
            token_bodies.lock().unwrap().len(),
            expected_tokens,
            "{refreshed}"
        );
    }
    {
        let bodies = token_bodies.lock().unwrap();
        assert_eq!(
            bodies[0],
            serde_json::json!({"clientId":"old-client","clientSecret":"old-secret","refreshToken":"kiro-refresh","grantType":"refresh_token"})
        );
        assert_eq!(bodies[1]["clientId"], "new-client");
        // The second refresh used the kept client and the rotated token.
        assert_eq!(bodies[2]["clientId"], "new-client");
        assert_eq!(bodies[2]["refreshToken"], "kiro-new-refresh");
    }
    assert_eq!(registrations.load(Ordering::SeqCst), 1);
    assert_eq!(
        client
            .put(format!("{base}/api/admin/combos/kiro-sonnet"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"strategy":"priority","targets":[{"provider_id":"kiro-staged","model":"claude-sonnet-4-5"}]}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"kiro-sonnet","messages":[{"role":"system","content":"be brief"},{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let folded: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(folded["object"], "chat.completion");
    assert_eq!(folded["choices"][0]["message"]["content"], "Hello Kiro");
    assert_eq!(folded["usage"]["total_tokens"], 13);
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"kiro-sonnet","stream":true,"messages":[{"role":"user","content":"again"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains(r#""delta":{"content":" Kiro"}"#), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");
    // The adopted API key serves chat with its key and `tokentype: API_KEY`.
    assert_eq!(
        client
            .put(format!("{base}/api/admin/combos/kiro-key"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"strategy":"priority","targets":[{"provider_id":"kiro-key-typed","model":"claude-sonnet-4-5"}]}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"kiro-key","messages":[{"role":"user","content":"key"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    // A tool round trip: the history's call and result become toolUses and
    // toolResults, and the over-long tool name is truncated for Kiro and
    // named back in the answer. Tools reach the upstream sorted by name
    // (legacy sortToolsByName), so the long tool stays first.
    let long_name = format!("mcp__workspace__{}", "a".repeat(60));
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"kiro-sonnet","stream":true,"messages":[
            {"role":"user","content":"x"},
            {"role":"assistant","content":null,"tool_calls":[{"id":"call_a","type":"function","function":{"name":"zz","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"call_a","content":"done"}
        ],"tools":[
            {"type":"function","function":{"name":long_name,"description":"long","parameters":{"type":"object","properties":{"q":{"anyOf":[{"type":"number"}]}},"additionalProperties":false}}},
            {"type":"function","function":{"name":"zz","parameters":{}}}
        ]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains(&format!(r#""name":"{long_name}""#)), "{text}");
    assert!(text.contains(r#""finish_reason":"tool_calls""#), "{text}");
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    {
        let (headers, body) = &requests[2];
        assert_eq!(headers[header::AUTHORIZATION], "Bearer kiro-api-key-secret");
        assert_eq!(headers["tokentype"], "API_KEY");
        assert!(body.get("profileArn").is_none(), "{body}");
    }
    {
        let state = &requests[3].1["conversationState"];
        let current = &state["currentMessage"]["userInputMessage"];
        let context = &current["userInputMessageContext"];
        assert_eq!(context["toolResults"][0]["toolUseId"], "call_a");
        assert_eq!(context["toolResults"][0]["content"][0]["text"], "done");
        let spec = &context["tools"][0]["toolSpecification"];
        let truncated = spec["name"].as_str().unwrap();
        assert_eq!(truncated.len(), 64);
        assert!(truncated.starts_with(&long_name[..56]), "{truncated}");
        assert_eq!(
            spec["inputSchema"]["json"],
            serde_json::json!({"type":"object","properties":{"q":{}},"required":[]})
        );
        assert_eq!(
            state["history"][1]["assistantResponseMessage"]["toolUses"][0],
            serde_json::json!({"toolUseId":"call_a","name":"zz","input":{}})
        );
    }
    let (headers, body) = &requests[0];
    assert_eq!(headers[header::AUTHORIZATION], "Bearer kiro-rotated");
    assert_eq!(
        headers["x-amz-target"],
        "AmazonCodeWhispererStreamingService.GenerateAssistantResponse"
    );
    assert_eq!(
        headers[header::ACCEPT],
        "application/vnd.amazon.eventstream"
    );
    assert!(headers.get("tokentype").is_none());
    assert_eq!(body["profileArn"], profile);
    let state = &body["conversationState"];
    assert_eq!(state["chatTriggerType"], "MANUAL");
    let current = &state["currentMessage"]["userInputMessage"];
    assert_eq!(current["modelId"], "claude-sonnet-4.5");
    let content = current["content"].as_str().unwrap();
    assert!(
        content.starts_with("[Context: Current time is "),
        "{content}"
    );
    assert!(
        content.ends_with("<system-reminder>\nbe brief\n</system-reminder>\n\nhi"),
        "{content}"
    );
    assert_eq!(state["history"], serde_json::json!([]));
    assert!(body.get("model").is_none() && body.get("messages").is_none());
    gateway_task.abort();
    fixture_task.abort();
}
