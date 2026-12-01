// The legacy authz pipeline authenticates a client API request before its media
// route reads the body, and enforceApiKeyPolicy runs after the route's body
// validation: a missing or unknown key answers 401 before any body check, and
// a known key outside the endpoint category still sees the body refusal first.
#[tokio::test]
async fn media_routes_authenticate_before_their_body_checks() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("media-order.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let chat_key = "chat-only-key-123456789012345678901234567";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/chat-only"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Chat only","api_key":chat_key,
                "scopes":["inference:chat"],
                "allowed_endpoints":["chat"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let invalid_bodies = [
        ("/v1/audio/speech", "application/json", "{not json"),
        ("/v1/moderations", "application/json", "{not json"),
        ("/v1/audio/translations", "text/plain", "not a form"),
        ("/v1/audio/transcriptions", "text/plain", "not a form"),
        ("/v1/images/edits", "application/json", "{not json"),
    ];
    for (path, content_type, body) in invalid_bodies {
        for key in [None, Some("unknown-key-1234567890123456789012345678")] {
            let mut request = client
                .post(format!("{base}{path}"))
                .header(header::CONTENT_TYPE, content_type)
                .body(body);
            if let Some(key) = key {
                request = request.bearer_auth(key);
            }
            let response = request.send().await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{path} {key:?}"
            );
        }
        let known = client
            .post(format!("{base}{path}"))
            .bearer_auth(chat_key)
            .header(header::CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(known.status(), StatusCode::BAD_REQUEST, "{path}");
    }
    // A valid body from a key outside the category meets the key policy.
    let speech = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(chat_key)
        .json(&serde_json::json!({"model":"openai/tts-1","input":"hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), StatusCode::FORBIDDEN);
    gateway_task.abort();
}
