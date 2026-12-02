// Speech-only providers (legacy handleAudioSpeech branches): each account sends
// its legacy request, with its own URL and authentication in place of the
// account's scheme, and passes the audio through.
#[tokio::test]
async fn speech_only_providers_send_their_legacy_requests() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("speech.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (path and query, headers, body)
    type Seen = Arc<Mutex<Vec<(String, HeaderMap, serde_json::Value)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let app = Router::new().fallback(
        move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
            let seen = recorder.clone();
            async move {
                seen.lock().unwrap().push((
                    uri.to_string(),
                    headers,
                    serde_json::from_slice(&body).unwrap_or_default(),
                ));
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "audio/mpeg")],
                    b"ID3-audio".to_vec(),
                )
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider, path, key) in [
        ("dg", "deepgram", "/v1/speak", "dg-secret"),
        ("el", "elevenlabs", "/v1/text-to-speech", "el-secret"),
        ("ph", "playht", "/api/v2/tts/stream", "user-1:ph-secret"),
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
    let key = "speech-client-key-1234567890123456789012345";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/speech-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Speech client","api_key":key,
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for body in [
        serde_json::json!({"model":"deepgram/aura-asteria-en","input":"Hello"}),
        serde_json::json!({"model":"elevenlabs/eleven_turbo_v2_5","input":"Hello","voice":"echo"}),
        serde_json::json!({"model":"playht/PlayDialog","input":"Hello","speed":1.5}),
    ] {
        let speech = client
            .post(format!("{base}/v1/audio/speech"))
            .bearer_auth(key)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(speech.status(), StatusCode::OK, "{body}");
        assert_eq!(speech.bytes().await.unwrap().as_ref(), b"ID3-audio");
    }
    // A voice the legacy ElevenLabs handler cannot resolve never leaves.
    let unknown = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({"model":"elevenlabs/eleven_turbo_v2_5","input":"Hi","voice":"short"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
    assert!(unknown
        .text()
        .await
        .unwrap()
        .contains("Unknown ElevenLabs voice"));

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3);
    let header = |index: usize, name: &str| {
        seen[index]
            .1
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
    };
    assert_eq!(seen[0].0, "/v1/speak?model=aura-asteria-en");
    assert_eq!(
        header(0, "authorization").as_deref(),
        Some("Token dg-secret")
    );
    assert_eq!(seen[0].2, serde_json::json!({"text":"Hello"}));
    assert_eq!(seen[1].0, "/v1/text-to-speech/pNInz6obpgDQGcFmaJgB");
    assert_eq!(header(1, "xi-api-key").as_deref(), Some("el-secret"));
    assert_eq!(header(1, "authorization"), None);
    assert_eq!(
        seen[1].2,
        serde_json::json!({"text":"Hello","model_id":"eleven_turbo_v2_5"})
    );
    assert_eq!(seen[2].0, "/api/v2/tts/stream");
    assert_eq!(header(2, "x-user-id").as_deref(), Some("user-1"));
    assert_eq!(
        header(2, "authorization").as_deref(),
        Some("Bearer ph-secret")
    );
    assert_eq!(header(2, "accept").as_deref(), Some("audio/mpeg"));
    assert_eq!(seen[2].2["voice_engine"], "PlayDialog");
    assert_eq!(seen[2].2["speed"], 1.5);
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}

// Legacy handleInworldSpeech: an Inworld account sends its Basic-authenticated
// request to its endpoint and answers the decoded `audioContent`.
#[tokio::test]
async fn an_inworld_account_answers_its_decoded_audio() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("inworld.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    type Seen = Arc<Mutex<Vec<(String, Option<String>, serde_json::Value)>>>;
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
                    serde_json::from_slice(&body).unwrap_or_default(),
                ));
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"audioContent":"SUQzLWF1ZGlv","contentType":"audio/x-wav"}"#,
                )
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/iw"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"inworld",
                "upstream_url":format!("http://{address}/tts/v1/voice"),
                "api_key":"iw-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "inworld-client-key-1234567890123456789012345";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/inworld-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Inworld client","api_key":key,
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let speech = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({"model":"inworld/inworld-tts-1","input":"Hello","voice":"Ashley","response_format":"wav"}))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), StatusCode::OK);
    assert_eq!(
        speech.headers()[header::CONTENT_TYPE].to_str().unwrap(),
        "audio/x-wav"
    );
    assert_eq!(speech.bytes().await.unwrap().as_ref(), b"ID3-audio");
    let refused = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({"model":"inworld/inworld-tts-1","input":"Hello","response_format":"aac"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "/tts/v1/voice");
    assert_eq!(seen[0].1.as_deref(), Some("Basic iw-secret"));
    assert_eq!(
        seen[0].2,
        serde_json::json!({"text":"Hello","voiceId":"Ashley","modelId":"inworld-tts-1","audioConfig":{"audioEncoding":"WAV"}})
    );
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}

