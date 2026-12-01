// Legacy `/api/cli/tokens`, `/api/cli/whoami` and `/api/cli/connect`: an
// `oma_live_` token authorizes the management API with its scope, checked per
// route (`read` reads, `write` changes, `admin` also reaches the admin-only
// routes); revoked, expired and unknown tokens are 401, a lower scope is 403,
// and a forged grant header authorizes nothing.
#[tokio::test]
async fn cli_access_tokens_authorize_management_routes_by_scope() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("cli-tokens.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send =
        |method: reqwest::Method, path: &str, bearer: &str, body: Option<serde_json::Value>| {
            let mut request = client
                .request(method, format!("{base}{path}"))
                .bearer_auth(bearer);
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

    // The admin mints one token per scope; the secret is shown only here.
    let mut secrets = std::collections::HashMap::new();
    for scope in ["read", "write", "admin"] {
        let (status, created) = send(
            reqwest::Method::POST,
            "/api/cli/tokens",
            ADMIN_KEY,
            Some(serde_json::json!({"name": format!(" {scope} laptop "), "scope": scope})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let secret = created["token"].as_str().unwrap().to_owned();
        assert!(secret.starts_with("oma_live_"));
        assert_eq!(secret.len(), "oma_live_".len() + 43);
        assert_eq!(created["tokenPrefix"], secret[..15]);
        assert_eq!(created["name"], format!("{scope} laptop"));
        assert_eq!(created["scope"], scope);
        assert!(created["id"].as_str().unwrap().starts_with("tok_"));
        assert!(created["expiresAt"].is_null());
        secrets.insert(scope, secret);
    }
    let (status, created) = send(
        reqwest::Method::POST,
        "/api/cli/tokens",
        ADMIN_KEY,
        Some(serde_json::json!({"name": "ci", "expiresInDays": 30})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(created["scope"], "read");
    assert!(created["expiresAt"].as_str().unwrap().ends_with('Z'));
    for body in [
        serde_json::json!({"name": "   "}),
        serde_json::json!({"name": ""}),
        serde_json::json!({"name": "x", "scope": "root"}),
        serde_json::json!({"name": "x", "expiresInDays": 0}),
        serde_json::json!({"name": "x", "expiresInDays": 1.5}),
        serde_json::json!({"scope": "read"}),
    ] {
        let (status, _) = send(
            reqwest::Method::POST,
            "/api/cli/tokens",
            ADMIN_KEY,
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let (status, listed) = send(reqwest::Method::GET, "/api/cli/tokens", ADMIN_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    let tokens = listed["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 4);
    assert!(tokens.iter().all(|token| token.get("token").is_none()
        && token.get("tokenHash").is_none()
        && token["revokedAt"].is_null()));

    let read = secrets["read"].clone();
    let write = secrets["write"].clone();
    let admin = secrets["admin"].clone();

    // read: safe methods only.
    let (status, _) = send(reqwest::Method::GET, "/api/quota/groups", &read, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(
        reqwest::Method::POST,
        "/api/quota/groups",
        &read,
        Some(serde_json::json!({"name": "Team"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "AUTH_SCOPE");
    assert_eq!(
        body["error"]["message"],
        "Access token scope 'read' is insufficient; 'write' required."
    );
    let (status, body) = send(reqwest::Method::GET, "/api/cli/tokens", &read, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"]["message"],
        "Access token scope 'read' is insufficient; 'admin' required."
    );
    let (status, whoami) = send(reqwest::Method::GET, "/api/cli/whoami", &read, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(whoami["viaAccessToken"], true);
    assert_eq!(whoami["scope"], "read");
    assert_eq!(whoami["name"], "read laptop");
    assert!(whoami["lastUsedAt"].as_str().unwrap().ends_with('Z'));
    let (_, whoami) = send(reqwest::Method::GET, "/api/cli/whoami", ADMIN_KEY, None).await;
    assert_eq!(whoami["viaAccessToken"], false);
    assert!(whoami["scope"].is_null());

    // write: mutations, but not the admin-only routes.
    let (status, body) = send(
        reqwest::Method::POST,
        "/api/quota/groups",
        &write,
        Some(serde_json::json!({"name": "Team"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for (method, path, body) in [
        (
            reqwest::Method::POST,
            "/api/admin/client-keys",
            serde_json::json!({}),
        ),
        (
            reqwest::Method::PUT,
            "/api/admin/identity-bindings/operator",
            serde_json::json!({}),
        ),
        (
            reqwest::Method::POST,
            "/api/cli/tokens",
            serde_json::json!({"name": "escalate", "scope": "admin"}),
        ),
    ] {
        let (status, answer) = send(method, path, &write, Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            answer["error"]["message"],
            "Access token scope 'write' is insufficient; 'admin' required."
        );
    }

    // admin: everything a global admin can, including minting tokens.
    let (status, _) = send(
        reqwest::Method::GET,
        "/api/admin/identity-bindings",
        &admin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, minted) = send(
        reqwest::Method::POST,
        "/api/cli/tokens",
        &admin,
        Some(serde_json::json!({"name": "minted by a token"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(minted["scope"], "read");

    // A grant header sent by a client authorizes nothing.
    let response = client
        .get(format!("{base}/api/cli/tokens"))
        .header("x-redrouter-cli-access-token", "0000:tok_forged")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // Revocation by display prefix; a second revocation is 404.
    let prefix = &read[..15];
    let (status, body) = send(
        reqwest::Method::DELETE,
        &format!("/api/cli/tokens/{prefix}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["success"], true);
    let (status, body) = send(
        reqwest::Method::DELETE,
        &format!("/api/cli/tokens/{prefix}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Token not found or already revoked");
    for bearer in [read.as_str(), "oma_live_unknown"] {
        let (status, body) = send(reqwest::Method::GET, "/api/quota/groups", bearer, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "AUTH_001");
        assert_eq!(body["error"]["message"], "Invalid or expired access token");
    }
    // The connect exchange takes the instance admin key and mints `admin`.
    let (status, body) = send(
        reqwest::Method::POST,
        "/api/cli/connect",
        "",
        Some(serde_json::json!({"password": "wrong-key"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "Invalid password");
    let (status, connected) = send(
        reqwest::Method::POST,
        "/api/cli/connect",
        "",
        Some(serde_json::json!({"password": ADMIN_KEY})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{connected}");
    assert_eq!(connected["scope"], "admin");
    assert_eq!(connected["name"], "remote-cli");
    assert!(connected.get("tokenPrefix").is_none());
    let connected = connected["token"].as_str().unwrap().to_owned();
    let (status, _) = send(reqwest::Method::GET, "/api/cli/tokens", &connected, None).await;
    assert_eq!(status, StatusCode::OK);

    for action in [
        "cli_token.create",
        "cli_token.revoke",
        "cli.connect.success",
        "cli.connect.failed",
    ] {
        let (status, audit) = send(
            reqwest::Method::GET,
            &format!("/api/admin/audit-log?action={action}"),
            ADMIN_KEY,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(audit.to_string().contains(action), "{action}");
    }
    gateway_task.abort();
}

// The cutover copies legacy token hashes as they are: an imported token keeps
// working with its secret and scope, a revoked or expired one refuses, and an
// unknown scope reads as `read`, like the legacy `normalizeScope`.
#[tokio::test]
async fn imported_legacy_cli_tokens_keep_their_secrets_and_scopes() {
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
    sqlx::raw_sql("CREATE TABLE cli_access_tokens (id TEXT PRIMARY KEY, token_hash TEXT NOT NULL UNIQUE, token_prefix TEXT NOT NULL, name TEXT NOT NULL, scope TEXT NOT NULL DEFAULT 'read', created_at TEXT NOT NULL DEFAULT (datetime('now')), last_used_at TEXT, expires_at TEXT, revoked_at TEXT)")
        .execute(&mut legacy)
        .await
        .unwrap();
    let hash = |secret: &str| hex::encode(Sha256::digest(secret.as_bytes()));
    for (id, secret, scope, expires_at, revoked_at) in [
        ("tok_write", "oma_live_legacy-write", "write", None, None),
        (
            "tok_odd",
            "oma_live_legacy-odd",
            "superuser",
            Some("not a date"),
            None,
        ),
        (
            "tok_expired",
            "oma_live_legacy-expired",
            "admin",
            Some("2020-01-01T00:00:00.000Z"),
            None,
        ),
        (
            "tok_revoked",
            "oma_live_legacy-revoked",
            "admin",
            None,
            Some("2026-01-01T00:00:00.000Z"),
        ),
    ] {
        sqlx::query("INSERT INTO cli_access_tokens VALUES (?, ?, ?, ?, ?, '2026-01-02T03:04:05.678Z', NULL, ?, ?)")
            .bind(id)
            .bind(hash(secret).to_uppercase())
            .bind(&secret[..15])
            .bind(format!("legacy {id}"))
            .bind(scope)
            .bind(expires_at)
            .bind(revoked_at)
            .execute(&mut legacy)
            .await
            .unwrap();
    }
    legacy.close().await.unwrap();
    let report = red_routerd::legacy_cli_tokens::import(&source, &destination)
        .await
        .unwrap();
    assert_eq!(
        (report.imported, report.revoked, report.normalized_scopes),
        (4, 1, 1)
    );
    // A second import into a destination with tokens is refused.
    assert_eq!(
        red_routerd::legacy_cli_tokens::import(&source, &destination)
            .await
            .unwrap_err(),
        "destination CLI access tokens are already configured"
    );

    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let status = |method: reqwest::Method, path: &'static str, bearer: &'static str| {
        let request = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(bearer)
            .json(&serde_json::json!({"name": "Team"}));
        async move { request.send().await.unwrap().status() }
    };
    assert_eq!(
        status(
            reqwest::Method::POST,
            "/api/quota/groups",
            "oma_live_legacy-write"
        )
        .await,
        StatusCode::CREATED
    );
    assert_eq!(
        status(
            reqwest::Method::GET,
            "/api/quota/groups",
            "oma_live_legacy-odd"
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        status(
            reqwest::Method::POST,
            "/api/quota/groups",
            "oma_live_legacy-odd"
        )
        .await,
        StatusCode::FORBIDDEN
    );
    for secret in ["oma_live_legacy-expired", "oma_live_legacy-revoked"] {
        assert_eq!(
            status(reqwest::Method::GET, "/api/quota/groups", secret).await,
            StatusCode::UNAUTHORIZED,
            "{secret}"
        );
    }
    let listed: serde_json::Value = client
        .get(format!("{base}/api/cli/tokens"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tokens = listed["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 4);
    let odd = tokens
        .iter()
        .find(|token| token["id"] == "tok_odd")
        .unwrap();
    assert_eq!(odd["scope"], "read");
    assert_eq!(odd["tokenPrefix"], "oma_live_legacy");
    gateway_task.abort();
}
