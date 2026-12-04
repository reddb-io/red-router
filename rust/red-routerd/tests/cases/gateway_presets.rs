const GATEWAY_FIXTURES: [&str; 5] = [
    "openrouter",
    "vercel-ai-gateway",
    "requesty",
    "cloudflare-ai-gateway",
    "litellm",
];

#[test]
fn gateway_presets_resolve_documented_endpoints() {
    use red_routerd::gateway_presets::for_provider;
    for (provider, base) in [
        ("openrouter", "https://openrouter.ai/api/v1"),
        ("vercel-ai-gateway", "https://ai-gateway.vercel.sh/v1"),
        ("requesty", "https://router.requesty.ai/v1"),
    ] {
        let preset = for_provider(provider).unwrap();
        for (protocol, suffix) in [
            ("auto", "/chat/completions"),
            ("openai-responses", "/responses"),
            ("anthropic", "/messages"),
        ] {
            assert_eq!(
                preset.endpoint("", protocol).unwrap(),
                format!("{base}{suffix}")
            );
        }
    }
    let cloudflare = for_provider("cloudflare-ai-gateway").unwrap();
    let base =
        "https://api.cloudflare.com/client/v4/accounts/0123456789abcdef0123456789abcdef/ai/v1";
    assert_eq!(
        cloudflare.endpoint(base, "openai-responses").unwrap(),
        format!("{base}/responses")
    );
    assert!(cloudflare.endpoint("", "auto").is_err());
    let litellm = for_provider("litellm").unwrap();
    assert!(litellm.endpoint("", "auto").is_err());
    assert_eq!(
        litellm
            .endpoint("https://proxy.example.com/team/v1/", "anthropic")
            .unwrap(),
        "https://proxy.example.com/team/v1/messages"
    );
    let override_url = "https://router.eu.requesty.ai/v1/messages";
    assert_eq!(
        for_provider("requesty")
            .unwrap()
            .endpoint(override_url, "auto")
            .unwrap(),
        override_url
    );
}

async fn gateway_preset_mock(
    Path((provider, endpoint)): Path<(String, String)>,
    axum::extract::State(calls): axum::extract::State<Arc<Mutex<Vec<String>>>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> axum::response::Response {
    let key = format!("fixture-upstream-key-{provider}-1234");
    if provider == "requesty" && endpoint == "messages" {
        assert_eq!(headers["x-api-key"].to_str().unwrap(), key);
        assert!(!headers.contains_key(header::AUTHORIZATION));
    } else {
        assert_eq!(
            headers[header::AUTHORIZATION].to_str().unwrap(),
            format!("Bearer {key}")
        );
    }
    calls.lock().unwrap().push(provider.clone());
    let model = body["model"].as_str().unwrap();
    let mock_model = if provider == "litellm" {
        "my-deployment"
    } else {
        "openai/gpt-fixture"
    };
    assert_eq!(model, mock_model, "{provider} on {endpoint}");
    if provider == "openrouter" && body["messages"][0]["content"] == "force a rate limit" {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "error":{"message":"fixture rate limit","type":"rate_limit_error"}
            })),
        )
            .into_response();
    }
    let answer = format!("from {provider}");
    match endpoint.as_str() {
        "messages" => Json(serde_json::json!({
            "id":"msg_gateway","type":"message","role":"assistant","model":model,
            "content":[{"type":"text","text":answer}],"stop_reason":"end_turn",
            "stop_sequence":null,"usage":{"input_tokens":3,"output_tokens":2}
        })).into_response(),
        "responses" => Json(serde_json::json!({
            "id":"resp_gateway","object":"response","created_at":1,"model":model,"status":"completed",
            "output":[{"id":"msg_gateway","type":"message","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":answer,"annotations":[]}]}],
            "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
        })).into_response(),
        "chat/completions" if body["stream"] == true => {
            assert_eq!(body["tools"][0]["function"]["name"], "lookup");
            let frames = [
                serde_json::json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[
                    {"index":0,"id":"call_gateway","type":"function","function":{"name":"lookup","arguments":"{\"city\":"}}
                ]},"finish_reason":null}]}),
                serde_json::json!({"choices":[{"index":0,"delta":{"tool_calls":[
                    {"index":0,"function":{"arguments":"\"Recife\"}"}}
                ]},"finish_reason":null}]}),
                serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
                serde_json::json!({"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}),
            ];
            let mut stream = String::new();
            for frame in frames {
                stream.push_str(&format!("data: {frame}\n\n"));
            }
            stream.push_str("data: [DONE]\n\n");
            ([(header::CONTENT_TYPE, "text/event-stream")], stream).into_response()
        }
        "chat/completions" => Json(serde_json::json!({
            "id":"chatcmpl_gateway","object":"chat.completion","model":model,
            "choices":[{"index":0,"message":{"role":"assistant","content":answer},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}
        })).into_response(),
        _ => panic!("unexpected mock endpoint {endpoint}"),
    }
}

