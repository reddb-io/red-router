// Ported from the legacy /v1/responses/compact route (handleResponsesPost with
// compact = true), the compact branches of CodexExecutor (buildUrl,
// buildHeaders, transformRequest; tests/unit/codex-compact-strip-include-6805.test.ts)
// and peekCodexSseTransientError (tests/unit/codex-sse-capacity-fallback.test.ts):
// a Codex account compacts through /responses/compact as JSON, and a capacity
// rejection inside a 200 Codex stream answers 503 instead of a broken success.
#[tokio::test]
async fn codex_compaction_and_in_stream_capacity_errors_follow_the_legacy_executor() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("codex-compact.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let app = Router::new()
        .route(
            "/responses/compact",
            post(|headers: HeaderMap, body: Bytes| async move {
                assert_eq!(headers[header::ACCEPT], "application/json");
                assert_eq!(headers.get_all(header::ACCEPT).iter().count(), 1);
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                for key in ["stream", "stream_options", "include", "store"] {
                    assert!(body.get(key).is_none(), "{key}: {body}");
                }
                assert_eq!(body["input"][0]["content"][0]["text"], "long history");
                Json(serde_json::json!({
                    "id":"cmp_1",
                    "object":"response.compaction",
                    "output":[{"type":"compaction","encrypted_content":"opaque"}]
                }))
            }),
        )
        .route(
            "/responses",
            post(|| async {
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    "event: error\ndata: {\"error\":{\"message\":\"Selected model is at capacity. Please try a different model.\"}}\n\n",
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let token_endpoint = Url::parse(&format!("http://{address}/token")).unwrap();
    let control = ControlPlane::new_with_oauth_refresh_endpoints(
        database,
        ADMIN_KEY,
        STORAGE_KEY,
        false,
        token_endpoint.clone(),
        token_endpoint,
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3_600;
    let id_token = unverified_jwt(serde_json::json!({
        "email":"codex-compact@example.com",
        "sub":"codex-compact-user",
        "exp":expiry,
        "https://api.openai.com/auth":{
            "chatgpt_account_id":"ws-compact",
            "chatgpt_user_id":"codex-compact-user"
        }
    }));
    let access_token = unverified_jwt(serde_json::json!({"exp":expiry}));
    let imported = client
        .post(format!("{base}/api/providers/codex-auth/import"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "source":{"kind":"json","json":{
                "auth_mode":"chatgpt",
                "tokens":{
                    "id_token":id_token,
                    "access_token":access_token,
                    "refresh_token":"codex-compact-refresh"
                }
            }}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(imported.status(), StatusCode::OK);
    let imported: serde_json::Value = imported.json().await.unwrap();
    let provider_id = imported["connection"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/codex-compact-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Codex compact", "api_key":RUST_CLIENT_KEY, "enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let combo = client
        .put(format!("{base}/api/admin/combos/codex-compact-combo"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "protocol":"openai-responses",
            "strategy":"priority",
            "targets":[{"provider_id":provider_id,"model":"gpt-5.5"}]
        }))
        .send()
        .await
        .unwrap();
    let status = combo.status();
    let body = combo.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");

    // Compaction: JSON to /responses/compact, answered as is.
    let compacted = client
        .post(format!("{base}/v1/responses/compact"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"codex-compact-combo",
            "input":"long history",
            "stream":true,
            "include":["reasoning.encrypted_content"]
        }))
        .send()
        .await
        .unwrap();
    let status = compacted.status();
    let body = compacted.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let compacted: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(compacted["id"], "cmp_1");
    assert_eq!(compacted["object"], "response.compaction");

    // A capacity rejection inside the 200 stream is a 503, not a success.
    let streamed = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"codex-compact-combo",
            "input":"hello",
            "stream":true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status(), StatusCode::SERVICE_UNAVAILABLE);
    let streamed: serde_json::Value = streamed.json().await.unwrap();
    assert!(streamed["error"]["message"]
        .as_str()
        .unwrap()
        .to_lowercase()
        .contains("at capacity"));

    gateway_task.abort();
    upstream_task.abort();
}
