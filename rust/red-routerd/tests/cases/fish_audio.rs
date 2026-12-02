// A Fish Audio account (legacy audioRegistry `fishaudio`, fishAudioTts.ts and
// fishAudioProxy.ts): speech sends Fish's own JSON body with the model in a
// header and passes the audio through, its option checks are the legacy
// `Fish Audio: ...` 400s, and the voice-model routes proxy Fish's `/model` API
// with the account's key after the caller authenticates.
#[tokio::test]
async fn a_fish_audio_account_speaks_and_manages_voices() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("fish.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (method, path, query, authorization, model header, content type, body)
    type Seen = Arc<
        Mutex<
            Vec<(
                String,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Vec<u8>,
            )>,
        >,
    >;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let app = Router::new().fallback(
        move |method: axum::http::Method, uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
            let seen = recorder.clone();
            async move {
                let text = |name: &str| {
                    headers
                        .get(name)
                        .map(|value| value.to_str().unwrap().to_owned())
                };
                seen.lock().unwrap().push((
                    method.to_string(),
                    uri.path().to_owned(),
                    uri.query().map(str::to_owned),
                    text("authorization"),
                    text("model"),
                    text("content-type"),
                    body.to_vec(),
                ));
                let json = serde_json::from_slice::<serde_json::Value>(&body).ok();
                match uri.path() {
                    "/v1/tts"
                        if json
                            .as_ref()
                            .is_some_and(|body| body["reference_id"] == "bad") =>
                    {
                        (
                            StatusCode::BAD_REQUEST,
                            [
                                (header::CONTENT_TYPE, "application/json"),
                                (header::HeaderName::from_static("x-request-id"), "r-0"),
                            ],
                            br#"{"detail":"voice missing"}"#.to_vec(),
                        )
                            .into_response()
                    }
                    "/v1/tts" => (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, "audio/wav"),
                            (header::HeaderName::from_static("x-request-id"), "r-1"),
                        ],
                        b"RIFF-fish-bytes".to_vec(),
                    )
                        .into_response(),
                    _ => (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, "application/json"),
                            (header::HeaderName::from_static("x-request-id"), "r-2"),
                            (header::HeaderName::from_static("x-upstream-secret"), "s"),
                        ],
                        br#"{"total":1,"items":[{"_id":"v-1"}]}"#.to_vec(),
                    )
                        .into_response(),
                }
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    // The account serves speech only.
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/fish"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"fishaudio",
                "upstream_url":format!("http://{address}/v1/tts"),
                "protocol":"openai",
                "api_key":"fish-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/fish"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"fishaudio",
                "upstream_url":format!("http://{address}/v1/tts"),
                "api_key":"fish-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "fish-client-key-12345678901234567890123456";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/fish-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Fish client","api_key":key,
                "scopes":["inference:audio"],
                "allowed_endpoints":["audio"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // Speech: Fish's body, the model as a header, the audio through.
    let speech = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model":"fishaudio/s1","input":"  Hello fish  ","voice":"voice-1",
            "speed":1.25,"response_format":"WAV",
            "provider_options":{"fishaudio":{"latency":"balanced","features":[" a "]}}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), StatusCode::OK);
    assert_eq!(speech.headers()[header::CONTENT_TYPE], "audio/wav");
    assert_eq!(speech.bytes().await.unwrap().as_ref(), b"RIFF-fish-bytes");
    // The legacy `fish-audio/` spelling reaches the same account.
    let aliased = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({"model":"fish-audio/s2-pro","input":"hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(aliased.status(), StatusCode::OK);
    // An option the legacy builder refuses never reaches the provider.
    let refused_option = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model":"fishaudio/s1","input":"hi",
            "provider_options":{"fishaudio":{"latency":"fast"}}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused_option.status(), StatusCode::BAD_REQUEST);
    assert!(refused_option
        .text()
        .await
        .unwrap()
        .contains("Fish Audio: latency must be one of: low, normal, balanced"));
    // A provider refusal is the legacy upstreamErrorResponse.
    let refused = client
        .post(format!("{base}/v1/audio/speech"))
        .bearer_auth(key)
        .json(&serde_json::json!({"model":"fishaudio/s1","input":"hi","voice":"bad"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error":{"message":"voice missing","code":400}})
    );

    // Voice models: the listing passes through with the allowed headers.
    let listed = client
        .get(format!(
            "{base}/v1/providers/fishaudio/voices?page_size=5&self=true"
        ))
        .bearer_auth(key)
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    assert_eq!(listed.headers()["x-request-id"], "r-2");
    assert!(listed.headers().get("x-upstream-secret").is_none());
    assert_eq!(
        listed.json::<serde_json::Value>().await.unwrap()["items"][0]["_id"],
        "v-1"
    );
    // The legacy checks: the provider, the voice id, the caller, the upload.
    let other = client
        .get(format!("{base}/v1/providers/elevenlabs/voices"))
        .bearer_auth(key)
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), StatusCode::BAD_REQUEST);
    assert!(other
        .text()
        .await
        .unwrap()
        .contains("Voice-model management is not supported for provider: elevenlabs"));
    let bad_id = client
        .get(format!("{base}/v1/providers/fishaudio/voices/bad.id"))
        .bearer_auth(key)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_id.status(), StatusCode::BAD_REQUEST);
    assert!(bad_id
        .text()
        .await
        .unwrap()
        .contains("Invalid Fish Audio voice ID"));
    let anonymous = client
        .get(format!("{base}/v1/providers/fishaudio/voices"))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert!(anonymous
        .text()
        .await
        .unwrap()
        .contains("Authentication required"));
    let wrong_key = client
        .get(format!("{base}/v1/providers/fishaudio/voices"))
        .bearer_auth("not-a-client-key-000000000000000000000000")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_key.status(), StatusCode::UNAUTHORIZED);
    assert!(wrong_key.text().await.unwrap().contains("Invalid API key"));
    let not_multipart = client
        .post(format!("{base}/v1/providers/fishaudio/voices"))
        .bearer_auth(key)
        .json(&serde_json::json!({"title":"x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(not_multipart.status(), StatusCode::BAD_REQUEST);
    assert!(not_multipart
        .text()
        .await
        .unwrap()
        .contains("Fish Audio voice creation requires multipart/form-data"));
    let form =
        b"--fv\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nMy voice\r\n--fv--\r\n";
    let created = client
        .post(format!("{base}/v1/providers/fishaudio/voices"))
        .bearer_auth(key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=fv")
        .body(form.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let updated = client
        .patch(format!("{base}/v1/providers/fishaudio/voices/v-1"))
        .bearer_auth(key)
        .json(&serde_json::json!({"title":"Renamed"}))
        .send()
        .await
        .unwrap();
    assert_eq!(updated.status(), StatusCode::OK);
    let deleted = client
        .delete(format!("{base}/v1/providers/fishaudio/voices/v-1"))
        .bearer_auth(key)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    let preflight = client
        .request(
            reqwest::Method::OPTIONS,
            format!("{base}/v1/providers/fishaudio/voices"),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);

    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen.iter()
            .map(|(method, path, ..)| format!("{method} {path}"))
            .collect::<Vec<_>>(),
        [
            "POST /v1/tts",
            "POST /v1/tts",
            "POST /v1/tts",
            "GET /model",
            "POST /model",
            "PATCH /model/v-1",
            "DELETE /model/v-1",
        ]
    );
    assert!(seen
        .iter()
        .all(|(.., auth, _, _, _)| auth.as_deref() == Some("Bearer fish-secret")));
    assert_eq!(seen[0].4.as_deref(), Some("s1"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&seen[0].6).unwrap(),
        serde_json::json!({
            "text":"Hello fish","format":"wav","reference_id":"voice-1",
            "latency":"balanced","features":["a"],"prosody":{"speed":1.25}
        })
    );
    assert_eq!(seen[1].4.as_deref(), Some("s2-pro"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&seen[1].6).unwrap(),
        serde_json::json!({"text":"hi","format":"mp3"})
    );
    assert_eq!(seen[3].2.as_deref(), Some("page_size=5&self=true"));
    assert_eq!(
        seen[4].5.as_deref(),
        Some("multipart/form-data; boundary=fv")
    );
    assert_eq!(seen[4].6, form.to_vec());
    assert_eq!(seen[5].6, br#"{"title":"Renamed"}"#.to_vec());
    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
