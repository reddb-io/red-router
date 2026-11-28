// Legacy log export destinations (src/app/api/log-export/destinations and
// /types): an administrator stores an OTLP destination whose headers stay
// write-only, edits it, and deletes it.
#[tokio::test]
async fn log_export_destinations_keep_their_secrets_write_only() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("log-export.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |method: reqwest::Method, path: String, body: Option<serde_json::Value>| {
        let client = client.clone();
        let url = format!("{base}{path}");
        async move {
            let mut request = client.request(method, url).bearer_auth(ADMIN_KEY);
            if let Some(body) = body {
                request = request.json(&body);
            }
            request.send().await.unwrap()
        }
    };

    let types: serde_json::Value = send(
        reqwest::Method::GET,
        "/api/log-export/types".to_owned(),
        None,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(types["types"][0]["id"], "otlp");
    assert_eq!(
        client
            .get(format!("{base}/api/log-export/destinations"))
            .bearer_auth(CLIENT_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // The BigQuery call-log table is not ported yet; a bad config names its fields.
    let refused = send(
        reqwest::Method::POST,
        "/api/log-export/destinations".to_owned(),
        Some(serde_json::json!({"name": "Warehouse", "type": "bigquery"})),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let invalid = send(
        reqwest::Method::POST,
        "/api/log-export/destinations".to_owned(),
        Some(serde_json::json!({"name": "Collector", "type": "otlp", "config": {"endpoint": "http://otel.example.com"}})),
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let invalid: serde_json::Value = invalid.json().await.unwrap();
    assert_eq!(invalid["error"]["details"][0]["field"], "endpoint");

    let created = send(
        reqwest::Method::POST,
        "/api/log-export/destinations".to_owned(),
        Some(serde_json::json!({
            "name": "Collector",
            "type": "otlp",
            "config": {"endpoint": "https://otel.example.com", "headers": "Authorization: Bearer otlp-secret-token"}
        })),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value = created.json().await.unwrap();
    let destination = &created["destination"];
    let id = destination["id"].as_str().unwrap().to_owned();
    assert_eq!(destination["typeLabel"], "OpenTelemetry (OTLP logs)");
    assert_eq!(destination["enabled"], false);
    assert_eq!(destination["batchSize"], 500);
    assert_eq!(destination["cursorRowId"], 0);
    assert_eq!(destination["pending"], 0);
    assert_eq!(
        destination["config"],
        serde_json::json!({"endpoint": "https://otel.example.com", "serviceName": "red-router", "headers": "__stored__"})
    );
    let listed = send(
        reqwest::Method::GET,
        "/api/log-export/destinations".to_owned(),
        None,
    )
    .await
    .text()
    .await
    .unwrap();
    assert!(!listed.contains("otlp-secret-token"), "{listed}");

    // The placeholder keeps the stored headers; an empty value removes them.
    let path = format!("/api/log-export/destinations/{id}");
    let kept: serde_json::Value = send(
        reqwest::Method::PUT,
        path.clone(),
        Some(serde_json::json!({"enabled": true, "config": {"endpoint": "https://otel.example.com/otlp", "headers": "__stored__"}})),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(kept["destination"]["enabled"], true);
    assert_eq!(kept["destination"]["config"]["headers"], "__stored__");
    assert_eq!(
        kept["destination"]["config"]["endpoint"],
        "https://otel.example.com/otlp"
    );
    let cleared: serde_json::Value = send(
        reqwest::Method::PUT,
        path.clone(),
        Some(
            serde_json::json!({"config": {"endpoint": "https://otel.example.com", "headers": ""}}),
        ),
    )
    .await
    .json()
    .await
    .unwrap();
    assert!(
        cleared["destination"]["config"].get("headers").is_none(),
        "{cleared}"
    );
    assert_eq!(cleared["destination"]["name"], "Collector");

    assert_eq!(
        send(reqwest::Method::DELETE, path.clone(), None)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        send(reqwest::Method::GET, path, None).await.status(),
        StatusCode::NOT_FOUND
    );
    gateway_task.abort();
    database.close().await.unwrap();
}
