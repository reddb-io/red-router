// The legacy translator hub serves an OpenAI Responses client (the Codex CLI,
// for one) from an account of any format: the request becomes an OpenAI chat
// request, is translated for the account, and the answer comes back as a
// Responses object or as Responses stream events (`open-sse/translator`,
// openai-responses -> openai -> target). The native attempt keeps the protocol
// the chat client uses for the account and the Responses client translator
// wraps it (`client_translation`); a Responses account keeps the untranslated
// passthrough.

/// A `/v1/responses` request (or one of its sub-routes), answered 200: the
/// body text.
async fn responses_client_ask(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    body: serde_json::Value,
) -> String {
    let response = client
        .post(format!("{base}{path}"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{}: {text}", body["model"]);
    text
}

/// The `event:` names of a Responses stream, in order.
fn responses_client_events(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("event: "))
        .collect()
}

/// The text of a chat message whose content is a string or text parts.
fn responses_client_text(message: &serde_json::Value) -> String {
    match &message["content"] {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect(),
        _ => String::new(),
    }
}

/// The newest request log rows, once `ready` accepts them.
async fn responses_client_log(
    client: &reqwest::Client,
    base: &str,
    ready: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = client
                .get(format!("{base}/api/admin/request-log"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let page = response.json::<serde_json::Value>().await.unwrap();
            if ready(&page) {
                break page;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the request log rows")
}

#[tokio::test]
async fn a_responses_client_is_served_by_an_openai_compatible_account() {
    let (_directory, control) = messages_client_control("responses-client-openai.sqlite").await;
    let (address, seen, upstream_task) = messages_client_openai_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let saved = client
        .put(format!("{base}/api/admin/providers/rsp-openai"))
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
    // A Responses combo holds an account that only speaks chat completions.
    let combo = client
        .put(format!("{base}/api/admin/combos/rsp-code"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "protocol":"openai-responses","strategy":"priority",
            "targets":[{"provider_id":"rsp-openai","model":"gpt-rsp"}]
        }))
        .send()
        .await
        .unwrap();
    let status = combo.status();
    let body = combo.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let last = || seen.lock().unwrap().last().cloned().unwrap();
    let weather = serde_json::json!([{
        "type":"function","name":"get_weather","description":"Weather of a city",
        "parameters":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}
    }]);

    // A whole answer: the account sees a chat request, the client a response.
    let text = responses_client_ask(
        &client,
        &base,
        "/v1/responses",
        serde_json::json!({
            "model":"rsp-code","max_output_tokens":64,"instructions":"be brief","store":false,
            "input":[{"role":"user","content":[{"type":"input_text","text":"hi"}]}]
        }),
    )
    .await;
    let response: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(response["object"], "response", "{text}");
    assert_eq!(response["status"], "completed", "{text}");
    assert_eq!(response["output"][0]["type"], "message", "{text}");
    assert_eq!(response["output"][0]["role"], "assistant", "{text}");
    assert_eq!(
        response["output"][0]["content"][0]["type"], "output_text",
        "{text}"
    );
    assert_eq!(
        response["output"][0]["content"][0]["text"], "Hello there",
        "{text}"
    );
    assert_eq!(response["output_text"], "Hello there", "{text}");
    assert_eq!(response["usage"]["input_tokens"], 9, "{text}");
    assert_eq!(response["usage"]["output_tokens"], 3, "{text}");
    assert!(response.get("choices").is_none(), "{text}");
    let sent = last();
    assert_eq!(sent["model"], "gpt-rsp", "{sent}");
    assert_eq!(sent["messages"][0]["role"], "system", "{sent}");
    assert_eq!(
        responses_client_text(&sent["messages"][0]),
        "be brief",
        "{sent}"
    );
    assert_eq!(sent["messages"][1]["role"], "user", "{sent}");
    assert_eq!(responses_client_text(&sent["messages"][1]), "hi", "{sent}");
    assert_eq!(sent["max_tokens"], 64, "{sent}");
    for responses_only in ["input", "instructions", "max_output_tokens", "store"] {
        assert!(
            sent.get(responses_only).is_none(),
            "{responses_only}: {sent}"
        );
    }

    // Tools: the definitions and the choice are translated, and the call
    // comes back as a function_call item.
    let text = responses_client_ask(
        &client,
        &base,
        "/v1/responses",
        serde_json::json!({
            "model":"rsp-code","tools":weather,"tool_choice":"required",
            "input":"weather in Rio?"
        }),
    )
    .await;
    let response: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(response["status"], "completed", "{text}");
    let call = response["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap_or_else(|| panic!("no function_call item: {text}"));
    assert_eq!(call["call_id"], "call_weather", "{text}");
    assert_eq!(call["name"], "get_weather", "{text}");
    let arguments: serde_json::Value =
        serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(arguments["city"], "Rio", "{text}");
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
    assert_eq!(
        responses_client_text(&sent["messages"][0]),
        "weather in Rio?",
        "{sent}"
    );
    // The call and its output of the next turn travel as a chat tool call
    // and a chat tool message.
    responses_client_ask(
        &client,
        &base,
        "/v1/responses",
        serde_json::json!({
            "model":"rsp-code","tools":weather,
            "input":[
                {"role":"user","content":"weather in Rio?"},
                {"type":"function_call","call_id":"call_weather","name":"get_weather","arguments":"{\"city\":\"Rio\"}"},
                {"type":"function_call_output","call_id":"call_weather","output":"sunny"}
            ]
        }),
    )
    .await;
    let sent = last();
    let turns = sent["messages"].as_array().unwrap();
    let called = turns
        .iter()
        .find(|message| message["role"] == "assistant")
        .unwrap_or_else(|| panic!("no assistant turn: {sent}"));
    assert_eq!(called["tool_calls"][0]["id"], "call_weather", "{sent}");
    assert_eq!(
        called["tool_calls"][0]["function"]["name"], "get_weather",
        "{sent}"
    );
    let result = turns
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap_or_else(|| panic!("no tool turn: {sent}"));
    assert_eq!(result["tool_call_id"], "call_weather", "{sent}");
    assert_eq!(responses_client_text(result), "sunny", "{sent}");

    // A stream: chat chunks in, Responses events out, with the usage.
    let text = responses_client_ask(
        &client,
        &base,
        "/v1/responses",
        serde_json::json!({
            "model":"rsp-code","stream":true,
            "input":[{"role":"user","content":[{"type":"input_text","text":"hi"}]}]
        }),
    )
    .await;
    let events = responses_client_events(&text);
    assert_eq!(events.first().copied(), Some("response.created"), "{text}");
    assert_eq!(events.last().copied(), Some("response.completed"), "{text}");
    assert_eq!(
        events
            .iter()
            .filter(|name| **name == "response.output_text.delta")
            .count(),
        2,
        "{text}"
    );
    assert!(text.contains("\"delta\":\"Hello\""), "{text}");
    assert!(text.contains("\"delta\":\" there\""), "{text}");
    assert!(text.contains("\"input_tokens\":9"), "{text}");
    assert!(!text.contains("[DONE]"), "{text}");
    assert!(!text.contains("chat.completion.chunk"), "{text}");
    let sent = last();
    assert_eq!(sent["stream"], true, "{sent}");
    assert_eq!(sent["stream_options"]["include_usage"], true, "{sent}");

    // A streamed tool call: the item opens with the name and the arguments
    // arrive as deltas.
    let text = responses_client_ask(
        &client,
        &base,
        "/v1/responses",
        serde_json::json!({
            "model":"rsp-code","stream":true,"tools":weather,
            "input":"weather in Rio?"
        }),
    )
    .await;
    let events = responses_client_events(&text);
    assert!(text.contains("\"type\":\"function_call\""), "{text}");
    assert!(text.contains("\"name\":\"get_weather\""), "{text}");
    assert!(
        events.contains(&"response.function_call_arguments.delta"),
        "{text}"
    );
    assert!(
        events.contains(&"response.function_call_arguments.done"),
        "{text}"
    );
    assert_eq!(events.last().copied(), Some("response.completed"), "{text}");
    // The streamed answer is accounted from the chat usage chunk and logged
    // under the client's protocol.
    let page = responses_client_log(&client, &base, |page| {
        page["requests"][0]["stream"] == true && !page["requests"][0]["usage"].is_null()
    })
    .await;
    let row = &page["requests"][0];
    assert_eq!(row["protocol"], "responses", "{row}");
    assert_eq!(row["provider_id"], "rsp-openai", "{row}");
    assert_eq!(row["model"], "gpt-rsp", "{row}");
    assert_eq!(row["usage"]["tokens_input"], 9, "{row}");
    assert_eq!(row["usage"]["tokens_output"], 3, "{row}");

    // Compaction is a Responses request answered as one object (legacy
    // handleResponsesPost with compact): on a chat account it is translated
    // like any other.
    let text = responses_client_ask(
        &client,
        &base,
        "/v1/responses/compact",
        serde_json::json!({
            "model":"rsp-code","stream":true,
            "input":[{"role":"user","content":[{"type":"input_text","text":"hi"}]}]
        }),
    )
    .await;
    let response: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(response["object"], "response", "{text}");
    assert_eq!(response["output_text"], "Hello there", "{text}");
    assert_ne!(last()["stream"], true);

    // A request the chat form cannot carry is refused, never sent on.
    let calls = seen.lock().unwrap().len();
    let refused = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"rsp-code","input":"hi","tools":[{"type":"computer_use_preview"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refusal = refused.json::<serde_json::Value>().await.unwrap();
    assert_eq!(refusal["error"]["type"], "unsupported_feature", "{refusal}");
    assert_eq!(seen.lock().unwrap().len(), calls);
    // A continuation needs the stored conversation whatever the account.
    let continued = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"rsp-code","input":"and now?","previous_response_id":"resp_unknown"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(continued.status(), StatusCode::BAD_REQUEST);
    let continued = continued.json::<serde_json::Value>().await.unwrap();
    assert_eq!(
        continued["error"]["code"], "previous_response_not_found",
        "{continued}"
    );
    assert_eq!(seen.lock().unwrap().len(), calls);

    gateway_task.abort();
    upstream_task.abort();
}

#[tokio::test]
async fn a_responses_combo_falls_back_across_protocols() {
    let (_directory, control) = messages_client_control("responses-client-mixed.sqlite").await;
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
    // One Responses combo over a Responses, a chat, an Anthropic and a Gemini
    // account.
    put_combo(
        "rsp-mixed",
        serde_json::json!({
            "protocol":"openai-responses","strategy":"priority","fallback":true,
            "targets":[
                {"provider_id":"mix-responses","model":"gpt-4.1"},
                {"provider_id":"mix-openai","model":"gpt-mixed"},
                {"provider_id":"mix-claude","model":"claude-mixed"},
                {"provider_id":"mix-gemini","model":"gemini-2.5-flash"}
            ]
        }),
    )
    .await;
    // A Responses combo flattens a chat combo.
    put_combo(
        "rsp-chat-family",
        serde_json::json!({
            "strategy":"priority",
            "targets":[{"provider_id":"mix-openai","model":"gpt-mixed"}]
        }),
    )
    .await;
    put_combo(
        "rsp-nested",
        serde_json::json!({
            "protocol":"openai-responses","strategy":"priority",
            "targets":[{"kind":"combo-ref","combo_id":"rsp-chat-family"}]
        }),
    )
    .await;
    let ask = |model: &'static str, stream: bool| {
        let mut body = serde_json::json!({
            "model":model,
            "input":[{"role":"user","content":[{"type":"input_text","text":"hi"}]}]
        });
        if stream {
            body["stream"] = true.into();
        }
        responses_client_ask(&client, &base, "/v1/responses", body)
    };
    let answer = |text: &str| {
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(value["object"], "response", "{text}");
        assert_eq!(value["status"], "completed", "{text}");
        assert!(value.get("choices").is_none(), "{text}");
        value
    };

    // The Responses account answers untranslated: it sees the client's body.
    let text = ask("rsp-mixed", true).await;
    assert!(text.contains("\"responses\""), "{text}");
    let sent = upstream.last("responses");
    assert_eq!(sent["model"], "gpt-4.1", "{sent}");
    assert!(sent.get("input").is_some(), "{sent}");
    assert!(sent.get("messages").is_none(), "{sent}");
    assert_eq!(upstream.calls("openai"), 0);
    // The nested chat combo's account answers through the chat form.
    let response = answer(&ask("rsp-nested", false).await);
    assert_eq!(response["output_text"], "from openai");
    // A direct provider route and an alias reach other protocols the same way.
    let response = answer(&ask("gemini/gemini-2.5-flash", false).await);
    assert_eq!(response["output_text"], "from gemini");
    assert_eq!(response["usage"]["input_tokens"], 41);
    let sent = upstream.last("gemini");
    assert!(sent.get("contents").is_some(), "{sent}");
    assert!(sent.get("input").is_none(), "{sent}");
    let added = client
        .post(format!("{base}/api/admin/model-aliases"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"alias":"friendly-gemini","provider":"gemini","model":"gemini-2.5-flash"}))
        .send()
        .await
        .unwrap();
    assert_eq!(added.status(), StatusCode::OK);
    let response = answer(&ask("friendly-gemini", false).await);
    assert_eq!(response["output_text"], "from gemini");

    // The Responses account fails: the chat account answers, translated.
    upstream.fail[2].store(true, Ordering::SeqCst);
    let response = answer(&ask("rsp-mixed", false).await);
    assert_eq!(response["output_text"], "from openai");
    assert_eq!(response["output"][0]["type"], "message");
    assert_eq!(response["usage"]["input_tokens"], 11);
    let sent = upstream.last("openai");
    assert_eq!(sent["model"], "gpt-mixed", "{sent}");
    assert_eq!(sent["messages"][0]["role"], "user", "{sent}");
    assert_eq!(responses_client_text(&sent["messages"][0]), "hi", "{sent}");
    assert!(sent.get("input").is_none(), "{sent}");
    // Both attempts are logged under the client's protocol and their account,
    // and the served one carries the usage of the chat answer.
    let page = responses_client_log(&client, &base, |page| {
        page["requests"][0]["provider_id"] == "mix-openai"
            && !page["requests"][0]["usage"].is_null()
            && page["requests"][1]["provider_id"] == "mix-responses"
    })
    .await;
    let (served, failed) = (&page["requests"][0], &page["requests"][1]);
    assert_eq!(served["request_id"], failed["request_id"]);
    assert_eq!(failed["status"], 503);
    assert_eq!(served["status"], 200);
    assert_eq!(served["model"], "gpt-mixed");
    assert_eq!(served["requested_model"], "rsp-mixed");
    assert_eq!(served["protocol"], "responses", "{served}");
    assert_eq!(served["usage"]["tokens_input"], 11, "{served}");
    assert_eq!(served["usage"]["tokens_output"], 1, "{served}");

    // The chat account fails too: the Anthropic account answers.
    upstream.fail[0].store(true, Ordering::SeqCst);
    let response = answer(&ask("rsp-mixed", false).await);
    assert_eq!(response["output_text"], "from claude");
    assert_eq!(response["usage"]["input_tokens"], 21);
    // And then the Gemini account, whole and streamed.
    upstream.fail[1].store(true, Ordering::SeqCst);
    let response = answer(&ask("rsp-mixed", false).await);
    assert_eq!(response["output_text"], "from gemini");
    assert_eq!(response["usage"]["input_tokens"], 41);
    let sent = upstream.last("claude");
    assert_eq!(sent["model"], "claude-mixed", "{sent}");
    assert!(sent.get("messages").is_some(), "{sent}");
    let text = ask("rsp-mixed", true).await;
    let events = responses_client_events(&text);
    assert_eq!(events.first().copied(), Some("response.created"), "{text}");
    assert_eq!(events.last().copied(), Some("response.completed"), "{text}");
    assert!(text.contains("from gemini"), "{text}");
    assert!(!text.contains("[DONE]"), "{text}");

    gateway_task.abort();
    upstream.task.abort();
}
