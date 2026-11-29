// Legacy `/api/tenant/me` and `/api/tenant/users` for OIDC members: a `user`
// binding is a read-only member with no management authority, a tenant
// admin lists the members of its own tenant only, and no management
// credential opens the portal.
#[tokio::test]
async fn tenant_members_see_their_own_tenant_through_the_portal() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("tenant-portal.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (jwks_uri, _jwks_requests, jwks_task) = oidc_jwks().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin_put = |path: String, body: serde_json::Value| {
        let client = client.clone();
        let base = base.clone();
        async move {
            client
                .put(format!("{base}{path}"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    assert_eq!(
        admin_put(
            "/api/admin/oidc".to_owned(),
            serde_json::json!({
                "enabled":true,
                "issuer":"https://issuer.example",
                "audience":"red-router-admin",
                "jwks_uri":jwks_uri,
                "required_claims":{"org_role":["operator"]},
                "allowed_subjects":[
                    "member@acme.example",
                    "manager@acme.example",
                    "beta@example.com",
                    "outsider@example.com"
                ]
            }),
        )
        .await,
        StatusCode::OK
    );
    for (id, name) in [("acme", "Acme"), ("beta", "Beta")] {
        assert_eq!(
            admin_put(
                format!("/api/admin/tenants/{id}"),
                serde_json::json!({"slug":id,"name":name}),
            )
            .await,
            StatusCode::OK
        );
    }
    for (id, subject, tenant_id, role, enabled) in [
        (
            "acme-member",
            "oidc:member@acme.example",
            "acme",
            "user",
            true,
        ),
        (
            "acme-manager",
            "oidc:manager@acme.example",
            "acme",
            "tenant-admin",
            true,
        ),
        (
            "acme-former",
            "oidc:former@acme.example",
            "acme",
            "user",
            false,
        ),
        (
            "acme-viewer",
            "oidc:viewer@example.com",
            "acme",
            "user",
            true,
        ),
        (
            "beta-manager",
            "oidc:beta@example.com",
            "beta",
            "tenant-admin",
            true,
        ),
    ] {
        assert_eq!(
            admin_put(
                format!("/api/admin/identity-bindings/{id}"),
                serde_json::json!({
                    "subject":subject,
                    "tenant_id":tenant_id,
                    "role":role,
                    "enabled":enabled
                }),
            )
            .await,
            StatusCode::OK,
            "{id}"
        );
    }
    let token = |subject: &str, email: &str| {
        oidc_token_for("ec01", "red-router-admin", "operator", subject, email)
    };
    let member = token("member-1", "member@acme.example");
    let manager = token("manager-1", "manager@acme.example");
    let beta = token("beta-1", "beta@example.com");
    let outsider = token("outsider-1", "outsider@example.com");
    let get = |path: &str, bearer: &str| {
        let request = client.get(format!("{base}{path}")).bearer_auth(bearer);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            (status, body)
        }
    };

    // A read-only member has no management authority.
    for path in [
        "/api/admin/providers",
        "/api/admin/client-keys",
        "/api/admin/identity-bindings",
    ] {
        assert_eq!(
            get(path, &member).await.0,
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    let (status, me) = get("/api/tenant/me", &member).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        me,
        serde_json::json!({
            "user":{"id":"oidc:member@acme.example","email":null,"role":"user","bindingRole":"user"},
            "tenant":{"id":"acme","slug":"acme","name":"Acme"},
            "capabilities":[{
                "method":"GET",
                "path":"/api/tenant/me",
                "description":"Who am I, my tenant, and what I may call"
            }]
        })
    );
    let (status, denied) = get("/api/tenant/users", &member).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(denied["error"]["code"], "TENANT_ROLE_INSUFFICIENT");

    // A tenant admin lists its own tenant's members, admins first,
    // disabled bindings included, and nothing of the other tenant.
    let (status, me) = get("/api/tenant/me", &manager).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["user"]["role"], "admin");
    assert_eq!(me["capabilities"].as_array().unwrap().len(), 3);
    let (status, users) = get("/api/tenant/users", &manager).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<(&str, &str, bool)> = users["users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| {
            (
                user["id"].as_str().unwrap(),
                user["role"].as_str().unwrap(),
                user["disabled"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("acme-manager", "admin", false),
            ("acme-former", "user", true),
            ("acme-member", "user", false),
            ("acme-viewer", "user", false),
        ]
    );

    // A tenant admin sees its tenant's keys, never their secret, with the
    // last request of each.
    let issue = |body: serde_json::Value| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let response = client
                .post(format!("{base}/api/admin/client-keys"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
            let body: serde_json::Value = response.json().await.unwrap();
            (
                body["client_key"]["id"].as_str().unwrap().to_owned(),
                body["key"].as_str().unwrap().to_owned(),
            )
        }
    };
    let (acme_key, acme_secret) = issue(serde_json::json!({
        "label":"Acme app",
        "scopes":["inference:chat"],
        "tenant_id":"acme",
        "expires_at_unix":4_102_444_800_u64
    }))
    .await;
    issue(serde_json::json!({"label":"Beta app","tenant_id":"beta","scopes":["inference:chat"]}))
        .await;
    sqlx::query("INSERT INTO redrouter_request_log (id, created_at_unix_ms, request_id, attempt, tenant_id, key_id, protocol, requested_model, model, provider, provider_id, status, error, duration_ms, stream, usage_event_id) VALUES ('log-1', 1767323045678, 'request-1', 1, 'acme', $1, 'openai', 'gpt', 'gpt', 'openai', 'openai', 200, '', 10, 0, '')")
        .bind(&acme_key)
        .execute(&sqlx::SqlitePool::connect(&url).await.unwrap())
        .await
        .unwrap();
    let (status, keys) = get("/api/tenant/keys", &manager).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        keys,
        serde_json::json!({"keys":[{
            "id":acme_key,
            "name":"Acme app",
            "prefix":null,
            "isActive":true,
            "createdAt":null,
            "expiresAt":"2100-01-01T00:00:00.000Z",
            "lastUsedAt":"2026-01-02T03:04:05.678Z"
        }]})
    );
    assert!(!keys.to_string().contains(&acme_secret));
    assert_eq!(
        get("/api/tenant/keys", &member).await.0,
        StatusCode::FORBIDDEN
    );

    // A subject holds one binding, so a member belongs to one tenant.
    assert_eq!(
        admin_put(
            "/api/admin/identity-bindings/member-in-beta".to_owned(),
            serde_json::json!({
                "subject":"oidc:member@acme.example",
                "tenant_id":"beta",
                "role":"user"
            }),
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    let (status, me) = get("/api/tenant/me", &beta).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["user"]["role"], "admin");
    assert_eq!(me["tenant"]["id"], "beta");
    let (status, users) = get("/api/tenant/users", &beta).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(users["users"].as_array().unwrap().len(), 1);
    assert_eq!(users["users"][0]["id"], "beta-manager");

    // A disabled tenant signs its members out.
    assert_eq!(
        admin_put(
            "/api/admin/tenants/beta".to_owned(),
            serde_json::json!({"slug":"beta","name":"Beta","enabled":false}),
        )
        .await,
        StatusCode::OK
    );

    // No membership, or a management credential, is signed out.
    for bearer in [beta.as_str(), outsider.as_str(), ADMIN_KEY] {
        let (status, body) = get("/api/tenant/me", bearer).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "TENANT_AUTH_REQUIRED");
    }

    gateway_task.abort();
    jwks_task.abort();
}
