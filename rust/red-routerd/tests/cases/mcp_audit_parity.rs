#[tokio::test]
async fn sqlite_mcp_audit_and_restart() {
    let folder = TempDir::new().unwrap();
    let file = Url::from_file_path(folder.path().join("mcp-audit.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_mcp_audit_and_restart(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_mcp_audit_and_restart() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide a disposable RedDB server"),
        ),
    };
    exercise_mcp_audit_and_restart(backend, &url).await;
}

async fn exercise_mcp_audit_and_restart(backend: Backend, url: &str) {
    let _sessions = MANAGEMENT_MCP_TESTS.lock().await;
    const KEY: &str = "audit-parity-client-key-1234567890";
    let db = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(db.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, server) = gateway(control).await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin = |method, path: &str| {
        http.request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
    };
    use reqwest::Method;

    let restart = || admin(Method::POST, "/api/mcp/restart").send();
    let settings = |body| admin(Method::PUT, "/api/settings/mcp").json(&body).send();
    assert_eq!(restart().await.unwrap().status(), StatusCode::CONFLICT);
    settings(serde_json::json!({"enabled":true,"transport":"stdio"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        restart().await.unwrap().status(),
        StatusCode::NOT_IMPLEMENTED
    );
    settings(
        serde_json::json!({"enabled":true,"transport":"streamable-http","enforceScopes":true}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    admin(Method::PUT, "/api/admin/client-keys/audit-parity")
        .json(&serde_json::json!({"label":"Audit fixture","api_key":KEY,"scopes":["mcp:connect","read:health"]}))
        .send().await.unwrap().error_for_status().unwrap();

    let tool = |id, name, arguments| {
        serde_json::json!({
            "jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}
        })
    };
    let post = |session: Option<&str>, body: serde_json::Value| {
        let mut request = http
            .post(format!("{base}/api/mcp/stream"))
            .bearer_auth(KEY)
            .header("accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(session) = session {
            request = request.header("mcp-session-id", session);
        }
        request.send()
    };
    let initialize = serde_json::json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"audit-fixture","version":"1"}}
    });
    let opened = post(None, initialize.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = opened.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let _ = opened.bytes().await.unwrap();
    let read_tool = |wire: String| -> serde_json::Value {
        let line = wire
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap();
        serde_json::from_str(line).unwrap()
    };
    let ok = post(
        Some(&id),
        tool(2, "omniroute_get_health", serde_json::json!({})),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .text()
    .await
    .unwrap();
    assert!(read_tool(ok)["result"]["isError"].is_null());
    let denied = post(
        Some(&id),
        tool(
            3,
            "omniroute_ccr_store",
            serde_json::json!({"content":"fixture-private-input"}),
        ),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .text()
    .await
    .unwrap();
    assert_eq!(read_tool(denied)["result"]["isError"], true);
    assert_eq!(
        http.get(format!("{base}/api/mcp/audit"))
            .bearer_auth(KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let filtered: serde_json::Value = admin(
        Method::GET,
        "/api/mcp/audit?tool=omniroute_ccr_store&success=false&apiKeyId=audit-parity&limit=1",
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(filtered["total"], 1);
    let row = &filtered["entries"][0];
    assert!(row["id"]
        .as_u64()
        .is_some_and(|id| id > 0 && id < (1 << 53)));
    assert_eq!(row["inputHash"].as_str().unwrap().len(), 64);
    assert_eq!(row["errorCode"], "scope_denied:missing_scopes");
    assert!(!row.to_string().contains("fixture-private-input"));
    let response = http
        .post(format!("{base}/api/mcp/restart"))
        .bearer_auth(KEY)
        .send()
        .await
        .unwrap();
    let status: serde_json::Value = response.error_for_status().unwrap().json().await.unwrap();
    assert_eq!(status["status"], "restarted");
    assert_eq!(status["httpTransport"]["online"], false);
    assert_eq!(
        post(
            Some(&id),
            tool(4, "omniroute_get_health", serde_json::json!({}))
        )
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );
    let reopened = post(None, initialize)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_ne!(reopened.headers()["mcp-session-id"].to_str().unwrap(), id);
    let _ = reopened.bytes().await.unwrap();

    server.abort();
    let _ = server.await;
    db.close().await.unwrap();
    let db = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(db.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (reopened_base, server) = gateway(control).await;
    let get = |path: &str| {
        http.get(format!("{reopened_base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let page: serde_json::Value = get("/api/mcp/audit?apiKeyId=audit-parity&limit=1&offset=1")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["entries"].as_array().unwrap().len(), 1);
    let stats: serde_json::Value = get("/api/mcp/audit/stats")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stats["totalCalls"], 2);
    assert_eq!(stats["successRate"], 0.5);
    assert_eq!(stats["topTools"].as_array().unwrap().len(), 2);
    server.abort();
    let _ = server.await;
    db.close().await.unwrap();
}
