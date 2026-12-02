/// What the fake Meta AI saw: GraphQL calls (cookie, body) and WebSocket
/// sessions (cookie, query, intro JSON, prompt frame length).
#[derive(Default)]
struct MetaAiSeen {
    graphql: Vec<(String, serde_json::Value)>,
    sockets: Vec<(String, String, serde_json::Value, usize)>,
}

/// A fake meta.ai: the GraphQL endpoint and the gateway WebSocket, which
/// answers a full snapshot and a patch delta, then closes.
async fn fake_meta_ai() -> (String, Arc<Mutex<MetaAiSeen>>, tokio::task::JoinHandle<()>) {
    use axum::extract::{ws::Message as WsMessage, RawQuery, WebSocketUpgrade};
    let seen = Arc::new(Mutex::new(MetaAiSeen::default()));
    let graphql_seen = seen.clone();
    let socket_seen = seen.clone();
    let app = Router::new()
        .route(
            "/api/graphql",
            post(move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let seen = graphql_seen.clone();
                async move {
                    let cookie = headers["cookie"].to_str().unwrap().to_owned();
                    seen.lock().unwrap().graphql.push((cookie, body));
                    Json(serde_json::json!({"data":{}}))
                }
            }),
        )
        .route(
            "/ws/clippy",
            get(
                move |upgrade: WebSocketUpgrade, headers: HeaderMap, RawQuery(query): RawQuery| {
                    let seen = socket_seen.clone();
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
                                headers["cookie"].to_str().unwrap().to_owned(),
                                query.unwrap_or_default(),
                                intro,
                                prompt.len(),
                            ));
                            let events = concat!(
                                r#"{"type":"full","response":{"sections":[{"view_model":{"primitive":{"text":"Hello"}}}]}}"#,
                                r#"{"type":"patch","operations":[{"op":"delta","path":"/sections/0/view_model/primitive/text","value":" world"}]}"#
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
    (format!("http://{address}/api/graphql"), seen, task)
}

#[tokio::test]
async fn muse_spark_web_turns_continue_one_meta_ai_conversation() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("muse-web.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (upstream_url, seen, upstream_task) = fake_meta_ai().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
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
        for (cookie, _) in &seen.graphql {
            assert_eq!(cookie, "ecto_1_sess=abc; ecto1:tok123");
        }
        assert_eq!(
            seen.graphql[0].1["doc_id"],
            "e7f802582dbfed8e181b012e010993eb"
        );
        assert_eq!(
            seen.graphql[1].1["doc_id"],
            "c32bbe999c48e64e855dc63177d5153f"
        );
        assert_eq!(
            seen.graphql[1].1["variables"]["input"]["mode"],
            "think_hard"
        );
        let conversation = seen.graphql[0].1["variables"]["conversationId"].clone();
        assert!(conversation.as_str().unwrap().starts_with("c."));
        assert_eq!(
            seen.graphql[2].1["variables"]["conversationId"],
            conversation
        );
        assert_eq!(seen.sockets.len(), 2);
        for (cookie, query, intro, _) in &seen.sockets {
            assert_eq!(cookie, "ecto_1_sess=abc; ecto1:tok123");
            assert!(query.contains("Authorization=ecto1%3Atok123"), "{query}");
            assert!(query.contains("x-dgw-appid=1522763855472543"), "{query}");
            assert_eq!(intro["x-dgw-app-x-ecto-conversation-id"], conversation);
            assert_eq!(intro["x-dgw-app-client-payload-type"], "PROTO_INSIDE_JSON");
        }
    }

    // A session without its ecto1 token is refused before any upstream call.
    let refused = chat(serde_json::json!({
        "model":"muse-web-tokenless",
        "messages":[{"role":"user","content":"Hi"}]
    }))
    .await
    .unwrap();
    assert!(refused.status().is_client_error(), "{}", refused.status());
    // Tool declarations are not served natively.
    let tools = chat(serde_json::json!({
        "model":"muse-web",
        "messages":[{"role":"user","content":"Hi"}],
        "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}]
    }))
    .await
    .unwrap();
    assert_eq!(tools.status(), StatusCode::BAD_REQUEST);
    assert_eq!(seen.lock().unwrap().graphql.len(), 4);

    gateway_task.abort();
    upstream_task.abort();
}
