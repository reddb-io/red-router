// Legacy health-ranked account strategies (`getProviderCredentials`): with
// `health`, an account whose attempts fail drops behind the healthy one,
// which the finished attempts of the request log feed; `p2c` and
// `expiry-first` are accepted provider strategies.
#[tokio::test]
async fn the_health_strategy_moves_a_failing_account_behind_a_healthy_one() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("health-strategy.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let control = ControlPlane::new(
        Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap()),
        ADMIN_KEY,
        STORAGE_KEY,
        true,
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (failing_url, failing_hits, failing_task) = combo_retry_provider(
        "health-failing",
        99,
        StatusCode::SERVICE_UNAVAILABLE,
        "never",
    )
    .await;
    let (healthy_url, healthy_hits, healthy_task) =
        combo_retry_provider("health-ok", 0, StatusCode::OK, "healthy").await;
    for (id, upstream, priority) in [
        ("health-failing", &failing_url, 1),
        ("health-ok", &healthy_url, 2),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"health-api",
                    "upstream_url":upstream,
                    "api_key":id,
                    "priority":priority
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let key = "health-client-key-1234567890123456789";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/health-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Health client",
                "api_key":key,
                "scopes":["inference:chat"],
                "allowed_models":["health-api/m"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for strategy in ["p2c", "expiry-first", "health"] {
        assert_eq!(
            client
                .put(format!(
                    "{base}/api/admin/global-settings/provider_strategies"
                ))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({"providers":{"health-api":{"strategy":strategy}}}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{strategy}"
        );
    }
    for _ in 0..6 {
        let response = chat_model(&client, &base, key, "health-api/m").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "healthy");
        // The attempts reach the health store off the response path.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Fill-first would try the failing priority account on every request.
    // Health ranks it behind the healthy one after its first failure; the
    // occasional exploration swap stops once three failures open its breaker.
    assert_eq!(healthy_hits.load(Ordering::SeqCst), 6);
    assert!(failing_hits.load(Ordering::SeqCst) <= 3);

    gateway_task.abort();
    failing_task.abort();
    healthy_task.abort();
}
