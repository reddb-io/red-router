// Legacy /v1/messages/count_tokens (a provider-side count for an Anthropic
// Messages account, else the local estimate) and /v1/responses/input_tokens
// (always local, behind the key's endpoint and model policy).
#[tokio::test]
async fn token_count_routes_count_through_the_provider_or_locally() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("token-count.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::<(HeaderMap, serde_json::Value)>::new()));
    let capture = seen.clone();
    let app = Router::new().route(
        "/v1/messages/count_tokens",
        post(
            move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let capture = capture.clone();
                async move {
                    let huge = body.to_string().contains("implausible");
                    capture.lock().unwrap().push((headers, body));
                    Json(serde_json::json!({
                        "input_tokens": if huge { 10_000_000 } else { 42 }
                    }))
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/count-claude"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"anthropic",
                "upstream_url":format!("http://{address}/v1/messages"),
                "api_key":"count-provider-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/combos/count-messages"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"protocol":"anthropic","strategy":"priority","targets":[{"provider_id":"count-claude","model":"claude-count"}]}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for (id, key, endpoints) in [
        ("count-client", RUST_CLIENT_KEY, serde_json::json!([])),
        (
            "count-embeddings",
            "count-embeddings-key-12345678901234567890",
            serde_json::json!(["embeddings"]),
        ),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({"label":id,"api_key":key,"allowed_endpoints":endpoints}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let post_json = |path: &str, key: Option<&str>, body: &str| {
        let mut request = client
            .post(format!("{base}{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_owned());
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        request.send()
    };
    // The client API authentication comes before any body check.
    for path in ["/v1/messages/count_tokens", "/v1/responses/input_tokens"] {
        let response = post_json(path, None, "{not json").await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }

    let invalid = post_json(
        "/v1/messages/count_tokens",
        Some(RUST_CLIENT_KEY),
        "{not json",
    )
    .await
    .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error":"Invalid JSON body"})
    );
    let empty = post_json(
        "/v1/messages/count_tokens",
        Some(RUST_CLIENT_KEY),
        r#"{"messages":[]}"#,
    )
    .await
    .unwrap();
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        empty.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error":{"message":"Invalid request","details":[{"field":"messages","message":"messages must contain at least one item"}]}})
    );

    // A model whose route has an Anthropic account: the provider counts.
    let counted = post_json(
        "/v1/messages/count_tokens",
        Some(RUST_CLIENT_KEY),
        r#"{"model":"count-messages","messages":[{"role":"user","content":"  Hello  "}]}"#,
    )
    .await
    .unwrap();
    assert_eq!(counted.status(), StatusCode::OK);
    assert_eq!(
        counted.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"input_tokens":42,"model":"claude-count","provider":"anthropic","source":"provider"})
    );
    {
        let seen = seen.lock().unwrap();
        let (headers, body) = seen.last().unwrap();
        assert_eq!(headers["x-api-key"], "count-provider-secret");
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        assert_eq!(body["model"], "claude-count");
        assert_eq!(body["messages"][0]["content"], "Hello");
    }
    // A provider/model name no combo claims counts through that provider.
    let direct = post_json(
        "/v1/messages/count_tokens",
        Some(RUST_CLIENT_KEY),
        r#"{"model":"anthropic/claude-direct","messages":[{"role":"user","content":"Hi"}]}"#,
    )
    .await
    .unwrap();
    assert_eq!(direct.status(), StatusCode::OK);
    let direct: serde_json::Value = direct.json().await.unwrap();
    assert_eq!(direct["source"], "provider", "{direct}");
    assert_eq!(direct["model"], "claude-direct", "{direct}");
    assert_eq!(
        seen.lock().unwrap().last().unwrap().1["model"],
        "claude-direct"
    );

    // An implausible provider count and an unknown model fall back to the
    // local estimate.
    for body in [
        r#"{"model":"count-messages","messages":[{"role":"user","content":"implausible"}]}"#,
        r#"{"model":"unknown-model","messages":[{"role":"user","content":"Hello there"}],"system":"Be brief"}"#,
        r#"{"messages":[{"role":"user","content":"Hello there"}]}"#,
    ] {
        let estimate = post_json("/v1/messages/count_tokens", Some(RUST_CLIENT_KEY), body)
            .await
            .unwrap();
        assert_eq!(estimate.status(), StatusCode::OK);
        let estimate: serde_json::Value = estimate.json().await.unwrap();
        assert_eq!(estimate["source"], "local", "{body}");
        assert!(estimate["input_tokens"].as_i64().unwrap() > 0, "{estimate}");
        assert!(estimate.get("model").is_none());
    }
    assert_eq!(seen.lock().unwrap().len(), 3);

    // The Responses preflight is counted locally and never sent upstream.
    let responses = post_json(
        "/v1/responses/input_tokens",
        Some(RUST_CLIENT_KEY),
        r#"{"model":"gpt-5","input":"Hello there"}"#,
    )
    .await
    .unwrap();
    assert_eq!(responses.status(), StatusCode::OK);
    let responses: serde_json::Value = responses.json().await.unwrap();
    assert_eq!(responses["object"], "response.input_tokens");
    assert!(
        responses["input_tokens"].as_i64().unwrap() > 10,
        "{responses}"
    );
    for (body, message) in [
        ("{not json", "Invalid JSON body"),
        ("[]", "Request body must be a JSON object"),
        (r#"{"input":5}"#, "input: Invalid input"),
        (
            r#"{"tools":{}}"#,
            "tools: Invalid input: expected array, received object",
        ),
    ] {
        let refused = post_json("/v1/responses/input_tokens", Some(RUST_CLIENT_KEY), body)
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            refused.json::<serde_json::Value>().await.unwrap(),
            serde_json::json!({"error":{"message":message,"type":"invalid_request_error"}})
        );
    }
    let outside = post_json(
        "/v1/responses/input_tokens",
        Some("count-embeddings-key-12345678901234567890"),
        r#"{"input":"Hello"}"#,
    )
    .await
    .unwrap();
    assert_eq!(outside.status(), StatusCode::FORBIDDEN);
    let empty = post_json("/v1/responses/input_tokens", Some(RUST_CLIENT_KEY), "{}")
        .await
        .unwrap();
    assert_eq!(
        empty.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"object":"response.input_tokens","input_tokens":0})
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
    gateway_task.abort();
    upstream_task.abort();
}
