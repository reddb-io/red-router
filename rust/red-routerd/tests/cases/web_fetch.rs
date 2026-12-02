// Legacy POST /v1/web/fetch: web fetch accounts (search-only providers) hold
// an API key and their provider's API base. Auto-select walks the legacy pool
// order and falls back on a quota answer, an explicit provider surfaces its own
// error, a model field negotiates the 9router answer, and the legacy refusals
// keep their messages. Such accounts are never chat targets and never appear in
// /v1/models.
#[tokio::test]
async fn web_fetch_accounts_serve_the_legacy_route_and_never_chat() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("web-fetch.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let firecrawl_hits = Arc::new(AtomicUsize::new(0));
    let jina_seen = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let tavily_seen = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let app = Router::new()
        .route(
            "/fc/v1/scrape",
            post({
                let hits = firecrawl_hits.clone();
                move || {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::PAYMENT_REQUIRED, "Payment required")
                    }
                }
            }),
        )
        .route(
            "/jina/{*target}",
            get({
                let seen = jina_seen.clone();
                move |uri: axum::http::Uri, headers: HeaderMap| {
                    let seen = seen.clone();
                    async move {
                        let header_text = |name: &str| {
                            headers
                                .get(name)
                                .map(|value| value.to_str().unwrap().to_owned())
                                .unwrap_or_default()
                        };
                        seen.lock().unwrap().push((
                            uri.path().to_owned(),
                            header_text("authorization"),
                            header_text("x-return-format"),
                        ));
                        Json(serde_json::json!({
                            "data":{"content":"jina body","title":"Jina Title","description":"About"}
                        }))
                    }
                }
            }),
        )
        .route(
            "/tavily/extract",
            post({
                let seen = tavily_seen.clone();
                move |Json(body): Json<serde_json::Value>| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(body);
                        Json(serde_json::json!({
                            "results":[{"raw_content":"tavily raw text","title":"Tavily Title"}]
                        }))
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
        ("fc", "firecrawl", "fc", "fc-secret"),
        ("jina", "jina-reader", "jina/", "jina-secret"),
        ("tav", "tavily-search", "tavily", "tavily-secret"),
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
    // A web fetch account keeps its API protocol.
    let refused = client
        .put(format!("{base}/api/admin/providers/fc-chat"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "provider":"firecrawl","protocol":"openai",
            "upstream_url":format!("http://{address}/fc"),"api_key":"fc-secret"
        }))
        .send()
        .await
        .unwrap();
    assert_ne!(refused.status(), StatusCode::OK);
    let keys = [
        (
            "fetcher",
            "web-fetch-key-12345678901234567",
            serde_json::json!(["web-fetch"]),
        ),
        (
            "chatter",
            "web-chat-key-123456789012345678",
            serde_json::json!(["chat"]),
        ),
        (
            "everything",
            "web-all-key-1234567890123456789",
            serde_json::json!([]),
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
    let (fetcher, chatter, everything) = (keys[0].1, keys[1].1, keys[2].1);
    let fetch = |key: Option<&'static str>, body: serde_json::Value| {
        let mut request = client.post(format!("{base}/v1/web/fetch")).json(&body);
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let cors = response
                .headers()
                .get("access-control-allow-methods")
                .map(|value| value.to_str().unwrap().to_owned());
            let body: serde_json::Value = response.json().await.unwrap();
            (status, cors, body)
        }
    };

    // Auto-select: Firecrawl answers a quota 402, so the pool moves on to
    // Jina Reader, which receives the encoded URL and its own key.
    let (status, cors, body) = fetch(
        Some(fetcher),
        serde_json::json!({"url":"https://example.com/page"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(cors.as_deref(), Some("POST, OPTIONS"));
    assert_eq!(
        body,
        serde_json::json!({
            "provider":"jina-reader","url":"https://example.com/page","content":"jina body",
            "links":[],"metadata":null,"screenshot_url":null
        })
    );
    assert_eq!(firecrawl_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        jina_seen.lock().unwrap().as_slice(),
        [(
            "/jina/https%3A%2F%2Fexample.com%2Fpage".to_owned(),
            "Bearer jina-secret".to_owned(),
            "markdown".to_owned()
        )]
    );

    // An explicit provider never falls back and surfaces its own error.
    let (status, _, body) = fetch(
        Some(fetcher),
        serde_json::json!({"url":"https://example.com/page","provider":"firecrawl"}),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(
        body,
        serde_json::json!({"error":{
            "message":"Firecrawl error 402: Payment required","type":"web_fetch_error"
        }})
    );

    // A 9router model negotiates the 9router answer: text travels as
    // markdown, the title is included and the content is limited.
    let (status, _, body) = fetch(
        Some(fetcher),
        serde_json::json!({
            "url":"https://example.com/page","model":"tavily/fetch","format":"text",
            "max_characters":6
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"], "tavily");
    assert_eq!(body["title"], "Tavily Title");
    assert_eq!(
        body["content"],
        serde_json::json!({"format":"text","text":"tavily","length":6})
    );
    assert_eq!(
        body["metadata"],
        serde_json::json!({"author":null,"published_at":null,"language":null})
    );
    assert!(body["metrics"]["upstream_latency_ms"].is_u64(), "{body}");
    assert_eq!(
        tavily_seen.lock().unwrap().as_slice(),
        [serde_json::json!({
            "api_key":"tavily-secret","urls":["https://example.com/page"],"extract_depth":"basic"
        })]
    );

    // The legacy refusals.
    for (body, status, message) in [
        (
            serde_json::json!({"url":"not a url"}),
            StatusCode::BAD_REQUEST,
            "Invalid request",
        ),
        (
            serde_json::json!({"url":"https://example.com","model":"nope/fetch"}),
            StatusCode::BAD_REQUEST,
            "Unknown or conflicting web-fetch model",
        ),
        (
            serde_json::json!({"url":"https://example.com","provider":"exa-search"}),
            StatusCode::BAD_REQUEST,
            "No credentials configured for web-fetch provider: exa-search. Add an API key for \"exa-search\" in the dashboard.",
        ),
    ] {
        let (got, _, answer) = fetch(Some(fetcher), body).await;
        assert_eq!(got, status, "{answer}");
        assert_eq!(answer["error"]["message"], message, "{answer}");
    }
    let (status, _, body) = fetch(
        Some(chatter),
        serde_json::json!({"url":"https://example.com"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"]["message"],
        "Endpoint category \"web-fetch\" is not allowed for this API key"
    );
    let (status, _, _) = fetch(None, serde_json::json!({"url":"https://example.com"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Web fetch accounts are never chat targets and never listed as models.
    let hits_before = firecrawl_hits.load(Ordering::SeqCst);
    for model in [
        "firecrawl/fetch",
        "jina-reader/fetch",
        "tavily-search/extract",
    ] {
        let response = chat_model(&client, &base, everything, model).await;
        assert_ne!(response.status(), StatusCode::OK, "{model}");
    }
    assert_eq!(firecrawl_hits.load(Ordering::SeqCst), hits_before);
    assert_eq!(jina_seen.lock().unwrap().len(), 1);
    let models: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(everything)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for model in models["data"].as_array().into_iter().flatten() {
        let id = model["id"].as_str().unwrap_or_default();
        assert!(
            !["firecrawl", "jina-reader", "tavily-search"]
                .iter()
                .any(|provider| id.starts_with(provider)),
            "{models}"
        );
    }

    // Legacy enforceApiKeyPolicy(request, "web-fetch"): the key's model
    // allowlist applies to the route's model id, while its pinned provider
    // accounts do not narrow the route's credentials.
    for (id, secret, models, pinned) in [
        (
            "web-fetch-model",
            "web-fetch-model-key-12345678901234",
            serde_json::json!(["web-fetch"]),
            serde_json::json!(["fc"]),
        ),
        (
            "web-fetch-other",
            "web-fetch-other-key-12345678901234",
            serde_json::json!(["openai/*"]),
            serde_json::json!([]),
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/client-keys/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":id,"api_key":secret,"scopes":["inference:chat"],
                "allowed_endpoints":["web-fetch"],"allowed_models":models,
                "allowed_provider_ids":pinned
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    }
    let allowed = client
        .post(format!("{base}/v1/web/fetch"))
        .bearer_auth("web-fetch-model-key-12345678901234")
        .json(&serde_json::json!({"url":"https://example.com/policy","provider":"jina-reader"}))
        .send()
        .await
        .unwrap();
    let status = allowed.status();
    let answer: serde_json::Value = allowed.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["provider"], "jina-reader");
    let refused = client
        .post(format!("{base}/v1/web/fetch"))
        .bearer_auth("web-fetch-other-key-12345678901234")
        .json(&serde_json::json!({"url":"https://example.com/policy","provider":"jina-reader"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let answer: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(
        answer["error"]["message"],
        "Model \"web-fetch\" is not allowed for this API key"
    );

    gateway_task.abort();
    provider_task.abort();
}
