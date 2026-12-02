// Legacy Issue Agent (src/app/api/issue-agent/runs, src/lib/issueAgent and
// src/app/api/v1/issues/report): recorded triage runs are refused until the
// agent is enabled, then derived from the recorded context or a GitHub
// export and appended to the audit log; key issuance reports are logged and
// opened as GitHub issues when a repository and token are configured.
#[tokio::test]
async fn issue_agent_runs_are_audited_and_reports_reach_github() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("issue-agent.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let data_dir = directory.path().join("data");
    let config = |enabled: bool, github: Option<String>| {
        red_routerd::control_plane::issue_agent_api::IssueAgentConfig {
            enabled,
            data_dir: data_dir.clone(),
            github_repo: github.as_ref().map(|_| "acme/demo".to_owned()),
            github_token: github.as_ref().map(|_| "github-fixture-token".to_owned()),
            github_api: github.unwrap_or_default(),
            api_key: None,
        }
    };
    control.set_issue_agent(config(false, None));
    let seen = Arc::new(Mutex::new(Vec::<(String, serde_json::Value)>::new()));
    let record = seen.clone();
    let fail = Arc::new(AtomicUsize::new(0));
    let failing = fail.clone();
    let github = Router::new().route(
        "/repos/acme/demo/issues",
        post(
            move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                record.lock().unwrap().push((auth, body));
                let fail = failing.load(Ordering::SeqCst) > 0;
                async move {
                    if fail {
                        (StatusCode::INTERNAL_SERVER_ERROR, "down").into_response()
                    } else {
                        (
                            StatusCode::CREATED,
                            Json(serde_json::json!({"html_url":"https://github.com/acme/demo/issues/9","number":9})),
                        )
                            .into_response()
                    }
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let github_url = format!("http://{}", listener.local_addr().unwrap());
    let github_task = tokio::spawn(async move { axum::serve(listener, github).await.unwrap() });
    let control_handle = control.clone();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let call = |method: reqwest::Method, path: &str, body: Option<serde_json::Value>| {
        let request = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY);
        let request = match body {
            Some(body) => request.json(&body),
            None => request,
        };
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            (status, body)
        }
    };

    let refused = client
        .get(format!("{base}/api/issue-agent/runs"))
        .bearer_auth(CLIENT_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let (status, body) = call(reqwest::Method::GET, "/api/issue-agent/runs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], false);
    assert_eq!(
        body["supportedModes"],
        serde_json::json!(["recorded-triage"])
    );
    let run = serde_json::json!({
        "mode":"recorded-triage",
        "githubExport":{
            "html_url":"https://github.com/acme/demo/issues/12",
            "title":"Login is broken",
            "comments":[{"user":{"login":"ci[bot]"},"body":"Build failed"}]
        }
    });
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/issue-agent/runs",
        Some(serde_json::json!({"mode":"other"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Unsupported issue-agent mode");
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/issue-agent/runs",
        Some(run.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["requiredEnv"], "OMNIROUTE_ISSUE_AGENT_ENABLED=true");

    // Enabled, a dry run is derived from the export and audited.
    control_handle.set_issue_agent(config(true, None));
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/issue-agent/runs",
        Some(run.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repository"], "acme/demo");
    assert_eq!(body["issueNumber"], 12);
    assert_eq!(body["dryRun"], true);
    assert_eq!(body["context"]["intent"], "bugfix");
    assert_eq!(body["context"]["botCommentCount"], 1);
    assert!(body["runId"]
        .as_str()
        .unwrap()
        .starts_with("issue-agent-recorded-triage-"));
    let audit = data_dir.join("issue-agent").join("audit.jsonl");
    assert_eq!(body["auditPath"], audit.display().to_string());
    let lines = std::fs::read_to_string(&audit).unwrap();
    let row: serde_json::Value = serde_json::from_str(lines.lines().next().unwrap()).unwrap();
    assert_eq!(row["runId"], body["runId"]);
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/issue-agent/runs",
        Some(serde_json::json!({"mode":"recorded-triage","issueUrl":"https://example.com/a/b/issues/1"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Expected a GitHub issue or pull request URL");
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/issue-agent/runs",
        Some(serde_json::json!({"mode":"recorded-triage","timeoutMs":0})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["details"][0]["field"], "timeoutMs");

    // A non-dry run needs the configured client key; without it the run is
    // refused before it is audited.
    let mut live = run.clone();
    live["dryRun"] = serde_json::json!(false);
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/issue-agent/runs",
        Some(live.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "ISSUE_AGENT_API_KEY_REQUIRED");
    assert_eq!(std::fs::read_to_string(&audit).unwrap().lines().count(), 1);

    // With the key it asks the chat route in-process as that client and
    // reports its answer.
    let (status, _) = call(
        reqwest::Method::PUT,
        "/api/admin/client-keys/issue-agent",
        Some(serde_json::json!({"label":"Issue Agent", "api_key":RUST_CLIENT_KEY, "enabled":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut keyed = config(true, None);
    keyed.api_key = Some(RUST_CLIENT_KEY.to_owned());
    control_handle.set_issue_agent(keyed);
    let (status, body) = call(reqwest::Method::POST, "/api/issue-agent/runs", Some(live)).await;
    assert_ne!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["runner"], "omniroute-chat-completions", "{body}");
    assert!(body["completion"].is_object(), "{body}");
    assert_eq!(std::fs::read_to_string(audit).unwrap().lines().count(), 2);

    // Reports are logged only without a GitHub repository.
    let report = serde_json::json!({
        "title":"Quota exceeded","provider":"openai","errorCode":"QUOTA",
        "details":{"limit":5},"labels":["urgent"]
    });
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/v1/issues/report",
        Some(report.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["reason"], "GITHUB_ISSUES_REPO not configured");
    let (status, _) = call(
        reqwest::Method::POST,
        "/api/v1/issues/report",
        Some(serde_json::json!({"title":""})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // With a repository and token the report opens a GitHub issue.
    control_handle.set_issue_agent(config(true, Some(github_url)));
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/v1/issues/report",
        Some(report.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["githubIssueNumber"], 9);
    assert_eq!(
        body["githubIssueUrl"],
        "https://github.com/acme/demo/issues/9"
    );
    {
        let seen = seen.lock().unwrap();
        let (auth, issue) = seen.last().unwrap();
        assert_eq!(auth, "Bearer github-fixture-token");
        assert_eq!(issue["title"], "[Key Issuer] Quota exceeded");
        assert_eq!(
            issue["labels"],
            serde_json::json!(["key-issuer", "automated", "urgent"])
        );
        assert!(issue["body"].as_str().unwrap().starts_with("## QUOTA\n"));
    }
    fail.store(1, Ordering::SeqCst);
    let (status, body) = call(reqwest::Method::POST, "/api/v1/issues/report", Some(report)).await;
    assert_eq!(status, StatusCode::MULTI_STATUS);
    assert_eq!(body["githubError"], 500);
    gateway_task.abort();
    github_task.abort();
}
