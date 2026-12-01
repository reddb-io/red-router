// Ported from the legacy Codex fingerprint convergence and turn-state guard
// (codexIdentity.ts withCodexFingerprintCredentials, buildHeaders,
// applyCodexClientMetadata; codexTurnState.ts; chatCore's provenance note): a
// Codex account presents one stable converged identity per client session in
// its headers and client_metadata with a fresh turn per request, the upstream
// turn state is relayed to the client, echoed back to the account that minted
// it and stripped when a failover sends it to another account.
#[tokio::test]
async fn codex_accounts_converge_the_client_identity_and_guard_the_turn_state() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("codex-identity.sqlite")).unwrap();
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
                let account = headers
                    .get("chatgpt-account-id")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                observed.lock().unwrap().push((headers, body));
                let events = [
                    serde_json::json!({"type":"response.created","response":{"model":"gpt-5.5"}}),
                    serde_json::json!({"type":"response.output_text.delta","delta":"hi"}),
                    serde_json::json!({"type":"response.completed","response":{"model":"gpt-5.5","usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}),
                ];
                (
                    [
                        (header::CONTENT_TYPE, "text/event-stream".to_owned()),
                        (
                            header::HeaderName::from_static("x-codex-turn-state"),
                            format!("blob-from-{account}"),
                        ),
                    ],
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
    let mut providers = Vec::new();
    for workspace in ["ws-identity-one", "ws-identity-two"] {
        let id_token = unverified_jwt(serde_json::json!({
            "email":format!("{workspace}@example.com"),
            "sub":format!("{workspace}-user"),
            "exp":expiry,
            "https://api.openai.com/auth":{
                "chatgpt_account_id":workspace,
                "chatgpt_user_id":format!("{workspace}-user")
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
                        "refresh_token":format!("{workspace}-refresh")
                    }
                }}
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(imported.status(), StatusCode::OK);
        let imported: serde_json::Value = imported.json().await.unwrap();
        providers.push(imported["connection"]["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/codex-identity-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Codex identity", "api_key":RUST_CLIENT_KEY, "enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for (combo, provider_id) in [("codex-one", &providers[0]), ("codex-two", &providers[1])] {
        let response = client
            .put(format!("{base}/api/admin/combos/{combo}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "protocol":"openai-responses",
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
    let send = |combo: &str, echo: Option<&str>| {
        let mut request = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth(RUST_CLIENT_KEY)
            .header("session-id", "client-session-1")
            .json(&serde_json::json!({
                "model":combo,
                "input":[{"role":"user","content":"hello"}],
                "stream":true
            }));
        if let Some(echo) = echo {
            request = request.header("x-codex-turn-state", echo);
        }
        request.send()
    };
    let header = |headers: &HeaderMap, name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };

    // The first turn: the converged identity goes upstream and the minted
    // turn state comes back to the client.
    let first = send("codex-one", None).await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(
        header(first.headers(), "x-codex-turn-state").as_deref(),
        Some("blob-from-ws-identity-one")
    );
    first.text().await.unwrap();
    // The second turn of the same session echoes it to the same account.
    let second = send("codex-one", Some("blob-from-ws-identity-one"))
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    second.text().await.unwrap();
    // A failover to the other account must not carry the first account's blob.
    let crossed = send("codex-two", Some("blob-from-ws-identity-one"))
        .await
        .unwrap();
    assert_eq!(crossed.status(), StatusCode::OK);
    assert_eq!(
        header(crossed.headers(), "x-codex-turn-state").as_deref(),
        Some("blob-from-ws-identity-two")
    );
    crossed.text().await.unwrap();

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    let (first, second, crossed) = (&seen[0], &seen[1], &seen[2]);
    let session = header(&first.0, "session-id").unwrap();
    let thread = header(&first.0, "thread-id").unwrap();
    let installation = header(&first.0, "x-codex-installation-id").unwrap();
    assert_eq!(session.len(), 36);
    assert_ne!(session, "client-session-1");
    assert_ne!(thread, session);
    assert_eq!(
        header(&first.0, "session_id").as_deref(),
        Some(session.as_str())
    );
    assert_eq!(
        header(&first.0, "x-client-request-id").as_deref(),
        Some(thread.as_str())
    );
    assert_eq!(
        header(&first.0, "x-codex-window-id"),
        Some(format!("{thread}:0"))
    );
    let metadata: serde_json::Value =
        serde_json::from_str(&header(&first.0, "x-codex-turn-metadata").unwrap()).unwrap();
    assert_eq!(metadata["thread_source"], "user");
    assert_eq!(metadata["installation_id"], installation.as_str());
    assert_eq!(metadata["thread_id"], thread.as_str());
    let client_metadata = &first.1["client_metadata"];
    assert_eq!(
        client_metadata["x-codex-installation-id"],
        installation.as_str()
    );
    assert_eq!(client_metadata["session_id"], session.as_str());
    assert_eq!(client_metadata["thread_id"], thread.as_str());
    assert_eq!(client_metadata["turn_id"], metadata["turn_id"]);
    assert_eq!(header(&first.0, "x-codex-turn-state"), None);
    // The same session converges to the same identity with a fresh turn, and
    // carries the same-account echo.
    assert_eq!(header(&second.0, "session-id"), Some(session.clone()));
    assert_eq!(header(&second.0, "thread-id"), Some(thread.clone()));
    assert_eq!(
        header(&second.0, "x-codex-installation-id"),
        Some(installation.clone())
    );
    assert_ne!(
        second.1["client_metadata"]["turn_id"],
        client_metadata["turn_id"]
    );
    assert_eq!(
        header(&second.0, "x-codex-turn-state").as_deref(),
        Some("blob-from-ws-identity-one")
    );
    // Another account: another identity, and the foreign echo stripped.
    assert_ne!(header(&crossed.0, "session-id"), Some(session));
    assert_ne!(
        header(&crossed.0, "x-codex-installation-id"),
        Some(installation)
    );
    assert_eq!(header(&crossed.0, "x-codex-turn-state"), None);

    gateway_task.abort();
    upstream_task.abort();
}
