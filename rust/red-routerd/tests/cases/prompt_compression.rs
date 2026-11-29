// Legacy prompt compression (chatCore with lite and session-dedup): on, a
// plan from `defaultMode`, an engines map or the per-request header rewrites
// the client body before it goes upstream and the answer carries
// `X-OmniRoute-Compression`; the key opt-out and the model exclusions keep
// the body intact.
#[tokio::test]
async fn compression_plans_rewrite_the_client_body_before_it_goes_upstream() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("prompt-compression.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let seen = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let captured = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let captured = captured.clone();
            async move {
                captured.lock().unwrap().push(body.clone());
                Json(serde_json::json!({
                    "id":"chat-1","object":"chat.completion","model":body["model"],
                    "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/compress-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"compress-api","upstream_url":upstream,"api_key":"compress-account-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "prompt-compression-key-1234567890";
    let opted_out = "prompt-compression-off-key-123456";
    for (id, secret, disabled) in [("compress", key, false), ("compress-off", opted_out, true)] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "label":id,"api_key":secret,"scopes":["inference:chat"],
                    "allowed_models":["compress-api/model-1"],"compression_disabled":disabled
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let configure = |value: serde_json::Value| {
        let request = client
            .put(format!("{base}/api/admin/global-settings/compression"))
            .bearer_auth(ADMIN_KEY)
            .json(&value);
        async move { request.send().await.unwrap().status() }
    };
    let ask = |secret: &'static str, header: Option<(&'static str, &'static str)>| {
        let mut request = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(secret)
            .json(&serde_json::json!({
                "model":"compress-api/model-1",
                "messages":[{"role":"user","content":"first line\n\n\n\nsecond line   "}]
            }));
        if let Some((name, value)) = header {
            request = request.header(name, value);
        }
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response
                .headers()
                .get("x-omniroute-compression")
                .map(|value| value.to_str().unwrap().to_owned())
        }
    };
    let last = || seen.lock().unwrap().last().unwrap()["messages"][0]["content"].clone();
    let original = serde_json::Value::from("first line\n\n\n\nsecond line   ");
    let compressed = serde_json::Value::from("first line\n\nsecond line");

    // Off by default: no header, the body goes up intact.
    assert_eq!(ask(key, None).await, None);
    assert_eq!(last(), original);
    // Enabling alone runs nothing, as in the legacy router.
    assert_eq!(
        configure(serde_json::json!({"enabled":true})).await,
        StatusCode::OK
    );
    assert_eq!(ask(key, None).await.as_deref(), Some("off; source=default"));
    assert_eq!(last(), original);
    // A per-request header picks an engine of the default combo.
    assert_eq!(
        ask(key, Some(("x-omniroute-compression", "engine:lite")))
            .await
            .as_deref(),
        Some("lite; source=request-header")
    );
    assert_eq!(last(), compressed);
    // defaultMode lite compresses every request; the header can turn it off.
    assert_eq!(
        configure(serde_json::json!({"enabled":true,"defaultMode":"lite"})).await,
        StatusCode::OK
    );
    assert_eq!(
        ask(key, None).await.as_deref(),
        Some("lite; source=default")
    );
    assert_eq!(last(), compressed);
    assert_eq!(
        ask(key, Some(("x-red-router-token-saver", "off")))
            .await
            .as_deref(),
        Some("off; source=request-header")
    );
    assert_eq!(last(), original);
    // The key opt-out and a model exclusion keep the body intact.
    assert_eq!(
        ask(opted_out, None).await.as_deref(),
        Some("off; source=off")
    );
    assert_eq!(last(), original);
    assert_eq!(
        configure(
            serde_json::json!({"enabled":true,"defaultMode":"lite","exclusions":["MODEL-*"]})
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(ask(key, None).await.as_deref(), Some("off; source=off"));
    assert_eq!(last(), original);
    // Engines that are not ported are refused.
    assert_eq!(
        configure(serde_json::json!({"enabled":true,"engines":{"caveman":{"enabled":true}}})).await,
        StatusCode::BAD_REQUEST
    );

    gateway_task.abort();
    upstream_task.abort();
}
