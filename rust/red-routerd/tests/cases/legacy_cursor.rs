// Ported from the legacy Cursor account (registry `cursor` and `cursor-api`,
// CursorExecutor, tokenRefresh/providers/cursor.ts and cursorApiKeyAuth.ts):
// a staged Cursor IDE session and a Cursor user API key adopt, refresh at the
// token exchange (the API key stays the refresh credential), and chat is
// served over the agent.v1 Connect RPC on HTTP/2: the agent host comes from
// GetServerConfig, the request context is answered on the same stream and the
// interaction updates come back as OpenAI chunks or one completion. Client
// tools are declared to Cursor; an MCP call and a bridged built-in read come
// back as tool calls, and their results are answered on the same open stream.
// An account with privacy mode off uses its non-privacy agent host, and a
// session without a refresh token adopts as an expiring bearer.

/// A length-delimited protobuf field with one-byte tag and length.
fn cursor_test_len(field: u8, body: &[u8]) -> Vec<u8> {
    assert!(body.len() < 128);
    let mut out = vec![(field << 3) | 2, body.len() as u8];
    out.extend_from_slice(body);
    out
}

fn cursor_test_frame(flags: u8, payload: &[u8]) -> Bytes {
    let mut out = vec![flags];
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    Bytes::from(out)
}

fn cursor_test_contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Reads one complete Connect frame from the request body.
async fn cursor_test_read_frame(body: &mut h2::RecvStream, buffer: &mut Vec<u8>) -> Vec<u8> {
    loop {
        if buffer.len() >= 5 {
            let length = u32::from_be_bytes([buffer[1], buffer[2], buffer[3], buffer[4]]) as usize;
            if buffer.len() >= 5 + length {
                let frame = buffer[5..5 + length].to_vec();
                buffer.drain(..5 + length);
                return frame;
            }
        }
        let chunk = body.data().await.unwrap().unwrap();
        let _ = body.flow_control().release_capacity(chunk.len());
        buffer.extend_from_slice(&chunk);
    }
}

type CursorTestSeen = Arc<Mutex<Vec<(http::HeaderMap, Vec<u8>)>>>;

