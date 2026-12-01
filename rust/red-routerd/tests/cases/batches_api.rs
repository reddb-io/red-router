// Legacy `/v1/batches`: a batch reads its JSONL input file, runs every line
// through the proxy as the client key that created it, and writes the
// answers and the failures to `batch_output` files; a finished batch cannot
// be cancelled, another key cannot see it, and an unserved endpoint or a
// foreign input file is refused.
#[tokio::test]
async fn a_batch_runs_its_lines_as_its_key_and_writes_output_files() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("batches-api.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let seen = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let captured = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let captured = captured.clone();
            async move {
                captured.lock().unwrap().push(body.clone());
                if body["messages"][0]["content"] == "fail" {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({"error":{"message":"bad input","type":"invalid_request_error"}})),
                    );
                }
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "id":"chat-1","object":"chat.completion","model":"model-1",
                        "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/batch-account"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"provider":"batch-api","upstream_url":upstream,"api_key":"batch-secret"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let owner = "batch-owner-key-12345678901234567";
    let stranger = "batch-stranger-key-123456789012345";
    for (id, secret) in [("batch-owner", owner), ("batch-stranger", stranger)] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "label":id,"api_key":secret,"scopes":["inference:chat"],
                    "allowed_models":["batch-api/model-1"]
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let line = |custom_id: &str, content: &str| {
        serde_json::json!({
            "custom_id":custom_id,"method":"POST","url":"/v1/chat/completions",
            "body":{"model":"batch-api/model-1","messages":[{"role":"user","content":content}],"stream":true}
        })
        .to_string()
    };
    let input = format!("{}\n{}\n", line("good", "hello"), line("bad", "fail"));
    let body = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"input.jsonl\"\r\nContent-Type: application/jsonl\r\n\r\n{input}\r\n--b\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nbatch\r\n--b--\r\n"
    );
    let uploaded: serde_json::Value = client
        .post(format!("{base}/v1/files"))
        .bearer_auth(owner)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
        .body(body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let input_file = uploaded["id"].as_str().unwrap().to_owned();
    let create = |key: &'static str, body: serde_json::Value| {
        client
            .post(format!("{base}/v1/batches"))
            .bearer_auth(key)
            .json(&body)
            .send()
    };
    // A foreign input file and an unserved endpoint are refused.
    let foreign = create(
        stranger,
        serde_json::json!({"input_file_id":input_file,"endpoint":"/v1/chat/completions","completion_window":"24h"}),
    )
    .await
    .unwrap();
    assert_eq!(foreign.status(), StatusCode::BAD_REQUEST);
    assert!(foreign
        .text()
        .await
        .unwrap()
        .contains("Input file not found"));
    let unserved = create(
        owner,
        serde_json::json!({"input_file_id":input_file,"endpoint":"/v1/moderations","completion_window":"24h"}),
    )
    .await
    .unwrap();
    assert_eq!(unserved.status(), StatusCode::BAD_REQUEST);

    let created = create(
        owner,
        serde_json::json!({
            "input_file_id":input_file,"endpoint":"/v1/chat/completions","completion_window":"24h",
            "metadata":{"team":"red"}
        }),
    )
    .await
    .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let created: serde_json::Value = created.json().await.unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("batch_") && id.len() == 30, "{id}");
    assert_eq!(created["object"], "batch");
    assert_eq!(created["metadata"], serde_json::json!({"team":"red"}));

    let finished = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let batch: serde_json::Value = client
                .get(format!("{base}/v1/batches/{id}"))
                .bearer_auth(owner)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if batch["status"] == "completed" || batch["status"] == "failed" {
                break batch;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the batch did not finish");
    assert_eq!(finished["status"], "completed", "{finished}");
    assert_eq!(
        finished["request_counts"],
        serde_json::json!({"total":2,"completed":1,"failed":1})
    );
    assert_eq!(finished["model"], "model-1");
    assert_eq!(finished["usage"]["input_tokens"], 3);
    assert!(finished["completed_at"].as_i64().is_some());

    // Every line went upstream as a non-streamed request.
    let bodies = seen.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    assert!(bodies.iter().all(|body| body["stream"] == false));

    let download = |file_id: String| {
        client
            .get(format!("{base}/v1/files/{file_id}/content"))
            .bearer_auth(owner)
            .send()
    };
    let output = download(finished["output_file_id"].as_str().unwrap().to_owned())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let output: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
    assert_eq!(output["custom_id"], "good");
    assert_eq!(output["response"]["status_code"], 200);
    assert_eq!(
        output["response"]["body"]["choices"][0]["message"]["content"],
        "ok"
    );
    let errors = download(finished["error_file_id"].as_str().unwrap().to_owned())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let errors: serde_json::Value = serde_json::from_str(errors.trim()).unwrap();
    assert_eq!(errors["custom_id"], "bad");
    assert_eq!(errors["response"]["status_code"], 400);

    // The output files belong to the batch owner.
    let listed: serde_json::Value = client
        .get(format!("{base}/v1/files?purpose=batch_output"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["total_count"], 2);

    // Lists and reads are owner scoped; a finished batch cannot be cancelled.
    let mine: serde_json::Value = client
        .get(format!("{base}/v1/batches"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mine["total_count"], 1);
    assert_eq!(mine["data"][0]["id"], id.as_str());
    assert_eq!(
        client
            .get(format!("{base}/v1/batches/{id}"))
            .bearer_auth(stranger)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let cancel = client
        .post(format!("{base}/v1/batches/{id}/cancel"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap();
    assert_eq!(cancel.status(), StatusCode::BAD_REQUEST);
    assert!(cancel
        .text()
        .await
        .unwrap()
        .contains("is already completed"));
    let bad_limit = client
        .get(format!("{base}/v1/batches?limit=101"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_limit.status(), StatusCode::BAD_REQUEST);

    // The completed batch and the files only it names are swept for its key
    // alone; another key sweeps nothing.
    let sweep = |key: &'static str| {
        client
            .delete(format!("{base}/v1/batches/delete-completed"))
            .bearer_auth(key)
            .send()
    };
    let nothing: serde_json::Value = sweep(stranger).await.unwrap().json().await.unwrap();
    assert_eq!(
        nothing,
        serde_json::json!({"deleted":true,"deletedBatches":0,"deletedFiles":0,"hasMore":false})
    );
    let swept: serde_json::Value = sweep(owner).await.unwrap().json().await.unwrap();
    assert_eq!(
        swept,
        serde_json::json!({"deleted":true,"deletedBatches":1,"deletedFiles":3,"hasMore":false})
    );
    assert_eq!(
        client
            .get(format!("{base}/v1/batches/{id}"))
            .bearer_auth(owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(format!("{base}/v1/files/{input_file}"))
            .bearer_auth(owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    gateway_task.abort();
    upstream_task.abort();
}
