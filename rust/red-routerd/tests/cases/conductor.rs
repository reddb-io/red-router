// Legacy Conductor bridge (src/lib/conductor, src/app/api/conductor and the
// POST /api/a2a/tasks delegation): the hub feed is mirrored into conductor
// A2A tasks with the cursor persisted per event, the Agent Cards list the
// fleet skills, delegations and the management routes reach the hub with the
// server-side tokens, and hub answers are whitelisted.
#[tokio::test]
async fn conductor_hub_tasks_are_mirrored_delegated_and_proxied() {
    use red_routerd::control_plane::conductor_api::ConductorHub;
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("conductor.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();

    // The hub: an event feed that closes after each batch, the registries
    // and the task routes, recording what reaches it.
    let cursors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let created: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_cursors = cursors.clone();
    let seen_created = created.clone();
    let hub = Router::new()
        .route(
            "/v1/events",
            get(
                move |axum::extract::Query(query): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >,
                      headers: HeaderMap| {
                    let seen = seen_cursors.clone();
                    async move {
                        assert_eq!(headers[header::AUTHORIZATION], "Bearer hub-token");
                        let since = query.get("last_event_id").cloned().unwrap_or_default();
                        seen.lock().unwrap().push(since.clone());
                        let body = match since.as_str() {
                            "0" => concat!(
                                ": ping\n\n",
                                "id: 1\nevent: task.created\ndata: {\"ts\":1,\"payload\":{\"task_id\":\"hub-1\",\"mode\":\"solo\",\"from\":\"faro\"}}\n\n",
                                "id: 2\nevent: task.scheduled\ndata: {\"payload\":{\"task_id\":\"hub-1\",\"runner_id\":\"r1\"}}\n\n",
                                "id: 3\nevent: runner.online\ndata: {\"payload\":{\"runner_id\":\"r1\"}}\n\n",
                                "id: 4\nevent: task.completed\ndata: {\"payload\":{\"task_id\":\"hub-1\",\"manifest\":{\"summary\":\"done\",\"branch\":\"fix-1\"}}}\n\n",
                                "id: 5\nevent: task.created\ndata: {\"payload\":{\"task_id\":\"hub-2\"}}\n\n",
                                "id: 6\nevent: task.failed\ndata: not json\n\n",
                            ),
                            "5" => "id: 7\nevent: task.failed\ndata: {\"payload\":{\"task_id\":\"hub-2\",\"manifest\":{\"error\":\"tests failed\"}}}\n\n",
                            _ => ": idle\n\n",
                        };
                        ([(header::CONTENT_TYPE, "text/event-stream")], body)
                    }
                },
            ),
        )
        .route(
            "/v1/runners",
            get(|| async {
                Json(serde_json::json!([
                    {"id":"r1","online":true,"token":"runner-secret","capabilities":{"name":"box","clis":[{"profile":"codex","models":[{"id":"gpt-5"}]}],"skills":["review"]}},
                    {"id":"r2","online":false,"capabilities":{"clis":[{"profile":"gemini"}]}}
                ]))
            }),
        )
        .route(
            "/v1/tasks",
            get(|| async {
                Json(serde_json::json!([
                    {"id":"hub-1","status":"completed","repo":{"url":"https://git.example/r"},"manifest":{"summary":"done","branch":"fix-1"},"assigned_runner":"r1"}
                ]))
            })
            .post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let seen = seen_created.clone();
                async move {
                    let token = headers[header::AUTHORIZATION].to_str().unwrap().to_owned();
                    seen.lock().unwrap().push((token, body));
                    (StatusCode::CREATED, Json(serde_json::json!({"id":"hub-new"})))
                }
            }),
        )
        .route(
            "/v1/tasks/{id}",
            get(|Path(id): Path<String>| async move {
                if id != "hub-1" {
                    return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"secret detail"})))
                        .into_response();
                }
                Json(serde_json::json!({
                    "id":"hub-1","status":"completed","mode":"council",
                    "repo":{"url":"https://git.example/r","base_ref":"dev"},
                    "spec":{"prompt":"fix the bug"},"requirements":{"cli":"codex"},
                    "manifest":{"summary":"done","tests":{"passed":3}},"internal":"dropped"
                }))
                .into_response()
            }),
        )
        .route(
            "/v1/tasks/{id}/cancel",
            post(|Path(id): Path<String>| async move {
                if id == "hub-1" {
                    StatusCode::OK
                } else {
                    StatusCode::CONFLICT
                }
            }),
        )
        .route(
            "/ask",
            post(|Json(body): Json<serde_json::Value>| async move {
                Json(serde_json::json!({"text":format!("echo {}", body["message"].as_str().unwrap()),"pending":{"action":"cancel"},"internal":1}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_url = format!("http://{}", listener.local_addr().unwrap());
    let hub_task = tokio::spawn(async move { axum::serve(listener, hub).await.unwrap() });
    control.set_conductor_hub(ConductorHub {
        url: Some(hub_url.clone()),
        token: "hub-token".into(),
        orchestrator_token: Some("orchestrator-token".into()),
        spokesperson_url: Some(hub_url.clone()),
    });
    control.spawn_conductor_bridge();
    let (base, gateway_task) = gateway(control.clone()).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    async fn json(response: reqwest::Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        (status, response.json().await.unwrap())
    }

    // The feed is mirrored; the reconnection resumes after the last event.
    let mut mirrored = serde_json::Value::Null;
    for _ in 0..200 {
        let (_, body) = json(
            client
                .get(format!("{base}/api/a2a/tasks?skill=conductor"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap(),
        )
        .await;
        let states: Vec<&str> = body["tasks"]
            .as_array()
            .map(|tasks| {
                tasks
                    .iter()
                    .filter_map(|task| task["state"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        if states.len() == 2 && states.contains(&"failed") && states.contains(&"completed") {
            mirrored = body;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let tasks = mirrored["tasks"]
        .as_array()
        .expect("both hub tasks are mirrored");
    let first = tasks
        .iter()
        .find(|task| task["state"] == "completed")
        .unwrap();
    let (_, detail) = json(
        client
            .get(format!(
                "{base}/api/a2a/tasks/{}",
                first["id"].as_str().unwrap()
            ))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        detail["task"]["metadata"]["conductor"],
        serde_json::json!({"task_id":"hub-1","mode":"solo","from":"faro","runner":"r1","summary":"done","branch":"fix-1"})
    );
    let states: Vec<&str> = detail["task"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["submitted", "working", "completed"]);
    let second = tasks.iter().find(|task| task["state"] == "failed").unwrap();
    let (_, detail) = json(
        client
            .get(format!(
                "{base}/api/a2a/tasks/{}",
                second["id"].as_str().unwrap()
            ))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        detail["task"]["metadata"]["conductor"]["error"],
        "tests failed"
    );
    assert_eq!(detail["task"]["metadata"]["conductor"]["mode"], "?");
    for _ in 0..100 {
        if cursors.lock().unwrap().len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(cursors.lock().unwrap()[..3], ["0", "5", "7"]);

    // The Agent Cards list the online fleet.
    for path in ["/.well-known/agent.json", "/.well-known/agent-card.json"] {
        let (_, card) = json(client.get(format!("{base}{path}")).send().await.unwrap()).await;
        let ids: Vec<&str> = card["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|skill| skill["id"].as_str().unwrap())
            .collect();
        assert!(
            ids.ends_with(&["conductor-cli-codex", "conductor-skill-review"]),
            "{ids:?}"
        );
    }

    // Delegation through A2A creates a hub task with the orchestrator token.
    let enabled = client
        .put(format!("{base}/api/settings/a2a"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"enabled":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(enabled.status(), StatusCode::OK);
    let delegate = |body: serde_json::Value| {
        client
            .post(format!("{base}/api/a2a/tasks"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    let (status, body) = json(
        delegate(serde_json::json!({
            "skill":"conductor-cli-codex",
            "messages":[{"role":"user","content":"fix the bug"}],
            "metadata":{"conductor":{"repo":{"url":"https://git.example/r"},"mode":"council","model":"gpt-5"}}
        }))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["conductor_task_id"], "hub-new");
    assert_eq!(body["state"], "submitted");
    let (status, body) = json(
        delegate(
            serde_json::json!({"skill":"smart-routing","messages":[{"role":"user","content":"x"}]}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"]
        .as_str()
        .unwrap()
        .starts_with("Only Conductor fleet skills"));
    {
        let created = created.lock().unwrap();
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].0, "Bearer orchestrator-token");
        assert_eq!(
            created[0].1,
            serde_json::json!({
                "repo":{"url":"https://git.example/r","base_ref":"main"},
                "spec":{"prompt":"fix the bug"},
                "mode":"council",
                "requirements":{"cli":"codex","model":"gpt-5"}
            })
        );
    }

    // The management routes: instance admins only, whitelisted answers.
    let admin_get = |path: &str| {
        client
            .get(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let refused = client
        .get(format!("{base}/api/conductor/fleet"))
        .bearer_auth(CLIENT_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let (status, fleet) = json(admin_get("/api/conductor/fleet").await.unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fleet["offline"], false);
    assert_eq!(
        fleet["runners"][0],
        serde_json::json!({"id":"r1","name":"box","clis":["codex"],"online":true,"draining":false})
    );
    assert_eq!(fleet["tasks"][0]["runner"], "r1");
    assert!(!fleet.to_string().contains("runner-secret"));
    let (status, detail) = json(admin_get("/api/conductor/tasks/hub-1").await.unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["prompt"], "fix the bug");
    assert_eq!(detail["base_ref"], "dev");
    assert_eq!(detail["cli"], "codex");
    assert_eq!(detail["tests"]["passed"], 3);
    assert!(detail.get("internal").is_none());
    let (status, missing) = json(admin_get("/api/conductor/tasks/nope").await.unwrap()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing["error"]["message"],
        "Conductor task not found (or hub offline)"
    );
    let admin_post = |path: &str, body: serde_json::Value| {
        client
            .post(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    let (status, body) = json(
        admin_post("/api/conductor/tasks/hub-1/cancel", serde_json::json!({}))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, serde_json::json!({"ok":true}))
    );
    let (status, body) = json(
        admin_post("/api/conductor/tasks/hub-2/cancel", serde_json::json!({}))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"]["message"],
        "Conductor hub refused the cancellation (HTTP 409)"
    );
    let (status, body) = json(
        admin_post(
            "/api/conductor/tasks",
            serde_json::json!({"repoUrl":"https://git.example/r","prompt":"again","cli":"codex"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::CREATED,
            serde_json::json!({"task_id":"hub-new"})
        )
    );
    let (status, _) = json(
        admin_post(
            "/api/conductor/tasks",
            serde_json::json!({"prompt":"no repo"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = json(
        admin_post(
            "/api/conductor/ask",
            serde_json::json!({"message":"status?"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        serde_json::json!({"text":"echo status?","pending":{"action":"cancel"}})
    );
    let (status, _) = json(
        admin_post("/api/conductor/ask", serde_json::json!({"message":""}))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Without a hub the snapshot degrades and delegation is refused.
    control.set_conductor_hub(ConductorHub::default());
    let (status, fleet) = json(admin_get("/api/conductor/fleet").await.unwrap()).await;
    assert_eq!(
        (status, fleet),
        (
            StatusCode::OK,
            serde_json::json!({"offline":true,"runners":[],"tasks":[]})
        )
    );
    let (status, body) = json(
        delegate(serde_json::json!({
            "messages":[{"role":"user","content":"x"}],
            "metadata":{"conductor":{"repo":{"url":"u"}}}
        }))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body["error"],
        "Conductor hub refused the delegation (HTTP 503)"
    );
    hub_task.abort();
    gateway_task.abort();
}
