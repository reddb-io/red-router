// Legacy `/api/tenants/{id}/users`: the instance admin adds, changes and
// removes the users of a tenant; e-mail addresses are normalized and unique
// across tenants, a user belongs to one tenant, a role or status change ends
// the user's sessions, the users go with a deleted tenant, and every write
// is audited.
#[tokio::test]
async fn the_admin_manages_the_users_of_a_tenant() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("tenant-users.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, name) in [("acme", "Acme"), ("beta", "Beta")] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/tenants/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({"slug":id,"name":name}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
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

    let (status, created) = send(
        reqwest::Method::POST,
        "/api/tenants/acme/users",
        Some(
            serde_json::json!({"email":"  Ana@Acme.Example ","displayName":" Ana ","role":"admin"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let ana = created["user"].clone();
    assert_eq!(ana["email"], "ana@acme.example");
    assert_eq!(ana["displayName"], "Ana");
    assert_eq!(ana["role"], "admin");
    assert_eq!(ana["tenantId"], "acme");
    assert_eq!(ana["hasPassword"], false);
    assert_eq!(ana["disabled"], false);
    assert!(ana["lastLoginAt"].is_null());
    assert!(ana["createdAt"].as_str().unwrap().ends_with('Z'));
    let ana_id = ana["id"].as_str().unwrap().to_owned();
    let (status, bruno) = send(
        reqwest::Method::POST,
        "/api/tenants/acme/users",
        Some(serde_json::json!({"email":"bruno@acme.example"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(bruno["user"]["role"], "user");
    let bruno_id = bruno["user"]["id"].as_str().unwrap().to_owned();

    // The address is unique across tenants; the legacy checks answer 400.
    let (status, body) = send(
        reqwest::Method::POST,
        "/api/tenants/beta/users",
        Some(serde_json::json!({"email":"ANA@acme.example"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    for (body, message) in [
        (
            serde_json::json!({"email":"not-an-address"}),
            "A valid e-mail address is required.",
        ),
        (
            serde_json::json!({"email":"c@acme.example","role":"owner"}),
            "Role must be 'admin' or 'user'.",
        ),
    ] {
        let (status, answer) =
            send(reqwest::Method::POST, "/api/tenants/acme/users", Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(answer["error"]["message"], message);
    }
    let (status, _) = send(
        reqwest::Method::POST,
        "/api/tenants/missing/users",
        Some(serde_json::json!({"email":"c@acme.example"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Admins first, then by e-mail; another tenant sees none of them.
    let (status, list) = send(reqwest::Method::GET, "/api/tenants/acme/users", None).await;
    assert_eq!(status, StatusCode::OK);
    let emails: Vec<&str> = list["users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| user["email"].as_str().unwrap())
        .collect();
    assert_eq!(emails, ["ana@acme.example", "bruno@acme.example"]);
    let (_, beta) = send(reqwest::Method::GET, "/api/tenants/beta/users", None).await;
    assert_eq!(beta["users"], serde_json::json!([]));

    // A user is changed and removed only through its own tenant.
    let (status, _) = send(
        reqwest::Method::PATCH,
        &format!("/api/tenants/beta/users/{bruno_id}"),
        Some(serde_json::json!({"disabled":true})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = send(
        reqwest::Method::PATCH,
        &format!("/api/tenants/acme/users/{bruno_id}"),
        Some(serde_json::json!({"unknown":1})),
    )
    .await;
    assert_eq!(
        (status, body["error"]["message"].clone()),
        (StatusCode::BAD_REQUEST, "Nothing to update".into())
    );
    let (status, updated) = send(
        reqwest::Method::PATCH,
        &format!("/api/tenants/acme/users/{bruno_id}"),
        Some(serde_json::json!({"role":"admin","disabled":true,"displayName":"Bruno"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["user"]["role"], "admin");
    assert_eq!(updated["user"]["disabled"], true);
    assert_eq!(updated["user"]["displayName"], "Bruno");
    let (status, revoked) = send(
        reqwest::Method::DELETE,
        &format!("/api/tenants/acme/users/{ana_id}/sessions"),
        None,
    )
    .await;
    assert_eq!(
        (status, revoked),
        (StatusCode::OK, serde_json::json!({"success":true}))
    );
    let (status, _) = send(
        reqwest::Method::DELETE,
        &format!("/api/tenants/beta/users/{ana_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, deleted) = send(
        reqwest::Method::DELETE,
        &format!("/api/tenants/acme/users/{bruno_id}"),
        None,
    )
    .await;
    assert_eq!(
        (status, deleted),
        (StatusCode::OK, serde_json::json!({"success":true}))
    );

    // Without the admin credential nothing is listed.
    assert_eq!(
        client
            .get(format!("{base}/api/tenants/acme/users"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // The users go with a deleted tenant, so the address is free again.
    assert_eq!(
        client
            .delete(format!("{base}/api/admin/tenants/acme"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let (status, _) = send(
        reqwest::Method::POST,
        "/api/tenants/beta/users",
        Some(serde_json::json!({"email":"ana@acme.example"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let events = database.audit_events(None).await.unwrap();
    let actions: Vec<&str> = events
        .iter()
        .filter(|event| event.resource_type == "tenant_user")
        .map(|event| event.action.as_str())
        .collect();
    for action in [
        "tenant.user.created",
        "tenant.user.updated",
        "tenant.user.sessions_revoked",
        "tenant.user.deleted",
    ] {
        assert!(actions.contains(&action), "{action} in {actions:?}");
    }

    gateway_task.abort();
}
