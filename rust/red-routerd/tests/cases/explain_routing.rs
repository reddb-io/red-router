// Legacy `GET /v1/explain/routing`: every upstream success leaves a routing
// event (strategy, latency, time to first chunk for a stream, outcome,
// status, connection) and feeds the provider/model quality tracker; a failed
// attempt the combo moved past does not. Anonymous callers are refused.
#[tokio::test]
async fn upstream_successes_are_explained_with_their_quality() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("explain-routing.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let model = "explain-routing-model";
    let app = Router::new()
        .route(
            "/bad/v1/chat/completions",
            post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "overloaded") }),
        )
        .route(
            "/good/v1/chat/completions",
            post(|Json(body): Json<serde_json::Value>| async move {
                if body["stream"] == true {
                    let first = "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"explain-routing-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n";
                    let last = "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"explain-routing-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    let chunks = futures_util::stream::unfold(0_u8, move |step| async move {
                        match step {
                            0 => Some((Ok::<_, std::io::Error>(first), 1)),
                            1 => {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                Some((Ok(last), 2))
                            }
                            _ => None,
                        }
                    });
                    return axum::response::Response::builder()
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(axum::body::Body::from_stream(chunks))
                        .unwrap();
                }
                axum::response::IntoResponse::into_response(Json(serde_json::json!({
                    "id":"chatcmpl-explain","object":"chat.completion","created":1,"model":"explain-routing-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"explained"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}
                })))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for id in ["explain-bad", "explain-good"] {
        let path = id.trim_start_matches("explain-");
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"openai-compatible",
                    "upstream_url":format!("http://{address}/{path}/v1/chat/completions"),
                    "api_key":format!("{id}-secret")
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    assert_eq!(
        client
            .put(format!("{base}/api/admin/combos/explained-combo"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "strategy":"priority","fallback":true,
                "targets":[
                    {"provider_id":"explain-bad","model":model},
                    {"provider_id":"explain-good","model":model}
                ]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let issued: serde_json::Value = client
        .post(format!("{base}/api/admin/client-keys"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "label":"Explained client","scopes":["inference:chat"],
            "allowed_models":["explained-combo", model],
            "allowed_provider_ids":["explain-bad","explain-good"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();

    let response = chat_model(&client, &base, &key, "explained-combo").await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(&key)
        .json(&serde_json::json!({
            "model":"explained-combo","stream":true,
            "messages":[{"role":"user","content":"hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.unwrap().contains("[DONE]"));

    let response = client
        .get(format!("{base}/v1/explain/routing"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["error"]["message"], "Authentication required");

    // The stream's event is written when its body ends; poll briefly.
    let mut explained = serde_json::Value::Null;
    for _ in 0..50 {
        let response = client
            .get(format!("{base}/api/v1/explain/routing?limit=500"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        explained = response.json().await.unwrap();
        let ours = explained["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["model"] == model)
            .count();
        if ours >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(explained["object"], "routing_explain");
    assert_eq!(explained["sinks"], serde_json::json!(["memory", "quality"]));
    assert_eq!(explained["otelEnabled"], false);
    let events: Vec<&serde_json::Value> = explained["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["model"] == model)
        .collect();
    // Newest first: the stream, then the plain answer; the 503 left none.
    assert_eq!(events.len(), 2, "{explained}");
    for event in &events {
        assert_eq!(event["outcome"], "success");
        assert_eq!(event["status"], 200);
        assert_eq!(event["strategy"], "priority");
        assert!(event["connectionId"].as_str().is_some());
        assert!(event["latencyMs"].as_f64().unwrap() >= 0.0);
        assert!(event["inputTokens"].is_null());
    }
    assert!(events[0]["ttftMs"].as_f64().is_some(), "{}", events[0]);
    assert!(events[1]["ttftMs"].is_null());
    let quality = explained["quality"]
        .as_array()
        .unwrap()
        .iter()
        .find(|quality| quality["model"] == model)
        .unwrap();
    assert_eq!(quality["samples"], 2);
    assert_eq!(quality["successEwma"], 1.0);
    assert_eq!(quality["classification"], "warming");
    assert!(quality["semantic"].is_null());

    // A tenant-free admin credential may read it as well.
    let response = client
        .get(format!("{base}/v1/explain/routing?limit=1"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let limited: serde_json::Value = response.json().await.unwrap();
    assert_eq!(limited["events"].as_array().unwrap().len(), 1);
    assert_eq!(limited["quality"].as_array().unwrap().len(), 1);
    gateway_task.abort();
    upstream_task.abort();
}
