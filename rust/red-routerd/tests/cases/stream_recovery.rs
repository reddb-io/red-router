// Ported from the legacy opt-in stream recovery (open-sse/services/streamRecovery.ts
// createRecoverableStream, wired in chatCore for a 2xx stream): with the
// stream_recovery setting on, a passthrough stream that ends inside its
// opening window without a terminal marker is re-sent to the same upstream
// before any byte reaches the client; with it off the cut stream is relayed.
#[tokio::test]
async fn an_early_stream_cut_is_retried_only_with_stream_recovery_on() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("stream-recovery.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let counter = counter.clone();
            async move {
                let body = if counter.fetch_add(1, Ordering::SeqCst) < 2 {
                    // Cut before the end: no finish_reason, no [DONE].
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cut\"}}]}\n\n"
                } else {
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"whole answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], body)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/recovery-openai"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"recovery-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/combos/recovery-chat"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"recovery-openai","model":"recovery-model"}]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/recovery-client"))
            .bearer_auth(ADMIN_KEY)
            .json(
                &serde_json::json!({"label":"Recovery", "api_key":RUST_CLIENT_KEY, "enabled":true})
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let ask = || {
        let client = client.clone();
        let base = base.clone();
        async move {
            let response = client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(RUST_CLIENT_KEY)
                .json(&serde_json::json!({
                    "model":"recovery-chat",
                    "messages":[{"role":"user","content":"hi"}],
                    "stream":true
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response.text().await.unwrap()
        }
    };

    // Off (the default): the cut stream is relayed as it came.
    let relayed = ask().await;
    assert!(relayed.contains("\"cut\""), "{relayed}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    assert_eq!(
        client
            .put(format!("{base}/api/admin/global-settings/stream_recovery"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    // On: the cut attempt is dropped and re-sent; only the whole answer arrives.
    let recovered = ask().await;
    assert!(recovered.contains("whole answer"), "{recovered}");
    assert!(!recovered.contains("\"cut\""), "{recovered}");
    assert!(
        recovered.trim_end().ends_with("data: [DONE]"),
        "{recovered}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    gateway_task.abort();
    upstream_task.abort();
}

// Ported from the legacy mid-stream continuation (createRecoverableStream with
// continueStream, makeContinuationBody, trimContinuationOverlap): a plain-text
// chat stream cut after its opening window was sent is re-requested with the
// sent text as an assistant prefill, and only the missing suffix follows.
#[tokio::test]
async fn a_committed_stream_cut_is_continued_with_the_missing_suffix() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("stream-continuation.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let prefills = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let observed = prefills.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let observed = observed.clone();
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                if messages.last().is_some_and(|message| message["role"] == "assistant") {
                    observed.lock().unwrap().push(body.clone());
                    let reply = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"brown fox jumps\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    return ([(header::CONTENT_TYPE, "text/event-stream")], Body::from(reply))
                        .into_response();
                }
                // The first chunk, a pause past the opening window, the second,
                // then the end without a finish_reason or [DONE].
                let chunks = futures_util::stream::unfold(0_u8, |step| async move {
                    match step {
                        0 => Some((
                            Ok::<_, std::io::Error>(Bytes::from_static(
                                b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"The quick \"}}]}\n\n",
                            )),
                            1,
                        )),
                        1 => {
                            tokio::time::sleep(Duration::from_millis(900)).await;
                            Some((
                                Ok(Bytes::from_static(
                                    b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"brown fox\"}}]}\n\n",
                                )),
                                2,
                            ))
                        }
                        _ => None,
                    }
                });
                ([(header::CONTENT_TYPE, "text/event-stream")], Body::from_stream(chunks))
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, body) in [
        (
            "providers/continuation-openai",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"continuation-secret"
            }),
        ),
        (
            "combos/continuation-chat",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"continuation-openai","model":"continuation-model"}]
            }),
        ),
        (
            "client-keys/continuation-client",
            serde_json::json!({"label":"Continuation", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "global-settings/stream_recovery",
            serde_json::json!({"enabled":true,"continue_mid_stream":true}),
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{path}: {text}");
    }
    let streamed = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"continuation-chat",
            "messages":[{"role":"user","content":"finish the sentence"}],
            "stream":true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status(), StatusCode::OK);
    let streamed = streamed.text().await.unwrap();
    let text = streamed
        .split("\n\n")
        .filter_map(|frame| frame.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<serde_json::Value>(data).ok())
        .filter_map(|chunk| {
            chunk["choices"][0]["delta"]["content"]
                .as_str()
                .map(str::to_owned)
        })
        .collect::<String>();
    assert_eq!(text, "The quick brown fox jumps", "{streamed}");
    assert!(streamed.trim_end().ends_with("data: [DONE]"), "{streamed}");
    let prefills = prefills.lock().unwrap();
    assert_eq!(prefills.len(), 1);
    let messages = prefills[0]["messages"].as_array().unwrap();
    assert_eq!(
        messages.last().unwrap(),
        &serde_json::json!({"role":"assistant","content":"The quick brown fox"})
    );

    gateway_task.abort();
    upstream_task.abort();
}
