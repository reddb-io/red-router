// A fake HTTP proxy: it answers the chat completion itself and records the
// absolute-form request it was handed, with its proxy credentials.
/// The requests a fake proxy saw: the absolute URI and its proxy credentials.
type ProxyRegistryHits = Arc<Mutex<Vec<(String, Option<String>)>>>;

async fn fake_proxy(hits: ProxyRegistryHits) -> (u16, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |uri: axum::http::Uri, headers: HeaderMap| {
            let hits = hits.clone();
            async move {
                hits.lock().unwrap().push((
                    uri.to_string(),
                    headers
                        .get("proxy-authorization")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned),
                ));
                Json(serde_json::json!({"id":"proxied","object":"chat.completion","model":"local-model","choices":[{"index":0,"message":{"role":"assistant","content":"via proxy"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (
        port,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

// Legacy `/api/v1/management/proxies*` and `/api/settings/proxies/pool`: the
// registry stores entries with encrypted credentials, assigns them to scopes
// and pools, and an account's upstream attempt goes through the proxy its
// account or global pool resolves to (round-robin), is skipped when the
// assigned pool is all dead, and goes direct when proxying is switched off.
#[tokio::test]
async fn the_proxy_registry_routes_account_attempts_through_its_pools() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("proxies.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let sqlite_file = directory.path().join("proxies.sqlite");
    exercise_proxy_registry(Backend::Sqlite, &url, Some(&sqlite_file)).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_proxy_registry_routes_traffic_like_sqlite() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide a disposable RedDB server"),
        ),
    };
    exercise_proxy_registry(backend, &url, None).await;
}

async fn exercise_proxy_registry(
    backend: Backend,
    url: &str,
    sqlite_file: Option<&std::path::Path>,
) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    // The account's own upstream lists the model but refuses every chat:
    // only a proxy can answer one.
    let direct_hits = Arc::new(AtomicUsize::new(0));
    let direct_calls = direct_hits.clone();
    let direct_app = Router::new()
        .route(
            "/v1/chat/completions",
            post(move || {
                let direct_calls = direct_calls.clone();
                async move {
                    direct_calls.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({"error":{"message":"direct"}})),
                    )
                }
            }),
        )
        .route(
            "/v1/models",
            get(|| async { Json(serde_json::json!({"data":[{"id":"local-model"}]})) }),
        );
    let direct_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        direct_listener.local_addr().unwrap()
    );
    let direct_task =
        tokio::spawn(async move { axum::serve(direct_listener, direct_app).await.unwrap() });
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/local-fixture"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"provider":"local-compatible","upstream_url":upstream,"auth_scheme":"none","label":"Local API"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let hits_a = Arc::new(Mutex::new(Vec::new()));
    let hits_b = Arc::new(Mutex::new(Vec::new()));
    let (port_a, task_a) = fake_proxy(hits_a.clone()).await;
    let (port_b, task_b) = fake_proxy(hits_b.clone()).await;
    let send = |method: reqwest::Method, path: &str, body: Option<serde_json::Value>| {
        let mut request = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY);
        if let Some(body) = body {
            request = request.json(&body);
        }
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            (
                status,
                serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default(),
            )
        }
    };

    // Creation validates like the legacy strict schema.
    for body in [
        serde_json::json!({"name":"x","host":"h","port":8080,"type":"vercel"}),
        serde_json::json!({"name":"x","host":"h","port":0}),
        serde_json::json!({"name":"","host":"h","port":8080}),
        serde_json::json!({"name":"x","host":"h","port":8080,"color":"red"}),
        serde_json::json!({"name":"x","host":"h","port":8080,"assignment":{"scope":"provider"}}),
    ] {
        let (status, _) = send(
            reqwest::Method::POST,
            "/api/v1/management/proxies",
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let (status, proxy_a) = send(
        reqwest::Method::POST,
        "/api/v1/management/proxies",
        Some(serde_json::json!({"name":" Proxy A ","type":"HTTP","host":"127.0.0.1","port":port_a.to_string(),"username":"user","password":"secret","assignment":{"scope":"key","scopeId":"local-fixture"}})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{proxy_a}");
    assert_eq!(proxy_a["name"], "Proxy A");
    assert_eq!(proxy_a["type"], "http");
    assert_eq!(proxy_a["port"], port_a);
    assert_eq!(proxy_a["username"], "***");
    assert_eq!(proxy_a["password"], "***");
    assert_eq!(proxy_a["family"], "auto");
    assert_eq!(proxy_a["status"], "active");
    assert_eq!(proxy_a["assignment"]["scope"], "account");
    assert_eq!(proxy_a["assignment"]["scopeId"], "local-fixture");
    let id_a = proxy_a["id"].as_str().unwrap().to_owned();
    let (status, proxy_b) = send(
        reqwest::Method::POST,
        "/api/settings/proxies",
        Some(serde_json::json!({"name":"Proxy B","host":"127.0.0.1","port":port_b})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(proxy_b["username"], "");
    let id_b = proxy_b["id"].as_str().unwrap().to_owned();
    let (_, listed) = send(reqwest::Method::GET, "/api/v1/management/proxies", None).await;
    assert_eq!(listed["page"]["total"], 2);
    assert!(!listed.to_string().contains("secret"));
    if let Some(path) = sqlite_file {
        let stored = tokio::fs::read(path).await.unwrap();
        assert!(!stored.windows(6).any(|window| window == b"secret"));
    }

    // The account pool serves the account's attempt through proxy A, with
    // its credentials, to the account's own upstream.
    let (_, resolved) = send(
        reqwest::Method::GET,
        "/api/v1/management/proxies/assignments?resolve_connection_id=local-fixture",
        None,
    )
    .await;
    assert_eq!(resolved["level"], "account", "{resolved}");
    let response = chat_model(&client, &base, CLIENT_KEY, "local-model").await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    {
        let hits = hits_a.lock().unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, upstream);
        assert_eq!(hits[0].1.as_deref(), Some("Basic dXNlcjpzZWNyZXQ="));
    }
    let (_, resolved) = send(
        reqwest::Method::GET,
        "/api/v1/management/proxies/assignments?resolve_connection_id=local-fixture",
        None,
    )
    .await;
    assert_eq!(resolved["level"], "account");
    assert_eq!(resolved["proxy"]["password"], "***");

    // An assigned proxy is not deleted without force.
    let (status, body) = send(
        reqwest::Method::DELETE,
        &format!("/api/v1/management/proxies?id={id_a}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "proxy_in_use");
    let (_, used) = send(
        reqwest::Method::GET,
        &format!("/api/v1/management/proxies?id={id_a}&where_used=1"),
        None,
    )
    .await;
    assert_eq!(used["count"], 1);

    // Clearing the account scope and pooling A and B globally rotates
    // round-robin from the first member.
    let (status, cleared) = send(
        reqwest::Method::PUT,
        "/api/v1/management/proxies/assignments",
        Some(serde_json::json!({"scope":"account","scopeId":"local-fixture","proxyId":null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(cleared["assignment"].is_null());
    for id in [&id_a, &id_b, &id_a] {
        let (status, member) = send(
            reqwest::Method::PUT,
            "/api/settings/proxies/pool",
            Some(serde_json::json!({"scope":"global","proxyId":id})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{member}");
    }
    let (_, pool) = send(
        reqwest::Method::GET,
        "/api/settings/proxies/pool?scope=global",
        None,
    )
    .await;
    assert_eq!(pool["total"], 2);
    assert_eq!(pool["strategy"], "round-robin");
    assert_eq!(pool["members"][1]["position"], 1);
    assert!(pool["members"][0]["scopeId"].is_null());
    let follower_db = Arc::new(Database::connect(backend, url).await.unwrap());
    let follower = ControlPlane::new(follower_db, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (follower_base, follower_task) = gateway(follower).await;
    for router in [&base, &follower_base] {
        let response = chat_model(&client, router, CLIENT_KEY, "local-model").await;
        let status = response.status();
        assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    }
    // Concurrent replacements from independent replicas leave one complete set.
    let (first, second) = tokio::join!(
        send(
            reqwest::Method::PUT,
            "/api/admin/proxy-settings",
            Some(serde_json::json!({"directAccounts":["other-a"]})),
        ),
        client
            .put(format!("{follower_base}/api/admin/proxy-settings"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"directAccounts":["other-b"]}))
            .send(),
    );
    let statuses = [first.0, second.unwrap().status()];
    assert!(statuses.contains(&StatusCode::OK), "{statuses:?}");
    assert!(statuses
        .iter()
        .all(|status| matches!(*status, StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE)));
    let (_, settings) = send(reqwest::Method::GET, "/api/admin/proxy-settings", None).await;
    let accounts = settings["directAccounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1, "{settings}");
    assert!(matches!(accounts[0].as_str(), Some("other-a" | "other-b")));
    let assignments = "/api/v1/management/proxies/assignments";
    let replacement =
        |id: &str| serde_json::json!({"scope":"account","scopeId":"local-fixture","proxyId":id});
    let (first, second) = tokio::join!(
        send(reqwest::Method::PUT, assignments, Some(replacement(&id_a))),
        client
            .put(format!("{follower_base}{assignments}"))
            .bearer_auth(ADMIN_KEY)
            .json(&replacement(&id_b))
            .send(),
    );
    let statuses = [first.0, second.unwrap().status()];
    assert!(statuses.contains(&StatusCode::OK), "{statuses:?}");
    assert!(statuses
        .iter()
        .all(|status| matches!(*status, StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE)));
    let (_, assigned) = send(
        reqwest::Method::GET,
        "/api/settings/proxies/pool?scope=account&scopeId=local-fixture",
        None,
    )
    .await;
    assert_eq!(assigned["total"], 1, "{assigned}");
    let (status, cleared) = send(
        reqwest::Method::PUT,
        assignments,
        Some(serde_json::json!({"scope":"account","scopeId":"local-fixture","proxyId":null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    follower_task.abort();
    assert_eq!(hits_a.lock().unwrap().len(), 2);
    assert_eq!(hits_b.lock().unwrap().len(), 1);
    let (status, strategy) = send(
        reqwest::Method::PATCH,
        "/api/settings/proxies/pool",
        Some(serde_json::json!({"scope":"global","strategy":"sticky","stickyWindowMinutes":5})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(strategy["strategy"], "sticky");

    // A pool whose members are all dead skips the account instead of
    // leaving directly.
    for id in [&id_a, &id_b] {
        let (status, _) = send(
            reqwest::Method::PATCH,
            "/api/v1/management/proxies",
            Some(serde_json::json!({"id":id,"status":"dead"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "local-model")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        hits_a.lock().unwrap().len() + hits_b.lock().unwrap().len(),
        3
    );

    assert_eq!(direct_hits.load(Ordering::SeqCst), 0);

    // A blank password clears it; an omitted one is kept.
    let (_, updated) = send(
        reqwest::Method::PATCH,
        "/api/v1/management/proxies",
        Some(serde_json::json!({"id":id_a,"password":""})),
    )
    .await;
    assert_eq!(updated["password"], "");
    assert_eq!(updated["username"], "***");

    // Switched off, the instance leaves directly (and the account's own upstream refuses).
    let (status, settings) = send(
        reqwest::Method::PUT,
        "/api/admin/proxy-settings",
        Some(serde_json::json!({"enabled":false,"directAccounts":["other"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["enabled"], false);
    assert_eq!(settings["directAccounts"][0], "other");
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "local-model")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        hits_a.lock().unwrap().len() + hits_b.lock().unwrap().len(),
        3
    );

    assert_eq!(direct_hits.load(Ordering::SeqCst), 1);

    let (status, deleted) = send(
        reqwest::Method::DELETE,
        &format!("/api/v1/management/proxies?id={id_b}&force=1"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let (status, _) = send(
        reqwest::Method::GET,
        &format!("/api/v1/management/proxies?id={id_b}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, audit) = send(
        reqwest::Method::GET,
        "/api/admin/audit-log?action=proxy.create",
        None,
    )
    .await;
    assert!(audit.to_string().contains("proxy.create"));
    gateway_task.abort();
    task_a.abort();
    task_b.abort();
    direct_task.abort();
}

// Proxy set-aside (legacy proxyRefusalMemory, the fast-fail probe and the
// transition bridge): a global pool member whose port refuses is set aside
// once its probe fails, the next picks skip it, `proxy.set_aside` and the
// health route report it, and a pool left with only set-aside members
// reports `proxy.pool.exhausted` and still serves (fail-closed).
#[tokio::test]
async fn a_refusing_pool_member_is_set_aside_and_reported() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("proxy-health.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let received: Arc<std::sync::Mutex<Vec<(HeaderMap, String)>>> = Arc::default();
    // The account's own upstream refuses every chat: only a proxy answers.
    let direct_app = Router::new()
        .route(
            "/v1/chat/completions",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error":{"message":"direct"}})),
                )
            }),
        )
        .route(
            "/v1/models",
            get(|| async { Json(serde_json::json!({"data":[{"id":"local-model"}]})) }),
        )
        .route(
            "/hook",
            post({
                let received = received.clone();
                move |headers: HeaderMap, body: String| async move {
                    received.lock().unwrap().push((headers, body));
                    (StatusCode::OK, "received")
                }
            }),
        );
    let direct_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let direct_address = direct_listener.local_addr().unwrap();
    let direct_task =
        tokio::spawn(async move { axum::serve(direct_listener, direct_app).await.unwrap() });
    let send = |method: reqwest::Method, path: &str, body: Option<serde_json::Value>| {
        let mut request = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY);
        if let Some(body) = body {
            request = request.json(&body);
        }
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            (
                status,
                serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default(),
            )
        }
    };
    let (status, _) = send(
        reqwest::Method::PUT,
        "/api/admin/providers/local-fixture",
        Some(serde_json::json!({"provider":"local-compatible","upstream_url":format!("http://{direct_address}/v1/chat/completions"),"auth_scheme":"none","label":"Local API"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        reqwest::Method::POST,
        "/api/admin/webhooks",
        Some(serde_json::json!({"url": format!("http://{direct_address}/hook"), "events": ["proxy.set_aside", "proxy.pool.exhausted"]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // A refuses connections (its port was released); B answers.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    let hits_b = Arc::new(Mutex::new(Vec::new()));
    let (port_b, task_b) = fake_proxy(hits_b.clone()).await;
    let mut ids = Vec::new();
    for (name, port) in [("Refusing", closed_port), ("Answering", port_b)] {
        let (status, created) = send(
            reqwest::Method::POST,
            "/api/v1/management/proxies",
            Some(serde_json::json!({"name":name,"host":"127.0.0.1","port":port})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["id"].as_str().unwrap().to_owned();
        let (status, _) = send(
            reqwest::Method::PUT,
            "/api/settings/proxies/pool",
            Some(serde_json::json!({"scope":"global","proxyId":id})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        ids.push(id);
    }

    // The first pick goes through A and fails; its probe sets A aside.
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "local-model")
            .await
            .status(),
        StatusCode::OK
    );
    let mut health = serde_json::Value::Null;
    for _ in 0..100 {
        health = send(
            reqwest::Method::GET,
            "/api/v1/management/proxies/health",
            None,
        )
        .await
        .1;
        if health["items"][1]["setAside"]["kind"] == "proxy_unreachable" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(health["total"], 2, "{health}");
    assert_eq!(health["windowHours"], 24);
    // Ordered by name: Answering, then Refusing.
    let refusing = &health["items"][1];
    assert_eq!(refusing["name"], "Refusing");
    assert_eq!(
        refusing["setAside"]["kind"], "proxy_unreachable",
        "{health}"
    );
    assert_eq!(refusing["setAside"]["streak"], 1);
    assert_eq!(refusing["totalRequests"], 1);
    assert_eq!(refusing["errorCount"], 1);
    assert_eq!(refusing["transportFailures"], 1);
    assert_eq!(refusing["measured"], false);
    assert!(refusing["successRate"].is_number());

    // The next picks skip A while it is set aside: the cursor's turn on A
    // is served by B.
    for _ in 0..2 {
        let response = chat_model(&client, &base, CLIENT_KEY, "local-model").await;
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
    }
    assert_eq!(hits_b.lock().unwrap().len(), 2);
    let (_, health) = send(
        reqwest::Method::GET,
        "/api/settings/proxies/health?hours=2",
        None,
    )
    .await;
    assert_eq!(health["windowHours"], 2);
    let answering = &health["items"][0];
    assert_eq!(answering["totalRequests"], 2, "{health}");
    assert_eq!(answering["successCount"], 2);
    assert_eq!(answering["successRate"], 100);
    assert_eq!(answering["transportRate"], 100);
    assert_eq!(answering["measured"], true);
    assert!(answering["avgLatencyMs"].is_number());
    assert!(answering["setAside"].is_null());

    let set_aside = delivered(&received, "proxy.set_aside").await;
    assert_eq!(set_aside["data"]["reason"], "proxy_unreachable");
    assert_eq!(set_aside["data"]["durationMs"], 60_000);
    assert_eq!(
        set_aside["data"]["egressKeyMasked"],
        format!("http://12***.1:{closed_port}")
    );
    assert!(set_aside["data"]["setAsideUntil"].is_string());

    // With B dead, the pool holds only the set-aside A: it is reported
    // exhausted and A is still tried.
    let (status, _) = send(
        reqwest::Method::PATCH,
        "/api/v1/management/proxies",
        Some(serde_json::json!({"id":ids[1],"status":"dead"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(
        chat_model(&client, &base, CLIENT_KEY, "local-model")
            .await
            .status(),
        StatusCode::OK
    );
    let exhausted = delivered(&received, "proxy.pool.exhausted").await;
    assert_eq!(exhausted["data"]["scope"], "global");
    assert_eq!(exhausted["data"]["poolSize"], 1);
    assert_eq!(exhausted["data"]["setAsideCount"], 1);
    assert_eq!(exhausted["data"]["fallback"], "fail-closed-serve");
    assert_eq!(hits_b.lock().unwrap().len(), 2);
    gateway_task.abort();
    task_b.abort();
    direct_task.abort();
}

// Legacy proxy subscriptions (/api/v1/management/proxy-subscriptions): a
// subscription's HTTP, HTTPS and SOCKS5 nodes become registry entries it
// owns and join the global pool while it is enabled, a refresh replaces the
// nodes the feed dropped, unusable content and blocked targets leave the
// pool untouched, and disabling or deleting it unbinds its entries.
#[tokio::test]
async fn proxy_subscriptions_sync_their_nodes_into_the_registry() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("subscriptions.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_proxy_subscriptions(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_proxy_subscriptions_share_refreshes() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide a disposable RedDB server"),
        ),
    };
    exercise_proxy_subscriptions(backend, &url).await;
}

async fn exercise_proxy_subscriptions(backend: Backend, url: &str) {
    type FeedGate = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let follower = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (other_base, other_task) = gateway(follower).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let feed = Arc::new(Mutex::new(String::new()));
    let gate = Arc::new(Mutex::new(None::<FeedGate>));
    let fetch_count = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error":{"message":"direct"}})),
                )
            }),
        )
        .route(
            "/v1/models",
            get(|| async { Json(serde_json::json!({"data":[{"id":"local-model"}]})) }),
        )
        .route(
            "/sub",
            get({
                let feed = feed.clone();
                let gate = gate.clone();
                let fetch_count = fetch_count.clone();
                move || {
                    let body = feed.lock().unwrap().clone();
                    let pause = gate.lock().unwrap().take();
                    fetch_count.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if let Some((entered, release)) = pause {
                            entered.notify_one();
                            release.notified().await;
                        }
                        body
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let send_at =
        |base: &str, method: reqwest::Method, path: &str, body: Option<serde_json::Value>| {
            let mut request = client
                .request(method, format!("{base}{path}"))
                .bearer_auth(ADMIN_KEY);
            if let Some(body) = body {
                request = request.json(&body);
            }
            async move {
                let response = request.send().await.unwrap();
                let status = response.status();
                let text = response.text().await.unwrap();
                (
                    status,
                    serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default(),
                )
            }
        };
    let send = |method, path: &str, body| send_at(&base, method, path, body);
    let (status, _) = send(
        reqwest::Method::PUT,
        "/api/admin/providers/local-fixture",
        Some(serde_json::json!({"provider":"local-compatible","upstream_url":format!("http://{address}/v1/chat/completions"),"auth_scheme":"none","label":"Local API"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let hits_b = Arc::new(Mutex::new(Vec::new()));
    let hits_c = Arc::new(Mutex::new(Vec::new()));
    let (port_b, task_b) = fake_proxy(hits_b.clone()).await;
    let (port_c, task_c) = fake_proxy(hits_c.clone()).await;

    // Creation validates like the legacy schema; cores and selectors refuse.
    for (body, message) in [
        (serde_json::json!({"name":"x"}), "url is required"),
        (serde_json::json!({"url":"http://a"}), "name is required"),
        (
            serde_json::json!({"name":"x","url":"http://a","mode":"rule"}),
            "ruleProviders is required when mode is 'rule'",
        ),
    ] {
        let (status, refused) = send(
            reqwest::Method::POST,
            "/api/v1/management/proxy-subscriptions",
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(refused["error"], message);
    }
    let (status, refused) = send(
        reqwest::Method::POST,
        "/api/v1/management/proxy-subscriptions",
        Some(serde_json::json!({"name":"x","url":"http://a","localCoreEndpoint":"socks5://127.0.0.1:7890"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(refused["error"]
        .as_str()
        .unwrap()
        .starts_with("localCoreEndpoint is not supported"));

    // An enabled subscription syncs at creation: its HTTP node joins the
    // global pool, its Trojan node is reported as needing a core.
    *feed.lock().unwrap() =
        format!("http://127.0.0.1:{port_b}#Sub%20B\ntrojan://pw@t.example:443#T\n");
    let (status, created) = send(
        reqwest::Method::POST,
        "/api/v1/management/proxy-subscriptions",
        Some(serde_json::json!({"name":"Feed","url":format!("http://user:token@{address}/sub"),"enabled":true,"updateIntervalMinutes":"30"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["url"], format!("http://{address}/sub"));
    assert_eq!(created["status"], "ok");
    assert_eq!(created["updateIntervalMinutes"], 30);
    assert_eq!(created["consecutiveFailures"], 0);
    assert!(created["error"]
        .as_str()
        .unwrap()
        .contains("NEEDS_CORE_NOT_CONFIGURED"));
    assert_eq!(created["lastNodes"][0]["name"], "Sub B");
    assert_eq!(created["lastNodes"][1]["detail"], "trojan://t.example:443");
    let id = created["id"].as_str().unwrap().to_owned();
    let (status, feeds) = send_at(
        &other_base,
        reqwest::Method::GET,
        "/api/v1/management/proxy-subscriptions",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(feeds["items"][0], created);
    let (_, listed) = send(reqwest::Method::GET, "/api/v1/management/proxies", None).await;
    assert_eq!(listed["items"][0]["name"], "Sub B");
    assert_eq!(listed["items"][0]["source"], "subscription");
    let (_, pool) = send(
        reqwest::Method::GET,
        "/api/settings/proxies/pool?scope=global",
        None,
    )
    .await;
    assert_eq!(pool["total"], 1);
    assert_eq!(
        chat_model(&client, &base, CLIENT_KEY, "local-model")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(hits_b.lock().unwrap().len(), 1);

    // A refresh replaces the dropped node.
    *feed.lock().unwrap() = format!("http://127.0.0.1:{port_c}#Sub%20C");
    let (status, synced) = send_at(
        &other_base,
        reqwest::Method::POST,
        &format!("/api/v1/management/proxy-subscriptions/{id}/refresh"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{synced}");
    assert_eq!(
        synced,
        serde_json::json!({"subscriptionId": id, "nodes": 1, "needsCore": 0, "boundProxies": 1, "status": "ok", "error": null, "applied": true})
    );
    let (_, listed) = send(reqwest::Method::GET, "/api/v1/management/proxies", None).await;
    assert_eq!(listed["page"]["total"], 1, "{listed}");
    assert_eq!(listed["items"][0]["name"], "Sub C");
    assert_eq!(
        chat_model(&client, &base, CLIENT_KEY, "local-model")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(hits_c.lock().unwrap().len(), 1);

    // Unusable content keeps the pool and counts a failure.
    *feed.lock().unwrap() = "just some words".to_owned();
    let (_, synced) = send(
        reqwest::Method::POST,
        &format!("/api/v1/management/proxy-subscriptions/{id}/refresh"),
        None,
    )
    .await;
    assert_eq!(synced["status"], "error");
    assert_eq!(synced["error"], r#"{"code":"NO_USABLE_NODES"}"#);
    let (_, nodes) = send(
        reqwest::Method::GET,
        &format!("/api/v1/management/proxy-subscriptions/{id}/nodes"),
        None,
    )
    .await;
    assert_eq!(nodes["status"], "error");
    assert_eq!(nodes["nodes"][0]["name"], "Sub C");
    let (_, pool) = send(
        reqwest::Method::GET,
        "/api/settings/proxies/pool?scope=global",
        None,
    )
    .await;
    assert_eq!(pool["total"], 1);

    // A metadata address is never fetched.
    let (status, updated) = send(
        reqwest::Method::PATCH,
        &format!("/api/v1/management/proxy-subscriptions/{id}"),
        Some(serde_json::json!({"url":"http://169.254.169.254/latest"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["status"], "error");
    assert!(updated["error"].as_str().unwrap().contains("not allowed"));
    assert_eq!(updated["consecutiveFailures"], 2);

    // Disabled, its entries leave the pools and proxying switches off.
    let (status, updated) = send(
        reqwest::Method::PATCH,
        &format!("/api/v1/management/proxy-subscriptions/{id}"),
        Some(serde_json::json!({"enabled":false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["enabled"], false);
    let (_, pool) = send(
        reqwest::Method::GET,
        "/api/settings/proxies/pool?scope=global",
        None,
    )
    .await;
    assert_eq!(pool["total"], 0);
    let (_, settings) = send(reqwest::Method::GET, "/api/admin/proxy-settings", None).await;
    assert_eq!(settings["enabled"], false);

    // Move the feed to a provider pool and leave the global pool empty.
    let sub_path = format!("/api/v1/management/proxy-subscriptions/{id}");
    let refresh_path = format!("{sub_path}/refresh");
    *feed.lock().unwrap() = format!("http://127.0.0.1:{port_c}#Sub%20C");
    let (status, rule) = send(
        reqwest::Method::PATCH,
        &sub_path,
        Some(serde_json::json!({"enabled":true,"url":format!("http://{address}/sub"),"mode":"rule","ruleProviders":["local-fixture"]})),
    ).await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    assert_eq!(rule["mode"], "rule");
    assert_eq!(rule["status"], "ok");
    let (_, pool) = send_at(
        &other_base,
        reqwest::Method::GET,
        "/api/settings/proxies/pool?scope=provider&scopeId=local-fixture",
        None,
    )
    .await;
    assert_eq!(pool["total"], 1, "{pool}");
    let (_, pool) = send_at(
        &other_base,
        reqwest::Method::GET,
        "/api/settings/proxies/pool?scope=global",
        None,
    )
    .await;
    assert_eq!(pool["total"], 0, "{pool}");

    let (status, manual) = send(
        reqwest::Method::POST,
        "/api/v1/management/proxies",
        Some(serde_json::json!({"name":"Manual proxy","host":"127.0.0.1","port":address.port(),"type":"http","assignment":{"scope":"global"}})),
    ).await;
    assert_eq!(status, StatusCode::CREATED, "{manual}");

    // A simultaneous manual refresh from another replica sees the claim.
    // Changing state during the outbound fetch invalidates its old result.
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *gate.lock().unwrap() = Some((entered.clone(), release.clone()));
    *feed.lock().unwrap() = format!("http://127.0.0.1:{port_b}#Stale");
    let before = fetch_count.load(Ordering::SeqCst);
    let first = send(reqwest::Method::POST, &refresh_path, None);
    let racing = async {
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        let (status, conflict) =
            send_at(&other_base, reqwest::Method::POST, &refresh_path, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
        assert_eq!(fetch_count.load(Ordering::SeqCst), before + 1);
        let (status, disabled) = send_at(
            &other_base,
            reqwest::Method::PATCH,
            &sub_path,
            Some(serde_json::json!({"enabled":false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{disabled}");
        assert_eq!(disabled["enabled"], false);
        release.notify_one();
    };
    let ((status, conflict), ()) = tokio::join!(first, racing);
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    let (_, pool) = send(
        reqwest::Method::GET,
        "/api/settings/proxies/pool?scope=provider&scopeId=local-fixture",
        None,
    )
    .await;
    assert_eq!(pool["total"], 0, "{pool}");
    let (_, listed) = send(reqwest::Method::GET, "/api/v1/management/proxies", None).await;
    assert_eq!(listed["page"]["total"], 2, "{listed}");
    assert!(listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["name"] == "Sub C"));
    assert!(listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["name"] != "Stale"));
    let (_, settings) = send(reqwest::Method::GET, "/api/admin/proxy-settings", None).await;
    assert_eq!(settings["enabled"], true);

    let (status, deleted) = send(
        reqwest::Method::DELETE,
        &format!("/api/v1/management/proxy-subscriptions/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["deleted"], true);
    let (_, listed) = send(reqwest::Method::GET, "/api/v1/management/proxies", None).await;
    assert_eq!(listed["page"]["total"], 1, "{listed}");
    assert_eq!(listed["items"][0]["id"], manual["id"]);
    let (status, _) = send(
        reqwest::Method::GET,
        &format!("/api/v1/management/proxy-subscriptions/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    other_task.abort();
    gateway_task.abort();
    app_task.abort();
    task_b.abort();
    task_c.abort();
}

// The cutover imports the legacy registry: credentials re-encrypted, scopes
// normalized, global rows joined into one pool, rotation kept, the instance
// switch and opted-out connections carried over; relays refuse.
#[tokio::test]
async fn the_legacy_proxy_registry_imports_at_cutover() {
    use sqlx::Connection as _;
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let destination = directory.path().join("rust.sqlite");
    let file = Url::from_file_path(&destination).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    drop(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let mut legacy = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(r#"
        CREATE TABLE proxy_registry (id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL DEFAULT 'http', host TEXT NOT NULL, port INTEGER NOT NULL, username TEXT, password TEXT, region TEXT, notes TEXT, status TEXT DEFAULT 'active', created_at TEXT NOT NULL, updated_at TEXT NOT NULL, source TEXT DEFAULT 'manual', family TEXT DEFAULT 'auto', subscription_id TEXT);
        INSERT INTO proxy_registry VALUES ('p1', 'Office', 'http', 'proxy.example', 3128, 'alice', 'hunter2', 'eu', NULL, 'active', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', 'manual', 'ipv4', NULL);
        INSERT INTO proxy_registry VALUES ('p2', 'Backup', 'socks5', 'socks.example', 1080, '', '', NULL, NULL, 'dead', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', 'manual', 'auto', NULL);
        INSERT INTO proxy_registry VALUES ('p3', 'Feed node', 'socks5', 'feed.example', 1080, '', '', NULL, NULL, 'active', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', 'subscription', 'auto', 's1');
        CREATE TABLE proxy_subscriptions (id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0, mode TEXT NOT NULL DEFAULT 'global', rule_providers TEXT, local_core_endpoint TEXT, update_interval_minutes INTEGER NOT NULL DEFAULT 60, last_fetched_at TEXT, status TEXT NOT NULL DEFAULT 'empty', error TEXT, last_nodes TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        INSERT INTO proxy_subscriptions VALUES ('s1', 'Feed', 'https://user:token@feed.example/sub', 1, 'rule', '["openai"]', NULL, 30, '2026-01-02T00:00:00.000Z', 'ok', NULL, '[{"name":"Feed node"}]', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z');
        CREATE TABLE proxy_assignments (id INTEGER PRIMARY KEY AUTOINCREMENT, proxy_id TEXT NOT NULL, scope TEXT NOT NULL, scope_id TEXT, position INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        INSERT INTO proxy_assignments (proxy_id, scope, scope_id, position, created_at, updated_at) VALUES ('p1', 'key', 'acct-1', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
        INSERT INTO proxy_assignments (proxy_id, scope, scope_id, position, created_at, updated_at) VALUES ('p1', 'global', '__global__', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
        INSERT INTO proxy_assignments (proxy_id, scope, scope_id, position, created_at, updated_at) VALUES ('p2', 'global', NULL, 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
        INSERT INTO proxy_assignments (proxy_id, scope, scope_id, position, created_at, updated_at) VALUES ('p2', 'combo', 'nightly', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
        CREATE TABLE proxy_scope_rotation (scope TEXT NOT NULL, scope_id TEXT NOT NULL, strategy TEXT NOT NULL DEFAULT 'round-robin', cursor INTEGER NOT NULL DEFAULT 0, sticky_window_minutes INTEGER NOT NULL DEFAULT 30, rotated_at TEXT, updated_at TEXT NOT NULL, PRIMARY KEY (scope, scope_id));
        INSERT INTO proxy_scope_rotation VALUES ('global', '__global__', 'sticky', 7, 0, '2026-01-02T00:00:00.000Z', '2026-01-02T00:00:00.000Z');
        CREATE TABLE key_value (namespace TEXT NOT NULL, key TEXT NOT NULL, value TEXT, PRIMARY KEY (namespace, key));
        INSERT INTO key_value VALUES ('settings', 'proxyEnabled', 'false');
        INSERT INTO key_value VALUES ('feature_flags', 'PROXY_SKIP_RECENTLY_FAILED', 'false');
        CREATE TABLE provider_connections (id TEXT PRIMARY KEY, provider TEXT, proxy_enabled INTEGER DEFAULT 1);
        INSERT INTO provider_connections VALUES ('acct-1', 'openai', 1), ('acct-2', 'openai', 0);
    "#).execute(&mut legacy).await.unwrap();
    legacy.close().await.unwrap();
    let report = red_routerd::legacy_proxy_registry::import(&source, &destination, STORAGE_KEY)
        .await
        .unwrap();
    assert_eq!(
        (
            report.proxies,
            report.assignments,
            report.rotations,
            report.combo_assignments,
            report.direct_accounts,
            report.disabled,
            report.subscriptions,
            report.skip_recently_failed
        ),
        (3, 4, 1, 1, 1, true, 1, Some(false))
    );
    assert_eq!(
        red_routerd::legacy_proxy_registry::import(&source, &destination, STORAGE_KEY)
            .await
            .unwrap_err(),
        "destination proxy registry is already configured"
    );

    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |path: &'static str| {
        let request = client.get(format!("{base}{path}")).bearer_auth(ADMIN_KEY);
        async move {
            request
                .send()
                .await
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap()
        }
    };
    let office = get("/api/v1/management/proxies?id=p1").await;
    assert_eq!(office["username"], "***");
    assert_eq!(office["family"], "ipv4");
    assert_eq!(office["region"], "eu");
    let pool = get("/api/settings/proxies/pool?scope=global").await;
    assert_eq!(pool["total"], 2);
    assert_eq!(pool["strategy"], "sticky");
    let account = get("/api/settings/proxies/pool?scope=account&scopeId=acct-1").await;
    assert_eq!(account["total"], 1);
    let settings = get("/api/admin/proxy-settings").await;
    assert_eq!(settings["enabled"], false);
    assert_eq!(settings["directAccounts"], serde_json::json!(["acct-2"]));
    assert_eq!(settings["skipRecentlyFailed"], false);
    let subscriptions = get("/api/v1/management/proxy-subscriptions").await;
    let feed = &subscriptions["items"][0];
    assert_eq!(feed["url"], "https://feed.example/sub");
    assert_eq!(feed["mode"], "rule");
    assert_eq!(feed["ruleProviders"], serde_json::json!(["openai"]));
    assert_eq!(feed["updateIntervalMinutes"], 30);
    assert_eq!(feed["lastNodes"][0]["name"], "Feed node");
    let feed_node = get("/api/v1/management/proxies?id=p3").await;
    assert_eq!(feed_node["source"], "subscription");
    gateway_task.abort();
    drop(database);
    let mut saved = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new().filename(&destination),
    )
    .await
    .unwrap();
    let (sticky, cursor): (i64, i64) = sqlx::query_as(
        "SELECT sticky_window_minutes, cursor FROM redrouter_proxy_scope_rotation WHERE scope = 'global'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!((sticky, cursor), (30, 7));
    let password: String = sqlx::query_scalar(
        "SELECT password_ciphertext FROM redrouter_proxy_registry WHERE id = 'p1'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert!(!password.is_empty() && !password.contains("hunter2"));
    saved.close().await.unwrap();

    // An edge relay refuses the cutover.
    let relay = directory.path().join("relay.sqlite");
    let mut legacy = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&relay)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(r#"
        CREATE TABLE proxy_registry (id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL, host TEXT NOT NULL, port INTEGER NOT NULL, username TEXT, password TEXT, region TEXT, notes TEXT, status TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        INSERT INTO proxy_registry VALUES ('r1', 'Edge', 'vercel', 'https://relay.example', 443, '', '', NULL, NULL, 'active', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
    "#).execute(&mut legacy).await.unwrap();
    legacy.close().await.unwrap();
    let fresh = directory.path().join("fresh.sqlite");
    let fresh_url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&fresh)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    drop(
        Database::connect(Backend::Sqlite, &fresh_url)
            .await
            .unwrap(),
    );
    assert_eq!(
        red_routerd::legacy_proxy_registry::import(&relay, &fresh, STORAGE_KEY)
            .await
            .unwrap_err(),
        "legacy edge relay proxies are not supported"
    );

    // A subscription bound to a local proxy core refuses the cutover.
    let core = directory.path().join("core.sqlite");
    let mut legacy = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&core)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(r#"
        CREATE TABLE proxy_subscriptions (id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0, mode TEXT NOT NULL DEFAULT 'global', rule_providers TEXT, local_core_endpoint TEXT, update_interval_minutes INTEGER NOT NULL DEFAULT 60, last_fetched_at TEXT, status TEXT NOT NULL DEFAULT 'empty', error TEXT, last_nodes TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        INSERT INTO proxy_subscriptions VALUES ('s2', 'Core', 'https://feed.example/sub', 1, 'global', NULL, 'socks5://127.0.0.1:7890', 60, NULL, 'empty', NULL, NULL, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
    "#).execute(&mut legacy).await.unwrap();
    legacy.close().await.unwrap();
    assert_eq!(
        red_routerd::legacy_proxy_registry::import(&core, &fresh, STORAGE_KEY)
            .await
            .unwrap_err(),
        "legacy proxy subscription local core endpoints are not supported"
    );
}
