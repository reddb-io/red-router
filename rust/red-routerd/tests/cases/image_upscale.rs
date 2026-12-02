// Image upscaling (legacy `/v1/images/upscale`): Topaz Labs and Stability AI
// media accounts upscale a multipart or JSON source image with the legacy
// requests, only the accounts the key's connection grants allow serve it,
// the legacy checks answer their 400s, and an upscale is charged as one image
// under native usage accounting. A fal media account edits images with the
// FLUX.2 edit models within the same grants.
#[tokio::test]
async fn media_accounts_upscale_images_within_the_key_grants() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("upscale.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let pricing = sqlx::SqlitePool::connect(&url).await.unwrap();
    sqlx::query("INSERT INTO key_value(namespace,key,value) VALUES ('pricing','topaz',?)")
        .bind(r#"{"topaz-enhance":{"output_cost_per_image":0.08}}"#)
        .execute(&pricing)
        .await
        .unwrap();
    pricing.close().await;
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (route, credential header, body)
    type Seen = Arc<Mutex<Vec<(String, Option<String>, Vec<u8>)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    fn record(seen: &Seen, route: &str, credential: Option<&str>, body: &[u8]) {
        seen.lock().unwrap().push((
            route.to_owned(),
            credential.map(str::to_owned),
            body.to_vec(),
        ));
    }
    let (s1, s2, s3) = (seen.clone(), seen.clone(), seen.clone());
    type FalSeen = Arc<Mutex<Vec<(Option<String>, String)>>>;
    let fal_seen: FalSeen = Arc::new(Mutex::new(Vec::new()));
    let s4 = fal_seen.clone();
    let app = Router::new()
        .route(
            "/t1/image/v1/enhance",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = s1.clone();
                async move {
                    let key = headers.get("x-api-key").map(|v| v.to_str().unwrap());
                    record(&seen, "POST topaz-1", key, &body);
                    ([("content-type", "image/png")], Bytes::from_static(b"one"))
                }
            }),
        )
        .route(
            "/t2/image/v1/enhance",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = s2.clone();
                async move {
                    let key = headers.get("x-api-key").map(|v| v.to_str().unwrap());
                    record(&seen, "POST topaz-2", key, &body);
                    ([("content-type", "image/png")], Bytes::from_static(b"out"))
                }
            }),
        )
        .route(
            "/s/v2beta/stable-image/upscale/fast",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = s3.clone();
                async move {
                    let key = headers.get("authorization").map(|v| v.to_str().unwrap());
                    record(&seen, "POST stability fast", key, &body);
                    Json(serde_json::json!({"image":"QUJD","seed":1,"finish_reason":"SUCCESS"}))
                }
            }),
        )
        .route(
            "/fal/fal-ai/flux-2-pro/edit",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = s4.clone();
                async move {
                    let key = headers
                        .get("authorization")
                        .map(|v| v.to_str().unwrap().to_owned());
                    seen.lock()
                        .unwrap()
                        .push((key, String::from_utf8(body.to_vec()).unwrap()));
                    Json(serde_json::json!({"images":[{"b64_json":"RURJVA=="}],"created":5}))
                }
            }),
        );
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider, path, key) in [
        ("topaz-1", "topaz", "t1", "topaz-one"),
        ("topaz-2", "topaz", "t2", "topaz-two"),
        ("stab-1", "stability-ai", "s", "stability-secret"),
        ("fal-1", "fal-ai", "fal", "fal-secret"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":format!("http://{address}/{path}"),
                    "api_key":key
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{id}"
        );
    }
    let images_key = "upscale-key-12345678901234567890123456";
    let video_key = "upscale-video-key-1234567890123456789012";
    let edits_key = "upscale-edits-key-1234567890123456789012";
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/edits"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"edits","api_key":edits_key,
                "allowed_endpoints":["images"],
                "scopes":["inference:images"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for (id, key, endpoint) in [
        ("upscale", images_key, "images"),
        ("upscale-video", video_key, "video"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "label":id,"api_key":key,
                    "allowed_endpoints":[endpoint],
                    "scopes":[format!("inference:{endpoint}")],
                    "allowed_provider_ids":["topaz-2","stab-1"],
                    "max_tokens_per_minute":80,
                    "max_tokens_per_day":100,
                    "reservation_tokens":10
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let upscale = |key: &'static str, body: serde_json::Value| {
        let request = client
            .post(format!("{base}/v1/images/upscale"))
            .bearer_auth(key)
            .json(&body);
        async move {
            let answer = request.send().await.unwrap();
            let status = answer.status();
            (status, answer.json::<serde_json::Value>().await.unwrap())
        }
    };
    // A 100x50 PNG header.
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    png.extend_from_slice(&13_u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&100_u32.to_be_bytes());
    png.extend_from_slice(&50_u32.to_be_bytes());
    png.extend_from_slice(&[0; 9]);

    let (status, refused) = upscale(
        video_key,
        serde_json::json!({"model":"topaz/topaz-enhance","image":"QUJD"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "Endpoint category \"images\" is not allowed for this API key"
    );
    for (body, message) in [
        (
            serde_json::json!({"model":"topaz/topaz-enhance","response_format":"png"}),
            "Invalid request",
        ),
        (
            serde_json::json!({"model":"mystery","image":"QUJD"}),
            "Invalid upscale model: mystery. Use format: provider/model (e.g. adobe-firefly/topaz-bloom).",
        ),
        (
            serde_json::json!({"model":"topaz/nope","image":"QUJD"}),
            "Unsupported upscale model for topaz: nope. Available: topaz-enhance.",
        ),
        (
            serde_json::json!({"model":"topaz/topaz-enhance"}),
            "A source image is required for upscaling. Send \"image\" or \"image_url\" (data URL, http(s) URL, or a multipart file part).",
        ),
        (
            serde_json::json!({"model":"stability-ai/conservative","image":"QUJD"}),
            "Upscale model stability-ai/conservative requires a prompt describing the image.",
        ),
        (
            serde_json::json!({"model":"firefly/topaz-bloom","image":"QUJD"}),
            "No credentials for upscale provider: adobe-firefly",
        ),
    ] {
        let (status, answer) = upscale(images_key, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"]["message"], message);
    }

    // A multipart upload reaches only the granted Topaz account.
    let boundary = "upscale-boundary";
    let mut form = Vec::new();
    form.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ntopaz/topaz-enhance\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"factor\"\r\n\r\n2\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n").as_bytes(),
    );
    form.extend_from_slice(&png);
    form.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let answer = client
        .post(format!("{base}/v1/images/upscale"))
        .bearer_auth(images_key)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(form)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let topaz: serde_json::Value = answer.json().await.unwrap();
    assert_eq!(
        topaz["data"],
        serde_json::json!([{"url":"data:image/png;base64,b3V0"}])
    );
    assert_eq!(
        topaz["upscale"],
        serde_json::json!({"provider":"topaz","model":"topaz-enhance","factor":2,"width":200,"height":100})
    );
    let (status, stability) = upscale(
        images_key,
        serde_json::json!({"model":"stability-ai/fast","image":"QUJD","response_format":"b64_json"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{stability}");
    assert_eq!(stability["data"], serde_json::json!([{"b64_json":"QUJD"}]));
    assert_eq!(stability["upscale"]["seed"], 1);

    let seen = seen.lock().unwrap().clone();
    let routes: Vec<&str> = seen.iter().map(|(route, _, _)| route.as_str()).collect();
    assert_eq!(routes, ["POST topaz-2", "POST stability fast"]);
    assert_eq!(seen[0].1.as_deref(), Some("topaz-two"));
    let topaz_body = String::from_utf8_lossy(&seen[0].2);
    for field in [
        "name=\"output_format\"\r\n\r\npng\r\n",
        "name=\"output_width\"\r\n\r\n200\r\n",
        "name=\"output_height\"\r\n\r\n100\r\n",
        "name=\"image\"; filename=\"image\"\r\nContent-Type: image/png\r\n",
    ] {
        assert!(topaz_body.contains(field), "{field}: {topaz_body}");
    }
    assert_eq!(seen[1].1.as_deref(), Some("Bearer stability-secret"));

    // The Topaz upscale is charged one image at $0.08; Stability has no price.
    let audit = sqlx::SqlitePool::connect(&url).await.unwrap();
    let ledger: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT provider, model, search_units, amount_microusd FROM redrouter_usage_ledger WHERE key_id='upscale' AND usage_kind='image' ORDER BY provider",
    )
    .fetch_all(&audit)
    .await
    .unwrap();
    assert_eq!(
        ledger,
        [
            ("stability-ai".to_owned(), "fast".to_owned(), 1, 0),
            ("topaz".to_owned(), "topaz-enhance".to_owned(), 1, 80_000),
        ]
    );
    audit.close().await;

    // fal edits: the grants leave no fal account for the upscale key.
    let edit = |key: &'static str| {
        let request = client
            .post(format!("{base}/v1/images/edits"))
            .bearer_auth(key)
            .json(&serde_json::json!({
                "model":"fal-ai/fal-ai/flux-2-pro",
                "prompt":"make it blue",
                "image":"data:image/png;base64,QUJD",
                "size":"1024x768"
            }));
        async move {
            let answer = request.send().await.unwrap();
            let status = answer.status();
            (status, answer.json::<serde_json::Value>().await.unwrap())
        }
    };
    let (status, refused) = edit(images_key).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "No credentials for provider: fal-ai"
    );
    let (status, edited) = edit(edits_key).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(
        edited,
        serde_json::json!({
            "created":5,
            "data":[{"b64_json":"RURJVA==","revised_prompt":"make it blue"}]
        })
    );
    let fal_seen = fal_seen.lock().unwrap().clone();
    assert_eq!(
        fal_seen,
        [(
            Some("Key fal-secret".to_owned()),
            r#"{"prompt":"make it blue","image_urls":["data:image/png;base64,QUJD"],"image_size":"landscape_4_3","output_format":"png","sync_mode":true,"num_images":1}"#.to_owned()
        )]
    );

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}

// Legacy `getProviderCredentialsWithQuotaPreflight` on the upscale route:
// with every account the key may use cooling down the route answers the
// rate-limited 429 without calling the provider, and a key whose grants admit
// no account still finds no credentials.
#[tokio::test]
async fn a_cooling_upscale_account_is_rate_limited() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("upscale-429.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider) in [("topaz-cool", "topaz"), ("stab-free", "stability-ai")] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":"http://127.0.0.1:9/unreachable",
                    "api_key":"secret"
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{id}"
        );
    }
    let open_key = "upscale-open-key-123456789012345678901234";
    let narrow_key = "upscale-narrow-key-1234567890123456789012";
    for (id, key, granted) in [
        ("open", open_key, None),
        ("narrow", narrow_key, Some("stab-free")),
    ] {
        let mut body = serde_json::json!({"label":id,"api_key":key});
        if let Some(granted) = granted {
            body["allowed_provider_ids"] = serde_json::json!([granted]);
        }
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    gateway_task.abort();
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let until = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 3_600_000;
    sqlx::query("INSERT INTO redrouter_provider_availability (provider_id,cooldown_until_unix_ms,backoff_level,last_status,model_lockouts_json,revision) VALUES ('topaz-cool',?,1,429,'[]',1) ON CONFLICT (provider_id) DO UPDATE SET cooldown_until_unix_ms=excluded.cooldown_until_unix_ms,backoff_level=1,last_status=429")
        .bind(i64::try_from(until).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let upscale = |key: &'static str| {
        let request = client
            .post(format!("{base}/v1/images/upscale"))
            .bearer_auth(key)
            .json(&serde_json::json!({"model":"topaz/topaz-enhance","image":"QUJD"}));
        async move {
            let answer = request.send().await.unwrap();
            let status = answer.status();
            let retry_after = answer.headers().get("retry-after").is_some();
            let body: serde_json::Value = answer.json().await.unwrap();
            (status, retry_after, body)
        }
    };
    let (status, retry_after, body) = upscale(open_key).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(retry_after);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("[topaz] All accounts rate limited (reset after "),
        "{body}"
    );
    let (status, _, body) = upscale(narrow_key).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"]["message"],
        "No credentials for upscale provider: topaz"
    );

    gateway_task.abort();
    database.close().await.unwrap();
}
