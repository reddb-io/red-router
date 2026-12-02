// Document OCR (legacy `/v1/ocr`): a Mistral chat account serves the Mistral
// OCR API beside its chat endpoint with the validated body and the model id,
// the other OCR providers find no credentials, and the legacy checks answer
// their 400s. `/v1/multimodal-embeddings` answers like `/v1/embeddings`.
#[tokio::test]
async fn mistral_chat_accounts_serve_document_ocr() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("ocr.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    type Seen = Arc<Mutex<Vec<(Option<String>, serde_json::Value)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    let app = Router::new().route(
        "/v1/ocr",
        post(move |headers: HeaderMap, body: Bytes| {
            let seen = recorded.clone();
            async move {
                let key = headers
                    .get("authorization")
                    .map(|value| value.to_str().unwrap().to_owned());
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let rejected = body["document"]["document_url"] == "https://docs.example/bad.pdf";
                seen.lock().unwrap().push((key, body));
                if rejected {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({"message":"bad document"})),
                    )
                } else {
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({"pages":[{"index":0,"markdown":"hello"}]})),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/mistral-1"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"mistral",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"mistral-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "ocr-key-123456789012345678901234567890";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/ocr"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"ocr","api_key":key}))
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
            (status, answer.json::<serde_json::Value>().await.unwrap())
        }
    };

    let (status, pages) = post_json(
        "/v1/ocr",
        serde_json::json!({
            "document":{"type":"document_url","document_url":" https://docs.example/a.pdf "},
            "include_image_base64":false
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pages}");
    assert_eq!(pages["pages"][0]["markdown"], "hello");
    let (status, rejected) = post_json(
        "/v1/ocr",
        serde_json::json!({
            "model":"mistral/mistral-ocr-latest",
            "document":{"document_url":"https://docs.example/bad.pdf"}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{rejected}");
    for (body, message) in [
        (
            serde_json::json!({"document":{"type":"document_url"}}),
            "Invalid request",
        ),
        (
            serde_json::json!({"model":"azure-document-intelligence/prebuilt-read","document":"https://docs.example/a.pdf"}),
            "No credentials for provider: azure-document-intelligence",
        ),
        (
            serde_json::json!({"model":"unknown-ocr","document":"https://docs.example/a.pdf"}),
            "No OCR provider found for model \"unknown-ocr\". Available: mistral, azure-document-intelligence, vertex-deepseek-ocr",
        ),
    ] {
        let (status, answer) = post_json("/v1/ocr", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"]["message"], message);
    }
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].0.as_deref(), Some("Bearer mistral-secret"));
    assert_eq!(
        seen[0].1,
        serde_json::json!({
            "document":{"type":"document_url","document_url":"https://docs.example/a.pdf"},
            "include_image_base64":false,
            "model":"mistral-ocr-latest"
        })
    );
    assert_eq!(seen[1].1["model"], "mistral-ocr-latest");

    // The Jina-style alias answers exactly like /v1/embeddings.
    let request = serde_json::json!({"model":"nowhere/embed","input":"a"});
    let direct = post_json("/v1/embeddings", request.clone()).await;
    let alias = post_json("/v1/multimodal-embeddings", request).await;
    assert_eq!(alias.0, direct.0);
    assert_eq!(alias.1["error"]["message"], direct.1["error"]["message"]);

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
