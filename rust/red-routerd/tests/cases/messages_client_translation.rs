// The legacy translator hub serves an Anthropic Messages client (Claude Code,
// for one) from an account of any format: the request becomes an OpenAI chat
// request, is translated for the account, and the answer comes back in the
// Messages form (`open-sse/translator`, claude -> openai -> target). The
// native attempt keeps the protocol the chat client uses for the account and
// the Messages client translator wraps it (`client_translation`); an
// Anthropic account keeps the untranslated passthrough.

/// An OpenAI-compatible upstream that answers text, or a tool call when the
/// request declares tools, streamed or whole.
async fn messages_client_openai_upstream() -> (
    std::net::SocketAddr,
    Arc<Mutex<Vec<serde_json::Value>>>,
    tokio::task::JoinHandle<()>,
) {
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
            let seen = recorded.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer msg-openai-secret");
                seen.lock().unwrap().push(body.clone());
                let tools = body.get("tools").is_some();
                let usage = serde_json::json!({"prompt_tokens":9,"completion_tokens":3,"total_tokens":12});
                if body["stream"] == true {
                    let chunk = |delta: serde_json::Value, finish: serde_json::Value| {
                        serde_json::json!({
                            "id":"chatcmpl-msgstream1","object":"chat.completion.chunk","created":1,
                            "model":body["model"],
                            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
                        })
                    };
                    let null = serde_json::Value::Null;
                    let mut events = if tools {
                        vec![
                            chunk(
                                serde_json::json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_weather","type":"function","function":{"name":"get_weather","arguments":""}}]}),
                                null.clone(),
                            ),
                            chunk(
                                serde_json::json!({"tool_calls":[{"index":0,"function":{"arguments":"{\"city\":"}}]}),
                                null.clone(),
                            ),
                            chunk(
                                serde_json::json!({"tool_calls":[{"index":0,"function":{"arguments":"\"Rio\"}"}}]}),
                                null.clone(),
                            ),
                            chunk(serde_json::json!({}), "tool_calls".into()),
                        ]
                    } else {
                        vec![
                            chunk(
                                serde_json::json!({"role":"assistant","content":"Hello"}),
                                null.clone(),
                            ),
                            chunk(serde_json::json!({"content":" there"}), null.clone()),
                            chunk(serde_json::json!({}), "stop".into()),
                        ]
                    };
                    if body["stream_options"]["include_usage"] == true {
                        events.push(serde_json::json!({
                            "id":"chatcmpl-msgstream1","object":"chat.completion.chunk","created":1,
                            "model":body["model"],"choices":[],"usage":usage
                        }));
                    }
                    let mut text: String = events
                        .iter()
                        .map(|event| format!("data: {event}\n\n"))
                        .collect();
                    text.push_str("data: [DONE]\n\n");
                    return ([(header::CONTENT_TYPE, "text/event-stream")], text).into_response();
                }
                let (message, finish) = if tools {
                    (
                        serde_json::json!({"role":"assistant","content":null,"tool_calls":[{"id":"call_weather","type":"function","function":{"name":"get_weather","arguments":"{\"city\":\"Rio\"}"}}]}),
                        "tool_calls",
                    )
                } else {
                    (
                        serde_json::json!({"role":"assistant","content":"Hello there"}),
                        "stop",
                    )
                };
                Json(serde_json::json!({
                    "id":"chatcmpl-msgwhole","object":"chat.completion","created":1,"model":body["model"],
                    "choices":[{"index":0,"message":message,"finish_reason":finish}],
                    "usage":usage
                }))
                .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (address, seen, task)
}

async fn messages_client_control(name: &str) -> (TempDir, ControlPlane) {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join(name)).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    (directory, control)
}

