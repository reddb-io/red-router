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

// The vector tiers end to end (legacy `retrieveMemories` semantic and
// hybrid branches, `embedRemote` and `memory_search`): with an embeddings
// model configured, memories are embedded through the daemon's own
// `/v1/embeddings` path as the client key, the preview reports the vector
// tier, and the `memory_search` tool finds a memory that shares no word with
// the query, which the keyword tier cannot.
#[tokio::test]
async fn memory_search_uses_the_vector_tiers_with_an_embeddings_model() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("memory-vectors.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let embedded: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let observed = embedded.clone();
    // A fake embeddings provider: drinks, editors and everything else are
    // three orthogonal directions.
    let app = Router::new()
        .route(
            "/v1/embeddings",
            post(move |Json(body): Json<serde_json::Value>| {
                let observed = observed.clone();
                async move {
                    let input = body["input"].as_str().unwrap_or_default().to_owned();
                    let vector = if input.contains("espresso") || input.contains("beverage") {
                        [1.0, 0.0, 0.0]
                    } else if input.contains("vim") || input.contains("editor") {
                        [0.0, 1.0, 0.0]
                    } else {
                        [0.0, 0.0, 1.0]
                    };
                    observed.lock().unwrap().push(input);
                    Json(serde_json::json!({
                        "object":"list",
                        "data":[{"object":"embedding","index":0,"embedding":vector}],
                        "model":"fake-embed",
                        "usage":{"prompt_tokens":1,"total_tokens":1}
                    }))
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|Json(body): Json<serde_json::Value>| async move {
                let prompt = body["messages"]
                    .as_array()
                    .and_then(|messages| messages.last())
                    .and_then(|message| message["content"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                let (name, arguments) = match prompt.as_str() {
                    "save drink" => (
                        "memory_save",
                        r#"{"key":"pref:a","content":"likes espresso"}"#,
                    ),
                    "save tool" => ("memory_save", r#"{"key":"pref:b","content":"uses vim"}"#),
                    _ => ("memory_search", r#"{"query":"hot beverage","limit":1}"#),
                };
                Json(serde_json::json!({
                    "id":"chat-1",
                    "object":"chat.completion",
                    "model":"memory-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[
                        {"id":"call_1","type":"function","function":{"name":name,"arguments":arguments}}
                    ]},"finish_reason":"tool_calls"}],
                    "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                }))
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
            "/api/admin/providers/memory-vectors-chat",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"memory-vectors-secret"
            }),
        ),
        (
            "/api/admin/providers/memory-vectors-embed",
            serde_json::json!({
                "provider":"openai",
                "upstream_url":format!("http://{address}/v1/embeddings"),
                "api_key":"memory-vectors-embed-secret"
            }),
        ),
        (
            "/api/admin/client-keys/memory-vectors-client",
            serde_json::json!({"label":"Memory vectors", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/combos/memory-vectors-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"memory-vectors-chat","model":"memory-model"}]
            }),
        ),
        (
            "/api/admin/combos/memory-embed",
            serde_json::json!({
                "protocol":"openai-embeddings",
                "strategy":"priority",
                "targets":[{"provider_id":"memory-vectors-embed","model":"fake-embed"}]
            }),
        ),
        (
            "/api/admin/settings/memory",
            serde_json::json!({
                "enabled":true,
                "strategy":"semantic",
                "embeddingProviderModel":"memory-embed"
            }),
        ),
    ] {
        assert_eq!(
            admin_put(path, body).await.unwrap().status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let ask = |prompt: &str| {
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&serde_json::json!({
                "model":"memory-vectors-combo",
                "messages":[{"role":"user","content":prompt}]
            }))
            .send()
    };
    let output = |answer: &serde_json::Value| -> serde_json::Value {
        let results = answer["tool_results"].as_array().unwrap();
        assert_eq!(results.len(), 1, "{answer}");
        serde_json::from_str(results[0]["output"].as_str().unwrap()).unwrap()
    };
    for prompt in ["save drink", "save tool"] {
        let answer: serde_json::Value = ask(prompt).await.unwrap().json().await.unwrap();
        assert_eq!(output(&answer)["success"], true, "{prompt}");
    }

    // The preview indexes the key's memories and serves the vector tier.
    let preview = |strategy: &str| {
        client
            .post(format!("{base}/api/memory/retrieve-preview"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "query":"hot beverage",
                "strategy":strategy,
                "apiKeyId":"memory-vectors-client"
            }))
            .send()
    };
    let previewed: serde_json::Value = preview("semantic").await.unwrap().json().await.unwrap();
    assert_eq!(
        previewed["resolution"]["fallbackReason"],
        serde_json::Value::Null,
        "{previewed}"
    );
    assert_eq!(previewed["memories"][0]["content"], "likes espresso");
    assert_eq!(previewed["memories"][0]["tier"], "vector");
    {
        let embedded = embedded.lock().unwrap();
        assert!(embedded.iter().any(|input| input == "likes espresso"));
        assert!(embedded.iter().any(|input| input == "uses vim"));
    }

    // `memory_search` ranks by the vectors: the keyword tier finds nothing
    // for "hot beverage".
    let answer: serde_json::Value = ask("search").await.unwrap().json().await.unwrap();
    let found = output(&answer);
    assert_eq!(found["data"]["count"], 1, "{found}");
    assert_eq!(found["data"]["memories"][0]["content"], "likes espresso");
    assert!(embedded
        .lock()
        .unwrap()
        .iter()
        .any(|input| input == "hot beverage"));

    // The hybrid tier fuses the vector ranks with the (empty) full-text ranks.
    assert_eq!(
        admin_put(
            "/api/admin/settings/memory",
            serde_json::json!({
                "enabled":true,
                "strategy":"hybrid",
                "embeddingProviderModel":"memory-embed"
            }),
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let previewed: serde_json::Value = preview("hybrid").await.unwrap().json().await.unwrap();
    assert_eq!(
        previewed["memories"][0]["tier"], "hybrid-rrf",
        "{previewed}"
    );
    let answer: serde_json::Value = ask("search").await.unwrap().json().await.unwrap();
    let found = output(&answer);
    assert_eq!(found["data"]["count"], 1, "{found}");
    assert_eq!(found["data"]["memories"][0]["content"], "likes espresso");

    // Without the embeddings model the same search is keyword-only and
    // finds nothing.
    assert_eq!(
        admin_put(
            "/api/admin/settings/memory",
            serde_json::json!({"enabled":true, "strategy":"hybrid"}),
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let answer: serde_json::Value = ask("search").await.unwrap().json().await.unwrap();
    assert_eq!(output(&answer)["data"]["count"], 0);
    upstream_task.abort();
    gateway_task.abort();
}
