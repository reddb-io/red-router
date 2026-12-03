// The legacy translates OpenAI chat to the Gemini format for every
// Gemini-format provider (open-sse/translator/request/openai-to-gemini.ts,
// response/gemini-to-openai.ts and the Gemini branch of
// handlers/responseTranslator.ts): a `gemini` API-key account answers
// /v1/chat/completions through a chat combo and as a direct provider route,
// at generateContent, or at the event stream for a streamed request.
#[tokio::test]
async fn a_gemini_account_serves_chat_completions_translated() {
    type Seen = Arc<Mutex<Vec<(String, HeaderMap, serde_json::Value)>>>;
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("gemini-chat.sqlite")).unwrap();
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
            move |uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let observed = on_request.clone();
                async move {
                    let path = uri.path().to_owned();
                    observed
                        .lock()
                        .unwrap()
                        .push((uri.to_string(), headers, body));
                    if path.ends_with(":streamGenerateContent") {
                        return (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            concat!(
                                "data: {\"responseId\":\"resp-1\",\"modelVersion\":\"gemini-2.5-flash\",\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hello\"}]},\"index\":0}]}\r\n\r\n",
                                "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\" there\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2,\"totalTokenCount\":5}}\r\n\r\n",
                            ),
                        )
                            .into_response();
                    }
                    // The pro model answers with a tool call under the name
                    // the request sent it.
                    let parts = if path.contains("gemini-2.5-pro") {
                        serde_json::json!([{"functionCall":{"name":"get_weather","args":{"city":"Paris"}}}])
                    } else {
                        serde_json::json!([{"text":"Hello from Gemini"}])
                    };
                    Json(serde_json::json!({
                        "candidates":[{"content":{"role":"model","parts":parts},"finishReason":"STOP","index":0}],
                        "usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":4,"totalTokenCount":7},
                        "modelVersion":"gemini-2.5-flash",
                        "responseId":"resp-2"
                    }))
                    .into_response()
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
    for (combo, model) in [
        ("gemini-chat", "gemini-2.5-flash"),
        ("gemini-tools", "gemini-2.5-pro"),
    ] {
        let response = client
            .put(format!("{base}/api/admin/combos/{combo}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "protocol":"openai-to-gemini",
                "strategy":"priority",
                "targets":[{"provider_id":"gemini-account","model":model}]
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/gemini-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Gemini chat",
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
    let weather = serde_json::json!([{"type":"function","function":{
        "name":"get-weather",
        "description":"Weather",
        "parameters":{"type":"object","properties":{"city":{"type":"string"}},"additionalProperties":false}
    }}]);

    // A chat combo: the system message, the tools and the answer translate.
    let response = chat(serde_json::json!({
        "model":"gemini-chat",
        "messages":[{"role":"system","content":"be brief"},{"role":"user","content":"hi"}],
        "tools":weather.clone()
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["object"], "chat.completion", "{text}");
    assert_eq!(
        answer["choices"][0]["message"]["content"], "Hello from Gemini",
        "{text}"
    );
    assert_eq!(answer["choices"][0]["finish_reason"], "stop", "{text}");
    assert_eq!(answer["usage"]["prompt_tokens"], 3, "{text}");
    assert_eq!(answer["usage"]["completion_tokens"], 4, "{text}");

    // A streamed request reads the event stream and ends with the usage.
    let response = chat(serde_json::json!({
        "model":"gemini-chat",
        "stream":true,
        "stream_options":{"include_usage":true},
        "messages":[{"role":"user","content":"hi"}]
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("\"content\":\"Hello\""), "{text}");
    assert!(text.contains("\"content\":\" there\""), "{text}");
    assert!(text.contains("\"finish_reason\":\"stop\""), "{text}");
    assert!(text.contains("\"prompt_tokens\":3"), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");

    // A tool call answers under the name the client gave the tool.
    let response = chat(serde_json::json!({
        "model":"gemini-tools",
        "messages":[{"role":"user","content":"weather in Paris?"}],
        "tools":weather.clone()
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    let call = &answer["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(call["function"]["name"], "get-weather", "{text}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(call["function"]["arguments"].as_str().unwrap())
            .unwrap(),
        serde_json::json!({"city":"Paris"})
    );
    assert_eq!(
        answer["choices"][0]["finish_reason"], "tool_calls",
        "{text}"
    );

    // The provider's own route reaches the account too.
    let response = chat(serde_json::json!({
        "model":"gemini/gemini-2.5-flash",
        "messages":[{"role":"user","content":"hi"}]
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("Hello from Gemini"), "{text}");

    // A union in a tool schema is flattened to the branch Gemini can take.
    let response = chat(serde_json::json!({
        "model":"gemini-chat",
        "messages":[{"role":"user","content":"hi"}],
        "tools":[{"type":"function","function":{"name":"union","parameters":{
            "type":"object",
            "properties":{"value":{"anyOf":[{"type":"string"},{"type":"null"}]}}
        }}}]
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");

    // A historical tool call with no stored thought signature is not
    // replayed, whatever its arguments are: its result goes as context text
    // (the mode the legacy registers for the format).
    let response = chat(serde_json::json!({
        "model":"gemini-chat",
        "messages":[
            {"role":"user","content":"hi"},
            {"role":"assistant","tool_calls":[{"id":"call_1","type":"function","function":{"name":"union","arguments":{"value":"x"}}}]},
            {"role":"tool","tool_call_id":"call_1","content":"done"}
        ]
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");

    // A message that is not an object is refused before any call, as the
    // legacy handler refuses it.
    let response = chat(serde_json::json!({
        "model":"gemini-chat",
        "messages":[{"role":"user","content":"hi"}, "text"]
    }))
    .await
    .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    assert_eq!(
        requests[5].2["contents"],
        serde_json::json!([{"role":"user","parts":[
            {"text":"hi"},
            {"text":"<previous_tool_result_context source=\"union\">\ndone\n</previous_tool_result_context>"}
        ]}])
    );
    assert_eq!(
        requests[4].2["tools"][0]["functionDeclarations"][0]["parameters"]["properties"]["value"],
        serde_json::json!({"type":"string"})
    );
    let (uri, headers, body) = &requests[0];
    assert_eq!(uri, "/v1beta/models/gemini-2.5-flash:generateContent");
    assert_eq!(headers["x-goog-api-key"], "gemini-provider-secret");
    assert!(headers.get(header::AUTHORIZATION).is_none());
    assert_eq!(body["systemInstruction"]["parts"][0]["text"], "be brief");
    assert_eq!(
        body["contents"],
        serde_json::json!([{"role":"user","parts":[{"text":"hi"}]}])
    );
    let declaration = &body["tools"][0]["functionDeclarations"][0];
    assert_eq!(declaration["name"], "get_weather", "{body}");
    assert!(
        declaration["parameters"]
            .get("additionalProperties")
            .is_none(),
        "{body}"
    );
    assert_eq!(
        body["toolConfig"]["functionCallingConfig"]["mode"], "VALIDATED",
        "{body}"
    );
    assert_eq!(
        requests[1].0,
        "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        requests[2].0,
        "/v1beta/models/gemini-2.5-pro:generateContent"
    );
    assert_eq!(
        requests[3].0,
        "/v1beta/models/gemini-2.5-flash:generateContent"
    );
    gateway_task.abort();
    upstream_task.abort();
}
