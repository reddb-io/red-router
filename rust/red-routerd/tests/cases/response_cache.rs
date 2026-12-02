// Legacy exact-match response cache (`semanticCache.ts`, `checkSemanticCache`):
// with the cache on, a `temperature: 0` non-streaming answer is stored per
// client key and served again without an upstream call, unless the client
// bypasses or refuses the store or the answer was cut short.
#[tokio::test]
async fn deterministic_answers_are_served_from_the_response_cache_per_key() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("response-cache.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let counted = counted.clone();
            async move {
                let number = counted.fetch_add(1, Ordering::SeqCst) + 1;
                let finish = if body["max_tokens"] == 1 { "length" } else { "stop" };
                if body["stream"] == true {
                    let first = serde_json::json!({
                        "id": format!("chat-{number}"), "object": "chat.completion.chunk", "created": 1,
                        "model": body["model"],
                        "choices": [{"index":0,"delta":{"role":"assistant","content":format!("stream {number}")},"finish_reason":null}]
                    });
                    let last = serde_json::json!({
                        "id": format!("chat-{number}"), "object": "chat.completion.chunk", "created": 1,
                        "model": body["model"],
                        "choices": [{"index":0,"delta":{},"finish_reason":finish}],
                        "usage": {"prompt_tokens":2,"completion_tokens":3,"total_tokens":5}
                    });
                    return (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n"),
                    )
                        .into_response();
                }
                Json(serde_json::json!({
                    "id": format!("chat-{number}"),
                    "object": "chat.completion",
                    "model": body["model"],
                    "choices": [{"index":0,"message":{"role":"assistant","content":format!("answer {number}")},"finish_reason":finish}],
                    "usage": {"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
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
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/cache-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"cache-api","upstream_url":upstream,"api_key":"cache-account-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let first_key = "response-cache-first-key-123456789";
    let second_key = "response-cache-second-key-12345678";
    for (id, key) in [("cache-first", first_key), ("cache-second", second_key)] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "label":id,"api_key":key,"scopes":["inference:chat"],
                    "allowed_models":["cache-api/model-1"]
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let body = |content: &str, temperature: f64| {
        serde_json::json!({
            "model":"cache-api/model-1",
            "temperature":temperature,
            "messages":[{"role":"user","content":content}]
        })
    };
    let send = |base: String,
                key: &'static str,
                body: serde_json::Value,
                headers: Vec<(&'static str, &'static str)>| {
        let client = client.clone();
        async move {
            let mut request = client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(key)
                .json(&body);
            for (name, value) in headers {
                request = request.header(name, value);
            }
            let response = request.send().await.unwrap();
            let status = response.status();
            let cache = response
                .headers()
                .get("x-omniroute-cache")
                .map(|value| value.to_str().unwrap().to_owned());
            let saved = response
                .headers()
                .get("x-omniroute-savings-tokens")
                .map(|value| value.to_str().unwrap().to_owned());
            let reply: serde_json::Value = response.json().await.unwrap();
            (
                status,
                cache,
                saved,
                reply["choices"][0]["message"]["content"].clone(),
            )
        }
    };
    let settle = || tokio::time::sleep(Duration::from_millis(300));

    // Off by default: every request goes upstream.
    for _ in 0..2 {
        let (status, cache, _, _) = send(base.clone(), first_key, body("hello", 0.0), vec![]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache, None);
    }
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(
        client
            .put(format!("{base}/api/admin/global-settings/response_cache"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // A miss is stored, then served without the upstream.
    let (_, cache, _, first) = send(base.clone(), first_key, body("hello", 0.0), vec![]).await;
    assert_eq!(cache, None);
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    settle().await;
    let (status, cache, saved, again) =
        send(base.clone(), first_key, body("hello", 0.0), vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cache.as_deref(), Some("HIT"));
    assert_eq!(saved.as_deref(), Some("2"));
    assert_eq!(again, first);
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    // Another client key has its own entries.
    let (_, cache, _, _) = send(base.clone(), second_key, body("hello", 0.0), vec![]).await;
    assert_eq!(cache, None);
    assert_eq!(hits.load(Ordering::SeqCst), 4);

    // Only an explicit temperature 0 is cached.
    for _ in 0..2 {
        let (_, cache, _, _) = send(base.clone(), first_key, body("warm", 0.5), vec![]).await;
        assert_eq!(cache, None);
        settle().await;
    }
    assert_eq!(hits.load(Ordering::SeqCst), 6);

    // The client can bypass the cache, or refuse the store.
    let (_, cache, _, _) = send(
        base.clone(),
        first_key,
        body("hello", 0.0),
        vec![("cache-control", "no-cache")],
    )
    .await;
    assert_eq!(cache, None);
    assert_eq!(hits.load(Ordering::SeqCst), 7);
    let (_, cache, _, _) = send(
        base.clone(),
        first_key,
        body("private", 0.0),
        vec![("x-omniroute-cache-no-store", "true")],
    )
    .await;
    assert_eq!(cache, None);
    settle().await;
    let (_, cache, _, _) = send(base.clone(), first_key, body("private", 0.0), vec![]).await;
    assert_eq!(cache, None);
    assert_eq!(hits.load(Ordering::SeqCst), 9);

    // An answer cut short by the output limit is not stored.
    let mut truncated = body("long", 0.0);
    truncated["max_tokens"] = 1.into();
    for _ in 0..2 {
        let (_, cache, _, _) = send(base.clone(), first_key, truncated.clone(), vec![]).await;
        assert_eq!(cache, None);
        settle().await;
    }
    assert_eq!(hits.load(Ordering::SeqCst), 11);

    // The SQLite tier survives a restart.
    let restarted = ControlPlane::new(
        Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap()),
        ADMIN_KEY,
        STORAGE_KEY,
        true,
    )
    .await
    .unwrap();
    let (restarted_base, restarted_task) = gateway(restarted).await;
    let (status, cache, _, replay) = send(
        restarted_base.clone(),
        first_key,
        body("hello", 0.0),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cache.as_deref(), Some("HIT"));
    assert_eq!(replay, first);
    assert_eq!(hits.load(Ordering::SeqCst), 11);

    // Chat streams share the entries: a stored completion replays as SSE,
    // and a streamed answer is folded and stored for the next request.
    let stream = |content: &str| {
        let mut streamed = body(content, 0.0);
        streamed["stream"] = true.into();
        let request = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(first_key)
            .json(&streamed);
        async move {
            let response = request.send().await.unwrap();
            let cache = response
                .headers()
                .get("x-omniroute-cache")
                .map(|value| value.to_str().unwrap().to_owned());
            let media = response
                .headers()
                .get(header::CONTENT_TYPE)
                .map(|value| value.to_str().unwrap().to_owned())
                .unwrap_or_default();
            (cache, media, response.text().await.unwrap())
        }
    };
    let (cache, media, text) = stream("hello").await;
    assert_eq!(cache.as_deref(), Some("HIT"));
    assert!(media.starts_with("text/event-stream"), "{media}");
    assert!(text.contains(first.as_str().unwrap()), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");
    assert_eq!(hits.load(Ordering::SeqCst), 11);
    let (cache, _, text) = stream("streamed").await;
    assert_eq!(cache, None);
    assert!(text.contains("stream 12"), "{text}");
    assert_eq!(hits.load(Ordering::SeqCst), 12);
    settle().await;
    let (status, cache, saved, folded) =
        send(base.clone(), first_key, body("streamed", 0.0), vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cache.as_deref(), Some("HIT"));
    assert!(saved.is_some());
    assert_eq!(folded, "stream 12");
    assert_eq!(hits.load(Ordering::SeqCst), 12);

    // The legacy admin API: counters, the entry listing and invalidation.
    let admin = |method: reqwest::Method, path: &str| {
        let request = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            (status, response.json::<serde_json::Value>().await.unwrap())
        }
    };
    assert_eq!(
        client
            .get(format!("{base}/api/cache"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let (status, stats) = admin(reqwest::Method::GET, "/api/cache").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stats["config"]["semanticCacheEnabled"], true);
    let counters = &stats["semanticCache"];
    assert_eq!(counters["hits"], 4, "{stats}");
    assert_eq!(counters["misses"], 7, "{stats}");
    assert_eq!(counters["hitRate"], "36.4");
    assert!(counters["tokensSaved"].as_i64().unwrap() >= 6);
    assert_eq!(counters["dbEntries"], 4);
    let (_, page) = admin(
        reqwest::Method::GET,
        "/api/cache/entries?limit=2&sortBy=model&sortOrder=asc",
    )
    .await;
    assert_eq!(page["entries"].as_array().unwrap().len(), 2);
    assert_eq!(
        page["pagination"],
        serde_json::json!({"page":1,"limit":2,"total":4,"totalPages":2})
    );
    assert!(page["entries"][0].get("response_json").is_none());
    let (_, second) = admin(
        reqwest::Method::GET,
        // The dashboard reads the same listing under the admin prefix.
        "/api/admin/cache/entries?search=cache-second",
    )
    .await;
    assert_eq!(second["pagination"]["total"], 1);
    let signature = second["entries"][0]["signature"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        admin(
            reqwest::Method::DELETE,
            "/api/cache?model=cache-api/model-1&staleMs=10"
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        admin(reqwest::Method::DELETE, "/api/cache?staleMs=abc")
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let (_, deleted) = admin(
        reqwest::Method::DELETE,
        &format!(
            "/api/cache/entries?signature={}",
            url::form_urlencoded::byte_serialize(signature.as_bytes()).collect::<String>()
        ),
    )
    .await;
    assert_eq!(deleted, serde_json::json!({"ok":true,"deleted":1}));
    let (_, cleared) = admin(reqwest::Method::DELETE, "/api/cache").await;
    assert_eq!(cleared["scope"], "all");
    assert_eq!(cleared["cleared"], 3);
    let (_, stats) = admin(reqwest::Method::GET, "/api/admin/cache").await;
    assert_eq!(stats["semanticCache"]["hits"], 0);
    assert_eq!(stats["semanticCache"]["dbEntries"], 0);
    let (_, cache, _, _) = send(base.clone(), first_key, body("hello", 0.0), vec![]).await;
    assert_eq!(cache, None);
    assert_eq!(hits.load(Ordering::SeqCst), 13);

    // A key that opts out of the cache (legacy cache_default_mode bypass) is
    // never served from it nor stored into it.
    let bypass_key = "response-cache-bypass-key-123456789";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/cache-bypass"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"cache-bypass","api_key":bypass_key,"scopes":["inference:chat"],
                "allowed_models":["cache-api/model-1"],"response_cache_bypass":true
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for _ in 0..2 {
        let (_, cache, _, _) = send(base.clone(), bypass_key, body("hello", 0.0), vec![]).await;
        assert_eq!(cache, None);
        settle().await;
    }
    assert_eq!(hits.load(Ordering::SeqCst), 15);
    let (_, stats) = admin(reqwest::Method::GET, "/api/cache").await;
    assert_eq!(stats["semanticCache"]["dbEntries"], 1);

    gateway_task.abort();
    restarted_task.abort();
    upstream_task.abort();
}
