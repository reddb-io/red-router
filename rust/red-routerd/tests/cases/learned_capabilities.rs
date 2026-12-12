// Exercise the actual HTTP executor and its token-scoped model listing. The
// accounts have the same public provider *and* model and share a mock URL.
#[tokio::test]
async fn learned_capabilities_retry_once_reuse_the_wire_correction_and_keep_accounts_isolated() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("learning.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
            let observed = observed.clone();
            async move {
                let first = headers["authorization"] == "Bearer learned-account-one";
                assert!(first || headers["authorization"] == "Bearer learned-account-two");
                assert_eq!(body["model"], "custom-reasoner");
                let sent = body["reasoning_effort"].as_str().unwrap().to_owned();
                observed.lock().unwrap().push((first, sent.clone()));
                if first && sent == "xhigh" {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({
                            "error":{"message":"reasoning_effort: unknown variant 'xhigh', expected one of low, high, ignore-me"},
                            "input":{"prompt":"never expose this prompt"}
                        })),
                    ).into_response();
                }
                if body["stream"] == true {
                    let delta = serde_json::json!({
                        "choices":[{"index":0,"delta":{"content":"answer"},"finish_reason":"stop"}]
                    });
                    return ([(header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {delta}\n\ndata: [DONE]\n\n")).into_response();
                }
                Json(serde_json::json!({
                    "id":"chatcmpl_learning","object":"chat.completion","model":"custom-reasoner",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"answer"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}
                })).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let put = |path: String, body: serde_json::Value| {
        let request = client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move {
            assert_eq!(
                request.send().await.unwrap().status(),
                StatusCode::OK,
                "{path}"
            );
        }
    };
    for suffix in ["one", "two"] {
        let id = format!("learning-account-{suffix}");
        put(
            format!("providers/{id}"),
            serde_json::json!({
                "provider":"openai-compatible", "upstream_url":upstream,
                "api_key":format!("learned-account-{suffix}")
            }),
        )
        .await;
        put(
            format!("combos/learning-{suffix}"),
            serde_json::json!({
                "strategy":"priority","fallback":true,
                "targets":[{"provider_id":id,"model":"custom-reasoner"}]
            }),
        )
        .await;
    }
    put(
        "client-keys/learning".to_owned(),
        serde_json::json!({
            "label":"Learning", "api_key":RUST_CLIENT_KEY,"scopes":["inference:chat"]
        }),
    )
    .await;

    for (name, effort, stream) in [
        ("one", "xhigh", true),
        ("one", "medium", false),
        ("two", "xhigh", false),
    ] {
        let response = chat_model_with_body(
            &client,
            &base,
            RUST_CLIENT_KEY,
            serde_json::json!({
                "model":format!("learning-{name}"),"messages":[{"role":"user","content":"hello"}],
                "reasoning_effort":effort,"stream":stream
            }),
        )
        .await;
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(text.matches("answer").count(), 1);
        assert_eq!(text.matches("[DONE]").count(), usize::from(stream));
    }
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            (true, "xhigh".to_owned()),
            (true, "high".to_owned()),
            (true, "high".to_owned()),
            (false, "xhigh".to_owned())
        ]
    );
    let listing: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(RUST_CLIENT_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let models = listing["data"].as_array().unwrap();
    let levels = |id: &str| {
        models
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()
            .pointer("/capabilities/effort_tiers")
            .cloned()
    };
    assert_eq!(
        levels("learning-one"),
        Some(serde_json::json!(["low", "high"]))
    );
    assert!(levels("learning-two").is_none());
    assert!(!listing.to_string().contains("ignore-me"));
    assert!(!listing.to_string().contains("never expose"));
    gateway_task.abort();
    upstream_task.abort();
}
