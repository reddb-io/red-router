// The cutover stages legacy combos in `redrouter_legacy_combos`; an operator
// adopts each one, after its accounts, as the native priority combo named
// like it. A pool step becomes a provider-pool target, a pinned step names
// the adopted account, a combo reference names the adopted combo, and a
// combo whose legacy behavior has no native equivalent is refused with the
// reason.
#[tokio::test]
async fn staged_legacy_combos_adopt_as_native_priority_combos() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("legacy-combos.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (failing_url, failing_task) = failing_provider("adopt-first-secret").await;
    let (serving_url, serving_task) = provider("adopt-second-secret", "adopt-second").await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let list = || {
        client
            .get(format!("{base}/api/admin/legacy-combos"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let adopt = |id: &str, body: serde_json::Value| {
        client
            .post(format!("{base}/api/admin/legacy-combos/{id}/adopt"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };

    // Nothing is staged before a cutover.
    let response = list().await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap()["code"],
        "legacy_unavailable"
    );

    for (id, upstream_url, api_key, priority) in [
        ("adopt-second", serving_url, "adopt-second-secret", 2),
        ("adopt-first", failing_url, "adopt-first-secret", 1),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":"openai-compatible",
                    "upstream_url":upstream_url,
                    "api_key":api_key,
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
            .put(format!("{base}/api/admin/client-keys/adopt-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Adopt", "api_key":RUST_CLIENT_KEY, "enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // The archive the cutover writes: the legacy `combos` rows verbatim.
    let db = sqlx::SqlitePool::connect(&url).await.unwrap();
    sqlx::raw_sql("CREATE TABLE redrouter_legacy_combos (__legacy_rowid INTEGER,id TEXT,name TEXT,data TEXT,sort_order INTEGER,created_at TEXT,updated_at TEXT,context_cache_protection INTEGER)")
        .execute(&db)
        .await
        .unwrap();
    for (id, name, sort_order, data) in [
        (
            "legacy-base-id",
            "legacy-base",
            1,
            serde_json::json!({
                "id":"legacy-base-id","name":"legacy-base","strategy":"priority","version":2,
                "models":[{"kind":"model","providerId":"openai-compatible","model":"pool-model","connectionId":"adopt-second"}],
                "config":{"maxRetries":1}
            }),
        ),
        (
            "legacy-fast-id",
            "legacy-fast",
            2,
            serde_json::json!({
                "id":"legacy-fast-id","name":"legacy-fast",
                "models":["openai-compatible/pool-model",{"kind":"combo-ref","comboName":"legacy-base"}],
                "isHidden":false,"sortOrder":2
            }),
        ),
        (
            "legacy-rr-id",
            "legacy-rr",
            3,
            serde_json::json!({
                "id":"legacy-rr-id","name":"legacy-rr","strategy":"round-robin",
                "models":["openai-compatible/pool-model"]
            }),
        ),
    ] {
        sqlx::query("INSERT INTO redrouter_legacy_combos VALUES (?,?,?,?,?,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z',0)")
            .bind(sort_order)
            .bind(id)
            .bind(name)
            .bind(data.to_string())
            .bind(sort_order)
            .execute(&db)
            .await
            .unwrap();
    }
    db.close().await;

    // The listing shows each staged combo and why one cannot adopt.
    assert_eq!(
        client
            .get(format!("{base}/api/admin/legacy-combos"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = list().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let staged = response.json::<serde_json::Value>().await.unwrap();
    let combos = staged["combos"].as_array().unwrap();
    assert_eq!(combos.len(), 3);
    assert_eq!(combos[0]["name"], "legacy-base");
    assert_eq!(combos[0]["adopted"], false);
    assert_eq!(combos[0]["steps"], 1);
    assert!(combos[0].get("refusal").is_none());
    assert_eq!(combos[1]["name"], "legacy-fast");
    assert_eq!(combos[1]["strategy"], "priority");
    assert_eq!(combos[1]["steps"], 2);
    assert_eq!(combos[2]["name"], "legacy-rr");
    assert_eq!(
        combos[2]["refusal"],
        serde_json::json!({"reason":"legacy combo strategy requires migration","field":"strategy"})
    );

    // A refused combo answers with its reason; an unknown id is not found.
    let response = adopt("legacy-rr-id", serde_json::json!({})).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap()["refusal"]["field"],
        "strategy"
    );
    assert_eq!(
        adopt("missing-id", serde_json::json!({}))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    // A combo reference needs the referenced combo adopted first.
    let response = adopt("legacy-fast-id", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap()["refusal"]["reason"],
        "nested combo not found"
    );

    let response = adopt("legacy-base-id", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let adopted = response.json::<serde_json::Value>().await.unwrap();
    assert_eq!(adopted["combo"]["id"], "legacy-base");
    assert_eq!(adopted["combo"]["strategy"], "priority");
    assert_eq!(adopted["combo"]["fallback"], true);
    assert_eq!(adopted["combo"]["enabled"], true);
    assert_eq!(
        adopted["combo"]["targets"][0]["provider_id"],
        "adopt-second"
    );
    assert_eq!(adopted["combo"]["targets"][0]["model"], "pool-model");
    let response = adopt("legacy-fast-id", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let adopted = response.json::<serde_json::Value>().await.unwrap();
    assert_eq!(adopted["combo"]["targets"][0]["kind"], "provider-pool");
    assert_eq!(
        adopted["combo"]["targets"][0]["provider_id"],
        "openai-compatible"
    );
    assert_eq!(adopted["combo"]["targets"][1]["kind"], "combo-ref");
    assert_eq!(adopted["combo"]["targets"][1]["combo_id"], "legacy-base");
    // Adopting twice would overwrite the native combo.
    assert_eq!(
        adopt("legacy-fast-id", serde_json::json!({}))
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let staged = list()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(staged["combos"][0]["adopted"], true);
    assert_eq!(staged["combos"][1]["adopted"], true);
    assert_eq!(staged["combos"][2]["adopted"], false);

    // The pool's priority-1 account fails; its next account serves, as the
    // legacy combo tried every account of a step before the next step.
    let response = chat_model(&client, &base, RUST_CLIENT_KEY, "legacy-fast").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "adopt-second");
    let response = chat_model(&client, &base, RUST_CLIENT_KEY, "legacy-base").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "adopt-second");

    gateway_task.abort();
    failing_task.abort();
    serving_task.abort();
}
