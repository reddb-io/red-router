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
    for (id, key, scopes) in [
        ("mcp-manage", MANAGE_KEY, serde_json::json!(["manage"])),
        ("mcp-plain", PLAIN_KEY, serde_json::json!([])),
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
        serde_json::json!({"enabled": true, "transport": "streamable-http"})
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
    gateway_task.abort();
}
