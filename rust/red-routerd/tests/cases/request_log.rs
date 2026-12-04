// Legacy `call_logs`: every upstream attempt of a request is logged, the
// attempts of one request share an id, and the served attempt shows the usage
// its ledger event settled.
#[tokio::test]
async fn every_attempt_of_a_request_is_logged_with_its_usage() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("request-log.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_request_log(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_request_log_gateway() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide a remote test database"),
        ),
    };
    exercise_request_log(backend, &url).await;
}

async fn exercise_request_log(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let app = Router::new()
        .route(
            "/bad/v1/chat/completions",
            post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "overloaded") }),
        )
        .route(
            "/good/v1/chat/completions",
            post(|Json(body): Json<serde_json::Value>| async move {
                if body["stream"] == true {
                    let first = "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"upstream-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"streamed\"},\"finish_reason\":null}]}\n\n";
                    let last = "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"upstream-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":1,\"total_tokens\":5}}\n\ndata: [DONE]\n\n";
                    let chunks = futures_util::stream::unfold(0_u8, move |step| async move {
                        match step {
                            0 => Some((Ok::<_, std::io::Error>(first), 1)),
                            1 => {
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                Some((Ok(last), 2))
                            }
                            _ => None,
                        }
                    });
                    return axum::response::Response::builder()
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(axum::body::Body::from_stream(chunks))
                        .unwrap();
                }
                axum::response::IntoResponse::into_response(Json(serde_json::json!({
                    "id":"chatcmpl-log","object":"chat.completion","created":1,"model":"upstream-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"logged"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}
                })))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, path) in [("bad", "bad"), ("good", "good")] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"openai-compatible",
                    "upstream_url":format!("http://{address}/{path}/v1/chat/completions"),
                    "api_key":format!("{id}-secret")
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    assert_eq!(
        client
            .put(format!("{base}/api/admin/combos/logged-combo"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "strategy":"priority","fallback":true,
                "targets":[
                    {"provider_id":"bad","model":"upstream-model"},
                    {"provider_id":"good","model":"upstream-model"}
                ]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let issued: serde_json::Value = client
        .post(format!("{base}/api/admin/client-keys"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "label":"Logged client","scopes":["inference:chat"],
            "allowed_models":["logged-combo","upstream-model"],"allowed_provider_ids":["bad","good"],
            "max_tokens_per_day":1000,"reservation_tokens":10
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();
    let key_id = issued["client_key"]["id"].as_str().unwrap().to_owned();
    let response = chat_model(&client, &base, &key, "logged-combo").await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("logged"), "{text}");

    let log = |query: &str| {
        let client = client.clone();
        let url = format!("{base}/api/admin/request-log{query}");
        async move {
            let response = client.get(url).bearer_auth(ADMIN_KEY).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            response.json::<serde_json::Value>().await.unwrap()
        }
    };
    // The rows are written off the response path.
    let page = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let page = log("").await;
            if page["requests"].as_array().unwrap().len() == 2
                && !page["requests"][0]["usage"].is_null()
            {
                break page;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("two logged attempts");
    let served = &page["requests"][0];
    let failed = &page["requests"][1];
    assert_eq!(served["request_id"], failed["request_id"]);
    assert!(served["request_id"].as_str().unwrap().starts_with("rq_"));
    assert_eq!(
        (failed["attempt"].as_i64(), served["attempt"].as_i64()),
        (Some(0), Some(1))
    );
    assert_eq!(failed["provider_id"], "bad");
    assert_eq!(failed["status"], 503);
    assert_eq!(failed["error"], "upstream_error");
    assert!(failed["usage"].is_null() || failed["usage"]["tokens_input"] == 0);
    assert_eq!(served["provider_id"], "good");
    assert_eq!(served["status"], 200);
    assert!(served["error"].is_null());
    assert_eq!(served["model"], "upstream-model");
    assert_eq!(served["requested_model"], "logged-combo");
    assert_eq!(served["protocol"], "chat");
    assert_eq!(served["key_id"], key_id.as_str());
    assert_eq!(served["tenant_id"], "red");
    assert_eq!(served["stream"], false);
    assert_eq!(served["usage"]["tokens_input"], 3);
    assert_eq!(served["usage"]["tokens_output"], 2);
    assert!(page["next_cursor"].is_null());

    // Why the request went where it went (legacy /api/usage/route-explain/[id]),
    // by request id or by attempt id.
    let explain = |id: String| {
        let client = client.clone();
        let url = format!("{base}/api/admin/request-log/{id}/explain");
        async move { client.get(url).bearer_auth(ADMIN_KEY).send().await.unwrap() }
    };
    let explained = explain(served["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(explained.status(), StatusCode::OK);
    assert_eq!(explained.headers()[header::CACHE_CONTROL], "no-store");
    let explained: serde_json::Value = explained.json().await.unwrap();
    assert_eq!(explained["request_id"], served["request_id"]);
    assert_eq!(explained["route_type"], "combo", "{explained}");
    assert_eq!(explained["combo"]["id"], "logged-combo");
    assert_eq!(explained["combo"]["strategy"], "priority");
    assert_eq!(explained["selected_target"]["provider_id"], "good");
    assert_eq!(explained["selected_target"]["tokens_input"], 3);
    assert_eq!(explained["attempts"].as_array().unwrap().len(), 2);
    assert_eq!(explained["attempts"][0]["outcome"], "fallback");
    assert_eq!(explained["fallbacks_triggered"][0]["provider_id"], "bad");
    assert_eq!(explained["fallbacks_triggered"][0]["status"], 503);
    assert_eq!(explained["factors"].as_array().unwrap().len(), 6);
    assert_eq!(
        explain(served["request_id"].as_str().unwrap().to_owned())
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        explain("rq_missing".to_owned()).await.status(),
        StatusCode::NOT_FOUND
    );

    // Filters and paging.
    let errors = log("?outcome=error").await;
    assert_eq!(errors["requests"].as_array().unwrap().len(), 1);
    assert_eq!(errors["requests"][0]["provider_id"], "bad");
    let request_id = served["request_id"].as_str().unwrap();
    assert_eq!(
        log(&format!("?request_id={request_id}")).await["requests"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let first = log("?limit=1").await;
    assert_eq!(first["requests"].as_array().unwrap().len(), 1);
    let cursor = first["next_cursor"].as_str().unwrap().to_owned();
    let second = log(&format!("?limit=1&cursor={cursor}")).await;
    assert_eq!(second["requests"][0]["provider_id"], "bad");
    assert_eq!(
        client
            .get(format!("{base}/api/admin/request-log?limit=0"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .get(format!("{base}/api/admin/request-log"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // The same usage, grouped (legacy /api/usage/analytics breakdowns).
    let breakdown = |by: &str| {
        let client = client.clone();
        let url = format!("{base}/api/admin/usage/breakdown?by={by}");
        async move { client.get(url).bearer_auth(ADMIN_KEY).send().await.unwrap() }
    };
    let by_model: serde_json::Value = breakdown("model").await.json().await.unwrap();
    assert_eq!(by_model["breakdown"]["by"], "model");
    let groups = by_model["breakdown"]["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{by_model}");
    assert_eq!(groups[0]["group"], "upstream-model");
    assert_eq!(groups[0]["label"], "upstream-model");
    assert_eq!(groups[0]["request_count"], 1);
    assert_eq!(groups[0]["tokens_input"], 3);
    assert_eq!(groups[0]["tokens_output"], 2);
    let by_key: serde_json::Value = breakdown("key").await.json().await.unwrap();
    assert_eq!(by_key["breakdown"]["groups"][0]["group"], key_id.as_str());
    assert_eq!(by_key["breakdown"]["groups"][0]["label"], "Logged client");
    let by_day: serde_json::Value = breakdown("day").await.json().await.unwrap();
    let day = by_day["breakdown"]["groups"][0]["group"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(day.len(), 10, "{day}");
    assert_eq!(&day[4..5], "-");
    assert_eq!(breakdown("hour").await.status(), StatusCode::BAD_REQUEST);

    // Legacy /api/usage/analytics: service tiers and the weekly pattern.
    let analytics = |query: &str| {
        let client = client.clone();
        let url = format!("{base}/api/usage/analytics{query}");
        async move { client.get(url).bearer_auth(ADMIN_KEY).send().await.unwrap() }
    };
    let usage: serde_json::Value = analytics("?range=7d").await.json().await.unwrap();
    assert_eq!(usage["summary"]["totalRequests"], 1, "{usage}");
    assert_eq!(usage["summary"]["promptTokens"], 3);
    assert_eq!(usage["summary"]["completionTokens"], 2);
    assert_eq!(usage["summary"]["totalTokens"], 5);
    assert_eq!(usage["summary"]["standardRequests"], 1);
    assert_eq!(usage["summary"]["fastRequests"], 0);
    assert_eq!(usage["summary"]["fastRequestSharePct"], 0.0);
    let tiers = usage["byServiceTier"].as_array().unwrap();
    assert_eq!(tiers.len(), 1, "{usage}");
    assert_eq!(tiers[0]["serviceTier"], "standard");
    assert_eq!(tiers[0]["requests"], 1);
    assert_eq!(tiers[0]["totalTokens"], 5);
    let weekly = usage["weeklyPattern"].as_array().unwrap();
    assert_eq!(weekly.len(), 7);
    assert_eq!(weekly[0]["day"], "Sun");
    let active: Vec<_> = weekly
        .iter()
        .filter(|day| day["totalTokens"] != 0)
        .collect();
    assert_eq!(active.len(), 1, "{usage}");
    assert_eq!(active[0]["avgTokens"], 5);
    assert_eq!(
        usage["weeklyCounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|count| count.as_i64().unwrap())
            .sum::<i64>(),
        1
    );
    assert_eq!(usage["summary"]["flexSavings"], 0.0);
    // A key matches by its name too (legacy apiKeyIds).
    let by_name: serde_json::Value = analytics("?apiKeyIds=Logged%20client")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(by_name["summary"]["totalRequests"], 1, "{by_name}");
    // Legacy /api/usage/model-latency-stats from the request log.
    let latency: serde_json::Value = client
        .get(format!("{base}/api/usage/model-latency-stats"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(latency["windowHours"], 24, "{latency}");
    assert!(latency["entries"].is_array(), "{latency}");
    for entry in latency["entries"].as_array().unwrap() {
        assert_eq!(entry["model"], "upstream-model", "{entry}");
        // An attempt answered within the millisecond has no latency sample.
        let total = entry["totalRequests"].as_i64().unwrap();
        let served = entry["successfulRequests"].as_i64().unwrap();
        assert!(served <= total && (1..=2).contains(&total), "{entry}");
    }
    assert_eq!(
        client
            .get(format!(
                "{base}/api/usage/model-latency-stats?windowHours=0"
            ))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let admin: serde_json::Value = client
        .get(format!(
            "{base}/api/admin/usage/analytics?apiKeyIds=other-key"
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(admin["summary"]["totalRequests"], 0, "{admin}");
    assert!(admin["byServiceTier"].as_array().unwrap().is_empty());
    assert_eq!(
        analytics("?startDate=yesterday").await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .get(format!("{base}/api/usage/analytics"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // A streamed attempt is logged when its body ends, with the time to its
    // first chunk (legacy call_logs.ttft_ms) and the whole stream's duration.
    let streamed = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(&key)
        .json(&serde_json::json!({
            "model":"logged-combo","stream":true,"stream_options":{"include_usage":true},
            "messages":[{"role":"user","content":"stream"}]
        }))
        .send()
        .await
        .unwrap();
    // While the stream is open its attempt is in flight (legacy
    // pendingRequests / activeRequests).
    let in_flight = || {
        let client = client.clone();
        let url = format!("{base}/api/admin/request-log/in-flight");
        async move {
            client
                .get(url)
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap()
        }
    };
    let open = in_flight().await;
    assert_eq!(open["total"], 1, "{open}");
    assert_eq!(open["activeRequests"][0]["provider_id"], "good");
    assert_eq!(open["activeRequests"][0]["model"], "upstream-model");
    assert_eq!(open["activeRequests"][0]["count"], 1);
    let stream_status = streamed.status();
    let streamed = streamed.text().await.unwrap();
    assert_eq!(stream_status, StatusCode::OK, "{streamed}");
    assert!(streamed.contains("streamed"), "{streamed}");
    tokio::time::timeout(Duration::from_secs(10), async {
        while in_flight().await["total"] != 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the ended stream leaves the in-flight view");
    let page = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let page = log("").await;
            if page["requests"].as_array().unwrap().len() == 4
                && !page["requests"][0]["usage"].is_null()
            {
                break page;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("four logged attempts");
    let stream_row = &page["requests"][0];
    assert_eq!(stream_row["provider_id"], "good");
    assert_eq!(stream_row["stream"], true);
    assert!(stream_row["error"].is_null(), "{stream_row}");
    assert_eq!(stream_row["usage"]["tokens_input"], 4);
    let ttft = stream_row["ttft_ms"].as_i64().expect("time to first chunk");
    let duration = stream_row["duration_ms"].as_i64().unwrap();
    // The upstream pauses 200 ms between its first and last chunks.
    assert!(duration >= ttft + 100, "ttft {ttft} duration {duration}");
    assert!(page["requests"][2]["ttft_ms"].is_null());
    assert_eq!(
        log("?outcome=error").await["requests"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Both requests were served after a fallback (legacy analytics summary).
    let summary = client
        .get(format!("{base}/api/admin/request-log/summary"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let summary: serde_json::Value = summary.json().await.unwrap();
    let summary = &summary["summary"];
    assert_eq!(summary["requests"], 2, "{summary}");
    assert_eq!(summary["attempts"], 4);
    assert_eq!(summary["served_requests"], 2);
    assert_eq!(summary["success_rate_pct"], 100.0);
    assert_eq!(summary["fallback_requests"], 2);
    assert_eq!(summary["fallback_rate_pct"], 100.0);
    assert_eq!(summary["avg_ttft_ms"], ttft);
    assert_eq!(
        summary["errors"],
        serde_json::json!([{"error":"upstream_error","count":2}])
    );
    assert_eq!(
        client
            .get(format!("{base}/api/admin/request-log/summary?from=5&to=5"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    gateway_task.abort();
    upstream_task.abort();
    database.close().await.unwrap();

    // Reconstruct the control plane and HTTP router from persisted state.
    let reopened = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(reopened.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let response = client
        .get(format!("{base}/api/admin/request-log/summary"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let persisted: serde_json::Value = response.json().await.unwrap();
    assert_eq!(persisted["summary"]["requests"], 2, "{persisted}");
    assert_eq!(persisted["summary"]["attempts"], 4);
    gateway_task.abort();
    reopened.close().await.unwrap();
}
