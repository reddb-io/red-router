// Ported from the legacy Kimi Coding account (registry `kimi-coding` and
// `kimi-coding-apikey`, open-sse/executors/kimi.ts and
// tokenRefresh/providers/kimiCoding.ts): a staged Kimi Code session adopts with
// its device identity and exclusions, refreshes through the form grant with
// that identity (a revoked one needs re-authentication), and serves chat and
// Messages requests at `/coding/v1/messages?beta=true` with x-api-key, the
// Kimi Code identity headers and the executor's thinking policy; a staged API
// key adopts as a non-expiring credential without the identity headers.
#[tokio::test]
async fn staged_kimi_coding_accounts_refresh_and_serve_messages() {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("kimi-legacy.sqlite");
    let destination = directory.path().join("kimi-native.sqlite");
    let source_url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&source)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    let dest_url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&destination)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    let source_db = sqlx::SqlitePool::connect(&source_url).await.unwrap();
    sqlx::raw_sql("CREATE TABLE provider_connections (id TEXT PRIMARY KEY,provider TEXT,auth_type TEXT,is_active INTEGER,tenant_id TEXT,name TEXT,display_name TEXT,email TEXT,access_token TEXT,refresh_token TEXT,id_token TEXT,provider_specific_data TEXT,project_id TEXT,token_type TEXT,scope TEXT,per_key_proxy_enabled INTEGER,proxy_enabled INTEGER,max_concurrent INTEGER,priority INTEGER,global_priority INTEGER,backoff_level INTEGER,rate_limit_protection INTEGER,quota_window_thresholds_json TEXT,rate_limit_overrides_json TEXT,rate_limited_until TEXT,default_model TEXT,\"group\" TEXT,api_key TEXT,test_status TEXT,error_code TEXT,last_error TEXT,last_error_type TEXT,last_error_source TEXT,expires_at TEXT,token_expires_at TEXT)")
        .execute(&source_db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,email,access_token,refresh_token,token_type,provider_specific_data,expires_at) VALUES ('kimi-staged','kimi-coding','oauth',1,'red','Kimi account','kimi@example.com','kimi-initial','kimi-refresh','Bearer',?,'2033-05-18T03:33:20Z')")
        .bind(serde_json::json!({"deviceId":"0123456789abcdef0123456789abcdef","deviceName":"Ada Mac","deviceModel":"macOS 15.1 arm64","osVersion":"24.1.0","excludedModels":["private-*"]}).to_string())
        .execute(&source_db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data,expires_at) VALUES ('kimi-revoked','kimi-coding','oauth',1,'red','Kimi revoked','kimi-old','kimi-dead-refresh',NULL,'2033-05-18T03:33:20Z')")
        .execute(&source_db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,api_key) VALUES ('kimi-key','kimi-coding-apikey','apikey',0,'red','Kimi key','kimi-api-key-secret')")
        .execute(&source_db)
        .await
        .unwrap();
    // An unlisted session field needs review.
    sqlx::query("INSERT INTO provider_connections (id,provider,auth_type,is_active,tenant_id,name,access_token,refresh_token,provider_specific_data,expires_at) VALUES ('kimi-unknown','kimi-coding','oauth',1,'red','Kimi unknown','a','r',?,'2033-05-18T03:33:20Z')")
        .bind(serde_json::json!({"deviceId":"x","baseUrl":"https://example.com"}).to_string())
        .execute(&source_db)
        .await
        .unwrap();
    source_db.close().await;
    Database::connect(Backend::Sqlite, &dest_url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    red_routerd::legacy_providers::stage(&source, &destination, STORAGE_KEY)
        .await
        .unwrap();
    for (id, source_enabled) in [
        ("kimi-staged", true),
        ("kimi-revoked", true),
        ("kimi-key", false),
    ] {
        let report = red_routerd::legacy_providers::adopt_kimi_coding(
            &destination,
            id,
            STORAGE_KEY,
            STORAGE_KEY,
        )
        .await
        .unwrap();
        assert_eq!(
            (report.imported, report.enabled, report.source_enabled),
            (1, false, source_enabled),
            "{id}"
        );
    }
    assert_eq!(
        red_routerd::legacy_providers::adopt_kimi_coding(
            &destination,
            "kimi-unknown",
            STORAGE_KEY,
            STORAGE_KEY,
        )
        .await
        .err(),
        Some("legacy Kimi Coding configuration requires migration")
    );
    // The Cline adoption does not take a Kimi session.
    assert!(red_routerd::legacy_providers::adopt_cline(
        &destination,
        "kimi-unknown",
        STORAGE_KEY,
        STORAGE_KEY,
    )
    .await
    .is_err());

    type KimiRefreshLog = Arc<Mutex<Vec<(HeaderMap, std::collections::HashMap<String, String>)>>>;
    type KimiRequestLog = Arc<Mutex<Vec<(Option<String>, HeaderMap, serde_json::Value)>>>;
    let refreshes: KimiRefreshLog = Arc::new(Mutex::new(Vec::new()));
    let requests: KimiRequestLog = Arc::new(Mutex::new(Vec::new()));
    let on_refresh = refreshes.clone();
    let on_request = requests.clone();
    let app = Router::new()
        .route(
            "/kimi-coding-refresh",
            post(move |headers: HeaderMap, body: String| {
                let observed = on_refresh.clone();
                async move {
                    let form: std::collections::HashMap<String, String> =
                        url::form_urlencoded::parse(body.as_bytes())
                            .into_owned()
                            .collect();
                    let revoked = form.get("refresh_token").map(String::as_str)
                        == Some("kimi-dead-refresh");
                    observed.lock().unwrap().push((headers, form));
                    if revoked {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({"error":"invalid_grant","error_description":"revoked"})),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({"access_token":"kimi-rotated","refresh_token":"kimi-new-refresh","expires_in":3600,"token_type":"Bearer","scope":"kimi-code"}))
                        .into_response()
                }
            }),
        )
        .route(
            "/coding/v1/messages",
            post(
                move |uri: axum::http::Uri,
                      headers: HeaderMap,
                      Json(body): Json<serde_json::Value>| {
                    let observed = on_request.clone();
                    async move {
                        let model = body["model"].clone();
                        observed
                            .lock()
                            .unwrap()
                            .push((uri.query().map(str::to_owned), headers, body));
                        Json(serde_json::json!({"id":"msg_kimi","type":"message","role":"assistant","model":model,"content":[{"type":"text","text":"kimi answer"}],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":3,"output_tokens":2}}))
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = sqlx::SqlitePool::connect(&dest_url).await.unwrap();
    // The API key keeps its own provider id, no refresh token and no expiry.
    let (provider, oauth_rows, expiry): (String, i64, i64) = sqlx::query_as("SELECT p.provider,(SELECT COUNT(*) FROM redrouter_control_provider_oauth o WHERE o.provider_id=p.id),(SELECT a.expires_at_unix FROM redrouter_control_provider_auth a WHERE a.provider_id=p.id) FROM redrouter_control_providers p WHERE p.id='kimi-key'")
        .fetch_one(&output)
        .await
        .unwrap();
    assert_eq!(
        (provider.as_str(), oauth_rows, expiry),
        ("kimi-coding-apikey", 0, 0)
    );
    let protocol: String = sqlx::query_scalar(
        "SELECT protocol FROM redrouter_control_provider_protocols WHERE provider_id='kimi-staged'",
    )
    .fetch_one(&output)
    .await
    .unwrap();
    assert_eq!(protocol, "anthropic");
    for id in ["kimi-staged", "kimi-revoked", "kimi-key"] {
        assert_eq!(
            sqlx::query("UPDATE redrouter_control_providers SET enabled=1,upstream_url=? WHERE id=? AND enabled=0")
                .bind(format!("http://{address}/coding/v1/messages"))
                .bind(id)
                .execute(&output)
                .await
                .unwrap()
                .rows_affected(),
            1,
            "{id}"
        );
    }
    output.close().await;
    let db = Arc::new(Database::connect(Backend::Sqlite, &dest_url).await.unwrap());
    let token_endpoint = Url::parse(&format!("http://{address}/token")).unwrap();
    let control = ControlPlane::new_with_oauth_refresh_endpoints(
        db.clone(),
        ADMIN_KEY,
        STORAGE_KEY,
        true,
        token_endpoint.clone(),
        token_endpoint,
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    // Sibling refreshes share the legacy `kimi-coding` lane: a refresh waits
    // out the previous one's settle window.
    let mut categories = Vec::new();
    for id in ["kimi-staged", "kimi-revoked"] {
        let mut refreshed = None;
        for _ in 0..40 {
            let response = client
                .post(format!("{base}/api/admin/providers/{id}/oauth/refresh"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{text}");
            let body: serde_json::Value = serde_json::from_str(&text).unwrap();
            if body["refresh"]["category"] != "refresh_in_progress" {
                refreshed = Some(body);
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let refreshed = refreshed.expect("the refresh lease never settled");
        categories.push(
            refreshed["refresh"]["category"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    assert_eq!(categories, ["refreshed", "reauth_required"]);
    {
        let refreshes = refreshes.lock().unwrap();
        assert_eq!(refreshes.len(), 2);
        let (headers, form) = &refreshes[0];
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], "kimi-refresh");
        assert_eq!(form["client_id"], "17e5f671-d194-4dfb-9706-5516cb48c098");
        assert_eq!(
            headers[header::CONTENT_TYPE],
            "application/x-www-form-urlencoded"
        );
        assert_eq!(headers["x-msh-platform"], "kimi_code_cli");
        assert_eq!(
            headers["x-msh-device-id"],
            "01234567-89ab-cdef-0123-456789abcdef"
        );
        assert_eq!(headers["x-msh-device-name"], "Ada Mac");
        // A session without a device id refreshes with the legacy id derived
        // from its refresh token.
        let (headers, _) = &refreshes[1];
        assert_eq!(
            headers["x-msh-device-id"],
            "40abf775-5c96-9bb8-fe44-8992bfa0f075"
        );
        assert_eq!(headers["x-msh-device-name"], "unknown");
    }
    for (id, protocol, provider, model) in [
        ("kimi-chat", "openai-to-anthropic", "kimi-staged", "k3"),
        ("kimi-messages", "anthropic", "kimi-staged", "k3"),
        (
            "kimi-blocked",
            "openai-to-anthropic",
            "kimi-staged",
            "private-model",
        ),
        (
            "kimi-key-chat",
            "openai-to-anthropic",
            "kimi-key",
            "kimi-for-coding",
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/combos/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"protocol":protocol,"strategy":"priority","targets":[{"provider_id":provider,"model":model}]}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{id}: {text}");
    }
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"kimi-chat","reasoning_effort":"high","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["choices"][0]["message"]["content"], "kimi answer");
    let response = client
        .post(format!("{base}/v1/messages"))
        .bearer_auth(CLIENT_KEY)
        .header("anthropic-version", "2023-06-01")
        .json(&serde_json::json!({"model":"kimi-messages","max_tokens":64,"thinking":{"type":"enabled","budget_tokens":2000},"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["content"][0]["text"], "kimi answer");
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(CLIENT_KEY)
        .json(&serde_json::json!({"model":"kimi-key-chat","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "kimi-blocked")
            .await
            .status(),
        StatusCode::OK
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let context_edit = serde_json::json!({"type":"clear_thinking_20251015","keep":"all"});
    // The translated chat request: the client's effort, kept thinking.
    let (query, headers, body) = &requests[0];
    assert_eq!(query.as_deref(), Some("beta=true"));
    assert_eq!(headers["x-api-key"], "kimi-rotated");
    assert!(headers.get(header::AUTHORIZATION).is_none());
    assert_eq!(headers["anthropic-version"], "2023-06-01");
    assert_eq!(headers["x-msh-platform"], "kimi_code_cli");
    assert_eq!(headers["x-msh-version"], "2.1.1");
    assert_eq!(
        headers["x-msh-device-id"],
        "01234567-89ab-cdef-0123-456789abcdef"
    );
    assert_eq!(headers["x-msh-device-model"], "macOS 15.1 arm64");
    assert_eq!(headers["x-msh-os-version"], "24.1.0");
    assert_eq!(headers[header::USER_AGENT], "kimi-code-cli/2.1.1");
    assert_eq!(body["model"], "k3");
    assert_eq!(body["thinking"], serde_json::json!({"type":"enabled"}));
    assert_eq!(body["output_config"], serde_json::json!({"effort":"high"}));
    assert_eq!(body["context_management"]["edits"][0], context_edit);
    assert_eq!(
        body["betas"],
        serde_json::json!(["context-management-2025-06-27"])
    );
    // The Messages request: a 2000-token budget reads as medium, which K3
    // does not offer, so its default effort applies.
    let (query, headers, body) = &requests[1];
    assert_eq!(query.as_deref(), Some("beta=true"));
    assert_eq!(headers["x-api-key"], "kimi-rotated");
    assert_eq!(headers["x-msh-device-name"], "Ada Mac");
    assert_eq!(body["thinking"], serde_json::json!({"type":"enabled"}));
    assert_eq!(body["output_config"], serde_json::json!({"effort":"max"}));
    assert_eq!(body["context_management"]["edits"][0], context_edit);
    // The API key: no device identity, no thinking policy for this model.
    let (query, headers, body) = &requests[2];
    assert_eq!(query.as_deref(), Some("beta=true"));
    assert_eq!(headers["x-api-key"], "kimi-api-key-secret");
    assert!(headers.get("x-msh-platform").is_none());
    assert_ne!(
        headers
            .get(header::USER_AGENT)
            .and_then(|value| value.to_str().ok()),
        Some("kimi-code-cli/2.1.1")
    );
    assert_eq!(body["model"], "kimi-for-coding");
    assert!(body.get("thinking").is_none() && body.get("betas").is_none());
    drop(requests);
    gateway_task.abort();
    fixture_task.abort();
}
