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

// Legacy executeSpeechCombo: a bare combo name on a media route serves it
// through the combo's targets, resolved for the media protocol whatever the
// combo's own protocol.
#[tokio::test]
async fn a_chat_combo_named_by_a_speech_request_serves_it_through_its_targets() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("media-combo.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    let app = Router::new().route(
        "/v1/audio/speech",
        post(move |body: axum::body::Bytes| {
            let recorded = recorded.clone();
            async move {
                recorded
                    .lock()
                    .unwrap()
                    .push(serde_json::from_slice(&body).unwrap());
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "audio/mpeg")],
                    b"ID3-combo".to_vec(),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, body) in [
        (
            "/api/admin/providers/oa",
            serde_json::json!({
                "provider":"openai",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"oa-secret"
            }),
        ),
        (
            "/api/admin/combos/voice-combo",
            serde_json::json!({
                "protocol":"openai",
                "strategy":"priority",
                "targets":[{"provider_id":"oa","model":"tts-1"}]
            }),
        ),
        (
            "/api/admin/client-keys/voice-client",
            serde_json::json!({
                "label":"Voice client","api_key":"voice-client-key-123456789012345678901",
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"],
                "allowed_provider_ids":["oa"]
            }),
        ),
    ] {
        let status = client
            .put(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    let speech = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth("voice-client-key-123456789012345678901")
        .json(&serde_json::json!({"model":"voice-combo","input":"hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), StatusCode::OK);
    assert_eq!(speech.bytes().await.unwrap().as_ref(), b"ID3-combo");
    assert_eq!(seen.lock().unwrap()[0]["model"], "tts-1");
    gateway_task.abort();
    provider_task.abort();
}
