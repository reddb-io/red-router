// Media under native usage accounting (legacy calculateModalCost): an image
// answer is charged per image (`max(n, data.length)`), speech per UTF-16 input
// character, and a translation records its seconds at the legacy zero price.
#[tokio::test]
async fn native_accounting_charges_images_and_speech_and_records_translation_seconds() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("media-usage.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let pricing = sqlx::SqlitePool::connect(&url).await.unwrap();
    sqlx::query("INSERT INTO key_value(namespace,key,value) VALUES ('pricing','openai',?)")
        .bind(r#"{"dall-e-3":{"output_cost_per_image":0.04},"tts-1":{"input_cost_per_character":null,"output_cost_per_character":0.000015}}"#)
        .execute(&pricing)
        .await
        .unwrap();
    pricing.close().await;
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let app = Router::new()
        .route(
            "/v1/images/generations",
            post(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    br#"{"created":1,"data":[{"b64_json":"AAAA"},{"b64_json":"BBBB"}]}"#.to_vec(),
                )
            }),
        )
        .route(
            "/v1/audio/speech",
            post(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "audio/mpeg")],
                    b"ID3-speech-bytes".to_vec(),
                )
            }),
        )
        .route(
            "/v1/audio/translations",
            post(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    br#"{"text":"hello","usage":{"type":"duration","seconds":8.2}}"#.to_vec(),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/oa"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openai",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"oa-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let media_key = "media-usage-key-12345678901234567890123";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/media-usage"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Media usage","api_key":media_key,
                "scopes":["inference:images","inference:audio"],
                "allowed_endpoints":["images","audio"],
                "allowed_provider_ids":["oa"],
                "max_tokens_per_minute":80,
                "max_tokens_per_day":100,
                "reservation_tokens":10
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // Images: two returned for n = 1, the answer still normalized.
    let image = client
        .post(format!("{base}/v1/images/generations"))
        .bearer_auth(media_key)
        .json(&serde_json::json!({"model":"openai/dall-e-3","prompt":"a red fox","n":1}))
        .send()
        .await
        .unwrap();
    assert_eq!(image.status(), StatusCode::OK);
    let image: serde_json::Value = image.json().await.unwrap();
    assert_eq!(image["data"].as_array().unwrap().len(), 2);
    assert!(image["created"].as_u64().is_some());

    // Speech: the audio passes through, charged per UTF-16 character.
    let speech = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(media_key)
        .json(&serde_json::json!({"model":"openai/tts-1","input":"Hello, w\u{f6}rld \u{1f44b}"}))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), StatusCode::OK);
    assert_eq!(speech.bytes().await.unwrap().as_ref(), b"ID3-speech-bytes");

    // Translations: the seconds, at the legacy zero price.
    let mut form = Vec::new();
    form.extend_from_slice(
        b"--tr\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nopenai/whisper-1\r\n",
    );
    form.extend_from_slice(
        b"--tr\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3audio\r\n--tr--\r\n",
    );
    let translated = client
        .post(format!("{base}/v1/audio/translations"))
        .bearer_auth(media_key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=tr")
        .body(form)
        .send()
        .await
        .unwrap();
    assert_eq!(translated.status(), StatusCode::OK);
    assert_eq!(
        translated.json::<serde_json::Value>().await.unwrap()["text"],
        "hello"
    );

    let audit = sqlx::SqlitePool::connect(&url).await.unwrap();
    let rows: Vec<(String, String, i64, i64, i64, String)> = sqlx::query_as(
        "SELECT usage_kind,model,search_units,tokens_input + tokens_output + tokens_reasoning,amount_microusd,pricing_snapshot FROM redrouter_usage_ledger WHERE key_id='media-usage' ORDER BY usage_kind",
    )
    .fetch_all(&audit)
    .await
    .unwrap();
    audit.close().await;
    let summary: Vec<_> = rows
        .iter()
        .map(|row| (row.0.as_str(), row.2, row.3, row.4))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("image", 2, 0, 80_000),
            ("speech", 15, 0, 225),
            ("transcription", 9, 0, 0),
        ]
    );
    let snapshots: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| serde_json::from_str(&row.5).unwrap())
        .collect();
    assert_eq!(snapshots[0]["unit"], "image");
    assert_eq!(snapshots[0]["source"], "dashboard-user");
    assert_eq!(snapshots[1]["unit"], "character");
    assert_eq!(snapshots[1]["perUnit"], 0.000015);
    assert_eq!(snapshots[2]["unit"], "second");
    assert_eq!(snapshots[2]["source"], "legacy-free");

    gateway_task.abort();
    provider_task.abort();
}
