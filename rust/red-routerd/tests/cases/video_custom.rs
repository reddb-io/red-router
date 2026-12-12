// Custom video models and video combos (legacy `resolveVideoModelTarget`,
// the `isCustomModel` branch of the video route and `executeVideoCombo`): a
// custom model that declares the `videos` endpoint generates on its node's
// account, through its `generationConfig.preset` job preset or the
// OpenAI-compatible endpoint beside the node's base URL, and a combo of
// video models answers with its first target that succeeds.
#[tokio::test]
async fn custom_video_models_and_video_combos_generate() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("video-custom.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    // Each provider request: the path, the credential header and the body.
    type Seen = Arc<Mutex<Vec<(String, String, String)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let credential = |headers: &HeaderMap, name: &str| {
        headers
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default()
    };
    let (videos, submitted, polled) = (seen.clone(), seen.clone(), seen.clone());
    let app = Router::new()
        .route(
            "/v1/videos/generations",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = videos.clone();
                async move {
                    let text = String::from_utf8(body.to_vec()).unwrap();
                    let broken = text.contains("\"broken\"");
                    let slow = text.contains("\"slow\"");
                    seen.lock().unwrap().push((
                        "/v1/videos/generations".to_owned(),
                        credential(&headers, "authorization"),
                        text,
                    ));
                    if slow {
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    }
                    if broken {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
                    }
                    Json(serde_json::json!({
                        "created":7,
                        "data":[{"url":"https://cdn.example/c.mp4"}]
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/v1/api/v1/{model}",
            post(
                move |Path(model): Path<String>, headers: HeaderMap, body: Bytes| {
                    let seen = submitted.clone();
                    async move {
                        seen.lock().unwrap().push((
                            format!("/v1/api/v1/{model}"),
                            credential(&headers, "x-api-key"),
                            String::from_utf8(body.to_vec()).unwrap(),
                        ));
                        Json(serde_json::json!({"request_id":"r1"}))
                    }
                },
            ),
        )
        .route(
            "/v1/api/v1/predictions/{id}/result",
            get(move |Path(id): Path<String>, headers: HeaderMap| {
                let seen = polled.clone();
                async move {
                    seen.lock().unwrap().push((
                        format!("/v1/api/v1/predictions/{id}/result"),
                        credential(&headers, "x-api-key"),
                        String::new(),
                    ));
                    Json(serde_json::json!({
                        "status":"completed",
                        "outputs":["https://cdn.example/m.mp4"]
                    }))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let put = |path: &str, body: serde_json::Value| {
        let request = client
            .put(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move { request.send().await.unwrap().status() }
    };
    // A custom compatible connection: a provider node and its account.
    assert_eq!(
        put(
            "/api/admin/provider-nodes/media-node",
            serde_json::json!({
                "name":"Media gateway",
                "prefix":"media-gw",
                "protocol":"openai",
                "base_url":format!("http://{address}/v1")
            })
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        put(
            "/api/admin/providers/media-account",
            serde_json::json!({"node_id":"media-node","api_key":"node-secret"})
        )
        .await,
        StatusCode::OK
    );
    // The custom models: the endpoints and the preset are part of the record.
    let model = |body: serde_json::Value| {
        let request = client
            .post(format!("{base}/api/admin/provider-models"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move {
            let answer = request.send().await.unwrap();
            let status = answer.status();
            (status, answer.json::<serde_json::Value>().await.unwrap())
        }
    };
    for id in ["plain", "broken", "slow"] {
        let (status, created) = model(serde_json::json!({
            "provider":"media-gw","metadata":{"id":id},"supported_endpoints":["videos"]
        }))
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(
            created["model"]["supported_endpoints"],
            serde_json::json!(["videos"])
        );
        assert_eq!(
            created["model"]["generation_preset"],
            serde_json::Value::Null
        );
    }
    let (status, created) = model(serde_json::json!({
        "provider":"media-gw","metadata":{"id":"mu"},
        "supported_endpoints":["videos"],"generation_preset":"muapi-video-job"
    }))
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["model"]["generation_preset"], "muapi-video-job");
    let (status, created) = model(serde_json::json!({
        "provider":"media-gw","metadata":{"id":"chat-only"}
    }))
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(
        created["model"]["supported_endpoints"],
        serde_json::json!([])
    );
    for refused in [
        serde_json::json!({"provider":"media-gw","metadata":{"id":"odd"},"supported_endpoints":["holograms"]}),
        serde_json::json!({"provider":"media-gw","metadata":{"id":"odd"},"generation_preset":"nope"}),
    ] {
        let (status, answer) = model(refused).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }
    let video_key = "custom-video-key-12345678901234567890123";
    assert_eq!(
        put(
            "/api/admin/client-keys/custom-video",
            serde_json::json!({
                "label":"custom-video","api_key":video_key,
                "allowed_endpoints":["video"]
            })
        )
        .await,
        StatusCode::OK
    );
    for (id, models) in [
        ("video-combo", &["slow", "broken", "plain"][..]),
        ("video-broken", &["broken"][..]),
        ("video-chat", &["chat-only"][..]),
    ] {
        let targets: Vec<serde_json::Value> = models
            .iter()
            .map(|model| serde_json::json!({"provider_id":"media-account","model":model}))
            .collect();
        assert_eq!(
            put(
                &format!("/api/admin/combos/{id}"),
                serde_json::json!({"strategy":"priority","fallback":true,"targets":targets})
            )
            .await,
            StatusCode::OK,
            "{id}"
        );
    }
    let generate = |body: serde_json::Value| {
        let request = client
            .post(format!("{base}/v1/videos/generations"))
            .bearer_auth(video_key)
            .json(&body);
        async move {
            let answer = request.send().await.unwrap();
            let status = answer.status();
            (status, answer.json::<serde_json::Value>().await.unwrap())
        }
    };
    let take = || std::mem::take(&mut *seen.lock().unwrap());
    let bearer = "Bearer node-secret".to_owned();
    let openai = |model: &str| {
        (
            "/v1/videos/generations".to_owned(),
            bearer.clone(),
            format!(r#"{{"model":"{model}","prompt":"a fox"}}"#),
        )
    };

    // No preset: the OpenAI-compatible endpoint beside the node's base URL,
    // by the node's prefix or by its legacy id.
    for requested in ["media-gw/plain", "media-node/plain"] {
        let (status, video) =
            generate(serde_json::json!({"model":requested,"prompt":"a fox"})).await;
        assert_eq!(status, StatusCode::OK, "{video}");
        assert_eq!(video["created"], 7);
        assert_eq!(
            video["data"],
            serde_json::json!([{"url":"https://cdn.example/c.mp4"}])
        );
        assert_eq!(take(), [openai("plain")], "{requested}");
    }
    // The muapi preset: the raw key header, the model in the path and the
    // job polled to its video.
    let (status, video) = generate(serde_json::json!({
        "model":"media-gw/mu","prompt":"a fox","poll_interval_ms":1
    }))
    .await;
    assert_eq!(status, StatusCode::OK, "{video}");
    assert_eq!(
        video["data"],
        serde_json::json!([{"url":"https://cdn.example/m.mp4","format":"mp4"}])
    );
    assert_eq!(
        take(),
        [
            (
                "/v1/api/v1/mu".to_owned(),
                "node-secret".to_owned(),
                r#"{"prompt":"a fox"}"#.to_owned()
            ),
            (
                "/v1/api/v1/predictions/r1/result".to_owned(),
                "node-secret".to_owned(),
                String::new()
            )
        ]
    );
    // A custom model without the videos endpoint is no video model, and a
    // custom video model needs a prompt.
    let (status, refused) =
        generate(serde_json::json!({"model":"media-gw/chat-only","prompt":"a fox"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "Invalid video model: media-gw/chat-only. Use format: provider/model"
    );
    let (status, refused) = generate(serde_json::json!({"model":"media-gw/plain"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["error"]["message"], "Prompt is required");
    assert!(take().is_empty());

    // A video combo starts its targets together: the slow one and the
    // failing one do not hold back the one that answers.
    let started = std::time::Instant::now();
    let (status, video) =
        generate(serde_json::json!({"model":"video-combo","prompt":"a fox"})).await;
    assert_eq!(status, StatusCode::OK, "{video}");
    assert_eq!(
        video["data"],
        serde_json::json!([{"url":"https://cdn.example/c.mp4"}])
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "the combo waited for its slow target"
    );
    let raced = take();
    assert!(raced.contains(&openai("plain")), "{raced:?}");
    // Every target failed: the last failure, named by its provider.
    let (status, failed) =
        generate(serde_json::json!({"model":"video-broken","prompt":"a fox"})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failed}");
    assert_eq!(failed["error"]["message"], "[media-gw] boom");
    assert!(take().contains(&openai("broken")));
    // A combo without a video model.
    let (status, refused) =
        generate(serde_json::json!({"model":"video-chat","prompt":"a fox"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "No video-capable targets in combo \"video-chat\""
    );

    // The model list types a custom model by its endpoints (legacy
    // `classifyModelSupportedEndpoints`); a chat-only one stays a chat row.
    // Provider models are listed for a key that may use chat, so the list is
    // read with a key without an endpoint restriction.
    let list_key = "custom-video-list-key-12345678901234567890";
    assert_eq!(
        put(
            "/api/admin/client-keys/custom-video-list",
            serde_json::json!({"label":"custom-video-list","api_key":list_key})
        )
        .await,
        StatusCode::OK
    );
    let listed: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(list_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = |id: &str| {
        listed["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} is not listed: {listed}"))
    };
    let plain = row("media-gw/plain");
    assert_eq!(plain["type"], "video", "{plain}");
    assert_eq!(plain["supported_endpoints"], serde_json::json!(["videos"]));
    let chat = row("media-gw/chat-only");
    assert_eq!(chat["type"], "chat", "{chat}");
    assert!(chat.get("supported_endpoints").is_none(), "{chat}");

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}

// A key cannot escape a cooldown through an ungranted account of the same
// provider. An unrelated key must not learn that a restricted account exists.
#[tokio::test]
async fn media_cooldowns_preserve_connection_grants_and_retry_after() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("media-cooldown.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let put = |path: &str, body: serde_json::Value| {
        let request = client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move { request.send().await.unwrap().status() }
    };
    assert_eq!(put("provider-nodes/media-node",serde_json::json!({
        "name":"Media", "prefix":"media-gw", "protocol":"openai","base_url":"http://127.0.0.1:9/v1"
    })).await,StatusCode::OK);
    for suffix in ["cold", "free"] {
        assert_eq!(
            put(
                &format!("providers/custom-{suffix}"),
                serde_json::json!({
                    "node_id":"media-node", "api_key":format!("custom-{suffix}-secret")
                })
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(put(&format!("providers/fal-{suffix}"),serde_json::json!({
            "provider":"fal-ai","upstream_url":"http://127.0.0.1:9/fal","api_key":format!("fal-{suffix}-secret")
        })).await,StatusCode::OK);
    }
    assert_eq!(put("providers/elsewhere",serde_json::json!({
        "provider":"openai", "api_key":"unrelated-secret","upstream_url":"http://127.0.0.1:9/v1/chat/completions"
    })).await,StatusCode::OK);
    assert_eq!(client.post(format!("{base}/api/admin/provider-models")).bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"provider":"media-gw","metadata":{"id":"clip"},"supported_endpoints":["videos"]}))
        .send().await.unwrap().status(),StatusCode::OK);

    let limited = "media-limited-key-1234567890123456789012";
    let unrelated = "media-unrelated-key-12345678901234567890";
    for (name, key, grants) in [
        (
            "limited",
            limited,
            serde_json::json!(["custom-cold", "fal-cold"]),
        ),
        ("unrelated", unrelated, serde_json::json!(["elsewhere"])),
    ] {
        assert_eq!(
            put(
                &format!("client-keys/{name}"),
                serde_json::json!({
                    "label":name, "api_key":key, "allowed_provider_ids":grants
                })
            )
            .await,
            StatusCode::OK
        );
    }
    gateway_task.abort();

    // Load an existing cooldown, exactly like a second router replica.
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let until = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 3_600_000;
    for id in ["custom-cold", "fal-cold"] {
        sqlx::query("INSERT INTO redrouter_provider_availability (provider_id,cooldown_until_unix_ms,backoff_level,last_status,model_lockouts_json,revision) VALUES (?, ?,1,429,'[]',1) ON CONFLICT (provider_id) DO UPDATE SET cooldown_until_unix_ms=excluded.cooldown_until_unix_ms,backoff_level=1,last_status=429")
            .bind(id).bind(i64::try_from(until).unwrap()).execute(&pool).await.unwrap();
    }
    pool.close().await;
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    for (path, model, provider, missing) in [
        ("videos/generations", "media-gw/clip", "media-gw", 400),
        ("images/edits", "media-node/edit", "media-node", 400),
        ("videos/generations", "veo3.1/lite", "fal-ai", 400),
        ("music/generations", "ace-step", "fal-ai", 400),
        ("images/edits", "fal-ai/fal-ai/flux-2-flex", "fal-ai", 401),
    ] {
        let mut payload = serde_json::json!({"model":model,"prompt":"dawn"});
        if path == "images/edits" {
            payload["image"] = serde_json::json!("data:image/png;base64,AQID");
        }
        for (key, expected) in [(limited, 429), (unrelated, missing)] {
            let response = client
                .post(format!("{base}/v1/{path}"))
                .bearer_auth(key)
                .json(&payload)
                .send()
                .await
                .unwrap();
            let status = response.status().as_u16();
            let retry = response
                .headers()
                .get("retry-after")
                .map(|v| v.to_str().unwrap().parse::<u64>().unwrap());
            let body: serde_json::Value = response.json().await.unwrap();
            assert_eq!(status, expected, "{path} {model}: {body}");
            if key == limited {
                assert!(retry.is_some_and(|s| s > 0));
                assert_eq!(body["error"]["retry_after"].as_u64(), retry);
                assert!(body["error"]["reset_at"].is_string());
                assert!(
                    body["error"]["message"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!(
                            "[{provider}] All accounts rate limited (reset after "
                        )),
                    "{model}: {body}"
                );
            } else {
                assert!(retry.is_none());
                assert!(
                    body["error"]["message"]
                        .as_str()
                        .unwrap()
                        .starts_with("No credentials for"),
                    "{body}"
                );
            }
        }
    }
    gateway_task.abort();
    database.close().await.unwrap();
}
