/// An upstream answering every chat request with `<label>:<model>`.
async fn labeled_upstream(
    label: &'static str,
    path: &'static str,
) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        path,
        post(move |Json(body): Json<serde_json::Value>| async move {
            let model = body["model"].as_str().unwrap_or_default().to_owned();
            Json(serde_json::json!({
                "id":"strip-fixture",
                "object":"chat.completion",
                "model":model,
                "choices":[{"index":0,"message":{"role":"assistant","content":format!("{label}:{model}")},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}"), task)
}

#[tokio::test]
async fn strip_model_prefix_re_resolves_prefixed_requests_only_when_enabled() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("strip-prefix.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (openai, openai_task) = labeled_upstream("openai", "/v1/chat/completions").await;
    let (aiml, aiml_task) = labeled_upstream("aimlapi", "/v1/chat/completions").await;
    let (node, node_task) = labeled_upstream("node", "/v1/infer").await;

    for (id, provider, upstream) in [
        ("strip-openai", "openai", &openai),
        ("strip-aimlapi", "aimlapi", &aiml),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":format!("{upstream}/v1/chat/completions"),
                    "api_key":"strip-secret"
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    // A custom compatible connection: a provider node and its account.
    assert_eq!(
        client
            .put(format!("{base}/api/admin/provider-nodes/strip-node"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "name":"Team gateway",
                "prefix":"team-gw",
                "protocol":"openai",
                "base_url":format!("{node}/v1"),
                "chat_path":"/infer"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/strip-node-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"node_id":"strip-node","api_key":"node-secret"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .post(format!("{base}/api/admin/model-aliases"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"alias":"friendly","provider":"aimlapi","model":"deepseek-chat"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let answer = |model: &'static str| {
        let (client, base) = (client.clone(), base.clone());
        async move {
            let response = chat_model(&client, &base, CLIENT_KEY, model).await;
            assert_eq!(response.status(), StatusCode::OK, "{model}");
            let body: serde_json::Value = response.json().await.unwrap();
            body["choices"][0]["message"]["content"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let set_strip = |enabled: bool| {
        let (client, base) = (client.clone(), base.clone());
        async move {
            client
                .put(format!(
                    "{base}/api/admin/global-settings/strip_model_prefix"
                ))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!(enabled))
                .send()
                .await
                .unwrap()
                .status()
        }
    };

    // Off (the default): the prefix picks the provider, as before.
    assert_eq!(answer("openai/deepseek-chat").await, "openai:deepseek-chat");
    assert_eq!(answer("openai/friendly").await, "openai:friendly");
    assert_eq!(answer("team-gw/node-model").await, "node:node-model");

    assert_eq!(
        client
            .put(format!(
                "{base}/api/admin/global-settings/strip_model_prefix"
            ))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!("yes"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(set_strip(true).await, StatusCode::OK);
    // A built-in prefix is dropped and the bare name resolves through the
    // aliases, landing on another provider.
    assert_eq!(answer("openai/friendly").await, "aimlapi:deepseek-chat");
    // Without an alias the rest takes the native bare-name path (the
    // provider inference, which runs only without an operator-selected
    // active provider), exactly as if the client had sent it bare, and no
    // longer the prefixed provider.
    let outcome = |model: &'static str| {
        let (client, base) = (client.clone(), base.clone());
        async move {
            let response = chat_model(&client, &base, CLIENT_KEY, model).await;
            (response.status(), response.text().await.unwrap())
        }
    };
    let (stripped_status, stripped_body) = outcome("openai/deepseek-chat").await;
    let (bare_status, bare_body) = outcome("deepseek-chat").await;
    assert_eq!(stripped_status, bare_status);
    assert!(!stripped_body.contains("openai:deepseek-chat"));
    if stripped_status == StatusCode::OK {
        assert_eq!(stripped_body, bare_body);
    }
    // A custom compatible connection keeps its prefixed request.
    assert_eq!(answer("team-gw/node-model").await, "node:node-model");

    assert_eq!(set_strip(false).await, StatusCode::OK);
    assert_eq!(answer("openai/deepseek-chat").await, "openai:deepseek-chat");

    gateway_task.abort();
    openai_task.abort();
    aiml_task.abort();
    node_task.abort();
}
