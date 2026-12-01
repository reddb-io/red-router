#[tokio::test]
async fn client_key_daily_and_weekly_spend_windows_refuse_like_the_legacy_router() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("spend-windows.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream, requests, provider_task) = usage_provider("spend-secret").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let now_ms = || {
        i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap()
    };
    const DAY_MS: i64 = 86_400_000;

    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/spend-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openai",
                "upstream_url":upstream,
                "api_key":"spend-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let save = |id: &'static str, body: serde_json::Value| {
        let (client, base) = (client.clone(), base.clone());
        async move {
            let response = client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            (status, response.json::<serde_json::Value>().await.unwrap())
        }
    };
    let daily_key = "spend-daily-key-1234567890";
    let (status, _) = save(
        "spend-daily",
        serde_json::json!({"label":"Daily","api_key":daily_key,"daily_spend_limit_usd":-1.0}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Each fixture request costs 5 micro-USD; the day allows exactly one.
    let (status, saved) = save(
        "spend-daily",
        serde_json::json!({
            "label":"Daily",
            "api_key":daily_key,
            "scopes":["inference:chat"],
            "daily_spend_limit_usd":0.000005
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["client_key"]["daily_spend_limit_usd"], 0.000005);
    assert!(saved["client_key"].get("weekly_spend_limit_usd").is_none());

    let chat = |key: &'static str, anthropic: bool| {
        let (client, base) = (client.clone(), base.clone());
        async move {
            let mut request = client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(key)
                .json(&serde_json::json!({"model":"gpt-3.5-turbo","messages":[]}));
            if anthropic {
                request = request.header("anthropic-version", "2023-06-01");
            }
            request.send().await.unwrap()
        }
    };
    // An admitted request settles its usage before the next one is checked.
    let admitted = |key: &'static str| async move {
        let response = chat(key, false).await;
        let status = response.status();
        response.text().await.unwrap();
        status
    };
    assert_eq!(admitted(daily_key).await, StatusCode::OK);
    let refused = chat(daily_key, false).await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.headers().contains_key(header::RETRY_AFTER));
    let body: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(body["error"]["code"], "usage_limit_exceeded");
    assert_eq!(body["error"]["type"], "rate_limit_error");
    assert!(body["error"]["retry_after"]
        .as_u64()
        .is_some_and(|s| s >= 1));
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("This API key reached its daily usage quota (100%). Resets in "));
    // An Anthropic client gets a 400 carrying the same reset fields.
    let refused = chat(daily_key, true).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "invalid_request_error");
    assert!(body["error"]["reset_at"].as_str().is_some());
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // Weekly: an unpriced request two days ago fails the window closed.
    let weekly_key = "spend-weekly-key-1234567890";
    let (status, _) = save(
        "spend-weekly",
        serde_json::json!({
            "label":"Weekly",
            "api_key":weekly_key,
            "scopes":["inference:chat"],
            "weekly_spend_limit_usd":100
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ledger = sqlx::SqlitePool::connect(&url).await.unwrap();
    sqlx::query("INSERT INTO redrouter_usage_ledger (event_id,key_id,key_name,tenant_id,provider,model,tokens_input,tokens_output,tokens_cache_read,tokens_cache_creation,tokens_reasoning,amount_microusd,pricing_known,pricing_snapshot,created_at_unix_ms) VALUES ('unpriced','spend-weekly','Weekly','red','openai','auto',1,1,0,0,0,0,0,NULL,$1)")
        .bind(now_ms() - 2 * DAY_MS)
        .execute(&ledger)
        .await
        .unwrap();
    // Without a weekly quota reset the window is the rolling last seven
    // days, with no reset timing.
    let refused = chat(weekly_key, false).await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(!refused.headers().contains_key(header::RETRY_AFTER));
    let body: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(
        body["error"]["message"],
        "This API key reached its weekly usage quota (0%). Resets in unknown. Choose another allowed model after reset."
    );
    assert!(body["error"].get("retry_after").is_none());
    // A connection's weekly reset tomorrow anchors the week at six days ago.
    let reset = now_ms() + DAY_MS;
    assert_eq!(
        set_provider_quota(
            &client,
            &base,
            "spend-account",
            serde_json::json!({"weekly":{"remaining_percent":50.0,"reset_at_unix_ms":reset}}),
        )
        .await,
        StatusCode::OK
    );
    let refused = chat(weekly_key, false).await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: serde_json::Value = refused.json().await.unwrap();
    assert!(body["error"]["retry_after"]
        .as_u64()
        .is_some_and(|s| s > 80_000));
    // The same unpriced request six and a half days ago is inside the
    // rolling week but before the anchored one, so it no longer counts.
    sqlx::query(
        "UPDATE redrouter_usage_ledger SET created_at_unix_ms=$1 WHERE event_id='unpriced'",
    )
    .bind(now_ms() - 6 * DAY_MS - DAY_MS / 2)
    .execute(&ledger)
    .await
    .unwrap();
    assert_eq!(admitted(weekly_key).await, StatusCode::OK);
    assert_eq!(requests.load(Ordering::SeqCst), 2);

    // Clearing the limit lifts the refusal.
    let (status, saved) = save(
        "spend-daily",
        serde_json::json!({"label":"Daily","api_key":daily_key,"scopes":["inference:chat"],"daily_spend_limit_usd":0}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(saved["client_key"].get("daily_spend_limit_usd").is_none());
    assert_eq!(admitted(daily_key).await, StatusCode::OK);

    ledger.close().await;
    gateway_task.abort();
    provider_task.abort();
}
