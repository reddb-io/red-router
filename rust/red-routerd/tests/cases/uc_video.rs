// UC video on the uc-direct REST path (legacy `uc-video` with a `uai_` key):
// a UC media account holds that key, the synchronous video route submits the
// legacy body with `X-api-key` and polls the job's `status_url` until the
// video; a UC web session is refused when the account is configured.
#[tokio::test]
async fn a_uc_direct_account_generates_videos() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("uc-video.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (method, path, x-api-key, body)
    type Seen = Arc<Mutex<Vec<(String, String, Option<String>, serde_json::Value)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().fallback(
        move |method: axum::http::Method, uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
            let seen = recorder.clone();
            async move {
                seen.lock().unwrap().push((
                    method.to_string(),
                    uri.path().to_owned(),
                    headers
                        .get("x-api-key")
                        .map(|value| value.to_str().unwrap().to_owned()),
                    serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
                ));
                if method == axum::http::Method::POST {
                    Json(serde_json::json!({
                        "status":"queued","id":"job-1",
                        "status_url":format!("http://{address}/api/v1/videos/generations/job-1")
                    }))
                } else {
                    Json(serde_json::json!({
                        "status":"completed","data":[{"url":"https://cdn.example/v.mp4"}]
                    }))
                }
            }
        },
    );
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let configure = |key: &'static str| {
        let request = client
            .put(format!("{base}/api/admin/providers/uc-1"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"uc",
                "upstream_url":format!("http://{address}/api/v1"),
                "api_key":key
            }));
        async move { request.send().await.unwrap().status() }
    };
    assert_eq!(
        configure("clerk-session-cookie").await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(configure("uai_sk_live_secret").await, StatusCode::OK);
    let key = "uc-video-key-123456789012345678901234567";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/uc-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"uc","api_key":key}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let answer = client
        .post(format!("{base}/v1/videos/generations"))
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model":"uc/i2v-turbo","prompt":" a cat ","duration":5,
            "image_url":"https://img.example/cat.png","poll_interval_ms":10
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let body: serde_json::Value = answer.json().await.unwrap();
    assert_eq!(
        body["data"][0]["url"], "https://cdn.example/v.mp4",
        "{body}"
    );
    assert_eq!(body["data"][0]["format"], "mp4");
    assert_eq!(body["data"][0]["status"], "completed");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(
        seen[0],
        (
            "POST".to_owned(),
            "/api/v1/videos/generations".to_owned(),
            Some("uai_sk_live_secret".to_owned()),
            serde_json::json!({
                "model":"i2v-turbo","prompt":"a cat","duration":5,
                "image":"https://img.example/cat.png"
            })
        )
    );
    assert_eq!(seen[1].0, "GET");
    assert_eq!(seen[1].1, "/api/v1/videos/generations/job-1");
    assert_eq!(seen[1].2.as_deref(), Some("uai_sk_live_secret"));

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
