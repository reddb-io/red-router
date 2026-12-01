// The cutover stages legacy usage sinks with their credentials encrypted
// (`legacy_usage_sinks`); an operator adopts each as a native usage export
// through the ordinary export validation.
#[tokio::test]
async fn staged_legacy_usage_sinks_adopt_as_usage_exports() {
    let directory = TempDir::new().unwrap();
    let destination = directory.path().join("sinks-native.sqlite");
    let file = Url::from_file_path(&destination).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let source = directory.path().join("sinks-legacy.sqlite");
    let source_url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&source)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    let legacy = sqlx::SqlitePool::connect(&source_url).await.unwrap();
    sqlx::raw_sql("CREATE TABLE redrouter_usage_sinks (id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT NOT NULL, secret_encrypted TEXT NOT NULL, mode TEXT NOT NULL, window_sec INTEGER, api_key_ids TEXT, enabled INTEGER NOT NULL DEFAULT 0, cursor_id INTEGER NOT NULL DEFAULT 0, next_window_end TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, type TEXT NOT NULL DEFAULT 'webhook', config TEXT)")
        .execute(&legacy)
        .await
        .unwrap();
    for (id, name, mode, window, config) in [
        (
            "sink-kafka",
            "Billing stream",
            "window",
            Some(900),
            serde_json::json!({"brokers":"127.0.0.1:9092","topic":"usage","clientId":"billing","ssl":false,"saslMechanism":"plain","saslUsername":"billing","saslPassword":"kafka-sink-secret"}),
        ),
        (
            "sink-odd",
            "Odd sink",
            "instant",
            None,
            serde_json::json!({"brokers":"127.0.0.1:9092","topic":"usage","partitioner":"custom"}),
        ),
    ] {
        sqlx::query("INSERT INTO redrouter_usage_sinks (id, name, url, secret_encrypted, mode, window_sec, api_key_ids, enabled, created_at, updated_at, type, config) VALUES (?, ?, '', '', ?, ?, '[]', 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 'kafka', ?)")
            .bind(id)
            .bind(name)
            .bind(mode)
            .bind(window)
            .bind(config.to_string())
            .execute(&legacy)
            .await
            .unwrap();
    }
    legacy.close().await;
    let staged = red_routerd::legacy_usage_sinks::stage(&source, &destination, STORAGE_KEY)
        .await
        .unwrap();
    assert_eq!(staged.staged, 2);

    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = client
        .get(format!("{base}/api/admin/legacy-usage-sinks"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let listed = response.text().await.unwrap();
    assert!(!listed.contains("kafka-sink-secret"), "{listed}");
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["sinks"].as_array().unwrap().len(), 2);
    assert_eq!(listed["sinks"][0]["legacy_id"], "sink-kafka");
    assert_eq!(listed["sinks"][0]["type"], "kafka");

    let adopt = |id: &str| {
        client
            .post(format!("{base}/api/admin/legacy-usage-sinks/{id}/adopt"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let response = adopt("sink-kafka").await.unwrap();
    let status = response.status();
    let adopted = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{adopted}");
    assert!(!adopted.contains("kafka-sink-secret"), "{adopted}");
    let adopted: serde_json::Value = serde_json::from_str(&adopted).unwrap();
    assert_eq!(adopted["legacy_id"], "sink-kafka");
    let export_id = adopted["export"]["id"].as_str().unwrap().to_owned();
    let exports = client
        .get(format!("{base}/api/usage-sinks"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(exports.contains(&export_id), "{exports}");
    assert!(exports.contains("Billing stream"), "{exports}");
    // Adopting twice would create a second export.
    assert_eq!(
        adopt("sink-kafka").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    // A transport field without a native equivalent is refused with a reason.
    let response = adopt("sink-odd").await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap()["code"],
        "legacy_usage_sink_refused"
    );
    assert_eq!(
        adopt("missing").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    gateway_task.abort();
}
