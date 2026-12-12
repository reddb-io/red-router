// A translated Chat response can carry headroom for a Claude Code bridge.
// Neither the quota check nor the persisted ledger may charge that headroom.
#[tokio::test]
async fn client_usage_buffer_updates_live_and_only_changes_delivery() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("client-usage.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let upstream = mixed_upstream().await;
    let (base, task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let put = |path: &str, value: serde_json::Value| {
        client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&value)
            .send()
    };
    for (path, body) in [
        (
            "providers/usage-bridge",
            serde_json::json!({
                "provider":"anthropic-compatible-cc-local",
                "upstream_url":format!("http://{}/claude/v1/messages", upstream.address),
                "api_key":"mix-claude-secret"
            }),
        ),
        (
            "client-keys/usage-client",
            serde_json::json!({
                "label":"Bridge usage",
                "api_key":RUST_CLIENT_KEY,
                "enabled":true,
                "scopes":["inference:chat"],
                "allowed_endpoints":["chat"],
                "max_tokens_per_day":2_000,
                "reservation_tokens":1_000
            }),
        ),
        (
            "combos/bridge-chat",
            serde_json::json!({
                "protocol":"openai",
                "strategy":"priority",
                "targets":[{"provider_id":"usage-bridge","model":"claude-mixed"}]
            }),
        ),
    ] {
        let result = put(path, body).await.unwrap();
        assert_eq!(
            result.status(),
            StatusCode::OK,
            "{path}: {}",
            result.text().await.unwrap()
        );
    }
    let key = "global-settings/usage_token_buffer";
    for invalid in [
        serde_json::json!(-1),
        serde_json::json!(50_001),
        serde_json::json!(1.2),
    ] {
        assert_eq!(
            put(key, invalid).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    // A process override, if present, takes precedence over the persisted
    // setting. Don't mutate global environment from a parallel test.
    let override_tokens = std::env::var("USAGE_TOKEN_BUFFER").ok().and_then(|raw| {
        let value = raw.trim_start();
        let value = value.strip_prefix('+').unwrap_or(value);
        value[..value.bytes().take_while(u8::is_ascii_digit).count()]
            .parse::<u64>()
            .ok()
    });
    for (path, margin) in [("global-settings/usageTokenBuffer", 2500_u64), (key, 0)] {
        let written = put(path, margin.into()).await.unwrap();
        assert_eq!(written.status(), StatusCode::OK);
        let saved: serde_json::Value = written.json().await.unwrap();
        assert_eq!(saved["key"], "usage_token_buffer");
        assert_eq!(
            database.global_settings().await.unwrap()["usage_token_buffer"],
            margin
        );
        let answer = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&serde_json::json!({
                "model":"bridge-chat",
                "messages":[{"role":"user","content":format!("hello {margin}")}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            answer.status(),
            StatusCode::OK,
            "{}",
            answer.text().await.unwrap()
        );
        let answer: serde_json::Value = answer.json().await.unwrap();
        assert_eq!(
            answer["usage"]["prompt_tokens"],
            21 + override_tokens.unwrap_or(margin)
        );
        assert_eq!(answer["usage"]["completion_tokens"], 2);
        assert_eq!(
            answer["usage"]["total_tokens"],
            23 + override_tokens.unwrap_or(margin)
        );
        assert!(!answer.to_string().contains("context_budget_"));
    }
    assert_eq!(upstream.calls("claude"), 2);
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT tokens_input,tokens_output FROM redrouter_usage_ledger WHERE key_id='usage-client'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, vec![(21, 2), (21, 2)]);
    pool.close().await;
    task.abort();
    upstream.task.abort();
}
