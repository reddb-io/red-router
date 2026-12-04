// Legacy usage sink delivery routes (src/app/api/usage-sinks/[id]/deliveries
// and .../retry): the history is per export and visible counts come with the
// sink list.
#[tokio::test]
async fn usage_export_deliveries_are_listed_and_retried_per_export() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("usage-deliveries.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    database
        .upsert_usage_export(&red_routerd::storage::StoredUsageExport {
            id: "usage-hook".into(),
            tenant_id: "red".into(),
            name: "Billing hook".into(),
            export_type: "webhook".into(),
            mode: "instant".into(),
            window_sec: 0,
            api_key_ids_json: "[]".into(),
            project_id: String::new(),
            dataset_id: String::new(),
            table_id: String::new(),
            service_account_ciphertext: String::new(),
            config_json: r#"{"url":"https://billing.example.com/usage"}"#.into(),
            secret_ciphertext: "rrenc1:ciphertext".into(),
            batch_size: 8,
            interval_seconds: 1,
            enabled: false,
            revision: 1,
        })
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |path: String| {
        let client = client.clone();
        let base = base.clone();
        async move {
            client
                .get(format!("{base}{path}"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap()
        }
    };

    let listed: serde_json::Value = get("/api/usage-sinks".to_owned())
        .await
        .json()
        .await
        .unwrap();
    let sink = &listed["sinks"][0];
    assert_eq!(sink["id"], "usage-hook", "{listed}");
    assert_eq!(
        sink["deliveries"],
        serde_json::json!({"pending": 0, "delivered": 0, "dead": 0})
    );
    assert_eq!(sink["deliveryHistory"], true);
    let single: serde_json::Value = get("/api/usage-sinks/usage-hook".to_owned())
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(single["deliveries"], serde_json::json!([]));

    let page: serde_json::Value =
        get("/api/usage-sinks/usage-hook/deliveries?status=failed&pageSize=10".to_owned())
            .await
            .json()
            .await
            .unwrap();
    assert_eq!(
        page,
        serde_json::json!({"deliveries": [], "page": 1, "pageSize": 10, "total": 0})
    );
    for (path, status) in [
        (
            "/api/usage-sinks/usage-hook/deliveries?status=lost",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/usage-sinks/usage-hook/deliveries?pageSize=101",
            StatusCode::BAD_REQUEST,
        ),
        ("/api/usage-sinks/unknown/deliveries", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(get(path.to_owned()).await.status(), status, "{path}");
    }
    let retried = client
        .post(format!(
            "{base}/api/usage-sinks/usage-hook/deliveries/missing/retry"
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(retried.status(), StatusCode::NOT_FOUND);
    let unauthorized = client
        .get(format!("{base}/api/usage-sinks/usage-hook/deliveries"))
        .bearer_auth(CLIENT_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    // The OTLP presets carry placeholders, never credentials.
    let templates: serde_json::Value = get("/api/log-export/otlp-templates".to_owned())
        .await
        .json()
        .await
        .unwrap();
    let ids: Vec<_> = templates["templates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|template| template["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "langfuse",
            "helicone",
            "braintrust",
            "grafana-cloud",
            "honeycomb",
            "local-collector"
        ]
    );
    assert_eq!(
        templates["templates"][3]["placeholders"],
        serde_json::json!(["zone", "basic-auth"])
    );
    gateway_task.abort();
    database.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_managed_usage_export() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("managed.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_managed_usage_export(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB database"]
async fn remote_managed_usage_export() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide a disposable database"),
        ),
    };
    exercise_managed_usage_export(backend, &url).await;
}

async fn exercise_managed_usage_export(backend: Backend, url: &str) {
    let db = Arc::new(Database::connect(backend, url).await.unwrap());
    let replica = Arc::new(Database::connect(backend, url).await.unwrap());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let lease_probe = format!("usage-test-lease-{now}");
    let (first, second) = tokio::join!(
        db.acquire_audit_sink_lease(&lease_probe, "one", now, now + 30_000),
        replica.acquire_audit_sink_lease(&lease_probe, "two", now, now + 30_000),
    );
    assert_ne!(
        first.unwrap(),
        second.unwrap(),
        "one replica must win the sink lease"
    );

    let attempt_count = Arc::new(AtomicUsize::new(0));
    let allow_delivery = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let statements = Arc::new(Mutex::new(Vec::<String>::new()));
    let target = Router::new().route(
        "/query",
        post({
            let attempt_count = attempt_count.clone();
            let allow_delivery = allow_delivery.clone();
            let statements = statements.clone();
            move |Json(body): Json<serde_json::Value>| {
                let attempt_count = attempt_count.clone();
                let allow_delivery = allow_delivery.clone();
                let statements = statements.clone();
                async move {
                    attempt_count.fetch_add(1, Ordering::SeqCst);
                    statements
                        .lock()
                        .unwrap()
                        .push(body["query"].as_str().unwrap().to_owned());
                    if allow_delivery.load(Ordering::SeqCst) {
                        StatusCode::OK
                    } else {
                        StatusCode::BAD_GATEWAY
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_url = format!("http://{}", listener.local_addr().unwrap());
    let target_task = tokio::spawn(async move { axum::serve(listener, target).await.unwrap() });
    let control = ControlPlane::new(db.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (upstream, _, upstream_task) = usage_provider("fixture-usage-export-secret").await;
    let admin = |method, path: &str| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
    };
    use reqwest::Method;
    admin(Method::PUT, "/api/admin/providers/export-source")
        .json(&serde_json::json!({"provider":"openai","upstream_url":upstream,"api_key":"fixture-usage-export-secret"}))
        .send().await.unwrap().error_for_status().unwrap();
    let key = "managed-usage-example-key-1234567890";
    admin(Method::PUT, "/api/admin/client-keys/export-client")
        .json(&serde_json::json!({
            "label":"export-client","api_key":key,"scopes":["inference:chat"],
            "allowed_endpoints":["chat"],"allowed_models":["gpt-3.5-turbo"],
            "allowed_provider_ids":["export-source"], "max_tokens_per_day":100,
            "reservation_tokens":10
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let response = admin(Method::POST, "/api/usage-sinks")
        .json(&serde_json::json!({
            "name":"Usage fixture","type":"reddb","mode":"instant","enabled":true,
            "apiKeyIds":["export-client"],"config":{"url":target_url,"queue":"usage_fixture"}
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let created: serde_json::Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["sink"]["id"].as_str().unwrap().to_owned();
    let path = format!("/api/usage-sinks/{id}");
    let history_path = format!("{path}/deliveries");
    assert_eq!(
        chat_model(&client, &base, key, "gpt-3.5-turbo")
            .await
            .status(),
        StatusCode::OK
    );

    red_routerd::audit_export::spawn_persisted_usage(&db, STORAGE_KEY, true).unwrap();
    red_routerd::audit_export::spawn_persisted_usage(&replica, STORAGE_KEY, true).unwrap();
    let event_id = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let page: serde_json::Value = admin(Method::GET, &history_path)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            let row = &page["deliveries"][0];
            if row["status"] == "pending" && row["attempts"] == 1 && row["lastError"].is_string() {
                assert_eq!(page["total"], 1);
                assert_eq!(row["model"], "gpt-3.5-turbo");
                break row["id"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("worker did not persist a failed attempt");
    assert_eq!(attempt_count.load(Ordering::SeqCst), 1);
    admin(Method::PATCH, &path)
        .json(&serde_json::json!({"enabled":false,"name":"Usage fixture updated"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    gateway_task.abort();
    let _ = gateway_task.await;
    replica.close().await.unwrap();
    db.close().await.unwrap();
    drop(replica);
    drop(db);

    let db = Arc::new(Database::connect(backend, url).await.unwrap());
    let sink_id = format!("managed-{id}");
    let cursor = db.audit_sink_cursor(&sink_id).await.unwrap().unwrap();
    assert_eq!(cursor.cursor_event_id, event_id);
    let control = ControlPlane::new(db.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let admin = |method, path: &str| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
    };
    allow_delivery.store(true, Ordering::SeqCst);
    let retried: serde_json::Value =
        admin(Method::POST, &format!("{history_path}/{event_id}/retry"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(retried["ok"], true, "{retried}");
    let page: serde_json::Value = admin(
        Method::GET,
        &format!("{history_path}?status=delivered&pageSize=1"),
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(page["total"], 1);
    assert_eq!(page["deliveries"][0]["id"], event_id);
    assert_eq!(page["deliveries"][0]["attempts"], 2);
    {
        let statements = statements.lock().unwrap();
        assert_eq!(statements.len(), 2);
        assert_eq!(
            statements[0], statements[1],
            "retry must preserve payload and delivery ID"
        );
    }
    admin(Method::DELETE, &path)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(db.audit_sink_cursor(&sink_id).await.unwrap().is_none());
    assert_eq!(
        admin(Method::GET, &history_path)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    gateway_task.abort();
    target_task.abort();
    upstream_task.abort();
    db.close().await.unwrap();
}
