// Legacy prompt compression (chatCore with lite and session-dedup): on, a
// plan from `defaultMode`, an engines map or the per-request header rewrites
// the client body before it goes upstream and the answer carries
// `X-OmniRoute-Compression`; the key opt-out and the model exclusions keep
// the body intact. Each run is recorded in the compression analytics.
#[tokio::test]
async fn compression_plans_rewrite_the_client_body_before_it_goes_upstream() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("prompt-compression.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_prompt_compression_dashboard(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_dashboard_prompt_compression() {
    let (backend, url) = disposable_dashboard_backend();
    exercise_prompt_compression_dashboard(backend, &url).await;
}

async fn exercise_prompt_compression_dashboard(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let seen = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let captured = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let captured = captured.clone();
            async move {
                captured.lock().unwrap().push(body.clone());
                Json(serde_json::json!({
                    "id":"chat-1","object":"chat.completion","model":body["model"],
                    "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/compress-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"compress-api","upstream_url":upstream,"api_key":"compress-account-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "prompt-compression-key-1234567890";
    let opted_out = "prompt-compression-off-key-123456";
    for (id, secret, disabled) in [("compress", key, false), ("compress-off", opted_out, true)] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "label":id,"api_key":secret,"scopes":["inference:chat"],
                    "allowed_models":["compress-api/model-1"],"compression_disabled":disabled
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let configure = |value: serde_json::Value| {
        let request = client
            .put(format!("{base}/api/admin/global-settings/compression"))
            .bearer_auth(ADMIN_KEY)
            .json(&value);
        async move { request.send().await.unwrap().status() }
    };
    let ask = |secret: &'static str, header: Option<(&'static str, &'static str)>| {
        let mut request = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(secret)
            .json(&serde_json::json!({
                "model":"compress-api/model-1",
                "messages":[{"role":"user","content":"first line\n\n\n\nsecond line   "}]
            }));
        if let Some((name, value)) = header {
            request = request.header(name, value);
        }
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response
                .headers()
                .get("x-omniroute-compression")
                .map(|value| value.to_str().unwrap().to_owned())
        }
    };
    let last = || seen.lock().unwrap().last().unwrap()["messages"][0]["content"].clone();
    let original = serde_json::Value::from("first line\n\n\n\nsecond line   ");
    let compressed = serde_json::Value::from("first line\n\nsecond line");

    // Off by default: no header, the body goes up intact.
    assert_eq!(ask(key, None).await, None);
    assert_eq!(last(), original);
    // Enabling alone runs nothing, as in the legacy router.
    assert_eq!(
        configure(serde_json::json!({"enabled":true})).await,
        StatusCode::OK
    );
    assert_eq!(ask(key, None).await.as_deref(), Some("off; source=default"));
    assert_eq!(last(), original);
    // A per-request header picks an engine of the default combo.
    assert_eq!(
        ask(key, Some(("x-omniroute-compression", "engine:lite")))
            .await
            .as_deref(),
        Some("lite; source=request-header")
    );
    assert_eq!(last(), compressed);
    // defaultMode lite compresses every request; the header can turn it off.
    assert_eq!(
        configure(serde_json::json!({"enabled":true,"defaultMode":"lite"})).await,
        StatusCode::OK
    );
    assert_eq!(
        ask(key, None).await.as_deref(),
        Some("lite; source=default")
    );
    assert_eq!(last(), compressed);
    assert_eq!(
        ask(key, Some(("x-red-router-token-saver", "off")))
            .await
            .as_deref(),
        Some("off; source=request-header")
    );
    assert_eq!(last(), original);
    // The key opt-out and a model exclusion keep the body intact.
    assert_eq!(
        ask(opted_out, None).await.as_deref(),
        Some("off; source=off")
    );
    assert_eq!(last(), original);
    assert_eq!(
        configure(
            serde_json::json!({"enabled":true,"defaultMode":"lite","exclusions":["MODEL-*"]})
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(ask(key, None).await.as_deref(), Some("off; source=off"));
    assert_eq!(last(), original);

    // A stacked run (the default combo) annotates the header with its tokens
    // and rules, as legacy formatCompressionAnnotation does.
    assert_eq!(
        configure(serde_json::json!({"enabled":true,"defaultMode":"stacked"})).await,
        StatusCode::OK
    );
    let block = "line one of a shared block\nline two of a shared block\nline three of a shared block\nline four";
    let stacked = |messages: serde_json::Value| {
        let request = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(key)
            .json(&serde_json::json!({"model":"compress-api/model-1","messages":messages}));
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response
                .headers()
                .get("x-omniroute-compression")
                .map(|value| value.to_str().unwrap().to_owned())
                .unwrap()
        }
    };
    let header = stacked(serde_json::json!([
        {"role":"user","content":block},
        {"role":"user","content":block},
        {"role":"assistant","content":"ok"},
        {"role":"user","content":"next"}
    ]))
    .await;
    assert!(
        header.starts_with("stacked; source=default; tokens=")
            && header.ends_with("; rules: deduplicated-1-blocksx1"),
        "{header}"
    );
    assert!(
        seen.lock().unwrap().last().unwrap()["messages"][1]["content"]
            .as_str()
            .unwrap()
            .starts_with("[dedup:ref sha=")
    );
    // Nothing to save: no annotation, and a skip row in the analytics.
    assert_eq!(
        stacked(serde_json::json!([{"role":"user","content":"hello"}])).await,
        "stacked; source=default"
    );

    // The runs land in the compression analytics, written off the request
    // path: two lite runs, one stacked run with savings and one skip.
    let analytics = |path: &'static str| {
        let request = client.get(format!("{base}{path}")).bearer_auth(ADMIN_KEY);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            (status, response.json::<serde_json::Value>().await.unwrap())
        }
    };
    let summary = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (status, summary) = analytics("/api/analytics/compression?since=all").await;
            assert_eq!(status, StatusCode::OK);
            if summary["totalRequests"] == 3 && summary["totalSkipped"] == 1 {
                break summary;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("compression analytics rows");
    assert_eq!(summary["byMode"]["lite"]["count"], 2);
    assert_eq!(summary["byMode"]["stacked"]["count"], 1);
    assert_eq!(summary["byMode"]["stacked"]["skipped"], 1);
    assert_eq!(summary["byEngine"]["stacked"]["count"], 1);
    assert_eq!(summary["byCompressionCombo"]["default-caveman"]["count"], 1);
    assert_eq!(summary["bySkipReason"]["no_savings"], 1);
    assert_eq!(summary["validationFallbacks"], 0);
    assert!(
        summary["byMode"]["stacked"]["tokensSaved"]
            .as_i64()
            .unwrap()
            > 0
    );
    assert_eq!(summary["last24h"].as_array().unwrap().len(), 24);
    let hourly: i64 = summary["last24h"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hour| hour["count"].as_i64().unwrap())
        .sum();
    assert_eq!(hourly, 3);
    // Per engine: the stacked breakdown plus the single-engine lite runs.
    let (status, dedup) = analytics("/api/context/analytics/engine?engineId=session-dedup").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dedup["runs"], 1);
    assert_eq!(dedup["days"], 7);
    assert!(dedup["tokensSaved"].as_i64().unwrap() > 0);
    let (_, lite) = analytics("/api/context/analytics/engine?engineId=lite&days=30").await;
    assert_eq!(lite["runs"], 3);
    assert_eq!(lite["days"], 30);
    let (status, _) = analytics("/api/context/analytics/engine").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Caveman alone (the legacy standard mode) drops filler and reports its
    // rules; in a stack it runs when its own settings enable it.
    let prose = "Sure! I would be happy to help. Could you please basically explain in detail how the cache works? Thank you so much!";
    assert_eq!(
        configure(serde_json::json!({"enabled":true,"defaultMode":"standard"})).await,
        StatusCode::OK
    );
    assert_eq!(
        stacked(serde_json::json!([{"role":"user","content":prose}])).await,
        "standard; source=default; tokens=29->11; rules: filler_adverbsx1, pleasantriesx1, polite_framingx1, verbose_instructionsx1"
    );
    assert_eq!(
        seen.lock().unwrap().last().unwrap()["messages"][0]["content"],
        "Help. Explain how the cache works? So much!"
    );
    assert_eq!(
        configure(serde_json::json!({
            "enabled":true,
            "engines":{"lite":{"enabled":true},"caveman":{"enabled":true,"level":"full"}},
            "caveman":{"enabled":true}
        }))
        .await,
        StatusCode::OK
    );
    let header = stacked(serde_json::json!([{"role":"user","content":prose}])).await;
    assert!(
        header.starts_with("stacked; source=default; tokens="),
        "{header}"
    );
    assert!(header.contains("pleasantriesx1"), "{header}");
    assert_ne!(
        seen.lock().unwrap().last().unwrap()["messages"][0]["content"],
        prose
    );
    assert_eq!(
        configure(serde_json::json!({"enabled":true,"engines":{"omniglyph":{"enabled":true}}}))
            .await,
        StatusCode::BAD_REQUEST
    );
    let status = client
        .get(format!("{base}/api/analytics/compression"))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Trigger on the original input, before upstream translation and with
    // no combo override on this direct provider route.
    assert_eq!(
        configure(serde_json::json!({
            "enabled":true,"autoTriggerTokens":1, "autoTriggerMode":"lite",
            "comboOverrides":{"compress-api/model-1":"off"},
            "proactiveConfig":{"thresholdRatio":0.6}
        }))
        .await,
        StatusCode::OK
    );
    assert_eq!(
        ask(key, None).await.as_deref(),
        Some("lite; source=auto-trigger")
    );
    assert_eq!(last(), compressed);
    assert_eq!(
        ask(key, Some(("x-omniroute-compression", "off")))
            .await
            .as_deref(),
        Some("off; source=request-header")
    );
    assert_eq!(last(), original);
    assert_eq!(
        ask(opted_out, None).await.as_deref(),
        Some("off; source=off")
    );
    assert_eq!(last(), original);
    assert_eq!(
        configure(serde_json::json!({"proactiveConfig":{"thresholdRatio":1}})).await,
        StatusCode::BAD_REQUEST
    );

    gateway_task.abort();
    upstream_task.abort();
}
