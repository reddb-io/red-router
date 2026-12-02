// Exclusive managed session leases (legacy `/v1/session-leases`): a
// `lease:exclusive` key with explicit accounts acquires, checks, renews and
// releases a lease bound to one account; its chat requests present the
// owner and generation and run on that account; other keys skip leased
// accounts; a full pool answers 429 WAITING_FOR_CAPACITY with Retry-After;
// connection tests and model discovery wait while a lease holds the account;
// a failed attempt moves the lease to the next free account within its
// generation.
#[tokio::test]
async fn session_leases_bind_accounts_to_their_owners() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("session-leases.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let control = ControlPlane::new(
        Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap()),
        ADMIN_KEY,
        STORAGE_KEY,
        true,
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (upstream_a, requests_a, status_a, _, task_a) =
        counted_status_provider("lease-secret-a", StatusCode::OK, None, None).await;
    let (upstream_b, requests_b, status_b, _, task_b) =
        counted_status_provider("lease-secret-b", StatusCode::OK, None, None).await;
    for (id, upstream, secret) in [
        ("lease-a", &upstream_a, "lease-secret-a"),
        ("lease-b", &upstream_b, "lease-secret-b"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"lease-api",
                    "upstream_url":upstream,
                    "api_key":secret
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let managed = "lease-managed-key-1234567890123456789";
    let unconfigured = "lease-unconfigured-key-12345678901234";
    let plain = "lease-plain-key-123456789012345678901";
    for (id, key, scopes, accounts) in [
        (
            "lease-managed",
            managed,
            vec!["inference:chat", "lease:exclusive"],
            vec!["lease-a", "lease-b"],
        ),
        (
            "lease-unconfigured",
            unconfigured,
            vec!["inference:chat", "lease:exclusive"],
            vec![],
        ),
        ("lease-plain", plain, vec!["inference:chat"], vec![]),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "label":id,
                    "api_key":key,
                    "scopes":scopes,
                    "allowed_provider_ids":accounts
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let owner = |tag: char| format!("vlo_{}", tag.to_string().repeat(43));
    let lifecycle = |key: Option<&str>, owner: Option<String>, body: serde_json::Value| {
        let mut request = client
            .post(format!("{base}/v1/session-leases"))
            .header(header::CONTENT_TYPE.as_str(), "application/json")
            .body(body.to_string());
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        if let Some(owner) = owner {
            request = request.header("x-omniroute-lease-owner", owner);
        }
        request.send()
    };
    let code = |body: &serde_json::Value| {
        body["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let acquire = serde_json::json!({"action":"acquire","model":"lease-api/model-1"});

    // The legacy refusals, in the legacy order.
    let refused = lifecycle(None, Some(owner('a')), acquire.clone())
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        code(&refused.json().await.unwrap()),
        "LEASE_AUTHENTICATION_REQUIRED"
    );
    let refused = lifecycle(
        Some("not-a-key-1234567890"),
        Some(owner('a')),
        acquire.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        code(&refused.json().await.unwrap()),
        "LEASE_API_KEY_INVALID"
    );
    let refused = client
        .post(format!("{base}/v1/session-leases"))
        .bearer_auth(managed)
        .header(header::CONTENT_TYPE.as_str(), "text/plain")
        .body(acquire.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let refused = lifecycle(
        Some(managed),
        Some(owner('a')),
        serde_json::json!({"action":"steal"}),
    )
    .await
    .unwrap();
    assert_eq!(code(&refused.json().await.unwrap()), "LEASE_ACTION_INVALID");
    let refused = lifecycle(Some(plain), Some(owner('a')), acquire.clone())
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(code(&refused.json().await.unwrap()), "LEASE_SCOPE_REQUIRED");
    let refused = lifecycle(Some(unconfigured), Some(owner('a')), acquire.clone())
        .await
        .unwrap();
    assert_eq!(
        code(&refused.json().await.unwrap()),
        "LEASE_KEY_CONFIGURATION_INVALID"
    );
    let refused = lifecycle(Some(managed), None, acquire.clone())
        .await
        .unwrap();
    assert_eq!(
        code(&refused.json().await.unwrap()),
        "LEASE_CONTEXT_REQUIRED"
    );
    let refused = lifecycle(Some(managed), Some("vlo_short".into()), acquire.clone())
        .await
        .unwrap();
    assert_eq!(
        code(&refused.json().await.unwrap()),
        "LEASE_CONTEXT_INVALID"
    );

    // Two owners take the two accounts; a third waits for capacity.
    let first = lifecycle(Some(managed), Some(owner('a')), acquire.clone())
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let first: serde_json::Value = first.json().await.unwrap();
    assert_eq!(first["state"], "ACTIVE");
    assert_eq!(first["generation"], 1);
    let again = lifecycle(Some(managed), Some(owner('a')), acquire.clone())
        .await
        .unwrap();
    assert_eq!(
        again.json::<serde_json::Value>().await.unwrap()["generation"],
        1
    );
    let second = lifecycle(Some(managed), Some(owner('b')), acquire.clone())
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    let waiting = lifecycle(Some(managed), Some(owner('c')), acquire.clone())
        .await
        .unwrap();
    assert_eq!(waiting.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after: u64 = waiting.headers()[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=120).contains(&retry_after));
    let waiting: serde_json::Value = waiting.json().await.unwrap();
    assert_eq!(waiting["state"], "WAITING_FOR_CAPACITY");
    assert_eq!(waiting["error"]["code"], "LEASE_CAPACITY_UNAVAILABLE");
    assert_eq!(waiting["eligibleCount"], 2);
    assert_eq!(waiting["freeCount"], 0);

    // Auxiliary activity waits while a lease holds the account: the
    // connection test is deferred and model discovery answers 409.
    let tested: serde_json::Value = client
        .post(format!("{base}/api/admin/providers/lease-a/test"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"model":"model-1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tested["diagnostic"]["ok"], false, "{tested}");
    assert_eq!(tested["diagnostic"]["category"], "exclusive_lease_active");
    let discovery = client
        .post(format!("{base}/api/admin/providers/lease-a/discovery"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(discovery.status(), StatusCode::CONFLICT);
    assert_eq!(
        discovery.json::<serde_json::Value>().await.unwrap()["error"]["message"],
        "Model discovery deferred for managed connection"
    );

    // Another key finds every account leased.
    let busy = chat_model(&client, &base, plain, "lease-api/model-1").await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        requests_a.load(Ordering::SeqCst) + requests_b.load(Ordering::SeqCst),
        0
    );

    // Managed chat requests present the lease.
    let managed_chat = |owner: Option<String>, generation: Option<&str>| {
        let mut request = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(managed)
            .header(header::CONTENT_TYPE.as_str(), "application/json")
            .body(serde_json::json!({"model":"lease-api/model-1","messages":[]}).to_string());
        if let Some(owner) = owner {
            request = request.header("x-omniroute-lease-owner", owner);
        }
        if let Some(generation) = generation {
            request = request.header("x-omniroute-lease-generation", generation);
        }
        request.send()
    };
    let served = managed_chat(Some(owner('a')), Some("1")).await.unwrap();
    assert_eq!(served.status(), StatusCode::OK);
    let a_served = requests_a.load(Ordering::SeqCst);
    assert_eq!(a_served + requests_b.load(Ordering::SeqCst), 1);
    let refused = managed_chat(Some(owner('a')), Some("2")).await.unwrap();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(code(&refused.json().await.unwrap()), "LEASE_FENCE_STALE");
    let refused = managed_chat(Some(owner('c')), Some("1")).await.unwrap();
    assert_eq!(code(&refused.json().await.unwrap()), "LEASE_REQUIRED");
    let refused = managed_chat(None, None).await.unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        code(&refused.json().await.unwrap()),
        "LEASE_CONTEXT_REQUIRED"
    );
    let refused = managed_chat(Some(owner('a')), Some("01")).await.unwrap();
    assert_eq!(
        code(&refused.json().await.unwrap()),
        "LEASE_CONTEXT_INVALID"
    );

    // Status, renewal and an idempotent release.
    let status = lifecycle(
        Some(managed),
        Some(owner('a')),
        serde_json::json!({"action":"status","generation":1}),
    )
    .await
    .unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    let status: serde_json::Value = status.json().await.unwrap();
    assert_eq!(status["state"], "ACTIVE");
    assert_eq!(status["connection"]["provider"], "lease-api");
    let stale = lifecycle(
        Some(managed),
        Some(owner('a')),
        serde_json::json!({"action":"status","generation":2}),
    )
    .await
    .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let renewed = lifecycle(
        Some(managed),
        Some(owner('a')),
        serde_json::json!({"action":"renew","generation":1}),
    )
    .await
    .unwrap();
    assert_eq!(renewed.status(), StatusCode::OK);
    let release = serde_json::json!({"action":"release","generation":1});
    for _ in 0..2 {
        let released = lifecycle(Some(managed), Some(owner('b')), release.clone())
            .await
            .unwrap();
        assert_eq!(released.status(), StatusCode::OK);
        assert_eq!(
            released.json::<serde_json::Value>().await.unwrap()["state"],
            "RELEASED"
        );
    }
    let stale = lifecycle(
        Some(managed),
        Some(owner('b')),
        serde_json::json!({"action":"renew","generation":1}),
    )
    .await
    .unwrap();
    assert_eq!(code(&stale.json().await.unwrap()), "LEASE_FENCE_STALE");

    // The released account serves other keys again; the owner's next lease
    // takes a new generation.
    let served = chat_model(&client, &base, plain, "lease-api/model-1").await;
    assert_eq!(served.status(), StatusCode::OK);
    if a_served == 1 {
        assert_eq!(requests_b.load(Ordering::SeqCst), 1);
    } else {
        assert_eq!(requests_a.load(Ordering::SeqCst), 1);
    }
    let next = lifecycle(Some(managed), Some(owner('b')), acquire.clone())
        .await
        .unwrap();
    assert_eq!(
        next.json::<serde_json::Value>().await.unwrap()["generation"],
        2
    );

    // A failed attempt moves the lease to the free account within its
    // generation, and the next request goes straight there.
    let released = lifecycle(
        Some(managed),
        Some(owner('b')),
        serde_json::json!({"action":"release","generation":2}),
    )
    .await
    .unwrap();
    assert_eq!(released.status(), StatusCode::OK);
    let (leased_status, leased_requests, free_requests) = if a_served == 1 {
        (&status_a, &requests_a, &requests_b)
    } else {
        (&status_b, &requests_b, &requests_a)
    };
    leased_status.store(500, Ordering::SeqCst);
    let (leased_before, free_before) = (
        leased_requests.load(Ordering::SeqCst),
        free_requests.load(Ordering::SeqCst),
    );
    let moved = managed_chat(Some(owner('a')), Some("1")).await.unwrap();
    assert_eq!(moved.status(), StatusCode::OK);
    assert_eq!(leased_requests.load(Ordering::SeqCst), leased_before + 1);
    assert_eq!(free_requests.load(Ordering::SeqCst), free_before + 1);
    let status = lifecycle(
        Some(managed),
        Some(owner('a')),
        serde_json::json!({"action":"status","generation":1}),
    )
    .await
    .unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    assert_eq!(
        status.json::<serde_json::Value>().await.unwrap()["state"],
        "ACTIVE"
    );
    let again = managed_chat(Some(owner('a')), Some("1")).await.unwrap();
    assert_eq!(again.status(), StatusCode::OK);
    assert_eq!(leased_requests.load(Ordering::SeqCst), leased_before + 1);
    assert_eq!(free_requests.load(Ordering::SeqCst), free_before + 2);

    gateway_task.abort();
    task_a.abort();
    task_b.abort();
}
