// Legacy combo step behavior (`executeTargetAttempt`, `getProviderCredentials`):
// a priority combo step that fails transiently runs again after
// `retryDelayMs` (up to `maxRetries`) before the combo falls back, and the
// accounts of a provider-pool step follow the provider's account strategy.
async fn combo_retry_provider(
    key: &'static str,
    failures: usize,
    status: StatusCode,
    label: &'static str,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap| {
            let counter = counter.clone();
            async move {
                assert_eq!(
                    headers["authorization"].to_str().unwrap(),
                    format!("Bearer {key}")
                );
                if counter.fetch_add(1, Ordering::SeqCst) < failures {
                    (status, "upstream failure").into_response()
                } else {
                    label.into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/v1/chat/completions"), hits, task)
}

#[tokio::test]
async fn priority_combo_steps_retry_transient_failures_once_before_falling_back() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("combo-retry.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (flaky_url, flaky_hits, flaky_task) = combo_retry_provider(
        "flaky-secret",
        1,
        StatusCode::SERVICE_UNAVAILABLE,
        "flaky-ok",
    )
    .await;
    let (plain_url, plain_hits, plain_task) = combo_retry_provider(
        "plain-secret",
        1,
        StatusCode::SERVICE_UNAVAILABLE,
        "plain-ok",
    )
    .await;
    let (refusing_url, refusing_hits, refusing_task) =
        combo_retry_provider("refusing-secret", 9, StatusCode::BAD_REQUEST, "never").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, upstream_url, api_key) in [
        ("flaky", flaky_url, "flaky-secret"),
        ("plain", plain_url, "plain-secret"),
        ("refusing", refusing_url, "refusing-secret"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"openai-compatible",
                    "upstream_url":upstream_url,
                    "api_key":api_key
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
            .put(format!("{base}/api/admin/client-keys/retry-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Retry", "api_key":RUST_CLIENT_KEY, "enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let put_combo = |id: &str, body: serde_json::Value| {
        client
            .put(format!("{base}/api/admin/combos/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    // The retry belongs to the priority strategy and has the legacy bounds.
    for invalid in [
        serde_json::json!({"strategy":"round-robin","retry":{"maxRetries":1,"retryDelayMs":10},
            "targets":[{"provider_id":"flaky","model":"m"}]}),
        serde_json::json!({"strategy":"priority","retry":{"maxRetries":11,"retryDelayMs":10},
            "targets":[{"provider_id":"flaky","model":"m"}]}),
        serde_json::json!({"strategy":"priority","retry":{"maxRetries":1,"retryDelayMs":60001},
            "targets":[{"provider_id":"flaky","model":"m"}]}),
    ] {
        assert_eq!(
            put_combo("retry-invalid", invalid).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    for (id, provider, retry) in [
        (
            "retry-flaky",
            "flaky",
            Some(serde_json::json!({"maxRetries":1,"retryDelayMs":10})),
        ),
        ("retry-plain", "plain", None),
        (
            "retry-refusing",
            "refusing",
            Some(serde_json::json!({"maxRetries":1,"retryDelayMs":10})),
        ),
    ] {
        let mut body = serde_json::json!({"strategy":"priority","targets":[{"provider_id":provider,"model":"m"}]});
        if let Some(retry) = retry {
            body["retry"] = retry;
        }
        let response = put_combo(id, body).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let view = response.json::<serde_json::Value>().await.unwrap();
        assert_eq!(view["combo"].get("retry").is_some(), id != "retry-plain");
    }

    // A transient 503 is retried once on the same step, which then answers.
    let response = chat_model(&client, &base, RUST_CLIENT_KEY, "retry-flaky").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "flaky-ok");
    assert_eq!(flaky_hits.load(Ordering::SeqCst), 2);
    // Without the retry configuration the native combo answers the failure.
    let response = chat_model(&client, &base, RUST_CLIENT_KEY, "retry-plain").await;
    assert!(!response.status().is_success());
    assert_eq!(plain_hits.load(Ordering::SeqCst), 1);
    // A 400 is not transient: no retry.
    let response = chat_model(&client, &base, RUST_CLIENT_KEY, "retry-refusing").await;
    assert!(!response.status().is_success());
    assert_eq!(refusing_hits.load(Ordering::SeqCst), 1);

    gateway_task.abort();
    flaky_task.abort();
    plain_task.abort();
    refusing_task.abort();
}

#[tokio::test]
async fn provider_pool_steps_follow_the_provider_account_strategy() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("combo-pool-rotation.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (first_url, first_hits, first_task) =
        combo_retry_provider("pool-rr-first", 0, StatusCode::OK, "first").await;
    let (second_url, second_hits, second_task) =
        combo_retry_provider("pool-rr-second", 0, StatusCode::OK, "second").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, upstream_url, api_key, priority) in [
        ("pool-rr-first", first_url, "pool-rr-first", 1),
        ("pool-rr-second", second_url, "pool-rr-second", 2),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"pool-rr-api",
                    "upstream_url":upstream_url,
                    "api_key":api_key,
                    "priority":priority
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
            .put(format!("{base}/api/admin/client-keys/pool-rr-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Pool rotation", "api_key":RUST_CLIENT_KEY, "enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/combos/pool-rr-combo"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[{"kind":"provider-pool","provider_id":"pool-rr-api","model":"m"}]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    // Fill-first by default: the priority account answers every request.
    for _ in 0..2 {
        assert_eq!(combo_pool_pick(&client, &base).await, "first");
    }
    assert_eq!(
        (
            first_hits.load(Ordering::SeqCst),
            second_hits.load(Ordering::SeqCst)
        ),
        (2, 0)
    );
    // Sticky round-robin with a limit of two, as on a direct provider pool.
    assert_eq!(
        client
            .put(format!(
                "{base}/api/admin/global-settings/provider_strategies"
            ))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "providers":{"pool-rr-api":{"strategy":"round-robin","sticky_round_robin_limit":2}}
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let mut picks = Vec::new();
    for _ in 0..6 {
        picks.push(combo_pool_pick(&client, &base).await);
    }
    assert_eq!(
        picks,
        ["first", "first", "second", "second", "first", "first"]
    );

    gateway_task.abort();
    first_task.abort();
    second_task.abort();
}

/// The account that answered a request to the pool rotation combo.
async fn combo_pool_pick(client: &reqwest::Client, base: &str) -> String {
    let response = chat_model(client, base, RUST_CLIENT_KEY, "pool-rr-combo").await;
    assert_eq!(response.status(), StatusCode::OK);
    response.text().await.unwrap()
}
