// Legacy account groups (`provider_connections.group`): a label per
// account, set through the account API and listed as a distinct set; no
// routing reads it.
#[tokio::test]
async fn accounts_carry_a_group_label_and_list_the_distinct_groups() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("provider-groups.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for id in ["group-a", "group-b", "group-c"] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"openai-compatible",
                    "upstream_url":"https://api.openai.com/v1/chat/completions",
                    "api_key":format!("{id}-secret")
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let set = |id: &str, group: serde_json::Value| {
        client
            .put(format!("{base}/api/admin/providers/{id}/group"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"group": group}))
            .send()
    };
    for (id, group) in [
        ("group-a", "team-a"),
        ("group-b", "team-a"),
        ("group-c", "team-b"),
    ] {
        let response = set(id, serde_json::json!(group)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap()["group"],
            group
        );
    }
    let list = || {
        client
            .get(format!("{base}/api/admin/provider-groups"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let listed: serde_json::Value = list().await.unwrap().json().await.unwrap();
    assert_eq!(listed["groups"], serde_json::json!(["team-a", "team-b"]));
    assert_eq!(listed["accounts"]["group-c"], "team-b");
    // An empty string clears the group, as the legacy `group || null` does.
    assert_eq!(
        set("group-c", serde_json::json!(""))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let listed: serde_json::Value = list().await.unwrap().json().await.unwrap();
    assert_eq!(listed["groups"], serde_json::json!(["team-a"]));
    assert!(listed["accounts"].get("group-c").is_none());
    assert_eq!(
        set("group-a", serde_json::json!("x".repeat(101)))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        set("missing", serde_json::json!("team-a"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(format!("{base}/api/admin/provider-groups"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    gateway_task.abort();
}