async fn messages_client_key(client: &reqwest::Client, base: &str) {
    let response = client
        .put(format!("{base}/api/admin/client-keys/messages-client"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "label":"Messages client",
            "api_key":RUST_CLIENT_KEY,
            "enabled":true,
            "scopes":["inference:chat"],
            "allowed_endpoints":["chat"],
            "max_tokens_per_day":1_000_000,
            "reservation_tokens":1_000
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// A `/v1/messages` request, answered 200: the body text.
async fn messages_client_ask(
    client: &reqwest::Client,
    base: &str,
    body: serde_json::Value,
) -> String {
    let response = client
        .post(format!("{base}/v1/messages"))
        .bearer_auth(RUST_CLIENT_KEY)
        .header("anthropic-version", "2023-06-01")
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{}: {text}", body["model"]);
    text
}

/// The `event:` names of a Messages stream, in order.
fn messages_client_events(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("event: "))
        .collect()
}

#[tokio::test]
async fn a_messages_client_is_served_by_an_openai_compatible_account() {
    let (_directory, control) = messages_client_control("messages-client-openai.sqlite").await;
    let (address, seen, upstream_task) = messages_client_openai_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let saved = client
        .put(format!("{base}/api/admin/providers/msg-openai"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "provider":"openai-compatible",
            "upstream_url":format!("http://{address}/openai/v1/chat/completions"),
            "api_key":"msg-openai-secret"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    messages_client_key(&client, &base).await;
    // A Messages combo holds an account that only speaks chat completions.
    let combo = client
        .put(format!("{base}/api/admin/combos/msg-code"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "protocol":"anthropic","strategy":"priority",
            "targets":[{"provider_id":"msg-openai","model":"gpt-msg"}]
        }))
        .send()
        .await
        .unwrap();
    let status = combo.status();
    let body = combo.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let last = || seen.lock().unwrap().last().cloned().unwrap();
    let weather = serde_json::json!([{
        "name":"get_weather","description":"Weather of a city",
        "input_schema":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}
    }]);

    // A whole answer: the account sees a chat request, the client a message.
    let text = messages_client_ask(
        &client,
        &base,
        serde_json::json!({
            "model":"msg-code","max_tokens":64,"system":"be brief",
            "messages":[{"role":"user","content":[{"type":"text","text":"hi"}]}]
        }),
    )
    .await;
    let message: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(message["type"], "message", "{text}");
    assert_eq!(message["role"], "assistant", "{text}");
    assert_eq!(message["content"][0]["type"], "text", "{text}");
    assert_eq!(message["content"][0]["text"], "Hello there", "{text}");
    assert_eq!(message["stop_reason"], "end_turn", "{text}");
    assert_eq!(message["usage"]["input_tokens"], 9, "{text}");
    assert_eq!(message["usage"]["output_tokens"], 3, "{text}");
    assert!(message.get("choices").is_none(), "{text}");
    let sent = last();
    assert_eq!(sent["model"], "gpt-msg", "{sent}");
    assert_eq!(sent["messages"][0]["role"], "system", "{sent}");
    assert_eq!(sent["messages"][0]["content"], "be brief", "{sent}");
    assert_eq!(sent["messages"][1]["role"], "user", "{sent}");
    assert_eq!(sent["messages"][1]["content"], "hi", "{sent}");
    assert_eq!(sent["max_tokens"], 64, "{sent}");
    assert!(sent.get("system").is_none(), "{sent}");

    // Tools: the definitions and the choice are translated, and the call
    // comes back as a tool_use block.
    let text = messages_client_ask(
        &client,
        &base,
        serde_json::json!({
            "model":"msg-code","max_tokens":64,"tools":weather,"tool_choice":{"type":"any"},
            "messages":[{"role":"user","content":"weather in Rio?"}]
        }),
    )
    .await;
    let message: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(message["stop_reason"], "tool_use", "{text}");
    let call = message["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == "tool_use")
        .unwrap_or_else(|| panic!("no tool_use block: {text}"));
    assert_eq!(call["id"], "call_weather", "{text}");
    assert_eq!(call["name"], "get_weather", "{text}");
    assert_eq!(call["input"]["city"], "Rio", "{text}");
    let sent = last();
    assert_eq!(sent["tools"][0]["type"], "function", "{sent}");
    assert_eq!(
        sent["tools"][0]["function"]["name"], "get_weather",
        "{sent}"
    );
    assert_eq!(
        sent["tools"][0]["function"]["parameters"]["required"][0], "city",
        "{sent}"
    );
    assert_eq!(sent["tool_choice"], "required", "{sent}");
    // The tool result of the next turn travels as a chat tool message.
    messages_client_ask(
        &client,
        &base,
        serde_json::json!({
            "model":"msg-code","max_tokens":64,"tools":weather,
            "messages":[
                {"role":"user","content":"weather in Rio?"},
                {"role":"assistant","content":[{"type":"tool_use","id":"call_weather","name":"get_weather","input":{"city":"Rio"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"call_weather","content":"sunny"}]}
            ]
        }),
    )
    .await;
    let sent = last();
    assert_eq!(
        sent["messages"][1]["tool_calls"][0]["function"]["name"], "get_weather",
        "{sent}"
    );
    assert_eq!(sent["messages"][2]["role"], "tool", "{sent}");
    assert_eq!(
        sent["messages"][2]["tool_call_id"], "call_weather",
        "{sent}"
    );
    assert_eq!(sent["messages"][2]["content"], "sunny", "{sent}");

    // A stream: chat chunks in, Messages events out, with the usage.
    let text = messages_client_ask(
        &client,
        &base,
        serde_json::json!({
            "model":"msg-code","max_tokens":64,"stream":true,
            "messages":[{"role":"user","content":"hi"}]
        }),
    )
    .await;
    assert_eq!(
        messages_client_events(&text),
        [
            "message_start",
            "content_block_start",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop",
        ],
        "{text}"
    );
    assert!(text.contains("\"text\":\"Hello\""), "{text}");
    assert!(text.contains("\"text\":\" there\""), "{text}");
    assert!(text.contains("\"stop_reason\":\"end_turn\""), "{text}");
    assert!(text.contains("\"input_tokens\":9"), "{text}");
    assert!(!text.contains("[DONE]"), "{text}");
    assert!(!text.contains("chat.completion.chunk"), "{text}");
    let sent = last();
    assert_eq!(sent["stream"], true, "{sent}");
    assert_eq!(sent["stream_options"]["include_usage"], true, "{sent}");

    // A streamed tool call: the block opens with the name and the arguments
    // arrive as input JSON deltas.
    let text = messages_client_ask(
        &client,
        &base,
        serde_json::json!({
            "model":"msg-code","max_tokens":64,"stream":true,"tools":weather,
            "messages":[{"role":"user","content":"weather in Rio?"}]
        }),
    )
    .await;
    assert!(text.contains("\"type\":\"tool_use\""), "{text}");
    assert!(text.contains("\"name\":\"get_weather\""), "{text}");
    assert!(text.contains("\"type\":\"input_json_delta\""), "{text}");
    assert!(text.contains("\"stop_reason\":\"tool_use\""), "{text}");
    assert_eq!(
        messages_client_events(&text).last().copied(),
        Some("message_stop"),
        "{text}"
    );

    gateway_task.abort();
    upstream_task.abort();
}

#[tokio::test]
async fn a_messages_combo_falls_back_across_protocols() {
    let (_directory, control) = messages_client_control("messages-client-mixed.sqlite").await;
    let upstream = mixed_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    mixed_accounts(&client, &base, upstream.address).await;
    messages_client_key(&client, &base).await;
    let put_combo = |id: &'static str, body: serde_json::Value| {
        let request = client
            .put(format!("{base}/api/admin/combos/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{id}: {text}");
        }
    };
    // One Messages combo over an Anthropic, a chat and a Gemini account.
    put_combo(
        "msg-mixed",
        serde_json::json!({
            "protocol":"anthropic","strategy":"priority","fallback":true,
            "targets":[
                {"provider_id":"mix-claude","model":"claude-mixed"},
                {"provider_id":"mix-openai","model":"gpt-mixed"},
                {"provider_id":"mix-gemini","model":"gemini-2.5-flash"}
            ]
        }),
    )
    .await;
    // A Messages combo flattens a chat combo.
    put_combo(
        "msg-chat-family",
        serde_json::json!({
            "strategy":"priority",
            "targets":[{"provider_id":"mix-openai","model":"gpt-mixed"}]
        }),
    )
    .await;
    put_combo(
        "msg-nested",
        serde_json::json!({
            "protocol":"anthropic","strategy":"priority",
            "targets":[{"kind":"combo-ref","combo_id":"msg-chat-family"}]
        }),
    )
    .await;
    let ask = |model: &'static str, stream: bool| {
        let mut body = serde_json::json!({
            "model":model,"max_tokens":32,
            "messages":[{"role":"user","content":"hi"}]
        });
        if stream {
            body["stream"] = true.into();
        }
        messages_client_ask(&client, &base, body)
    };
    let answer = |text: &str| {
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(value["type"], "message", "{text}");
        assert!(value.get("choices").is_none(), "{text}");
        value
    };

    // The Anthropic account answers untranslated: it sees the client's body.
    let message = answer(&ask("msg-mixed", false).await);
    assert_eq!(message["content"][0]["text"], "from claude");
    let sent = upstream.last("claude");
    assert_eq!(sent["model"], "claude-mixed", "{sent}");
    assert_eq!(sent["messages"][0]["content"], "hi", "{sent}");
    assert_eq!(upstream.calls("openai"), 0);
    // The nested chat combo's account answers through the chat form.
    let message = answer(&ask("msg-nested", false).await);
    assert_eq!(message["content"][0]["text"], "from openai");
    // A direct provider route and an alias reach other protocols the same way.
    let message = answer(&ask("openai/gpt-4.1", false).await);
    assert_eq!(message["content"][0]["text"], "from responses");
    assert!(upstream.last("responses").get("input").is_some());
    let added = client
        .post(format!("{base}/api/admin/model-aliases"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"alias":"friendly-gemini","provider":"gemini","model":"gemini-2.5-flash"}))
        .send()
        .await
        .unwrap();
    assert_eq!(added.status(), StatusCode::OK);
    let message = answer(&ask("friendly-gemini", false).await);
    assert_eq!(message["content"][0]["text"], "from gemini");

    // The Anthropic account fails: the chat account answers, translated.
    upstream.fail[1].store(true, Ordering::SeqCst);
    let message = answer(&ask("msg-mixed", false).await);
    assert_eq!(message["content"][0]["text"], "from openai");
    assert_eq!(message["stop_reason"], "end_turn");
    assert_eq!(message["usage"]["input_tokens"], 11);
    let sent = upstream.last("openai");
    assert_eq!(sent["model"], "gpt-mixed", "{sent}");
    assert_eq!(sent["messages"][0]["role"], "user", "{sent}");
    assert_eq!(sent["messages"][0]["content"], "hi", "{sent}");
    // Both attempts are logged under the client's protocol and their account.
    let page = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = client
                .get(format!("{base}/api/admin/request-log"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let page = response.json::<serde_json::Value>().await.unwrap();
            if page["requests"][0]["provider_id"] == "mix-openai"
                && !page["requests"][0]["usage"].is_null()
                && page["requests"][1]["provider_id"] == "mix-claude"
            {
                break page;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the failed and the served attempt");
    let (served, failed) = (&page["requests"][0], &page["requests"][1]);
    assert_eq!(served["request_id"], failed["request_id"]);
    assert_eq!(failed["status"], 503);
    assert_eq!(served["status"], 200);
    assert_eq!(served["model"], "gpt-mixed");
    assert_eq!(served["requested_model"], "msg-mixed");
    assert_eq!(served["protocol"], "messages", "{served}");

    // The chat account fails too: the Gemini account answers, whole and
    // streamed.
    upstream.fail[0].store(true, Ordering::SeqCst);
    let message = answer(&ask("msg-mixed", false).await);
    assert_eq!(message["content"][0]["text"], "from gemini");
    assert_eq!(message["usage"]["input_tokens"], 41);
    assert!(upstream.last("gemini").get("contents").is_some());
    let text = ask("msg-mixed", true).await;
    let events = messages_client_events(&text);
    assert_eq!(events.first().copied(), Some("message_start"), "{text}");
    assert_eq!(events.last().copied(), Some("message_stop"), "{text}");
    assert!(text.contains("from gemini"), "{text}");
    assert!(!text.contains("[DONE]"), "{text}");

    gateway_task.abort();
    upstream.task.abort();
}
