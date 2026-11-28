// Legacy webhooks (src/lib/db/webhooks.ts, webhookDispatcher.ts and the
// /api/webhooks routes): an administrator registers a custom webhook, a test
// ping is signed and recorded, and an account entering a terminal state sends
// connection.unavailable, a breaker that opens sends provider.circuit_open, and
// combo requests send request.completed and request.failed, and a quota window
// that runs low sends quota.low.
#[tokio::test]
async fn webhooks_sign_test_pings_and_report_unavailable_connections() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("webhooks.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    // Private targets allowed: the receiver listens on loopback.
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let received: Arc<std::sync::Mutex<Vec<(HeaderMap, String)>>> = Arc::default();
    let app = Router::new()
        .route(
            "/hook",
            post({
                let received = received.clone();
                move |headers: HeaderMap, body: String| async move {
                    received.lock().unwrap().push((headers, body));
                    (StatusCode::OK, "received")
                }
            }),
        )
        .route(
            "/ok/v1/chat/completions",
            post(|| async {
                Json(serde_json::json!({"id":"fixture","object":"chat.completion","created":1,"model":"upstream-model","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}))
            }),
        )
        .route(
            "/flaky/v1/chat/completions",
            post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "unavailable") }),
        )
        .route(
            "/banned/v1/chat/completions",
            post(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({"error":{"message":"Your account has been deactivated"}})),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let hook_url = format!("http://{address}/hook");

    let create = |token: &'static str, body: serde_json::Value| {
        let client = client.clone();
        let url = format!("{base}/api/admin/webhooks");
        async move {
            client
                .post(url)
                .bearer_auth(token)
                .json(&body)
                .send()
                .await
                .unwrap()
        }
    };
    assert_eq!(
        create(CLIENT_KEY, serde_json::json!({"url": hook_url}))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // Only the custom kind is ported; unknown events and URLs are refused.
    for invalid in [
        serde_json::json!({"url": hook_url, "kind": "slack"}),
        serde_json::json!({"url": hook_url, "events": ["request.started"]}),
        serde_json::json!({"url": "ftp://example.com/hook"}),
        serde_json::json!({"url": "http://169.254.169.254/latest"}),
    ] {
        assert_eq!(
            create(ADMIN_KEY, invalid.clone()).await.status(),
            StatusCode::BAD_REQUEST,
            "{invalid}"
        );
    }
    let created = create(
        ADMIN_KEY,
        serde_json::json!({
            "url": hook_url,
            "events": ["connection.unavailable", "provider.circuit_open", "quota.low", "request.completed", "request.failed", "test.ping"],
            "description": "Operations"
        }),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value = created.json().await.unwrap();
    let id = created["webhook"]["id"].as_str().unwrap().to_owned();
    // A generated secret is shown once, at creation.
    let secret = created["secret"].as_str().unwrap().to_owned();
    assert!(
        secret.starts_with("whsec_") && secret.len() == 54,
        "{secret}"
    );
    let listed: serde_json::Value = client
        .get(format!("{base}/api/admin/webhooks"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["webhooks"][0]["has_secret"], true);
    assert_eq!(listed["webhooks"][0]["enabled"], true);
    assert!(!listed.to_string().contains(&secret));

    // A test ping is signed and its answer returned.
    let tested: serde_json::Value = client
        .post(format!("{base}/api/admin/webhooks/{id}/test"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tested["delivered"], true, "{tested}");
    assert_eq!(tested["status"], 200);
    // A private target never echoes its body.
    assert_eq!(tested["response_body"], "<redacted: private target>");
    assert_eq!(tested["payload_sent"]["event"], "test.ping");
    assert_eq!(tested["payload_sent"]["data"]["webhookId"], id.as_str());
    {
        let received = received.lock().unwrap();
        let (headers, body) = &received[0];
        assert!(
            body.starts_with(r#"{"event":"test.ping","timestamp":""#),
            "{body}"
        );
        assert_eq!(headers["x-webhook-event"], "test.ping");
        assert_eq!(headers["user-agent"], "OmniRoute-Webhook/1.0");
        let signature = headers["x-webhook-signature"].to_str().unwrap();
        assert!(
            signature.starts_with("sha256=") && signature.len() == 71,
            "{signature}"
        );
    }

    // An account banned upstream reports connection.unavailable.
    for (id, upstream) in [("banned", "banned"), ("flaky", "flaky"), ("ok", "ok")] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"openai-compatible",
                    "upstream_url":format!("http://{address}/{upstream}/v1/chat/completions"),
                    "api_key":format!("{id}-secret")
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .put(format!("{base}/api/admin/combos/{id}-combo"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({"strategy":"priority","fallback":true,"targets":[{"provider_id":id,"model":"upstream-model"}]}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let issued: serde_json::Value = client
        .post(format!("{base}/api/admin/client-keys"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "label":"Webhook client","scopes":["inference:chat"],
            "allowed_models":["banned-combo","flaky-combo","ok-combo","upstream-model"],"allowed_provider_ids":["banned","flaky","ok"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();
    let response = chat_model(&client, &base, &key, "banned-combo").await;
    assert!(!response.status().is_success());
    let mut unavailable = None;
    for _ in 0..100 {
        unavailable = received
            .lock()
            .unwrap()
            .iter()
            .map(|(_, body)| serde_json::from_str::<serde_json::Value>(body).unwrap())
            .find(|body| body["event"] == "connection.unavailable");
        if unavailable.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let unavailable = unavailable.expect("connection.unavailable was delivered");
    let data = &unavailable["data"];
    assert_eq!(data["connectionId"], "banned");
    assert_eq!(data["provider"], "openai-compatible");
    assert_eq!(data["state"], "banned");
    assert_eq!(data["previousState"], "active");
    assert_eq!(data["errorCode"], 403);
    assert!(!unavailable.to_string().contains("banned-secret"));

    // A local upstream's breaker opens after two failures.
    for _ in 0..2 {
        let response = chat_model(&client, &base, &key, "flaky-combo").await;
        assert!(!response.status().is_success());
    }
    let mut opened = None;
    for _ in 0..100 {
        opened = received
            .lock()
            .unwrap()
            .iter()
            .map(|(_, body)| serde_json::from_str::<serde_json::Value>(body).unwrap())
            .find(|body| body["event"] == "provider.circuit_open");
        if opened.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let opened = opened.expect("provider.circuit_open was delivered");
    assert_eq!(
        opened["data"],
        serde_json::json!({
            "provider": "openai-compatible",
            "connectionId": "flaky",
            "state": "OPEN",
            "previousState": "DEGRADED",
            "reason": null,
            "at": opened["data"]["at"]
        })
    );

    // A combo target that answers sends request.completed.
    let response = chat_model(&client, &base, &key, "ok-combo").await;
    assert!(response.status().is_success());
    let completed = delivered(&received, "request.completed").await;
    assert!(completed["data"]["latencyMs"].is_u64(), "{completed}");
    assert_eq!(
        completed["data"],
        serde_json::json!({
            "combo": "ok-combo",
            "provider": "openai-compatible",
            "model": "upstream-model",
            "account": "",
            "accountId": "ok",
            "latencyMs": completed["data"]["latencyMs"],
            "fallbackCount": 0
        })
    );

    // A combo whose only account is banned reaches no upstream.
    let response = chat_model(&client, &base, &key, "banned-combo").await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let failed = delivered(&received, "request.failed").await;
    assert_eq!(
        failed["data"],
        serde_json::json!({
            "combo": "banned-combo",
            "reason": "ALL_ACCOUNTS_INACTIVE",
            "latencyMs": failed["data"]["latencyMs"],
            "fallbackCount": 0
        })
    );

    // A quota window alerts once in the low band and again after recovering.
    let low_quota = || {
        received
            .lock()
            .unwrap()
            .iter()
            .map(|(_, body)| serde_json::from_str::<serde_json::Value>(body).unwrap())
            .filter(|body| body["event"] == "quota.low")
            .collect::<Vec<_>>()
    };
    for (session, alerts) in [(8.0, 1), (5.0, 1), (50.0, 1), (9.5, 2)] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/provider-quotas/ok"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "session": {"remaining_percent": session, "reset_at_unix_ms": 4_102_444_800_000_u64},
                    "weekly": {"remaining_percent": 60.0}
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        for _ in 0..100 {
            if low_quota().len() >= alerts {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(low_quota().len(), alerts, "{session}");
    }
    let alerts = low_quota();
    assert_eq!(
        alerts[0]["data"],
        serde_json::json!({
            "provider": "openai-compatible",
            "connectionId": "ok",
            "window": "session",
            "remainingPercentage": 8,
            "exhausted": false,
            "nextResetAt": "2100-01-01T00:00:00.000Z",
            "at": alerts[0]["data"]["at"]
        })
    );
    assert_eq!(alerts[1]["data"]["remainingPercentage"], 9.5);

    // Both deliveries are in the history, newest first.
    let mut deliveries = serde_json::Value::Null;
    for _ in 0..100 {
        deliveries = client
            .get(format!("{base}/api/admin/webhooks/{id}/deliveries"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()["deliveries"]
            .clone();
        if deliveries.as_array().is_some_and(|rows| rows.len() == 7) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let events: Vec<_> = deliveries
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["event_type"].as_str().unwrap(),
                row["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        events,
        [
            ("quota.low", "success"),
            ("quota.low", "success"),
            ("request.failed", "success"),
            ("request.completed", "success"),
            ("provider.circuit_open", "success"),
            ("connection.unavailable", "success"),
            ("test.ping", "success")
        ]
    );
    assert!(deliveries[0].get("payload_snapshot").is_none());

    // Editing keeps unset fields; an empty secret removes the signature.
    let updated: serde_json::Value = client
        .put(format!("{base}/api/admin/webhooks/{id}"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"enabled": false, "secret": ""}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated["webhook"]["enabled"], false);
    assert_eq!(updated["webhook"]["has_secret"], false);
    assert_eq!(updated["webhook"]["description"], "Operations");
    assert_eq!(
        client
            .delete(format!("{base}/api/admin/webhooks/{id}"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .get(format!("{base}/api/admin/webhooks/{id}"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    gateway_task.abort();
    upstream_task.abort();
    database.close().await.unwrap();
}

/// The first delivered body of this event.
async fn delivered(
    received: &std::sync::Mutex<Vec<(HeaderMap, String)>>,
    event: &str,
) -> serde_json::Value {
    for _ in 0..100 {
        let found = received
            .lock()
            .unwrap()
            .iter()
            .map(|(_, body)| serde_json::from_str::<serde_json::Value>(body).unwrap())
            .find(|body| body["event"] == event);
        if let Some(found) = found {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{event} was delivered");
}
