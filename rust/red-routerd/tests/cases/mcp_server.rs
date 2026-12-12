// Legacy management MCP server (open-sse/mcp-server/httpTransport.ts, the
// /api/mcp/stream and /api/mcp/sse routes): management auth, the mcpEnabled
// and mcpTransport gates, stateful streamable sessions and the CCR tools.
// Each fixture runs its own listener, but the daemon's MCP transport is process-wide.
static MANAGEMENT_MCP_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn the_management_mcp_server_serves_ccr_tools_over_streamable_sessions() {
    let _sessions = MANAGEMENT_MCP_TESTS.lock().await;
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

// Legacy grouped management MCP tools (tools/skillTools.ts,
// agentSkillTools.ts, githubSkillTools.ts and pluginTools.ts): the skill
// tools act on the calling key's skills, the agent skill catalog and the
// GitHub collector scan and install plans answer in process, and the plugin
// tools manage plugins through the admin plugin routes.
#[tokio::test]
async fn the_management_mcp_server_serves_skill_and_plugin_tools() {
    let _sessions = MANAGEMENT_MCP_TESTS.lock().await;
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("mcp-skills.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    control.set_plugin_host(red_routerd::control_plane::plugins_api::PluginHost {
        node: None,
        dir: directory.path().join("plugins"),
        hook_timeout: Duration::from_secs(10),
    });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    const SKILL_KEY: &str = "mcp-skills-connect-key-1234567890";
    let admin = |method: reqwest::Method, path: &str, body: serde_json::Value| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    assert_eq!(
        admin(
            reqwest::Method::PUT,
            "/api/admin/client-keys/mcp-skills",
            serde_json::json!({"label": "mcp-skills", "api_key": SKILL_KEY, "enabled": true, "scopes": ["mcp:connect"]}),
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let mut skill_ids = Vec::new();
    for (name, owner) in [("lint", "mcp-skills"), ("fmt", "other-key")] {
        let installed: serde_json::Value = admin(
            reqwest::Method::POST,
            "/api/admin/skills/install",
            serde_json::json!({
                "name": name,
                "description": "A tool skill",
                "schema": {"input": {"path": {"type": "string"}}},
                "handlerCode": "lint-handler",
                "apiKeyId": owner
            }),
        )
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
        skill_ids.push(installed["id"].as_str().unwrap().to_owned());
    }
    // The stdio route serves the tools whatever the transport settings say;
    // the bridge session matches the stdio case so concurrent tests agree.
    let call = |key: &'static str, name: &str, arguments: serde_json::Value| {
        let request = client
            .post(format!("{base}/api/mcp/stdio"))
            .bearer_auth(key)
            .header("x-mcp-stdio-session", "bridge-1")
            .header("x-mcp-stdio-pid", "4242")
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments}
            }));
        async move {
            let reply: serde_json::Value = request.send().await.unwrap().json().await.unwrap();
            let text = reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let failed = reply["result"]["isError"] == true;
            (failed, text)
        }
    };
    let parsed = |text: &str| -> serde_json::Value { serde_json::from_str(text).unwrap() };

    // Skills: a key sees and switches its own skills only.
    let (failed, text) = call(SKILL_KEY, "omniroute_skills_list", serde_json::json!({})).await;
    assert!(!failed, "{text}");
    let listed = parsed(&text);
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["skills"][0]["name"], "lint");
    assert_eq!(listed["skills"][0]["enabled"], true);
    let (_, text) = call(ADMIN_KEY, "omniroute_skills_list", serde_json::json!({})).await;
    assert_eq!(parsed(&text)["count"], 2);
    let (_, text) = call(
        ADMIN_KEY,
        "omniroute_skills_list",
        serde_json::json!({"apiKeyId": "other-key", "enabled": true}),
    )
    .await;
    assert_eq!(parsed(&text)["skills"][0]["name"], "fmt");
    let (_, text) = call(
        SKILL_KEY,
        "omniroute_skills_enable",
        serde_json::json!({"apiKeyId": "other-key", "skillId": skill_ids[1], "enabled": false}),
    )
    .await;
    assert_eq!(text, format!("Error: Skill not found: {}", skill_ids[1]));
    let (_, text) = call(
        SKILL_KEY,
        "omniroute_skills_enable",
        serde_json::json!({"apiKeyId": "ignored", "skillId": skill_ids[0], "enabled": false}),
    )
    .await;
    assert_eq!(
        parsed(&text),
        serde_json::json!({"success": true, "skillId": skill_ids[0], "enabled": false})
    );
    let execute =
        serde_json::json!({"apiKeyId": "ignored", "skillName": "lint", "input": {"path": "a"}});
    let (failed, text) = call(SKILL_KEY, "omniroute_skills_execute", execute.clone()).await;
    assert!(failed);
    assert_eq!(text, "Error: Skill is disabled: lint");
    call(
        SKILL_KEY,
        "omniroute_skills_enable",
        serde_json::json!({"apiKeyId": "ignored", "skillId": skill_ids[0], "enabled": true}),
    )
    .await;
    let (_, text) = call(SKILL_KEY, "omniroute_skills_execute", execute).await;
    assert_eq!(text, "Error: Handler not found: lint-handler");
    let (_, text) = call(
        SKILL_KEY,
        "omniroute_skills_executions",
        serde_json::json!({}),
    )
    .await;
    let history = parsed(&text);
    assert_eq!(history["count"], 1);
    assert_eq!(history["executions"][0]["skillId"], skill_ids[0].as_str());
    assert_eq!(history["executions"][0]["status"], "error");
    assert_eq!(
        history["executions"][0]["error"],
        "Handler not found: lint-handler"
    );
    let (failed, text) = call(
        SKILL_KEY,
        "omniroute_skills_executions",
        serde_json::json!({"limit": 0}),
    )
    .await;
    assert!(failed);
    assert!(text.contains("Input validation error"), "{text}");

    // The agent skill catalog and the GitHub collector.
    let (_, text) = call(
        SKILL_KEY,
        "omniroute_agent_skills_list",
        serde_json::json!({"category": "config"}),
    )
    .await;
    let catalog = parsed(&text);
    assert_eq!(catalog["count"], 1);
    assert_eq!(catalog["skills"][0]["id"], "config-codex-cli");
    assert_eq!(catalog["coverage"]["api"]["total"], 23);
    let (_, text) = call(
        SKILL_KEY,
        "omniroute_agent_skills_get",
        serde_json::json!({"id": "nope"}),
    )
    .await;
    assert_eq!(text, "Error: Skill not found: nope");
    let (_, text) = call(
        SKILL_KEY,
        "omniroute_github_skills_scan",
        serde_json::json!({"repoName": "a/b", "content": "os.system(x)"}),
    )
    .await;
    let scan = parsed(&text);
    assert_eq!(scan["clean"], false);
    assert_eq!(
        scan["findings"][0]["pattern"],
        "os.system() — shell injection risk"
    );
    let (_, text) = call(
        SKILL_KEY,
        "omniroute_github_skills_install",
        serde_json::json!({"repoName": "u/docker-kit", "targets": ["claude"]}),
    )
    .await;
    let plan = parsed(&text);
    assert_eq!(plan["skillName"], "docker-kit");
    assert_eq!(plan["allOk"], true);
    assert_eq!(plan["results"][0]["action"], "planned");
    assert!(plan["results"][0]["destDir"]
        .as_str()
        .unwrap()
        .ends_with(".claude/skills/devops"));

    // Plugins go through the admin plugin routes.
    let (failed, text) = call(SKILL_KEY, "plugin_list", serde_json::json!({})).await;
    assert!(failed && text.starts_with("Error: "), "{text}");
    let source = directory.path().join("source").join("guard");
    write_plugin(
        &source,
        serde_json::json!({
            "name":"guard","version":"1.0.0","description":"Guards requests","main":"index.mjs",
            "hooks":{"onRequest":true},
            "configSchema":{"limit":{"type":"number","min":1,"max":5}}
        }),
        "export default {};\n",
    );
    let (failed, text) = call(
        ADMIN_KEY,
        "plugin_install",
        serde_json::json!({"path": "relative/guard"}),
    )
    .await;
    assert!(failed);
    assert_eq!(text, "Error: Path must be absolute");
    let (_, text) = call(
        ADMIN_KEY,
        "plugin_install",
        serde_json::json!({"path": source.display().to_string()}),
    )
    .await;
    assert_eq!(
        parsed(&text),
        serde_json::json!({"success": true, "plugin": {"name": "guard", "version": "1.0.0", "status": "installed"}})
    );
    let (_, text) = call(ADMIN_KEY, "plugin_list", serde_json::json!({})).await;
    let plugins = parsed(&text);
    assert_eq!(plugins["plugins"][0]["name"], "guard");
    assert_eq!(
        plugins["plugins"][0]["hooks"],
        serde_json::json!(["onRequest"])
    );
    let (_, text) = call(
        ADMIN_KEY,
        "plugin_activate",
        serde_json::json!({"name": "guard"}),
    )
    .await;
    let activated = parsed(&text);
    assert_eq!(activated["success"], false);
    assert!(activated["error"]
        .as_str()
        .unwrap()
        .starts_with("PLUGIN_HOST_UNAVAILABLE"));
    let (_, text) = call(
        ADMIN_KEY,
        "plugin_configure",
        serde_json::json!({"name": "guard", "config": {"limit": 9}}),
    )
    .await;
    assert_eq!(
        parsed(&text),
        serde_json::json!({"success": false, "error": "Config validation failed: one or more values are invalid"})
    );
    let (_, text) = call(
        ADMIN_KEY,
        "plugin_configure",
        serde_json::json!({"name": "guard", "config": {"limit": 3}}),
    )
    .await;
    assert_eq!(
        parsed(&text),
        serde_json::json!({"success": true, "config": {"limit": 3}})
    );
    let (_, text) = call(
        ADMIN_KEY,
        "plugin_configure",
        serde_json::json!({"name": "guard"}),
    )
    .await;
    let configured = parsed(&text);
    assert_eq!(configured["config"], serde_json::json!({"limit": 3}));
    assert_eq!(configured["configSchema"]["limit"]["max"], 5);
    let (_, text) = call(
        ADMIN_KEY,
        "plugin_configure",
        serde_json::json!({"name": "nope"}),
    )
    .await;
    assert_eq!(
        parsed(&text),
        serde_json::json!({"success": false, "error": "Plugin 'nope' not found"})
    );
    let (_, text) = call(ADMIN_KEY, "plugin_executions", serde_json::json!({})).await;
    assert_eq!(
        parsed(&text),
        serde_json::json!({"metrics": [{"totalCalls": 0, "successCount": 0, "failureCount": 0, "avgDurationMs": 0}]})
    );
    let (_, text) = call(ADMIN_KEY, "plugin_scan", serde_json::json!({})).await;
    assert!(parsed(&text)["discovered"].is_number());
    let (_, text) = call(
        ADMIN_KEY,
        "plugin_uninstall",
        serde_json::json!({"name": "guard"}),
    )
    .await;
    assert_eq!(
        parsed(&text),
        serde_json::json!({"success": true, "message": "Plugin 'guard' uninstalled"})
    );
    // Pool tools stay absent; refused families answer with their reason.
    let reply: serde_json::Value = client
        .post(format!("{base}/api/mcp/stdio"))
        .bearer_auth(ADMIN_KEY)
        .header("x-mcp-stdio-session", "bridge-1")
        .header("x-mcp-stdio-pid", "4242")
        .json(&serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"omniroute_pool_status","arguments":{}}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        reply["error"]["message"],
        "MCP error -32602: Tool omniroute_pool_status not found"
    );
    gateway_task.abort();
}

