// Legacy log export runner (src/lib/logExport/runner.ts and the otlp client):
// request log rows are exported to an OTLP receiver from the destination
// cursor, which only advances on an accepted batch.
#[tokio::test]
async fn log_exports_send_request_log_rows_to_an_otlp_receiver() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("log-export-runs.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_log_export_runs(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_log_exports_send_request_log_rows_to_an_otlp_receiver() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("disposable RedDB"),
        ),
    };
    exercise_log_export_runs(backend, &url).await;
}

async fn exercise_log_export_runs(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    // Private targets allowed: the receiver listens on loopback.
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let received: Arc<std::sync::Mutex<Vec<(HeaderMap, serde_json::Value)>>> = Arc::default();
    let failing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let app = Router::new()
        .route(
            "/otlp/v1/logs",
            post({
                let received = received.clone();
                let failing = failing.clone();
                move |headers: HeaderMap, body: String| async move {
                    if failing.load(std::sync::atomic::Ordering::SeqCst) {
                        return (StatusCode::SERVICE_UNAVAILABLE, "unavailable");
                    }
                    received
                        .lock()
                        .unwrap()
                        .push((headers, serde_json::from_str(&body).unwrap()));
                    (StatusCode::OK, "{}")
                }
            }),
        )
        .route(
            "/ok/v1/chat/completions",
            post(|| async {
                Json(serde_json::json!({"id":"fixture","object":"chat.completion","created":1,"model":"upstream-model","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin = |method: reqwest::Method, path: String, body: Option<serde_json::Value>| {
        let client = client.clone();
        let url = format!("{base}{path}");
        async move {
            let mut request = client.request(method, url).bearer_auth(ADMIN_KEY);
            if let Some(body) = body {
                request = request.json(&body);
            }
            request.send().await.unwrap()
        }
    };
    assert_eq!(
        admin(
            reqwest::Method::PUT,
            "/api/admin/providers/ok".to_owned(),
            Some(serde_json::json!({
                "provider": "openai-compatible",
                "upstream_url": format!("http://{address}/ok/v1/chat/completions"),
                "api_key": "ok-secret"
            }))
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        admin(
            reqwest::Method::PUT,
            "/api/admin/combos/ok-combo".to_owned(),
            Some(serde_json::json!({"strategy":"priority","fallback":true,"targets":[{"provider_id":"ok","model":"upstream-model"}]}))
        )
        .await
        .status(),
        StatusCode::OK
    );
    let issued: serde_json::Value = admin(
        reqwest::Method::POST,
        "/api/admin/client-keys".to_owned(),
        Some(serde_json::json!({
            "label": "Log export client", "scopes": ["inference:chat"],
            "allowed_models": ["ok-combo", "upstream-model"], "allowed_provider_ids": ["ok"]
        })),
    )
    .await
    .json()
    .await
    .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();
    let logged = |rows: i64| {
        let admin = &admin;
        async move {
            for _ in 0..100 {
                let status: serde_json::Value = admin(
                    reqwest::Method::GET,
                    "/api/log-export/status".to_owned(),
                    None,
                )
                .await
                .json()
                .await
                .unwrap();
                if status["maxCallLogRowId"].as_i64().unwrap_or(0) >= rows {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("{rows} request log rows were written");
        }
    };
    assert!(chat_model(&client, &base, &key, "ok-combo")
        .await
        .status()
        .is_success());
    let status = logged(1).await;
    let configured = std::env::var("OMNIROUTE_LOG_EXPORT_CRON").unwrap_or_default();
    let expected = if configured.trim().is_empty() {
        "0 * * * *"
    } else {
        configured.trim()
    };
    assert_eq!(status["job"]["cron"], expected);
    assert_eq!(status["job"]["timezone"], "UTC");

    let created: serde_json::Value = admin(
        reqwest::Method::POST,
        "/api/log-export/destinations".to_owned(),
        Some(serde_json::json!({
            "name": "Collector",
            "type": "otlp",
            "enabled": true,
            "config": {"endpoint": format!("http://{address}/otlp"), "headers": "x-team: one"}
        })),
    )
    .await
    .json()
    .await
    .unwrap();
    let id = created["destination"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["destination"]["pending"], status["maxCallLogRowId"]);

    let tested: serde_json::Value = admin(
        reqwest::Method::POST,
        format!("/api/log-export/destinations/{id}/test"),
        None,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(
        tested,
        serde_json::json!({"ok": true, "detail": "Collector accepted an empty export (HTTP 200)."})
    );
    let run = |id: String| {
        let admin = &admin;
        async move {
            let value: serde_json::Value = admin(
                reqwest::Method::POST,
                format!("/api/log-export/destinations/{id}/run"),
                None,
            )
            .await
            .json()
            .await
            .unwrap();
            value["result"].clone()
        }
    };
    // A peer which already owns the lease is the only permitted sender.
    let lease = format!("log-export-{id}");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert!(database
        .acquire_audit_sink_lease(&lease, "peer", now, now + 60_000)
        .await
        .unwrap());
    let skipped = run(id.clone()).await;
    assert_eq!(skipped["skipped"], true, "{skipped}");
    assert_eq!(skipped["exported"], 0);
    database
        .release_audit_sink_lease(&lease, "peer", now + 1)
        .await
        .unwrap();
    let result = run(id.clone()).await;
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(result["exported"], status["maxCallLogRowId"]);
    assert_eq!(result["pendingAfterRun"], 0);
    {
        let received = received.lock().unwrap();
        // The test ping (empty) and the exported batch.
        let (headers, body) = received.last().unwrap();
        assert_eq!(headers["x-team"], "one");
        let resource = &body["resourceLogs"][0];
        assert_eq!(
            resource["resource"]["attributes"][0]["value"]["stringValue"],
            "red-router"
        );
        let record = &resource["scopeLogs"][0]["logRecords"][0];
        assert_eq!(record["severityText"], "INFO");
        assert_eq!(record["body"]["stringValue"], "call_log");
        let attributes: std::collections::BTreeMap<String, serde_json::Value> = record
            ["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|attribute| {
                (
                    attribute["key"].as_str().unwrap().to_owned(),
                    attribute["value"].clone(),
                )
            })
            .collect();
        assert_eq!(attributes["provider"]["stringValue"], "openai-compatible");
        assert_eq!(attributes["model"]["stringValue"], "upstream-model");
        assert_eq!(attributes["status"]["intValue"], "200");
        assert!(attributes["request_id"]["stringValue"]
            .as_str()
            .unwrap()
            .starts_with("rq_"));
        // No body field leaves the daemon.
        assert!(!body.to_string().contains("\"ok\""), "{body}");
    }
    // Nothing new: nothing sent.
    let again = run(id.clone()).await;
    assert_eq!(
        (again["exported"].clone(), again["batches"].clone()),
        (serde_json::json!(0), serde_json::json!(0))
    );

    // A failing receiver leaves the cursor where it was and records the failure.
    failing.store(true, std::sync::atomic::Ordering::SeqCst);
    let before = again["cursorRowId"].clone();
    assert!(chat_model(&client, &base, &key, "ok-combo")
        .await
        .status()
        .is_success());
    logged(before.as_i64().unwrap() + 1).await;
    let failed = run(id.clone()).await;
    assert_eq!(failed["success"], false, "{failed}");
    assert_eq!(
        failed["error"],
        "OTLP collector answered HTTP 503: unavailable"
    );
    assert_eq!(failed["cursorRowId"], before);
    let destination: serde_json::Value = admin(
        reqwest::Method::GET,
        format!("/api/log-export/destinations/{id}"),
        None,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(destination["destination"]["lastStatus"], "failure");
    assert!(destination["destination"]["pending"].as_i64().unwrap() >= 1);
    let updated: serde_json::Value = admin(
        reqwest::Method::PUT,
        format!("/api/log-export/destinations/{id}"),
        Some(serde_json::json!({"name":"Collector updated"})),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(
        updated["destination"]["name"], "Collector updated",
        "{updated}"
    );
    assert_eq!(updated["destination"]["lastStatus"], "failure");
    assert_eq!(updated["destination"]["cursorRowId"], before);
    failing.store(false, std::sync::atomic::Ordering::SeqCst);
    let retry = run(id.clone()).await;
    assert_eq!(retry["success"], true, "{retry}");
    assert_eq!(retry["exported"], destination["destination"]["pending"]);
    assert_eq!(retry["pendingAfterRun"], 0);
    let repeated = run(id.clone()).await;
    assert_eq!(repeated["exported"], 0);
    assert_eq!(repeated["cursorRowId"], retry["cursorRowId"]);
    if let Backend::Sqlite = backend {
        use sqlx::Connection as _;
        let mut writer = sqlx::SqliteConnection::connect(url).await.unwrap();
        sqlx::query("DELETE FROM redrouter_request_log")
            .execute(&mut writer)
            .await
            .unwrap();
        assert!(chat_model(&client, &base, &key, "ok-combo")
            .await
            .status()
            .is_success());
        logged(1).await;
        let reused = run(id.clone()).await;
        assert_eq!(reused["exported"], 1, "{reused}");
    }
    assert!(admin(
        reqwest::Method::DELETE,
        format!("/api/log-export/destinations/{id}"),
        None
    )
    .await
    .status()
    .is_success());
    gateway_task.abort();
    upstream_task.abort();
    database.close().await.unwrap();
}