// Legacy handleKieAudioSpeech: a Kie media account serves the speech route
// through the proxy path (create the task, poll its record, download the
// audio); Vertex and UC speech are refused by name after the key policy.
#[tokio::test]
async fn a_kie_account_speaks_through_its_task_and_vertex_is_refused() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("kie-speech.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (method, path and query, authorization, body)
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
                    uri.to_string(),
                    headers
                        .get(header::AUTHORIZATION)
                        .map(|value| value.to_str().unwrap().to_owned()),
                    serde_json::from_slice(&body).unwrap_or_default(),
                ));
                let (kind, answer) = match uri.path() {
                    "/api/v1/jobs/createTask" => (
                        "application/json",
                        r#"{"code":200,"data":{"taskId":"task-1"}}"#.to_owned(),
                    ),
                    "/api/v1/jobs/recordInfo" => (
                        "application/json",
                        serde_json::json!({"data": {
                            "state": "success",
                            "resultJson": serde_json::json!({
                                "resultUrls": [format!("http://{address}/audio.mp3")]
                            })
                            .to_string(),
                        }})
                        .to_string(),
                    ),
                    _ => ("audio/mpeg", "ID3-kie".to_owned()),
                };
                (StatusCode::OK, [(header::CONTENT_TYPE, kind)], answer)
            }
        },
    );
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/kie-media"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"kie",
                "upstream_url":format!("http://{address}"),
                "api_key":"kie-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "kie-speech-client-key-12345678901234567890123";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/kie-speech-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Kie speech client","api_key":key,
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let speech = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model":"kie/elevenlabs/text-to-speech-multilingual-v2",
            "input":"Hello",
            "voice":"nova",
            "callBackUrl":"https://hooks.example/kie"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), StatusCode::OK);
    assert_eq!(
        speech.headers()[header::CONTENT_TYPE].to_str().unwrap(),
        "audio/mpeg"
    );
    assert_eq!(speech.bytes().await.unwrap().as_ref(), b"ID3-kie");
    let refused = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({"model":"vertex/gemini-2.5-flash-preview-tts","input":"Hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<serde_json::Value>().await.unwrap()["error"]["message"],
        "Speech provider vertex is not served by the native router: it needs a Vertex service-account credential"
    );
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!(seen[0].0, "POST");
    assert_eq!(seen[0].1, "/api/v1/jobs/createTask");
    assert_eq!(seen[0].2.as_deref(), Some("Bearer kie-secret"));
    assert_eq!(
        seen[0].3,
        serde_json::json!({
            "model":"elevenlabs/text-to-speech-multilingual-v2",
            "callBackUrl":"https://hooks.example/kie",
            "input":{
                "text":"Hello","voice":"Bella","stability":0.5,"similarity_boost":0.75,
                "style":0,"speed":1,"timestamps":false,"previous_text":"","next_text":"",
                "language_code":""
            }
        })
    );
    assert_eq!(
        (seen[1].0.as_str(), seen[1].1.as_str(), seen[1].2.as_deref()),
        (
            "GET",
            "/api/v1/jobs/recordInfo?taskId=task-1",
            Some("Bearer kie-secret")
        )
    );
    assert_eq!(
        (seen[2].0.as_str(), seen[2].1.as_str(), seen[2].2.as_deref()),
        ("GET", "/audio.mp3", None)
    );
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}

