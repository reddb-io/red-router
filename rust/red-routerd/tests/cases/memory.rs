// Legacy memory (src/lib/memory, chatCore memorySkillsInjection.ts and
// memoryExtraction.ts): with memory on, a client key's memories reach the
// upstream as a leading `Memory context:` system message, the facts the user
// and the answer state are stored for the key after a successful answer,
// injection counts as an access, and `x-omniroute-no-memory` opts out.
#[tokio::test]
async fn memories_are_injected_into_chat_requests_and_extracted_from_answers() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("memory.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_memory_dashboard(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_dashboard_memory() {
    let (backend, url) = disposable_dashboard_backend();
    exercise_memory_dashboard(backend, &url).await;
}

async fn exercise_memory_dashboard(backend: Backend, url: &str) {
    // A shared disposable database may already have other clients. The
    // credential must resolve specifically to the owner of these memories.
    const MEMORY_CLIENT_KEY: &str = "memory-dashboard-client-key-1234567890";
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let observed = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let observed = observed.clone();
            async move {
                observed.lock().unwrap().push(body);
                Json(serde_json::json!({
                    "id":"chat-1",
                    "object":"chat.completion",
                    "model":"memory-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"Noted. I always test my code."},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin_put = |path: &str, body: serde_json::Value| {
        client
            .put(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    for (path, body) in [
        (
            "/api/admin/providers/memory",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"memory-secret"
            }),
        ),
        (
            "/api/admin/client-keys/memory-client",
            serde_json::json!({"label":"Memory", "api_key":MEMORY_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/combos/memory-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"memory","model":"memory-model"}]
            }),
        ),
    ] {
        assert_eq!(
            admin_put(path, body).await.unwrap().status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let ask = |opt_out: bool| {
        let mut request = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(MEMORY_CLIENT_KEY)
            .json(&serde_json::json!({
                "model":"memory-combo",
                "messages":[{"role":"user","content":"I prefer dark mode. What is new?"}]
            }));
        if opt_out {
            request = request.header("x-omniroute-no-memory", "true");
        }
        request.send()
    };
    async fn list(client: &reqwest::Client, base: &str) -> serde_json::Value {
        client
            .get(format!("{base}/api/admin/memory?apiKeyId=memory-client"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()
    }

    // Off by default: nothing is injected or stored.
    assert_eq!(ask(false).await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        seen.lock().unwrap()[0]["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let settings: serde_json::Value = admin_put(
        "/api/admin/settings/memory",
        serde_json::json!({"enabled":true, "strategy":"recent"}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(
        settings,
        serde_json::json!({"enabled":true,"maxTokens":2000,"retentionDays":30,"strategy":"recent"})
    );
    let created = client
        .post(format!("{base}/api/admin/memory"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "apiKeyId":"memory-client",
            "key":"preference:tea",
            "content":"  likes green tea  "
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let created: serde_json::Value = created.json().await.unwrap();
    let tea_id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["memory"]["type"], "factual");

    let answer: serde_json::Value = ask(false).await.unwrap().json().await.unwrap();
    assert_eq!(
        answer["choices"][0]["message"]["content"],
        "Noted. I always test my code."
    );
    let sent = seen.lock().unwrap()[1].clone();
    assert_eq!(
        sent["messages"][0],
        serde_json::json!({"role":"system","content":"Memory context: likes green tea"})
    );
    assert_eq!(sent["messages"][1]["role"], "user");

    // The request's and the answer's facts are stored off the request path.
    let mut polls = 0;
    let mut keys = loop {
        let listing = list(&client, &base).await;
        let keys = listing["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|memory| memory["key"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        polls += 1;
        if keys.len() >= 3 || polls == 50 {
            break keys;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    keys.sort();
    assert_eq!(
        keys,
        [
            "pattern:test_my_code",
            "preference:dark_mode",
            "preference:tea"
        ]
    );
    let tea: serde_json::Value = client
        .get(format!("{base}/api/admin/memory/{tea_id}"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tea["memory"]["accessCount"].as_i64().unwrap() >= 1);
    assert_eq!(tea["memory"]["content"], "  likes green tea  ");

    // The caller's opt-out skips the injection.
    assert_eq!(ask(true).await.unwrap().status(), StatusCode::OK);
    let sent = seen.lock().unwrap()[2].clone();
    assert_eq!(sent["messages"].as_array().unwrap().len(), 1);

    let deleted = client
        .delete(format!("{base}/api/admin/memory/{tea_id}"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(list(&client, &base).await["total"], 2);
    upstream_task.abort();
    gateway_task.abort();
}
