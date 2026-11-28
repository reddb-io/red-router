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
