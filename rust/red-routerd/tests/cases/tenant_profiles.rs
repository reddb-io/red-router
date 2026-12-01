// Legacy `/api/tenants/{id}/profile` and `/api/access/users`: a tenant's
// contacts, description, metadata and owner; the owner must be an enabled
// admin of the tenant and cannot be demoted, disabled or removed until
// ownership moves; the profile goes with a deleted tenant.
#[tokio::test]
async fn a_tenant_owner_is_protected_until_ownership_moves() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("tenant-profiles.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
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
    for (id, name) in [("acme", "Acme"), ("beta", "Beta")] {
        let (status, _) = send(
            reqwest::Method::PUT,
            &format!("/api/admin/tenants/{id}"),
            Some(serde_json::json!({"slug":id,"name":name})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let mut ids = Vec::new();
    for (tenant, email, role) in [
        ("acme", "ana@acme.example", "admin"),
        ("acme", "bruno@acme.example", "user"),
        ("beta", "carla@beta.example", "admin"),
    ] {
        let (status, created) = send(
            reqwest::Method::POST,
            &format!("/api/tenants/{tenant}/users"),
            Some(serde_json::json!({"email":email,"role":role})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        ids.push(created["user"]["id"].as_str().unwrap().to_owned());
    }
    let (ana, bruno, carla) = (ids[0].clone(), ids[1].clone(), ids[2].clone());

    // An unsaved profile answers the legacy defaults.
    let (status, empty) = send(reqwest::Method::GET, "/api/tenants/acme/profile", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        empty["profile"],
        serde_json::json!({
            "ownerUserId": null,
            "ownerEmail": "",
            "technicalEmail": "",
            "billingEmail": "",
            "description": "",
            "metadata": {},
        })
    );
    let (status, _) = send(reqwest::Method::GET, "/api/tenants/missing/profile", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Only an enabled admin of the same tenant can own it.
    for owner in [&bruno, &carla, &"no-such-user".to_owned()] {
        let (status, body) = send(
            reqwest::Method::PUT,
            "/api/tenants/acme/profile",
            Some(serde_json::json!({"ownerUserId": owner})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["error"]["message"],
            "The tenant owner must be an active admin of this tenant."
        );
    }
    let (status, body) = send(
        reqwest::Method::PUT,
        "/api/tenants/acme/profile",
        Some(serde_json::json!({"billingEmail":"not-an-address"})),
    )
    .await;
    assert_eq!(
        (status, body["error"]["message"].clone()),
        (StatusCode::BAD_REQUEST, "Invalid tenant profile.".into())
    );
    let (status, saved) = send(
        reqwest::Method::PUT,
        "/api/tenants/acme/profile",
        Some(serde_json::json!({
            "ownerUserId": ana,
            "ownerEmail": " ops@acme.example ",
            "description": " Main tenant ",
            "metadata": {" region ": "eu"},
            "ignored": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["profile"]["ownerEmail"], "ops@acme.example");
    assert_eq!(saved["profile"]["description"], "Main tenant");
    assert_eq!(
        saved["profile"]["metadata"],
        serde_json::json!({"region":"eu"})
    );
    let (_, loaded) = send(reqwest::Method::GET, "/api/tenants/acme/profile", None).await;
    assert_eq!(loaded["profile"], saved["profile"]);

    // The owner cannot be demoted, disabled or removed; a name change is fine.
    for patch in [
        serde_json::json!({"role":"user"}),
        serde_json::json!({"disabled":true}),
    ] {
        let (status, body) = send(
            reqwest::Method::PATCH,
            &format!("/api/tenants/acme/users/{ana}"),
            Some(patch),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body["error"]["message"],
            "Transfer tenant ownership before disabling or demoting the owner."
        );
    }
    let (status, _) = send(
        reqwest::Method::PATCH,
        &format!("/api/tenants/acme/users/{ana}"),
        Some(serde_json::json!({"displayName":"Ana"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(
        reqwest::Method::DELETE,
        &format!("/api/tenants/acme/users/{ana}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"]["message"],
        "Transfer tenant ownership before removing the owner."
    );

    // The access list names every tenant user with its tenant and owner.
    let (status, access) = send(reqwest::Method::GET, "/api/access/users", None).await;
    assert_eq!(status, StatusCode::OK);
    let rows: Vec<(String, String, bool)> = access["users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| {
            (
                user["tenantName"].as_str().unwrap().to_owned(),
                user["email"].as_str().unwrap().to_owned(),
                user["isOwner"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("Acme".to_owned(), "ana@acme.example".to_owned(), true),
            ("Acme".to_owned(), "bruno@acme.example".to_owned(), false),
            ("Beta".to_owned(), "carla@beta.example".to_owned(), false),
        ]
    );
    let (_, filtered) = send(reqwest::Method::GET, "/api/access/users?tenant=beta", None).await;
    assert_eq!(filtered["users"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["users"][0]["tenantSlug"], "beta");
    let (status, _) = send(reqwest::Method::GET, "/api/access/users?tenant=", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        client
            .get(format!("{base}/api/access/users"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // Once ownership moves (here: cleared), the former owner is a plain admin.
    let (status, _) = send(
        reqwest::Method::PUT,
        "/api/tenants/acme/profile",
        Some(serde_json::json!({"ownerUserId": null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        reqwest::Method::PATCH,
        &format!("/api/tenants/acme/users/{ana}"),
        Some(serde_json::json!({"role":"user"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The profile goes with a deleted tenant.
    let (status, _) = send(
        reqwest::Method::PUT,
        "/api/tenants/beta/profile",
        Some(serde_json::json!({"ownerUserId": carla, "description": "Beta"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(reqwest::Method::DELETE, "/api/admin/tenants/beta", None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        reqwest::Method::PUT,
        "/api/admin/tenants/beta",
        Some(serde_json::json!({"slug":"beta","name":"Beta"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, fresh) = send(reqwest::Method::GET, "/api/tenants/beta/profile", None).await;
    assert_eq!(fresh["profile"]["ownerUserId"], serde_json::Value::Null);
    assert_eq!(fresh["profile"]["description"], "");

    let audited = database.audit_events(None).await.unwrap();
    assert!(audited
        .iter()
        .any(|event| event.action == "tenant.profile.updated" && event.target == "acme"));
    gateway_task.abort();
}
