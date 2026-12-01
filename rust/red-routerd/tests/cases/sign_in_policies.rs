// Legacy `requireLogin === false`: tenant sign-in and invitation acceptance
// answer 403 `Tenant sign-in is unavailable` (after the input check, before
// the lockout), while the management API stays authenticated.
#[tokio::test]
async fn tenant_sign_in_is_unavailable_when_login_is_not_required() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("require-login.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |path: &str, body: serde_json::Value| {
        let request = client.post(format!("{base}{path}")).json(&body);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let body: serde_json::Value =
                serde_json::from_str(&response.text().await.unwrap()).unwrap_or_default();
            (status, body)
        }
    };
    let login = serde_json::json!({"email":"ana@acme.example","password":"wrong password"});
    let invite =
        serde_json::json!({"token":"rri_0123456789abcdefghij","password":"Str0ng!Passphrase"});

    // Required by default: an unknown address is the ordinary 401.
    let (status, _) = post("/api/auth/tenant/login", login.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let configured = client
        .put(format!("{base}/api/admin/global-settings/require_login"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!(false))
        .send()
        .await
        .unwrap();
    assert_eq!(configured.status(), StatusCode::OK);
    for (path, body) in [
        ("/api/auth/tenant/login", login.clone()),
        ("/api/auth/tenant/accept-invite", invite),
    ] {
        let (status, answer) = post(path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            answer,
            serde_json::json!({"error":"Tenant sign-in is unavailable"})
        );
    }
    // The input is still checked first.
    let (status, answer) = post("/api/auth/tenant/login", serde_json::json!({})).await;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error":"Invalid request"})
        )
    );
    // The management API never opens.
    assert_eq!(
        client
            .get(format!("{base}/api/admin/tenants"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let (status, _) = post("/api/auth/tenant/login", login.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let restored = client
        .put(format!("{base}/api/admin/global-settings/require_login"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!(true))
        .send()
        .await
        .unwrap();
    assert_eq!(restored.status(), StatusCode::OK);
    let (status, _) = post("/api/auth/tenant/login", login).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    gateway_task.abort();
}

// Legacy OIDC admits every identity that passes a non-empty claim policy as
// the instance admin. With `oidc_jit_admin` on, such an identity without any
// binding is bound as an `admin` of the default tenant at its first browser
// sign-in; off (the default), or with a disabled binding, it is refused.
#[tokio::test]
async fn an_oidc_identity_passing_the_claim_policy_is_bound_as_admin_just_in_time() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("oidc-jit.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (jwks_uri, _, jwks_task) = oidc_jwks().await;
    let nonce = Arc::new(tokio::sync::RwLock::new(String::new()));
    let (issuer_server, issuer_task) = oidc_token_server(nonce.clone()).await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let configured = client
        .put(format!("{base}/api/admin/oidc"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "enabled":true,
            "issuer":"https://issuer.example",
            "audience":"red-router-admin",
            "jwks_uri":jwks_uri,
            "required_claims":{"org_role":["operator"]},
            "allowed_subjects":[],
            "browser":{
                "public_origin":base.clone(),
                "client_id":"red-router-dashboard",
                "client_secret":"browser-secret",
                "authorization_endpoint":format!("{issuer_server}/authorize"),
                "token_endpoint":format!("{issuer_server}/token"),
                "scopes":["openid","profile","email"]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(configured.status(), StatusCode::OK);

    let sign_in = || {
        let client = client.clone();
        let base = base.clone();
        let nonce = nonce.clone();
        async move {
            let login = client
                .get(format!("{base}/api/auth/oidc/login"))
                .send()
                .await
                .unwrap();
            assert_eq!(login.status(), StatusCode::TEMPORARY_REDIRECT);
            let flow_cookie = response_cookie(&login, "redrouter_oidc_flow").unwrap();
            let authorization =
                Url::parse(login.headers()[header::LOCATION].to_str().unwrap()).unwrap();
            let parameters: std::collections::HashMap<_, _> =
                authorization.query_pairs().into_owned().collect();
            *nonce.write().await = parameters.get("nonce").unwrap().clone();
            client
                .get(format!(
                    "{base}/api/auth/oidc/callback?code=fixture-code&state={}",
                    parameters.get("state").unwrap()
                ))
                .header(header::COOKIE, flow_cookie)
                .send()
                .await
                .unwrap()
                .status()
        }
    };

    // Off by default: no binding, no session.
    assert_ne!(sign_in().await, StatusCode::SEE_OTHER);
    assert!(database.identity_bindings().await.unwrap().is_empty());

    let enabled = client
        .put(format!("{base}/api/admin/global-settings/oidc_jit_admin"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!(true))
        .send()
        .await
        .unwrap();
    assert_eq!(enabled.status(), StatusCode::OK);
    assert_eq!(sign_in().await, StatusCode::SEE_OTHER);
    let bindings = database.identity_bindings().await.unwrap();
    assert_eq!(bindings.len(), 1);
    let binding = bindings[0].clone();
    assert!(binding.id.starts_with("oidc-jit-"));
    assert!(binding.subject.starts_with("oidc:v1:"));
    assert_eq!(
        (
            binding.tenant_id.as_str(),
            binding.role.as_str(),
            binding.enabled
        ),
        ("red", "admin", true)
    );
    // A second sign-in reuses the binding.
    assert_eq!(sign_in().await, StatusCode::SEE_OTHER);
    assert_eq!(database.identity_bindings().await.unwrap().len(), 1);

    // A disabled binding is an explicit revocation: it is never replaced.
    let disabled = client
        .put(format!("{base}/api/admin/identity-bindings/{}", binding.id))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "subject":binding.subject,
            "tenant_id":"red",
            "role":"admin",
            "enabled":false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(disabled.status(), StatusCode::OK);
    assert_ne!(sign_in().await, StatusCode::SEE_OTHER);
    let bindings = database.identity_bindings().await.unwrap();
    assert_eq!(bindings.len(), 1);
    assert!(!bindings[0].enabled);

    let audited = database.audit_events(None).await.unwrap();
    assert!(audited
        .iter()
        .any(|event| event.action == "identity_binding.create"
            && event.target == binding.id
            && event.actor == binding.subject));
    gateway_task.abort();
    issuer_task.abort();
    jwks_task.abort();
}
