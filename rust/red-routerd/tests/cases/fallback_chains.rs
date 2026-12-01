// Legacy per-model fallback chains (`/api/fallback/chains`): registered,
// listed and removed with the legacy shapes; no request path reads them.
#[tokio::test]
async fn fallback_chains_register_list_and_remove_with_the_legacy_shapes() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("fallback-chains.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let chains = format!("{base}/api/fallback/chains");
    let registered = client
        .post(&chains)
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "model": " gpt-4o ",
            "chain": [
                {"provider": "openai", "priority": 2},
                {"provider": "azure", "priority": 1, "enabled": false},
                {"provider": "groq"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(registered.status(), StatusCode::OK);
    assert_eq!(
        registered.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"success": true, "model": "gpt-4o"})
    );
    let listed: serde_json::Value = client
        .get(&chains)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        listed,
        serde_json::json!({"gpt-4o": [
            {"provider": "groq", "priority": 0, "enabled": true},
            {"provider": "azure", "priority": 1, "enabled": false},
            {"provider": "openai", "priority": 2, "enabled": true}
        ]})
    );
    for invalid in [
        serde_json::json!({"model": "gpt-4o", "chain": []}),
        serde_json::json!({"model": "", "chain": [{"provider": "openai"}]}),
        serde_json::json!({"model": "gpt-4o", "chain": [{"provider": "openai", "priority": 101}]}),
    ] {
        assert_eq!(
            client
                .post(&chains)
                .bearer_auth(ADMIN_KEY)
                .json(&invalid)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    let malformed = client
        .post(&chains)
        .bearer_auth(ADMIN_KEY)
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        malformed.json::<serde_json::Value>().await.unwrap()["error"]["details"][0]["message"],
        "Invalid JSON body"
    );
    let remove = || {
        client
            .delete(&chains)
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"model": "gpt-4o"}))
            .send()
    };
    assert_eq!(
        remove()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap(),
        serde_json::json!({"success": true, "removed": true})
    );
    assert_eq!(
        remove()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap(),
        serde_json::json!({"success": true, "removed": false})
    );
    assert_eq!(
        client.get(&chains).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    gateway_task.abort();
}