#[tokio::test]
async fn gateway_presets_send_native_protocols_and_preserve_tools_on_fallback() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("gateway-presets.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let db = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/{provider}/v1/{*endpoint}", post(gateway_preset_mock))
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let target = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let set = |path: String, body: serde_json::Value| {
        let request = client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move {
            let result = request.send().await.unwrap();
            assert_eq!(
                result.status(),
                StatusCode::OK,
                "{path}: {}",
                result.text().await.unwrap()
            );
        }
    };
    let set_provider = |provider: &str, protocol: &str| {
        set(
            format!("providers/gateway-{provider}"),
            serde_json::json!({
                "provider":provider,"protocol":protocol,
                "upstream_url":format!("http://{address}/{provider}/v1"),
                "api_key":format!("fixture-upstream-key-{provider}-1234")
            }),
        )
    };
    set(
        "client-keys/gateway-client".into(),
        serde_json::json!({
            "label":"Gateway client","api_key":RUST_CLIENT_KEY,"allowed_models":["*"]
        }),
    )
    .await;

    let send = |path: &str, body: serde_json::Value| {
        client
            .post(format!("{base}{path}"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&body)
            .send()
    };
    let model_for = |provider: &str| {
        format!(
            "{provider}/{}",
            if provider == "litellm" {
                "my-deployment"
            } else {
                "openai/gpt-fixture"
            }
        )
    };
    let streaming = |model: &str, input: &str| {
        serde_json::json!({
            "model":model,"stream":true,"stream_options":{"include_usage":true},
            "messages":[{"role":"user","content":input}],
            "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}]
        })
    };
    let check_stream = |wire: &str| {
        assert_eq!(wire.matches("call_gateway").count(), 1, "{wire}");
        assert_eq!(wire.matches("Recife").count(), 1, "{wire}");
        assert_eq!(wire.matches("[DONE]").count(), 1, "{wire}");
        let frames: Vec<serde_json::Value> = wire
            .lines()
            .filter_map(|line| serde_json::from_str(line.strip_prefix("data: ")?).ok())
            .collect();
        let args: String = frames
            .iter()
            .filter_map(|frame| {
                frame["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"].as_str()
            })
            .collect();
        assert_eq!(args, r#"{"city":"Recife"}"#, "{wire}");
        assert!(
            frames
                .iter()
                .any(|frame| frame["usage"]["total_tokens"] == 5),
            "{wire}"
        );
    };
    for provider in GATEWAY_FIXTURES {
        set_provider(provider, "auto").await;
        let model = model_for(provider);
        let answer = send(
            "/v1/chat/completions",
            serde_json::json!({
                "model":model,"messages":[{"role":"user","content":"hello"}]
            }),
        )
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
        assert!(answer.contains(&format!("from {provider}")), "{answer}");
        let wire = send("/v1/chat/completions", streaming(&model, "use a tool"))
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        check_stream(&wire);
    }
    set(
        "combos/gateway-fallback".into(),
        serde_json::json!({
            "protocol":"openai","strategy":"priority","fallback":true,
            "targets":[
                {"provider_id":"gateway-openrouter","model":"openai/gpt-fixture"},
                {"provider_id":"gateway-requesty","model":"openai/gpt-fixture"}
            ]
        }),
    )
    .await;
    calls.lock().unwrap().clear();
    let wire = send(
        "/v1/chat/completions",
        streaming("gateway-fallback", "force a rate limit"),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .text()
    .await
    .unwrap();
    check_stream(&wire);
    assert_eq!(*calls.lock().unwrap(), ["openrouter", "requesty"]);

    for provider in GATEWAY_FIXTURES {
        let model = model_for(provider);
        for (protocol, endpoint, body) in [
            (
                "anthropic",
                "/v1/messages",
                serde_json::json!({
                    "model":model,"max_tokens":16,"messages":[{"role":"user","content":"hello"}]
                }),
            ),
            (
                "openai-responses",
                "/v1/responses",
                serde_json::json!({
                    "model":model,"input":"hello"
                }),
            ),
        ] {
            set_provider(provider, protocol).await;
            let result = send(endpoint, body).await.unwrap();
            let status = result.status();
            let answer = result.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{provider} {protocol}: {answer}");
            assert!(answer.contains(&format!("from {provider}")), "{answer}");
        }
    }
    gateway_task.abort();
    target.abort();
}
