// Legacy model sync (`importManagedModels` in sync mode): when an OpenRouter
// or compatible-node account publishes its inventory, each visible chat model
// gets a public alias and the aliases the sync generated for models that left
// the inventory are pruned. Hand-made aliases are never pruned, and an
// operator delete clears the managed marker of a name.
#[tokio::test]
async fn compatible_node_discovery_reconciles_managed_model_aliases() {
    let dir = TempDir::new().unwrap();
    let file = Url::from_file_path(dir.path().join("managed-aliases.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let inventory = Arc::new(Mutex::new(serde_json::json!([])));
    let served = inventory.clone();
    let models_seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let observed = models_seen.clone();
    let app = Router::new()
        .route(
            "/v1/models",
            get(move || {
                let served = served.clone();
                async move { Json(serde_json::json!({"data":served.lock().unwrap().clone()})) }
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<serde_json::Value>| {
                let observed = observed.clone();
                async move {
                    observed
                        .lock()
                        .unwrap()
                        .push(body["model"].as_str().unwrap().to_owned());
                    Json(serde_json::json!({"id":"managed-1","object":"chat.completion","model":body["model"],"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_base = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream_task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/provider-nodes/alias-node"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"name":"Alias gateway","prefix":"alias-gw","protocol":"openai","base_url":upstream_base,"chat_path":"/chat/completions","models_path":"/models"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/alias-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"node_id":"alias-node","api_key":"alias-secret"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let add_alias = |alias: &str, model: &str| {
        client
            .post(format!("{base}/api/admin/model-aliases"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"alias":alias,"provider":"alias-gw","model":model}))
            .send()
    };
    // A hand-made alias already pointing at an inventory model.
    assert_eq!(
        add_alias("hand", "vendor/old").await.unwrap().status(),
        StatusCode::OK
    );
    let discover = || {
        client
            .post(format!(
                "{base}/api/admin/providers/alias-account/discovery"
            ))
            .bearer_auth(ADMIN_KEY)
            .send()
    };

    *inventory.lock().unwrap() = serde_json::json!([
        {"id":"vendor/alpha"},
        {"id":"vendor/old"},
        {"id":"vendor/painter","supportedEndpoints":["images"]}
    ]);
    assert_eq!(discover().await.unwrap().status(), StatusCode::OK);
    // `alpha` is new; `vendor/old` keeps the hand-made alias; the image model
    // is not a chat model and gets none.
    assert_eq!(
        managed_alias_names(&client, &base).await,
        [
            ("alpha".to_owned(), "vendor/alpha".to_owned()),
            ("hand".to_owned(), "vendor/old".to_owned()),
        ]
        .into_iter()
        .collect()
    );
    let response = chat_model(&client, &base, CLIENT_KEY, "alpha").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        models_seen.lock().unwrap().last().map(String::as_str),
        Some("vendor/alpha")
    );

    // The managed `alpha` goes with its model; the hand-made alias stays.
    *inventory.lock().unwrap() = serde_json::json!([{"id":"vendor/beta"}]);
    assert_eq!(discover().await.unwrap().status(), StatusCode::OK);
    let listed = managed_alias_names(&client, &base).await;
    assert_eq!(
        listed,
        [
            ("beta".to_owned(), "vendor/beta".to_owned()),
            ("hand".to_owned(), "vendor/old".to_owned()),
        ]
        .into_iter()
        .collect()
    );

    // An operator deletes the managed `beta` and reuses the name by hand: the
    // sync no longer manages it and takes the prefixed name instead.
    let beta: serde_json::Value = client
        .get(format!("{base}/api/admin/model-aliases?limit=100"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let beta = beta["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["alias"] == "beta")
        .unwrap()
        .clone();
    assert_eq!(
        client
            .delete(format!(
                "{base}/api/admin/model-aliases/{}?revision={}",
                beta["id"].as_str().unwrap(),
                beta["revision"].as_str().unwrap()
            ))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        add_alias("beta", "vendor/gone").await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(discover().await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        managed_alias_names(&client, &base).await,
        [
            ("alias-gw-beta".to_owned(), "vendor/beta".to_owned()),
            ("beta".to_owned(), "vendor/gone".to_owned()),
            ("hand".to_owned(), "vendor/old".to_owned()),
        ]
        .into_iter()
        .collect()
    );

    gateway_task.abort();
    upstream_task.abort();
}

/// The organization's aliases as name to upstream model.
async fn managed_alias_names(
    client: &reqwest::Client,
    base: &str,
) -> std::collections::BTreeMap<String, String> {
    let listed: serde_json::Value = client
        .get(format!("{base}/api/admin/model-aliases?limit=100"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    listed["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["alias"].as_str().unwrap().to_owned(),
                row["model"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}
