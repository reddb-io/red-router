// Legacy server-owned tool loop (serverOwnedToolLoop.ts behind
// SERVER_OWNED_TOOL_LOOP_ENABLED): with the flag on, a memory tool call runs
// server-side and the transcript resumes upstream on the same connection
// until the model answers; mixed server and client calls end with the server
// results as text and the client calls kept.
#[tokio::test]
async fn the_server_tool_loop_resumes_upstream_with_the_tool_results() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("tool-loop.sqlite")).unwrap();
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
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let prompt = messages
                    .iter()
                    .rev()
                    .find(|message| message["role"] == "user")
                    .and_then(|message| message["content"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                let resumed = messages.iter().any(|message| message["role"] == "tool");
                observed.lock().unwrap().push(body);
                let message = if resumed {
                    serde_json::json!({"role":"assistant","content":"Saved your editor."})
                } else if prompt == "mixed" {
                    serde_json::json!({"role":"assistant","content":null,"tool_calls":[
                        {"id":"call_1","type":"function","function":{"name":"memory_search","arguments":"{}"}},
                        {"id":"call_2","type":"function","function":{"name":"read_file","arguments":"{}"}}
                    ]})
                } else {
                    serde_json::json!({"role":"assistant","content":null,"tool_calls":[
                        {"id":"call_1","type":"function","function":{"name":"memory_save","arguments":"{\"key\":\"preference:editor\",\"content\":\"uses vim\"}"}}
                    ]})
                };
                Json(serde_json::json!({
                    "id":"chat-1",
                    "object":"chat.completion",
                    "model":"loop-model",
                    "choices":[{"index":0,"message":message,"finish_reason":if resumed {"stop"} else {"tool_calls"}}],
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
            "/api/admin/providers/tool-loop",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"tool-loop-secret"
            }),
        ),
        (
            "/api/admin/client-keys/tool-loop-client",
            serde_json::json!({"label":"Tool loop", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/combos/tool-loop-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"tool-loop","model":"loop-model"}]
            }),
        ),
        (
            "/api/admin/settings/memory",
            serde_json::json!({"enabled":true, "strategy":"recent"}),
        ),
        (
            "/api/admin/global-settings/skills",
            serde_json::json!({"enabled":true, "serverToolLoop":true}),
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
                "model":"tool-loop-combo",
                "messages":[{"role":"user","content":prompt}],
                "tools":[{"type":"function","function":{"name":"read_file","parameters":{}}}]
            }))
            .send()
    };

    let answer: serde_json::Value = ask("remember my editor")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        answer["choices"][0]["message"]["content"], "Saved your editor.",
        "{answer}"
    );
    assert!(answer.get("tool_results").is_none());
    let follow_up = {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        seen[1].clone()
    };
    let messages = follow_up["messages"].as_array().unwrap();
    let assistant = messages
        .iter()
        .find(|message| message["role"] == "assistant")
        .unwrap();
    assert_eq!(assistant["tool_calls"][0]["id"], "call_1");
    let tool = messages
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap();
    assert_eq!(tool["tool_call_id"], "call_1");
    let result: serde_json::Value =
        serde_json::from_str(tool["content"].as_str().unwrap()).unwrap();
    assert_eq!(result["message"], "Memory saved successfully");
    assert_eq!(follow_up["stream"], false);
    let listing: serde_json::Value = client
        .get(format!("{base}/api/admin/memory?apiKeyId=tool-loop-client"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listing["total"], 1);

    // Mixed calls: no follow-up, the server result joins the answer as text.
    let answer: serde_json::Value = ask("mixed").await.unwrap().json().await.unwrap();
    assert_eq!(seen.lock().unwrap().len(), 3);
    let message = &answer["choices"][0]["message"];
    assert!(message["content"]
        .as_str()
        .unwrap()
        .starts_with("[memory_search result]\n"));
    assert_eq!(message["tool_calls"].as_array().unwrap().len(), 1);
    assert_eq!(message["tool_calls"][0]["function"]["name"], "read_file");
    assert_eq!(answer["choices"][0]["finish_reason"], "tool_calls");
    upstream_task.abort();
    gateway_task.abort();
}
