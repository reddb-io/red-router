// The serverless relay proxy (legacy `/v1/relay/chat/completions` and
// `/api/relay/tokens`): an admin issues a relay token bound to a client key;
// the token calls chat completions as that key (its policy still applies),
// within the token's allowed models and limits; disabled, deleted, missing
// and unknown tokens are refused (an unknown one is logged); the sidecar
// route names the native relay route as its fallback when no sidecar is
// configured.
#[tokio::test]
async fn relay_tokens_call_chat_as_their_client_key() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("relay.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_relay_tokens(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_relay_tokens_call_chat_as_their_client_key() {
    let (backend, url) = disposable_dashboard_backend();
    exercise_relay_tokens(backend, &url).await;
}

async fn exercise_relay_tokens(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (upstream, requests, _, _, upstream_task) =
        counted_status_provider("relay-secret", StatusCode::OK, None, None).await;
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/relay-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"relay-api",
                "upstream_url":upstream,
                "api_key":"relay-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/relay-key"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Relay key",
                "api_key":"relay-client-key-12345678901234567890",
                "scopes":["inference:chat"],
                "allowed_models":["relay-api/model-1"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let create = |body: serde_json::Value| {
        client
            .post(format!("{base}/api/relay/tokens"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    let refused = client
        .post(format!("{base}/api/relay/tokens"))
        .json(&serde_json::json!({"name":"edge","clientKeyId":"relay-key"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let refused = create(serde_json::json!({"name":"edge"})).await.unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused = create(serde_json::json!({"name":"edge","clientKeyId":"no-such-key"}))
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let created = create(serde_json::json!({"name":" edge ","clientKeyId":"relay-key"}))
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let created: serde_json::Value = created.json().await.unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    let secret = created["rawToken"].as_str().unwrap().to_owned();
    let prefix = created["tokenPrefix"].as_str().unwrap().to_owned();
    assert!(id.starts_with("rl_"));
    assert!(secret.starts_with("relay_") && secret.len() == 54);
    assert_eq!(prefix, format!("rl_{}", &secret[6..14]));
    assert_eq!(created["name"], "edge");

    let relay = |token: Option<&str>, header: bool, model: &str| {
        let mut request = client
            .post(format!("{base}/v1/relay/chat/completions"))
            .header(header::CONTENT_TYPE.as_str(), "application/json")
            .body(serde_json::json!({"model":model,"messages":[]}).to_string());
        match (token, header) {
            (Some(token), false) => request = request.bearer_auth(token),
            (Some(token), true) => request = request.header("x-relay-token", token),
            (None, _) => {}
        }
        request.send()
    };

    // The token calls chat as its client key.
    let served = relay(Some(&secret), false, "relay-api/model-1")
        .await
        .unwrap();
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(
        served.headers()["x-relay-token"],
        format!("{prefix}...").as_str()
    );
    assert_eq!(served.headers()["x-routing-backend"], "ts");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let served = relay(Some(&secret), true, "relay-api/model-1")
        .await
        .unwrap();
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    // The key's own model policy still applies.
    let forbidden = relay(Some(&secret), false, "relay-api/model-2")
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    let missing = relay(None, false, "relay-api/model-1").await.unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    let unknown = relay(Some("relay_unknown"), false, "relay-api/model-1")
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);
    let message = unknown.json::<serde_json::Value>().await.unwrap()["error"]["message"].clone();
    assert_eq!(message, "Invalid relay token");
    // The unknown token is logged as the legacy `auth_failed` row.
    let check = "SELECT status, status_code FROM redrouter_relay_logs WHERE token_id = 'unknown' AND status = 'auth_failed' AND status_code = 401";
    match database.as_ref() {
        Database::Sql(pool) => {
            let row: (String, i64) = sqlx::query_as(check).fetch_one(pool).await.unwrap();
            assert_eq!(row, ("auth_failed".to_string(), 401));
        }
        Database::Remote(remote) => {
            let mut connection = remote.lock().await;
            let result = connection
                .as_mut()
                .unwrap()
                .query_with(check, &[])
                .await
                .unwrap();
            assert!(!result.rows.is_empty());
        }
        #[cfg(feature = "reddb-embedded")]
        _ => unreachable!(),
    }

    // The token's allowed models narrow the key further.
    let patch = |body: serde_json::Value| {
        client
            .patch(format!("{base}/api/relay/tokens/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    let patched = patch(serde_json::json!({"allowedModels":["other-*"]}))
        .await
        .unwrap();
    assert_eq!(patched.status(), StatusCode::OK);
    let refused = relay(Some(&secret), false, "relay-api/model-1")
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        refused.json::<serde_json::Value>().await.unwrap()["error"]["message"],
        "Model \"relay-api/model-1\" not allowed by this relay token"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 2);

    // The daily request limit counts the recorded requests.
    let patched = patch(serde_json::json!({"allowedModels":["relay-api/*"],"maxRequestsPerDay":3}))
        .await
        .unwrap();
    assert_eq!(patched.status(), StatusCode::OK);
    let limited = relay(Some(&secret), false, "relay-api/model-1")
        .await
        .unwrap();
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.headers()["x-ratelimit-remaining"], "0");
    assert!(limited.headers().get(header::RETRY_AFTER).is_some());

    // Listing and detail views carry the binding and the activity.
    let listed: serde_json::Value = client
        .get(format!("{base}/api/relay/tokens"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed[0]["id"], id.as_str());
    assert_eq!(listed[0]["clientKeyId"], "relay-key");
    assert!(listed[0].get("tokenHash").is_none());
    let detail: serde_json::Value = client
        .get(format!("{base}/api/relay/tokens/{id}"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(detail["usage"]["lastDay"]["requestCount"].as_i64().unwrap() >= 3);
    assert!(!detail["logs"].as_array().unwrap().is_empty());

    // A disabled token is unknown; a deleted one is gone.
    assert_eq!(
        patch(serde_json::json!({"enabled":false}))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let disabled = relay(Some(&secret), false, "relay-api/model-1")
        .await
        .unwrap();
    assert_eq!(disabled.status(), StatusCode::UNAUTHORIZED);
    let deleted = client
        .delete(format!("{base}/api/relay/tokens/{id}"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    let gone = client
        .get(format!("{base}/api/relay/tokens/{id}"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    // Without a sidecar the Bifrost route points at the native relay route.
    let sidecar = client
        .post(format!("{base}/v1/relay/chat/completions/bifrost"))
        .bearer_auth(&secret)
        .header(header::CONTENT_TYPE.as_str(), "application/json")
        .body(r#"{"model":"relay-api/model-1","messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(sidecar.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        sidecar.headers()["x-bifrost-fallback"],
        "/api/v1/relay/chat/completions"
    );

    gateway_task.abort();
    upstream_task.abort();
}
