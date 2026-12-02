// Legacy /v1/providers/{provider}/chat/completions and /embeddings check or
// add the provider prefix before the ordinary routes run, and /v1/api/chat
// answers a chat event stream as Ollama JSON lines.
#[tokio::test]
async fn provider_scoped_routes_and_the_ollama_chat_alias() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("provider-scoped.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let models = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let capture = models.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let capture = capture.clone();
            async move {
                capture.lock().unwrap().push(body["model"].clone());
                if body["stream"] == true {
                    let events = concat!(
                        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n",
                    );
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        events.to_owned(),
                    )
                        .into_response()
                } else {
                    Json(serde_json::json!({"id":"c2","object":"chat.completion","created":1,"model":"gpt-test","choices":[{"index":0,"message":{"role":"assistant","content":"Hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}))
                        .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/scoped-openai"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openai",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"scoped-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/scoped-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Scoped","api_key":RUST_CLIENT_KEY}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let post_json = |path: String, key: Option<&str>, body: serde_json::Value| {
        let mut request = client.post(format!("{base}{path}")).json(&body);
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        request.send()
    };
    let hello = serde_json::json!([{"role":"user","content":"hi"}]);

    // The pipeline authenticates before the route's checks.
    let anonymous = post_json(
        "/v1/providers/openai/chat/completions".to_owned(),
        None,
        serde_json::json!({"model":"gpt-test","messages":hello}),
    )
    .await
    .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    // A bare model takes the provider prefix and reaches that provider.
    let scoped = post_json(
        "/v1/providers/openai/chat/completions".to_owned(),
        Some(RUST_CLIENT_KEY),
        serde_json::json!({"model":"gpt-test","messages":hello}),
    )
    .await
    .unwrap();
    assert_eq!(scoped.status(), StatusCode::OK);
    assert!(scoped.text().await.unwrap().contains("Hello"));
    assert_eq!(models.lock().unwrap().last().unwrap(), "gpt-test");

    for (path, body, message) in [
        (
            "/v1/providers/not-a-provider/chat/completions",
            serde_json::json!({"model":"gpt-test","messages":hello}),
            "Unknown provider: not-a-provider",
        ),
        (
            "/v1/providers/openai/chat/completions",
            serde_json::json!({"model":"mistral/large","messages":hello}),
            "Model \"mistral/large\" does not belong to provider \"openai\". Expected prefix: openai/",
        ),
        (
            "/v1/providers/openai/chat/completions",
            serde_json::json!({"model":5,"messages":hello}),
            "model must be a string",
        ),
        (
            "/v1/providers/openai/embeddings",
            serde_json::json!({"model":"mistral/embed","input":"x"}),
            "Model \"mistral/embed\" does not belong to provider \"openai\"",
        ),
        (
            "/v1/providers/not-a-provider/embeddings",
            serde_json::json!({"model":"embed","input":"x"}),
            "Unknown provider: not-a-provider",
        ),
    ] {
        let refused = post_json(path.to_owned(), Some(RUST_CLIENT_KEY), body)
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{path}");
        let refused: serde_json::Value = refused.json().await.unwrap();
        assert_eq!(refused["error"]["message"], message, "{refused}");
    }
    assert_eq!(models.lock().unwrap().len(), 1);

    // The Ollama alias turns the chat event stream into JSON lines.
    let streamed = post_json(
        "/v1/api/chat".to_owned(),
        Some(RUST_CLIENT_KEY),
        serde_json::json!({"model":"openai/gpt-test","messages":hello,"stream":true}),
    )
    .await
    .unwrap();
    assert_eq!(streamed.status(), StatusCode::OK);
    assert_eq!(
        streamed.headers()[header::CONTENT_TYPE],
        "application/x-ndjson"
    );
    let lines: Vec<serde_json::Value> = streamed
        .text()
        .await
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let content: String = lines
        .iter()
        .filter_map(|line| line["message"]["content"].as_str())
        .collect();
    assert_eq!(content, "Hello", "{lines:?}");
    assert!(lines.iter().all(|line| line["model"] == "openai/gpt-test"));
    assert_eq!(lines.last().unwrap()["done"], true);
    assert_eq!(lines[0]["done"], false);

    // A JSON answer passes through unchanged.
    let plain = post_json(
        "/v1/api/chat".to_owned(),
        Some(RUST_CLIENT_KEY),
        serde_json::json!({"model":"openai/gpt-test","messages":hello}),
    )
    .await
    .unwrap();
    assert_eq!(plain.status(), StatusCode::OK);
    let plain: serde_json::Value = plain.json().await.unwrap();
    assert_eq!(plain["choices"][0]["message"]["content"], "Hello");
    gateway_task.abort();
    upstream_task.abort();
}
