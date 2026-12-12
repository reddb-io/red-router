// A legacy combo lists steps of any provider format and translates each
// attempt to its step's format and the answer back (`open-sse/translator`,
// `handleComboChat`). Chat, Messages and Responses clients can call the
// same combo with fallback across providers and a shared rotation.
type MixedSeen = Arc<Mutex<Vec<(&'static str, serde_json::Value)>>>;

struct MixedUpstream {
    address: std::net::SocketAddr,
    /// Fails the OpenAI, Anthropic and Responses accounts, in that order.
    fail: Arc<[std::sync::atomic::AtomicBool; 3]>,
    seen: MixedSeen,
    task: tokio::task::JoinHandle<()>,
}

impl MixedUpstream {
    fn last(&self, account: &str) -> serde_json::Value {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(name, _)| *name == account)
            .map(|(_, body)| body.clone())
            .unwrap_or_else(|| panic!("no request reached the {account} account"))
    }

    fn calls(&self, account: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| *name == account)
            .count()
    }
}

/// One upstream per provider protocol, each answering in its own format and
/// naming itself in the text.
async fn mixed_upstream() -> MixedUpstream {
    use std::sync::atomic::AtomicBool;

    let fail = Arc::new([
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
    ]);
    let seen: MixedSeen = Arc::new(Mutex::new(Vec::new()));
    let (openai_fail, openai_seen) = (fail.clone(), seen.clone());
    let (claude_fail, claude_seen) = (fail.clone(), seen.clone());
    let (responses_fail, responses_seen) = (fail.clone(), seen.clone());
    let gemini_seen = seen.clone();
    let app = Router::new()
        .route(
            "/openai/v1/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let (fail, seen) = (openai_fail.clone(), openai_seen.clone());
                async move {
                    assert_eq!(headers["authorization"], "Bearer mix-openai-secret");
                    seen.lock().unwrap().push(("openai", body.clone()));
                    if fail[0].load(Ordering::SeqCst) {
                        return (StatusCode::SERVICE_UNAVAILABLE, "retry").into_response();
                    }
                    if body["stream"] == true {
                        return (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            concat!(
                                "data: {\"id\":\"chatcmpl-mixed\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-mixed\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"from openai\"},\"finish_reason\":null}]}\n\n",
                                "data: {\"id\":\"chatcmpl-mixed\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-mixed\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":1,\"total_tokens\":12}}\n\n",
                                "data: [DONE]\n\n"
                            ),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({
                        "id":"chatcmpl-mixed","object":"chat.completion","created":1,"model":body["model"],
                        "choices":[{"index":0,"message":{"role":"assistant","content":"from openai"},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":11,"completion_tokens":1,"total_tokens":12}
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/claude/v1/messages",
            post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let (fail, seen) = (claude_fail.clone(), claude_seen.clone());
                async move {
                    assert_eq!(headers["x-api-key"], "mix-claude-secret");
                    assert_eq!(headers["anthropic-version"], "2023-06-01");
                    seen.lock().unwrap().push(("claude", body.clone()));
                    if fail[1].load(Ordering::SeqCst) {
                        return (StatusCode::SERVICE_UNAVAILABLE, "retry").into_response();
                    }
                    if body["stream"] == true {
                        return (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            concat!(
                                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_mixed\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-mixed\",\"content\":[],\"stop_reason\":null,\"usage\":{\"input_tokens\":21,\"output_tokens\":0}}}\n\n",
                                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"from claude\"}}\n\n",
                                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":2}}\n\n",
                                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                            ),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({
                        "id":"msg_mixed","type":"message","role":"assistant","model":"claude-mixed",
                        "content":[{"type":"text","text":"from claude"}],
                        "stop_reason":"end_turn",
                        "usage":{"input_tokens":21,"output_tokens":2}
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/responses/v1/responses",
            post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let (fail, seen) = (responses_fail.clone(), responses_seen.clone());
                async move {
                    assert_eq!(headers["authorization"], "Bearer mix-responses-secret");
                    seen.lock().unwrap().push(("responses", body.clone()));
                    if fail[2].load(Ordering::SeqCst) {
                        return (StatusCode::SERVICE_UNAVAILABLE, "retry").into_response();
                    }
                    let events = [
                        serde_json::json!({"type":"response.created","response":{"model":"gpt-4.1"}}),
                        serde_json::json!({"type":"response.output_text.delta","delta":"from "}),
                        serde_json::json!({"type":"response.output_text.delta","delta":"responses"}),
                        serde_json::json!({"type":"response.completed","response":{"model":"gpt-4.1","usage":{"input_tokens":31,"output_tokens":3,"total_tokens":34}}}),
                    ];
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        events
                            .iter()
                            .map(|event| format!("data: {event}\n\n"))
                            .collect::<String>(),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/gemini/v1beta/models/{model_action}",
            post(
                move |uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                    let seen = gemini_seen.clone();
                    async move {
                        assert_eq!(headers["x-goog-api-key"], "mix-gemini-secret");
                        seen.lock().unwrap().push(("gemini", body));
                        let answer = serde_json::json!({
                            "candidates":[{"content":{"role":"model","parts":[{"text":"from gemini"}]},"finishReason":"STOP","index":0}],
                            "usageMetadata":{"promptTokenCount":41,"candidatesTokenCount":4,"totalTokenCount":45},
                            "modelVersion":"gemini-2.5-flash",
                            "responseId":"resp-mixed"
                        });
                        if uri.path().ends_with(":streamGenerateContent") {
                            return (
                                [(header::CONTENT_TYPE, "text/event-stream")],
                                format!("data: {answer}\n\n"),
                            )
                                .into_response();
                        }
                        assert!(uri.path().ends_with("/gemini-2.5-flash:generateContent"));
                        Json(answer).into_response()
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    MixedUpstream {
        address,
        fail,
        seen,
        task,
    }
}

/// The accounts of the mixed combos: one per conversational protocol, and an
/// embeddings account no chat request can be translated for.
async fn mixed_accounts(client: &reqwest::Client, base: &str, address: std::net::SocketAddr) {
    for (id, provider, path, api_key) in [
        (
            "mix-openai",
            "openai-compatible",
            "/openai/v1/chat/completions",
            "mix-openai-secret",
        ),
        (
            "mix-claude",
            "anthropic",
            "/claude/v1/messages",
            "mix-claude-secret",
        ),
        (
            "mix-responses",
            "openai",
            "/responses/v1/responses",
            "mix-responses-secret",
        ),
        (
            "mix-gemini",
            "gemini",
            "/gemini/v1beta/models",
            "mix-gemini-secret",
        ),
        (
            "mix-embed",
            "openai",
            "/embed/v1/embeddings",
            "mix-embed-secret",
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/providers/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":provider,
                "upstream_url":format!("http://{address}{path}"),
                "api_key":api_key
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{id}: {body}");
    }
}

#[tokio::test]
async fn a_chat_combo_mixes_accounts_of_every_translated_protocol() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("mixed-combos.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let upstream = mixed_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    mixed_accounts(&client, &base, upstream.address).await;
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/mixed-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Mixed",
                "api_key":RUST_CLIENT_KEY,
                "enabled":true,
                "scopes":["inference:chat"],
                "allowed_endpoints":["chat"],
                "max_tokens_per_day":1_000_000,
                "reservation_tokens":1_000
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let put_combo = |id: &'static str, body: serde_json::Value| {
        let request = client
            .put(format!("{base}/api/admin/combos/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move {
            let response = request.send().await.unwrap();
            (response.status(), response.text().await.unwrap())
        }
    };

    // One chat combo over an account of every conversational protocol.
    let (status, body) = put_combo(
        "mixed-chat",
        serde_json::json!({
            "strategy":"priority","fallback":true,
            "targets":[
                {"provider_id":"mix-openai","model":"gpt-mixed"},
                {"provider_id":"mix-claude","model":"claude-mixed"},
                {"provider_id":"mix-responses","model":"gpt-4.1"},
                {"provider_id":"mix-gemini","model":"gemini-2.5-flash"}
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(saved["combo"]["protocol"], "openai");
    // The explicit single-family protocols stay valid, and stay single-family.
    let (status, body) = put_combo(
        "gemini-family",
        serde_json::json!({
            "protocol":"openai-to-gemini","strategy":"priority",
            "targets":[{"provider_id":"mix-gemini","model":"gemini-2.5-flash"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Gemini client requests now use the Chat bridge. A non-conversational
    // upstream still has no translation and must be rejected at save time.
    let (status, body) = put_combo(
        "gemini-from-chat",
        serde_json::json!({
            "protocol":"gemini","strategy":"priority",
            "targets":[{"provider_id":"mix-openai","model":"gpt-mixed"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for (reason, combo) in [
        (
            "a single-family combo holds its one provider protocol",
            serde_json::json!({
                "protocol":"openai-to-anthropic","strategy":"priority",
                "targets":[{"provider_id":"mix-openai","model":"gpt-mixed"}]
            }),
        ),
        (
            "a Gemini client cannot dispatch to an embeddings account",
            serde_json::json!({
                "protocol":"gemini","strategy":"priority",
                "targets":[{"provider_id":"mix-embed","model":"text-embedding-3-small"}]
            }),
        ),
        (
            "a chat request has no translation for an embeddings account",
            serde_json::json!({
                "strategy":"priority",
                "targets":[
                    {"provider_id":"mix-openai","model":"gpt-mixed"},
                    {"provider_id":"mix-embed","model":"text-embedding-3-small"}
                ]
            }),
        ),
        (
            "a Google endpoint carries the model in its path",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"mix-gemini","model":"models/gemini-2.5-flash"}]
            }),
        ),
        (
            "a single-family parent cannot flatten a mixed combo",
            serde_json::json!({
                "protocol":"openai-to-anthropic","strategy":"priority",
                "targets":[{"kind":"combo-ref","combo_id":"mixed-chat"}]
            }),
        ),
    ] {
        let (status, body) = put_combo("mixed-refused", combo).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reason}: {body}");
    }
    // A provider pool and a nested combo follow the same rule: the pool's
    // Anthropic accounts and the flattened Gemini family both translate.
    let (status, body) = put_combo(
        "mixed-nested",
        serde_json::json!({
            "strategy":"priority","fallback":true,
            "targets":[
                {"kind":"provider-pool","provider_id":"anthropic","model":"claude-mixed"},
                {"kind":"combo-ref","combo_id":"gemini-family"}
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let ask = |model: &'static str, stream: bool| {
        let mut body = serde_json::json!({
            "model":model,
            "messages":[{"role":"user","content":"hi"}]
        });
        if stream {
            body["stream"] = true.into();
            body["stream_options"] = serde_json::json!({"include_usage":true});
        }
        let request = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&body);
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{model}: {text}");
            text
        }
    };
    let answer = |text: &str| {
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(value["object"], "chat.completion", "{text}");
        value["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };

    // The first target answers untranslated.
    assert_eq!(answer(&ask("mixed-chat", false).await), "from openai");
    let sent = upstream.last("openai");
    assert_eq!(sent["model"], "gpt-mixed");
    assert_eq!(sent["messages"][0]["content"], "hi");
    // The direct provider route reaches a Responses account translated too.
    assert_eq!(
        answer(&ask("openai/gpt-4.1", false).await),
        "from responses"
    );
    // The pool's Anthropic account answers through the Messages translation.
    assert_eq!(answer(&ask("mixed-nested", false).await), "from claude");
    // A chat alias onto a provider of another protocol is translated as well.
    let added = client
        .post(format!("{base}/api/admin/model-aliases"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"alias":"friendly-claude","provider":"anthropic","model":"claude-mixed"}))
        .send()
        .await
        .unwrap();
    assert_eq!(added.status(), StatusCode::OK);
    assert_eq!(answer(&ask("friendly-claude", false).await), "from claude");

    // The OpenAI account fails: the Anthropic account answers, translated.
    upstream.fail[0].store(true, Ordering::SeqCst);
    let text = ask("mixed-chat", false).await;
    assert_eq!(answer(&text), "from claude", "{text}");
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["usage"]["prompt_tokens"], 21, "{text}");
    let sent = upstream.last("claude");
    assert_eq!(sent["model"], "claude-mixed");
    assert_eq!(sent["messages"][0]["content"][0]["text"], "hi", "{sent}");
    assert!(sent["max_tokens"].is_u64(), "{sent}");
    // Both attempts of the request are logged under their own account.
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
            if page["requests"][0]["provider_id"] == "mix-claude"
                && !page["requests"][0]["usage"].is_null()
                && page["requests"][1]["provider_id"] == "mix-openai"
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
    assert_eq!(served["model"], "claude-mixed");
    assert_eq!(served["requested_model"], "mixed-chat");
    let text = ask("mixed-chat", true).await;
    assert!(text.contains("\"content\":\"from claude\""), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");
    assert_eq!(upstream.last("claude")["stream"], true);

    // The Anthropic account fails too: the Responses account answers.
    upstream.fail[1].store(true, Ordering::SeqCst);
    assert_eq!(answer(&ask("mixed-chat", false).await), "from responses");
    let sent = upstream.last("responses");
    assert_eq!(sent["model"], "gpt-4.1");
    assert_eq!(sent["stream"], true);
    assert!(sent.get("input").is_some(), "{sent}");
    assert!(sent.get("messages").is_none(), "{sent}");
    let text = ask("mixed-chat", true).await;
    assert!(text.contains("responses"), "{text}");
    assert!(text.contains("chat.completion.chunk"), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");
    // The nested combo's Gemini account answers after the pool.
    assert_eq!(answer(&ask("mixed-nested", false).await), "from gemini");

    // The Responses account fails as well: the Gemini account answers.
    upstream.fail[2].store(true, Ordering::SeqCst);
    let text = ask("mixed-chat", false).await;
    assert_eq!(answer(&text), "from gemini", "{text}");
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["usage"]["prompt_tokens"], 41, "{text}");
    let sent = upstream.last("gemini");
    assert_eq!(sent["contents"][0]["parts"][0]["text"], "hi", "{sent}");
    let text = ask("mixed-chat", true).await;
    assert!(text.contains("\"content\":\"from gemini\""), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");

    // Each answer is accounted to the account that gave it, in its own
    // provider and model, with the usage that account reported.
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let ledger = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
                "SELECT provider, model, COUNT(*), SUM(tokens_input) FROM redrouter_usage_ledger WHERE key_id='mixed-client' GROUP BY provider, model ORDER BY provider, model",
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            if rows.iter().map(|row| row.2).sum::<i64>() >= 11 {
                break rows;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("eleven settled answers");
    pool.close().await;
    assert_eq!(
        ledger,
        vec![
            ("anthropic".to_owned(), "claude-mixed".to_owned(), 4, 84),
            ("gemini".to_owned(), "gemini-2.5-flash".to_owned(), 3, 123),
            ("openai".to_owned(), "gpt-4.1".to_owned(), 3, 93),
            (
                "openai-compatible".to_owned(),
                "gpt-mixed".to_owned(),
                1,
                11
            ),
        ]
    );

    gateway_task.abort();
    upstream.task.abort();
}

#[derive(Clone, Copy, Debug)]
enum MixedClient {
    Chat,
    Messages,
    Responses,
}

impl MixedClient {
    const ALL: [Self; 3] = [Self::Chat, Self::Messages, Self::Responses];

    fn request(
        self,
        client: &reqwest::Client,
        base: &str,
        model: &str,
        stream: bool,
    ) -> reqwest::RequestBuilder {
        let mut body = serde_json::json!({"model": model, "stream": stream});
        let path = match self {
            Self::Chat => {
                body["messages"] = serde_json::json!([{"role":"user","content":"hi"}]);
                "/v1/chat/completions"
            }
            Self::Messages => {
                body["messages"] = serde_json::json!([{"role":"user","content":"hi"}]);
                body["max_tokens"] = 64.into();
                "/v1/messages"
            }
            Self::Responses => {
                body["input"] = "hi".into();
                body["max_output_tokens"] = 64.into();
                "/v1/responses"
            }
        };
        let request = client
            .post(format!("{base}{path}"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&body);
        match self {
            Self::Messages => request.header("anthropic-version", "2023-06-01"),
            _ => request,
        }
    }

    async fn assert_reply(
        self,
        client: &reqwest::Client,
        base: &str,
        model: &str,
        stream: bool,
        expected: &str,
    ) {
        let response = self
            .request(client, base, model, stream)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let is_sse = response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream");
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{self:?} {model}: {text}");
        assert_eq!(is_sse, stream, "{self:?} {model}: {text}");
        if stream {
            let (terminal, delta) = match self {
                Self::Chat => ("data: [DONE]", "/choices/0/delta/content"),
                Self::Messages => ("event: message_stop", "/delta/text"),
                Self::Responses => ("event: response.completed", "/delta"),
            };
            let output: String = text
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .filter(|data| *data != "[DONE]")
                .map(|data| serde_json::from_str::<serde_json::Value>(data).unwrap())
                .filter_map(|event| event.pointer(delta)?.as_str().map(str::to_owned))
                .collect();
            assert_eq!(output, expected, "{self:?} {model}: {text}");
            assert!(text.lines().any(|line| line == terminal), "{text}");
        } else {
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            let (kind, expected_kind, content) = match self {
                Self::Chat => ("object", "chat.completion", "/choices/0/message/content"),
                Self::Messages => ("type", "message", "/content/0/text"),
                Self::Responses => ("object", "response", "/output/0/content/0/text"),
            };
            assert_eq!(value[kind], expected_kind, "{self:?} {model}: {text}");
            assert_eq!(
                value.pointer(content).and_then(serde_json::Value::as_str),
                Some(expected),
                "{self:?} {model}: {text}"
            );
        }
    }
}

#[tokio::test]
async fn nested_combo_checks_concrete_accounts_before_saving_and_dispatching() {
    let (_directory, control) = messages_client_control("nested-accounts.sqlite").await;
    let upstream = mixed_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    mixed_accounts(&client, &base, upstream.address).await;
    let put = |path: &str, body: serde_json::Value, expected: StatusCode| {
        let path = path.to_owned();
        let request = client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(
                response.status(),
                expected,
                "{path}: {}",
                response.text().await.unwrap()
            );
        }
    };

    // Messages can serve many account protocols, but this particular combo
    // contains only Claude. The single-family parent can translate for it.
    put(
        "combos/nested-messages",
        serde_json::json!({
            "protocol":"anthropic",
            "targets":[{"provider_id":"mix-claude","model":"claude-mixed"}]
        }),
        StatusCode::OK,
    )
    .await;
    let parent = |child: &str| {
        serde_json::json!({
            "protocol":"openai-to-anthropic",
            "targets":[{"kind":"combo-ref","combo_id":child}]
        })
    };
    put(
        "combos/nested-family",
        parent("nested-messages"),
        StatusCode::OK,
    )
    .await;
    put(
        "client-keys/nested-client",
        serde_json::json!({
            "label":"Nested","api_key":RUST_CLIENT_KEY,"enabled":true,
            "allowed_models":["nested-family"],"allowed_combos":["nested-family"]
        }),
        StatusCode::OK,
    )
    .await;
    MixedClient::Chat
        .assert_reply(&client, &base, "nested-family", false, "from claude")
        .await;

    // Insert a second, broad parent. An otherwise legal edit of the leaf
    // must still respect the single-family grandparent, even through a pool.
    put(
        "combos/nested-bridge",
        serde_json::json!({
            "protocol":"openai-responses",
            "targets":[{"kind":"combo-ref","combo_id":"nested-messages"}]
        }),
        StatusCode::OK,
    )
    .await;
    put(
        "combos/nested-family",
        parent("nested-bridge"),
        StatusCode::OK,
    )
    .await;
    put(
        "combos/nested-messages",
        serde_json::json!({
            "protocol":"anthropic",
            "targets":[{"kind":"provider-pool","provider_id":"anthropic","model":"claude-mixed"}]
        }),
        StatusCode::OK,
    )
    .await;
    put(
        "combos/nested-messages",
        serde_json::json!({
            "protocol":"anthropic",
            "targets":[
                 {"provider_id":"mix-claude","model":"claude-mixed"},
                 {"provider_id":"mix-openai","model":"gpt-mixed"}
            ]
        }),
        StatusCode::BAD_REQUEST,
    )
    .await;
    put(
        "providers/nested-unreachable",
        serde_json::json!({
            "provider":"anthropic","api_key":"mix-openai-secret",
            "upstream_url":format!("http://{}/openai/v1/chat/completions", upstream.address)
        }),
        // A valid provider conflicts with the live ancestor combo.
        StatusCode::CONFLICT,
    )
    .await;
    // Nesting cannot bypass the strategy guard for a pool.
    put(
        "combos/nested-rr",
        serde_json::json!({
            "strategy":"round-robin",
            "targets":[{"kind":"combo-ref","combo_id":"nested-messages"}]
        }),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let persisted = client
        .get(format!("{base}/api/admin/combos"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let leaf = persisted["combos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|combo| combo["id"] == "nested-messages")
        .unwrap();
    assert_eq!(leaf["targets"][0]["kind"], "provider-pool");
    for (protocol, stream) in [
        (MixedClient::Chat, true),
        (MixedClient::Messages, false),
        (MixedClient::Responses, false),
    ] {
        protocol
            .assert_reply(&client, &base, "nested-family", stream, "from claude")
            .await;
    }
    assert_eq!(upstream.calls("claude"), 4);
    assert_eq!(upstream.calls("openai"), 0);
    gateway_task.abort();
    upstream.task.abort();
}

#[tokio::test]
async fn one_combo_rotates_and_falls_back_across_all_three_clients() {
    let (_directory, control) = messages_client_control("combo-clients.sqlite").await;
    let upstream = mixed_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    mixed_accounts(&client, &base, upstream.address).await;

    // The fixture reuses the same prompt. Isolate round-robin from affinity,
    // which deliberately returns a conversation to its last connection.
    for (path, body) in [
        (
            "global-settings/combo_sticky_round_robin_limit",
            serde_json::json!(2),
        ),
        (
            "global-settings/session_stickiness",
            serde_json::json!(false),
        ),
        (
            "global-settings/prompt_cache_affinity",
            serde_json::json!(false),
        ),
        (
            "combos/nested-gemini",
            serde_json::json!({
                "protocol":"openai-to-gemini",
                "targets":[{"provider_id":"mix-gemini","model":"gemini-2.5-flash"}]
            }),
        ),
        (
            "combos/shared-combo",
            serde_json::json!({
                "protocol":"openai","strategy":"round-robin","fallback":true,
                "connection_aware_expansion":{"enabled":true},
                "targets":[
                    {"provider_id":"mix-openai","model":"gpt-mixed"},
                    {"kind":"provider-pool","provider_id":"anthropic","model":"claude-mixed"},
                    {"kind":"combo-ref","combo_id":"nested-gemini"}
                ]
            }),
        ),
        (
            "client-keys/shared-combo-client",
            serde_json::json!({
                "label":"Shared combo", "api_key":RUST_CLIENT_KEY, "enabled":true,
                "allowed_models":["shared-combo"], "allowed_combos":["shared-combo"]
            }),
        ),
    ] {
        let response = client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(
            status,
            StatusCode::OK,
            "{path}: {}",
            response.text().await.unwrap()
        );
    }
    for protocol in MixedClient::ALL {
        for forbidden in ["nested-gemini", "openai-compatible/gpt-mixed"] {
            let response = protocol
                .request(&client, &base, forbidden, false)
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{protocol:?} {forbidden}"
            );
        }
    }
    assert!(upstream.seen.lock().unwrap().is_empty());

    // Two successes from different clients complete each sticky batch.
    // Each endpoint is tested in JSON and SSE on this same public model.
    for (protocol, stream, expected) in [
        (MixedClient::Chat, false, "from openai"),
        (MixedClient::Messages, true, "from openai"),
        (MixedClient::Responses, false, "from claude"),
        (MixedClient::Chat, true, "from claude"),
        (MixedClient::Messages, false, "from gemini"),
        (MixedClient::Responses, true, "from gemini"),
    ] {
        protocol
            .assert_reply(&client, &base, "shared-combo", stream, expected)
            .await;
    }
    assert_eq!(upstream.calls("openai"), 2);
    assert_eq!(upstream.calls("claude"), 2);
    assert_eq!(upstream.calls("gemini"), 2);

    upstream.fail[0].store(true, Ordering::SeqCst);
    MixedClient::Responses
        .assert_reply(&client, &base, "shared-combo", false, "from claude")
        .await;
    assert_eq!(
        upstream.calls("openai"),
        3,
        "the rotation returned to OpenAI"
    );
    assert_eq!(
        upstream.calls("claude"),
        3,
        "the Anthropic pool served fallback"
    );

    gateway_task.abort();
    upstream.task.abort();
}

// A legacy combo whose steps span provider formats adopts whole as one chat
// combo; a step on an account without a chat translation is refused by name.
#[tokio::test]
async fn a_mixed_legacy_combo_adopts_whole_and_walks_its_protocols() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("mixed-adoption.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let upstream = mixed_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    mixed_accounts(&client, &base, upstream.address).await;
    assert_eq!(
        client
            .put(format!("{base}/api/admin/client-keys/mixed-adopt-client"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({"label":"Mixed adoption", "api_key":RUST_CLIENT_KEY, "enabled":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // The archive the cutover writes: the legacy `combos` rows verbatim.
    let db = sqlx::SqlitePool::connect(&url).await.unwrap();
    sqlx::raw_sql("CREATE TABLE redrouter_legacy_combos (__legacy_rowid INTEGER,id TEXT,name TEXT,data TEXT,sort_order INTEGER,created_at TEXT,updated_at TEXT,context_cache_protection INTEGER)")
        .execute(&db)
        .await
        .unwrap();
    for (id, name, sort_order, data) in [
        (
            "legacy-mixed-id",
            "legacy-mixed",
            1,
            serde_json::json!({
                "id":"legacy-mixed-id","name":"legacy-mixed","strategy":"priority",
                "models":[
                    "openai-compatible/gpt-mixed",
                    "anthropic/claude-mixed",
                    {"kind":"model","providerId":"gemini","model":"gemini-2.5-flash","connectionId":"mix-gemini"}
                ]
            }),
        ),
        (
            "legacy-embed-id",
            "legacy-embed",
            2,
            // The `openai` accounts: a Responses account and an embeddings one.
            serde_json::json!({
                "id":"legacy-embed-id","name":"legacy-embed",
                "models":["anthropic/claude-mixed","openai/text-embedding-3-small"]
            }),
        ),
    ] {
        sqlx::query("INSERT INTO redrouter_legacy_combos VALUES (?,?,?,?,?,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z',0)")
            .bind(sort_order)
            .bind(id)
            .bind(name)
            .bind(data.to_string())
            .bind(sort_order)
            .execute(&db)
            .await
            .unwrap();
    }
    db.close().await;

    let staged = client
        .get(format!("{base}/api/admin/legacy-combos"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let combos = staged["combos"].as_array().unwrap();
    assert_eq!(combos.len(), 2, "{staged}");
    assert_eq!(combos[0]["name"], "legacy-mixed");
    assert_eq!(combos[0]["steps"], 3);
    assert!(combos[0].get("refusal").is_none(), "{staged}");
    let refusal = serde_json::json!({
        "reason":"legacy combo step provider has no chat translation",
        "field":"models[1]"
    });
    assert_eq!(combos[1]["refusal"], refusal, "{staged}");
    let adopt = |id: &'static str| {
        client
            .post(format!("{base}/api/admin/legacy-combos/{id}/adopt"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({}))
            .send()
    };
    let response = adopt("legacy-embed-id").await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap()["refusal"],
        refusal
    );

    let response = adopt("legacy-mixed-id").await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let adopted: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(adopted["combo"]["id"], "legacy-mixed");
    assert_eq!(adopted["combo"]["protocol"], "openai");
    assert_eq!(adopted["combo"]["enabled"], true);
    let targets = &adopted["combo"]["targets"];
    assert_eq!(targets[0]["kind"], "provider-pool");
    assert_eq!(targets[0]["provider_id"], "openai-compatible");
    assert_eq!(targets[1]["kind"], "provider-pool");
    assert_eq!(targets[1]["provider_id"], "anthropic");
    assert_eq!(targets[2]["provider_id"], "mix-gemini");

    // After adoption every client can use the same name. The OpenAI step
    // fails, so each JSON reply comes from the Anthropic pool.
    upstream.fail[0].store(true, Ordering::SeqCst);
    for protocol in MixedClient::ALL {
        protocol
            .assert_reply(&client, &base, "legacy-mixed", false, "from claude")
            .await;
    }
    assert!(upstream.calls("openai") >= 1);
    assert_eq!(upstream.calls("gemini"), 0);
    // The Anthropic step fails too; the pinned Gemini account streams.
    upstream.fail[1].store(true, Ordering::SeqCst);
    for protocol in MixedClient::ALL {
        protocol
            .assert_reply(&client, &base, "legacy-mixed", true, "from gemini")
            .await;
    }
    assert_eq!(upstream.calls("gemini"), 3);
    assert_eq!(upstream.calls("responses"), 0);

    gateway_task.abort();
    upstream.task.abort();
}

#[tokio::test]
async fn direct_model_discovery_lists_translated_accounts_with_dispatch_filters() {
    use serde_json::{json, Value};
    let (_directory, control) = messages_client_control("discovery-translated.sqlite").await;
    let upstream = mixed_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    mixed_accounts(&client, &base, upstream.address).await;
    // The "openai" pool has only Responses and embeddings accounts. The
    // latter must never publish chat rows, even with the same provider ID.
    for (provider, id, hidden) in [
        ("openai", "gpt-4.1", false),
        ("openai", "private-price", true),
        ("openai", "not-for-this-key", false),
        ("openai", "excluded", false),
        ("gemini", "gemini-2.5-flash", false),
        ("gemini", "unsafe/model", false),
    ] {
        client
            .post(format!("{base}/api/admin/provider-models"))
            .bearer_auth(ADMIN_KEY)
            .json(&json!({"provider":provider,"metadata":{"id":id},"hidden":hidden}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    client
        .put(format!(
            "{base}/api/admin/providers/mix-responses/model-rules"
        ))
        .bearer_auth(ADMIN_KEY)
        .json(&json!({"excluded_models":["excluded"],"revision":null}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let list = |id: &str, key: &str, extra: Value| {
        let mut body = json!({
            "label":id, "api_key":key, "scopes":["inference:chat"],
            "allowed_models":["openai/*","gemini/*"],
            "blocked_models":["openai/not-for-this-key"],
            "public_models_only":true
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let save = client
            .put(format!("{base}/api/admin/client-keys/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body);
        let models = client.get(format!("{base}/v1/models")).bearer_auth(key);
        async move {
            save.send().await.unwrap().error_for_status().unwrap();
            let listed = models
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            let mut ids = listed["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            ids.sort();
            ids
        }
    };
    assert!(list(
        "embed-only",
        "translated-embed-key-1234567890",
        json!({"allowed_provider_ids":["mix-embed"]})
    )
    .await
    .is_empty());
    assert_eq!(
        list(
            "responses-only",
            "translated-responses-key-1234567890",
            json!({"allowed_provider_ids":["mix-responses"]})
        )
        .await,
        ["openai/gpt-4.1"]
    );
    assert!(list(
        "combos-only",
        "translated-combos-key-1234567890",
        json!({"catalog_scope":"combos"})
    )
    .await
    .is_empty());
    // A descriptive catalog entry alone is visible only to keys that
    // allow models beyond the operator's published inventory.
    assert_eq!(
        list(
            "descriptive",
            "translated-catalog-key-1234567890",
            json!({"public_models_only":false,"allowed_models":["openai/gpt-3.5-turbo"]})
        )
        .await,
        ["openai/gpt-3.5-turbo"]
    );
    assert_eq!(
        list("translated", RUST_CLIENT_KEY, json!({})).await,
        ["gemini/gemini-2.5-flash", "openai/gpt-4.1"]
    );
    assert!(upstream.seen.lock().unwrap().is_empty());

    for (model, expected) in [
        ("openai/gpt-4.1", "from responses"),
        ("gemini/gemini-2.5-flash", "from gemini"),
    ] {
        for stream in [false, true] {
            MixedClient::Chat
                .assert_reply(&client, &base, model, stream, expected)
                .await;
        }
    }
    for model in [
        "openai/gpt-3.5-turbo",
        "openai/not-for-this-key",
        "openai/excluded",
        "gemini/unsafe/model",
    ] {
        let response = MixedClient::Chat
            .request(&client, &base, model, false)
            .send()
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::OK, "{model}");
    }
    assert_eq!(upstream.calls("responses"), 2);
    assert_eq!(upstream.calls("gemini"), 2);
    gateway_task.abort();
    upstream.task.abort();
}

#[tokio::test]
async fn gemini_client_routes_a_combo_and_never_forwards_the_google_action_to_chat() {
    use serde_json::{json, Value};
    let (_directory, control) = messages_client_control("gemini-hub.sqlite").await;
    let upstream = mixed_upstream().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    mixed_accounts(&client, &base, upstream.address).await;
    for (path, body) in [
        (
            "combos/gemini-hub",
            json!({
                "protocol":"openai","fallback":true,
                "targets":[
                    {"provider_id":"mix-openai","model":"gpt-mixed"},
                    {"provider_id":"mix-claude","model":"claude-mixed"}
                ]
            }),
        ),
        (
            "client-keys/gemini-hub-client",
            json!({
                "label":"Gemini client","api_key":RUST_CLIENT_KEY,"enabled":true,
                "allowed_models":["gemini-hub","openai-compatible/gpt-mixed"],
                "allowed_combos":["gemini-hub"]
            }),
        ),
    ] {
        client
            .put(format!("{base}/api/admin/{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let prompt = json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}],
        "generationConfig":{"maxOutputTokens":64}});
    let invoke = |action: &str, request: &Value| {
        client
            .post(format!("{base}/v1beta/models/{action}"))
            .header("x-goog-api-key", RUST_CLIENT_KEY)
            .json(request)
    };
    let mut unsupported = prompt.clone();
    unsupported["cachedContent"] = "cachedContents/local".into();
    let refused = invoke("gemini-hub:generateContent", &unsupported)
        .send()
        .await
        .unwrap();
    assert_eq!(
        refused.status(),
        StatusCode::BAD_REQUEST,
        "{}",
        refused.text().await.unwrap()
    );
    assert!(upstream.seen.lock().unwrap().is_empty());

    for route in [
        "openai-compatible/gpt-mixed:generateContent",
        "gemini-hub:generateContent",
    ] {
        let result: Value = invoke(route, &prompt)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            result["candidates"][0]["content"]["parts"][0]["text"],
            "from openai"
        );
        assert_eq!(result["candidates"][0]["finishReason"], "STOP");
        assert_eq!(result["usageMetadata"]["totalTokenCount"], 12);
        let sent = upstream.last("openai");
        assert_eq!(sent["messages"][0]["content"], "hi");
        assert_eq!(sent["model"], "gpt-mixed");
        assert!(sent.get("contents").is_none());
    }
    for (retry, text) in [(false, "from openai"), (true, "from claude")] {
        upstream.fail[0].store(retry, Ordering::SeqCst);
        let response = invoke("gemini-hub:streamGenerateContent?alt=sse", &prompt)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let wire = response.text().await.unwrap();
        assert!(!wire.contains("[DONE]"));
        assert!(!wire.contains("mix-openai-secret"));
        let frames = wire
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|data| serde_json::from_str::<Value>(data).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            frames
                .iter()
                .filter(|v| v["candidates"][0]["content"]["parts"][0]["text"] == text)
                .count(),
            1
        );
        assert_eq!(
            frames
                .iter()
                .filter(|v| v["candidates"][0]["finishReason"] == "STOP")
                .count(),
            1
        );
        assert_eq!(
            frames
                .iter()
                .filter(|v| v.get("usageMetadata").is_some())
                .count(),
            1
        );
    }
    assert_eq!(upstream.calls("claude"), 1);
    gateway_task.abort();
    upstream.task.abort();
}
