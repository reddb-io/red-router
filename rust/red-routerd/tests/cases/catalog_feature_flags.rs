#[tokio::test]
async fn catalog_feature_flags_control_public_listing_and_keep_authorized_routes_live() {
    use serde_json::{json, Value};
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("catalog-flags.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen = calls.clone();
    let upstream = Router::new()
        .route("/v1/models", get(|| async {
            Json(json!({"data":[
                {"id":"reasoner","name":"Reasoner","supportedThinkingEfforts":["low","high"]},
                {"id":"blocked-model","name":"Restricted"},
                {"id":"claude-opus-4-6","name":"Opus"}
            ]}))
        }))
        .route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(body);
                Json(json!({"id":"flag-chat","object":"chat.completion",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}))
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let upstream_task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let flags = format!("{base}/api/settings/feature-flags");
    let admin = |path: &str| {
        client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
    };
    assert_eq!(
        client.get(&flags).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        admin("providers/flag-account")
            .json(&json!({
                "provider":"openai-compatible","upstream_url":endpoint,"api_key":"flag-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .post(format!("{base}/api/admin/providers/flag-account/discovery"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(admin("client-keys/flag-client").json(&json!({
        "label":"Feature flag reader","api_key":RUST_CLIENT_KEY,"scopes":["inference:chat"],
        "allowed_models":["*"],"blocked_models":["openai-compatible/blocked-model","openai-compatible/reasoner-low"]
    })).send().await.unwrap().status(), StatusCode::OK);
    for bad in [
        json!({"key":"UNKNOWN","value":"true"}),
        json!({"key":"NO_THINKING_ALIAS_ENABLED","value":true}),
        json!({"key":"MODELS_CATALOG_PREFIX_MODE","value":"unsupported"}),
    ] {
        assert_eq!(
            client
                .put(&flags)
                .bearer_auth(ADMIN_KEY)
                .json(&bad)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    let set = |key: &str, value: &str| {
        client
            .put(&flags)
            .bearer_auth(ADMIN_KEY)
            .json(&json!({"key":key,"value":value}))
    };
    let list = || {
        let request = client
            .get(format!("{base}/v1/models"))
            .bearer_auth(RUST_CLIENT_KEY);
        async move {
            let body = request.send().await.unwrap().json::<Value>().await.unwrap();
            body["data"].as_array().unwrap().clone()
        }
    };
    let effort = "OMNIROUTE_DISABLE_THINKING_LEVEL_VARIANTS";
    let suppress = "NO_THINKING_ALIAS_ENABLED";
    let include = "MODEL_CATALOG_INCLUDE_NAMES";
    // The mutation lock covers read + update, not just the last write.
    let (one, two) = tokio::join!(set(effort, "false").send(), set(suppress, "true").send());
    assert_eq!(one.unwrap().status(), StatusCode::OK);
    assert_eq!(two.unwrap().status(), StatusCode::OK);
    assert_eq!(
        set(include, "yes").send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        set("EXPOSE_CC_DISCOVERY_ALIASES", "true")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        admin("global-settings/cc_discovery_aliases")
            .json(&json!({
                "provider:openai-compatible":"off","model:openai-compatible/reasoner":"on"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let expanded = list().await;
    let no_think = "no-think/openai-compatible/claude-opus-4-6";
    let high = "openai-compatible/reasoner-high";
    let mirror = "claude/openai-compatible/reasoner";
    // Operator filters run before mirrors and effort aliases. Changes are
    // live, independent and never widen the client key's block list.
    for (key, hide, show) in [
        ("blocked_providers", json!(["openai-compatible"]), json!([])),
        ("hide_paid_models", json!(true), json!(false)),
    ] {
        for (value, visible) in [(hide, false), (show, true)] {
            let result = admin(&format!("global-settings/{key}"))
                .json(&value)
                .send()
                .await
                .unwrap();
            assert_eq!(result.status(), StatusCode::OK, "{key}");
            let rows = list().await;
            for id in [high, no_think, mirror, "openai-compatible/reasoner"] {
                assert_eq!(rows.iter().any(|r| r["id"] == id), visible, "{id} {key}");
            }
            assert!(!rows
                .iter()
                .any(|r| r["id"].as_str().unwrap().contains("blocked-model")));
        }
    }
    for id in [high, no_think, mirror] {
        assert!(
            expanded.iter().any(|r| r["id"] == id),
            "missing {id} in {expanded:?}"
        );
    }
    assert!(expanded
        .iter()
        .any(|r| r["id"] == "openai-compatible/reasoner" && r["name"] == "Reasoner"));
    assert!(!expanded
        .iter()
        .any(|r| r["id"] == "claude/openai-compatible/claude-opus-4-6"
            || r["id"] == "openai-compatible/reasoner-low"
            || r["id"].as_str().unwrap().contains("blocked-model")));
    let response = set(effort, "true")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(response["previousValue"], "false");
    assert_eq!(response["source"], "db");
    assert_eq!(response["requiresRestart"], false);
    assert_eq!(
        set(include, "false").send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        admin("global-settings/hide_no_think_variants")
            .json(&true)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let hidden = list().await;
    assert!(!hidden
        .iter()
        .any(|r| r["id"] == high || r["id"] == no_think || r.get("name").is_some()));
    for model in [high, no_think, mirror] {
        let response = chat_model(&client, &base, RUST_CLIENT_KEY, model).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{model}: {}",
            response.text().await.unwrap()
        );
    }
    assert_eq!(
        set(suppress, "false").send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        chat_model(&client, &base, RUST_CLIENT_KEY, no_think)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0]["model"], "reasoner");
        assert_eq!(calls[0]["reasoning_effort"], "high");
        assert_eq!(calls[1]["model"], "claude-opus-4-6");
        assert_eq!(calls[1]["reasoning_effort"], "none");
        assert_eq!(calls[2]["model"], "reasoner");
    }
    let saved = database.global_settings().await.unwrap();
    assert_eq!(saved["feature_flags"][suppress], "false");
    let all = client
        .get(&flags)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(all["flags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["key"] == suppress && f["effectiveValue"] == "false" && f["source"] == "db"));
    assert_eq!(
        all["summary"]["total"],
        all["flags"].as_array().unwrap().len()
    );
    let removed = client
        .put(&flags)
        .bearer_auth(ADMIN_KEY)
        .json(&json!({"key":suppress}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_ne!(removed["source"], "db");
    let clear = client
        .delete(&flags)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(clear["cleared"], 3);
    let reset = database.global_settings().await.unwrap();
    assert_eq!(reset["feature_flags"], json!({}));
    assert_eq!(reset["hide_no_think_variants"], true);
    assert_eq!(reset["cc_discovery_aliases"], saved["cc_discovery_aliases"]);
    gateway_task.abort();
    upstream_task.abort();
}
