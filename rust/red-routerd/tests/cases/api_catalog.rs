#[tokio::test]
async fn api_catalog_requires_admin_and_lists_only_client_operations() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("catalog.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let (base, router) = gateway(
        ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
            .await
            .unwrap(),
    )
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let endpoint = format!("{base}/api/openapi/spec");
    assert_eq!(client.get(&endpoint).send().await.unwrap().status(), 401);
    let response = client
        .get(&endpoint)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    let body = response.text().await.unwrap();
    assert!(!body.contains(ADMIN_KEY));
    let data: serde_json::Value = serde_json::from_str(&body).unwrap();
    let rows = data["endpoints"].as_array().unwrap();
    assert!(rows
        .iter()
        .all(|r| r["path"].as_str().unwrap().starts_with("/v1/")));
    for path in ["/v1/chat/completions", "/v1/responses", "/v1/messages"] {
        let row = rows
            .iter()
            .find(|r| r["method"] == "POST" && r["path"] == path)
            .unwrap();
        assert_eq!(row["requestTemplate"]["model"], "<model-id>");
        if path == "/v1/responses" {
            assert_eq!(row["requestTemplate"]["input"], "Hello");
        } else {
            assert_eq!(row["requestTemplate"]["messages"][0]["role"], "user");
        }
    }
    router.abort();
}
