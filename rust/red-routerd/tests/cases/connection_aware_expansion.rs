// Legacy connection-aware expansion (`combo/connectionAwareExpansion.ts`):
// with the switch on, a provider-pool target becomes one target per account
// (at most `maxPerTarget`) for every group-B strategy, ordered by the combo
// strategy; with it off, only a priority combo takes a pool.
#[tokio::test]
async fn connection_aware_expansion_turns_pool_accounts_into_combo_targets() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("expansion.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (first_url, first_hits, first_task) =
        combo_retry_provider("expand-first", 0, StatusCode::OK, "first").await;
    let (second_url, second_hits, second_task) =
        combo_retry_provider("expand-second", 0, StatusCode::OK, "second").await;
    let (down_url, down_hits, down_task) =
        combo_retry_provider("expand-down", 99, StatusCode::SERVICE_UNAVAILABLE, "never").await;
    let (spare_url, spare_hits, spare_task) =
        combo_retry_provider("expand-spare", 0, StatusCode::OK, "spare").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider, upstream_url, priority) in [
        ("expand-first", "expand-api", first_url, 1),
        ("expand-second", "expand-api", second_url, 2),
        ("expand-down", "expand-pair", down_url, 1),
        ("expand-spare", "expand-pair", spare_url, 2),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":upstream_url,
                    "api_key":id,
                    "priority":priority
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
            .put(format!("{base}/api/admin/client-keys/expand-client"))
            .bearer_auth(ADMIN_KEY)
            .json(
                &serde_json::json!({"label":"Expansion", "api_key":RUST_CLIENT_KEY, "enabled":true})
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let put_combo = |id: &str, body: serde_json::Value| {
        client
            .put(format!("{base}/api/admin/combos/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    let pool = serde_json::json!([{"kind":"provider-pool","provider_id":"expand-api","model":"m"}]);

    // Off: a round-robin combo cannot take a pool.
    assert_eq!(
        put_combo(
            "expand-rr",
            serde_json::json!({"strategy":"round-robin","fallback":true,"targets":pool})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::BAD_REQUEST
    );
    // The combo's own switch expands the pool into per-account targets that
    // the round-robin strategy rotates.
    assert_eq!(
        put_combo(
            "expand-rr",
            serde_json::json!({"strategy":"round-robin","fallback":true,"targets":pool,
                "connection_aware_expansion":{"enabled":true}})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    for _ in 0..8 {
        let response = chat_model(&client, &base, RUST_CLIENT_KEY, "expand-rr").await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert!(first_hits.load(Ordering::SeqCst) > 0);
    assert!(second_hits.load(Ordering::SeqCst) > 0);
    // Group-A strategies and bad caps are refused.
    for invalid in [
        serde_json::json!({"strategy":"headroom","targets":pool,"connection_aware_expansion":{"enabled":true}}),
        serde_json::json!({"strategy":"round-robin","targets":pool,"connection_aware_expansion":{"enabled":true,"maxPerTarget":0}}),
        serde_json::json!({"strategy":"round-robin","targets":pool,"connection_aware_expansion":{"enabled":true,"maxPerTarget":65}}),
    ] {
        assert_eq!(
            put_combo("expand-invalid", invalid).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }

    // The global switch (legacy `connectionAwareExpansion`) admits a pool
    // under any group-B strategy without a combo switch.
    assert_eq!(
        client
            .put(format!(
                "{base}/api/admin/global-settings/combo_connection_aware_expansion"
            ))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!(true))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        put_combo(
            "expand-random",
            serde_json::json!({"strategy":"random","fallback":true,"targets":pool})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );

    // The per-target cap keeps only the first accounts: with one, the failing
    // priority account is the pool's only target and nothing falls back.
    assert_eq!(
        put_combo(
            "expand-capped",
            serde_json::json!({"strategy":"priority","fallback":true,
                "targets":[{"kind":"provider-pool","provider_id":"expand-pair","model":"m"}],
                "connection_aware_expansion":{"maxPerTarget":1}})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let response = chat_model(&client, &base, RUST_CLIENT_KEY, "expand-capped").await;
    assert!(!response.status().is_success());
    assert_eq!(down_hits.load(Ordering::SeqCst), 1);
    assert_eq!(spare_hits.load(Ordering::SeqCst), 0);

    gateway_task.abort();
    first_task.abort();
    second_task.abort();
    down_task.abort();
    spare_task.abort();
}
