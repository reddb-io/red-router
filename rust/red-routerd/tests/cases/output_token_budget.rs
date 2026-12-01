// Legacy enforceOutputTokenBudget: each target is checked against its
// context window before translation; a combo skips a target that cannot
// hold the prompt, output fields are capped to the room left, and a prompt
// no target can hold is refused locally with `context_length_exceeded`.
#[tokio::test]
async fn the_output_token_budget_skips_small_targets_and_caps_output_fields() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("budget.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream_url, bodies, upstream_task) = captured_provider("budget-secret", "ok").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, body) in [
        (
            "providers/budget-account",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":upstream_url,
                "api_key":"budget-secret"
            }),
        ),
        (
            "combos/budget-combo",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[
                    {"provider_id":"budget-account","model":"budget-small","context_window_tokens":50},
                    {"provider_id":"budget-account","model":"budget-large","context_window_tokens":100000}
                ]
            }),
        ),
        (
            "combos/budget-tight",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[
                    {"provider_id":"budget-account","model":"budget-small","context_window_tokens":50}
                ]
            }),
        ),
        (
            "client-keys/budget-client",
            serde_json::json!({
                "label":"Budget client",
                "api_key":RUST_CLIENT_KEY,
                "scopes":["inference:chat"]
            }),
        ),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/{path}"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{path}"
        );
    }
    // 430 serialized characters of messages: an estimate of 108 tokens.
    let prompt = "a".repeat(400);
    let chat = |model: &'static str, limits: serde_json::Value| {
        let (client, base, prompt) = (client.clone(), base.clone(), prompt.clone());
        async move {
            let mut body = serde_json::json!({
                "model":model,
                "messages":[{"role":"user","content":prompt}]
            });
            for (field, value) in limits.as_object().unwrap() {
                body[field] = value.clone();
            }
            client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(RUST_CLIENT_KEY)
                .json(&body)
                .send()
                .await
                .unwrap()
        }
    };

    let response = chat("budget-combo", serde_json::json!({"max_tokens":500000})).await;
    assert_eq!(response.status(), StatusCode::OK);
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1, "the small target is skipped");
        assert_eq!(bodies[0]["model"], "budget-large");
        assert_eq!(bodies[0]["max_tokens"], 100000 - 108);
    }

    let refused = chat("budget-tight", serde_json::json!({"max_tokens":10})).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(refused["error"]["type"], "invalid_request_error");
    assert_eq!(refused["error"]["code"], "context_length_exceeded");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with("Input exceeds maximum input tokens for ")
            && message.contains("estimated 108 input tokens, max input 50."),
        "{message}"
    );
    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "nothing reached the upstream"
    );

    // The legacy DISABLE_CONTEXT_WINDOW_CHECKS switch: the window no longer
    // refuses, invalid values are still dropped.
    assert_eq!(
        client
            .put(format!(
                "{base}/api/admin/global-settings/context_window_checks_disabled"
            ))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!(true))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let response = chat(
        "budget-tight",
        serde_json::json!({"max_tokens":0,"max_completion_tokens":500000}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[1]["model"], "budget-small");
        assert!(bodies[1].get("max_tokens").is_none());
        assert_eq!(bodies[1]["max_completion_tokens"], 500000);
    }

    gateway_task.abort();
    upstream_task.abort();
}

// The unrouted active-provider path is checked too: the request's model at
// the active provider (here the legacy `openai` registry window, 128000).
#[tokio::test]
async fn the_output_token_budget_covers_the_active_provider_path() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("budget-live.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream_url, bodies, upstream_task) = captured_provider("live-secret", "ok").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/live-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openai",
                "upstream_url":upstream_url,
                "api_key":"live-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let send = |content: String| {
        chat_model_with_body(
            &client,
            &base,
            CLIENT_KEY,
            serde_json::json!({
                "model":"fixture-model",
                "max_tokens":500000,
                "messages":[{"role":"user","content":content}]
            }),
        )
    };
    let response = send("a".repeat(400)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(bodies.lock().unwrap()[0]["max_tokens"], 128000 - 108);
    let refused = send("b".repeat(600_000)).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(refused["error"]["code"], "context_length_exceeded");
    assert!(refused["error"]["message"]
        .as_str()
        .unwrap()
        .contains("estimated 150008 input tokens, limit 128000."));
    assert_eq!(bodies.lock().unwrap().len(), 1);
    gateway_task.abort();
    upstream_task.abort();
}

// Legacy reactive context compaction: with prompt compression on (engines
// off), a history above the target's window is compacted before the budget
// instead of being refused.
#[tokio::test]
async fn context_compaction_fits_long_histories_before_the_budget() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("budget-compaction.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream_url, bodies, upstream_task) = captured_provider("compact-secret", "ok").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, body) in [
        (
            "providers/compact-account",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":upstream_url,
                "api_key":"compact-secret"
            }),
        ),
        (
            "combos/compact-combo",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[{"provider_id":"compact-account","model":"compact-model","context_window_tokens":2000}]
            }),
        ),
        (
            "client-keys/compact-client",
            serde_json::json!({
                "label":"Compaction client",
                "api_key":RUST_CLIENT_KEY,
                "scopes":["inference:chat"]
            }),
        ),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/{path}"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let mut messages = vec![serde_json::json!({"role":"system","content":"rules"})];
    for turn in 0..20 {
        messages.push(
            serde_json::json!({"role":"user","content":format!("{turn} {}", "u".repeat(400))}),
        );
        messages.push(
            serde_json::json!({"role":"assistant","content":format!("{turn} {}", "a".repeat(400))}),
        );
    }
    messages.push(serde_json::json!({"role":"user","content":"last question"}));
    let ask = || {
        let (client, base, messages) = (client.clone(), base.clone(), messages.clone());
        async move {
            client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(RUST_CLIENT_KEY)
                .json(&serde_json::json!({"model":"compact-combo","messages":messages}))
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    let configure = |enabled: bool| {
        let request = client
            .put(format!("{base}/api/admin/global-settings/compression"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"enabled":enabled,"defaultMode":"off"}));
        async move { request.send().await.unwrap().status() }
    };
    assert_eq!(ask().await, StatusCode::BAD_REQUEST);
    assert_eq!(configure(true).await, StatusCode::OK);
    assert_eq!(ask().await, StatusCode::OK);
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        let sent = bodies[0]["messages"].as_array().unwrap();
        assert!(sent.len() < messages.len());
        assert_eq!(
            sent[0]["content"],
            "[Context compressed: earlier messages removed to fit context window]\nrules"
        );
        assert_eq!(sent.last().unwrap()["content"], "last question");
    }
    gateway_task.abort();
    upstream_task.abort();
}
