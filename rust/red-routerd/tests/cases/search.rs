// Legacy POST /v1/search: auto-select takes the cheapest provider with an
// account (Serper here) and fails over to the next one (Brave) on a retriable
// failure; the answer is cached for the provider's TTL, so an identical
// request is served without a provider call and with zero usage. A
// provider failure cools its account down, the schema answers the first
// field's message, and the endpoint category gates the route.
#[tokio::test]
async fn search_accounts_fail_over_and_cache_like_the_legacy_route() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("search.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let serper_bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let brave_queries = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let app = Router::new()
        .route(
            "/serper/search",
            post({
                let seen = serper_bodies.clone();
                move |Json(body): Json<serde_json::Value>| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(body);
                        (StatusCode::INTERNAL_SERVER_ERROR, "upstream down")
                    }
                }
            }),
        )
        .route(
            "/brave/web/search",
            get({
                let seen = brave_queries.clone();
                move |uri: axum::http::Uri, headers: HeaderMap| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push((
                            uri.query().unwrap_or_default().to_owned(),
                            headers
                                .get("x-subscription-token")
                                .map(|value| value.to_str().unwrap().to_owned())
                                .unwrap_or_default(),
                        ));
                        Json(serde_json::json!({"web":{"results":[
                            {"title":"Rust","url":"https://www.rust-lang.org/learn?x=1",
                             "description":"A language","page_age":"2026-01-01"}
                        ]}}))
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider, path, key) in [
        ("serper", "serper-search", "serper", "serper-secret"),
        ("brave", "brave-search", "brave", "brave-secret"),
    ] {
        let response = client
            .put(format!("{base}/api/admin/providers/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":provider,
                "upstream_url":format!("http://{address}/{path}"),
                "api_key":key
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    }
    let keys = [
        (
            "searcher",
            "search-key-1234567890123456789",
            serde_json::json!(["search"]),
        ),
        (
            "chatter",
            "search-chat-key-12345678901234",
            serde_json::json!(["chat"]),
        ),
    ];
    for (id, secret, endpoints) in &keys {
        let response = client
            .put(format!("{base}/api/admin/client-keys/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":id,"api_key":secret,"scopes":["inference:chat"],"allowed_endpoints":endpoints
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    }
    let (searcher, chatter) = (keys[0].1, keys[1].1);
    let search = |key: &'static str, body: serde_json::Value| {
        let request = client
            .post(format!("{base}/v1/search"))
            .bearer_auth(key)
            .json(&body);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let body: serde_json::Value = response.json().await.unwrap();
            (status, body)
        }
    };

    // Serper is the cheapest provider with an account; its 500 fails over to Brave.
    let (status, body) = search(searcher, serde_json::json!({"query":"  rust   lang "})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["id"].as_str().unwrap().starts_with("search-"),
        "{body}"
    );
    assert_eq!(body["provider"], "brave-search");
    assert_eq!(body["query"], "rust lang");
    assert_eq!(body["cached"], false);
    assert_eq!(
        body["usage"],
        serde_json::json!({"queries_used":1,"search_cost_usd":0.005})
    );
    assert_eq!(body["results"][0]["display_url"], "rust-lang.org/learn");
    assert_eq!(body["results"][0]["snippet"], "A language");
    assert_eq!(
        serper_bodies.lock().unwrap().as_slice(),
        [serde_json::json!({"q":"rust lang","num":5})]
    );
    assert_eq!(
        brave_queries.lock().unwrap().as_slice(),
        [("q=rust+lang&count=5".to_owned(), "brave-secret".to_owned())]
    );

    // Serper's 500 cooled its account down, so the next request selects
    // Brave directly (a different cache key, like the legacy route), and an
    // identical request after it is answered from the cache, without usage.
    let (status, body) = search(searcher, serde_json::json!({"query":"rust lang"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"], "brave-search");
    assert_eq!(body["cached"], false);
    assert_eq!(serper_bodies.lock().unwrap().len(), 1);
    assert_eq!(brave_queries.lock().unwrap().len(), 2);
    let (status, body) = search(searcher, serde_json::json!({"query":"rust lang"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["cached"], true);
    assert_eq!(
        body["usage"],
        serde_json::json!({"queries_used":0,"search_cost_usd":0})
    );
    assert_eq!(serper_bodies.lock().unwrap().len(), 1);
    assert_eq!(brave_queries.lock().unwrap().len(), 2);

    // Serper's 500 cooled its account down, so an explicit request for it
    // answers the legacy rate-limited 429 without calling it.
    let (status, body) = search(
        searcher,
        serde_json::json!({"query":"other","provider":"serper"}),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("[serper-search] All accounts rate limited (reset after "),
        "{body}"
    );
    assert_eq!(serper_bodies.lock().unwrap().len(), 1);

    // The legacy refusals.
    for (body, status, message) in [
        (
            serde_json::json!({"query":""}),
            StatusCode::BAD_REQUEST,
            "query: Query is required",
        ),
        (
            serde_json::json!({"query":"q","model":"search-combo"}),
            StatusCode::BAD_REQUEST,
            "Configured search-combo routing is not available",
        ),
        (
            serde_json::json!({"query":"q","provider":"nope"}),
            StatusCode::BAD_REQUEST,
            "Unknown search provider: nope",
        ),
        (
            serde_json::json!({"query":"q","provider":"exa","search_type":"news"}),
            StatusCode::BAD_REQUEST,
            "No credentials configured for search provider: exa-search. Add an API key for \"exa-search\" in the dashboard.",
        ),
    ] {
        let (got, answer) = search(searcher, body).await;
        assert_eq!(got, status, "{answer}");
        assert_eq!(answer["error"]["message"], message, "{answer}");
    }
    let (status, body) = search(chatter, serde_json::json!({"query":"q"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"]["message"],
        "Endpoint category \"search\" is not allowed for this API key"
    );

    // The provider catalog.
    let catalog: serde_json::Value = client
        .get(format!("{base}/v1/search"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(catalog["object"], "list");
    assert_eq!(catalog["data"][0]["id"], "serper-search");
    assert_eq!(
        catalog["data"][0]["search_types"],
        serde_json::json!(["web", "news"])
    );

    // Legacy enforceApiKeyPolicy(request, "search"): the key's model
    // allowlist applies to the route's model id, while its pinned provider
    // accounts do not narrow the route's credentials.
    for (id, secret, models, pinned) in [
        (
            "search-model",
            "search-model-key-12345678901234",
            serde_json::json!(["search"]),
            serde_json::json!(["serper"]),
        ),
        (
            "search-other",
            "search-other-key-12345678901234",
            serde_json::json!(["openai/*"]),
            serde_json::json!([]),
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/client-keys/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":id,"api_key":secret,"scopes":["inference:chat"],
                "allowed_endpoints":["search"],"allowed_models":models,
                "allowed_provider_ids":pinned
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    }
    let allowed = client
        .post(format!("{base}/v1/search"))
        .bearer_auth("search-model-key-12345678901234")
        .json(&serde_json::json!({"query":"policy check","provider":"brave"}))
        .send()
        .await
        .unwrap();
    let status = allowed.status();
    let answer: serde_json::Value = allowed.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["provider"], "brave-search");
    let refused = client
        .post(format!("{base}/v1/search"))
        .bearer_auth("search-other-key-12345678901234")
        .json(&serde_json::json!({"query":"policy check","provider":"brave"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let answer: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(
        answer["error"]["message"],
        "Model \"search\" is not allowed for this API key"
    );

    gateway_task.abort();
    provider_task.abort();
}
