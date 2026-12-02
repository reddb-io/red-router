// Legacy server-side memory tools (src/lib/skills/memoryBuiltins.ts, the
// tool part of memorySkillsInjection.ts and handleToolCallExecution): with
// memory on, a client key's non-streaming chat requests are offered
// memory_save, memory_update, memory_search and memory_delete, and the
// answer's calls of them run server-side on the key's memories; client tool
// calls are left alone, and with memory off nothing is offered or run.
#[tokio::test]
async fn memory_tools_are_offered_and_their_calls_run_on_the_key_memories() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("memory-tools.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let observed = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let observed = observed.clone();
            async move {
                // The last message is the prompt (memory may lead with a
                // system message).
                let prompt = body["messages"]
                    .as_array()
                    .and_then(|messages| messages.last())
                    .and_then(|message| message["content"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                observed.lock().unwrap().push(body);
                let (name, arguments) = match prompt.as_str() {
                    "save" => (
                        "memory_save",
                        r#"{"key":"preference:editor","content":"uses vim","type":"semantic"}"#,
                    ),
                    "search" => ("memory_search", r#"{"limit":5}"#),
                    _ => ("memory_delete", r#"{"id":"missing-id"}"#),
                };
                Json(serde_json::json!({
                    "id":"chat-1",
                    "object":"chat.completion",
                    "model":"memory-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[
                        {"id":"call_1","type":"function","function":{"name":name,"arguments":arguments}},
                        {"id":"call_2","type":"function","function":{"name":"read_file","arguments":"{}"}}
                    ]},"finish_reason":"tool_calls"}],
                    "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin_put = |path: &str, body: serde_json::Value| {
        client
            .put(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    for (path, body) in [
        (
            "/api/admin/providers/memory-tools",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"memory-tools-secret"
            }),
        ),
        (
            "/api/admin/client-keys/memory-tools-client",
            serde_json::json!({"label":"Memory tools", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/combos/memory-tools-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"memory-tools","model":"memory-model"}]
            }),
        ),
    ] {
        assert_eq!(
            admin_put(path, body).await.unwrap().status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let ask = |prompt: &str, stream: bool| {
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&serde_json::json!({
                "model":"memory-tools-combo",
                "stream": stream,
                "messages":[{"role":"user","content":prompt}],
                "tools":[{"type":"function","function":{"name":"read_file","parameters":{}}}]
            }))
            .send()
    };
    let tool_names = |index: usize| -> Vec<String> {
        seen.lock().unwrap()[index]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let output = |answer: &serde_json::Value| -> serde_json::Value {
        let results = answer["tool_results"].as_array().unwrap();
        assert_eq!(results.len(), 1, "{answer}");
        assert_eq!(results[0]["tool_call_id"], "call_1");
        serde_json::from_str(results[0]["output"].as_str().unwrap()).unwrap()
    };

    // Memory off: no memory tool is offered and the call is the client's.
    let answer: serde_json::Value = ask("save", false).await.unwrap().json().await.unwrap();
    assert_eq!(tool_names(0), ["read_file"]);
    assert!(answer.get("tool_results").is_none());

    assert_eq!(
        admin_put(
            "/api/admin/settings/memory",
            serde_json::json!({"enabled":true, "strategy":"recent"}),
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let answer: serde_json::Value = ask("save", false).await.unwrap().json().await.unwrap();
    assert_eq!(
        tool_names(1),
        [
            "memory_delete",
            "memory_save",
            "memory_search",
            "memory_update",
            "read_file"
        ]
    );
    let saved = output(&answer);
    assert_eq!(saved["success"], true);
    assert_eq!(saved["message"], "Memory saved successfully");
    assert_eq!(saved["context"], "memory-tools-client");
    assert_eq!(saved["memory"]["key"], "preference:editor");
    assert_eq!(saved["memory"]["type"], "semantic");
    assert_eq!(
        answer["choices"][0]["message"]["tool_calls"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let answer: serde_json::Value = ask("search", false).await.unwrap().json().await.unwrap();
    let found = output(&answer);
    assert_eq!(found["data"]["count"], 1);
    assert_eq!(found["data"]["memories"][0]["content"], "uses vim");
    assert_eq!(found["data"]["totalTokens"], 2);

    let answer: serde_json::Value = ask("delete", false).await.unwrap().json().await.unwrap();
    assert_eq!(
        output(&answer),
        serde_json::json!({"error": "Memory not found: missing-id"})
    );

    // A streaming request is not offered the memory tools.
    if let Ok(streamed) = ask("save", true).await {
        let _ = streamed.bytes().await;
    }
    assert_eq!(tool_names(4), ["read_file"]);

    let listing: serde_json::Value = client
        .get(format!(
            "{base}/api/admin/memory?apiKeyId=memory-tools-client"
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listing["total"], 1);
    upstream_task.abort();
    gateway_task.abort();
}