/// A cleartext HTTP/2 Cursor agent: asks for the request context, checks the
/// answer, then streams "Hello world" and ends the turn with usage. A run
/// declaring `get_weather` first calls that tool, then Cursor's built-in read,
/// and waits on the stream for each result before answering "Done".
async fn cursor_test_agent(listener: tokio::net::TcpListener, seen: CursorTestSeen) {
    loop {
        let (socket, _) = listener.accept().await.unwrap();
        let seen = seen.clone();
        tokio::spawn(async move {
            let mut connection = h2::server::handshake(socket).await.unwrap();
            while let Some(Ok((request, mut respond))) = connection.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let (parts, mut body) = request.into_parts();
                    let mut buffer = Vec::new();
                    let run = cursor_test_read_frame(&mut body, &mut buffer).await;
                    seen.lock().unwrap().push((parts.headers, run.clone()));
                    let response = http::Response::builder()
                        .status(200)
                        .header("content-type", "application/connect+proto")
                        .body(())
                        .unwrap();
                    let mut send = respond.send_response(response, false).unwrap();
                    // ExecServerMessage { id: 1, request_context_args: {} }
                    let context = cursor_test_len(2, &[0x08, 0x01, 0x52, 0x00]);
                    send.send_data(cursor_test_frame(0, &context), false)
                        .unwrap();
                    let answer = cursor_test_read_frame(&mut body, &mut buffer).await;
                    let texts: &[&str] = if cursor_test_contains(&run, b"get_weather") {
                        // The request context declares the client tools.
                        assert!(cursor_test_contains(&answer, b"get_weather"));
                        assert!(cursor_test_contains(&answer, b"omniroute"));
                        // ExecServerMessage { id: 2, exec_id: "x1", mcp_args: {
                        // name: "get_weather", args: { city: "Paris" } } }
                        let entry = [
                            cursor_test_len(1, b"city"),
                            cursor_test_len(2, &cursor_test_len(3, b"Paris")),
                        ]
                        .concat();
                        let args = [
                            cursor_test_len(1, b"get_weather"),
                            cursor_test_len(2, &entry),
                        ]
                        .concat();
                        let call = [
                            vec![0x08, 0x02],
                            cursor_test_len(15, b"x1"),
                            cursor_test_len(11, &args),
                        ]
                        .concat();
                        send.send_data(cursor_test_frame(0, &cursor_test_len(2, &call)), false)
                            .unwrap();
                        // The client's result comes back as the MCP result.
                        let result = cursor_test_read_frame(&mut body, &mut buffer).await;
                        assert!(cursor_test_contains(&result, &cursor_test_len(15, b"x1")));
                        assert!(cursor_test_contains(&result, b"sunny"));
                        // ExecServerMessage { id: 3, exec_id: "x2", read_args: {
                        // path: "notes.md" } }
                        let read = [
                            vec![0x08, 0x03],
                            cursor_test_len(15, b"x2"),
                            cursor_test_len(7, &cursor_test_len(1, b"notes.md")),
                        ]
                        .concat();
                        send.send_data(cursor_test_frame(0, &cursor_test_len(2, &read)), false)
                            .unwrap();
                        // The held read is answered as a successful read.
                        let result = cursor_test_read_frame(&mut body, &mut buffer).await;
                        assert!(cursor_test_contains(&result, &cursor_test_len(15, b"x2")));
                        assert!(cursor_test_contains(
                            &result,
                            &[
                                cursor_test_len(1, b"notes.md"),
                                cursor_test_len(2, b"file body")
                            ]
                            .concat()
                        ));
                        &["Done"]
                    } else {
                        assert_eq!(
                            answer,
                            cursor_test_len(
                                2,
                                &[0x08, 0x01, 0x7a, 0x00, 0x52, 0x04, 0x0a, 0x02, 0x0a, 0x00]
                            )
                        );
                        &["Hello", " world"]
                    };
                    for text in texts {
                        let update = cursor_test_len(
                            1,
                            &cursor_test_len(1, &cursor_test_len(1, text.as_bytes())),
                        );
                        send.send_data(cursor_test_frame(0, &update), false)
                            .unwrap();
                    }
                    // turn_ended { input_tokens: 5, output_tokens: 2 }
                    let ended = cursor_test_len(1, &cursor_test_len(14, &[0x08, 0x05, 0x10, 0x02]));
                    send.send_data(cursor_test_frame(0, &ended), false).unwrap();
                    let _ = send.send_data(cursor_test_frame(2, b"{}"), true);
                });
            }
        });
    }
}

