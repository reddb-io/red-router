// Transcription provider formats (legacy handleAudioTranscription branches):
// a transcription-only Rev AI account runs the job exchange at its own API
// base, and a speech-only Deepgram account transcribes at `/v1/listen` beside
// its `/v1/speak`, each answering like the legacy handler.
#[tokio::test]
async fn provider_formats_transcribe_through_their_legacy_exchanges() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("stt-formats.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (method, path and query, authorization, content type, body)
    type Seen = Arc<Mutex<Vec<(String, String, Option<String>, Option<String>, Vec<u8>)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let app = Router::new().fallback(
        move |method: axum::http::Method, uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
            let seen = recorder.clone();
            async move {
                let read = |name: header::HeaderName| {
                    headers
                        .get(name)
                        .map(|value| value.to_str().unwrap().to_owned())
                };
                seen.lock().unwrap().push((
                    method.to_string(),
                    uri.to_string(),
                    read(header::AUTHORIZATION),
                    read(header::CONTENT_TYPE),
                    body.to_vec(),
                ));
                let json = |status: StatusCode, body: &str| {
                    (
                        status,
                        [(header::CONTENT_TYPE, "application/json")],
                        body.to_owned(),
                    )
                };
                let bad = body.windows(5).any(|window| window == b"\"bad\"");
                match uri.path() {
                    "/rev/speechtotext/v1/jobs" if bad => json(
                        StatusCode::BAD_REQUEST,
                        r#"{"message":"unknown transcriber"}"#,
                    ),
                    "/rev/speechtotext/v1/jobs" => json(StatusCode::OK, r#"{"id":"j1"}"#),
                    "/rev/speechtotext/v1/jobs/j1" => {
                        json(StatusCode::OK, r#"{"status":"transcribed"}"#)
                    }
                    "/rev/speechtotext/v1/jobs/j1/transcript" => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/plain")],
                        "hello rev".to_owned(),
                    ),
                    "/dg/v1/listen" => json(
                        StatusCode::OK,
                        r#"{"results":{"channels":[{"alternatives":[{"transcript":"oi"}]}]}}"#,
                    ),
                    _ => json(StatusCode::NOT_FOUND, "{}"),
                }
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider, path, key) in [
        ("rv", "rev-ai", "/rev/speechtotext/v1", "rv-secret"),
        ("dg", "deepgram", "/dg/v1/speak", "dg-secret"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":format!("http://{address}{path}"),
                    "api_key":key
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{provider}"
        );
    }
    let key = "stt-format-client-key-12345678901234567890123";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/stt-formats"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"STT formats","api_key":key,
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let form = |model: &str, language: Option<&str>| {
        let mut form = Vec::new();
        form.extend_from_slice(
            format!("--st\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n")
                .as_bytes(),
        );
        if let Some(language) = language {
            form.extend_from_slice(
                format!(
                    "--st\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{language}\r\n"
                )
                .as_bytes(),
            );
        }
        form.extend_from_slice(
            b"--st\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3audio\r\n--st--\r\n",
        );
        form
    };
    let transcribe = |model: &'static str, language: Option<&'static str>| {
        client
            .post(format!("{base}/v1/audio/transcriptions"))
            .bearer_auth(key)
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=st")
            .body(form(model, language))
            .send()
    };
    let rev = transcribe("rev-ai/machine", None).await.unwrap();
    assert_eq!(rev.status(), StatusCode::OK);
    assert_eq!(
        rev.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"text":"hello rev"})
    );
    let refused = transcribe("rev-ai/bad", None).await.unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error":{"message":"unknown transcriber","code":400}})
    );
    let deepgram = transcribe("deepgram/nova-3", Some("pt")).await.unwrap();
    assert_eq!(deepgram.status(), StatusCode::OK);
    assert_eq!(
        deepgram.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"text":"oi","noSpeechDetected":false})
    );

    let seen = seen.lock().unwrap().clone();
    let paths: Vec<(&str, &str)> = seen
        .iter()
        .map(|(method, path, ..)| (method.as_str(), path.as_str()))
        .collect();
    assert_eq!(
        paths,
        [
            ("POST", "/rev/speechtotext/v1/jobs"),
            ("GET", "/rev/speechtotext/v1/jobs/j1"),
            ("GET", "/rev/speechtotext/v1/jobs/j1/transcript"),
            ("POST", "/rev/speechtotext/v1/jobs"),
            (
                "POST",
                "/dg/v1/listen?model=nova-3&smart_format=true&punctuate=true&language=pt"
            ),
        ]
    );
    // Rev AI: the bearer key and the job's media upload with its options.
    assert_eq!(seen[0].2.as_deref(), Some("Bearer rv-secret"));
    let content_type = seen[0].3.clone().unwrap();
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    assert_eq!(
        String::from_utf8(seen[0].4.clone()).unwrap(),
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"options\"\r\n\r\n{{\"transcriber\":\"machine\"}}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"media\"; filename=\"clip.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3audio\r\n--{boundary}--\r\n"
        )
    );
    // Deepgram: Token authentication and the raw audio.
    assert_eq!(seen[4].2.as_deref(), Some("Token dg-secret"));
    assert_eq!(seen[4].3.as_deref(), Some("audio/mpeg"));
    assert_eq!(seen[4].4, b"ID3audio");
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
