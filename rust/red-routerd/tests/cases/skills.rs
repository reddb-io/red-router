// Legacy skills registry (src/lib/skills/registry.ts and the /api/skills
// routes): install, list with filters, mode changes, the marketplace
// provider gate, deletion and the run history.
#[tokio::test]
async fn skills_are_installed_listed_switched_and_deleted() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("skills.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |path: &str| {
        client
            .get(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let send = |method: reqwest::Method, path: &str, body: serde_json::Value| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };

    let unauthorized = client
        .get(format!("{base}/api/admin/skills"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let installed = send(
        reqwest::Method::POST,
        "/api/admin/skills/install",
        serde_json::json!({
            "name": "lint",
            "description": "Lints source files",
            "schema": {"input": {"path": {"type": "string"}}},
            "handlerCode": "file_read",
            "apiKeyId": "key-a"
        }),
    )
    .await
    .unwrap();
    assert_eq!(installed.status(), StatusCode::OK);
    let id = installed.json::<serde_json::Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let invalid = send(
        reqwest::Method::POST,
        "/api/skills/install",
        serde_json::json!({"name": "x", "description": "", "schema": {}, "handlerCode": "h", "version": "v1"}),
    )
    .await
    .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid.json::<serde_json::Value>().await.unwrap()["details"][0]["field"],
        "version"
    );

    let listing = get("/api/admin/skills?q=LINT")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(listing["total"], 1);
    assert_eq!(listing["provider"], "skillssh");
    assert_eq!(listing["popularDefaults"][0], "git");
    let skill = &listing["skills"][0];
    assert_eq!(skill["apiKeyId"], "key-a");
    assert_eq!(skill["version"], "1.0.0");
    assert_eq!(skill["mode"], "on");
    assert_eq!(skill["enabled"], true);
    assert_eq!(
        skill["schema"],
        serde_json::json!({"input": {"path": {"type": "string"}}, "output": {}})
    );
    assert!(skill.get("sourceProvider").is_none());

    let switched = send(
        reqwest::Method::PUT,
        &format!("/api/admin/skills/{id}"),
        serde_json::json!({"mode": "off"}),
    )
    .await
    .unwrap()
    .json::<serde_json::Value>()
    .await
    .unwrap();
    assert_eq!(
        switched,
        serde_json::json!({"success": true, "mode": "off"})
    );
    let off = get("/api/skills?mode=off")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(off["total"], 1);
    assert_eq!(off["skills"][0]["enabled"], false);
    let empty = send(
        reqwest::Method::PUT,
        &format!("/api/admin/skills/{id}"),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);

    // The marketplace installer requires SkillsMP as the active provider.
    let market = serde_json::json!({
        "name": "docs",
        "description": "Docs helper",
        "skillMdContent": "# Docs"
    });
    let refused = send(
        reqwest::Method::POST,
        "/api/admin/skills/marketplace/install",
        market.clone(),
    )
    .await
    .unwrap();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(
        send(
            reqwest::Method::PUT,
            "/api/admin/global-settings/skills",
            serde_json::json!({"provider": "skillsmp"}),
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let accepted = send(
        reqwest::Method::POST,
        "/api/admin/skills/marketplace/install",
        market,
    )
    .await
    .unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);
    let marketplace = get("/api/admin/skills?source=skillsmp")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(marketplace["total"], 1);
    assert_eq!(marketplace["provider"], "skillsmp");
    assert_eq!(marketplace["skills"][0]["mode"], "auto");
    assert_eq!(marketplace["skills"][0]["apiKeyId"], "system");
    assert_eq!(marketplace["skills"][0]["installCount"], 1);
    assert_eq!(
        marketplace["skills"][0]["tags"],
        serde_json::json!(["popular", "marketplace"])
    );

    let deleted = send(
        reqwest::Method::DELETE,
        &format!("/api/admin/skills/{id}"),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    let missing = send(
        reqwest::Method::DELETE,
        &format!("/api/admin/skills/{id}"),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let remaining = get("/api/admin/skills?limit=1&page=1")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(remaining["total"], 1);
    assert_eq!(remaining["totalPages"], 1);

    let executions = get("/api/admin/skills/executions?apiKeyId=key-a")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(
        executions,
        serde_json::json!({"data": [], "total": 0, "page": 1, "limit": 50, "totalPages": 0})
    );
    gateway_task.abort();
}
