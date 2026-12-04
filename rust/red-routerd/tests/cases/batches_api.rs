// Legacy `/v1/batches`: a batch reads its JSONL input file, runs every line
// through the proxy as the client key that created it, and writes the
// answers and the failures to `batch_output` files; a finished batch cannot
// be cancelled, another key cannot see it, and an unknown endpoint or a
// foreign input file is refused.
#[tokio::test]
async fn a_batch_runs_its_lines_as_its_key_and_writes_output_files() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("batches-api.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_batches_api(Backend::Sqlite, &url).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_files_and_batches_match_sqlite() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    let (backend, url) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => (Backend::Postgres, url),
        Err(_) => (
            Backend::ReddbRemote,
            std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("provide a disposable RedDB server"),
        ),
    };
    exercise_files_api(backend, &url).await;
    exercise_batches_api(backend, &url).await;
}

async fn exercise_batches_api(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let seen = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let captured = seen.clone();
    let release = Arc::new(tokio::sync::Notify::new());
    let released = release.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let captured = captured.clone();
            let released = released.clone();
            async move {
                captured.lock().unwrap().push(body.clone());
                if body["messages"][0]["content"] == "hold" {
                    released.notified().await;
                }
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
    // A foreign input file and an unknown endpoint are refused.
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
        serde_json::json!({"input_file_id":input_file,"endpoint":"/v1/audio/speech","completion_window":"24h"}),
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

    let reopened = ControlPlane::new(
        Arc::new(Database::connect(backend, url).await.unwrap()),
        ADMIN_KEY,
        STORAGE_KEY,
        true,
    )
    .await
    .unwrap();
    let (reopen_base, reopen_gateway) = gateway(reopened).await;
    let persisted: serde_json::Value = client
        .get(format!("{reopen_base}/v1/batches/{id}"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(persisted, finished);
    reopen_gateway.abort();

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

    // Cancel while one line is in flight. It may finish, but the second
    // line must not be sent to the upstream.
    let input = format!(
        "{}\n{}\n",
        line("first", "hold"),
        line("second", "never-send")
    );
    let form = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"cancel.jsonl\"\r\nContent-Type: application/jsonl\r\n\r\n{input}\r\n--b\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nbatch\r\n--b--\r\n"
    );
    let file: serde_json::Value = client
        .post(format!("{base}/v1/files"))
        .bearer_auth(owner)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
        .body(form)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let batch: serde_json::Value = create(
        owner,
        serde_json::json!({
            "input_file_id":file["id"],"endpoint":"/v1/chat/completions","completion_window":"24h"
        }),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    let pending = batch["id"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if seen
                .lock()
                .unwrap()
                .iter()
                .any(|body| body["messages"][0]["content"] == "hold")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("batch never dispatched its first line");
    let cancelled: serde_json::Value = client
        .post(format!("{base}/v1/batches/{pending}/cancel"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cancelled["status"], "cancelling");
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let batch: serde_json::Value = client
                .get(format!("{base}/v1/batches/{pending}"))
                .bearer_auth(owner)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            if batch["status"] == "cancelled" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("batch did not cancel");
    assert_eq!(
        seen.lock().unwrap().len(),
        3,
        "only one line from the cancelled batch may be sent"
    );

    // Recover with the second control plane after a worker was interrupted.
    // A persisted processing checkpoint is classified as interrupted and
    // the next line is dispatched once.
    const RECOVERY_ID: &str = "batch_recovery_fixture";
    seed_interrupted_batch(
        backend,
        url,
        file["id"].as_str().unwrap(),
        file["created_at"].as_i64().unwrap(),
    )
    .await;
    let control = ControlPlane::new(
        Arc::new(Database::connect(backend, url).await.unwrap()),
        ADMIN_KEY,
        STORAGE_KEY,
        true,
    )
    .await
    .unwrap();
    let state = ProxyState::new(
        "http://127.0.0.1:1/v1/chat/completions",
        CLIENT_KEY,
        "placeholder",
        true,
    )
    .await
    .unwrap()
    .with_control_plane(control);
    let recovery = tokio::spawn(red_routerd::control_plane::batches_api::resume_batches(
        state,
    ));
    let recovered = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let info: serde_json::Value = client
                .get(format!("{base}/v1/batches/{RECOVERY_ID}"))
                .bearer_auth(owner)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            if info["status"] == "completed" || info["status"] == "failed" {
                break info;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("interrupted batch was not recovered");
    recovery.abort();
    assert_eq!(recovered["status"], "completed", "{recovered}");
    assert_eq!(
        recovered["request_counts"],
        serde_json::json!({"total":2,"completed":1,"failed":1})
    );
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[3]["messages"][0]["content"], "never-send");
    }
    let error = download(recovered["error_file_id"].as_str().unwrap().to_owned())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let error: serde_json::Value = serde_json::from_str(&error).unwrap();
    assert_eq!(error["custom_id"], "first");
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("was interrupted"));

    gateway_task.abort();
    upstream_task.abort();
}

async fn seed_interrupted_batch(backend: Backend, url: &str, input_file: &str, created_at: i64) {
    let red = backend == Backend::ReddbRemote;
    let created_column = if red { "recorded_at" } else { "created_at" };
    let batch = format!(
        "INSERT INTO redrouter_batches (id,owner,tenant_id,endpoint,completion_window,status,input_file_id,{created_column},total,completed,failed) VALUES ('batch_recovery_fixture','batch-owner','red','/v1/chat/completions','24h','in_progress',$1,{created_at},2,0,0)"
    );
    let checkpoint = if red {
        format!("INSERT INTO redrouter_batch_items (record_id,batch_id,line_number,custom_id,status,recorded_at,checkpoint_at) VALUES ('batch_recovery_fixture:1','batch_recovery_fixture',1,'first','processing',{created_at},{created_at})")
    } else {
        format!("INSERT INTO redrouter_batch_items (batch_id,line_number,custom_id,status,created_at,updated_at) VALUES ('batch_recovery_fixture',1,'first','processing',{created_at},{created_at})")
    };
    let lease = "INSERT INTO redrouter_batch_workers (batch_id,holder,lease_until) VALUES ('batch_recovery_fixture','expired-worker',1)";
    if red {
        let url = Url::parse(url).unwrap();
        let options = reddb_client::redwire::ConnectOptions::new(
            url.host_str().unwrap(),
            url.port().unwrap(),
        );
        let mut db = reddb_client::redwire::RedWireClient::connect(options)
            .await
            .unwrap();
        db.query_with(&batch, &[reddb_client::Value::Text(input_file.to_owned())])
            .await
            .unwrap();
        db.query_with(&checkpoint, &[]).await.unwrap();
        db.query_with(lease, &[]).await.unwrap();
        db.close().await.unwrap();
    } else {
        let pool = sqlx::AnyPool::connect(url).await.unwrap();
        sqlx::query(&batch)
            .bind(input_file)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(&checkpoint).execute(&pool).await.unwrap();
        sqlx::query(lease).execute(&pool).await.unwrap();
        pool.close().await;
    }
}
