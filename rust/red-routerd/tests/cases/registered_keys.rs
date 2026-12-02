// Legacy registered key provisioning (`/v1/registered-keys`,
// `/v1/quotas/check`, `/v1/providers/{provider}/limits` and
// `/v1/accounts/{id}/limits`): an `ork_` key is shown once and listed by
// prefix; issuing honors the provider's and the account's hourly, daily and
// active key limits; an idempotency key issues once; a revoked key stays
// listed. The admin and default-tenant client keys are accepted, a tenant
// key and an anonymous request are not.
#[tokio::test]
async fn registered_keys_are_issued_within_their_limits() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("registered-keys.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/tenants/acme"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"slug":"acme","name":"Acme"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let mut secrets = Vec::new();
    for body in [
        serde_json::json!({"label":"Red chat","scopes":["inference:chat"]}),
        serde_json::json!({"label":"Acme chat","tenant_id":"acme","scopes":["inference:chat"]}),
    ] {
        let response = client
            .post(format!("{base}/api/admin/client-keys"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let created: serde_json::Value = response.json().await.unwrap();
        secrets.push(created["key"].as_str().unwrap().to_owned());
    }
    let (red_key, acme_key) = (secrets[0].clone(), secrets[1].clone());
    let send = |method: reqwest::Method,
                path: &str,
                bearer: Option<&str>,
                body: Option<serde_json::Value>| {
        let mut request = client.request(method, format!("{base}{path}"));
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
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

    // Authentication: anonymous and tenant keys are refused.
    for bearer in [None, Some(acme_key.as_str()), Some("not-a-key")] {
        let (status, body) = send(reqwest::Method::GET, "/v1/registered-keys", bearer, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            body,
            serde_json::json!({"error":{"message":"Authentication required"}})
        );
    }
    let (status, listed) = send(
        reqwest::Method::GET,
        "/api/v1/registered-keys",
        Some(red_key.as_str()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed, serde_json::json!({"keys": [], "total": 0}));

    // Validation and unreadable bodies.
    let (status, body) = send(
        reqwest::Method::POST,
        "/v1/registered-keys",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"name": "", "dailyBudget": 1.5})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        serde_json::json!({"error": {"message": "Invalid request", "details": [
            {"field": "name", "message": "Too small: expected string to have >=1 characters"},
            {"field": "dailyBudget", "message": "Invalid input: expected int, received number"},
        ]}})
    );
    let response = client
        .post(format!("{base}/v1/registered-keys"))
        .bearer_auth(ADMIN_KEY)
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"error": "Invalid JSON body"})
    );

    // Provider limits: at most two active keys, one per hour.
    let (status, body) = send(
        reqwest::Method::GET,
        "/v1/providers/openai/limits",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        serde_json::json!({"provider": "openai", "limits": null})
    );
    let (status, body) = send(
        reqwest::Method::PUT,
        "/v1/providers/openai/limits",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"maxActiveKeys": 2, "hourlyIssueLimit": 2})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"], "openai");
    assert_eq!(body["limits"]["provider"], "openai");
    assert_eq!(body["limits"]["maxActiveKeys"], 2);
    assert_eq!(body["limits"]["hourlyIssueLimit"], 2);
    assert!(body["limits"]["dailyIssueLimit"].is_null());
    assert_eq!(body["limits"]["dailyIssued"], 0);
    let (status, body) = send(
        reqwest::Method::PUT,
        "/v1/providers/openai/limits",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"maxActiveKeys": 0})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"]["details"][0]["message"],
        "Too small: expected number to be >0"
    );

    // Issue: the secret is shown once.
    let (status, issued) = send(
        reqwest::Method::POST,
        "/v1/registered-keys",
        Some(red_key.as_str()),
        Some(serde_json::json!({
            "name": "ci", "provider": "openai", "accountId": "acct-1",
            "idempotencyKey": "idem-1", "expiresAt": "2030-01-01T00:00:00Z", "dailyBudget": 10
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issued}");
    let secret = issued["key"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("ork_"));
    assert_eq!(secret.len(), 36);
    assert_eq!(issued["keyPrefix"], secret[..12]);
    assert_eq!(issued["name"], "ci");
    assert_eq!(issued["provider"], "openai");
    assert_eq!(issued["accountId"], "acct-1");
    assert_eq!(issued["expiresAt"], "2030-01-01T00:00:00Z");
    assert_eq!(
        issued["warning"],
        "Store this key securely — it will not be shown again."
    );
    let first_id = issued["keyId"].as_str().unwrap().to_owned();

    // The same idempotency key conflicts with the existing key.
    let (status, conflict) = send(
        reqwest::Method::POST,
        "/v1/registered-keys",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"name": "again", "idempotencyKey": "idem-1"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict["errorCode"], "IDEMPOTENCY_CONFLICT");
    assert_eq!(conflict["existing"]["id"], first_id);
    assert!(conflict["existing"].get("key").is_none());

    // A second openai key fills the hourly limit.
    let (status, second) = send(
        reqwest::Method::POST,
        "/v1/registered-keys",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"name": "second", "provider": "openai"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let second_id = second["keyId"].as_str().unwrap().to_owned();
    let (status, refused) = send(
        reqwest::Method::POST,
        "/v1/registered-keys",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"name": "third", "provider": "openai"})),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        refused,
        serde_json::json!({
            "error": "Hourly issue limit (2) reached for provider 'openai'",
            "errorCode": "PROVIDER_QUOTA_EXCEEDED"
        })
    );
    let (status, checked) = send(
        reqwest::Method::GET,
        "/v1/quotas/check?provider=openai",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(checked["allowed"], false);
    assert_eq!(checked["errorCode"], "PROVIDER_QUOTA_EXCEEDED");
    assert_eq!(checked["provider"], "openai");
    assert!(checked["accountId"].is_null());
    assert!(checked["checkedAt"].as_str().unwrap().ends_with('Z'));

    // Raising the hourly limit leaves the active key limit in force.
    let (status, _) = send(
        reqwest::Method::PUT,
        "/v1/providers/openai/limits",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"maxActiveKeys": 2, "hourlyIssueLimit": 10})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, checked) = send(
        reqwest::Method::GET,
        "/v1/quotas/check?provider=openai&accountId=acct-1",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(checked["errorCode"], "MAX_ACTIVE_KEYS_EXCEEDED");
    assert_eq!(
        checked["reason"],
        "Max active keys (2) reached for provider 'openai'"
    );
    assert_eq!(checked["accountId"], "acct-1");

    // Revoking frees an active slot; a revoked key cannot be revoked again.
    let (status, revoked) = send(
        reqwest::Method::DELETE,
        &format!("/v1/registered-keys/{second_id}"),
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(revoked["success"], true);
    assert_eq!(revoked["id"], second_id);
    let (status, body) = send(
        reqwest::Method::POST,
        &format!("/v1/registered-keys/{second_id}/revoke"),
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        serde_json::json!({"error": "Key not found or already revoked"})
    );
    let (_, checked) = send(
        reqwest::Method::GET,
        "/v1/quotas/check?provider=openai",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(checked["allowed"], true);
    assert!(checked.get("errorCode").is_none());

    // Account limits: one key a day for acct-1, already issued.
    let (status, body) = send(
        reqwest::Method::PUT,
        "/v1/accounts/acct-1/limits",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"dailyIssueLimit": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["accountId"], "acct-1");
    assert_eq!(body["limits"]["accountId"], "acct-1");
    assert_eq!(body["limits"]["dailyIssued"], 1);
    let (status, refused) = send(
        reqwest::Method::POST,
        "/v1/registered-keys",
        Some(ADMIN_KEY),
        Some(serde_json::json!({"name": "fourth", "accountId": "acct-1"})),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused["errorCode"], "ACCOUNT_QUOTA_EXCEEDED");
    assert_eq!(
        refused["error"],
        "Daily issue limit (1) reached for account 'acct-1'"
    );

    // Listing: newest first, never the secret or its hash; filters apply.
    let (_, listed) = send(
        reqwest::Method::GET,
        "/v1/registered-keys",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(listed["total"], 2);
    let keys = listed["keys"].as_array().unwrap();
    assert!(keys.iter().all(|key| key.get("key").is_none()
        && key.get("keyHash").is_none()
        && key["keyPrefix"].as_str().unwrap().starts_with("ork_")));
    let (_, filtered) = send(
        reqwest::Method::GET,
        "/v1/registered-keys?accountId=acct-1",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["keys"][0]["id"], first_id);
    assert_eq!(filtered["keys"][0]["isActive"], true);
    assert_eq!(filtered["keys"][0]["dailyBudget"], 10);
    assert_eq!(filtered["keys"][0]["dailyUsed"], 0);
    let (status, found) = send(
        reqwest::Method::GET,
        &format!("/v1/registered-keys/{second_id}"),
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found["key"]["isActive"], false);
    assert!(found["key"]["revokedAt"].as_str().is_some());
    let (status, body) = send(
        reqwest::Method::GET,
        "/v1/registered-keys/missing",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, serde_json::json!({"error": "Key not found"}));
    gateway_task.abort();
}
