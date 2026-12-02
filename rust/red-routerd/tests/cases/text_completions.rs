// Legacy `/v1/completions`: a text-completion body becomes a chat body for
// the chat path and the answer, JSON or SSE, comes back in the
// text-completion shape; batches serve `/v1/completions` and
// `/v1/videos/generations` lines like the other legacy batch endpoints.
#[tokio::test]
async fn completions_and_video_lines_are_served_directly_and_in_batches() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("completions.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let captured = seen.clone();
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<serde_json::Value>| {
                let captured = captured.clone();
                async move {
                    captured.lock().unwrap().push(body.clone());
                    if body["stream"] == true {
                        let chunk = |content: &str| {
                            serde_json::json!({
                                "id":"chunk-1","object":"chat.completion.chunk","created":5,"model":"gpt-4o-mini",
                                "choices":[{"index":0,"delta":{"content":content},"finish_reason":null}]
                            })
                        };
                        let body = format!(
                            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                            chunk("Hel"),
                            chunk("lo")
                        );
                        return ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response();
                    }
                    Json(serde_json::json!({
                        "id":"chat-1","object":"chat.completion","created":5,"model":"gpt-4o-mini",
                        "choices":[{"index":0,"message":{"role":"assistant","content":"Hello"},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/v1/videos/generations",
            post(|| async { Json(serde_json::json!({"request_id":"batch-video"})) }),
        )
        .route(
            "/v1/videos/{id}",
            get(|| async {
                Json(serde_json::json!({"status":"done","video":{"url":"https://cdn.example/batch.mp4"}}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider) in [("oa", "openai"), ("xa", "xai")] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":format!("http://{address}/v1/chat/completions"),
                    "api_key":"upstream-secret"
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let key = "completions-key-123456789012345678901234";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/completions"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Completions","api_key":key,
                "allowed_endpoints":["chat","video","files","batches"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // JSON: the prompt is sent as a user message, the answer is a text completion.
    let answer = client
        .post(format!("{base}/v1/completions"))
        .bearer_auth(key)
        .json(
            &serde_json::json!({"model":"openai/gpt-4o-mini","prompt":["Say","hi"],"max_tokens":5}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let answer: serde_json::Value = answer.json().await.unwrap();
    assert_eq!(answer["object"], "text_completion");
    assert_eq!(answer["model"], "openai/gpt-4o-mini");
    assert_eq!(
        answer["choices"],
        serde_json::json!([{"text":"Hello","index":0,"logprobs":null,"finish_reason":"stop"}])
    );
    assert_eq!(answer["usage"]["total_tokens"], 4);
    let sent = seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        sent["messages"],
        serde_json::json!([{"role":"user","content":"Say\nhi"}])
    );
    assert!(sent.get("prompt").is_none());
    assert_eq!(sent["max_tokens"], 5);

    // SSE: every data event is rewritten.
    let streamed = client
        .post(format!("{base}/v1/completions"))
        .bearer_auth(key)
        .json(&serde_json::json!({"model":"openai/gpt-4o-mini","prompt":"Say hi","stream":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status(), StatusCode::OK);
    let text = streamed.text().await.unwrap();
    let events: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|payload| *payload != "[DONE]")
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect();
    assert!(!events.is_empty(), "{text}");
    assert!(events.iter().all(
        |event| event["object"] == "text_completion" && event["model"] == "openai/gpt-4o-mini"
    ));
    let joined: String = events
        .iter()
        .filter_map(|event| event["choices"][0]["text"].as_str())
        .collect();
    assert_eq!(joined, "Hello");
    assert!(text.contains("data: [DONE]"), "{text}");

    async fn run_batch(
        client: &reqwest::Client,
        base: &str,
        key: &str,
        endpoint: &str,
        body: serde_json::Value,
    ) -> serde_json::Value {
        let line =
            serde_json::json!({"custom_id":"one","method":"POST","url":endpoint,"body":body});
        let upload = format!(
            "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"input.jsonl\"\r\nContent-Type: application/jsonl\r\n\r\n{line}\n\r\n--b\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nbatch\r\n--b--\r\n"
        );
        let uploaded: serde_json::Value = client
            .post(format!("{base}/v1/files"))
            .bearer_auth(key)
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
            .body(upload)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let created = client
            .post(format!("{base}/v1/batches"))
            .bearer_auth(key)
            .json(&serde_json::json!({
                "input_file_id":uploaded["id"],"endpoint":endpoint,"completion_window":"24h"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::OK, "{endpoint}");
        let id = created.json::<serde_json::Value>().await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let finished = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let batch: serde_json::Value = client
                    .get(format!("{base}/v1/batches/{id}"))
                    .bearer_auth(key)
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
            serde_json::json!({"total":1,"completed":1,"failed":0}),
            "{finished}"
        );
        let output = client
            .get(format!(
                "{base}/v1/files/{}/content",
                finished["output_file_id"].as_str().unwrap()
            ))
            .bearer_auth(key)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        serde_json::from_str(output.trim()).unwrap()
    }

    let completion = run_batch(
        &client,
        &base,
        key,
        "/v1/completions",
        serde_json::json!({"model":"openai/gpt-4o-mini","prompt":"Batch hi"}),
    )
    .await;
    assert_eq!(completion["response"]["status_code"], 200);
    assert_eq!(completion["response"]["body"]["object"], "text_completion");
    assert_eq!(
        completion["response"]["body"]["choices"][0]["text"],
        "Hello"
    );
    let sent = seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(sent["stream"], false);
    assert_eq!(sent["messages"][0]["content"], "Batch hi");

    let video = run_batch(
        &client,
        &base,
        key,
        "/v1/videos/generations",
        serde_json::json!({"model":"xai/grok-imagine-video","prompt":"a fox","poll_interval_ms":1}),
    )
    .await;
    assert_eq!(video["response"]["status_code"], 200);
    assert_eq!(
        video["response"]["body"]["data"],
        serde_json::json!([{"url":"https://cdn.example/batch.mp4","format":"mp4"}])
    );

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
