// Legacy management MCP server (open-sse/mcp-server/httpTransport.ts, the
// /api/mcp/stream and /api/mcp/sse routes): management auth, the mcpEnabled
// and mcpTransport gates, stateful streamable sessions and the CCR tools.
#[tokio::test]
async fn the_management_mcp_server_serves_ccr_tools_over_streamable_sessions() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("mcp-server.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let state = ProxyState::new(
        "http://127.0.0.1:1/v1/chat/completions",
        CLIENT_KEY,
        "placeholder",
        true,
    )
    .await
    .unwrap()
    .with_control_plane(control);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let gateway_task = tokio::spawn(async move {
        axum::serve(
            listener,
            router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let base = format!("http://{address}");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    const MANAGE_KEY: &str = "mcp-server-manage-key-1234567890";
    const PLAIN_KEY: &str = "mcp-server-plain-key-1234567890";
    const CONNECT_KEY: &str = "mcp-server-connect-key-1234567890";
    for (id, key, scopes) in [
        ("mcp-manage", MANAGE_KEY, serde_json::json!(["manage"])),
        ("mcp-plain", PLAIN_KEY, serde_json::json!([])),
        (
            "mcp-connect",
            CONNECT_KEY,
            serde_json::json!(["mcp:connect", "read:compression"]),
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/client-keys/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label": id, "api_key": key, "enabled": true, "scopes": scopes}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{id}");
    }
    let post = |key: &'static str, session: Option<String>, body: serde_json::Value| {
        let mut request = client
            .post(format!("{base}/api/mcp/stream"))
            .bearer_auth(key)
            .header("accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(session) = session {
            request = request.header("mcp-session-id", session);
        }
        request.send()
    };
    let initialize = serde_json::json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}
    });
    // Auth comes first, then the switch, then the transport.
    assert_eq!(
        client
            .post(format!("{base}/api/mcp/stream"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(PLAIN_KEY, None, initialize.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(MANAGE_KEY, None, initialize.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let configure = |body: serde_json::Value| {
        client
            .put(format!("{base}/api/settings/mcp"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    assert_eq!(
        configure(serde_json::json!({"enabled": true}))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let wrong = post(MANAGE_KEY, None, initialize.clone()).await.unwrap();
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    assert!(wrong.text().await.unwrap().contains("\\\"stdio\\\""));
    let settings: serde_json::Value =
        configure(serde_json::json!({"transport": "streamable-http"}))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(
        settings,
        serde_json::json!({"enabled": true, "transport": "streamable-http", "enforceScopes": false})
    );

    // A request without a session must be an initialize.
    let missing = post(
        MANAGE_KEY,
        None,
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
    )
    .await
    .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    let opened = post(MANAGE_KEY, None, initialize.clone()).await.unwrap();
    assert_eq!(opened.status(), StatusCode::OK);
    assert_eq!(opened.headers()["content-type"], "text/event-stream");
    assert!(opened.headers()["cache-control"]
        .to_str()
        .unwrap()
        .contains("no-transform"));
    let session = opened.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let event = |text: String| -> serde_json::Value {
        let data = text
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap()
            .to_owned();
        serde_json::from_str(&data).unwrap()
    };
    let initialized = event(opened.text().await.unwrap());
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
    // A notification alone is accepted without a body.
    let notified = post(
        MANAGE_KEY,
        Some(session.clone()),
        serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await
    .unwrap();
    assert_eq!(notified.status(), StatusCode::ACCEPTED);
    let listed = event(
        post(
            MANAGE_KEY,
            Some(session.clone()),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
        )
        .await
        .unwrap()
        .text()
        .await
        .unwrap(),
    );
    assert!(listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "omniroute_ccr_retrieve"));
    let tool = |id: i64, name: &str, arguments: serde_json::Value| serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let stored = event(
        post(
            MANAGE_KEY,
            Some(session.clone()),
            tool(
                4,
                "omniroute_ccr_store",
                serde_json::json!({"content":"kept verbatim"}),
            ),
        )
        .await
        .unwrap()
        .text()
        .await
        .unwrap(),
    );
    let stored: serde_json::Value =
        serde_json::from_str(stored["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let hash = stored["reference"]["hash"].as_str().unwrap().to_owned();
    let retrieved = event(
        post(
            MANAGE_KEY,
            Some(session.clone()),
            tool(
                5,
                "omniroute_ccr_retrieve",
                serde_json::json!({"hash": hash}),
            ),
        )
        .await
        .unwrap()
        .text()
        .await
        .unwrap(),
    );
    let retrieved: serde_json::Value =
        serde_json::from_str(retrieved["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(retrieved["content"], "kept verbatim");
    // An unknown session is not found; DELETE ends the session.
    assert_eq!(
        post(
            MANAGE_KEY,
            Some("unknown".into()),
            serde_json::json!({"jsonrpc":"2.0","id":6,"method":"ping"})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );
    let deleted = client
        .delete(format!("{base}/api/mcp/stream"))
        .bearer_auth(MANAGE_KEY)
        .header("mcp-session-id", &session)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(
        post(
            MANAGE_KEY,
            Some(session),
            serde_json::json!({"jsonrpc":"2.0","id":7,"method":"ping"})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );

    // Every tool call is audited (management auth only), with the caller key.
    let admin_get = |path: &str| {
        client
            .get(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let audit: serde_json::Value = admin_get("/api/mcp/audit")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(audit["total"], 2, "{audit}");
    assert!(audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["apiKeyId"] == "mcp-manage" && entry["success"] == true));
    let filtered: serde_json::Value = admin_get("/api/mcp/audit?tool=omniroute_ccr_store&limit=0")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["limit"], 1);
    assert_eq!(
        filtered["entries"][0]["inputHash"].as_str().unwrap().len(),
        64
    );
    let stats: serde_json::Value = admin_get("/api/mcp/audit/stats")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stats["totalCalls"], 2);
    assert_eq!(stats["successRate"], 1.0);
    assert_eq!(
        client
            .get(format!("{base}/api/mcp/audit"))
            .bearer_auth(CONNECT_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // The narrow mcp:connect scope opens the MCP routes and status only.
    let status: serde_json::Value = client
        .get(format!("{base}/api/mcp/status"))
        .bearer_auth(CONNECT_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["online"], true);
    assert_eq!(status["transport"], "streamable-http");
    assert_eq!(status["scopesEnforced"], false);
    assert_eq!(status["activity"]["totalCalls24h"], 2);
    assert_eq!(
        client
            .get(format!("{base}/api/admin/client-keys"))
            .bearer_auth(CONNECT_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // Tools over the router's own API and the memory store, as the key.
    let opened = post(MANAGE_KEY, None, initialize.clone()).await.unwrap();
    let managed = opened.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let call = |id: i64, name: &'static str, arguments: serde_json::Value| {
        let request = post(MANAGE_KEY, Some(managed.clone()), tool(id, name, arguments));
        async move { event(request.await.unwrap().text().await.unwrap()) }
    };
    let text_of = |reply: &serde_json::Value| -> serde_json::Value {
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let stats = call(20, "omniroute_cache_stats", serde_json::json!({})).await;
    assert!(stats["result"].get("isError").is_none(), "{stats}");
    assert!(text_of(&stats)["semanticCache"]["hits"].is_number());
    let added = call(
        21,
        "omniroute_memory_add",
        serde_json::json!({"type": "factual", "key": "lang", "content": "prefers rust", "apiKeyId": "someone-else"}),
    )
    .await;
    assert_eq!(text_of(&added)["data"]["memory"]["apiKeyId"], "mcp-manage");
    let found = call(22, "omniroute_memory_search", serde_json::json!({})).await;
    assert_eq!(text_of(&found)["data"]["count"], 1);
    let cleared = call(23, "omniroute_memory_clear", serde_json::json!({})).await;
    assert_eq!(text_of(&cleared)["data"]["deletedCount"], 1);
    // The catalog tools over native state.
    let combos = call(
        30,
        "omniroute_list_combos",
        serde_json::json!({"includeMetrics": true}),
    )
    .await;
    assert!(combos["result"].get("isError").is_none(), "{combos}");
    assert!(text_of(&combos)["combos"].is_array());
    let guard = call(
        31,
        "omniroute_set_budget_guard",
        serde_json::json!({"maxCost": 2, "action": "alert"}),
    )
    .await;
    assert_eq!(text_of(&guard)["status"], "active");
    assert_eq!(text_of(&guard)["budgetRemaining"], 2);
    let snapshot = call(32, "omniroute_get_session_snapshot", serde_json::json!({})).await;
    assert_eq!(text_of(&snapshot)["budgetGuard"]["active"], true);
    assert_eq!(text_of(&snapshot)["requestCount"], 0);
    let compression = call(
        33,
        "omniroute_list_compression_combos",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(text_of(&compression)["combos"][0]["id"], "default-caveman");
    let simulated = call(
        34,
        "omniroute_simulate_route",
        serde_json::json!({"model": "m", "promptTokenEstimate": 1000, "combo": "missing"}),
    )
    .await;
    assert_eq!(simulated["result"]["isError"], true);
    assert_eq!(
        simulated["result"]["content"][0]["text"],
        r#"{"error":"No matching combo found"}"#
    );
    // The upstream is unreachable: the chat call answers the legacy error.
    let routed = call(
        24,
        "omniroute_route_request",
        serde_json::json!({"model": "any-model", "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(routed["result"]["isError"], true);
    assert!(routed["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("Error: RedRouter API error ["));
    let audited: serde_json::Value = admin_get("/api/mcp/audit?apiKeyId=mcp-manage&limit=50")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // Two CCR calls, the cache stats, the combo list, the budget guard, the
    // session snapshot and the failed chat call; the memory tools, the
    // compression combo list and the early simulation refusal are not
    // audited.
    assert_eq!(audited["total"], 7, "{audited}");
    // The ported catalog tools report native state.
    let health = call(40, "omniroute_get_health", serde_json::json!({})).await;
    assert!(text_of(&health)["circuitBreakers"].is_array(), "{health}");
    assert!(text_of(&health)["rateLimits"].is_array());
    let metrics = call(
        41,
        "omniroute_get_combo_metrics",
        serde_json::json!({"comboId": "no-such-combo"}),
    )
    .await;
    assert_eq!(
        text_of(&metrics),
        serde_json::json!({"metrics": null, "message": "No metrics for this combo yet"})
    );
    let checked = call(42, "omniroute_db_health_check", serde_json::json!({})).await;
    assert!(checked["result"].get("isError").is_none(), "{checked}");
    assert_eq!(text_of(&checked)["driver"]["name"], "sqlite");
    assert_eq!(text_of(&checked)["repairedCount"], 0);
    let repair = call(
        43,
        "omniroute_db_health_check",
        serde_json::json!({"autoRepair": true}),
    )
    .await;
    assert_eq!(repair["result"]["isError"], true);
    let catalog = call(
        44,
        "omniroute_list_models_catalog",
        serde_json::json!({"provider": "no-such-provider"}),
    )
    .await;
    assert_eq!(text_of(&catalog)["source"], "provider_connections");
    assert_eq!(text_of(&catalog)["models"], serde_json::json!([]));

    // With enforcement on, a tool needs its scopes.
    assert_eq!(
        configure(serde_json::json!({"enforceScopes": true}))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let opened = post(CONNECT_KEY, None, initialize.clone()).await.unwrap();
    assert_eq!(opened.status(), StatusCode::OK);
    let session = opened.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let denied = event(
        post(
            CONNECT_KEY,
            Some(session.clone()),
            tool(
                8,
                "omniroute_ccr_store",
                serde_json::json!({"content": "x"}),
            ),
        )
        .await
        .unwrap()
        .text()
        .await
        .unwrap(),
    );
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("Error: Insufficient MCP scopes for omniroute_ccr_store. Missing: write:compression. Caller=mcp-connect, source=authInfo."));
    let allowed = event(
        post(
            CONNECT_KEY,
            Some(session),
            tool(9, "omniroute_ccr_stats", serde_json::json!({})),
        )
        .await
        .unwrap()
        .text()
        .await
        .unwrap(),
    );
    assert!(allowed["result"].get("isError").is_none(), "{allowed}");
    let refused: serde_json::Value = admin_get("/api/mcp/audit?success=false&apiKeyId=mcp-connect")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(refused["total"], 1);
    assert_eq!(
        refused["entries"][0]["errorCode"],
        "scope_denied:missing_scopes"
    );
    // The legacy management retrieve route serves anonymous blocks only.
    let retrieve = |key: &'static str, body: &'static str| {
        client
            .post(format!("{base}/api/compression/retrieve"))
            .bearer_auth(key)
            .header("content-type", "application/json")
            .body(body)
            .send()
    };
    assert_eq!(
        retrieve(CONNECT_KEY, r#"{"hash":"0123456789abcdef01234567"}"#)
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let invalid = retrieve(ADMIN_KEY, "{").await.unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error": "Invalid JSON body"})
    );
    assert_eq!(
        retrieve(ADMIN_KEY, r#"{"hash":"abc"}"#)
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let missing: serde_json::Value = retrieve(
        ADMIN_KEY,
        r#"{"hash":"feedfacefeedfacefeedface","mode":"head","n":1}"#,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(missing, serde_json::json!({"found": false}));
    // The stdio transport: a red-routerd mcp-stdio bridge relays each line.
    assert_eq!(
        configure(serde_json::json!({"transport": "stdio"}))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let stdio = |session: Option<&'static str>, body: serde_json::Value| {
        let mut request = client
            .post(format!("{base}/api/mcp/stdio"))
            .bearer_auth(CONNECT_KEY)
            .header("x-mcp-stdio-pid", "4242")
            .json(&body);
        if let Some(session) = session {
            request = request.header("x-mcp-stdio-session", session);
        }
        request.send()
    };
    assert_eq!(
        stdio(
            None,
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::BAD_REQUEST
    );
    let initialized: serde_json::Value = stdio(Some("bridge-1"), initialize.clone())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
    let listed: serde_json::Value = stdio(
        Some("bridge-1"),
        serde_json::json!([{"jsonrpc":"2.0","id":2,"method":"tools/list"}]),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(listed[0]["id"], 2);
    assert_eq!(
        stdio(
            Some("bridge-1"),
            serde_json::json!({"jsonrpc":"2.0","method":"notifications/heartbeat"})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::ACCEPTED
    );
    let status: serde_json::Value = admin_get("/api/mcp/status")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["transport"], "stdio");
    assert_eq!(status["online"], true);
    assert_eq!(status["heartbeat"]["pid"], 4242);
    assert_eq!(status["heartbeat"]["transport"], "stdio");
    // The HTTP transports are closed while stdio is selected.
    assert_eq!(
        post(MANAGE_KEY, None, initialize.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    gateway_task.abort();
}
