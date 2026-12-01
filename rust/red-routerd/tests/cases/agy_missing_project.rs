// Ported from the legacy request-time project gate of the Antigravity executor
// (open-sse/executors/antigravity.ts transformRequest) and the degraded account
// state of src/lib/oauth/antigravityProjectGate.ts: an account without a Cloud
// Code project shows the reason to the operator, discovers its project at
// request time when Google now has one, is skipped in favor of another target
// otherwise, and answers the legacy typed 422 when nothing else serves.
#[tokio::test]
async fn agy_accounts_without_a_project_answer_the_legacy_typed_422() {
    let late_loads = Arc::new(AtomicUsize::new(0));
    let observations = Arc::new(Mutex::new(Vec::<String>::new()));
    let bearer = |headers: &HeaderMap| {
        headers[header::AUTHORIZATION]
            .to_str()
            .unwrap()
            .trim_start_matches("Bearer ")
            .to_owned()
    };
    let app = Router::new()
        .route(
            "/userinfo",
            get(move |headers: HeaderMap| async move {
                let email = match bearer(&headers).as_str() {
                    "agy-byop-access" => "byop@example.com",
                    "agy-late-access" => "late@example.com",
                    other => panic!("unexpected userinfo token {other}"),
                };
                Json(serde_json::json!({ "email": email }))
            }),
        )
        .route(
            "/load-code-assist",
            post({
                let late_loads = late_loads.clone();
                let observations = observations.clone();
                move |headers: HeaderMap| {
                    let late_loads = late_loads.clone();
                    let observations = observations.clone();
                    async move {
                        let token = bearer(&headers);
                        observations
                            .lock()
                            .unwrap()
                            .push(format!("load:{token}"));
                        match token.as_str() {
                            "agy-byop-access" => {
                                Json(serde_json::json!({"currentTier":{"id":"standard-tier"}}))
                                    .into_response()
                            }
                            // Discovery fails at import and works at request time.
                            "agy-late-access" if late_loads.fetch_add(1, Ordering::SeqCst) == 0 => {
                                StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            }
                            "agy-late-access" => Json(serde_json::json!({
                                "cloudaicompanionProject":"late-project"
                            }))
                            .into_response(),
                            other => panic!("unexpected loadCodeAssist token {other}"),
                        }
                    }
                }
            }),
        )
        .route(
            "/onboard-user",
            post(move |headers: HeaderMap| async move {
                match bearer(&headers).as_str() {
                    // Settled without a project: bring your own project.
                    "agy-byop-access" => Json(serde_json::json!({"done":true})).into_response(),
                    "agy-late-access" => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    other => panic!("unexpected onboardUser token {other}"),
                }
            }),
        )
        .route(
            "/v1internal:streamGenerateContent",
            post({
                let observations = observations.clone();
                move |headers: HeaderMap, body: String| {
                    let observations = observations.clone();
                    async move {
                        assert_eq!(bearer(&headers), "agy-late-access");
                        assert_eq!(headers["x-goog-user-project"], "late-project");
                        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
                        assert_eq!(body["project"], "late-project");
                        observations.lock().unwrap().push("inference".to_owned());
                        (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            "data: {\"response\":{\"responseId\":\"late\",\"modelVersion\":\"gemini-2.5-pro\",\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":1,\"candidatesTokenCount\":1,\"totalTokenCount\":2}}}\n\n",
                        )
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let token_endpoint = Url::parse(&format!("http://{address}/token")).unwrap();
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("agy-missing-project.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new_with_oauth_refresh_endpoints(
        database,
        ADMIN_KEY,
        STORAGE_KEY,
        false,
        token_endpoint.clone(),
        token_endpoint,
    )
    .await
    .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let expiry_ms = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600)
        * 1000;
    let mut ids = Vec::new();
    for (access, refresh) in [
        ("agy-byop-access", "agy-byop-refresh"),
        ("agy-late-access", "agy-late-refresh"),
    ] {
        let response = client
            .post(format!("{base}/api/providers/agy-auth/import"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "source":{"kind":"json","json":{"token":{
                    "access_token":access,
                    "refresh_token":refresh,
                    "token_type":"Bearer",
                    "expiry_date":expiry_ms
                },"auth_method":"consumer"}}
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        ids.push(body["connection"]["id"].as_str().unwrap().to_owned());
    }
    let (byop, late) = (ids[0].clone(), ids[1].clone());
    let issues = || {
        let client = client.clone();
        let base = base.clone();
        async move {
            let listed: serde_json::Value = client
                .get(format!("{base}/api/admin/providers"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            listed["providers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|provider| {
                    (
                        provider["id"].as_str().unwrap().to_owned(),
                        provider["antigravity_project_issue"].clone(),
                    )
                })
                .collect::<std::collections::HashMap<_, _>>()
        }
    };

    // The operator sees why each account cannot serve.
    let before = issues().await;
    assert_eq!(before[&byop]["error_code"], "missing_project_id");
    assert_eq!(before[&byop]["reason"], "requires_manual_project");
    assert!(before[&byop]["message"]
        .as_str()
        .unwrap()
        .contains("(BYOP)"));
    assert_eq!(before[&late]["error_code"], "missing_project_id");
    assert_eq!(before[&late]["reason"], "discovery_failed");

    let combo = |id: &'static str, targets: Vec<String>| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let targets = targets
                .into_iter()
                .map(|provider_id| serde_json::json!({"provider_id":provider_id,"model":"gemini-2.5-pro"}))
                .collect::<Vec<_>>();
            let response = client
                .put(format!("{base}/api/admin/combos/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "protocol":"antigravity",
                    "strategy":"priority",
                    "fallback":true,
                    "targets":targets,
                    "enabled":true
                }))
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    };
    let ask = |model: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            client
                .post(format!("{base}/v1/antigravity"))
                .bearer_auth(CLIENT_KEY)
                .json(&serde_json::json!({
                    "model":model,
                    "request":{"contents":[{"role":"user","parts":[{"text":"hello"}]}]}
                }))
                .send()
                .await
                .unwrap()
        }
    };

    // Bring your own project: the legacy 422 gcp_project_required, and no
    // upstream call.
    combo("byop-route", vec![byop.clone()]).await;
    let refused = ask("byop-route").await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let refused: serde_json::Value = refused.json().await.unwrap();
    assert_eq!(refused["error"]["code"], "gcp_project_required");
    assert_eq!(refused["error"]["type"], "gcp_project_required");
    assert!(refused["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("GCP_PROJECT_REQUIRED:"));

    // A project Google has now is discovered at request time, used and kept.
    combo("late-route", vec![late.clone()]).await;
    let served = ask("late-route").await;
    assert_eq!(served.status(), StatusCode::OK);
    assert!(served.text().await.unwrap().contains("finishReason"));
    let after = issues().await;
    assert!(after[&late].is_null(), "{}", after[&late]);
    assert_eq!(after[&byop]["reason"], "requires_manual_project");

    // The account without a project is skipped for one that serves.
    combo("mixed-route", vec![byop.clone(), late.clone()]).await;
    let mixed = ask("mixed-route").await;
    assert_eq!(mixed.status(), StatusCode::OK);
    assert!(mixed.text().await.unwrap().contains("finishReason"));
    assert_eq!(
        observations.lock().unwrap().as_slice(),
        [
            "load:agy-byop-access",
            "load:agy-late-access",
            "load:agy-byop-access",
            "load:agy-late-access",
            "inference",
            "load:agy-byop-access",
            "inference",
        ]
    );

    gateway_task.abort();
    upstream_task.abort();
}
