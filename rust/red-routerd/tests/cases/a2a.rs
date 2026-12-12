// Legacy A2A (src/app/a2a/route.ts, src/lib/a2a, the /api/a2a routes and the
// Agent Cards): with the switch on, a client key's JSON-RPC calls create
// durable tasks it owns, smart routing runs through the chat path as that key,
// message/stream answers server-sent events, tasks/get and the REST routes
// are owner-scoped, and a cancel stops a running skill.
#[tokio::test]
async fn a2a_tasks_run_through_the_chat_path_and_stay_owner_scoped() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("a2a.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_a2a_dashboard(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_dashboard_a2a() {
    let (backend, url) = disposable_dashboard_backend();
    exercise_a2a_dashboard(backend, &url).await;
}

async fn exercise_a2a_dashboard(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let observed = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let observed = observed.clone();
            async move {
                observed.lock().unwrap().push(body.clone());
                let last = body["messages"]
                    .as_array()
                    .and_then(|messages| messages.last())
                    .and_then(|message| message["content"].as_str())
                    .unwrap_or("")
                    .to_owned();
                if last == "slow" {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                }
                if last == "fail" {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({"error":{"message":"bad prompt","type":"invalid_request_error"}})),
                    )
                        .into_response();
                }
                Json(serde_json::json!({
                    "id":"chat-a2a",
                    "object":"chat.completion",
                    "model":"a2a-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"routed answer"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":1000,"completion_tokens":2,"total_tokens":1002}
                }))
                .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    const OTHER_KEY: &str = "other-a2a-client-key-1234567890";
    for (path, body) in [
        (
            "/api/admin/providers/a2a",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"a2a-secret"
            }),
        ),
        (
            "/api/admin/client-keys/a2a-client",
            serde_json::json!({"label":"A2A", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/client-keys/other-client",
            serde_json::json!({"label":"Other", "api_key":OTHER_KEY, "enabled":true}),
        ),
        (
            "/api/admin/combos/a2a-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"a2a","model":"a2a-model"}]
            }),
        ),
    ] {
        let response = client
            .put(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    let rpc = |key: Option<&'static str>, body: serde_json::Value| {
        let mut request = client.post(format!("{base}/a2a")).json(&body);
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        request.send()
    };
    async fn json(response: reqwest::Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        (status, response.json().await.unwrap())
    }

    // Agent Cards list the served skills and point at the endpoint.
    let card: serde_json::Value = client
        .get(format!("{base}/.well-known/agent.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(card["url"], format!("{base}/a2a"));
    assert_eq!(card["skills"][0]["id"], "smart-routing");
    assert_eq!(card["skills"].as_array().unwrap().len(), 6);
    let v1: serde_json::Value = client
        .get(format!("{base}/.well-known/agent-card.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v1["supportedInterfaces"][0]["protocolVersion"], "1.0");

    let send = |content: &str| {
        serde_json::json!({
            "jsonrpc":"2.0",
            "id":1,
            "method":"message/send",
            "params":{"message":{"role":"user","content":content},"metadata":{"model":"a2a-combo","budget":1}}
        })
    };
    // A key is required, then the switch.
    let (status, body) = json(rpc(None, send("hello")).await.unwrap()).await;
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (StatusCode::BAD_REQUEST, serde_json::json!(-32600))
    );
    let (status, body) = json(rpc(Some(RUST_CLIENT_KEY), send("hello")).await.unwrap()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"]["code"], -32000);
    let enabled: serde_json::Value = client
        .put(format!("{base}/api/admin/settings/a2a"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"enabled":true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(enabled, serde_json::json!({"enabled":true}));

    // JSON-RPC envelope errors.
    let invalid = client
        .post(format!("{base}/a2a"))
        .bearer_auth(RUST_CLIENT_KEY)
        .body("{not json")
        .send()
        .await
        .unwrap();
    let (status, body) = json(invalid).await;
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (StatusCode::OK, serde_json::json!(-32700))
    );
    let (status, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            serde_json::json!({"jsonrpc":"2.0","id":2}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        (status, body["id"].clone()),
        (StatusCode::BAD_REQUEST, serde_json::json!(2))
    );
    let (_, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"message/send","params":{}}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(body["error"]["code"], -32602);
    let (status, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            serde_json::json!({"jsonrpc":"2.0","id":4,"method":"message/send","params":{"skill":"nope","message":{"content":"x"}}}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["message"], "Unknown skill: nope");
    let (_, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            serde_json::json!({"jsonrpc":"2.0","id":5,"method":"tasks/purge"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(body["error"]["message"], "Method not found: tasks/purge");

    // message/send routes the prompt through the chat path as the key.
    let (status, body) = json(rpc(Some(RUST_CLIENT_KEY), send("hello")).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], 1);
    assert_eq!(body["result"]["task"]["state"], "completed");
    assert_eq!(
        body["result"]["artifacts"],
        serde_json::json!([{"type":"text","content":"routed answer"}])
    );
    let metadata = &body["result"]["metadata"];
    assert!(metadata["routing_explanation"]
        .as_str()
        .unwrap()
        .starts_with("Selected "));
    assert_eq!(metadata["cost_envelope"]["estimated"], 0.003);
    assert_eq!(metadata["policy_verdict"]["allowed"], true);
    let task_id = body["result"]["task"]["id"].as_str().unwrap().to_owned();
    let upstream = seen.lock().unwrap()[0].clone();
    assert_eq!(upstream["model"], "a2a-model");
    assert_eq!(
        upstream["messages"],
        serde_json::json!([{"role":"user","content":"hello"}])
    );

    // A2A 1.0 callers get the reshaped task.
    let (_, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            serde_json::json!({
                "jsonrpc":"2.0","id":"v1","method":"SendMessage",
                "params":{"message":{"contextId":"ctx-1","parts":[{"text":"hi there"}]},"metadata":{"model":"a2a-combo"}}
            }),
        )
        .await
        .unwrap(),
    )
    .await;
    let task = &body["result"]["task"];
    assert_eq!(task["status"]["state"], "TASK_STATE_COMPLETED");
    assert_eq!(
        task["status"]["message"]["parts"][0]["text"],
        "routed answer"
    );
    assert_eq!(task["contextId"], "ctx-1");

    // tasks/get shows the owner its task; another key cannot see it.
    let get = |id: &str| serde_json::json!({"jsonrpc":"2.0","id":6,"method":"tasks/get","params":{"taskId":id}});
    let (_, body) = json(rpc(Some(RUST_CLIENT_KEY), get(&task_id)).await.unwrap()).await;
    let stored = &body["result"]["task"];
    assert_eq!(stored["state"], "completed");
    assert_eq!(stored["owner"], "a2a-client");
    let states: Vec<&str> = stored["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["submitted", "working", "completed"]);
    assert_eq!(stored["input"]["metadata"]["budget"], 1);
    let (status, body) = json(rpc(Some(OTHER_KEY), get(&task_id)).await.unwrap()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["error"]["message"],
        format!("Task not found: {task_id}")
    );
    let (_, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            serde_json::json!({"jsonrpc":"2.0","id":7,"method":"tasks/cancel","params":{"id":task_id}}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        body["error"]["message"],
        "Invalid transition: completed → cancelled"
    );

    // message/stream answers the artifacts and the completion as events.
    let mut stream_call = send("stream me");
    stream_call["method"] = serde_json::json!("message/stream");
    let response = rpc(Some(RUST_CLIENT_KEY), stream_call).await.unwrap();
    assert_eq!(
        response.headers()[header::CONTENT_TYPE.as_str()],
        "text/event-stream"
    );
    let events: Vec<serde_json::Value> = response
        .text()
        .await
        .unwrap()
        .split("\n\n")
        .filter_map(|frame| frame.strip_prefix("data: "))
        .map(|data| serde_json::from_str(data).unwrap())
        .collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["params"]["chunk"]["content"], "routed answer");
    assert_eq!(events[0]["params"]["task"]["state"], "working");
    assert_eq!(events[1]["params"]["task"]["state"], "completed");
    assert!(events[1]["params"]["metadata"]["routing_explanation"].is_string());

    // An upstream refusal fails the task with the legacy message.
    let (status, body) = json(rpc(Some(RUST_CLIENT_KEY), send("fail")).await.unwrap()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("Skill execution failed: API [400]"));

    // The REST routes: the admin sees every task, a key its own.
    let list = |key: &'static str, query: &'static str| {
        client
            .get(format!("{base}/api/a2a/tasks{query}"))
            .bearer_auth(key)
            .send()
    };
    let (_, body) = json(list(ADMIN_KEY, "").await.unwrap()).await;
    assert_eq!(body["total"], 4);
    assert_eq!(body["tasks"].as_array().unwrap().len(), 4);
    let (_, body) = json(list(OTHER_KEY, "").await.unwrap()).await;
    assert_eq!(body["total"], 0);
    let (_, body) = json(list(RUST_CLIENT_KEY, "?state=failed").await.unwrap()).await;
    assert_eq!(body["total"], 1);
    assert_eq!(
        body["tasks"][0]["artifacts"][0]["type"],
        serde_json::json!("error")
    );
    let (_, body) = json(
        list(ADMIN_KEY, "/history?state=completed&limit=2")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (body["total"].clone(), body["limit"].clone()),
        (serde_json::json!(3), serde_json::json!(2))
    );
    assert!(body["tasks"][0].get("input").is_none());
    let (status, _) = json(list(ADMIN_KEY, "/history?state=bogus").await.unwrap()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = json(list(ADMIN_KEY, "/history?from=yesterday").await.unwrap()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let other_view = client
        .get(format!("{base}/api/a2a/tasks/{task_id}"))
        .bearer_auth(OTHER_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(other_view.status(), StatusCode::NOT_FOUND);
    let unauthenticated = client
        .get(format!("{base}/api/a2a/tasks"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    let delegated = client
        .post(format!("{base}/api/a2a/tasks"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({"skill":"conductor","messages":[{"role":"user","content":"x"}]}))
        .send()
        .await
        .unwrap();
    // A delegation names the git repository the fleet works on.
    assert_eq!(delegated.status(), StatusCode::BAD_REQUEST);
    let (_, status_body) = json(
        client
            .get(format!("{base}/api/a2a/status"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status_body["status"], "ok");
    assert_eq!(status_body["tasks"]["counts"]["completed"], 3);
    assert_eq!(status_body["tasks"]["counts"]["failed"], 1);
    assert_eq!(status_body["agent"]["url"], format!("{base}/a2a"));

    // A cancel stops a running skill.
    let slow = tokio::spawn(rpc(Some(RUST_CLIENT_KEY), send("slow")));
    let mut working = None;
    for _ in 0..100 {
        let (_, body) = json(list(ADMIN_KEY, "?state=working").await.unwrap()).await;
        if let Some(id) = body["tasks"][0]["id"].as_str() {
            working = Some(id.to_owned());
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let working = working.expect("the slow task runs");
    let cancelled = client
        .post(format!("{base}/api/a2a/tasks/{working}/cancel"))
        .bearer_auth(RUST_CLIENT_KEY)
        .send()
        .await
        .unwrap();
    let (status, body) = json(cancelled).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["task"]["state"], "cancelled");
    let started = std::time::Instant::now();
    let (_, body) = json(slow.await.unwrap().unwrap()).await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        body["error"]["message"],
        "Skill execution failed: Task cancelled"
    );
    let (_, body) = json(
        client
            .get(format!("{base}/api/a2a/tasks/{working}"))
            .bearer_auth(ADMIN_KEY)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(body["task"]["state"], "cancelled");
    let last = body["task"]["events"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(
        last,
        serde_json::json!({"timestamp": last["timestamp"], "state":"cancelled","message":"Cancelled by client"})
    );

    // The report skills answer from the key's tenant.
    let report = |skill: &str, content: &str, metadata: serde_json::Value| {
        serde_json::json!({
            "jsonrpc":"2.0","id":"r","method":"message/send",
            "params":{"skill":skill,"message":{"content":content},"metadata":metadata}
        })
    };
    let text = |body: &serde_json::Value| {
        body["result"]["artifacts"][0]["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let (status, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            report(
                "list-capabilities",
                "what can you do?",
                serde_json::json!({}),
            ),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(text(&body).starts_with("# RedRouter Agent Skills Catalog"));
    assert_eq!(body["result"]["metadata"]["source"], "agent-skills-catalog");
    let (_, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            report(
                "health-report",
                "is everything healthy?",
                serde_json::json!({}),
            ),
        )
        .await
        .unwrap(),
    )
    .await;
    assert!(text(&body).starts_with("Health report: "), "{body}");
    let provider_count = database.providers().await.unwrap().len();
    assert!(provider_count >= 1);
    assert_eq!(
        body["result"]["metadata"]["providerSummary"]["total"],
        provider_count
    );
    let (_, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            report("cost-analysis", "spend this week", serde_json::json!({})),
        )
        .await
        .unwrap(),
    )
    .await;
    assert!(
        text(&body).starts_with("Cost analysis for range: 7d"),
        "{body}"
    );
    let (_, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            report(
                "quota-management",
                "suggest a free combo",
                serde_json::json!({}),
            ),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        body["result"]["metadata"]["queryType"], "free_suggestion",
        "{body}"
    );
    assert_eq!(body["result"]["metadata"]["freeCombos"], 0);
    let (_, body) = json(
        rpc(
            Some(RUST_CLIENT_KEY),
            report(
                "provider-discovery",
                "anything",
                serde_json::json!({"capability":"chat"}),
            ),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(body["result"]["metadata"]["capability"], "chat", "{body}");
    assert!(
        body["result"]["metadata"]["totalCandidates"]
            .as_u64()
            .unwrap()
            > 0
    );
    upstream_task.abort();
    gateway_task.abort();
}
