// The legacy keeps the thought signature a Gemini answer puts on a tool call
// (open-sse/services/geminiThoughtSignatureStore.ts, keyed by connection and
// tool call id) and sends the call back with it on the next turn; a call
// without a stored signature is left out and its result travels as context
// text (openai-to-gemini.ts, `signaturelessToolCallMode: "context"`), since
// Gemini 3 refuses an unsigned function call. Tool names go upstream
// sanitized and come back as the client wrote them, whatever case the
// upstream answers in.
#[tokio::test]
async fn a_gemini_account_replays_thought_signatures_and_restores_tool_names() {
    type Seen = Arc<Mutex<Vec<serde_json::Value>>>;
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("gemini-signatures.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let requests: Seen = Arc::new(Mutex::new(Vec::new()));
    let on_request = requests.clone();
    let app = Router::new().route(
        "/v1beta/models/{model_action}",
        post(
            move |uri: axum::http::Uri, Json(body): Json<serde_json::Value>| {
                let observed = on_request.clone();
                async move {
                    // A turn that carries tool results is answered in text;
                    // any other with two tool calls, the first one signed and
                    // named in lower case.
                    let follow_up = body["contents"].as_array().is_some_and(|contents| {
                        contents.iter().any(|content| {
                            content["parts"].as_array().is_some_and(|parts| {
                                parts.iter().any(|part| {
                                    part.get("functionResponse").is_some()
                                        || part["text"].as_str().is_some_and(|text| {
                                            text.contains("previous_tool_result_context")
                                        })
                                })
                            })
                        })
                    });
                    observed.lock().unwrap().push(body);
                    let parts = if follow_up {
                        serde_json::json!([{"text":"all done"}])
                    } else {
                        serde_json::json!([
                            {"thought":true,"text":"planning"},
                            {"thoughtSignature":"gemini-signature-1","functionCall":{"name":"bash","args":{"command":"ls"}}},
                            {"functionCall":{"name":"read_file","args":{"path":"a.txt"}}}
                        ])
                    };
                    let answer = serde_json::json!({
                        "candidates":[{"content":{"role":"model","parts":parts},"finishReason":"STOP","index":0}],
                        "usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":4,"totalTokenCount":7},
                        "modelVersion":"gemini-3-pro-preview",
                        "responseId":"resp-signed"
                    });
                    if uri.path().ends_with(":streamGenerateContent") {
                        return (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            format!("data: {answer}\n\n"),
                        )
                            .into_response();
                    }
                    Json(answer).into_response()
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = client
        .put(format!("{base}/api/admin/providers/gemini-account"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "provider":"gemini",
            "upstream_url":format!("http://{address}/v1beta/models"),
            "api_key":"gemini-provider-secret"
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let response = client
        .put(format!("{base}/api/admin/combos/gemini-tools"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "protocol":"openai-to-gemini",
            "strategy":"priority",
            "targets":[{"provider_id":"gemini-account","model":"gemini-3-pro-preview"}]
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/gemini-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Gemini tools",
                "api_key":RUST_CLIENT_KEY,
                "enabled":true,
                "scopes":["inference:chat"],
                "allowed_endpoints":["chat"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let chat = |body: serde_json::Value| {
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&body)
            .send()
    };
    let tools = serde_json::json!([
        {"type":"function","function":{"name":"Bash","description":"Run","parameters":{"type":"object","properties":{"command":{"type":"string"}}}}},
        {"type":"function","function":{"name":"read-file","description":"Read","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}}
    ]);
    let question = serde_json::json!({"role":"user","content":"list the files"});
    // The follow-up turn of a tool round: the calls as the client got them,
    // and a result for each.
    let follow_up = |calls: &serde_json::Value, stream: bool| {
        serde_json::json!({
            "model":"gemini-tools",
            "stream":stream,
            "tools":tools.clone(),
            "messages":[
                question.clone(),
                {"role":"assistant","content":null,"tool_calls":calls},
                {"role":"tool","tool_call_id":calls[0]["id"],"content":"a.txt"},
                {"role":"tool","tool_call_id":calls[1]["id"],"content":"file <contents>"}
            ]
        })
    };
    // What the upstream is sent for that follow-up: the signed call natively
    // with its signature, the unsigned one as context text only.
    let replayed = |sent: &serde_json::Value, calls: &serde_json::Value| {
        assert_eq!(
            sent["contents"][1],
            serde_json::json!({"role":"model","parts":[{
                "thoughtSignature":"gemini-signature-1",
                "functionCall":{"id":calls[0]["id"],"name":"Bash","args":{"command":"ls"}}
            }]}),
            "{sent}"
        );
        assert_eq!(
            sent["contents"][2],
            serde_json::json!({"role":"user","parts":[
                {"functionResponse":{"id":calls[0]["id"],"name":"Bash","response":{"result":"a.txt"}}},
                {"text":"<previous_tool_result_context source=\"read-file\">\nfile &lt;contents&gt;\n</previous_tool_result_context>"}
            ]}),
            "{sent}"
        );
        assert_eq!(sent["contents"].as_array().unwrap().len(), 3, "{sent}");
    };

    // A whole answer: the client hears its own tool names and no signature.
    let response = chat(serde_json::json!({
        "model":"gemini-tools",
        "tools":tools.clone(),
        "messages":[question.clone()]
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("gemini-signature-1"), "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    let message = &answer["choices"][0]["message"];
    assert_eq!(message["reasoning_content"], "planning", "{text}");
    let calls = message["tool_calls"].clone();
    assert_eq!(calls[0]["function"]["name"], "Bash", "{text}");
    assert_eq!(calls[1]["function"]["name"], "read-file", "{text}");
    assert_eq!(
        answer["choices"][0]["finish_reason"], "tool_calls",
        "{text}"
    );
    let response = chat(follow_up(&calls, false)).await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("all done"), "{text}");

    // A streamed answer stores its signatures the same way.
    let response = chat(serde_json::json!({
        "model":"gemini-tools",
        "stream":true,
        "tools":tools.clone(),
        "messages":[question.clone()]
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("gemini-signature-1"), "{text}");
    assert!(
        text.contains("\"reasoning_content\":\"planning\""),
        "{text}"
    );
    let streamed: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<serde_json::Value>(data).ok())
        .filter_map(|chunk| chunk["choices"][0]["delta"]["tool_calls"].get(0).cloned())
        .collect();
    assert_eq!(streamed.len(), 2, "{text}");
    assert_eq!(streamed[0]["function"]["name"], "Bash", "{text}");
    assert_eq!(streamed[1]["function"]["name"], "read-file", "{text}");
    let streamed = serde_json::Value::Array(streamed);
    let response = chat(follow_up(&streamed, true)).await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("all done"), "{text}");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    // The tools go upstream under names Gemini accepts.
    let declarations = &requests[0]["tools"][0]["functionDeclarations"];
    assert_eq!(declarations[0]["name"], "Bash", "{declarations}");
    assert_eq!(declarations[1]["name"], "read_file", "{declarations}");
    replayed(&requests[1], &calls);
    replayed(&requests[3], &streamed);
    gateway_task.abort();
    upstream_task.abort();
}
