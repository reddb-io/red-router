// Legacy key-scoped MCP server (src/app/api/v1/mcp/route.ts and
// src/lib/mcp/legacy*.ts): stateless JSON-RPC for a persisted client key over
// loopback, with the catalog, provider, quota, usage and key tools, and the
// management-only key tools hidden from a standard key.
#[tokio::test]
async fn the_key_scoped_mcp_server_answers_a_persisted_client_key() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("mcp.sqlite")).unwrap();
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
    const MCP_ADMIN_KEY: &str = "mcp-admin-client-key-1234567890";
    for (path, body) in [
        (
            "/api/admin/providers/mcp-provider",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":"http://127.0.0.1:1/v1/chat/completions",
                "api_key":"mcp-secret"
            }),
        ),
        (
            "/api/admin/client-keys/mcp-client",
            serde_json::json!({"label":"MCP client", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/client-keys/mcp-admin",
            serde_json::json!({"label":"MCP admin", "api_key":MCP_ADMIN_KEY, "enabled":true, "scopes":["manage"]}),
        ),
        (
            "/api/admin/combos/mcp-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"mcp-provider","model":"mcp-model"}]
            }),
        ),
    ] {
        let response = client
            .put(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    let rpc = |key: Option<&'static str>, body: serde_json::Value| {
        let mut request = client.post(format!("{base}/v1/mcp")).json(&body);
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        request.send()
    };
    let call = |key: &'static str, name: &'static str, arguments: serde_json::Value| {
        rpc(
            Some(key),
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
        )
    };

    // Authentication is mandatory, and a browser origin must be loopback.
    let missing = rpc(
        None,
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    )
    .await
    .unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    assert!(missing.headers().contains_key(header::WWW_AUTHENTICATE));
    assert_eq!(missing.headers()["x-redrouter-mcp-version"], "4");
    let missing: serde_json::Value = missing.json().await.unwrap();
    assert_eq!(missing["error"]["code"], -32001);
    let invalid = rpc(
        Some("not-a-key"),
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    )
    .await
    .unwrap();
    assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);
    let foreign = client
        .post(format!("{base}/v1/mcp"))
        .bearer_auth(RUST_CLIENT_KEY)
        .header(header::ORIGIN, "https://evil.example")
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let get = client
        .get(format!("{base}/v1/mcp"))
        .bearer_auth(RUST_CLIENT_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(get.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(get.headers()[header::ALLOW], "POST");

    // The protocol: initialize, notifications, batches and parse errors.
    let initialized: serde_json::Value = rpc(
        Some(RUST_CLIENT_KEY),
        serde_json::json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(initialized["id"], "init");
    assert_eq!(initialized["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "red-router");
    assert_eq!(
        initialized["result"]["_meta"]["io.reddb/red-router-mcp-version"],
        4
    );
    let notification = rpc(
        Some(RUST_CLIENT_KEY),
        serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await
    .unwrap();
    assert_eq!(notification.status(), StatusCode::ACCEPTED);
    let batch: serde_json::Value = rpc(
        Some(RUST_CLIENT_KEY),
        serde_json::json!([
            {"jsonrpc":"2.0","id":1,"method":"ping"},
            {"jsonrpc":"2.0","method":"notifications/initialized"},
            {"jsonrpc":"2.0","id":2,"method":"nope"}
        ]),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(batch.as_array().map(Vec::len), Some(2));
    assert_eq!(batch[1]["error"]["code"], -32601);
    let parse: serde_json::Value = client
        .post(format!("{base}/v1/mcp"))
        .bearer_auth(RUST_CLIENT_KEY)
        .body("{")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(parse["error"]["code"], -32700);

    // A standard key sees eight tools; the key tools stay hidden from it.
    let listed: serde_json::Value = rpc(
        Some(RUST_CLIENT_KEY),
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let names = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 8, "{names:?}");
    assert!(!names.contains(&"create_api_key".to_owned()));
    let hidden: serde_json::Value = call(RUST_CLIENT_KEY, "list_api_keys", serde_json::json!({}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hidden["error"]["data"], "Unknown tool");
    let bad_args: serde_json::Value = call(
        RUST_CLIENT_KEY,
        "list_models",
        serde_json::json!({"limit":0}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(bad_args["error"]["code"], -32602);

    // The catalog tools read the key's own listing.
    let models: serde_json::Value = call(RUST_CLIENT_KEY, "list_combos", serde_json::json!({}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let combos = &models["result"]["structuredContent"]["combos"];
    assert!(
        combos
            .as_array()
            .unwrap()
            .iter()
            .any(|combo| combo["id"] == "mcp-combo" && combo["kind"] == "combo"),
        "{models}"
    );
    let text = models["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text).unwrap(),
        models["result"]["structuredContent"]
    );
    let unknown: serde_json::Value = call(
        RUST_CLIENT_KEY,
        "get_model",
        serde_json::json!({"id":"missing"}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(unknown["result"]["isError"], true);
    assert_eq!(
        unknown["result"]["structuredContent"]["error"]["code"],
        "unknown_model"
    );

    // The key, usage and quota tools describe the caller only.
    let key: serde_json::Value = call(RUST_CLIENT_KEY, "get_api_key", serde_json::json!({}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = &key["result"]["structuredContent"]["api_key"];
    assert_eq!(key["id"], "mcp-client");
    assert_eq!(key["name"], "MCP client");
    assert_eq!(key["role"], "standard");
    assert!(!key.to_string().contains(RUST_CLIENT_KEY));
    let usage: serde_json::Value =
        call(RUST_CLIENT_KEY, "get_usage", serde_json::json!({"hours":2}))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    let usage = &usage["result"]["structuredContent"];
    assert_eq!(usage["api_key_id"], "mcp-client");
    assert_eq!(usage["totals"]["requests"], 0);
    let other: serde_json::Value = call(
        RUST_CLIENT_KEY,
        "get_usage",
        serde_json::json!({"api_key_id":"mcp-admin"}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(
        other["result"]["structuredContent"]["error"]["code"],
        "forbidden"
    );
    let quotas: serde_json::Value = call(RUST_CLIENT_KEY, "get_quotas", serde_json::json!({}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let quotas = &quotas["result"]["structuredContent"];
    assert_eq!(quotas["total_accounts"], 1);
    assert_eq!(
        quotas["providers"][0]["accounts"][0]["error"],
        "no quota report yet"
    );

    // A management key lists keys and issues a standard key once.
    let keys: serde_json::Value = call(MCP_ADMIN_KEY, "list_api_keys", serde_json::json!({}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(keys["result"]["structuredContent"]["total"], 2);
    // Keys without tags list an empty tag set.
    assert!(keys["result"]["structuredContent"]["api_keys"]
        .as_array()
        .is_some_and(|keys| keys.iter().all(|key| key["tags"] == serde_json::json!([]))));
    let tagged: serde_json::Value = call(
        MCP_ADMIN_KEY,
        "create_api_key",
        serde_json::json!({"name":"Tagged","tags":["ci"]}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let tagged = &tagged["result"]["structuredContent"]["api_key"];
    assert_eq!(tagged["tags"], serde_json::json!(["ci"]), "{tagged}");
    assert!(tagged["created_at"]
        .as_str()
        .is_some_and(|created| created.ends_with('Z')));
    let created: serde_json::Value = call(
        MCP_ADMIN_KEY,
        "create_api_key",
        serde_json::json!({"name":"  Build bot  ","limits":{"rpm":30,"tokensPerDay":5000},"id_format":"flat"}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let created = &created["result"]["structuredContent"];
    assert_eq!(created["api_key"]["name"], "Build bot", "{created}");
    assert_eq!(created["api_key"]["role"], "standard");
    let secret = created["key"].as_str().unwrap().to_owned();
    assert!(created["api_key"]["key_hint"]
        .as_str()
        .unwrap()
        .ends_with(&secret[secret.len() - 4..]));
    let fresh: serde_json::Value = client
        .post(format!("{base}/v1/mcp"))
        .bearer_auth(&secret)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_api_key"}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let fresh = &fresh["result"]["structuredContent"]["api_key"];
    assert_eq!(fresh["name"], "Build bot");
    assert_eq!(fresh["created_at"], created["api_key"]["created_at"]);
    assert_eq!(fresh["tags"], serde_json::json!([]));
    assert_eq!(fresh["id_format"], "flat");
    assert_eq!(fresh["limits"]["rpm"], 30);
    assert_eq!(fresh["limits"]["tokensPerDay"], 5000);
    gateway_task.abort();
}