#[tokio::test]
async fn staged_cursor_sessions_refresh_and_serve_chat_over_the_agent_rpc() {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("cursor-legacy.sqlite");
    let destination = directory.path().join("cursor-native.sqlite");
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
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,email,access_token,refresh_token,provider_specific_data,expires_at) VALUES ('cursor-staged','cursor','oauth',1,'red','Cursor account','cursor@example.com','user_1::cursor-initial','cursor-refresh',?,'2033-05-18T03:33:20Z')")
        .bind(serde_json::json!({"machineId":"machine-1","authMethod":"deep_control","ghostMode":true,"excludedModels":["private-*"]}).to_string())
        .execute(&source_db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,api_key,provider_specific_data) VALUES ('cursor-key','cursor-api','apikey',1,'red','Cursor key','crsr_test_key','{}')")
        .execute(&source_db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data,expires_at) VALUES ('cursor-open','cursor','oauth',1,'red','Cursor open','a','b','{\"ghostMode\":false}','2033-05-18T03:33:20Z')")
        .execute(&source_db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,provider_specific_data,expires_at) VALUES ('cursor-bearer','cursor','oauth',1,'red','Cursor bearer','bearer-only','{}','2033-05-18T03:33:20Z')")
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
    for id in [
        "cursor-staged",
        "cursor-key",
        "cursor-open",
        "cursor-bearer",
    ] {
        let report =
            red_routerd::legacy_providers::adopt_cursor(&destination, id, STORAGE_KEY, STORAGE_KEY)
                .await
                .unwrap();
        assert_eq!(
            (report.imported, report.enabled, report.source_enabled),
            (1, false, true)
        );
    }

    // The privacy-mode host and the account's non-privacy host.
    let agent_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let agent_address = agent_listener.local_addr().unwrap();
    let seen: CursorTestSeen = Arc::new(Mutex::new(Vec::new()));
    let agent_task = tokio::spawn(cursor_test_agent(agent_listener, seen.clone()));
    let open_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let open_address = open_listener.local_addr().unwrap();
    let seen_open: CursorTestSeen = Arc::new(Mutex::new(Vec::new()));
    let open_task = tokio::spawn(cursor_test_agent(open_listener, seen_open.clone()));
    let refreshes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let configs = Arc::new(AtomicUsize::new(0));
    let on_refresh = refreshes.clone();
    let on_config = configs.clone();
    let agent_origin = format!("http://{agent_address}");
    let open_origin = format!("http://{open_address}");
    let app = Router::new()
        .route(
            "/cursor-refresh",
            post(move |headers: HeaderMap, body: Bytes| {
                let observed = on_refresh.clone();
                async move {
                    assert_eq!(&body[..], b"{}");
                    let bearer = headers[header::AUTHORIZATION].to_str().unwrap().to_owned();
                    observed.lock().unwrap().push(bearer.clone());
                    if bearer == "Bearer crsr_test_key" {
                        Json(serde_json::json!({"accessToken":"cursor-key-session","refreshToken":"not-the-key"}))
                    } else {
                        Json(serde_json::json!({"accessToken":"cursor-rotated","refreshToken":"cursor-next"}))
                    }
                }
            }),
        )
        .route(
            "/aiserver.v1.ServerConfigService/GetServerConfig",
            post(move |headers: HeaderMap| {
                let observed = on_config.clone();
                let origin = agent_origin.clone();
                let open = open_origin.clone();
                async move {
                    let bearer = headers[header::AUTHORIZATION].to_str().unwrap();
                    assert!(
                        bearer == "Bearer cursor-rotated" || bearer == "Bearer a",
                        "{bearer}"
                    );
                    assert_eq!(headers["x-cursor-client-version"], "cli-2026.07.08-0c04a8a");
                    observed.fetch_add(1, Ordering::SeqCst);
                    let urls = [
                        cursor_test_len(1, origin.as_bytes()),
                        cursor_test_len(2, open.as_bytes()),
                    ]
                    .concat();
                    let mut config = vec![0xda, 0x01, urls.len() as u8];
                    config.extend_from_slice(&urls);
                    config
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = sqlx::SqlitePool::connect(&dest_url).await.unwrap();
    // The session without a refresh token is an expiring bearer: no OAuth row.
    let oauth_rows: Vec<String> = sqlx::query_scalar(
        "SELECT provider_id FROM redrouter_control_provider_oauth ORDER BY provider_id",
    )
    .fetch_all(&output)
    .await
    .unwrap();
    assert_eq!(oauth_rows, ["cursor-key", "cursor-open", "cursor-staged"]);
    assert_eq!(
        sqlx::query("UPDATE redrouter_control_providers SET enabled=1,upstream_url=? WHERE id IN ('cursor-staged','cursor-key','cursor-open') AND enabled=0")
            .bind(format!("http://{address}"))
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
    // A refresh of the same account waits out the previous one's settle
    // window (each Cursor account holds its own refresh lease).
    for id in ["cursor-staged", "cursor-key", "cursor-key"] {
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
        let refreshed = refreshed.expect("the refresh lease never settled");
        assert_eq!(refreshed["refresh"]["ok"], true, "{id}: {refreshed}");
    }
    // The IDE session rotates its refresh token; the API key stays the
    // credential of every exchange.
    // (The background refresh may also exchange the due API key.)
    let bearers = refreshes.lock().unwrap().clone();
    assert_eq!(
        bearers
            .iter()
            .filter(|bearer| *bearer == "Bearer cursor-refresh")
            .count(),
        1
    );
    assert!(
        bearers
            .iter()
            .filter(|bearer| *bearer == "Bearer crsr_test_key")
            .count()
            >= 2,
        "{}",
        bearers.join(" | ").replace("Bearer ", "")
    );
    assert_eq!(bearers.len(), bearers.iter().filter(|bearer| *bearer == "Bearer cursor-refresh" || *bearer == "Bearer crsr_test_key").count());
    for (id, provider, model) in [
        ("cursor-allowed", "cursor-staged", "claude-opus-4-8-high"),
        ("cursor-blocked", "cursor-staged", "private-model"),
        ("cursor-open-auto", "cursor-open", "auto"),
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
        .json(&serde_json::json!({"model":"cursor-allowed","messages":[{"role":"system","content":"Be brief."},{"role":"user","content":"hi"}],"max_tokens":50}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let completion: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(completion["object"], "chat.completion");
    assert_eq!(
        completion["choices"][0]["message"]["content"],
        "Hello world"
    );
    assert_eq!(completion["choices"][0]["finish_reason"], "stop");
    assert_eq!(completion["usage"]["prompt_tokens"], 5);
    assert_eq!(completion["usage"]["completion_tokens"], 2);

    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"cursor-allowed","stream":true,"messages":[{"role":"user","content":"again"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let sse = response.text().await.unwrap();
    let content: String = sse
        .split("\n\n")
        .filter_map(|event| event.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .filter_map(|data| {
            serde_json::from_str::<serde_json::Value>(data).unwrap()["choices"][0]["delta"]
                ["content"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(content, "Hello world");
    assert!(sse.trim_end().ends_with("data: [DONE]"), "{sse}");

    // Client tools: the MCP call, then the bridged built-in read, each
    // answered on the turn's open stream.
    let tools = serde_json::json!([
        {"type":"function","function":{"name":"get_weather","parameters":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}}},
        {"type":"function","function":{"name":"read","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}}
    ]);
    let mut messages = vec![serde_json::json!({"role":"user","content":"weather in Paris?"})];

    for (name, arguments, output) in [
        ("get_weather", r#"{"city":"Paris"}"#, "sunny"),
        ("read", r#"{"path":"notes.md"}"#, "file body"),
    ] {
        let response = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(CLIENT_KEY)
            .json(&serde_json::json!({"model":"cursor-allowed","messages":messages,"tools":tools}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        let completion: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            completion["choices"][0]["finish_reason"], "tool_calls",
            "{text}"
        );
        let call = completion["choices"][0]["message"]["tool_calls"][0].clone();
        assert_eq!(call["function"]["name"], name, "{text}");
        assert_eq!(call["function"]["arguments"], arguments, "{text}");
        messages.push(
            serde_json::json!({"role":"assistant","content":null,"tool_calls":[call.clone()]}),
        );
        messages
            .push(serde_json::json!({"role":"tool","tool_call_id":call["id"],"content":output}));
    }
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"cursor-allowed","stream":true,"messages":messages,"tools":tools}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let sse = response.text().await.unwrap();
    assert!(sse.contains("\"content\":\"Done\""), "{sse}");
    assert!(sse.contains("\"finish_reason\":\"stop\""), "{sse}");

    // Privacy mode off: the non-privacy host, told so.
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"cursor-open-auto","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    {
        let seen_open = seen_open.lock().unwrap();
        assert_eq!(seen_open.len(), 1);
        assert_eq!(seen_open[0].0[header::AUTHORIZATION], "Bearer a");
        assert_eq!(seen_open[0].0["x-ghost-mode"], "false");
    }
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "cursor-blocked")
            .await
            .status(),
        StatusCode::OK
    );

    // The agent host is resolved once per account and token.
    assert_eq!(configs.load(Ordering::SeqCst), 2);
    let seen = seen.lock().unwrap();
    // The tool turn ran on one stream: three requests, one run request.
    assert_eq!(seen.len(), 3);
    assert!(cursor_test_contains(
        &seen[2].1,
        b"You are serving an OpenAI-compatible API request and the client has provided executable tools."
    ));
    let (headers, run) = &seen[0];
    assert_eq!(headers[header::AUTHORIZATION], "Bearer cursor-rotated");
    assert_eq!(headers[header::CONTENT_TYPE], "application/connect+proto");
    assert_eq!(headers["connect-protocol-version"], "1");
    assert_eq!(headers["x-ghost-mode"], "true");
    assert_eq!(headers["x-cursor-client-type"], "cli");
    // The run request names the base model with its effort parameter and
    // carries the system prompt, the user text and the output constraint.
    assert!(cursor_test_contains(run, b"claude-opus-4-8"));
    assert!(!cursor_test_contains(run, b"claude-opus-4-8-high"));
    assert!(cursor_test_contains(run, b"effort"));
    assert!(cursor_test_contains(
        run,
        b"Be brief.\n\nhi\n\nOUTPUT CONSTRAINTS:\n- Keep the answer within about 50 output tokens."
    ));
    gateway_task.abort();
    fixture_task.abort();
    agent_task.abort();
    open_task.abort();
}
