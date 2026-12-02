// Legacy ACP agents (src/app/api/acp/agents/route.ts over
// src/lib/acp/registry.ts): the built-in agents are listed with their
// probe result, a custom agent is added with a normalized id and a strict
// version command, probed directly, and removed again.
#[tokio::test]
async fn acp_agents_are_detected_added_and_removed() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("acp.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let agents_url = format!("{base}/api/acp/agents");
    async fn json(response: reqwest::Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        (status, response.json().await.unwrap())
    }

    let unauthenticated = client.get(&agents_url).send().await.unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    let (status, listing) = json(
        client
            .get(&agents_url)
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listing["summary"]["total"], 15);
    assert_eq!(listing["summary"]["custom"], 0);
    assert_eq!(listing["agents"][0]["id"], "codex");
    assert_eq!(
        listing["agents"][0]["spawnArgs"],
        serde_json::json!(["--quiet"])
    );

    let post = |body: serde_json::Value| {
        client
            .post(&agents_url)
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    let (status, body) = json(post(serde_json::json!({"name":"x"})).await.unwrap()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "Missing required fields: id, name, binary, versionCommand"
    );
    let (status, body) = json(
        post(serde_json::json!({"id":"evil","name":"Evil","binary":"node","versionCommand":"node -e x"}))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "Invalid versionCommand: use the configured binary with plain arguments only"
    );
    let cargo = serde_json::json!({
        "id":"My Cargo",
        "name":"Cargo",
        "binary":"cargo",
        "versionCommand":"cargo --version"
    });
    let (status, body) = json(post(cargo.clone()).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["added"]["id"], "my-cargo");
    assert_eq!(body["added"]["providerAlias"], "My Cargo");
    assert_eq!(body["added"]["protocol"], "stdio");
    let added = body["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "my-cargo")
        .unwrap()
        .clone();
    assert_eq!(added["isCustom"], true);
    // The test toolchain's cargo answers its version.
    assert_eq!(added["installed"], true);
    assert!(added["version"].as_str().unwrap().split('.').count() >= 3);
    let (status, body) = json(post(cargo).await.unwrap()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "Agent with id 'my-cargo' already exists");
    let (_, body) = json(post(serde_json::json!({"action":"refresh"})).await.unwrap()).await;
    assert_eq!(body["refreshed"], true);
    assert_eq!(body["agents"].as_array().unwrap().len(), 16);

    let delete = |query: &str| {
        client
            .delete(format!("{agents_url}{query}"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let (status, _) = json(delete("").await.unwrap()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = json(delete("?id=my-cargo").await.unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["removed"], "my-cargo");
    assert_eq!(body["agents"].as_array().unwrap().len(), 15);
    let (status, body) = json(delete("?id=my-cargo").await.unwrap()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Agent 'my-cargo' not found in custom agents");
    gateway_task.abort();
}
