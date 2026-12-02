// Ported from the legacy Qoder accounts (open-sse/executors/qoder.ts and
// qoder-cn.ts with the qoderCn* services): a global DashScope key adopts and
// serves chat with the Qwen Code identity, the mapped model and the envelope
// unwrap; a China device login adopts with its user and machine ids and
// serves chat as one signed Encode=1 agent-chat request built from the live
// model catalog, inline images uploaded first, the envelope stream answered
// as OpenAI chunks or folded into one completion.

async fn qoder_staged_database(
    directory: &TempDir,
    rows: &[(&str, serde_json::Value)],
) -> (std::path::PathBuf, String) {
    let source = directory.path().join("qoder-legacy.sqlite");
    let destination = directory.path().join("qoder-native.sqlite");
    let url_of = |path: &std::path::Path| {
        format!(
            "{}?mode=rwc",
            Url::from_file_path(path)
                .unwrap()
                .as_str()
                .replacen("file:", "sqlite:", 1)
        )
    };
    let source_db = sqlx::SqlitePool::connect(&url_of(&source)).await.unwrap();
    sqlx::raw_sql("CREATE TABLE provider_connections (id TEXT PRIMARY KEY,provider TEXT,auth_type TEXT,is_active INTEGER,tenant_id TEXT,name TEXT,display_name TEXT,email TEXT,access_token TEXT,refresh_token TEXT,id_token TEXT,provider_specific_data TEXT,project_id TEXT,token_type TEXT,scope TEXT,per_key_proxy_enabled INTEGER,proxy_enabled INTEGER,max_concurrent INTEGER,priority INTEGER,global_priority INTEGER,backoff_level INTEGER,rate_limit_protection INTEGER,quota_window_thresholds_json TEXT,rate_limit_overrides_json TEXT,rate_limited_until TEXT,default_model TEXT,\"group\" TEXT,api_key TEXT,test_status TEXT,error_code TEXT,last_error TEXT,last_error_type TEXT,last_error_source TEXT,expires_at TEXT,token_expires_at TEXT)")
        .execute(&source_db)
        .await
        .unwrap();
    for (insert, specific) in rows {
        sqlx::query(insert)
            .bind(specific.to_string())
            .execute(&source_db)
            .await
            .unwrap();
    }
    source_db.close().await;
    let dest_url = url_of(&destination);
    Database::connect(Backend::Sqlite, &dest_url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    red_routerd::legacy_providers::stage(&source, &destination, STORAGE_KEY)
        .await
        .unwrap();
    (destination, dest_url)
}

async fn qoder_gateway(
    dest_url: &str,
    ids: &[&str],
    upstream: String,
) -> (String, tokio::task::JoinHandle<()>) {
    let output = sqlx::SqlitePool::connect(dest_url).await.unwrap();
    for id in ids {
        assert_eq!(
            sqlx::query("UPDATE redrouter_control_providers SET enabled=1,upstream_url=? WHERE id=? AND enabled=0")
                .bind(upstream.as_str())
                .bind(*id)
                .execute(&output)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
    }
    output.close().await;
    let db = Arc::new(Database::connect(Backend::Sqlite, dest_url).await.unwrap());
    let token_endpoint = Url::parse("http://127.0.0.1:1/token").unwrap();
    let control = ControlPlane::new_with_oauth_refresh_endpoints(
        db,
        ADMIN_KEY,
        STORAGE_KEY,
        true,
        token_endpoint.clone(),
        token_endpoint,
    )
    .await
    .unwrap();
    gateway(control).await
}

async fn qoder_combo(client: &reqwest::Client, base: &str, id: &str, provider: &str, model: &str) {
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

#[tokio::test]
async fn staged_qoder_dashscope_key_serves_mapped_chat_and_unwraps_envelopes() {
    let directory = TempDir::new().unwrap();
    let (destination, dest_url) = qoder_staged_database(
        &directory,
        &[
            ("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,api_key,provider_specific_data) VALUES ('qoder-key','qoder','apikey',1,'red','Qoder key','sk-dash',?)", serde_json::json!({})),
            ("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,api_key,provider_specific_data) VALUES ('qoder-pat','qoder','apikey',1,'red','Qoder PAT','pt-personal',?)", serde_json::json!({})),
            ("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data,expires_at) VALUES ('qoder-oauth','qoder','oauth',1,'red','Qoder OAuth','oauth-access','oauth-refresh',?,'2033-05-18T03:33:20Z')", serde_json::json!({})),
        ],
    )
    .await;
    let report = red_routerd::legacy_providers::adopt_qoder(
        &destination,
        "qoder-key",
        STORAGE_KEY,
        STORAGE_KEY,
    )
    .await
    .unwrap();
    assert_eq!(
        (report.imported, report.enabled, report.source_enabled),
        (1, false, true)
    );
    for id in ["qoder-pat", "qoder-oauth"] {
        assert!(
            red_routerd::legacy_providers::adopt_qoder(&destination, id, STORAGE_KEY, STORAGE_KEY)
                .await
                .is_err(),
            "{id}"
        );
    }
    let requests: Arc<Mutex<Vec<(HeaderMap, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let on_request = requests.clone();
    let app = Router::new().route(
        "/compatible-mode/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
            let observed = on_request.clone();
            async move {
                let rejected = body["messages"][0]["content"] == "reject";
                observed.lock().unwrap().push((headers, body));
                let sse = if rejected {
                    "data: {\"statusCodeValue\":401,\"body\":\"bad key\"}\n\n".to_owned()
                } else {
                    let chunk = serde_json::json!({"id":"q-1","object":"chat.completion.chunk","created":1,"model":"coder-model","choices":[{"index":0,"delta":{"role":"assistant","content":"dash answer"},"finish_reason":"stop"}]});
                    format!("data: {chunk}\n\ndata: [DONE]\n\n")
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = qoder_gateway(
        &dest_url,
        &["qoder-key"],
        format!("http://{address}/compatible-mode/v1/chat/completions"),
    )
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    qoder_combo(&client, &base, "qoder-plus", "qoder-key", "qwen3.6-plus").await;
    let response = chat_model_with_body(
        &client,
        &base,
        CLIENT_KEY,
        serde_json::json!({"model":"qoder-plus","stream":true,"thinking":{"type":"enabled"},"enable_thinking":true,"tool_choice":"required","tools":[{"type":"function","function":{"name":"f","parameters":{"type":"object"}}}],"messages":[{"role":"user","content":"hi"}]}),
    )
    .await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("dash answer"), "{text}");
    let rejected = chat_model_with_body(
        &client,
        &base,
        CLIENT_KEY,
        serde_json::json!({"model":"qoder-plus","stream":true,"messages":[{"role":"user","content":"reject"}]}),
    )
    .await;
    assert_ne!(rejected.status(), StatusCode::OK);
    let requests = requests.lock().unwrap();
    assert!(requests.len() >= 2);
    let (headers, body) = &requests[0];
    assert_eq!(headers[header::AUTHORIZATION], "Bearer sk-dash");
    assert_eq!(headers["x-dashscope-authtype"], "qwen-oauth");
    assert_eq!(headers["x-dashscope-cachecontrol"], "enable");
    assert_eq!(headers["x-stainless-lang"], "js");
    assert!(headers[header::USER_AGENT]
        .to_str()
        .unwrap()
        .starts_with("QwenCode/0.19.3 ("));
    assert_eq!(
        headers[header::USER_AGENT],
        headers["x-dashscope-useragent"]
    );
    assert_eq!(body["model"], "coder-model");
    assert_eq!(body["tool_choice"], "auto");
    drop(requests);
    gateway_task.abort();
    fixture_task.abort();
}

/// Legacy `encodeQoderCnBody` is an involution on the reordering; the
/// substitution is undone with the two alphabets.
fn qoder_cn_decode(encoded: &[u8]) -> serde_json::Value {
    const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const QODER: &[u8; 64] = b"_doRTgHZBKcGVjlvpC,@aFSx#DPuNJme&i*MzLOEn)sUrthbf%Y^w.(kIQyXqWA!";
    let substituted: Vec<u8> = encoded
        .iter()
        .map(|byte| {
            if *byte == b'$' {
                b'='
            } else {
                STANDARD[QODER
                    .iter()
                    .position(|candidate| candidate == byte)
                    .unwrap()]
            }
        })
        .collect();
    let third = substituted.len() / 3;
    let length = substituted.len();
    let mut base64 = substituted[length - third..].to_vec();
    base64.extend_from_slice(&substituted[third..length - third]);
    base64.extend_from_slice(&substituted[..third]);
    let plain = base64::engine::general_purpose::STANDARD
        .decode(base64)
        .unwrap();
    serde_json::from_slice(&plain).unwrap()
}

#[tokio::test]
async fn staged_qoder_cn_device_login_signs_agent_chat_and_folds_answers() {
    let directory = TempDir::new().unwrap();
    let machine = "11111111-2222-4333-8444-555555555555";
    let (destination, dest_url) = qoder_staged_database(
        &directory,
        &[
            ("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,email,access_token,provider_specific_data,expires_at) VALUES ('qoder-cn-device','qoder-cn','oauth',1,'red','Qoder CN','ada@example.com','dt-device-token',?,'2033-05-18T03:33:20Z')", serde_json::json!({"authMethod":"device","userId":"user-1","machineId":machine,"region":"cn"})),
            ("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,api_key,provider_specific_data) VALUES ('qoder-cn-orphan','qoder-cn','apikey',1,'red','Qoder CN orphan','dt-no-user',?)", serde_json::json!({})),
        ],
    )
    .await;
    let report = red_routerd::legacy_providers::adopt_qoder_cn(
        &destination,
        "qoder-cn-device",
        STORAGE_KEY,
        STORAGE_KEY,
    )
    .await
    .unwrap();
    assert_eq!(
        (report.imported, report.enabled, report.source_enabled),
        (1, false, true)
    );
    assert!(red_routerd::legacy_providers::adopt_qoder_cn(
        &destination,
        "qoder-cn-orphan",
        STORAGE_KEY,
        STORAGE_KEY
    )
    .await
    .is_err());
    let catalogs = Arc::new(AtomicUsize::new(0));
    let uploads: Arc<Mutex<Vec<HeaderMap>>> = Arc::new(Mutex::new(Vec::new()));
    let chats: Arc<Mutex<Vec<(HeaderMap, Bytes, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let on_catalog = catalogs.clone();
    let on_upload = uploads.clone();
    let on_chat = chats.clone();
    let app = Router::new()
        .route(
            "/algo/api/v2/model/list",
            get(move |headers: HeaderMap| {
                let observed = on_catalog.clone();
                async move {
                    assert_eq!(headers["cosy-sigpath"], "/api/v2/model/list");
                    assert_eq!(headers["cosy-user"], "user-1");
                    observed.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({"chat":[{"key":"qmodel","display_name":"Qwen","enable":true,"max_input_tokens":100000,"max_output_tokens":4096,"is_reasoning":true,"source":"system"}]}))
                }
            }),
        )
        .route(
            "/algo/api/v2/image/upload",
            axum::routing::put(move |headers: HeaderMap| {
                let observed = on_upload.clone();
                async move {
                    observed.lock().unwrap().push(headers);
                    Json(serde_json::json!({"result":{"imageUrls":["https://cdn.example.com/uploaded.png"]}}))
                }
            }),
        )
        .route(
            "/algo/api/v2/service/pro/sse/agent_chat_generation",
            post(
                move |axum::extract::RawQuery(query): axum::extract::RawQuery,
                      headers: HeaderMap,
                      body: Bytes| {
                let observed = on_chat.clone();
                async move {
                    assert_eq!(
                        query.as_deref(),
                        Some("FetchKeys=llm_model_result&AgentId=agent_common&Encode=1")
                    );
                    let payload = qoder_cn_decode(&body);
                    let quota = payload["chat_context"]["text"] == "quota";
                    observed.lock().unwrap().push((headers, body, payload));
                    let envelope = |value: serde_json::Value| format!("data: {}\n\n", serde_json::json!({"statusCodeValue":200,"body":value.to_string()}));
                    let sse = if quota {
                        "data: {\"statusCodeValue\":500,\"body\":\"{\\\"code\\\":\\\"112\\\"}\"}\n\n".to_owned()
                    } else {
                        [
                            envelope(serde_json::json!({"id":"cn-1","created":7,"model":"qmodel","choices":[{"index":0,"delta":{"role":"assistant","content":"cn "}}]})),
                            envelope(serde_json::json!({"id":"cn-1","created":7,"model":"qmodel","choices":[{"index":0,"delta":{"content":"answer"},"finish_reason":"stop"}]})),
                            envelope(serde_json::json!({"id":"cn-1","created":7,"choices":[],"usage":{"input_tokens":5,"output_tokens":2}})),
                            "data: [DONE]\n\n".to_owned(),
                        ]
                        .concat()
                    };
                    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = qoder_gateway(
        &dest_url,
        &["qoder-cn-device"],
        format!("http://{address}/algo/api/v2/service/pro/sse/agent_chat_generation"),
    )
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    qoder_combo(&client, &base, "qoder-cn-chat", "qoder-cn-device", "qmodel").await;
    let response = chat_model_with_body(
        &client,
        &base,
        CLIENT_KEY,
        serde_json::json!({"model":"qoder-cn-chat","messages":[
            {"role":"system","content":"Be brief."},
            {"role":"user","content":[{"type":"text","text":"Look"},{"type":"image_url","image_url":{"url":"data:image/png;base64,iVBORw0KGgo="}}]}
        ]}),
    )
    .await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let folded: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(folded["object"], "chat.completion");
    assert_eq!(folded["choices"][0]["message"]["content"], "cn answer");
    assert_eq!(folded["choices"][0]["finish_reason"], "stop");
    assert_eq!(folded["usage"]["prompt_tokens"], 5);
    assert_eq!(folded["usage"]["total_tokens"], 7);
    let streamed = chat_model_with_body(
        &client,
        &base,
        CLIENT_KEY,
        serde_json::json!({"model":"qoder-cn-chat","stream":true,"messages":[{"role":"user","content":"hi"}]}),
    )
    .await;
    assert_eq!(streamed.status(), StatusCode::OK);
    let streamed = streamed.text().await.unwrap();
    assert!(streamed.contains("\"content\":\"cn \""), "{streamed}");
    assert!(streamed.contains("data: [DONE]"), "{streamed}");
    let quota = chat_model_with_body(
        &client,
        &base,
        CLIENT_KEY,
        serde_json::json!({"model":"qoder-cn-chat","stream":true,"messages":[{"role":"user","content":"quota"}]}),
    )
    .await;
    assert_ne!(quota.status(), StatusCode::OK);
    // One catalog read serves every request of the hour.
    assert_eq!(catalogs.load(Ordering::SeqCst), 1);
    let uploads = uploads.lock().unwrap();
    assert_eq!(uploads.len(), 1);
    assert_eq!(uploads[0]["cosy-sigpath"], "/api/v2/image/upload");
    assert!(uploads[0][header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("multipart/form-data; boundary=----OmniRouteQoder"));
    drop(uploads);
    let chats = chats.lock().unwrap();
    assert!(chats.len() >= 3);
    let (headers, body, payload) = &chats[0];
    assert!(headers[header::AUTHORIZATION]
        .to_str()
        .unwrap()
        .starts_with("Bearer COSY."));
    assert_eq!(headers["cosy-user"], "user-1");
    assert_eq!(headers["cosy-machineid"], machine);
    assert_eq!(
        headers["cosy-sigpath"],
        "/api/v2/service/pro/sse/agent_chat_generation"
    );
    assert_eq!(headers["cosy-bodylength"], body.len().to_string());
    assert_eq!(
        headers["cosy-bodyhash"],
        hex::encode(md5::Md5::digest(body))
    );
    assert_eq!(headers["x-model-key"], "qmodel");
    assert_eq!(headers["x-model-source"], "system");
    assert_eq!(headers[header::ACCEPT], "text/event-stream");
    assert_eq!(payload["system"], "Be brief.");
    assert_eq!(payload["model_config"]["key"], "qmodel");
    assert_eq!(payload["parameters"]["max_tokens"], 4096);
    assert_eq!(payload["stream"], true);
    assert_eq!(payload["session_type"], "qodercli");
    assert_eq!(
        payload["messages"],
        serde_json::json!([{"role":"user","content":[{"type":"text","text":"Look"},{"type":"image_url","image_url":{"url":"https://cdn.example.com/uploaded.png"}}]}])
    );
    drop(chats);
    gateway_task.abort();
    fixture_task.abort();
}
