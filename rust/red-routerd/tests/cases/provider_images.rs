// Legacy `POST /v1/providers/{provider}/images/generations`: an unknown image
// provider, an unreadable or invalid body and a model of another provider
// are refused with the legacy messages; an anonymous caller is refused by
// the client key check before the provider match.
#[tokio::test]
async fn provider_scoped_image_generation_checks_the_provider() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("provider-images.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let issued: serde_json::Value = client
        .post(format!("{base}/api/admin/client-keys"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"label":"Images client","scopes":["inference:chat"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();
    let post = |provider: &str, bearer: Option<&str>, body: String| {
        let mut request = client
            .post(format!("{base}/v1/providers/{provider}/images/generations"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            (
                status,
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        }
    };
    let cases = [
        (
            "anthropic",
            Some(key.as_str()),
            r#"{"model":"x","prompt":"p"}"#,
            StatusCode::BAD_REQUEST,
            "Unknown image provider: anthropic",
        ),
        (
            "openai",
            Some(key.as_str()),
            "{",
            StatusCode::BAD_REQUEST,
            "Invalid JSON body",
        ),
        (
            "openai",
            Some(key.as_str()),
            r#"{"model":"  ","prompt":"p"}"#,
            StatusCode::BAD_REQUEST,
            "Invalid request",
        ),
        (
            "openai",
            Some(key.as_str()),
            r#"{"model":"xai/grok-image","prompt":"p"}"#,
            StatusCode::BAD_REQUEST,
            "Model \"xai/grok-image\" does not belong to image provider \"openai\"",
        ),
    ];
    for (provider, bearer, body, status, message) in cases {
        let (actual_status, actual_message) = post(provider, bearer, body.to_owned()).await;
        assert_eq!(actual_status, status, "{provider} {body}");
        assert_eq!(actual_message, message, "{provider} {body}");
    }
    let (status, _) = post(
        "openai",
        None,
        r#"{"model":"xai/grok-image","prompt":"p"}"#.to_owned(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    gateway_task.abort();
}
