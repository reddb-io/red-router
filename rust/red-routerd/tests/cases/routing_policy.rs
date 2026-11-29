// Legacy non-transparent model visibility (`routingPolicy.ts`,
// `bareModels.ts`, `priorityRouting.ts`): the owner turns the provider
// prefix off, the catalog lists each model once under its bare name, and a
// request for it is tried at the providers that offer it in the owner's
// order, falling through to the next on failure.
async fn routing_policy_provider(
    name: &'static str,
    failing: Arc<std::sync::atomic::AtomicBool>,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let app = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(serde_json::json!({"data":[{"id":"shared-model"}]})) }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<serde_json::Value>| {
                let counted = counted.clone();
                let failing = failing.clone();
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    if failing.load(Ordering::SeqCst) {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(serde_json::json!({"error":{"message":"upstream down"}})),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({
                        "id":"chat-1","object":"chat.completion","model":body["model"],
                        "choices":[{"index":0,"message":{"role":"assistant","content":name},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                    }))
                    .into_response()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (upstream, hits, task)
}

#[tokio::test]
async fn a_policy_that_hides_providers_routes_bare_models_by_provider_priority() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("routing-policy.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let alpha_down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let beta_down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (alpha_url, alpha_hits, alpha_task) =
        routing_policy_provider("alpha", alpha_down.clone()).await;
    let (beta_url, beta_hits, beta_task) = routing_policy_provider("beta", beta_down.clone()).await;
    for (id, provider, upstream) in [
        ("alpha-account", "alpha-api", &alpha_url),
        ("beta-account", "beta-api", &beta_url),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":upstream,
                    "api_key":format!("{id}-secret")
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .post(format!("{base}/api/admin/providers/{id}/discovery"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let key = "routing-policy-client-key-1234567890";
    assert_eq!(
        client
            .put(format!(
                "{base}/api/admin/client-keys/routing-policy-client"
            ))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Routing policy",
                "api_key":key,
                "scopes":["inference:chat"],
                "allowed_models":["alpha-api/shared-model","beta-api/shared-model"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let listed_ids = || {
        let client = client.clone();
        let base = base.clone();
        async move {
            let listed: serde_json::Value = client
                .get(format!("{base}/v1/models"))
                .bearer_auth(key)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            listed["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|model| model["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    // Transparent by default: one row per provider.
    assert_eq!(
        listed_ids().await,
        ["alpha-api/shared-model", "beta-api/shared-model"]
    );

    let put_routing = |body: serde_json::Value| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let response = client
                .put(format!("{base}/api/routing"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            (status, response.json::<serde_json::Value>().await.unwrap())
        }
    };
    for (body, status) in [
        (serde_json::json!({}), StatusCode::BAD_REQUEST),
        (
            serde_json::json!({"transparent":null}),
            StatusCode::BAD_REQUEST,
        ),
        (
            serde_json::json!({"profileId":"night"}),
            StatusCode::NOT_FOUND,
        ),
        (
            serde_json::json!({"providerPriority":[" "]}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(put_routing(body.clone()).await.0, status, "{body}");
    }
    assert_eq!(
        client
            .put(format!("{base}/api/routing"))
            .json(&serde_json::json!({"transparent":false}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let (status, updated) = put_routing(serde_json::json!({
        "transparent":false,
        "providerPriority":[" beta-api ","BETA-API","alpha-api"]
    }))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["policy"]["transparent"], false);
    assert_eq!(
        updated["policy"]["providerPriority"],
        serde_json::json!(["beta-api", "alpha-api"])
    );
    assert_eq!(updated["policy"]["delegated"], false);

    // The catalog lists the model once, under its bare name.
    let listed: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = listed["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["id"], "shared-model");
    assert_eq!(rows[0]["owned_by"], "red-router");
    assert_eq!(rows[0]["model_identity"], "shared-model");

    let reply = |model: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let response = chat_model(&client, &base, key, model).await;
            let status = response.status();
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            (status, body["choices"][0]["message"]["content"].clone())
        }
    };
    // The first provider in the owner's order serves the bare name.
    assert_eq!(reply("shared-model").await, (StatusCode::OK, "beta".into()));
    assert_eq!(beta_hits.load(Ordering::SeqCst), 1);
    assert_eq!(alpha_hits.load(Ordering::SeqCst), 0);
    // A provider prefix is ignored while providers are hidden.
    assert_eq!(
        reply("alpha-api/shared-model").await,
        (StatusCode::OK, "beta".into())
    );
    // A failing provider falls through to the next one.
    beta_down.store(true, Ordering::SeqCst);
    assert_eq!(
        reply("shared-model").await,
        (StatusCode::OK, "alpha".into())
    );
    assert_eq!(alpha_hits.load(Ordering::SeqCst), 1);

    let overview: serde_json::Value = client
        .get(format!("{base}/api/routing"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(overview["policy"]["transparent"], false);
    assert_eq!(
        overview["providers"],
        serde_json::json!([
            {"id":"alpha-api","name":"alpha-api","connections":1},
            {"id":"beta-api","name":"beta-api","connections":1}
        ])
    );
    let red = overview["tenants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tenant| tenant["id"] == "red")
        .unwrap()
        .clone();
    assert_eq!(red["isDefault"], true);
    assert_eq!(red["effective"]["transparent"], false);
    assert_eq!(red["effective"]["source"]["providerPriority"], "instance");
    assert_eq!(overview["profiles"], serde_json::json!([]));

    // Turning the prefix back on restores the provider rows.
    assert_eq!(
        put_routing(serde_json::json!({"transparent":true})).await.0,
        StatusCode::OK
    );
    assert_eq!(
        listed_ids().await,
        ["alpha-api/shared-model", "beta-api/shared-model"]
    );

    gateway_task.abort();
    alpha_task.abort();
    beta_task.abort();
}
