// A rejected validation attempt is part of the same logical call. Only the
// failing panel member or intermediate step can be sent again. Successful
// siblings, judges, final steps and the usage ledger must not be duplicated.
#[tokio::test]
async fn learning_internal_retries_only_the_affected_member_and_accounts_each_answer_once() {
    use serde_json::{json, Value};

    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("learning-steps.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let observed = Arc::new(Mutex::new(Vec::<Value>::new()));
    let log = observed.clone();
    let mock = Router::new().route("/v1/chat/completions",post(move |headers:HeaderMap,Json(body):Json<Value>| {
        let log = log.clone();
        async move {
            let model = body["model"].as_str().unwrap();
            let member = model != "final-model";
            assert_eq!(headers["authorization"].to_str().unwrap(),if member {"Bearer member-secret"} else {"Bearer judge-secret"});
            log.lock().unwrap().push(body.clone());
            if member && body["reasoning_effort"] == "xhigh" {
                return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({
                    "error":{"param":"reasoning_effort","message":"expected one of low, high"}
                }))).into_response();
            }
            if member && body.get("top_p").is_some() {
                return (StatusCode::BAD_REQUEST, Json(json!({
                    "error":{"message":"Unsupported parameter: top_p"}
                }))).into_response();
            }
            Json(json!({
                "id":"chatcmpl-internal","object":"chat.completion","model":model,
                "choices":[{"index":0,"message":{"role":"assistant","content":if member {"draft text"} else {"judge output"}},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}
            })).into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let mock_task = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let put = |path: &str, value: Value| {
        let request = client
            .put(format!("{base}/api/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&value);
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{}",
                response.text().await.unwrap()
            );
        }
    };
    for role in ["judge", "member"] {
        put(&format!("admin/providers/{role}"),json!({
            "provider":"openai-compatible","upstream_url":upstream,"api_key":format!("{role}-secret")
        })).await;
    }
    put(
        "admin/client-keys/learning-internal",
        json!({
            "label":"Internal learning","api_key":RUST_CLIENT_KEY,
            "scopes":["inference:chat"],"max_tokens_per_minute":3000,
            "max_tokens_per_day":10000,"reservation_tokens":50
        }),
    )
    .await;
    put(
        "providers/openai-compatible/param-filters",
        json!({"autoLearn":true,"block":["seed"]}),
    )
    .await;
    put("admin/combos/learn-pipeline",json!({
        "strategy":"pipeline","fallback":true,"pipeline":{"maxRetries":0},
        "targets":[{"provider_id":"member","model":"draft-model"},{"provider_id":"judge","model":"final-model"}]
    })).await;
    put("admin/combos/learn-fusion",json!({
        "strategy":"fusion","fallback":true,
        "fusion":{"judgeModel":"judge/final-model","minPanel":2,"stragglerGraceMs":100,"panelTimeoutMs":30000},
        "targets":[{"provider_id":"judge","model":"final-model"},{"provider_id":"member","model":"expert-model"}]
    })).await;
    for combo in ["learn-pipeline", "learn-fusion"] {
        for index in 0..2 {
            let response = chat_model_with_body(&client,&base,RUST_CLIENT_KEY,json!({
                "model":combo, "messages":[{"role":"user","content":format!("Question {index} for {combo}")}],
                "reasoning_effort":"xhigh","top_p":0.7,"seed":42
            })).await;
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{combo}: {text}");
            assert_eq!(text.matches("judge output").count(), 1, "{combo}: {text}");
        }
    }
    let seen = observed.lock().unwrap().clone();
    assert!(seen.iter().all(|b| b.get("seed").is_none()));
    for model in ["draft-model", "expert-model"] {
        let calls = seen
            .iter()
            .filter(|b| b["model"] == model)
            .map(|b| {
                (
                    b["reasoning_effort"].as_str().unwrap(),
                    b.get("top_p").is_some(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            calls,
            [
                ("xhigh", true),
                ("high", true),
                ("high", false),
                ("high", false)
            ],
            "{model}"
        );
    }
    let finals = seen
        .iter()
        .filter(|b| b["model"] == "final-model")
        .collect::<Vec<_>>();
    // One final call for Pipeline and one member plus one judge for Fusion.
    assert_eq!(finals.len(), 6);
    assert!(finals
        .iter()
        .all(|b| b["reasoning_effort"] == "xhigh" && b.get("top_p").is_some()));
    let ledger = sqlx::SqlitePool::connect(&url).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10),async {
        loop {
            let totals:(i64,i64) = sqlx::query_as(
                "SELECT COUNT(*), COALESCE(SUM(tokens_input+tokens_output+tokens_reasoning),0) FROM redrouter_usage_ledger WHERE key_id = ?"
            ).bind("learning-internal").fetch_one(&ledger).await.unwrap();
            if totals.1 >= 40 {
                assert_eq!(totals,(10,40));
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await.expect("expected ten completed model answers");
    gateway_task.abort();
    mock_task.abort();
}

// Codex HTTP always returns SSE, including a folded Chat answer. Gemini uses
// a nested numeric budget. Each correction must operate on the wire payload
// while preserving the surrounding stream and client translation.
#[tokio::test]
async fn learning_internal_codex_http_and_gemini_apply_corrections_after_translation() {
    use serde_json::{json, Value};
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("learning-translated.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let efforts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let budgets = Arc::new(Mutex::new(Vec::<Value>::new()));
    let codex_log = efforts.clone();
    let gemini_log = budgets.clone();
    let app=Router::new()
        .route("/responses",post(move |Json(body): Json<Value>|{
            let log=codex_log.clone();
            async move {
                let effort=body["reasoning"]["effort"].clone();
                log.lock().unwrap().push(effort.clone());
                assert_eq!(body["stream"],true);
                if effort=="high" {
                    return (StatusCode::BAD_REQUEST,Json(json!({
                        "error":{"param":"reasoning.effort","message":"expected one of low, medium"}
                    }))).into_response();
                }
                let events=[
                    json!({"type":"response.created","response":{"model":"gpt-5.5"}}),
                    json!({"type":"response.output_text.delta","delta":"accepted codex"}),
                    json!({"type":"response.completed","response":{"model":"gpt-5.5","usage":{"input_tokens":4,"output_tokens":2,"total_tokens":6}}})
                ];
                ([(header::CONTENT_TYPE,"text/event-stream")],events.iter().map(|event|format!("data: {event}\n\n")).collect::<String>()).into_response()
            }
        }))
        .route("/v1beta/models/{action}",post(move |Json(body): Json<Value>| {
            let log=gemini_log.clone();
            async move {
                let budget=body["generationConfig"]["thinkingConfig"]["thinkingBudget"].clone();
                log.lock().unwrap().push(budget.clone());
                if budget==32768 {
                    return (StatusCode::BAD_REQUEST,Json(json!({
                        "error":{"message":"thinking_budget must be in the range [-1, 24576]"}
                    }))).into_response();
                }
                Json(json!({
                    "candidates":[{"content":{"role":"model","parts":[{"text":"accepted gemini"}]},"finishReason":"STOP","index":0}],
                    "usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":4,"totalTokenCount":7},
                    "modelVersion":"gemini-2.5-pro","responseId":"test-budget"
                })).into_response()
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = Url::parse(&format!("http://{address}/token")).unwrap();
    let control = ControlPlane::new_with_oauth_refresh_endpoints(
        db,
        ADMIN_KEY,
        STORAGE_KEY,
        false,
        endpoint.clone(),
        endpoint,
    )
    .await
    .unwrap();
    let (base, task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let id_token = unverified_jwt(json!({
        "email":"learning@example.com","sub":"learning-user","exp":expiry,
        "https://api.openai.com/auth":{"chatgpt_account_id":"learning-space","chatgpt_user_id":"learning-user"}
    }));
    let access_token = unverified_jwt(json!({"exp":expiry}));
    let imported=client.post(format!("{base}/api/providers/codex-auth/import")).bearer_auth(ADMIN_KEY)
        .json(&json!({"source":{"kind":"json","json":{
            "auth_mode":"chatgpt","tokens":{"id_token":id_token,"access_token":access_token,"refresh_token":"learning-refresh"}
        }}})).send().await.unwrap();
    assert_eq!(imported.status(), StatusCode::OK);
    let imported: Value = imported.json().await.unwrap();
    let codex_id = imported["connection"]["id"].as_str().unwrap();
    for (path, body) in [
        (
            "client-keys/wire",
            json!({"label":"Wire test","api_key":RUST_CLIENT_KEY,"scopes":["inference:chat"]}),
        ),
        (
            "providers/learn-gemini",
            json!({"provider":"gemini","upstream_url":format!("http://{address}/v1beta/models"),"api_key":"gemini-test-secret"}),
        ),
        (
            "combos/wire-codex",
            json!({"strategy":"priority","protocol":"openai-to-responses","targets":[{"provider_id":codex_id,"model":"gpt-5.5"}]}),
        ),
        (
            "combos/wire-gemini",
            json!({"strategy":"priority","protocol":"openai-to-gemini","targets":[{"provider_id":"learn-gemini","model":"gemini-2.5-pro"}]}),
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {}",
            response.text().await.unwrap()
        );
    }
    for target in ["codex", "gemini"] {
        for index in 0..2 {
            let result = chat_model_with_body(
                &client,
                &base,
                RUST_CLIENT_KEY,
                json!({
                    "model":format!("wire-{target}"),"reasoning_effort":"high",
                    "messages":[{"role":"user","content":format!("hello {index}")}]
                }),
            )
            .await;
            let status = result.status();
            let text = result.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{text}");
            let parsed: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(
                parsed["choices"][0]["message"]["content"],
                format!("accepted {target}")
            );
        }
    }
    assert_eq!(
        *efforts.lock().unwrap(),
        vec![json!("high"), json!("medium"), json!("medium")]
    );
    assert_eq!(
        *budgets.lock().unwrap(),
        vec![json!(32768), json!(24576), json!(24576)]
    );
    task.abort();
    provider.abort();
}

// The sanitizer is an OpenAI Chat JSON presentation detail. Supplying the
// same text without declaring a function or via native Messages is inert.
#[tokio::test]
async fn claude_textual_tools_require_a_declared_function_and_preserve_native_messages() {
    use serde_json::{json, Value};
    const WIRE: &str = "[Tool call: proxy_lookup]\nArguments: {\"city\":\"Recife\"}";
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("claude-text-tools.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let app=Router::new().route("/v1/messages",post(move |Json(payload):Json<Value>| {
        let seen=seen.clone();
        async move {
            seen.fetch_add(1,Ordering::Relaxed);
            if payload.get("tools").is_some_and(|tools| tools.as_array().is_some_and(|list|!list.is_empty())) {
                assert_eq!(payload["tools"][0]["name"],"proxy_lookup");
            }
            Json(json!({
                "id":"msg_fixture","type":"message","role":"assistant","model":"claude-sonnet-4-5",
                "content":[{"type":"text","text":WIRE}],"stop_reason":"end_turn","stop_sequence":null,
                "usage":{"input_tokens":4,"output_tokens":5}
            }))
        }
    }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/messages", socket.local_addr().unwrap());
    let provider = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    for (path, body) in [
        (
            "client-keys/claude-text",
            json!({"label":"Claude textual","api_key":RUST_CLIENT_KEY,"scopes":["inference:chat"]}),
        ),
        (
            "providers/text-account",
            json!({"provider":"anthropic","upstream_url":endpoint,"api_key":"text-anthropic-secret"}),
        ),
        (
            "combos/text-tools",
            json!({"strategy":"priority","targets":[{"provider_id":"text-account","model":"claude-sonnet-4-5"}]}),
        ),
    ] {
        let result = client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(
            result.status(),
            StatusCode::OK,
            "{path}: {}",
            result.text().await.unwrap()
        );
    }
    for mode in ["auto", "none", "absent", "native"] {
        let mut body = json!({"model":"text-tools","messages":[{"role":"user","content":mode}]});
        let path = if mode == "native" {
            body["max_tokens"] = json!(64);
            "messages"
        } else {
            if mode != "absent" {
                body["tools"] = json!([{"type":"function","function":{"name":"lookup","parameters":{"type":"object","properties":{"city":{"type":"string"}}}}}]);
                body["tool_choice"] = json!(mode);
            }
            "chat/completions"
        };
        let response = client
            .post(format!("{base}/v1/{path}"))
            .bearer_auth(RUST_CLIENT_KEY)
            .header("anthropic-version", "2023-06-01")
            .header("x-omniroute-no-memory", "true")
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{mode}: {text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        let choice = &value["choices"][0];
        match mode {
            "auto" => {
                assert_eq!(choice["finish_reason"], "tool_calls");
                assert_eq!(choice["message"]["content"], Value::Null);
                let calls = choice["message"]["tool_calls"].as_array().unwrap();
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0]["function"]["name"], "lookup");
                assert_eq!(calls[0]["function"]["arguments"], r#"{"city":"Recife"}"#);
            }
            "native" => assert_eq!(value["content"][0]["text"], WIRE),
            _ => {
                assert_eq!(choice["message"]["content"], WIRE);
                assert!(choice["message"].get("tool_calls").is_none());
            }
        }
    }
    assert_eq!(count.load(Ordering::Relaxed), 4);
    task.abort();
    provider.abort();
}
