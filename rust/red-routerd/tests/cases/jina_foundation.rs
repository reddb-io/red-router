// A Jina AI account (legacy `jina-ai`, the Foundation API): one key embeds at
// its embeddings endpoint, reranks at `/rerank` beside it, and serves the
// legacy `/v1/classify` and `/v1/segment` routes with their checks, the
// provider's answer passed through and its failure in the legacy error body;
// with every account cooling down the routes answer the rate-limited 429.
#[tokio::test]
async fn a_jina_account_embeds_reranks_classifies_and_segments() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("jina.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (path, authorization, body)
    type Seen = Arc<Mutex<Vec<(String, Option<String>, serde_json::Value)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let app = Router::new().fallback(
        move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
            let seen = recorder.clone();
            async move {
                let body: serde_json::Value =
                    serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
                let rejected = body["labels"][0] == "bad";
                seen.lock().unwrap().push((
                    uri.path().to_owned(),
                    headers
                        .get("authorization")
                        .map(|value| value.to_str().unwrap().to_owned()),
                    body,
                ));
                match uri.path() {
                    "/v1/embeddings" => (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "object":"list","model":"jina-embeddings-v3",
                            "data":[{"object":"embedding","index":0,"embedding":[0.5]}],
                            "usage":{"prompt_tokens":2,"total_tokens":2}
                        })),
                    ),
                    "/v1/rerank" => (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "model":"jina-reranker-v3",
                            "results":[{"index":0,"relevance_score":0.9}],
                            "usage":{"total_tokens":4}
                        })),
                    ),
                    "/v1/classify" if rejected => (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({"detail":"x","error":"labels rejected"})),
                    ),
                    "/v1/classify" => (
                        StatusCode::OK,
                        Json(serde_json::json!({"data":[{"prediction":"pos","score":0.8}]})),
                    ),
                    _ => (
                        StatusCode::OK,
                        Json(serde_json::json!({"num_tokens":2,"chunks":["Hello"]})),
                    ),
                }
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let put_provider = |body: serde_json::Value| {
        let request = client
            .put(format!("{base}/api/admin/providers/jina-1"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move { request.send().await.unwrap().status() }
    };
    // The account owns its protocol and takes an embeddings endpoint.
    assert_eq!(
        put_provider(serde_json::json!({
            "provider":"jina-ai","upstream_url":format!("http://{address}/v1/embeddings"),
            "protocol":"openai","api_key":"jina-secret"
        }))
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put_provider(serde_json::json!({
            "provider":"jina-ai","upstream_url":format!("http://{address}/v1/rerank"),
            "api_key":"jina-secret"
        }))
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put_provider(serde_json::json!({
            "provider":"jina-ai","upstream_url":format!("http://{address}/v1/embeddings"),
            "api_key":"jina-secret"
        }))
        .await,
        StatusCode::OK
    );
    let key = "jina-client-key-1234567890123456789012345";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/jina-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Jina client","api_key":key}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let post_json = |path: &'static str, body: serde_json::Value| {
        let request = client
            .post(format!("{base}{path}"))
            .bearer_auth(key)
            .json(&body);
        async move {
            let answer = request.send().await.unwrap();
            let status = answer.status();
            let cors = answer
                .headers()
                .get("access-control-expose-headers")
                .is_some();
            let body: serde_json::Value = answer.json().await.unwrap();
            (status, body, cors)
        }
    };

    // Embeddings and rerank reach the same account.
    let (status, body, _) = post_json(
        "/v1/embeddings",
        serde_json::json!({"model":"jina-ai/jina-embeddings-v3","input":"hello"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["embedding"][0], 0.5);
    let (status, body, _) = post_json(
        "/v1/rerank",
        serde_json::json!({
            "model":"jina-ai/jina-reranker-v3","query":"q","documents":["a","b"]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["relevance_score"], 0.9);
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].0, "/v1/embeddings");
        assert_eq!(seen[0].1.as_deref(), Some("Bearer jina-secret"));
        assert_eq!(seen[1].0, "/v1/rerank");
        assert_eq!(seen[1].1.as_deref(), Some("Bearer jina-secret"));
        assert_eq!(seen[1].2["model"], "jina-reranker-v3");
        assert_eq!(seen[1].2["documents"], serde_json::json!(["a", "b"]));
    }

    // Classify: the validated body passes through; the answer comes back
    // with the open-sse CORS headers.
    let (status, body, cors) = post_json(
        "/v1/classify",
        serde_json::json!({
            "model":" jina-embeddings-v3 ","input":"  great  ","labels":[" pos ","neg"],"extra":1
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["prediction"], "pos");
    assert!(cors);
    assert_eq!(
        seen.lock().unwrap()[2],
        (
            "/v1/classify".to_owned(),
            Some("Bearer jina-secret".to_owned()),
            serde_json::json!({
                "model":"jina-embeddings-v3","input":"great","labels":["pos","neg"],"extra":1
            })
        )
    );
    // A provider failure is the legacy error body with its message.
    let (status, body, _) = post_json(
        "/v1/classify",
        serde_json::json!({"input":"x","labels":["bad"]}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["message"], "labels rejected");
    // Segment: beside a configured endpoint, `max_chunk_length` coerced.
    let (status, body, _) = post_json(
        "/v1/segment",
        serde_json::json!({"content":" Hello ","max_chunk_length":"100","return_chunks":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["chunks"][0], "Hello");
    assert_eq!(
        seen.lock().unwrap()[4],
        (
            "/v1/segment".to_owned(),
            Some("Bearer jina-secret".to_owned()),
            serde_json::json!({"content":"Hello","max_chunk_length":100,"return_chunks":true})
        )
    );
    // The legacy checks, before any provider call.
    for (path, body, message) in [
        (
            "/v1/classify",
            serde_json::json!({"input":"  "}),
            "Invalid request",
        ),
        (
            "/v1/classify",
            serde_json::json!({"input":"a","labels":[]}),
            "Invalid request",
        ),
        (
            "/v1/segment",
            serde_json::json!({"content":4}),
            "Invalid request",
        ),
        (
            "/v1/segment",
            serde_json::json!({"content":"a","max_chunk_length":0}),
            "Invalid request",
        ),
    ] {
        let (status, answer, _) = post_json(path, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {answer}");
        assert_eq!(answer["error"]["message"], message, "{path}");
    }
    let invalid = client
        .post(format!("{base}/v1/segment"))
        .bearer_auth(key)
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let invalid: serde_json::Value = invalid.json().await.unwrap();
    assert_eq!(invalid["error"]["message"], "Invalid JSON body");
    let options = client
        .request(reqwest::Method::OPTIONS, format!("{base}/v1/classify"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        options.headers()["access-control-allow-methods"],
        "POST, OPTIONS"
    );
    assert_eq!(seen.lock().unwrap().len(), 5);

    // With the only account cooling down, both routes are rate limited; the
    // account restored after a restart keeps its cooldown.
    gateway_task.abort();
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let until = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 3_600_000;
    sqlx::query("INSERT INTO redrouter_provider_availability (provider_id,cooldown_until_unix_ms,backoff_level,last_status,model_lockouts_json,revision) VALUES ('jina-1',?,1,429,'[]',1) ON CONFLICT (provider_id) DO UPDATE SET cooldown_until_unix_ms=excluded.cooldown_until_unix_ms,backoff_level=1,last_status=429")
        .bind(i64::try_from(until).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    for path in ["/v1/classify", "/v1/segment"] {
        let answer = client
            .post(format!("{base}{path}"))
            .bearer_auth(key)
            .json(&serde_json::json!({"input":"a","content":"a"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::TOO_MANY_REQUESTS, "{path}");
        let body: serde_json::Value = answer.json().await.unwrap();
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("[jina-ai] All accounts rate limited (reset after "),
            "{body}"
        );
    }
    assert_eq!(seen.lock().unwrap().len(), 5);

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
