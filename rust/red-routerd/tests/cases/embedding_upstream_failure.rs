// Ported from the legacy embeddings failure path (open-sse/handlers/embeddings.ts
// handleUpstreamFailure, then toJsonErrorPayload in src/lib/embeddings/service.ts):
// a failed embedding keeps the upstream status and Retry-After and answers the
// error body normalized to an {error} payload instead of the raw provider body.
#[tokio::test]
async fn embedding_failures_answer_the_normalized_error_payload() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("embedding-failure.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let app = Router::new().route(
        "/v1/embeddings",
        post(|Json(body): Json<serde_json::Value>| async move {
            match body["input"].as_str() {
                Some("plain") => (
                    StatusCode::BAD_REQUEST,
                    [
                        (header::CONTENT_TYPE, "text/plain"),
                        (header::RETRY_AFTER, "7"),
                    ],
                    "  upstream exploded  ".to_owned(),
                )
                    .into_response(),
                _ => (
                    StatusCode::BAD_REQUEST,
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"errors":[{"message":"cloudflare says no"}],"success":false}"#.to_owned(),
                )
                    .into_response(),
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
            .put(format!("{base}/api/admin/providers/failing-embeddings"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openai",
                "upstream_url":format!("http://{address}/v1/embeddings"),
                "api_key":"failing-embedding-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/combos/failing-embedding"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "protocol":"openai-embeddings",
                "strategy":"priority",
                "targets":[{"provider_id":"failing-embeddings","model":"text-embedding-3-small"}]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!(
                "{base}/api/admin/client-keys/embedding-failure-client"
            ))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Embedding failure",
                "api_key":RUST_CLIENT_KEY,
                "enabled":true,
                "scopes":["inference:embeddings"],
                "allowed_endpoints":["embeddings"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let embed = |input: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            client
                .post(format!("{base}/v1/embeddings"))
                .bearer_auth(RUST_CLIENT_KEY)
                .json(&serde_json::json!({"model":"failing-embedding","input":input}))
                .send()
                .await
                .unwrap()
        }
    };

    let plain = embed("plain").await;
    assert_eq!(plain.status(), StatusCode::BAD_REQUEST);
    assert_eq!(plain.headers()[header::RETRY_AFTER], "7");
    assert!(plain.headers()[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("application/json"));
    assert_eq!(
        plain.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error":{
            "message":"upstream exploded",
            "type":"upstream_error",
            "code":"upstream_error"
        }})
    );

    let structured = embed("structured").await;
    assert_eq!(structured.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        structured.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error":{
            "message":"cloudflare says no",
            "type":"upstream_error",
            "code":"upstream_error",
            "details":{"errors":[{"message":"cloudflare says no"}],"success":false}
        }})
    );

    gateway_task.abort();
    upstream_task.abort();
}
