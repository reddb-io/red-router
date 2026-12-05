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

#[tokio::test]
async fn sqlite_synced_pricing_precedence() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("pricing-sync.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_synced_pricing(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_synced_pricing_precedence() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => exercise_synced_pricing(Backend::Postgres, &url).await,
        Err(_) => {
            let url = std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide disposable RedDB");
            exercise_synced_pricing(Backend::ReddbRemote, &url).await;
        }
    }
}

async fn exercise_synced_pricing(backend: Backend, db_url: &str) {
    use reqwest::Method;
    use serde_json::{json, Value};
    use tokio::sync::Notify;

    let mode = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (state, fetching, resume) = (mode.clone(), entered.clone(), release.clone());
    let app = Router::new()
        .route("/catalog.json", get(|| async {
            Json(json!({
                "providers":{"openai":{"id":"openai","models":{
                    "gpt-3.5-turbo":{"id":"gpt-3.5-turbo","cost":{"input":30,"cache_read":7}}
                }}},
                "models":{"openai/gpt-3.5-turbo":{"id":"openai/gpt-3.5-turbo"}}
            }))
        }))
        .route("/litellm.json", get(move || {
            let (state, fetching, resume) = (state.clone(), fetching.clone(), resume.clone());
            async move {
                match state.load(Ordering::SeqCst) {
                    1 => return Json(json!({"error":"broken feed"})),
                    2 => {
                        fetching.notify_one();
                        resume.notified().await;
                    }
                    _ => {}
                }
                Json(json!({
                    "openai/gpt-3.5-turbo": {
                        "litellm_provider":"openai","input_cost_per_token":0.000010,
                        "output_cost_per_token":0.000020,"cache_read_input_token_cost":0.000002
                    },
                    "openai/dall-e-3": {"litellm_provider":"openai","output_cost_per_image":0.04},
                    "together_ai/meta-llama/shared": {
                        "litellm_provider":"together_ai","input_cost_per_token":0.000001
                    }
                }))
            }
        }))
        .route("/v1/chat/completions", post(|| async {
            Json(json!({"id":"price-fixture","choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2}}))
        }))
        .route("/v1/images/generations", post(|| async {
            Json(json!({"created":1,"data":[{"b64_json":"AAAA"}]}))
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = format!("http://{}", listener.local_addr().unwrap());
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let catalog_url = format!("{fixture}/catalog.json");
    let lite_url = format!("{fixture}/litellm.json");
    let start_replica = || async {
        let db = Arc::new(Database::connect(backend, db_url).await.unwrap());
        let control = ControlPlane::new_with_pricing_sources(
            db,
            ADMIN_KEY,
            STORAGE_KEY,
            true,
            &catalog_url,
            &lite_url,
            Duration::from_millis(50),
        )
        .await
        .unwrap();
        gateway(control).await
    };
    let (leader, leader_task) = start_replica().await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(25))
        .build()
        .unwrap();
    let admin = |base: &str, method, path: &str| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
    };
    let sync = "/api/pricing/sync";
    let pricing = "/api/admin/pricing?includeSources=1";
    let model = "gpt-3.5-turbo";
    let key = "pricing-sync-test-key-1234567890";
    for (path, body) in [
        (
            "/api/admin/providers/price-sync",
            json!({
                "provider":"openai","upstream_url":format!("{fixture}/v1/chat/completions"),"api_key":"price-upstream"
            }),
        ),
        (
            "/api/admin/client-keys/price-sync",
            json!({
                "label":"Pricing","api_key":key,"scopes":["inference:chat","inference:images"],
                "daily_spend_limit_usd":1
            }),
        ),
    ] {
        assert_eq!(
            admin(&leader, Method::PUT, path)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let (follower, follower_task) = start_replica().await;

    let chat = |base: &str| {
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(key)
            .json(&json!({"model":model,"messages":[]}))
    };
    let chat_amounts = || async {
        let report = admin(&follower, Method::GET, "/api/admin/usage?key_id=price-sync")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let mut amounts: Vec<i64> = report["usage"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["model"] == model)
            .map(|event| event["amount_microusd"].as_i64().unwrap())
            .collect();
        amounts.sort_unstable();
        amounts
    };
    chat(&follower)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(chat_amounts().await, [5]);
    assert_eq!(
        client
            .get(format!("{leader}{sync}"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let dry: Value = admin(&leader, Method::POST, sync)
        .json(&json!({"dryRun":true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dry["data"]["together"]["meta-llama/shared"]["input"], 1.0);
    assert!(dry["data"].get("openrouter").is_none());
    let before: Value = admin(&follower, Method::GET, sync)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(before["lastSync"].is_null());

    let published: Value = admin(&leader, Method::POST, sync)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(published["modelCount"], 3);
    let saved: Value = admin(&follower, Method::GET, sync)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["lastSyncModelCount"], 3);
    assert!(saved["lastSync"].is_string());
    chat(&follower)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(chat_amounts().await, [5, 70]);

    let image = client
        .post(format!("{follower}/v1/images/generations"))
        .bearer_auth(key)
        .json(&json!({"model":"openai/dall-e-3","prompt":"a fox","n":1}))
        .send()
        .await
        .unwrap();
    let status = image.status();
    assert_eq!(status, StatusCode::OK, "{}", image.text().await.unwrap());
    let report: Value = admin(&leader, Method::GET, "/api/admin/usage?key_id=price-sync")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let image = report["usage"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["model"] == "dall-e-3")
        .unwrap();
    assert_eq!(image["pricing_snapshot"]["source"], "litellm");
    assert_eq!(image["amount_microusd"], 40_000);

    admin(&leader, Method::POST, "/api/admin/model-catalog/refresh")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    // The follower polls the shared catalog revision.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let body: Value = admin(&follower, Method::GET, pricing)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            if body["sourceMap"]["openai"][model] == "modelsDev" {
                assert_eq!(
                    body["pricing"]["openai"][model],
                    json!({"input":30.0,"output":20.0,"cached":7.0})
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("follower did not pick up the models.dev price");
    chat(&follower)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(chat_amounts().await, [5, 70, 130]);

    admin(&leader, Method::PATCH, "/api/admin/pricing")
        .json(&json!({"openai":{"gpt-3.5-turbo":{"output":99}}}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let effective: Value = admin(&follower, Method::GET, pricing)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(effective["sourceMap"]["openai"][model], "user");
    assert_eq!(
        effective["pricing"]["openai"][model],
        json!({"input":30.0,"output":99,"cached":7.0})
    );
    chat(&follower)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(chat_amounts().await, [5, 70, 130, 288]);

    let reset: Value = admin(
        &leader,
        Method::DELETE,
        "/api/pricing?provider=openai&model=gpt-3.5-turbo",
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(reset["openai"][model]["output"], 20.0);

    mode.store(1, Ordering::SeqCst);
    assert_eq!(
        admin(&leader, Method::POST, sync)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_GATEWAY
    );
    let (restored, restored_task) = start_replica().await;
    let persisted: Value = admin(&restored, Method::GET, sync)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(persisted, saved);
    let restored_price: Value = admin(&restored, Method::GET, pricing)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored_price["pricing"]["openai"][model]["output"], 20.0);

    // A stale fetch cannot republish the feed after another replica clears it.
    mode.store(2, Ordering::SeqCst);
    let stale = tokio::spawn(admin(&leader, Method::POST, sync).json(&json!({})).send());
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    admin(&follower, Method::DELETE, sync)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    release.notify_one();
    assert_eq!(stale.await.unwrap().unwrap().status(), StatusCode::CONFLICT);
    let cleared: Value = admin(&restored, Method::GET, pricing)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        cleared["pricing"]["openai"][model],
        json!({"input":30.0,"cached":7.0})
    );
    assert!(cleared["pricing"].get("together").is_none());
    for task in [fixture_task, leader_task, follower_task, restored_task] {
        task.abort();
    }
}
