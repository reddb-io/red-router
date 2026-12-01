// Ported from the legacy passthrough tail processor
// (open-sse/utils/passthroughTailProcessor.ts over projectStreamFailureEvent),
// the native Gemini route (src/app/api/v1beta/models/[...path]/route.ts, which
// hands the chat handler's error response back unchanged) and the rerank
// handler (open-sse/handlers/rerank.ts): a failure event after the first byte
// of a passthrough stream is projected and ends the stream, a failed native
// Gemini call answers the sanitized public envelope, and a failed rerank the
// public error body with the provider's sanitized message.
#[tokio::test]
async fn stream_native_and_rerank_failures_reach_clients_in_the_legacy_shapes() {
    const SECRET: &str = "sk-abcdefghijklmnop";
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("stream-failures.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(|| async {
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    format!(
                        "data: {{\"id\":\"c1\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"partial\"}}}}]}}\n\n\
                         data: {{\"error\":{{\"message\":\"Invalid key {SECRET} at /srv/omniroute/src/x.ts:4:2\",\"type\":\"invalid_request_error\",\"code\":\"invalid_api_key\"}}}}\n\n\
                         data: {{\"id\":\"c1\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"after\"}}}}]}}\n\n\
                         data: [DONE]\n\n"
                    ),
                )
            }),
        )
        .route(
            "/v1beta/models/{model_action}",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    [(header::CONTENT_TYPE, "application/json")],
                    format!(
                        r#"{{"error":{{"code":400,"message":"API key {SECRET} not valid","status":"INVALID_ARGUMENT"}}}}"#
                    ),
                )
            }),
        )
        .route(
            "/v2/rerank",
            post(|| async {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    [(header::CONTENT_TYPE, "application/json")],
                    format!(r#"{{"message":"invalid request for key {SECRET}"}}"#),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider, path) in [
        ("stream-openai", "openai-compatible", "/v1/chat/completions"),
        ("failing-gemini", "google", "/v1beta/models"),
        ("failing-rerank", "cohere", "/v2/rerank"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":format!("http://{address}{path}"),
                    "api_key":"failure-provider-secret"
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    for (combo, protocol, provider_id, model) in [
        ("stream-chat", "openai", "stream-openai", "stream-model"),
        (
            "gemini-failure",
            "gemini",
            "failing-gemini",
            "gemini-2.5-flash",
        ),
        (
            "rerank-failure",
            "cohere-rerank",
            "failing-rerank",
            "rerank-v3.5",
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/combos/{combo}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "protocol":protocol,
                "strategy":"priority",
                "targets":[{"provider_id":provider_id,"model":model}]
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/failure-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Failures",
                "api_key":RUST_CLIENT_KEY,
                "enabled":true,
                "scopes":["inference:chat","inference:rerank"],
                "allowed_endpoints":["chat","rerank"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // A failure event after the first byte is projected and ends the stream.
    let streamed = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"stream-chat",
            "messages":[{"role":"user","content":"hi"}],
            "stream":true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status(), StatusCode::OK);
    let streamed = streamed.text().await.unwrap();
    assert!(streamed.contains("partial"), "{streamed}");
    assert!(!streamed.contains(SECRET), "{streamed}");
    assert!(!streamed.contains("/srv/omniroute"), "{streamed}");
    assert!(!streamed.contains("after"), "{streamed}");
    assert!(!streamed.contains("[DONE]"), "{streamed}");
    let failure = streamed
        .split("\n\n")
        .find(|frame| frame.contains("\"error\""))
        .unwrap();
    let failure: serde_json::Value =
        serde_json::from_str(failure.trim().strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!(failure["error"]["code"], "invalid_api_key");

    // The native Gemini route answers the sanitized public envelope.
    let gemini = client
        .post(format!(
            "{base}/v1beta/models/gemini-failure:generateContent"
        ))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(gemini.status(), StatusCode::BAD_REQUEST);
    let gemini: serde_json::Value = gemini.json().await.unwrap();
    let text = gemini.to_string();
    assert!(!text.contains(SECRET), "{text}");
    assert!(gemini["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("[400]:"));

    // A failed rerank answers the public error body with the provider message.
    let rerank = client
        .post(format!("{base}/v1/rerank"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"rerank-failure",
            "query":"needle",
            "documents":["first","second"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rerank.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let rerank: serde_json::Value = rerank.json().await.unwrap();
    let text = rerank.to_string();
    assert!(!text.contains(SECRET), "{text}");
    assert!(rerank["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("invalid request for key"));

    gateway_task.abort();
    upstream_task.abort();
}
