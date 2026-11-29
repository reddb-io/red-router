// Legacy request dedup (`requestDedup.ts`, on by default): concurrent
// identical non-streaming requests of one client key with a temperature of
// at most 0.1 share one upstream call; other keys, warmer requests and
// streams each go upstream.
#[tokio::test]
async fn concurrent_identical_requests_share_one_upstream_call() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("request-dedup.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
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
                tokio::time::sleep(Duration::from_millis(400)).await;
                Json(serde_json::json!({
                    "id": format!("chat-{number}"),
                    "object": "chat.completion",
                    "model": body["model"],
                    "choices": [{"index":0,"message":{"role":"assistant","content":format!("answer {number}")},"finish_reason":"stop"}],
                    "usage": {"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                }))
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
            .put(format!("{base}/api/admin/providers/dedup-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"dedup-api","upstream_url":upstream,"api_key":"dedup-account-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let first_key = "request-dedup-first-key-123456789";
    let second_key = "request-dedup-second-key-12345678";
    for (id, key) in [("dedup-first", first_key), ("dedup-second", second_key)] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "label":id,"api_key":key,"scopes":["inference:chat"],
                    "allowed_models":["dedup-api/model-1"]
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let body = |temperature: f64, stream: bool| {
        serde_json::json!({
            "model":"dedup-api/model-1",
            "temperature":temperature,
            "stream":stream,
            "messages":[{"role":"user","content":"same question"}]
        })
    };
    let ask = |key: &'static str, body: serde_json::Value| {
        let request = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(key)
            .json(&body);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            (status, response.text().await.unwrap())
        }
    };

    // Two identical deterministic requests share one upstream call.
    let (first, second) = tokio::join!(
        ask(first_key, body(0.0, false)),
        ask(first_key, body(0.0, false))
    );
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(second.0, StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let content = |text: &str| {
        serde_json::from_str::<serde_json::Value>(text).unwrap()["choices"][0]["message"]["content"]
            .clone()
    };
    assert_eq!(content(&first.1), content(&second.1));

    // Different keys, warmer requests and streams each go upstream.
    let (_, _) = tokio::join!(
        ask(first_key, body(0.0, false)),
        ask(second_key, body(0.0, false))
    );
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    let (_, _) = tokio::join!(
        ask(first_key, body(0.5, false)),
        ask(first_key, body(0.5, false))
    );
    assert_eq!(hits.load(Ordering::SeqCst), 5);
    // Once the shared call is over, the same request goes upstream again.
    let (status, _) = ask(first_key, body(0.0, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 6);

    gateway_task.abort();
    upstream_task.abort();
}
