#[tokio::test]
#[ignore = "requires disposable RedDB"]
async fn remote_control_recovers_a_discarded_socket_but_respects_shutdown() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let url = std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("disposable RedDB URL required");
    let db = Database::connect(Backend::ReddbRemote, &url).await.unwrap();
    let Database::Remote(remote) = &db else {
        unreachable!()
    };
    let count = db.providers().await.unwrap().len();
    // Losing an in-flight operation discards the client. The next callers
    // serialize behind a single new connection and see the same database.
    drop(remote.lock().await.take().unwrap());
    let (left, right) = tokio::join!(db.providers(), db.providers());
    assert_eq!(left.unwrap().len(), count);
    assert_eq!(right.unwrap().len(), count);
    db.close().await.unwrap();
    assert!(db.providers().await.is_err());
    assert!(remote.lock().await.is_none());
}

#[tokio::test]
async fn local_admin_setup_persists_the_chosen_password() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("local-setup.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_local_admin_setup(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires disposable RedDB"]
async fn remote_local_admin_setup_persists_the_chosen_password() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let url = std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("disposable RedDB URL required");
    exercise_local_admin_setup(Backend::ReddbRemote, &url).await;
}

async fn exercise_local_admin_setup(backend: Backend, url: &str) {
    let db = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new_for_local_setup(db, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, server) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let config: serde_json::Value = client
        .get(format!("{base}/api/auth/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(config["local_setup_required"], true);
    assert_eq!(config["password_login"], false);
    let setup_url = format!("{base}/api/auth/local/setup");
    let attempt = |key: &str| {
        client
            .post(&setup_url)
            .header(header::ORIGIN, &base)
            .json(&serde_json::json!({"admin_key":key}))
    };
    assert_eq!(
        attempt("chosen")
            .header("x-forwarded-for", "127.0.0.1")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        attempt(" ").send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let (first, second) = tokio::join!(attempt("chosen").send(), attempt("second").send());
    let first = first.unwrap();
    let second = second.unwrap();
    assert!(
        (first.status() == StatusCode::NO_CONTENT && second.status() == StatusCode::CONFLICT)
            || (first.status() == StatusCode::CONFLICT
                && second.status() == StatusCode::NO_CONTENT)
    );
    let key = if first.status() == StatusCode::NO_CONTENT {
        "chosen"
    } else {
        "second"
    };
    let winner = if first.status() == StatusCode::NO_CONTENT {
        &first
    } else {
        &second
    };
    assert!(response_cookie(winner, "redrouter_admin_session").is_some());
    server.abort();
    let _ = server.await;

    let db = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new_for_local_setup(db, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, server) = gateway(control).await;
    let config: serde_json::Value = client
        .get(format!("{base}/api/auth/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(config["local_setup_required"], false);
    assert_eq!(config["password_login"], true);
    assert_eq!(
        client
            .get(format!("{base}/api/admin/providers"))
            .bearer_auth(key)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .post(format!("{base}/api/auth/local/login"))
            .header(header::ORIGIN, &base)
            .json(&serde_json::json!({"admin_key":key}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        client
            .post(format!("{base}/api/auth/local/setup"))
            .header(header::ORIGIN, &base)
            .json(&serde_json::json!({"admin_key":"replacement"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    server.abort();
}
