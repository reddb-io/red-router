/// A provider (here a chained router) whose usage carries the legacy internal
/// `context_budget_*` headroom fields, streamed and not.
async fn context_budget_provider() -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<serde_json::Value>| async move {
            if body.get("stream").and_then(serde_json::Value::as_bool) == Some(true) {
                let frames = concat!(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5,\"context_budget_prompt_tokens\":2003,\"context_budget_total_tokens\":2005}}\n\n",
                    "data: [DONE]\n\n"
                );
                axum::http::Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(frames))
                    .unwrap()
            } else {
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "id":"budget-fixture",
                        "object":"chat.completion",
                        "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
                        "usage":{
                            "prompt_tokens":3,
                            "completion_tokens":2,
                            "total_tokens":5,
                            "context_budget_prompt_tokens":2003,
                            "context_budget_total_tokens":2005
                        }
                    })),
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/v1/chat/completions"), task)
}

#[tokio::test]
async fn internal_context_budget_usage_never_reaches_the_client() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("usage-filter.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream_url, upstream_task) = context_budget_provider().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, body) in [
        (
            "providers/budget-account",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":upstream_url,
                "api_key":"budget-secret"
            }),
        ),
        (
            "combos/budget-combo",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[{"provider_id":"budget-account","model":"upstream-model"}]
            }),
        ),
        (
            "client-keys/budget-client",
            serde_json::json!({
                "label":"Budget client",
                "api_key":RUST_CLIENT_KEY,
                "scopes":["inference:chat"]
            }),
        ),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/{path}"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let answer = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"budget-combo",
            "messages":[{"role":"user","content":"hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let answer: serde_json::Value = answer.json().await.unwrap();
    assert_eq!(
        answer["usage"],
        serde_json::json!({"prompt_tokens":3,"completion_tokens":2,"total_tokens":5})
    );
    assert_eq!(answer["choices"][0]["message"]["content"], "ok");

    let streamed = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"budget-combo",
            "stream":true,
            "messages":[{"role":"user","content":"hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status(), StatusCode::OK);
    let text = streamed.text().await.unwrap();
    assert!(!text.contains("context_budget_"), "{text}");
    assert!(
        text.contains("\"usage\":{\"completion_tokens\":2,\"prompt_tokens\":3,\"total_tokens\":5}")
            || text.contains(
                "\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}"
            ),
        "{text}"
    );
    assert!(text.contains("\"content\":\"ok\""), "{text}");
    assert!(text.ends_with("data: [DONE]\n\n"), "{text}");

    gateway_task.abort();
    upstream_task.abort();
}
