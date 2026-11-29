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

// Legacy invitations: the admin mints a single-use token (an earlier one
// stops working), the user sets a policy-compliant password with it, a weak
// password leaves the token unspent, a spent, stale or unknown token is the
// legacy 400 and counts toward the client's lockout, and a disabled user
// cannot accept.
#[tokio::test]
async fn an_invited_tenant_user_sets_a_password_once() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("tenant-invites.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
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
    let created: serde_json::Value = client
        .post(format!("{base}/api/tenants/acme/users"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"email":"ana@acme.example"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let user_id = created["user"]["id"].as_str().unwrap().to_owned();
    let invite = || {
        let request = client
            .post(format!("{base}/api/tenants/acme/users/{user_id}/invite"))
            .bearer_auth(ADMIN_KEY);
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
            response.json::<serde_json::Value>().await.unwrap()
        }
    };
    let accept = |body: serde_json::Value| {
        let request = client
            .post(format!("{base}/api/auth/tenant/accept-invite"))
            .json(&body);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            (status, response.json::<serde_json::Value>().await.unwrap())
        }
    };
    let first = invite().await;
    let first_token = first["token"].as_str().unwrap().to_owned();
    assert!(first_token.starts_with("rri_"));
    assert!(first["expiresAt"].as_str().unwrap().ends_with('Z'));
    // A new invitation retires the first.
    let second = invite().await;
    let token = second["token"].as_str().unwrap().to_owned();
    let invalid = serde_json::json!({"error":"This invitation is invalid or has expired."});
    assert_eq!(
        accept(serde_json::json!({"token":first_token,"password":"correct horse battery staple"}))
            .await,
        (StatusCode::BAD_REQUEST, invalid.clone())
    );
    // A weak password is refused before the token is spent.
    assert_eq!(
        accept(serde_json::json!({"token":token,"password":"Welcome2026!!"})).await,
        (
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error":"That password is too common. Choose a less guessable one."})
        )
    );
    assert_eq!(
        accept(serde_json::json!({"token":"short","password":"x"})).await,
        (
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error":"Invalid request"})
        )
    );
    assert_eq!(
        accept(serde_json::json!({"token":token,"password":"correct horse battery staple"})).await,
        (StatusCode::OK, serde_json::json!({"success":true}))
    );
    // The token works once.
    assert_eq!(
        accept(serde_json::json!({"token":token,"password":"another long passphrase"})).await,
        (StatusCode::BAD_REQUEST, invalid.clone())
    );
    let users: serde_json::Value = client
        .get(format!("{base}/api/tenants/acme/users"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(users["users"][0]["hasPassword"], true);
    // A disabled user cannot accept a fresh invitation.
    assert_eq!(
        client
            .patch(format!("{base}/api/tenants/acme/users/{user_id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"disabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let third = invite().await;
    assert_eq!(
        accept(
            serde_json::json!({"token":third["token"],"password":"correct horse battery staple"})
        )
        .await,
        (StatusCode::BAD_REQUEST, invalid.clone())
    );
    // Five bad tokens from one client lock it out with Retry-After.
    for _ in 0..2 {
        assert_eq!(
            accept(serde_json::json!({"token":"rri_unknown-token-value-0000","password":"correct horse battery staple"})).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let locked = client
        .post(format!("{base}/api/auth/tenant/accept-invite"))
        .json(&serde_json::json!({"token":"rri_unknown-token-value-0000","password":"correct horse battery staple"}))
        .send()
        .await
        .unwrap();
    assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(locked.headers()[header::RETRY_AFTER], "900");
    assert!(database
        .audit_events(None)
        .await
        .unwrap()
        .iter()
        .any(|event| event.action == "tenant.invite.accepted"
            && event.actor == "tenant:acme/ana@acme.example"));

    gateway_task.abort();
}

// Legacy tenant sign-in: the password earns a sealed `rr_tenant` session the
// portal reads (with the user's e-mail and role), never the management API;
// one answer for every failure; a role change, a disable or "sign out
// everywhere" ends the session at once; sign-out drops the cookie.
#[tokio::test]
async fn a_tenant_user_signs_in_to_the_portal_with_a_password() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("tenant-login.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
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
    let mut ids = Vec::new();
    for (email, role) in [
        ("ana@acme.example", "admin"),
        ("bruno@acme.example", "user"),
    ] {
        let created: serde_json::Value = client
            .post(format!("{base}/api/tenants/acme/users"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"email":email,"role":role}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = created["user"]["id"].as_str().unwrap().to_owned();
        let invite: serde_json::Value = client
            .post(format!("{base}/api/tenants/acme/users/{id}/invite"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            client
                .post(format!("{base}/api/auth/tenant/accept-invite"))
                .json(&serde_json::json!({"token":invite["token"],"password":"correct horse battery staple"}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        ids.push(id);
    }
    let login = |email: &'static str, password: &'static str| {
        let request = client
            .post(format!("{base}/api/auth/tenant/login"))
            .json(&serde_json::json!({"email":email,"password":password}));
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let cookie = response
                .headers()
                .get(header::SET_COOKIE)
                .map(|value| value.to_str().unwrap().to_owned());
            (
                status,
                cookie,
                response.json::<serde_json::Value>().await.unwrap(),
            )
        }
    };
    let portal = |path: &'static str, cookie: String| {
        let request = client
            .get(format!("{base}{path}"))
            .header(header::COOKIE, cookie);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            (
                status,
                response
                    .json::<serde_json::Value>()
                    .await
                    .unwrap_or_default(),
            )
        }
    };
    let invalid = serde_json::json!({"error":"Invalid email or password"});
    for (email, password) in [
        ("ana@acme.example", "wrong password entirely"),
        ("nobody@acme.example", "correct horse battery staple"),
    ] {
        let (status, cookie, body) = login(email, password).await;
        assert_eq!(
            (status, cookie, body),
            (StatusCode::UNAUTHORIZED, None, invalid.clone())
        );
    }
    let (status, cookie, body) = login("  ANA@acme.example ", "correct horse battery staple").await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, serde_json::json!({"success":true}))
    );
    let set_cookie = cookie.unwrap();
    assert!(set_cookie.starts_with("rr_tenant="), "{set_cookie}");
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax"));
    assert!(set_cookie.contains("Max-Age=43200"));
    let session = set_cookie.split(';').next().unwrap().to_owned();

    let (status, me) = portal("/api/tenant/me", session.clone()).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["user"]["email"], "ana@acme.example");
    assert_eq!(me["user"]["role"], "admin");
    assert_eq!(me["user"]["id"], ids[0].as_str());
    assert_eq!(me["tenant"]["id"], "acme");
    let (status, users) = portal("/api/tenant/users", session.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        users["users"][0]["lastLoginAt"]
            .as_str()
            .map(|at| at.ends_with('Z')),
        Some(true)
    );
    // The session is not a management credential.
    let (status, _) = portal("/api/admin/tenants", session.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A user reads the portal but not its admin routes.
    let (_, user_cookie, _) = login("bruno@acme.example", "correct horse battery staple").await;
    let user_session = user_cookie.unwrap().split(';').next().unwrap().to_owned();
    assert_eq!(
        portal("/api/tenant/me", user_session.clone()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        portal("/api/tenant/users", user_session.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    // Promoting the user ends that session.
    assert_eq!(
        client
            .patch(format!("{base}/api/tenants/acme/users/{}", ids[1]))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"role":"admin"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        portal("/api/tenant/me", user_session).await.0,
        StatusCode::UNAUTHORIZED
    );
    // Signing out everywhere ends the admin's session too.
    assert_eq!(
        client
            .delete(format!("{base}/api/tenants/acme/users/{}/sessions", ids[0]))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        portal("/api/tenant/me", session).await.0,
        StatusCode::UNAUTHORIZED
    );
    // A tampered cookie opens nothing.
    assert_eq!(
        portal("/api/tenant/me", "rr_tenant=not-a-session".to_owned())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let logout = client
        .post(format!("{base}/api/auth/tenant/logout"))
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::OK);
    let cleared = logout.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        cleared.starts_with("rr_tenant=;") && cleared.contains("Max-Age=0"),
        "{cleared}"
    );
    assert!(database
        .audit_events(None)
        .await
        .unwrap()
        .iter()
        .any(|event| event.action == "tenant.login.success"
            && event.actor == "tenant:acme/ana@acme.example"));

    gateway_task.abort();
}

// An imported legacy bcrypt hash still signs the user in, and that sign-in
// replaces it with scrypt without ending the new session.
#[tokio::test]
async fn an_imported_bcrypt_password_signs_in_and_is_rehashed() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("tenant-bcrypt.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    sqlx::query("INSERT INTO redrouter_tenant_users (id, tenant_id, email, display_name, role, password_hash, disabled, session_version, last_login_at, created_at, updated_at) VALUES ('legacy-user', 'red', 'ana@red.example', NULL, 'user', ?, 0, 2, NULL, '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z')")
        .bind(bcrypt::hash("correct horse battery staple", 4).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let login = |password: &'static str| {
        let request = client
            .post(format!("{base}/api/auth/tenant/login"))
            .json(&serde_json::json!({"email":"ana@red.example","password":password}));
        async move {
            let response = request.send().await.unwrap();
            let cookie = response.headers().get(header::SET_COOKIE).map(|value| {
                value
                    .to_str()
                    .unwrap()
                    .split(';')
                    .next()
                    .unwrap()
                    .to_owned()
            });
            (response.status(), cookie)
        }
    };
    assert_eq!(
        login("not the password at all").await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, cookie) = login("correct horse battery staple").await;
    assert_eq!(status, StatusCode::OK);
    let hash: String = sqlx::query_scalar(
        "SELECT password_hash FROM redrouter_tenant_users WHERE id = 'legacy-user'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(hash.starts_with("$scrypt$"), "{hash}");
    // The rehash keeps the session that sign-in issued.
    assert_eq!(
        client
            .get(format!("{base}/api/tenant/me"))
            .header(header::COOKIE, cookie.unwrap())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        login("correct horse battery staple").await.0,
        StatusCode::OK
    );

    gateway_task.abort();
}
