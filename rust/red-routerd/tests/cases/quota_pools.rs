// Legacy quota share (src/lib/quota/enforce.ts and the /api/quota routes):
// an administrator pools a provider connection for a key under a manual
// request plan; the pool admits the key until its window is spent, then
// refuses it with the legacy 429, and quota.exceeded, while a key outside
// the pool keeps going.
#[tokio::test]
async fn quota_pools_gate_pooled_keys_on_their_plan_window() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("quota-pools.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_quota_pools(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_quota_pools_share_consumption_across_replicas() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide disposable RedDB"),
        ),
    };
    exercise_quota_pools(backend, &url).await;
}

async fn exercise_quota_pools(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    // Private targets allowed: the webhook receiver listens on loopback.
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (upstream, requests, provider_task) = usage_provider("quota-pool-secret").await;
    let received: Arc<std::sync::Mutex<Vec<(HeaderMap, String)>>> = Arc::default();
    let hooks = Router::new().route(
        "/hook",
        post({
            let received = received.clone();
            move |headers: HeaderMap, body: String| async move {
                received.lock().unwrap().push((headers, body));
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_url = format!("http://{}/hook", listener.local_addr().unwrap());
    let hook_task = tokio::spawn(async move { axum::serve(listener, hooks).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |method: reqwest::Method, path: &str, body: Option<serde_json::Value>| {
        let request = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY);
        let request = match body {
            Some(body) => request.json(&body),
            None => request,
        };
        async move { request.send().await.unwrap() }
    };

    assert_eq!(
        send(
            reqwest::Method::PUT,
            "/api/admin/providers/pooled",
            Some(serde_json::json!({
                "provider":"openai",
                "upstream_url":upstream,
                "api_key":"quota-pool-secret"
            })),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for id in ["pooled-key", "free-key"] {
        let response = send(
            reqwest::Method::PUT,
            &format!("/api/admin/client-keys/{id}"),
            Some(serde_json::json!({
                "label":id,
                "api_key":format!("{id}-1234567890abcdef"),
                "scopes":["inference:chat"],
                "allowed_endpoints":["chat"],
                "allowed_models":["gpt-3.5-turbo"],
                "allowed_provider_ids":["pooled"],
                "max_tokens_per_minute":100000,
                "max_tokens_per_day":1000000,
                "reservation_tokens":10
            })),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(
        client
            .get(format!("{base}/api/quota/pools"))
            .bearer_auth(CLIENT_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    if backend == Backend::Sqlite {
        assert_eq!(
            send(
                reqwest::Method::POST,
                "/api/admin/webhooks",
                Some(serde_json::json!({"url": hook_url, "events": ["quota.exceeded"]})),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }

    // Groups: the seed group, a new one, and a refused empty name.
    let groups: serde_json::Value = send(reqwest::Method::GET, "/api/quota/groups", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(groups["groups"][0]["id"], "group-demo");
    assert_eq!(
        send(
            reqwest::Method::POST,
            "/api/quota/groups",
            Some(serde_json::json!({"name":""}))
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let created = send(
        reqwest::Method::POST,
        "/api/quota/groups",
        Some(serde_json::json!({"name":"Team"})),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let group: serde_json::Value = created.json().await.unwrap();
    let group_id = group["group"]["id"].as_str().unwrap().to_owned();

    // A pool of the connection for the pooled key, and its plan.
    let created = send(
        reqwest::Method::POST,
        "/api/quota/pools",
        Some(serde_json::json!({
            "connectionId":"pooled",
            "name":"Shared",
            "groupId":group_id,
            "allocations":[{"apiKeyId":"pooled-key","weight":100,"policy":"hard"}]
        })),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let pool: serde_json::Value = created.json().await.unwrap();
    let pool_id = pool["pool"]["id"].as_str().unwrap().to_owned();
    assert_eq!(pool["pool"]["connectionIds"], serde_json::json!(["pooled"]));
    assert_eq!(pool["pool"]["groupId"], group_id.as_str());
    let plan: serde_json::Value = send(reqwest::Method::GET, "/api/quota/plans/pooled", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        plan["plan"],
        serde_json::json!({"connectionId":null,"provider":"openai","dimensions":[],"source":"manual"})
    );
    assert_eq!(
        send(
            reqwest::Method::PUT,
            "/api/quota/plans/pooled",
            Some(
                serde_json::json!({"dimensions":[{"unit":"requests","window":"hourly","limit":0}]})
            ),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let plan: serde_json::Value = send(
        reqwest::Method::PUT,
        "/api/quota/plans/pooled",
        Some(serde_json::json!({"dimensions":[{"unit":"requests","window":"hourly","limit":2}]})),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(plan["plan"]["provider"], "openai");
    assert_eq!(plan["plan"]["source"], "manual");
    assert_eq!(plan["plan"]["dimensions"][0]["limit"], 2.0);

    // The dry run admits the key on the pool's primary connection.
    assert_eq!(
        send(
            reqwest::Method::GET,
            "/api/quota/preview?apiKeyId=pooled-key",
            None
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let preview: serde_json::Value = send(
        reqwest::Method::GET,
        &format!("/api/quota/preview?apiKeyId=pooled-key&poolId={pool_id}&estimatedTokens=10"),
        None,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(
        preview["decision"],
        serde_json::json!({"kind":"allow","deprioritize":false})
    );

    let follower_db = Arc::new(Database::connect(backend, url).await.unwrap());
    let follower = ControlPlane::new(follower_db, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (follower_base, follower_task) = gateway(follower).await;
    let schedule_path = format!("/api/quota/pools/{pool_id}/schedules");
    let blackout = serde_json::json!({"schedules":[{"id":"quota-blackout","days":[0,1,2,3,4,5,6],"startMinute":0,"endMinute":1440,"mode":"block"}]});
    let response = send(reqwest::Method::PUT, &schedule_path, Some(blackout)).await;
    let status = response.status();
    assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    if backend != Backend::Sqlite {
        let blocked = chat_model(
            &client,
            &follower_base,
            "pooled-key-1234567890abcdef",
            "gpt-3.5-turbo",
        )
        .await;
        assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
        let body: serde_json::Value = blocked.json().await.unwrap();
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("scheduled blackout"));
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    let response = send(
        reqwest::Method::PUT,
        &schedule_path,
        Some(serde_json::json!({"schedules":[]})),
    )
    .await;
    let status = response.status();
    assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    // Independent connections concurrently settle the same key and dimensions.
    let pooled_key = "pooled-key-1234567890abcdef";
    let model = "gpt-3.5-turbo";
    let (first, second) = tokio::join!(
        chat_model(&client, &base, pooled_key, model),
        chat_model(&client, &follower_base, pooled_key, model),
    );
    for response in [first, second] {
        let status = response.status();
        assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    }
    let refused = chat_model(
        &client,
        &follower_base,
        "pooled-key-1234567890abcdef",
        "gpt-3.5-turbo",
    )
    .await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(
        body["error"]["message"],
        "Provider openai quota window is saturated; no shared capacity available"
    );
    assert_eq!(body["error"]["type"], "rate_limit_error");
    if backend == Backend::Sqlite {
        let exceeded = delivered(&received, "quota.exceeded").await;
        assert_eq!(
            exceeded["data"],
            serde_json::json!({
                "apiKeyId": "pooled-key",
                "provider": "openai",
                "connectionId": "pooled",
                "reason": "global-saturated"
            })
        );
    }
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    let preview: serde_json::Value = send(
        reqwest::Method::GET,
        &format!("/api/quota/preview?apiKeyId=pooled-key&poolId={pool_id}"),
        None,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(preview["decision"]["kind"], "block");
    assert_eq!(preview["decision"]["httpStatus"], 429);
    assert_eq!(
        chat_model(&client, &base, "free-key-1234567890abcdef", "gpt-3.5-turbo")
            .await
            .status(),
        StatusCode::OK
    );

    // The pool's usage and consumption log.
    let usage: serde_json::Value = send(
        reqwest::Method::GET,
        &format!("/api/quota/pools/{pool_id}/usage"),
        None,
    )
    .await
    .json()
    .await
    .unwrap();
    let dimension = &usage["usage"]["dimensions"][0];
    assert_eq!(dimension["unit"], "requests");
    assert_eq!(dimension["consumedTotal"], 2.0);
    assert_eq!(dimension["perKey"][0]["apiKeyId"], "pooled-key");
    assert_eq!(dimension["perKey"][0]["fairShare"], 2.0);
    let log: serde_json::Value = send(
        reqwest::Method::GET,
        &format!("/api/quota/pools/{pool_id}/log"),
        None,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(log["events"][0]["consumed"], 2.0);
    assert_eq!(log["events"][0]["window"], "hourly");
    let plans: serde_json::Value = send(reqwest::Method::GET, "/api/quota/plans", None)
        .await
        .json()
        .await
        .unwrap();
    let plans = plans["plans"].as_array().unwrap();
    assert_eq!(plans[0]["provider"], "codex");
    assert_eq!(plans.last().unwrap()["connectionId"], "pooled");

    // Updates, the group guard, and deletion lifting the gate.
    assert_eq!(
        send(
            reqwest::Method::PATCH,
            &format!("/api/quota/pools/{pool_id}"),
            Some(serde_json::json!({"exclusive":"yes"})),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let renamed: serde_json::Value = send(
        reqwest::Method::PATCH,
        &format!("/api/quota/pools/{pool_id}"),
        Some(serde_json::json!({"name":"Renamed"})),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(renamed["pool"]["name"], "Renamed");

    let response = send(
        reqwest::Method::PATCH,
        &format!("/api/quota/pools/{pool_id}"),
        Some(serde_json::json!({"allocations":[
            {"apiKeyId":"pooled-key","weight":100,"policy":"hard"},
            {"apiKeyId":"free-key","weight":100,"policy":"hard"}
        ]})),
    )
    .await;
    let status = response.status();
    assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    let served = requests.load(Ordering::SeqCst);
    let exhausted = chat_model(&client, &follower_base, "free-key-1234567890abcdef", model).await;
    assert_eq!(exhausted.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(requests.load(Ordering::SeqCst), served);

    // An exclusive pool confines its keys to the pool's qtSd/ models, which
    // resolve to the pool's connections; other keys cannot use them.
    assert_eq!(
        send(reqwest::Method::DELETE, "/api/quota/plans/pooled", None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let exclusive = send(
        reqwest::Method::PATCH,
        &format!("/api/quota/pools/{pool_id}"),
        Some(serde_json::json!({
            "exclusive": true,
            "allocations": [{"apiKeyId":"pooled-key","weight":100,"policy":"hard"}]
        })),
    )
    .await;
    assert_eq!(exclusive.status(), StatusCode::OK);
    let scopes: serde_json::Value = send(reqwest::Method::GET, "/api/quota/key-scopes", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        scopes["scopes"],
        serde_json::json!([{"apiKeyId":"pooled-key","allowedQuotas":[pool_id.as_str()]}])
    );
    let confined = chat_model(
        &client,
        &base,
        "pooled-key-1234567890abcdef",
        "gpt-3.5-turbo",
    )
    .await;
    assert_eq!(confined.status(), StatusCode::FORBIDDEN);
    let body: serde_json::Value = confined.json().await.unwrap();
    assert_eq!(body["error"]["code"], "QUOTA_ONLY");
    assert_eq!(
        body["error"]["message"],
        "This quota-exclusive API key may only use quotaShared-* models"
    );
    let unallocated = chat_model(
        &client,
        &base,
        "free-key-1234567890abcdef",
        "qtSd/team/openai/gpt-3.5-turbo",
    )
    .await;
    assert_eq!(unallocated.status(), StatusCode::FORBIDDEN);
    let body: serde_json::Value = unallocated.json().await.unwrap();
    assert_eq!(body["error"]["code"], "QUOTA_NOT_ALLOCATED");
    let other_group = chat_model(
        &client,
        &base,
        "pooled-key-1234567890abcdef",
        "qtSd/elsewhere/openai/gpt-3.5-turbo",
    )
    .await;
    assert_eq!(other_group.status(), StatusCode::FORBIDDEN);
    let served_before = requests.load(Ordering::SeqCst);
    assert_eq!(
        chat_model(
            &client,
            &base,
            "pooled-key-1234567890abcdef",
            "qtSd/team/openai/gpt-3.5-turbo"
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(requests.load(Ordering::SeqCst), served_before + 1);
    let listed: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth("pooled-key-1234567890abcdef")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let preview_path = "/api/quota/keys/pooled-key/models";
    assert_eq!(
        client
            .get(format!("{base}{preview_path}"))
            .bearer_auth("pooled-key-1234567890abcdef")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(reqwest::Method::GET, "/api/quota/keys/missing/models", None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let ordinary: serde_json::Value = send(
        reqwest::Method::GET,
        "/api/quota/keys/free-key/models",
        None,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(ordinary, serde_json::json!({"models": []}));
    let preview: serde_json::Value = send(reqwest::Method::GET, preview_path, None)
        .await
        .json()
        .await
        .unwrap();
    let ids: Vec<_> = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["id"])
        .collect();
    assert!(!ids.is_empty());
    assert_eq!(preview, serde_json::json!({"models": ids}));
    assert!(listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .all(|model| model["id"]
            .as_str()
            .unwrap()
            .starts_with("qtSd/team/openai/")));
    assert_eq!(
        send(
            reqwest::Method::DELETE,
            &format!("/api/quota/groups/{group_id}"),
            None
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(
            reqwest::Method::DELETE,
            &format!("/api/quota/pools/{pool_id}"),
            None
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        chat_model(
            &client,
            &base,
            "pooled-key-1234567890abcdef",
            "gpt-3.5-turbo"
        )
        .await
        .status(),
        StatusCode::OK
    );
    let pools: serde_json::Value = send(reqwest::Method::GET, "/api/quota/pools", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(pools["total"], 0);
    follower_task.abort();
    gateway_task.abort();
    provider_task.abort();
    hook_task.abort();
}
