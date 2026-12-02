// The OpenAI-format video of nanogpt (legacy `openai-video`): a nanogpt chat
// account posts the model, the prompt and a numeric duration to the video
// endpoint at its origin with its chat key and answers the provider's videos.
// Google Flow presents the Antigravity credential: without an agy account it
// answers the legacy missing-credentials 400.
#[tokio::test]
async fn nanogpt_chat_accounts_generate_openai_format_videos() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("nanogpt.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    type Seen = Arc<Mutex<Vec<(Option<String>, String)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    let app = Router::new().route(
        "/api/v1/video/generations",
        post(move |headers: HeaderMap, body: Bytes| {
            let seen = recorded.clone();
            async move {
                let key = headers
                    .get("authorization")
                    .map(|value| value.to_str().unwrap().to_owned());
                seen.lock()
                    .unwrap()
                    .push((key, String::from_utf8(body.to_vec()).unwrap()));
                Json(serde_json::json!({
                    "created":7,
                    "data":[{"url":"https://cdn.example/n.mp4"}]
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/nano"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"nanogpt",
                "upstream_url":format!("http://{address}/api/v1/chat/completions"),
                "api_key":"nanogpt-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let video_key = "nanogpt-video-key-1234567890123456789012";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/nanogpt-video"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"nanogpt-video","api_key":video_key,
                "allowed_endpoints":["video"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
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

    let (status, video) = generate(serde_json::json!({
        "model":"nanogpt/veo-3","prompt":"a fox","duration":5
    }))
    .await;
    assert_eq!(status, StatusCode::OK, "{video}");
    assert_eq!(video["created"], 7);
    assert_eq!(
        video["data"],
        serde_json::json!([{"url":"https://cdn.example/n.mp4"}])
    );
    assert_eq!(
        seen.lock().unwrap().clone(),
        [(
            Some("Bearer nanogpt-secret".to_owned()),
            r#"{"model":"veo-3","prompt":"a fox","duration":5}"#.to_owned()
        )]
    );
    let (status, flow) = generate(serde_json::json!({
        "model":"flow/veo-3.1-generate","prompt":"a fox"
    }))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{flow}");
    assert_eq!(
        flow["error"]["message"],
        "No credentials for video provider: googleflow"
    );

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
