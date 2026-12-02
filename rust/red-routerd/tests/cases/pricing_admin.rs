// Ported from the legacy /api/pricing route: operator price overrides are
// edited through the admin API and win over the catalog price in token
// accounting (legacy getPricingForModel precedence).
#[tokio::test]
async fn operator_pricing_overrides_are_edited_and_bill_token_usage() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("pricing-admin.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream, _requests, provider_task) = usage_provider("pricing-secret").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/pricing-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"provider":"openai","upstream_url":upstream,"api_key":"pricing-secret"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "pricing-client-key-1234567890";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/pricing-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Pricing","api_key":key,"scopes":["inference:chat"],"daily_spend_limit_usd":1000}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let pricing = |method: reqwest::Method, path: &str| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
    };
    assert_eq!(
        client
            .get(format!("{base}/api/pricing"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let empty: serde_json::Value = pricing(reqwest::Method::GET, "/api/admin/pricing")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty, serde_json::json!({}));
    let invalid = pricing(reqwest::Method::PATCH, "/api/pricing")
        .json(&serde_json::json!({"openai": {"gpt-3.5-turbo": {"input": -1}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let invalid: serde_json::Value = invalid.json().await.unwrap();
    assert_eq!(
        invalid["error"],
        "openai.gpt-3.5-turbo.input: Invalid price"
    );
    let saved = pricing(reqwest::Method::PATCH, "/api/admin/pricing")
        .json(&serde_json::json!({"openai": {"gpt-3.5-turbo": {"input": 1000, "output": 2000}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let saved: serde_json::Value = saved.json().await.unwrap();
    assert_eq!(
        saved,
        serde_json::json!({"openai": {"gpt-3.5-turbo": {"input": 1000, "output": 2000}}})
    );
    let sourced: serde_json::Value = pricing(reqwest::Method::GET, "/api/pricing?includeSources=1")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sourced["sourceMap"]["openai"]["gpt-3.5-turbo"], "user");
    assert_eq!(
        sourced["pricing"]["openai"]["gpt-3.5-turbo"]["output"],
        2000
    );

    let chat = || {
        let (client, base) = (client.clone(), base.clone());
        async move {
            let response = client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(key)
                .json(&serde_json::json!({"model":"gpt-3.5-turbo","messages":[]}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response.text().await.unwrap();
        }
    };
    let ledger = sqlx::SqlitePool::connect(&url).await.unwrap();
    let amounts = || {
        let ledger = ledger.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT amount_microusd FROM redrouter_usage_ledger WHERE key_id='pricing-client' ORDER BY created_at_unix_ms, event_id",
            )
            .fetch_all(&ledger)
            .await
            .unwrap()
        }
    };
    // 3 prompt tokens at $1000/M and 2 completion tokens at $2000/M.
    chat().await;
    assert_eq!(amounts().await, vec![7_000]);

    let reset: serde_json::Value = pricing(
        reqwest::Method::DELETE,
        "/api/pricing?provider=openai&model=gpt-3.5-turbo",
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(reset, serde_json::json!({}));
    // Back on the catalog price (5 micro-USD per fixture request).
    chat().await;
    assert_eq!(amounts().await.last(), Some(&5));

    gateway_task.abort();
    provider_task.abort();
}
