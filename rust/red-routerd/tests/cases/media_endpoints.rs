// An OpenAI account serves speech, translations and moderations at the
// endpoints beside its chat URL (legacy audio and moderation registries):
// speech sends the legacy OpenAI-compatible body and passes the audio through,
// a translation upload is sent again as multipart for the routed model, and a
// bare registry moderation model names its provider.
#[tokio::test]
async fn an_openai_account_serves_speech_translations_and_moderations() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("media.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    type Seen = Arc<Mutex<Vec<(String, Option<String>, Option<String>, Vec<u8>)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let record = |seen: Seen, path: &'static str| {
        move |headers: HeaderMap, body: axum::body::Bytes| {
            let seen = seen.clone();
            async move {
                let header_text = |name: header::HeaderName| {
                    headers
                        .get(name)
                        .map(|value| value.to_str().unwrap().to_owned())
                };
                seen.lock().unwrap().push((
                    path.to_owned(),
                    header_text(header::AUTHORIZATION),
                    header_text(header::CONTENT_TYPE),
                    body.to_vec(),
                ));
                let json = serde_json::from_slice::<serde_json::Value>(&body).ok();
                match path {
                    "speech" if json.as_ref().is_some_and(|body| body["voice"] == "bad") => (
                        StatusCode::BAD_REQUEST,
                        [(header::CONTENT_TYPE, "application/json")],
                        br#"{"error":{"message":"voice not found"}}"#.to_vec(),
                    ),
                    "speech" => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "audio/mpeg")],
                        b"ID3-speech-bytes".to_vec(),
                    ),
                    "translations" => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        br#"{"text":"hello in english"}"#.to_vec(),
                    ),
                    _ => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        br#"{"id":"modr-1","results":[{"flagged":false}]}"#.to_vec(),
                    ),
                }
            }
        }
    };
    let app = Router::new()
        .route("/v1/audio/speech", post(record(seen.clone(), "speech")))
        .route(
            "/v1/audio/translations",
            post(record(seen.clone(), "translations")),
        )
        .route("/v1/moderations", post(record(seen.clone(), "moderations")));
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
    let media_key = "media-client-key-1234567890123456789012";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/media-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Media client","api_key":media_key,
                "scopes":["inference:audio","inference:moderations"],
                "allowed_endpoints":["audio","moderations"],
                "allowed_provider_ids":["oa"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // Speech: the legacy defaults, the audio passes through.
    let speech = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(media_key)
        .json(&serde_json::json!({"model":"openai/tts-1","input":"  Hello there  ","response_format":"OGG"}))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), StatusCode::OK);
    assert_eq!(speech.headers()[header::CONTENT_TYPE], "audio/mpeg");
    assert_eq!(speech.bytes().await.unwrap().as_ref(), b"ID3-speech-bytes");
    // A body the legacy schema refuses never reaches the provider.
    let invalid = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(media_key)
        .json(&serde_json::json!({"model":"openai/tts-1","input":"   "}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert!(invalid.text().await.unwrap().contains("Invalid request"));
    // A provider refusal keeps its status and message.
    let refused = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(media_key)
        .json(&serde_json::json!({"model":"openai/tts-1","input":"hi","voice":"bad"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error":{"message":"voice not found","code":400}})
    );

    // Translations: multipart in, multipart out for the routed model.
    let mut form = Vec::new();
    form.extend_from_slice(
        b"--tr\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nopenai/whisper-1\r\n",
    );
    form.extend_from_slice(
        b"--tr\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nnames\r\n",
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
        "hello in english"
    );
    let no_file = client
        .post(format!("{base}/v1/audio/translations"))
        .bearer_auth(media_key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=tr")
        .body(
            b"--tr\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nopenai/whisper-1\r\n--tr--\r\n"
                .to_vec(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(no_file.status(), StatusCode::BAD_REQUEST);
    assert!(no_file.text().await.unwrap().contains("file is required"));

    // Moderations: a bare registry model names its provider.
    let moderated = client
        .post(format!("{base}/v1/moderations"))
        .bearer_auth(media_key)
        .json(&serde_json::json!({"input":"hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(moderated.status(), StatusCode::OK);
    assert_eq!(
        moderated.json::<serde_json::Value>().await.unwrap()["id"],
        "modr-1"
    );
    let unknown = client
        .post(format!("{base}/v1/moderations"))
        .bearer_auth(media_key)
        .json(&serde_json::json!({"model":"unknown-model","input":"hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
    assert!(unknown
        .text()
        .await
        .unwrap()
        .contains("No moderation provider found for model"));

    // The key holds no chat grant.
    assert_eq!(
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(media_key)
            .json(&serde_json::json!({
                "model":"openai/gpt-4o",
                "messages":[{"role":"user","content":"hi"}]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen.len(),
        4,
        "{:?}",
        seen.iter().map(|s| &s.0).collect::<Vec<_>>()
    );
    assert!(seen
        .iter()
        .all(|(_, auth, _, _)| auth.as_deref() == Some("Bearer oa-secret")));
    assert_eq!(seen[0].0, "speech");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&seen[0].3).unwrap(),
        serde_json::json!({
            "model":"tts-1","input":"Hello there","voice":"alloy",
            "response_format":"opus","speed":1
        })
    );
    assert_eq!(seen[2].0, "translations");
    let content_type = seen[2].2.clone().unwrap();
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    assert!(boundary.starts_with("----RedRouterAudioBoundary"));
    assert_eq!(
        String::from_utf8(seen[2].3.clone()).unwrap(),
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nnames\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3audio\r\n\
             --{boundary}--\r\n"
        )
    );
    assert_eq!(seen[3].0, "moderations");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&seen[3].3).unwrap(),
        serde_json::json!({"model":"omni-moderation-latest","input":"hi"})
    );
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
