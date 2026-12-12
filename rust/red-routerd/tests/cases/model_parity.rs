// Exercise the actual transport, persistence and background snapshot watcher.
#[tokio::test]
async fn model_parity_param_filters_and_local_radar_state() {
    let tmp = TempDir::new().unwrap();
    let file = Url::from_file_path(tmp.path().join("model parity.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_model_parity(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_model_parity_param_filters_and_local_radar_state() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("disposable RedDB"),
        ),
    };
    exercise_model_parity(backend, &url).await;
}

async fn exercise_model_parity(backend: Backend, url: &str) {
    use serde_json::{json, Value};
    let db = Arc::new(Database::connect(backend, url).await.unwrap());
    let first = ControlPlane::new(db.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, task) = gateway(first).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = calls.clone();
    let mock=Router::new().route("/v1/chat/completions",post(move |Json(body):Json<Value>| {
        let captured=captured.clone();
        async move{
            captured.lock().unwrap().push(body.clone());
            if body.get("top_p").is_some() {
                return (StatusCode::BAD_REQUEST,Json(json!({"error":{"message":"Unsupported parameter: top_p"},"input":"must not be stored"}))).into_response();
            }
            Json(json!({"id":"fixture","object":"chat.completion","created":1,"model":"parity-base","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}})).into_response()
        }
    }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        socket.local_addr().unwrap()
    );
    let provider = tokio::spawn(async move { axum::serve(socket, mock).await.unwrap() });
    let put = |path: &str, value: Value| {
        let request = client
            .put(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&value);
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{}",
                response.text().await.unwrap()
            );
        }
    };
    put(
        "/api/admin/providers/parity",
        json!({"provider":"openai-compatible","upstream_url":upstream,"api_key":"parity-provider"}),
    )
    .await;
    put("/api/admin/combos/parity-combo",json!({"strategy":"priority","fallback":true,"targets":[{"provider_id":"parity","model":"parity-base"}]})).await;
    put(
        "/api/admin/client-keys/parity",
        json!({"label":"Parity","api_key":RUST_CLIENT_KEY,"scopes":["inference:chat"]}),
    )
    .await;
    let path = "/api/providers/openai-compatible/param-filters";
    let filters = format!("{base}{path}");
    assert_eq!(
        client
            .get(&filters)
            .bearer_auth(RUST_CLIENT_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    put(path,json!({"autoLearn":true,"block":["temperature","seed"],"models":{"parity-base":{"allow":["temperature"]}}})).await;
    // A second control plane starts before the rejection and must eventually learn via storage.
    let other = ControlPlane::new(db.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (replica, other_task) = gateway(other).await;
    for prompt in ["first", "again"] {
        let res=chat_model_with_body(&client,&base,RUST_CLIENT_KEY,json!({"model":"parity-combo","messages":[{"role":"user","content":prompt}],"top_p":0.75,"temperature":0.4,"seed":42})).await;
        let status = res.status();
        assert_eq!(status, StatusCode::OK, "{}", res.text().await.unwrap());
    }
    let seen = calls.lock().unwrap().clone();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert!(seen
        .iter()
        .all(|p| p.get("seed").is_none() && p["temperature"] == 0.4));
    assert_eq!(seen[0]["top_p"], 0.75);
    assert!(seen[1..].iter().all(|p| p.get("top_p").is_none()));
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let config: Value = client
                .get(format!("{replica}{path}"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert!(!config.to_string().contains("must not be stored"));
            if config["models"]["parity-base"]["block"] == json!(["top_p"]) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("peer did not observe the learned model rule");
    put(
        "/api/settings/feature-flags",
        json!({"key":"RADAR_ENABLED","value":"true"}),
    )
    .await;
    let local = format!("{base}/api/radar/local-model-state");
    let patch = |value: Value| client.patch(&local).bearer_auth(ADMIN_KEY).json(&value);
    assert_eq!(
        patch(json!({"provider":"p","modelId":"m","token":"x"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        patch(json!({"provider":"p","modelId":"m","displayName":"x".repeat(4200)}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let response =
        patch(json!({"provider":"p","modelId":"m","enabled":false,"displayName":" New "}))
            .send()
            .await
            .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let value = response.json::<Value>().await.unwrap();
    assert_eq!(value["states"][0]["displayName"], "New", "{value}");
    put(
        "/api/radar/local-model-state",
        json!({"provider":"p","modelId":"m","tombstoned":true}),
    )
    .await;
    let cleared = client
        .delete(format!("{local}?provider=p&modelId=m"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(cleared["states"][0]["tombstoned"], true);
    assert!(cleared["states"][0]["enabled"].is_null());
    let status: Value = client
        .get(format!("{base}/api/radar/status"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["feeds"]["catalog"]["available"], false, "{status}");
    assert_eq!(status["settings"]["optIn"], false);
    put(
        "/api/radar/local-model-state",
        json!({"provider":"p","modelId":"m","tombstoned":false}),
    )
    .await;
    assert_eq!(
        client
            .get(&local)
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["states"],
        json!([])
    );
    assert!(client
        .delete(&filters)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    let reset: Value = client
        .get(&filters)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reset, json!({"block":[],"allow":[],"autoLearn":false}));
    task.abort();
    provider.abort();
    other_task.abort();
}
