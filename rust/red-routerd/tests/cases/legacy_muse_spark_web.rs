/// What the fake Meta AI saw: GraphQL calls (request URI, cookie, body) and
/// WebSocket sessions (request URI, cookie, query, intro JSON).
#[derive(Default)]
struct MetaAiSeen {
    graphql: Vec<(String, String, serde_json::Value)>,
    sockets: Vec<(String, String, String, serde_json::Value)>,
}

/// A fake meta.ai: the GraphQL endpoint and the gateway WebSocket, which
/// answers the current `answer` as a full snapshot of its first five bytes
/// and a patch delta with the rest, then closes. Reached directly or as an
/// HTTP proxy (absolute-form request URIs).
async fn fake_meta_ai(
    answer: Arc<Mutex<String>>,
) -> (
    String,
    u16,
    Arc<Mutex<MetaAiSeen>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::extract::{ws::Message as WsMessage, WebSocketUpgrade};
    let seen = Arc::new(Mutex::new(MetaAiSeen::default()));
    let graphql_seen = seen.clone();
    let socket_seen = seen.clone();
    let app = Router::new()
        .route(
            "/api/graphql",
            post(
                move |uri: axum::http::Uri,
                      headers: HeaderMap,
                      Json(body): Json<serde_json::Value>| {
                    let seen = graphql_seen.clone();
                    async move {
                        let cookie = headers["cookie"].to_str().unwrap().to_owned();
                        seen.lock()
                            .unwrap()
                            .graphql
                            .push((uri.to_string(), cookie, body));
                        Json(serde_json::json!({"data":{}}))
                    }
                },
            ),
        )
        .route(
            "/ws/clippy",
            get(
                move |upgrade: WebSocketUpgrade, uri: axum::http::Uri, headers: HeaderMap| {
                    let seen = socket_seen.clone();
                    let answer = answer.lock().unwrap().clone();
                    async move {
                        upgrade.on_upgrade(move |mut socket| async move {
                            let Some(Ok(WsMessage::Binary(intro))) = socket.recv().await else {
                                return;
                            };
                            let Some(Ok(WsMessage::Binary(prompt))) = socket.recv().await else {
                                return;
                            };
                            assert_eq!(intro[0], 0x0f);
                            assert_eq!(prompt[0], 0x0d);
                            let intro: serde_json::Value =
                                serde_json::from_slice(&intro[6..]).unwrap();
                            let prompt_frame: serde_json::Value =
                                serde_json::from_slice(&prompt[8..]).unwrap();
                            assert!(prompt_frame["payload"].is_string());
                            seen.lock().unwrap().sockets.push((
                                uri.to_string(),
                                headers["cookie"].to_str().unwrap().to_owned(),
                                uri.query().unwrap_or_default().to_owned(),
                                intro,
                            ));
                            let (head, tail) = answer.split_at(5);
                            let events = format!(
                                "{}{}",
                                serde_json::json!({"type":"full","response":{"sections":[{"view_model":{"primitive":{"text":head}}}]}}),
                                serde_json::json!({"type":"patch","operations":[{"op":"delta","path":"/sections/0/view_model/primitive/text","value":tail}]})
                            );
                            let _ = socket.send(WsMessage::Text(events.into())).await;
                            let _ = socket.send(WsMessage::Close(None)).await;
                        })
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        format!("http://{address}/api/graphql"),
        address.port(),
        seen,
        task,
    )
}

#[tokio::test]
async fn muse_spark_web_turns_continue_one_meta_ai_conversation() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("muse-web.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let answer = Arc::new(Mutex::new("Hello world".to_owned()));
    let (upstream_url, proxy_port, seen, upstream_task) = fake_meta_ai(answer.clone()).await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let rotated = serde_json::json!({
        "cookie":"ecto_1_sess=one",
        "authorization":"ecto1:tokp",
        "extraCookies":["two"]
    })
    .to_string();
    for (path, body) in [
        (
            "providers/muse-web-account",
            serde_json::json!({
                "provider":"muse-spark-web",
                "protocol":"openai",
                "upstream_url":upstream_url,
                "api_key":"ecto_1_sess=abc; ecto1:tok123"
            }),
        ),
        (
            "providers/muse-web-tokenless",
            serde_json::json!({
                "provider":"muse-spark-web",
                "protocol":"openai",
                "upstream_url":upstream_url,
                "api_key":"abc"
            }),
        ),
        // Unreachable directly: only its registry proxy (the fake) answers.
        (
            "providers/muse-web-proxied",
            serde_json::json!({
                "provider":"muse-spark-web",
                "protocol":"openai",
                "upstream_url":"http://127.0.0.1:9/api/graphql",
                "api_key":rotated
            }),
        ),
        (
            "combos/muse-web",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[{"provider_id":"muse-web-account","model":"muse-spark-thinking"}]
            }),
        ),
        (
            "combos/muse-web-tokenless",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[{"provider_id":"muse-web-tokenless","model":"muse-spark"}]
            }),
        ),
        (
            "combos/muse-web-proxied",
            serde_json::json!({
                "strategy":"priority",
                "fallback":true,
                "targets":[{"provider_id":"muse-web-proxied","model":"muse-spark"}]
            }),
        ),
        (
            "client-keys/muse-web-client",
            serde_json::json!({
                "label":"Muse web client",
                "api_key":RUST_CLIENT_KEY,
                "scopes":["inference:chat"]
            }),
        ),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/{path}"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let proxy = client
        .post(format!("{base}/api/v1/management/proxies"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "name":"Meta proxy",
            "type":"HTTP",
            "host":"127.0.0.1",
            "port":proxy_port.to_string(),
            "assignment":{"scope":"key","scopeId":"muse-web-proxied"}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(proxy.status(), StatusCode::CREATED);
    let chat = |body: serde_json::Value| {
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&body)
            .send()
    };

    let first = chat(serde_json::json!({
        "model":"muse-web",
        "messages":[{"role":"system","content":"Be brief."},{"role":"user","content":"Hi"}]
    }))
    .await
    .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let first: serde_json::Value = first.json().await.unwrap();
    assert_eq!(first["choices"][0]["message"]["content"], "Hello world");
    assert_eq!(first["choices"][0]["finish_reason"], "stop");
    assert_eq!(first["usage"]["completion_tokens"], 3);

    // The next turn of the same chat continues the same conversation.
    let second = chat(serde_json::json!({
        "model":"muse-web",
        "stream":true,
        "messages":[
            {"role":"system","content":"Be brief."},
            {"role":"user","content":"Hi"},
            {"role":"assistant","content":"Hello world"},
            {"role":"user","content":"More"}
        ]
    }))
    .await
    .unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    let text = second.text().await.unwrap();
    assert!(text.contains("\"content\":\"Hello\""), "{text}");
    assert!(text.contains("\"content\":\" world\""), "{text}");
    assert!(text.contains("\"finish_reason\":\"stop\""), "{text}");
    assert!(text.ends_with("data: [DONE]\n\n"), "{text}");

    {
        let seen = seen.lock().unwrap();
        // Warmup and mode switch per turn, with the session cookie.
        assert_eq!(seen.graphql.len(), 4);
        for (uri, cookie, _) in &seen.graphql {
            assert_eq!(uri, "/api/graphql");
            assert_eq!(cookie, "ecto_1_sess=abc; ecto1:tok123");
        }
        assert_eq!(
            seen.graphql[0].2["doc_id"],
            "e7f802582dbfed8e181b012e010993eb"
        );
        assert_eq!(
            seen.graphql[1].2["doc_id"],
            "c32bbe999c48e64e855dc63177d5153f"
        );
        assert_eq!(
            seen.graphql[1].2["variables"]["input"]["mode"],
            "think_hard"
        );
        let conversation = seen.graphql[0].2["variables"]["conversationId"].clone();
        assert!(conversation.as_str().unwrap().starts_with("c."));
        assert_eq!(
            seen.graphql[2].2["variables"]["conversationId"],
            conversation
        );
        assert_eq!(seen.sockets.len(), 2);
        for (_, cookie, query, intro) in &seen.sockets {
            assert_eq!(cookie, "ecto_1_sess=abc; ecto1:tok123");
            assert!(query.contains("Authorization=ecto1%3Atok123"), "{query}");
            assert!(query.contains("x-dgw-appid=1522763855472543"), "{query}");
            assert_eq!(intro["x-dgw-app-x-ecto-conversation-id"], conversation);
            assert_eq!(intro["x-dgw-app-client-payload-type"], "PROTO_INSIDE_JSON");
        }
    }

    // Declared tools: the answer's <tool> block becomes a tool call.
    *answer.lock().unwrap() =
        "Calling.\n<tool>{\"name\": \"Lookup\", \"arguments\": {\"q\": \"x\"}}</tool>".to_owned();
    let tools = chat(serde_json::json!({
        "model":"muse-web",
        "messages":[{"role":"user","content":"Find x"}],
        "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}]
    }))
    .await
    .unwrap();
    assert_eq!(tools.status(), StatusCode::OK);
    let tools: serde_json::Value = tools.json().await.unwrap();
    assert_eq!(tools["choices"][0]["finish_reason"], "tool_calls");
    let message = &tools["choices"][0]["message"];
    assert!(message["content"].is_null(), "{message}");
    assert_eq!(message["tool_calls"][0]["function"]["name"], "lookup");
    assert_eq!(
        message["tool_calls"][0]["function"]["arguments"],
        "{\"q\":\"x\"}"
    );
    assert!(message["tool_calls"][0]["id"]
        .as_str()
        .unwrap()
        .starts_with("muse-"));

    // A proxied account reaches meta.ai through its registry proxy, rotating
    // its cookies.
    *answer.lock().unwrap() = "Via the proxy".to_owned();
    for _ in 0..2 {
        let proxied = chat(serde_json::json!({
            "model":"muse-web-proxied",
            "messages":[{"role":"user","content":"Hi"}]
        }))
        .await
        .unwrap();
        assert_eq!(proxied.status(), StatusCode::OK);
        let proxied: serde_json::Value = proxied.json().await.unwrap();
        assert_eq!(proxied["choices"][0]["message"]["content"], "Via the proxy");
    }
    {
        let seen = seen.lock().unwrap();
        let proxied = &seen.graphql[6..];
        assert_eq!(proxied.len(), 4);
        for (uri, _, _) in proxied {
            assert!(uri.starts_with("http://127.0.0.1:9/"), "{uri}");
        }
        assert_eq!(proxied[0].1, "ecto_1_sess=one");
        assert_eq!(proxied[1].1, "ecto_1_sess=one");
        assert_eq!(proxied[2].1, "ecto_1_sess=two");
        assert_eq!(proxied[3].1, "ecto_1_sess=two");
        let sockets = &seen.sockets[3..];
        assert_eq!(sockets.len(), 2);
        assert!(
            sockets[0].0.starts_with("http://127.0.0.1:9/ws/clippy"),
            "{}",
            sockets[0].0
        );
        assert!(sockets[0].2.contains("Authorization=ecto1%3Atokp"));
    }

    // A session without its ecto1 token is refused before any upstream call.
    let refused = chat(serde_json::json!({
        "model":"muse-web-tokenless",
        "messages":[{"role":"user","content":"Hi"}]
    }))
    .await
    .unwrap();
    assert!(refused.status().is_client_error(), "{}", refused.status());
    assert_eq!(seen.lock().unwrap().graphql.len(), 10);

    gateway_task.abort();
    upstream_task.abort();
}
