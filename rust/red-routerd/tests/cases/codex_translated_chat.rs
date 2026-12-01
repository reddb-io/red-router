// Ported from the translated (non-passthrough) path of the legacy CodexExecutor
// (transformRequest without _nativeCodexPassthrough, the reasoning input policy
// it applies, and the replayed-reasoning rejection rewrite of execute;
// tests/unit/codex-reasoning-replay-rejection.test.ts): a Chat Completions
// client reaches a Codex account through the Responses translation with the
// Codex headers and shaping, and Codex refusing a replayed reasoning item
// answers the stable invalid_encrypted_content code.
#[tokio::test]
async fn codex_accounts_serve_translated_chat_and_name_reasoning_replay_rejections() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("codex-translated.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let seen: Arc<Mutex<Vec<(HeaderMap, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let observed = seen.clone();
    let app = Router::new().route(
        "/responses",
        post(move |headers: HeaderMap, body: Bytes| {
            let observed = observed.clone();
            async move {
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                observed.lock().unwrap().push((headers, body.clone()));
                if body.to_string().contains("replayed turn") {
                    return (
                        StatusCode::BAD_REQUEST,
                        [(header::CONTENT_TYPE, "application/json")],
                        r#"{"error":{"type":"invalid_request_error","code":"","message":"The encrypted content for item rs_0123456789abcdef could not be verified. Reason: Encrypted content could not be decrypted or parsed."}}"#.to_owned(),
                    )
                        .into_response();
                }
                let events = [
                    serde_json::json!({"type":"response.created","response":{"model":"gpt-5.5"}}),
                    serde_json::json!({"type":"response.output_text.delta","delta":"from "}),
                    serde_json::json!({"type":"response.output_text.delta","delta":"codex"}),
                    serde_json::json!({"type":"response.completed","response":{"model":"gpt-5.5","usage":{"input_tokens":4,"output_tokens":2,"total_tokens":6}}}),
                ];
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    events
                        .iter()
                        .map(|event| format!("data: {event}\n\n"))
                        .collect::<String>(),
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let token_endpoint = Url::parse(&format!("http://{address}/token")).unwrap();
    let control = ControlPlane::new_with_oauth_refresh_endpoints(
        database,
        ADMIN_KEY,
        STORAGE_KEY,
        false,
        token_endpoint.clone(),
        token_endpoint,
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3_600;
    let id_token = unverified_jwt(serde_json::json!({
        "email":"codex-translated@example.com",
        "sub":"codex-translated-user",
        "exp":expiry,
        "https://api.openai.com/auth":{
            "chatgpt_account_id":"ws-translated",
            "chatgpt_user_id":"codex-translated-user"
        }
    }));
    let access_token = unverified_jwt(serde_json::json!({"exp":expiry}));
    let imported = client
        .post(format!("{base}/api/providers/codex-auth/import"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "source":{"kind":"json","json":{
                "auth_mode":"chatgpt",
                "tokens":{
                    "id_token":id_token,
                    "access_token":access_token,
                    "refresh_token":"codex-translated-refresh"
                }
            }}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(imported.status(), StatusCode::OK);
    let imported: serde_json::Value = imported.json().await.unwrap();
    let provider_id = imported["connection"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/codex-translated-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Codex translated", "api_key":RUST_CLIENT_KEY, "enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for (combo, protocol) in [
        ("codex-chat", "openai-to-responses"),
        ("codex-native", "openai-responses"),
    ] {
        let response = client
            .put(format!("{base}/api/admin/combos/{combo}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "protocol":protocol,
                "strategy":"priority",
                "targets":[{"provider_id":provider_id,"model":"gpt-5.5"}]
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    // A chat client on a Codex account: translated, shaped and folded back.
    let folded = chat_model_with_body(
        &client,
        &base,
        RUST_CLIENT_KEY,
        serde_json::json!({
            "model":"codex-chat",
            "messages":[{"role":"user","content":"hello"}],
            "temperature":0.3,
            "max_tokens":20
        }),
    )
    .await;
    let status = folded.status();
    let text = folded.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let folded: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        folded["choices"][0]["message"]["content"], "from codex",
        "{text}"
    );
    {
        let seen = seen.lock().unwrap();
        let (headers, body) = &seen[0];
        assert_eq!(headers["originator"], "codex_cli_rs");
        assert_eq!(headers[header::ACCEPT], "text/event-stream");
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(body["instructions"], "You are a ChatGPT agent.");
        for key in ["temperature", "max_tokens", "max_output_tokens", "messages"] {
            assert!(body.get(key).is_none(), "{key}: {body}");
        }
        let allowed = [
            "model",
            "input",
            "instructions",
            "tools",
            "tool_choice",
            "stream",
            "store",
            "reasoning",
            "service_tier",
            "include",
            "previous_response_id",
            "prompt_cache_key",
            "client_metadata",
            "text",
            "parallel_tool_calls",
        ];
        for key in body.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "{key}: {body}");
        }
    }

    // Codex refusing a replayed reasoning item: the stable public code.
    let rejected = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"codex-native",
            "input":[
                {"type":"reasoning","id":"rs_0123456789abcdef","encrypted_content":"gAAAA","summary":[]},
                {"type":"message","role":"user","content":[{"type":"input_text","text":"replayed turn"}]}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    let rejected: serde_json::Value = rejected.json().await.unwrap();
    assert_eq!(
        rejected["error"]["code"], "invalid_encrypted_content",
        "{rejected}"
    );
    assert_eq!(
        rejected["error"]["type"], "invalid_request_error",
        "{rejected}"
    );
    assert!(rejected["error"]["message"]
        .as_str()
        .unwrap()
        .contains("rs_0123456789abcdef"));

    gateway_task.abort();
    upstream_task.abort();
}
