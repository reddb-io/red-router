// Legacy cloud agents (src/lib/cloudAgent and src/app/api/v1/agents): an
// instance admin stores an encrypted provider key (shown masked), creates a
// task on the remote agent, reads it (syncing the remote status), messages,
// approves and cancels it, checks provider health and deletes the task.
#[tokio::test]
async fn cloud_agent_tasks_run_on_the_remote_agent_with_stored_keys() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("cloud-agents.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_cloud_agents_dashboard(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_dashboard_cloud_agents() {
    let (backend, url) = disposable_dashboard_backend();
    exercise_cloud_agents_dashboard(backend, &url).await;
}

async fn exercise_cloud_agents_dashboard(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    type Seen = Arc<Mutex<Vec<(String, String, serde_json::Value)>>>;
    fn record(seen: &Seen, path: &str, headers: &HeaderMap, body: serde_json::Value) {
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        seen.lock().unwrap().push((path.to_owned(), auth, body));
    }
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let on_create = seen.clone();
    let on_followup = seen.clone();
    let cursor = Router::new()
        .route(
            "/v9/agents",
            post(
                move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                    record(&on_create, "/agents", &headers, body);
                    async { Json(serde_json::json!({"id":"u-1","status":"CREATING"})) }
                },
            ),
        )
        .route(
            "/v9/agents/{id}",
            get(|Path(id): Path<String>| async move {
                assert_eq!(id, "u-1");
                Json(serde_json::json!({
                    "status":"FINISHED","summary":"done",
                    "target":{"prUrl":"https://git.example/pr/1"},
                    "conversation":[{"text":"working on it","createdAt":"2026-01-01T00:00:00Z"}]
                }))
            }),
        )
        .route(
            "/v9/agents/{id}/followup",
            post(
                move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                    record(&on_followup, "/followup", &headers, body);
                    async { Json(serde_json::json!({})) }
                },
            ),
        )
        .route(
            "/v9/repositories",
            get(|| async { Json(serde_json::json!({"repositories":[]})) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cursor_url = format!("http://{}/v9/", listener.local_addr().unwrap());
    let cursor_task = tokio::spawn(async move { axum::serve(listener, cursor).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    async fn json(response: reqwest::Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        (status, response.json().await.unwrap())
    }
    let post_json = |path: &str, body: serde_json::Value| {
        client
            .post(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    let get_json = |path: &str| {
        client
            .get(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .send()
    };

    let refused = client
        .get(format!("{base}/api/v1/agents/tasks"))
        .bearer_auth(CLIENT_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);

    // Keys are stored encrypted and only ever shown masked.
    let (status, body) = json(
        post_json(
            "/api/v1/agents/credentials",
            serde_json::json!({"providerId":"cursor-cloud","apiKey":"cursor-secret-key-9876","baseUrl":cursor_url}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["data"]["apiKey"], "****9876");
    let (status, _) = json(
        post_json(
            "/api/v1/agents/credentials",
            serde_json::json!({"providerId":"nope","apiKey":"k"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, listed) = json(get_json("/api/v1/agents/credentials").await.unwrap()).await;
    assert_eq!(listed["data"][0]["providerId"], "cursor-cloud");
    assert_eq!(listed["data"][0]["apiKey"], "****9876");
    assert!(!listed.to_string().contains("cursor-secret"));

    // A task is created remotely with the stored key.
    let task = serde_json::json!({
        "providerId":"cursor-cloud","prompt":"fix the bug",
        "source":{"repoName":"demo","repoUrl":"https://github.com/acme/demo","branch":"dev"},
        "options":{"autoCreatePr":true}
    });
    let (status, created) = json(post_json("/api/v1/agents/tasks", task).await.unwrap()).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["data"]["externalId"], "u-1");
    assert_eq!(created["data"]["status"], "queued");
    let id = created["data"]["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("task_"));
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].1, "Bearer cursor-secret-key-9876");
        assert_eq!(
            seen[0].2,
            serde_json::json!({"prompt":{"text":"fix the bug"},"source":{"repository":"https://github.com/acme/demo","ref":"dev"},"autoCreatePr":true})
        );
    }
    let (status, body) = json(
        post_json(
            "/api/v1/agents/tasks",
            serde_json::json!({"providerId":"jules","prompt":"x","source":{"repoName":"r","repoUrl":"https://github.com/a/b"}}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "No active credentials configured for cloud agent provider: jules"
    );
    let (status, _) = json(
        post_json(
            "/api/v1/agents/tasks",
            serde_json::json!({"providerId":"jules","prompt":""}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, list) = json(
        get_json("/api/v1/agents/tasks?provider=cursor-cloud")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(list["data"].as_array().unwrap().len(), 1);

    // A read syncs the remote status.
    let (status, read) = json(
        get_json(&format!("/api/v1/agents/tasks/{id}"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read["data"]["status"], "completed");
    assert_eq!(read["data"]["result"]["prUrl"], "https://git.example/pr/1");
    assert_eq!(read["data"]["activities"][0]["content"], "working on it");
    assert!(read["data"]["completedAt"].is_string());

    // Actions: a follow-up message, an approval Cursor refuses, a cancel.
    let (status, messaged) = json(
        post_json(
            &format!("/api/v1/agents/tasks/{id}"),
            serde_json::json!({"action":"message","message":"also add tests"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let activities = messaged["data"]["activities"].as_array().unwrap();
    assert_eq!(activities.last().unwrap()["content"], "also add tests");
    assert_eq!(
        seen.lock().unwrap()[1].2,
        serde_json::json!({"prompt":{"text":"also add tests"}})
    );
    let (status, body) = json(
        post_json(
            &format!("/api/v1/agents/tasks/{id}"),
            serde_json::json!({"action":"approve"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body["error"],
        "Cursor Cloud Agents run autonomously and do not support plan approval"
    );
    let (_, cancelled) = json(
        post_json(
            &format!("/api/v1/agents/tasks/{id}"),
            serde_json::json!({"action":"cancel"}),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(cancelled["data"]["status"], "cancelled");

    // Health probes each configured provider.
    let (_, health) = json(get_json("/api/v1/agents/health").await.unwrap()).await;
    let providers = health["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 4);
    let cursor_health = providers
        .iter()
        .find(|p| p["id"] == "cursor-cloud")
        .unwrap();
    assert_eq!(cursor_health["connected"], true);
    let jules_health = providers.iter().find(|p| p["id"] == "jules").unwrap();
    assert_eq!(jules_health["error"], "No credentials configured");

    // Deletion.
    let deleted = client
        .delete(format!("{base}/api/v1/agents/tasks/{id}"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    let (status, _) = json(
        get_json(&format!("/api/v1/agents/tasks/{id}"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    cursor_task.abort();
    gateway_task.abort();
}
