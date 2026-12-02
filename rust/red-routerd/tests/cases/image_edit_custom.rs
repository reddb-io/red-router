// Image edits on a custom OpenAI-compatible node (legacy
// `handleOpenAIImageEdit`, the last branch of the `/v1/images/edits` route):
// a `<node>/<model>` edit forwards the legacy multipart form to the node's
// `/images/edits` with the node account's key, within the key's connection
// grants, and takes one reference image.
#[tokio::test]
async fn a_custom_node_edits_images() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("edit-custom.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    // Each provider request: the credential, the content type and the body.
    type Seen = Arc<Mutex<Vec<(String, String, Vec<u8>)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    let app = Router::new().route(
        "/v1/images/edits",
        post(move |headers: HeaderMap, body: Bytes| {
            let seen = recorded.clone();
            async move {
                let text = |name: &str| {
                    headers
                        .get(name)
                        .map(|value| value.to_str().unwrap().to_owned())
                        .unwrap_or_default()
                };
                seen.lock().unwrap().push((
                    text("authorization"),
                    text("content-type"),
                    body.to_vec(),
                ));
                Json(serde_json::json!({"created":5,"data":[{"b64_json":"T1VU"}]}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let put = |path: &str, body: serde_json::Value| {
        let request = client
            .put(format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move { request.send().await.unwrap().status() }
    };
    assert_eq!(
        put(
            "/api/admin/provider-nodes/edit-node",
            serde_json::json!({
                "name":"Image gateway",
                "prefix":"image-gw",
                "protocol":"openai",
                "base_url":format!("http://{address}/v1")
            })
        )
        .await,
        StatusCode::OK
    );
    for account in ["edit-account", "other-account"] {
        assert_eq!(
            put(
                &format!("/api/admin/providers/{account}"),
                serde_json::json!({"node_id":"edit-node","api_key":format!("{account}-secret")})
            )
            .await,
            StatusCode::OK
        );
    }
    // An account of another provider, for a key that may not use the node.
    assert_eq!(
        put(
            "/api/admin/providers/unrelated",
            serde_json::json!({
                "provider":"openai",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"unrelated-secret"
            })
        )
        .await,
        StatusCode::OK
    );
    let granted = "custom-edit-key-123456789012345678901234";
    let elsewhere = "custom-edit-other-key-123456789012345678";
    for (id, key, grants) in [
        ("custom-edit", granted, serde_json::json!(["edit-account"])),
        (
            "custom-edit-other",
            elsewhere,
            serde_json::json!(["unrelated"]),
        ),
    ] {
        assert_eq!(
            put(
                &format!("/api/admin/client-keys/{id}"),
                serde_json::json!({
                    "label":id,"api_key":key,
                    "scopes":["inference:images"],"allowed_endpoints":["images"],
                    "allowed_provider_ids":grants
                })
            )
            .await,
            StatusCode::OK,
            "{id}"
        );
    }
    let edit = |key: &'static str, body: serde_json::Value| {
        let request = client
            .post(format!("{base}/v1/images/edits"))
            .bearer_auth(key)
            .json(&body);
        async move {
            let answer = request.send().await.unwrap();
            let status = answer.status();
            (status, answer.json::<serde_json::Value>().await.unwrap())
        }
    };

    // By the node's prefix and by its legacy id: the legacy multipart form
    // reaches the node's edits endpoint with the granted account's key.
    for requested in ["image-gw/edit-model", "edit-node/edit-model"] {
        let (status, edited) = edit(
            granted,
            serde_json::json!({
                "model":requested,"prompt":"make it blue","size":"1024x1024",
                "image":"data:image/jpeg;base64,AQID"
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(
            edited,
            serde_json::json!({"created":5,"data":[{"b64_json":"T1VU"}]})
        );
        let requests = std::mem::take(&mut *seen.lock().unwrap());
        assert_eq!(requests.len(), 1, "{requested}");
        let (credential, content_type, body) = &requests[0];
        assert_eq!(credential, "Bearer edit-account-secret");
        let boundary = content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let mut expected = Vec::new();
        for (name, value) in [
            ("model", "edit-model"),
            ("prompt", "make it blue"),
            ("size", "1024x1024"),
            ("n", "1"),
        ] {
            expected.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                )
                .as_bytes(),
            );
        }
        expected.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"image.png\"\r\nContent-Type: image/jpeg\r\n\r\n"
            )
            .as_bytes(),
        );
        expected.extend_from_slice(&[1, 2, 3]);
        expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        assert_eq!(body, &expected, "{requested}");
    }
    // One reference image, checked before the credentials.
    let (status, refused) = edit(
        granted,
        serde_json::json!({
            "model":"image-gw/edit-model","prompt":"make it blue",
            "images":["data:image/png;base64,AQID","data:image/png;base64,BAUG"]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "This image edit provider currently supports only one reference image"
    );
    // A key whose connection grants name no account of the node.
    let (status, refused) = edit(
        elsewhere,
        serde_json::json!({
            "model":"image-gw/edit-model","prompt":"make it blue",
            "image":"data:image/png;base64,AQID"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "No credentials for custom image provider: image-gw"
    );
    assert!(seen.lock().unwrap().is_empty());

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
