// Catalog settings, dispatch and measurement across two independent routers.
#[tokio::test]
async fn cc_discovery_overrides_and_counters_survive_replicas() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("cc-discovery.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_cc_discovery(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_dashboard_cc_discovery() {
    let (backend, url) = disposable_dashboard_backend();
    exercise_cc_discovery(backend, &url).await;
}

async fn exercise_cc_discovery(backend: Backend, url: &str) {
    use serde_json::{json, Value};
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let make_gateway = |db: Arc<Database>| async move {
        gateway(
            ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, true)
                .await
                .unwrap(),
        )
        .await
    };
    let (base, first) = make_gateway(database).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin = |path: &str| {
        client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
    };
    let key = "cc-discovery-catalog-reader-0123456789";
    let (upstream, bodies, provider) = captured_provider("cc-secret", "ok").await;
    let apply = |body: Value| {
        client
            .put(format!("{base}/api/providers/combo/cc-alias"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
    };
    let get = |address: &str, path: &str| {
        client
            .get(format!("{address}/api/{path}"))
            .bearer_auth(ADMIN_KEY)
    };
    let metrics = |address: &str| get(address, "settings/cc-discovery-metrics");
    let overrides = |address: &str| get(address, "providers/combo/cc-alias");
    for path in ["providers/combo/cc-alias", "settings/cc-discovery-metrics"] {
        assert_eq!(
            client
                .get(format!("{base}/api/{path}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    for (path, body) in [
        (
            "providers/cc-alias-account",
            json!({"provider":"openai-compatible","upstream_url":upstream,"api_key":"cc-secret"}),
        ),
        (
            "combos/cc-visible",
            json!({"strategy":"priority","fallback":true,"targets":[{"provider_id":"cc-alias-account","model":"cc-upstream"}]}),
        ),
        (
            "combos/cc-hidden",
            json!({"strategy":"priority","fallback":true,"targets":[{"provider_id":"cc-alias-account","model":"cc-other"}]}),
        ),
        (
            "client-keys/cc-discovery-caller",
            json!({"label":"cc-discovery-caller","api_key":key,"scopes":["inference:chat"],"allowed_models":["*"],"allowed_provider_ids":["cc-alias-account"]}),
        ),
    ] {
        let response = admin(path).json(&body).send().await.unwrap();
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {}",
            response.text().await.unwrap()
        );
    }
    let before = metrics(&base)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/providers/combo/cc-alias"))
            .bearer_auth(key)
            .json(&json!({"scope":"provider","value":"on"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    for invalid in [
        json!({"scope":"model","modelId":"  ","value":null}),
        json!({"scope":"model","modelId":"cc-visible"}),
        json!({"scope":"provider","value":"yes"}),
    ] {
        assert_eq!(
            apply(invalid).send().await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    for update in [
        json!({"scope":"provider","value":"off"}),
        json!({"scope":"model","modelId":" cc-visible ","value":"on"}),
        json!({"scope":"model","modelId":"branch/model","value":"off"}),
    ] {
        let result = apply(update)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(result, json!({"success":true}));
    }
    let settings = overrides(&base)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(settings["provider"], "off");
    assert_eq!(settings["models"]["cc-visible"], "on");
    assert_eq!(settings["models"]["branch/model"], "off");
    // Second router opens the persisted settings, not a shared in-process cache.
    let replica = Arc::new(Database::connect(backend, url).await.unwrap());
    let (other, second) = make_gateway(replica).await;
    assert_eq!(
        overrides(&other)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        settings
    );
    let cli = |address: &str| {
        client
            .get(format!("{address}/v1/models"))
            .header("user-agent", "SDK CLAUDE-CLI/2.0")
    };
    assert_eq!(
        cli(&base).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        cli(&base)
            .bearer_auth(key)
            .query(&[("capabilities", "bad")])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let (a, b) = tokio::join!(
        cli(&base).bearer_auth(key).send(),
        cli(&other).bearer_auth(key).send()
    );
    let visible = "claude/combo/cc-visible";
    for response in [a, b] {
        let catalog = response.unwrap().json::<Value>().await.unwrap();
        let rows = catalog["data"]
            .as_array()
            .unwrap_or_else(|| panic!("{catalog}"));
        assert!(rows
            .iter()
            .any(|r| r["id"] == visible && r["root"] == "cc-visible"));
        assert!(!rows.iter().any(|r| r["id"] == "claude/combo/cc-hidden"));
    }
    let (a, b) = tokio::join!(
        chat_model(&client, &base, key, visible),
        chat_model(&client, &other, key, visible)
    );
    assert_eq!(a.status(), StatusCode::OK);
    assert_eq!(b.status(), StatusCode::OK);
    assert_eq!(bodies.lock().unwrap().len(), 2);
    assert!(bodies
        .lock()
        .unwrap()
        .iter()
        .all(|body| body["model"] == "cc-upstream"));
    let after = metrics(&other)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        after["aliasRequests"],
        before["aliasRequests"].as_i64().unwrap() + 2
    );
    assert_eq!(
        after["discoveryHits"],
        before["discoveryHits"].as_i64().unwrap() + 2
    );
    assert_eq!(
        after["byModel"]["cc-visible"],
        before["byModel"]["cc-visible"].as_i64().unwrap_or(0) + 2
    );
    assert_eq!(
        after,
        metrics(&base)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    );
    for body in [
        json!({"scope":"model","modelId":"cc-visible","value":null}),
        json!({"scope":"model","modelId":"branch/model","value":null}),
        json!({"scope":"provider","value":null}),
    ] {
        assert_eq!(apply(body).send().await.unwrap().status(), StatusCode::OK);
    }
    let inherited = overrides(&other)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(inherited["provider"].is_null());
    assert!(inherited["models"].get("cc-visible").is_none());
    assert!(inherited["models"].get("branch/model").is_none());
    first.abort();
    second.abort();
    provider.abort();
}

#[tokio::test]
async fn cc_discovery_preserves_legacy_totals_and_nested_model_ids() {
    use red_routerd::legacy_settings;
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("legacy-cc.sqlite");
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE key_value (namespace TEXT, key TEXT, value TEXT);
        INSERT INTO key_value VALUES
         ('ccDiscoveryMetrics','discovery:hits','27'),
         ('ccDiscoveryMetrics','req:total','14'),
         ('ccDiscoveryMetrics','req:model:gateway/group/model',' 12 requests'),
         ('ccDiscoveryMetrics','req:model:stale','-1');",
    )
    .execute(&mut db)
    .await
    .unwrap();
    db.close().await.unwrap();
    let file = Url::from_file_path(directory.path().join("destination.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let destination = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    legacy_settings::import(&source, &destination)
        .await
        .unwrap();
    assert!(legacy_settings::import(&source, &destination)
        .await
        .is_err());
    let (base, router) = gateway(
        ControlPlane::new(destination, ADMIN_KEY, STORAGE_KEY, true)
            .await
            .unwrap(),
    )
    .await;
    let aggregate = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{base}/api/settings/cc-discovery-metrics"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(
        aggregate,
        serde_json::json!({"aliasRequests":14,"discoveryHits":27,
        "byModel":{"gateway/group/model":12,"stale":0}})
    );
    router.abort();
}
