// These views previously returned 500/503 on a fresh shared deployment,
// even though the dashboard rendered their headings successfully.
#[tokio::test]
async fn sqlite_dashboard_dependencies_return_json() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("dashboard.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    dashboard_dependencies(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_dashboard_dependencies_return_json() {
    let (backend, url) = disposable_dashboard_backend();
    dashboard_dependencies(backend, &url).await;
}

async fn dashboard_dependencies(backend: Backend, url: &str) {
    let db = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut failures = Vec::new();
    for path in [
        "/api/admin/analytics/compression",
        "/api/context/analytics/engine?engineId=lite",
        "/api/admin/webhooks",
        "/api/admin/legacy-usage",
        "/api/admin/guardrails/events",
        "/api/admin/memory",
        "/api/a2a/status",
        "/api/a2a/tasks",
        "/api/v1/agents/credentials",
        "/api/v1/agents/tasks",
        "/api/plugins",
        "/api/relay/tokens",
        "/api/admin/skills",
    ] {
        let response = client
            .get(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let result = response.json::<serde_json::Value>().await;
        if status != StatusCode::OK
            || !matches!(
                result,
                Ok(serde_json::Value::Object(_) | serde_json::Value::Array(_))
            )
        {
            failures.push((path, status));
        }
    }
    task.abort();
    assert!(
        failures.is_empty(),
        "dashboard dependencies failed: {failures:?}"
    );
}
