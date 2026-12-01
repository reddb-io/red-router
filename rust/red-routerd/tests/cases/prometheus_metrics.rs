// Legacy opt-in Prometheus scrape endpoint (`GET /api/metrics`): off it is a
// 404; on it takes the minted scrape token or an admin credential and
// reports the request log, its usage and the provider accounts.
#[tokio::test]
async fn the_prometheus_endpoint_reports_logged_attempts_behind_its_token() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("prometheus.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let app = Router::new()
        .route(
            "/bad/v1/chat/completions",
            post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "overloaded") }),
        )
        .route(
            "/good/v1/chat/completions",
            post(|| async {
                Json(serde_json::json!({
                    "id":"chatcmpl-metrics","object":"chat.completion","created":1,"model":"metrics-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"measured"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}
                }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let scrape = |token: Option<&str>| {
        let request = client.get(format!("{base}/api/metrics"));
        match token {
            Some(token) => request.bearer_auth(token).send(),
            None => request.send(),
        }
    };

    // Off by default: indistinguishable from a missing route.
    assert_eq!(
        scrape(Some(ADMIN_KEY)).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    for (id, path) in [("metrics-bad", "bad"), ("metrics-good", "good")] {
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
            .put(format!("{base}/api/admin/combos/metrics-combo"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "strategy":"priority","fallback":true,
                "targets":[
                    {"provider_id":"metrics-bad","model":"metrics-model"},
                    {"provider_id":"metrics-good","model":"metrics-model"}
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
            "label":"Metrics client","scopes":["inference:chat"],
            "allowed_models":["metrics-combo","metrics-model"],
            "allowed_provider_ids":["metrics-bad","metrics-good"],
            "max_tokens_per_day":1000,"reservation_tokens":10
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();
    let response = chat_model(&client, &base, &key, "metrics-combo").await;
    assert_eq!(response.status(), StatusCode::OK);
    // The attempts are logged off the response path.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let page: serde_json::Value = client
                .get(format!("{base}/api/admin/request-log"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let requests = page["requests"].as_array().unwrap();
            if requests.len() == 2 && requests.iter().any(|row| !row["usage"].is_null()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("two logged attempts");

    let settings = client
        .put(format!("{base}/api/admin/prometheus"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"enabled":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(settings.status(), StatusCode::OK);
    assert_eq!(
        settings.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"enabled":true,"hasToken":false})
    );
    // On: an admin credential or the scrape token, nothing else.
    assert_eq!(
        scrape(None).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        scrape(Some("rrm_not-the-token")).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let response = scrape(Some(ADMIN_KEY)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; version=0.0.4; charset=utf-8"
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let text = response.text().await.unwrap();
    for line in [
        "redrouter_requests_total{provider=\"openai-compatible\",model=\"metrics-model\",status_class=\"2xx\"} 1",
        "redrouter_requests_total{provider=\"openai-compatible\",model=\"metrics-model\",status_class=\"5xx\"} 1",
        "redrouter_tokens_total{provider=\"openai-compatible\",model=\"metrics-model\",direction=\"input\"} 3",
        "redrouter_tokens_total{provider=\"openai-compatible\",model=\"metrics-model\",direction=\"output\"} 2",
        "redrouter_request_duration_seconds_count{provider=\"openai-compatible\",model=\"metrics-model\"} 2",
        "redrouter_connections{provider=\"openai-compatible\",status=\"active\"} 2",
        "# TYPE redrouter_circuit_breaker_state gauge",
        "# TYPE redrouter_uptime_seconds gauge",
    ] {
        assert!(text.contains(line), "missing {line} in\n{text}");
    }

    // The token is shown once, then only its presence.
    assert_eq!(
        client
            .post(format!("{base}/api/metrics/token"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let minted: serde_json::Value = client
        .post(format!("{base}/api/metrics/token"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(minted["hasToken"], true);
    let token = minted["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("rrm_"));
    let state: serde_json::Value = client
        .get(format!("{base}/api/metrics/token"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state, serde_json::json!({"hasToken":true}));
    assert_eq!(
        scrape(Some(token.as_str())).await.unwrap().status(),
        StatusCode::OK
    );
    let revoked = client
        .delete(format!("{base}/api/metrics/token"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::OK);
    assert_eq!(
        scrape(Some(token.as_str())).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    gateway_task.abort();
    upstream_task.abort();
}
