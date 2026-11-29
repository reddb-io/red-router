// Legacy /v1/images/edits for OpenRouter (handleOpenRouterImageEdit): a
// multipart upload or a JSON body with a data URL image goes to OpenRouter's
// unified Image API beside the account's chat URL as `input_references`,
// and the answer is reduced to {created, data}; the legacy field checks and
// the one-reference limit answer 400 without reaching the upstream.
#[tokio::test]
async fn an_openrouter_account_edits_an_uploaded_image_through_its_image_api() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("image-edits.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::<(Option<String>, serde_json::Value)>::new()));
    let observed = seen.clone();
    let app = Router::new().route(
        "/api/v1/images",
        post(
            move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let observed = observed.clone();
                async move {
                    observed.lock().unwrap().push((
                        headers
                            .get(header::AUTHORIZATION)
                            .map(|value| value.to_str().unwrap().to_owned()),
                        body,
                    ));
                    Json(serde_json::json!({
                        "created":0,"data":[{"b64_json":"AAAA"}],"usage":{"total_tokens":3}
                    }))
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/or"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openrouter",
                "upstream_url":format!("http://{address}/api/v1/chat/completions"),
                "api_key":"or-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let key = "image-edit-client-key-1234567890123";
    let model = "openrouter/black-forest-labs/flux.2-pro";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/image-edit"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Image edit","api_key":key,
                "scopes":["inference:images"],"allowed_endpoints":["images"],
                "allowed_models":[model],"allowed_provider_ids":["or"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    // (field name, optional (file name, content type), value)
    type Part<'a> = (&'a str, Option<(&'a str, &'a str)>, &'a str);
    let multipart = |parts: &[Part]| {
        let mut body = String::new();
        for (name, file, value) in parts {
            body.push_str("--edit-boundary\r\n");
            match file {
                Some((file_name, mime)) => body.push_str(&format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: {mime}\r\n\r\n"
                )),
                None => body.push_str(&format!(
                    "Content-Disposition: form-data; name=\"{name}\"\r\n\r\n"
                )),
            }
            body.push_str(value);
            body.push_str("\r\n");
        }
        body.push_str("--edit-boundary--\r\n");
        client
            .post(format!("{base}/v1/images/edits"))
            .bearer_auth(key)
            .header(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=edit-boundary",
            )
            .body(body)
            .send()
    };

    let response = multipart(&[
        ("prompt", None, " make the sky purple "),
        ("model", None, model),
        ("size", None, "1024x1024"),
        ("image", Some(("photo.jpg", "image/jpeg")), "JPEGDATA"),
    ])
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        answer["created"].as_u64().unwrap() > 1_000_000_000,
        "{text}"
    );
    assert_eq!(answer["data"], serde_json::json!([{"b64_json":"AAAA"}]));
    assert!(answer.get("usage").is_none(), "{text}");

    // A JSON body with a data URL image takes the same path.
    let json = client
        .post(format!("{base}/v1/images/edits"))
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model":model,"prompt":"add a moon",
            "images":[{"image_url":"data:image/png;base64,iVBORw=="}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(json.status(), StatusCode::OK);

    // The legacy checks answer 400 before any upstream call.
    let refused = |response: reqwest::Response, message: &'static str| async move {
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let text = response.text().await.unwrap();
        assert!(text.contains(message), "{text}");
    };
    refused(
        multipart(&[
            ("model", None, model),
            ("image", Some(("a.png", "image/png")), "x"),
        ])
        .await
        .unwrap(),
        "Missing required field: prompt",
    )
    .await;
    refused(
        multipart(&[("prompt", None, "p"), ("model", None, model)])
            .await
            .unwrap(),
        "Missing required field: image",
    )
    .await;
    refused(
        multipart(&[
            ("prompt", None, "p"),
            ("image", Some(("a.png", "image/png")), "x"),
        ])
        .await
        .unwrap(),
        "Missing required field: model",
    )
    .await;
    refused(
        client
            .post(format!("{base}/v1/images/edits"))
            .bearer_auth(key)
            .json(&serde_json::json!({
                "model":model,"prompt":"p","image":"https://example.com/a.png"
            }))
            .send()
            .await
            .unwrap(),
        "Invalid reference image",
    )
    .await;
    refused(
        client
            .post(format!("{base}/v1/images/edits"))
            .bearer_auth(key)
            .body("prompt=p")
            .send()
            .await
            .unwrap(),
        "Invalid request body. Send multipart/form-data or JSON with a data-URL image.",
    )
    .await;
    refused(
        multipart(&[
            ("prompt", None, "p"),
            ("model", None, model),
            ("image[]", Some(("a.png", "image/png")), "x"),
            ("image[]", Some(("b.png", "image/png")), "y"),
        ])
        .await
        .unwrap(),
        "This image edit provider currently supports only one reference image",
    )
    .await;

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].0.as_deref(), Some("Bearer or-secret"));
    assert_eq!(
        seen[0].1,
        serde_json::json!({
            "model":"black-forest-labs/flux.2-pro","prompt":"make the sky purple","n":1,
            "size":"1024x1024",
            "input_references":[{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,SlBFR0RBVEE="}}]
        })
    );
    assert_eq!(
        seen[1].1["input_references"][0]["image_url"]["url"],
        "data:image/png;base64,iVBORw=="
    );

    gateway_task.abort();
    provider_task.abort();
}