// Local speech engines (legacy handleAudioSpeech `coqui`, `local-device` and
// the default branch for `selfhosted-tts`): a keyless Coqui account and a
// self-hosted TTS account at a literal loopback address send their legacy
// requests; a host name needs the private-target setting; the local device
// needs the operator's setting.
#[tokio::test]
async fn local_speech_engines_send_their_legacy_requests() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("local-speech.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (path, authorization, body)
    type Seen = Arc<Mutex<Vec<(String, Option<String>, serde_json::Value)>>>;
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
                    serde_json::from_slice(&body).unwrap_or_default(),
                ));
                // No content type: the engine's default applies.
                axum::http::Response::new(Body::from(b"RIFF-local".to_vec()))
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, account) in [
        (
            "coqui",
            serde_json::json!({"provider":"coqui","upstream_url":format!("http://{address}/api/tts"),"auth_scheme":"none","label":"Coqui"}),
        ),
        (
            "kokoro",
            serde_json::json!({"provider":"selfhosted-tts","upstream_url":format!("http://{address}/v1/audio/speech"),"api_key":"local-secret"}),
        ),
        (
            "device",
            serde_json::json!({"provider":"local-device","upstream_url":"","auth_scheme":"none","label":"Device"}),
        ),
    ] {
        let saved = client
            .put(format!("{base}/api/admin/providers/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&account)
            .send()
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK, "{id}");
    }
    // Plain HTTP at a host name is a private target.
    let refused = client
        .put(format!("{base}/api/admin/providers/tortoise"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"provider":"tortoise","upstream_url":format!("http://localhost:{}/api/tts", address.port()),"auth_scheme":"none","label":"Tortoise"}))
        .send()
        .await
        .unwrap();
    assert!(refused.status().is_client_error(), "{}", refused.status());
    let key = "local-speech-client-key-123456789012345678901";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/local-speech-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Local speech client","api_key":key,
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for (model, voice, content_type) in [
        ("coqui/tts_models/en/ljspeech/tacotron2-DDC", Some("p225"), "audio/wav"),
        ("selfhosted-tts/kokoro", None, "audio/mpeg"),
    ] {
        let mut body = serde_json::json!({"model":model,"input":"Hello"});
        if let Some(voice) = voice {
            body["voice"] = serde_json::json!(voice);
        }
        let speech = client
            .post(format!("{base}/v1/audio/speech"))
            .bearer_auth(key)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(speech.status(), StatusCode::OK, "{model}");
        assert_eq!(
            speech.headers()[header::CONTENT_TYPE].to_str().unwrap(),
            content_type,
            "{model}"
        );
        assert_eq!(speech.bytes().await.unwrap().as_ref(), b"RIFF-local");
    }
    // Without RED_ROUTER_LOCAL_DEVICE_TTS=1 nothing runs on the host.
    let device = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({"model":"local-device/default","input":"Hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(device.status(), StatusCode::FORBIDDEN);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].0, "/api/tts");
    assert_eq!(seen[0].1, None);
    assert_eq!(seen[0].2, serde_json::json!({"text":"Hello","speaker_id":"p225"}));
    assert_eq!(seen[1].0, "/v1/audio/speech");
    assert_eq!(seen[1].1.as_deref(), Some("Bearer local-secret"));
    assert_eq!(
        seen[1].2,
        serde_json::json!({"model":"kokoro","input":"Hello","voice":"alloy","response_format":"mp3","speed":1})
    );
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