#[tokio::test]
async fn mcp_sync_pricing_previews_publishes_and_audits_the_configured_feed() {
    use serde_json::{json, Value};
    let _sessions = MANAGEMENT_MCP_TESTS.lock().await;
    let requests = Arc::new(AtomicUsize::new(0));
    let hits = requests.clone();
    let app = Router::new().route(
        "/litellm.json",
        get(move || {
            let hits = hits.clone();
            async move {
                if hits.fetch_add(1, Ordering::SeqCst) >= 2 {
                    return Json(json!({"error":"invalid feed"}));
                }
                Json(json!({"openai/pricing-test": {
                    "litellm_provider":"openai","input_cost_per_token":0.000001,
                    "output_cost_per_token":0.000002
                }}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = format!("http://{}", listener.local_addr().unwrap());
    let feed = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let folder = TempDir::new().unwrap();
    let file = Url::from_file_path(folder.path().join("mcp-price.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new_with_pricing_sources(
        db,
        ADMIN_KEY,
        STORAGE_KEY,
        true,
        &format!("{fixture}/catalog.json"),
        &format!("{fixture}/litellm.json"),
        Duration::from_secs(60),
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin = |path: &str| {
        let request = client.get(format!("{base}{path}")).bearer_auth(ADMIN_KEY);
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    const WRITER: &str = "pricing-mcp-writer-1234567890-abcd";
    const READER: &str = "pricing-mcp-reader-1234567890-abcd";
    const CONNECT: &str = "pricing-mcp-connect-1234567890-abcd";
    for (id, key, scopes) in [
        ("price-writer", WRITER, json!(["manage", "pricing:write"])),
        ("price-reader", READER, json!(["manage"])),
        (
            "price-connect",
            CONNECT,
            json!(["mcp:connect", "pricing:write"]),
        ),
    ] {
        client
            .put(format!("{base}/api/admin/client-keys/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&json!({"label":id,"api_key":key,"enabled":true,"scopes":scopes}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    client
        .put(format!("{base}/api/settings/mcp"))
        .bearer_auth(ADMIN_KEY)
        .json(&json!({"enforceScopes":true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    const NAME: &str = "omniroute_sync_pricing";
    let catalog = admin("/api/mcp/tools").await;
    let entry = catalog["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == NAME)
        .unwrap();
    assert_eq!(entry["phase"], 2);
    assert_eq!(entry["auditLevel"], "full");
    assert_eq!(entry["sourceEndpoints"], json!(["/api/pricing/sync"]));
    assert_eq!(entry["scopes"], json!(["pricing:write"]));
    let call = |key: &str, args: Value| {
        let request = client
            .post(format!("{base}/api/mcp/stdio"))
            .bearer_auth(key)
            .header("x-mcp-stdio-session", "bridge-1")
            .header("x-mcp-stdio-pid", "4242")
            .json(&json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":NAME, "arguments":args, "_meta":{"scopes":["pricing:write"]}}
            }));
        async move {
            let reply = request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            if reply["result"]["isError"] == true {
                Err(text.to_owned())
            } else {
                Ok(serde_json::from_str::<Value>(text).unwrap())
            }
        }
    };
    // Metadata cannot grant a scope, nor can pricing:write alone grant
    // instance management access to a key restricted to the MCP transport.
    assert!(call(READER, json!({}))
        .await
        .unwrap_err()
        .contains("Missing: pricing:write"));
    assert!(call(CONNECT, json!({}))
        .await
        .unwrap_err()
        .contains("[401]"));
    for invalid in [
        json!({"sources":[format!("{fixture}/other")]}),
        json!({"dryRun":"true"}),
        json!([]),
    ] {
        assert!(call(WRITER, invalid).await.unwrap_err().contains("-32602"));
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    let preview = call(WRITER, json!({"dryRun":true,"sources":["litellm"]}))
        .await
        .unwrap();
    assert_eq!(preview["data"]["openai"]["pricing-test"]["input"], 1.0);
    assert_eq!(preview["dryRun"], true);
    assert!(admin("/api/pricing/sync").await["lastSync"].is_null());
    assert_eq!(
        call(WRITER, json!({})).await.unwrap(),
        json!({
            "success":true,"dryRun":false,"source":"litellm","modelCount":1,"providerCount":1
        })
    );
    let published = admin("/api/pricing/sync").await;
    assert_eq!(published["lastSyncModelCount"], 1);
    assert!(published["lastSync"].is_string());
    assert!(call(WRITER, json!({})).await.unwrap_err().contains("[502]"));
    assert_eq!(
        admin("/api/pricing/sync").await["lastSync"],
        published["lastSync"]
    );
    assert_eq!(requests.load(Ordering::SeqCst), 3);
    let audit = admin("/api/mcp/audit?tool=omniroute_sync_pricing").await;
    let rows = audit["entries"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| row["success"] == true && row["apiKeyId"] == "price-writer")
            .count(),
        2
    );
    assert!(rows
        .iter()
        .any(|row| row["errorCode"] == "scope_denied:missing_scopes"
            && row["apiKeyId"] == "price-reader"));
    assert!(rows.iter().any(|row| row["success"] == false
        && row["errorCode"]
            .as_str()
            .is_some_and(|error| error.contains("[502]"))));
    assert!(rows
        .iter()
        .all(|row| row["inputHash"].as_str().unwrap().len() == 64));
    assert!(!audit.to_string().contains(WRITER));
    let status = admin("/api/mcp/status").await;
    assert_eq!(status["heartbeat"]["toolCount"], catalog["total"]);
    gateway_task.abort();
    feed.abort();
}

#[tokio::test]
async fn mcp_local_corpus_http_rejects_path_and_scope_overrides() {
    use serde_json::{json, Value};
    let _sessions = MANAGEMENT_MCP_TESTS.lock().await;
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("corpus.sqlite")).unwrap();
    let dsn = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &dsn).await.unwrap());
    let control = ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    const KEY: &str = "fixture-local-corpus-reader-1234567890";
    client.put(format!("{base}/api/admin/client-keys/corpus-reader")).bearer_auth(ADMIN_KEY)
        .json(&json!({"label":"Corpus reader","api_key":KEY,"enabled":true,"scopes":["mcp:connect","read:local-corpus"]}))
        .send().await.unwrap().error_for_status().unwrap();
    let call =
        |name: &str, args: Value| {
            let request=client.post(format!("{base}/api/mcp/stdio")).bearer_auth(KEY)
            .header("x-mcp-stdio-session","local-corpus-scope")
            .header("x-mcp-stdio-pid","4242")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":name,"arguments":args,"_meta":{"scopes":["manage","read:local-corpus"]}
            }}));
            async move {
                let response = request
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                assert_eq!(response["result"]["isError"], true);
                response["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            }
        };
    // Even with forged metadata a connection-only key cannot touch the index.
    assert!(call("local_corpus_status", json!({}))
        .await
        .contains("requires management"));
    for (method, args) in [
        ("local_corpus_read", json!({"relativePath":"../private.md"})),
        ("local_corpus_read", json!({"relativePath":"C:/private.md"})),
        (
            "local_corpus_read",
            json!({"relativePath":".hidden/private.md"}),
        ),
        ("local_corpus_search", json!({"query":"x","rootPath":"."})),
        ("local_corpus_status", json!({"absoluteRootPath":"/"})),
    ] {
        let error = call(method, args).await;
        assert!(error.contains("Invalid arguments"));
        assert!(!error.contains("private.md"));
    }
    gateway_task.abort();
}

#[tokio::test]
async fn mcp_agent_catalog_http_uses_bundled_skills() {
    use serde_json::{json, Value};
    let _sessions = MANAGEMENT_MCP_TESTS.lock().await;
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("mcp-agent-skills.sqlite")).unwrap();
    let dsn = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &dsn).await.unwrap());
    let control = ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{base}/api/agent-skills");
    let get = |suffix: &str| {
        let request = client.get(format!("{url}{suffix}")).bearer_auth(ADMIN_KEY);
        async move { request.send().await.unwrap() }
    };
    for suffix in ["", "/coverage", "/red-router-auth", "/red-router-auth/raw"] {
        assert_eq!(
            client
                .get(format!("{url}{suffix}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let catalog = get("")
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(catalog["count"], 55);
    let coverage = get("/coverage")
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(coverage["totalSkills"], 45);
    for (name, count) in [("api", 23), ("cli", 21), ("config", 1)] {
        assert_eq!(coverage[name], json!({"have":count,"total":count}));
        let result = get(&format!("?category={name}&area="))
            .await
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(result["count"], count);
    }
    assert_eq!(
        get("?category=anything").await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(get("/invalid/raw").await.status(), StatusCode::NOT_FOUND);
    assert_eq!(get("/not-a-document").await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        get("/..%2Fsecrets/raw").await.status(),
        StatusCode::NOT_FOUND
    );
    let list = get("?category=api&area=auth")
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let metadata = get("/red-router-auth")
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(metadata["id"], "red-router-auth");
    assert_eq!(list["skills"][0], metadata);
    let raw = get("/red-router-auth/raw")
        .await
        .error_for_status()
        .unwrap();
    assert_eq!(
        raw.headers()["content-type"],
        "text/markdown; charset=utf-8"
    );
    assert_eq!(raw.headers()["x-skill-source"], "filesystem");
    assert!(raw.headers().contains_key("x-skill-fetched-at"));
    assert!(!raw.text().await.unwrap().is_empty());
    gateway_task.abort();
}

// Exercise both flag states through the settings API without mutating the
// environment shared with other tests.
#[tokio::test]
async fn mcp_radar_catalog_checks_the_flag_management_scope_and_projection() {
    use serde_json::{json, Value};
    let _sessions = MANAGEMENT_MCP_TESTS.lock().await;
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("mcp-radar.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    const READER: &str = "mcp-radar-reader-key-1234567890";
    const WILDCARD: &str = "mcp-radar-wildcard-key-1234567890";
    const OTHER: &str = "mcp-radar-other-key-1234567890";
    const TRANSPORT: &str = "mcp-radar-connect-key-1234567890";
    const TOOL: &str = "omniroute_radar_catalog";
    for (id, key, scopes) in [
        ("radar-reader", READER, ["manage", "read:radar"]),
        ("radar-wildcard", WILDCARD, ["manage", "read:*"]),
        ("radar-other", OTHER, ["manage", "read:models"]),
        ("radar-connect", TRANSPORT, ["mcp:connect", "read:radar"]),
    ] {
        client
            .put(format!("{base}/api/admin/client-keys/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&json!({"label":id,"api_key":key,"enabled":true,"scopes":scopes}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    client
        .put(format!("{base}/api/settings/mcp"))
        .bearer_auth(ADMIN_KEY)
        .json(&json!({"enforceScopes":true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let admin_get = |path: &str| {
        let request = client.get(format!("{base}{path}")).bearer_auth(ADMIN_KEY);
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let registry = admin_get("/api/mcp/tools").await;
    let definition = registry["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == TOOL)
        .unwrap();
    assert_eq!(definition["phase"], 1);
    assert_eq!(definition["auditLevel"], "none");
    assert_eq!(definition["sourceEndpoints"], json!(["/api/radar/catalog"]));
    assert_eq!(definition["scopes"], json!(["read:radar"]));

    let rpc = |key: &str, method: &str, params: Value| {
        let request = client
            .post(format!("{base}/api/mcp/stdio"))
            .bearer_auth(key)
            .header("x-mcp-stdio-session", "radar-test")
            .header("x-mcp-stdio-pid", "4242")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}));
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let listed = rpc(READER, "tools/list", json!({})).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.iter().filter(|tool| tool["name"] == TOOL).count(), 1);
    let call = |key: &str, args: Value| {
        let reply = rpc(
            key,
            "tools/call",
            json!({
                "name":TOOL, "arguments":args, "_meta":{"scopes":["read:radar"]}
            }),
        );
        async move {
            let reply = reply.await;
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            if reply["result"]["isError"] == true {
                Err(text.to_owned())
            } else {
                Ok(serde_json::from_str::<Value>(text).unwrap())
            }
        }
    };
    assert!(call(OTHER, json!({}))
        .await
        .unwrap_err()
        .contains("Missing: read:radar"));
    assert!(call(READER, json!({"provider":" "}))
        .await
        .unwrap_err()
        .contains("-32602"));
    let flag = |value| {
        let request = client
            .put(format!("{base}/api/settings/feature-flags"))
            .bearer_auth(ADMIN_KEY)
            .json(&json!({"key":"RADAR_ENABLED","value":value}));
        async move { request.send().await.unwrap().error_for_status().unwrap() }
    };
    flag("false").await;
    let url = format!("{base}/api/radar/catalog");
    for path in [
        "catalog",
        "settings",
        "sync",
        "status",
        "local-model-state",
        "referrals",
        "offers",
        "intel",
        "offers/sync",
        "intel/sync",
        "sync-all",
    ] {
        let endpoint = format!("{base}/api/radar/{path}");
        let request = if path == "sync" || path == "sync-all" || path.ends_with("/sync") {
            client.post(endpoint)
        } else {
            client.get(endpoint)
        };
        let disabled = request.send().await.unwrap();
        assert_eq!(disabled.status(), StatusCode::NOT_FOUND);
        assert_eq!(disabled.headers()["cache-control"], "no-store");
    }
    assert!(call(READER, json!({})).await.unwrap_err().contains("[404]"));
    flag("true").await;
    let anonymous = client.get(&url).send().await.unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.headers()["cache-control"], "no-store");
    let settings = format!("{base}/api/radar/settings");
    let sync = format!("{base}/api/radar/sync");
    for path in [&settings, &sync] {
        assert_eq!(
            client
                .post(path.as_str())
                .bearer_auth(TRANSPORT)
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    for invalid in [
        json!({}),
        json!({"optIn":"false"}),
        json!({"supporterKey":"omr_invalid"}),
    ] {
        assert_eq!(
            client
                .post(&settings)
                .bearer_auth(ADMIN_KEY)
                .json(&invalid)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    let key = format!("omr_{}abcd", "0".repeat(36));
    let saved = client
        .post(&settings)
        .bearer_auth(ADMIN_KEY)
        .json(&json!({"optIn":false,"supporterKey":key}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        saved,
        json!({"ok":true,"optIn":false,"supporterKey":"omr_****abcd"})
    );
    let view = admin_get("/api/radar/settings").await;
    assert_eq!(view["supporterKeyMasked"], "omr_****abcd");
    assert_eq!(view["hasSupporterKey"], true);
    assert!(!view.to_string().contains(&key));
    assert_eq!(
        admin_get("/api/radar/status").await["settings"]["hasSupporterKey"],
        true
    );
    for (name, empty) in [
        ("referrals", json!({"fixed":[],"campaigns":[],"tier":null})),
        ("offers", json!({"offers":[],"meta":null})),
        ("intel", json!({"intel":null,"meta":null})),
    ] {
        let route = format!("/api/radar/{name}");
        assert_eq!(
            client
                .get(format!("{base}{route}"))
                .bearer_auth(TRANSPORT)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(admin_get(&route).await, empty);
        assert_eq!(
            admin_get("/api/radar/status").await["feeds"][name],
            json!({"available":false})
        );
    }
    for name in ["offers/sync", "intel/sync", "sync-all"] {
        let endpoint = format!("{base}/api/radar/{name}");
        assert_eq!(
            client
                .post(&endpoint)
                .bearer_auth(TRANSPORT)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .post(&endpoint)
                .bearer_auth(ADMIN_KEY)
                .json(&json!({"url":"https://example.invalid"}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            client
                .post(&endpoint)
                .bearer_auth(ADMIN_KEY)
                .body(" ".repeat(1025))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let result = client
            .post(&endpoint)
            .bearer_auth(ADMIN_KEY)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let skipped = json!({"status":"opt_out"});
        if name == "sync-all" {
            assert_eq!(
                result,
                json!({"catalog":skipped,"referrals":skipped,"offers":skipped,"intel":skipped})
            );
        } else {
            assert_eq!(result, skipped);
        }
    }
    for (body, expected) in [
        ("{}".to_owned(), StatusCode::OK),
        ("".to_owned(), StatusCode::OK),
        (" \n".to_owned(), StatusCode::OK),
        ("null".to_owned(), StatusCode::BAD_REQUEST),
        (
            json!({"url":"https://invalid.example"}).to_string(),
            StatusCode::BAD_REQUEST,
        ),
        (" ".repeat(1025), StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let response = client
            .post(&sync)
            .bearer_auth(ADMIN_KEY)
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            assert_eq!(
                response.json::<Value>().await.unwrap(),
                json!({"status":"opt_out"})
            );
        }
    }
    client
        .post(&settings)
        .bearer_auth(ADMIN_KEY)
        .json(&json!({"supporterKey":null}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        admin_get("/api/radar/settings").await["hasSupporterKey"],
        false
    );
    {
        let raw = admin_get("/api/radar/catalog").await;
        assert!(raw["meta"].is_null());
        assert!(!raw["entries"].as_array().unwrap().is_empty());
        assert!(call(TRANSPORT, json!({}))
            .await
            .unwrap_err()
            .contains("[401]"));
        let result = call(READER, json!({"provider":" gRoQ ", "enabledOnly":false}))
            .await
            .unwrap();
        let oracle: Value =
            serde_json::from_str(include_str!("../../src/mcp_radar_oracle.json")).unwrap();
        assert_eq!(result, oracle["groq"]);
        assert_eq!(
            call(WILDCARD, json!({"familyId":"no-such-family"}))
                .await
                .unwrap(),
            json!({"meta":null,"models":[]})
        );
    }
    let audit = admin_get("/api/mcp/audit?tool=omniroute_radar_catalog").await;
    let rows = audit["entries"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|row| row["errorCode"] == "scope_denied:missing_scopes"));
    assert!(rows.iter().any(|row| row["success"] == true
        && row["outputSummary"]
            .as_str()
            .is_some_and(|summary| summary.contains("modelCount"))));
    for private in [READER, WILDCARD, OTHER, TRANSPORT, "openai/gpt-oss-120b"] {
        assert!(!audit.to_string().contains(private));
    }
    gateway_task.abort();
}
