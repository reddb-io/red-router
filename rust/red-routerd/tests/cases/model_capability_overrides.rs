// Legacy model_capability_overrides: the admin route, the caps the
// output-token budget enforces (a combo skips a target whose input cap
// refuses the prompt, the output cap bounds the output fields) and the
// advertised limits.
#[tokio::test]
async fn model_capability_overrides_drive_the_budget_and_the_listing() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("caps.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream_url, bodies, upstream_task) = captured_provider("caps-secret", "ok").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, body) in [
        (
            "providers/caps-account",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":upstream_url,
                "api_key":"caps-secret"
            }),
        ),
        (
            "combos/caps-combo",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[
                    {"provider_id":"caps-account","model":"caps-small","context_window_tokens":100000},
                    {"provider_id":"caps-account","model":"caps-large","context_window_tokens":100000}
                ]
            }),
        ),
        (
            "client-keys/caps-client",
            serde_json::json!({
                "label":"Caps client",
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
    let endpoint = format!("{base}/api/admin/model-capability-overrides");
    assert_eq!(
        client.get(&endpoint).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let listed: serde_json::Value = client
        .get(&endpoint)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed, serde_json::json!({"overrides":[]}));
    let patch = |body: serde_json::Value| {
        let (client, endpoint) = (client.clone(), endpoint.clone());
        async move {
            client
                .patch(&endpoint)
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap()
        }
    };
    for (body, message) in [
        (
            serde_json::json!({"target":"no-slash","key":"max_input_tokens","value":1000}),
            "Invalid or ambiguous model capability override target",
        ),
        (
            serde_json::json!({"target":"openai-compatible/caps-large","key":"reasoning_efforts","value":"low,turbo"}),
            "Unsupported reasoning effort: turbo",
        ),
        (
            serde_json::json!({"target":"openai-compatible/caps-large","key":"max_output_tokens","value":0}),
            "value must be a positive integer",
        ),
    ] {
        let response = patch(body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error: serde_json::Value = response.json().await.unwrap();
        assert_eq!(error["error"]["message"], message);
    }
    for body in [
        serde_json::json!({"target":"openai-compatible/caps-small","key":"max_input_tokens","value":"50"}),
        serde_json::json!({"target":"openai-compatible/caps-large","key":"max_output_tokens","value":1000}),
        serde_json::json!({"target":" openai-compatible / caps-large ","key":"reasoning_efforts","value":"low, HIGH"}),
    ] {
        assert_eq!(patch(body).await.status(), StatusCode::OK);
    }
    let listed: serde_json::Value = client
        .get(&endpoint)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut rows: Vec<(String, String, serde_json::Value)> = listed["overrides"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            assert_eq!(row["provider"], "openai-compatible");
            assert_eq!(
                row["target"],
                format!("openai-compatible/{}", row["modelId"].as_str().unwrap())
            );
            assert!(row["refreshedAt"].is_string());
            (
                row["modelId"].as_str().unwrap().to_owned(),
                row["key"].as_str().unwrap().to_owned(),
                row["value"].clone(),
            )
        })
        .collect();
    rows.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
    assert_eq!(
        rows,
        vec![
            (
                "caps-large".to_owned(),
                "max_output_tokens".to_owned(),
                serde_json::json!(1000)
            ),
            (
                "caps-large".to_owned(),
                "reasoning_efforts".to_owned(),
                serde_json::json!(["low", "high"])
            ),
            (
                "caps-small".to_owned(),
                "max_input_tokens".to_owned(),
                serde_json::json!(50)
            ),
        ]
    );

    // 430 serialized characters of messages: an estimate of 108 tokens, above
    // the small target's input cap.
    let chat = |letter: &'static str| {
        let (client, base, prompt) = (client.clone(), base.clone(), letter.repeat(400));
        async move {
            let response = client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(RUST_CLIENT_KEY)
                .json(&serde_json::json!({
                    "model":"caps-combo",
                    "max_tokens":5000,
                    "messages":[{"role":"user","content":prompt}]
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
    };
    chat("a").await;
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["model"], "caps-large");
        assert_eq!(bodies[0]["max_tokens"], 1000);
    }

    let models: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(RUST_CLIENT_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let combo = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == "caps-combo")
        .unwrap();
    assert_eq!(combo["context_length"], 100000);
    assert_eq!(combo["max_input_tokens"], 50);
    assert_eq!(combo["max_output_tokens"], 1000);
    assert!(combo["capabilities"].get("effort_tiers").is_none());
    assert_eq!(
        patch(serde_json::json!({"target":"openai-compatible/caps-small","key":"reasoning_efforts","value":"medium,high"})).await.status(),
        StatusCode::OK
    );
    let models: serde_json::Value = client
        .get(format!("{base}/v1/models?capabilities=reasoning"))
        .bearer_auth(RUST_CLIENT_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let combo = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "caps-combo")
        .unwrap_or_else(|| panic!("missing reasoning combo: {models}"));
    assert_eq!(
        combo["capabilities"]["effort_tiers"],
        serde_json::json!(["high"])
    );

    // Removing the input cap lets the small target serve again; the change
    // survives a restart.
    let response = client
        .delete(format!(
            "{endpoint}?target=openai-compatible%2Fcaps-small&key=max_input_tokens"
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let listed: serde_json::Value = response.json().await.unwrap();
    assert_eq!(listed["overrides"].as_array().unwrap().len(), 3);
    chat("b").await;
    assert_eq!(bodies.lock().unwrap()[1]["model"], "caps-small");
    gateway_task.abort();
    let restarted = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (restarted_base, restarted_task) = gateway(restarted).await;
    let listed: serde_json::Value = client
        .get(format!("{restarted_base}/api/model-capability-overrides"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["overrides"].as_array().unwrap().len(), 3);

    restarted_task.abort();
    upstream_task.abort();
}

// Legacy model_context_overrides through the same route: an operator window
// wins over the combo/catalog window, is a combo target's input cap and is
// the advertised context length.
#[tokio::test]
async fn context_length_overrides_widen_the_window_of_a_target() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("ctx.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream_url, bodies, upstream_task) = captured_provider("ctx-secret", "ok").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, body) in [
        (
            "providers/ctx-account",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":upstream_url,
                "api_key":"ctx-secret"
            }),
        ),
        (
            "combos/ctx-combo",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[{"provider_id":"ctx-account","model":"ctx-model","context_window_tokens":50}]
            }),
        ),
        (
            "client-keys/ctx-client",
            serde_json::json!({
                "label":"Context client",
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
    let chat = |letter: &'static str| {
        let (client, base, prompt) = (client.clone(), base.clone(), letter.repeat(400));
        async move {
            client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(RUST_CLIENT_KEY)
                .json(&serde_json::json!({
                    "model":"ctx-combo",
                    "max_tokens":5000,
                    "messages":[{"role":"user","content":prompt}]
                }))
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    assert_eq!(chat("a").await, StatusCode::BAD_REQUEST);
    let response = client
        .patch(format!("{base}/api/admin/model-capability-overrides"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"target":"openai-compatible/ctx-model","key":"context_length","value":100000}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let listed: serde_json::Value = response.json().await.unwrap();
    assert_eq!(listed["overrides"][0]["key"], "context_length");
    assert_eq!(listed["overrides"][0]["value"], 100000);
    assert_eq!(chat("b").await, StatusCode::OK);
    assert_eq!(bodies.lock().unwrap()[0]["max_tokens"], 5000);
    let models: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(RUST_CLIENT_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let combo = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == "ctx-combo")
        .unwrap();
    assert_eq!(combo["context_length"], 100000);
    assert_eq!(combo["max_input_tokens"], 100000);
    gateway_task.abort();
    upstream_task.abort();
}
