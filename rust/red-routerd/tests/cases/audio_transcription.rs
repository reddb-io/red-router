// An OpenRouter account transcribes at its sibling `audio/transcriptions`
// endpoint (legacy `openrouter-stt`): the Whisper-style multipart upload is
// forwarded as JSON with a base64 `input_audio`, and the answer passes through.
#[tokio::test]
async fn an_openrouter_account_transcribes_a_multipart_upload() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("transcriptions.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::<(Option<String>, serde_json::Value)>::new()));
    let observed = seen.clone();
    let app = Router::new().route(
        "/api/v1/audio/transcriptions",
        post(move |headers: HeaderMap, body: String| {
            let observed = observed.clone();
            async move {
                observed.lock().unwrap().push((
                    headers
                        .get(header::AUTHORIZATION)
                        .map(|value| value.to_str().unwrap().to_owned()),
                    serde_json::from_str(&body).unwrap(),
                ));
                Json(serde_json::json!({"text":"hello world","usage":{"seconds":1}}))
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
            .put(format!("{base}/api/admin/providers/or"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openrouter",
                "upstream_url":format!("http://{address}/api/v1/chat/completions"),
                "api_key":"or-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let audio_key = "audio-client-key-1234567890123456789012";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/audio-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Audio client","api_key":audio_key,
                "scopes":["inference:audio"],"allowed_endpoints":["audio"],
                "allowed_models":["openrouter/openai/whisper-1"],
                "allowed_provider_ids":["or"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let form = |parts: &[(&str, Option<&str>, &[u8])]| {
        let mut body = Vec::new();
        for (name, file_name, content) in parts {
            body.extend_from_slice(b"--stt-boundary\r\n");
            match file_name {
                Some(file_name) => body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: audio/mpeg\r\n\r\n"
                    )
                    .as_bytes(),
                ),
                None => body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                ),
            }
            body.extend_from_slice(content);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--stt-boundary--\r\n");
        body
    };
    let transcribe = |body: Vec<u8>| {
        client
            .post(format!("{base}/v1/audio/transcriptions"))
            .bearer_auth(audio_key)
            .header(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=stt-boundary",
            )
            .body(body)
            .send()
    };
    let response = transcribe(form(&[
        ("model", None, b"openrouter/openai/whisper-1"),
        ("language", None, b"en"),
        ("temperature", None, b"0.3"),
        ("file", Some("clip.mp3"), b"ID3audio"),
    ]))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text).unwrap()["text"],
        "hello world"
    );

    // A missing file or model never reaches the upstream.
    let no_file = transcribe(form(&[("model", None, b"openrouter/openai/whisper-1")]))
        .await
        .unwrap();
    assert_eq!(no_file.status(), StatusCode::BAD_REQUEST);
    assert!(no_file.text().await.unwrap().contains("file is required"));

    // A key without the audio endpoint is refused.
    assert_eq!(
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(audio_key)
            .json(&serde_json::json!({
                "model":"openrouter/openai/whisper-1",
                "messages":[{"role":"user","content":"hi"}]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.as_deref(), Some("Bearer or-secret"));
    assert_eq!(
        seen[0].1,
        serde_json::json!({
            "model":"openai/whisper-1",
            "input_audio":{"data":"SUQzYXVkaW8=","format":"mp3"},
            "language":"en","temperature":0.3
        })
    );
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}

// An OpenAI-compatible account transcribes beside its chat URL (the legacy
// default branch of handleAudioTranscription): the upload goes upstream again
// as multipart for the routed model, the answer passes through, and a failure
// is the legacy upstreamErrorResponse.
// A Cohere account chats at its compatibility endpoint and transcribes at the
// legacy v2 API on the same host with the default multipart upload.
#[tokio::test]
async fn a_cohere_account_chats_and_transcribes() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("stt-cohere.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<String>, Vec<u8>)>::new()));
    let (chat_seen, stt_seen) = (seen.clone(), seen.clone());
    let app = Router::new()
        .route(
            "/compatibility/v1/chat/completions",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = chat_seen.clone();
                async move {
                    seen.lock().unwrap().push((
                        "chat".to_owned(),
                        headers
                            .get(header::AUTHORIZATION)
                            .map(|value| value.to_str().unwrap().to_owned()),
                        body.to_vec(),
                    ));
                    Json(serde_json::json!({
                        "id":"c1","object":"chat.completion","created":1,
                        "model":"command-a-03-2025",
                        "choices":[{"index":0,"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                    }))
                }
            }),
        )
        .route(
            "/v2/audio/transcriptions",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = stt_seen.clone();
                async move {
                    seen.lock().unwrap().push((
                        "stt".to_owned(),
                        headers
                            .get(header::AUTHORIZATION)
                            .map(|value| value.to_str().unwrap().to_owned()),
                        body.to_vec(),
                    ));
                    Json(serde_json::json!({"text":"hola"}))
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
            .put(format!("{base}/api/admin/providers/co"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"cohere",
                "upstream_url":format!("http://{address}/compatibility/v1/chat/completions"),
                "api_key":"co-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "cohere-client-key-1234567890123456789012345";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/cohere-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Cohere client","api_key":key,
                "scopes":["inference:chat","inference:audio"],
                "allowed_endpoints":["chat","audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let chat = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model":"cohere/command-a-03-2025",
            "messages":[{"role":"user","content":"hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status(), StatusCode::OK);
    let form = b"--st\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ncohere/cohere-transcribe-03-2026\r\n--st\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3audio\r\n--st--\r\n";
    let transcribed = client
        .post(format!("{base}/v1/audio/transcriptions"))
        .bearer_auth(key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=st")
        .body(form.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(transcribed.status(), StatusCode::OK);
    assert_eq!(
        transcribed.json::<serde_json::Value>().await.unwrap()["text"],
        "hola"
    );
    let seen = seen.lock().unwrap().clone();
    let routes: Vec<&str> = seen.iter().map(|(route, ..)| route.as_str()).collect();
    assert_eq!(routes, ["chat", "stt"]);
    assert!(seen
        .iter()
        .all(|(_, auth, _)| auth.as_deref() == Some("Bearer co-secret")));
    let upload = String::from_utf8(seen[1].2.clone()).unwrap();
    assert!(
        upload.contains("\r\n\r\ncohere-transcribe-03-2026\r\n"),
        "{upload}"
    );
    assert!(upload.contains("filename=\"clip.mp3\""), "{upload}");
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}

#[tokio::test]
async fn an_openai_account_transcribes_an_upload_as_multipart() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("stt-openai.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::<(Option<String>, Vec<u8>)>::new()));
    let observed = seen.clone();
    let app = Router::new().route(
        "/v1/audio/transcriptions",
        post(move |headers: HeaderMap, body: Bytes| {
            let observed = observed.clone();
            async move {
                observed.lock().unwrap().push((
                    headers
                        .get(header::CONTENT_TYPE)
                        .map(|value| value.to_str().unwrap().to_owned()),
                    body.to_vec(),
                ));
                if body.windows(9).any(|window| window == b"bad-model") {
                    (
                        StatusCode::BAD_REQUEST,
                        [(header::CONTENT_TYPE, "application/json")],
                        br#"{"error":{"message":"bad audio"}}"#.to_vec(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        br#"{"text":"hola"}"#.to_vec(),
                    )
                }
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
            .put(format!("{base}/api/admin/providers/oa-stt"))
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
    let key = "stt-client-key-123456789012345678901234567";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/stt-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"STT client","api_key":key,
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let form = |model: &str| {
        let mut form = Vec::new();
        form.extend_from_slice(
            format!("--st\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n")
                .as_bytes(),
        );
        form.extend_from_slice(
            b"--st\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\ntext\r\n",
        );
        form.extend_from_slice(
            b"--st\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3audio\r\n--st--\r\n",
        );
        form
    };
    let transcribed = client
        .post(format!("{base}/v1/audio/transcriptions"))
        .bearer_auth(key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=st")
        .body(form("openai/whisper-1"))
        .send()
        .await
        .unwrap();
    assert_eq!(transcribed.status(), StatusCode::OK);
    assert_eq!(
        transcribed.json::<serde_json::Value>().await.unwrap()["text"],
        "hola"
    );
    let refused = client
        .post(format!("{base}/v1/audio/transcriptions"))
        .bearer_auth(key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=st")
        .body(form("openai/bad-model"))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error":{"message":"bad audio","code":400}})
    );
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    let content_type = seen[0].0.clone().unwrap();
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    assert_eq!(
        String::from_utf8(seen[0].1.clone()).unwrap(),
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\ntext\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3audio\r\n\
             --{boundary}--\r\n"
        )
    );
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}

// Legacy handleKieAudioTranscription and the self-hosted STT default branch:
// a Kie media account transcribes through its task, a self-hosted STT account
// receives the multipart upload at its server's URL, and Vertex is refused by
// name after the key policy.
#[tokio::test]
async fn kie_and_self_hosted_accounts_transcribe_and_vertex_is_refused() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("stt-kie.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (path and query, authorization, body)
    type Seen = Arc<Mutex<Vec<(String, Option<String>, Vec<u8>)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let app = Router::new().fallback(
        move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
            let seen = recorder.clone();
            async move {
                seen.lock().unwrap().push((
                    uri.to_string(),
                    headers
                        .get(header::AUTHORIZATION)
                        .map(|value| value.to_str().unwrap().to_owned()),
                    body.to_vec(),
                ));
                let answer = match uri.path() {
                    "/kie/api/v1/jobs/createTask" => r#"{"code":200,"data":{"taskId":"t1"}}"#,
                    "/kie/api/v1/jobs/recordInfo" => {
                        r#"{"data":{"state":"success","response":{"text":"from kie"}}}"#
                    }
                    _ => r#"{"text":"local"}"#,
                };
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    answer,
                )
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider, upstream, secret) in [
        (
            "kie-stt",
            "kie",
            format!("http://{address}/kie"),
            "kie-secret",
        ),
        (
            "own-stt",
            "selfhosted-stt",
            format!("http://{address}/stt/v1/audio/transcriptions"),
            "own-secret",
        ),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":upstream,
                    "api_key":secret
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{provider}"
        );
    }
    let key = "kie-stt-client-key-1234567890123456789012345";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/kie-stt-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Kie STT client","api_key":key,
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let form = |model: &str| {
        let mut form = Vec::new();
        form.extend_from_slice(
            format!("--st\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n")
                .as_bytes(),
        );
        form.extend_from_slice(
            b"--st\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nID3audio\r\n--st--\r\n",
        );
        form
    };
    let transcribe = |model: &'static str| {
        client
            .post(format!("{base}/v1/audio/transcriptions"))
            .bearer_auth(key)
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=st")
            .body(form(model))
            .send()
    };
    let kie = transcribe("kie/elevenlabs/speech-to-text").await.unwrap();
    assert_eq!(kie.status(), StatusCode::OK);
    assert_eq!(
        kie.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"text":"from kie"})
    );
    let own = transcribe("selfhosted-stt/whisper-1").await.unwrap();
    assert_eq!(own.status(), StatusCode::OK);
    assert_eq!(
        own.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"text":"local"})
    );
    let refused = transcribe("vertex/gemini-2.5-flash").await.unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<serde_json::Value>().await.unwrap()["error"]["message"],
        "Transcription provider vertex is not served by the native router: it needs a Vertex service-account credential"
    );
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!(seen[0].0, "/kie/api/v1/jobs/createTask");
    assert_eq!(seen[0].1.as_deref(), Some("Bearer kie-secret"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&seen[0].2).unwrap(),
        serde_json::json!({
            "model":"elevenlabs/speech-to-text",
            "input":{"file_name":"clip.mp3","file_base64":"SUQzYXVkaW8="}
        })
    );
    assert_eq!(seen[1].0, "/kie/api/v1/jobs/recordInfo?taskId=t1");
    assert_eq!(seen[2].0, "/stt/v1/audio/transcriptions");
    assert_eq!(seen[2].1.as_deref(), Some("Bearer own-secret"));
    let upload = String::from_utf8(seen[2].2.clone()).unwrap();
    assert!(
        upload.contains("name=\"model\"\r\n\r\nwhisper-1\r\n")
            && upload.contains("filename=\"clip.mp3\""),
        "{upload}"
    );
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
