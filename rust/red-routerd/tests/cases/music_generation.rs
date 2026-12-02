// Music generation (legacy `/v1/music/generations`): KIE and fal media
// accounts and a MiniMax chat account generate music with the legacy
// requests, a key needs the `music` endpoint category, unknown models and
// providers without an account answer the legacy 400s, and a generation is
// charged per requested audio second under native usage accounting.
#[tokio::test]
async fn media_accounts_generate_music_and_charge_audio_seconds() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("music.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let pricing = sqlx::SqlitePool::connect(&url).await.unwrap();
    sqlx::query("INSERT INTO key_value(namespace,key,value) VALUES ('pricing','kie',?)")
        .bind(r#"{"suno-v4.0":{"input_cost_per_second":0.01}}"#)
        .execute(&pricing)
        .await
        .unwrap();
    pricing.close().await;
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    // (route, authorization, body)
    type Seen = Arc<Mutex<Vec<(String, Option<String>, String)>>>;
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    fn record(seen: &Seen, route: &str, headers: &HeaderMap, body: &[u8]) {
        let value = headers
            .get("authorization")
            .map(|value| value.to_str().unwrap().to_owned());
        seen.lock().unwrap().push((
            route.to_owned(),
            value,
            String::from_utf8(body.to_vec()).unwrap(),
        ));
    }
    let (s1, s2, s3, s4) = (seen.clone(), seen.clone(), seen.clone(), seen.clone());
    let app = Router::new()
        .route(
            "/kie/api/v1/generate",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = s1.clone();
                async move {
                    record(&seen, "POST kie generate", &headers, &body);
                    Json(serde_json::json!({"code":200,"data":{"taskId":"k1"}}))
                }
            }),
        )
        .route(
            "/kie/api/v1/generate/record-info",
            get(move |headers: HeaderMap, uri: axum::http::Uri| {
                let seen = s2.clone();
                async move {
                    let route = format!("GET kie {}", uri.query().unwrap_or_default());
                    record(&seen, &route, &headers, b"");
                    Json(serde_json::json!({"data":{
                        "status":"SUCCESS",
                        "response":{"sunoData":[{"audioUrl":"https://cdn.example/s.mp3"}]}
                    }}))
                }
            }),
        )
        .route(
            "/fal/fal-ai/ace-step",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = s3.clone();
                async move {
                    record(&seen, "POST fal", &headers, &body);
                    Json(serde_json::json!({
                        "created":1700000000,
                        "audio":{"url":"https://cdn.example/a.wav"}
                    }))
                }
            }),
        )
        .route(
            "/v1/music_generation",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = s4.clone();
                async move {
                    record(&seen, "POST minimax", &headers, &body);
                    Json(serde_json::json!({
                        "data":{"status":2,"audio":"4869"},
                        "base_resp":{"status_code":0}
                    }))
                }
            }),
        );
    let provider_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, provider, path, key) in [
        ("kie-1", "kie", "kie", "kie-secret"),
        ("fal-1", "fal-ai", "fal", "fal-secret"),
        (
            "minimax-1",
            "minimax",
            "minimax/v1/chat/completions",
            "minimax-secret",
        ),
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
            "{provider}"
        );
    }
    let music_key = "music-key-1234567890123456789012345678";
    let video_key = "music-video-key-12345678901234567890123";
    for (id, key, endpoint) in [
        ("music", music_key, "music"),
        ("music-video", video_key, "video"),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/client-keys/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "label":id,"api_key":key,
                    "allowed_endpoints":[endpoint],
                    "scopes":[format!("inference:{endpoint}")],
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
    let generate = |key: &'static str, body: serde_json::Value| {
        let request = client
            .post(format!("{base}/v1/music/generations"))
            .bearer_auth(key)
            .json(&body);
        async move {
            let answer = request.send().await.unwrap();
            let status = answer.status();
            (status, answer.json::<serde_json::Value>().await.unwrap())
        }
    };

    let (status, refused) = generate(
        video_key,
        serde_json::json!({"model":"kie/suno-v4.0","prompt":"a song"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "Endpoint category \"music\" is not allowed for this API key"
    );
    let (status, missing) = generate(music_key, serde_json::json!({"model":"kie/suno-v4.0"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    assert_eq!(missing["error"]["message"], "Prompt is required");
    let (status, unknown) = generate(
        music_key,
        serde_json::json!({"model":"mystery","prompt":"a song"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{unknown}");
    assert_eq!(
        unknown["error"]["message"],
        "Invalid music model: mystery. Use format: provider/model"
    );
    let (status, vertex) = generate(
        music_key,
        serde_json::json!({"model":"vertex/lyria-002","prompt":"a song"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{vertex}");
    assert_eq!(
        vertex["error"]["message"],
        "No credentials for music provider: vertex"
    );

    let (status, kie) = generate(
        music_key,
        serde_json::json!({
            "model":"kie/suno-v4.0","prompt":"a song","duration":30,
            "callBackUrl":"https://hooks.example/kie","poll_interval_ms":1
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{kie}");
    assert_eq!(
        kie["data"],
        serde_json::json!([{"url":"https://cdn.example/s.mp3","format":"mp3"}])
    );
    let (status, fal) = generate(
        music_key,
        serde_json::json!({"model":"ace-step","prompt":"a song","duration":2,"lyrics":" la "}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{fal}");
    assert_eq!(
        fal,
        serde_json::json!({
            "created":1700000000,
            "data":[{"url":"https://cdn.example/a.wav","format":"wav"}]
        })
    );
    let (status, minimax) = generate(
        music_key,
        serde_json::json!({
            "model":"minimax/music-2.6","prompt":"a song","output_format":"hex","duration":1,
            "audio_setting":{"format":"WAV"}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{minimax}");
    assert_eq!(
        minimax["data"],
        serde_json::json!([{"b64_json":"SGk=","format":"wav"}])
    );

    let seen = seen.lock().unwrap().clone();
    let routes: Vec<&str> = seen.iter().map(|(route, _, _)| route.as_str()).collect();
    assert_eq!(
        routes,
        [
            "POST kie generate",
            "GET kie taskId=k1",
            "POST fal",
            "POST minimax"
        ]
    );
    assert_eq!(seen[0].1.as_deref(), Some("Bearer kie-secret"));
    assert_eq!(
        seen[0].2,
        r#"{"prompt":"a song","customMode":false,"instrumental":true,"model":"V4","callBackUrl":"https://hooks.example/kie"}"#
    );
    assert_eq!(seen[2].1.as_deref(), Some("Key fal-secret"));
    assert_eq!(seen[2].2, r#"{"tags":"a song","lyrics":"la","duration":5}"#);
    assert_eq!(seen[3].1.as_deref(), Some("Bearer minimax-secret"));
    assert_eq!(
        seen[3].2,
        r#"{"model":"music-2.6","stream":false,"output_format":"hex","prompt":"a song","audio_setting":{"format":"wav"}}"#
    );

    // The Suno track is charged its thirty seconds at $0.01; the others have
    // no price.
    let audit = sqlx::SqlitePool::connect(&url).await.unwrap();
    let ledger: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT provider, model, search_units, amount_microusd FROM redrouter_usage_ledger WHERE key_id='music' AND usage_kind='music' ORDER BY provider",
    )
    .fetch_all(&audit)
    .await
    .unwrap();
    assert_eq!(
        ledger,
        [
            ("fal-ai".to_owned(), "ace-step".to_owned(), 2, 0),
            ("kie".to_owned(), "suno-v4.0".to_owned(), 30, 300_000),
            ("minimax".to_owned(), "music-2.6".to_owned(), 1, 0),
        ]
    );
    audit.close().await;

    gateway_task.abort();
    provider_task.abort();
    database.close().await.unwrap();
}
