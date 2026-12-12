// Legacy skills registry (src/lib/skills/registry.ts and the /api/skills
// routes): install, list with filters, mode changes, the marketplace
// provider gate, deletion and the run history.
#[tokio::test]
async fn skills_are_installed_listed_switched_and_deleted() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("skills.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_skills_dashboard(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_dashboard_skills() {
    let (backend, url) = disposable_dashboard_backend();
    exercise_skills_dashboard(backend, &url).await;
}

async fn exercise_skills_dashboard(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |path: &str| {
        client
            .get(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let send = |method: reqwest::Method, path: &str, body: serde_json::Value| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };

    let unauthorized = client
        .get(format!("{base}/api/admin/skills"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let installed = send(
        reqwest::Method::POST,
        "/api/admin/skills/install",
        serde_json::json!({
            "name": "lint",
            "description": "Lints source files",
            "schema": {"input": {"path": {"type": "string"}}},
            "handlerCode": "file_read",
            "apiKeyId": "key-a"
        }),
    )
    .await
    .unwrap();
    assert_eq!(installed.status(), StatusCode::OK);
    let id = installed.json::<serde_json::Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let invalid = send(
        reqwest::Method::POST,
        "/api/skills/install",
        serde_json::json!({"name": "x", "description": "", "schema": {}, "handlerCode": "h", "version": "v1"}),
    )
    .await
    .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid.json::<serde_json::Value>().await.unwrap()["details"][0]["field"],
        "version"
    );

    let listing = get("/api/admin/skills?q=LINT")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(listing["total"], 1);
    assert_eq!(listing["provider"], "skillssh");
    assert_eq!(listing["popularDefaults"][0], "git");
    let skill = &listing["skills"][0];
    assert_eq!(skill["apiKeyId"], "key-a");
    assert_eq!(skill["version"], "1.0.0");
    assert_eq!(skill["mode"], "on");
    assert_eq!(skill["enabled"], true);
    assert_eq!(
        skill["schema"],
        serde_json::json!({"input": {"path": {"type": "string"}}, "output": {}})
    );
    assert!(skill.get("sourceProvider").is_none());

    let switched = send(
        reqwest::Method::PUT,
        &format!("/api/admin/skills/{id}"),
        serde_json::json!({"mode": "off"}),
    )
    .await
    .unwrap()
    .json::<serde_json::Value>()
    .await
    .unwrap();
    assert_eq!(
        switched,
        serde_json::json!({"success": true, "mode": "off"})
    );
    let off = get("/api/skills?mode=off")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(off["total"], 1);
    assert_eq!(off["skills"][0]["enabled"], false);
    let empty = send(
        reqwest::Method::PUT,
        &format!("/api/admin/skills/{id}"),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);

    // The marketplace installer requires SkillsMP as the active provider.
    let market = serde_json::json!({
        "name": "docs",
        "description": "Docs helper",
        "skillMdContent": "# Docs"
    });
    let refused = send(
        reqwest::Method::POST,
        "/api/admin/skills/marketplace/install",
        market.clone(),
    )
    .await
    .unwrap();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(
        send(
            reqwest::Method::PUT,
            "/api/admin/global-settings/skills",
            serde_json::json!({"provider": "skillsmp"}),
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let accepted = send(
        reqwest::Method::POST,
        "/api/admin/skills/marketplace/install",
        market,
    )
    .await
    .unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);
    let marketplace = get("/api/admin/skills?source=skillsmp")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(marketplace["total"], 1);
    assert_eq!(marketplace["provider"], "skillsmp");
    assert_eq!(marketplace["skills"][0]["mode"], "auto");
    assert_eq!(marketplace["skills"][0]["apiKeyId"], "system");
    assert_eq!(marketplace["skills"][0]["installCount"], 1);
    assert_eq!(
        marketplace["skills"][0]["tags"],
        serde_json::json!(["popular", "marketplace"])
    );

    let deleted = send(
        reqwest::Method::DELETE,
        &format!("/api/admin/skills/{id}"),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    let missing = send(
        reqwest::Method::DELETE,
        &format!("/api/admin/skills/{id}"),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let remaining = get("/api/admin/skills?limit=1&page=1")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(remaining["total"], 1);
    assert_eq!(remaining["totalPages"], 1);

    let executions = get("/api/admin/skills/executions?apiKeyId=key-a")
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(
        executions,
        serde_json::json!({"data": [], "total": 0, "page": 1, "limit": 50, "totalPages": 0})
    );
    gateway_task.abort();
}

// Legacy skills on the request path (memorySkillsInjection.ts and
// handleToolCallExecution): a client key's skills join its non-streaming
// chat request as tools sorted by name, a call of one runs server-side (no
// handler is ported, so it answers the legacy `Handler not found` error) and
// is recorded; streaming requests and the skills switch off get no skills.
#[tokio::test]
async fn skills_are_offered_on_chat_requests_and_their_calls_run_server_side() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("skill-calls.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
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
                let skill = body["tools"]
                    .as_array()
                    .and_then(|tools| {
                        tools
                            .iter()
                            .filter_map(|tool| tool["function"]["name"].as_str())
                            .find(|name| name.starts_with("omr_skill_"))
                    })
                    .map(str::to_owned);
                observed.lock().unwrap().push(body);
                let message = match skill {
                    Some(name) => serde_json::json!({"role":"assistant","content":null,"tool_calls":[
                        {"id":"call_1","type":"function","function":{"name":name,"arguments":"{\"path\":\"src\"}"}},
                        {"id":"call_2","type":"function","function":{"name":"read_file","arguments":"{}"}}
                    ]}),
                    None => serde_json::json!({"role":"assistant","content":"done"}),
                };
                Json(serde_json::json!({
                    "id":"chat-1",
                    "object":"chat.completion",
                    "model":"skill-model",
                    "choices":[{"index":0,"message":message,"finish_reason":"tool_calls"}],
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
    let admin = |method: reqwest::Method, path: &str, body: serde_json::Value| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    for (path, body) in [
        (
            "/api/admin/providers/skills",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"skills-secret"
            }),
        ),
        (
            "/api/admin/client-keys/skill-client",
            serde_json::json!({"label":"Skills", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/combos/skill-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"skills","model":"skill-model"}]
            }),
        ),
    ] {
        assert_eq!(
            admin(reqwest::Method::PUT, path, body)
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let installed = admin(
        reqwest::Method::POST,
        "/api/admin/skills/install",
        serde_json::json!({
            "name": "lint",
            "description": "Lint source files",
            "schema": {"input": {"path": "string"}},
            "handlerCode": "lint-handler",
            "apiKeyId": "skill-client"
        }),
    )
    .await
    .unwrap();
    assert_eq!(installed.status(), StatusCode::OK);
    let ask = |stream: bool| {
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&serde_json::json!({
                "model":"skill-combo",
                "stream": stream,
                "messages":[{"role":"user","content":"lint the code"}],
                "tools":[
                    {"type":"function","function":{"name":"zeta","parameters":{}}},
                    {"type":"function","function":{"name":"read_file","parameters":{}}}
                ]
            }))
            .send()
    };

    let answer: serde_json::Value = ask(false).await.unwrap().json().await.unwrap();
    let names: Vec<String> = seen.lock().unwrap()[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["omr_skill_bGludEAxLjAuMA", "read_file", "zeta"]);
    assert_eq!(
        seen.lock().unwrap()[0]["tools"][0]["function"]["parameters"],
        serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}})
    );
    assert_eq!(
        answer["tool_results"],
        serde_json::json!([{
            "tool_call_id":"call_1",
            "output":"{\"error\":\"Handler not found: lint-handler\"}"
        }])
    );
    assert_eq!(
        answer["choices"][0]["message"]["tool_calls"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let history: serde_json::Value = client
        .get(format!(
            "{base}/api/admin/skills/executions?apiKeyId=skill-client"
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(history["total"], 1);
    assert_eq!(history["data"][0]["status"], "error");
    assert_eq!(
        history["data"][0]["input"],
        serde_json::json!({"path":"src"})
    );
    assert_eq!(
        history["data"][0]["errorMessage"],
        "Handler not found: lint-handler"
    );

    // A streaming request is not offered skills.
    if let Ok(streamed) = ask(true).await {
        let _ = streamed.bytes().await;
    }
    let names: Vec<String> = seen.lock().unwrap()[1]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["read_file", "zeta"]);

    // With the switch off, no skill is offered or run.
    assert_eq!(
        admin(
            reqwest::Method::PUT,
            "/api/admin/global-settings/skills",
            serde_json::json!({"enabled": false}),
        )
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let answer: serde_json::Value = ask(false).await.unwrap().json().await.unwrap();
    assert!(answer.get("tool_results").is_none());
    assert_eq!(
        seen.lock().unwrap()[2]["tools"].as_array().unwrap().len(),
        2
    );
    gateway_task.abort();
    upstream_task.abort();
}
