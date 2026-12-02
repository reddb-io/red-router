// Legacy `/v1/ws`: the handshake contract (`handshake=1`, `426` otherwise)
// and the session bridge: `session.ready`, `ping`/`pong`, protocol errors
// with the legacy codes, and `request` envelopes run through the chat route
// with the session's query credential, streamed and not.
#[tokio::test]
async fn websocket_sessions_run_chat_envelopes() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as ClientMessage};
    async fn next_json(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) -> serde_json::Value {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let ClientMessage::Text(text) = frame {
                return serde_json::from_str(text.as_str()).unwrap();
            }
        }
    }
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("ws-bridge.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let app = Router::new().route(
        "/ws/v1/chat/completions",
        post(|Json(body): Json<serde_json::Value>| async move {
            if body["stream"] == true {
                let sse = "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"ws-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"over ws\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                return axum::response::Response::builder()
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap();
            }
            axum::response::IntoResponse::into_response(Json(serde_json::json!({
                "id":"chatcmpl-ws","object":"chat.completion","created":1,"model":"ws-model",
                "choices":[{"index":0,"message":{"role":"assistant","content":"plain ws"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":1,"completion_tokens":2,"total_tokens":3}
            })))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/ws-provider"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/ws/v1/chat/completions"),
                "api_key":"ws-secret"
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let issued: serde_json::Value = client
        .post(format!("{base}/api/admin/client-keys"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({
            "label":"WebSocket client","scopes":["inference:chat"],
            "allowed_models":["ws-model"],"allowed_provider_ids":["ws-provider"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();

    // The handshake contract.
    let response = client
        .get(format!("{base}/v1/ws?handshake=1&token={key}"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let handshake: serde_json::Value = response.json().await.unwrap();
    assert_eq!(handshake["ok"], true);
    assert_eq!(handshake["path"], "/v1/ws");
    assert_eq!(handshake["wsAuth"], false);
    assert_eq!(handshake["authenticated"], true);
    assert_eq!(handshake["authType"], "api_key");
    assert_eq!(
        handshake["protocol"]["cancel"],
        serde_json::json!({"type":"cancel","id":"req-1"})
    );
    assert_eq!(handshake["live"]["protocol"], "json");
    assert_eq!(
        handshake["live"]["channels"],
        serde_json::json!(["requests", "combo", "credentials"])
    );
    let response = client
        .get(format!("{base}/api/v1/ws?handshake=1"))
        .send()
        .await
        .unwrap();
    let anonymous: serde_json::Value = response.json().await.unwrap();
    assert_eq!(
        (&anonymous["authenticated"], &anonymous["authType"]),
        (&serde_json::json!(false), &serde_json::json!("none"))
    );
    let response = client.get(format!("{base}/v1/ws")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UPGRADE_REQUIRED);
    assert_eq!(
        response.headers().get(header::UPGRADE).unwrap(),
        "websocket"
    );
    let refused: serde_json::Value = response.json().await.unwrap();
    assert_eq!(refused["error"]["code"], "upgrade_required");
    assert_eq!(refused["protocol"]["request"]["type"], "request");

    // A session authenticated by its query token.
    let request = format!("{}/v1/ws?api_key={key}", base.replacen("http", "ws", 1))
        .into_client_request()
        .unwrap();
    let stream = tokio::net::TcpStream::connect(base.trim_start_matches("http://"))
        .await
        .unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .unwrap();
    let ready = next_json(&mut socket).await;
    assert_eq!(ready["type"], "session.ready");
    assert_eq!(ready["authenticated"], true);
    let session_id = ready["sessionId"].as_str().unwrap().to_owned();
    let send = |text: String| ClientMessage::Text(text.into());
    socket
        .send(send(r#"{"type":"ping"}"#.to_owned()))
        .await
        .unwrap();
    socket.send(send("not json".to_owned())).await.unwrap();
    socket.send(send("[]".to_owned())).await.unwrap();
    socket
        .send(send(r#"{"type":"other"}"#.to_owned()))
        .await
        .unwrap();
    socket
        .send(send(r#"{"type":"cancel","id":"missing"}"#.to_owned()))
        .await
        .unwrap();
    socket
        .send(send(
            r#"{"type":"request","id":"bad","endpoint":"/v1/embeddings","payload":{}}"#.to_owned(),
        ))
        .await
        .unwrap();
    socket
        .send(send(r#"{"type":"request","id":"nopayload"}"#.to_owned()))
        .await
        .unwrap();
    assert_eq!(
        next_json(&mut socket).await,
        serde_json::json!({"type":"pong","sessionId":session_id})
    );
    for (code, id) in [
        ("invalid_json", serde_json::Value::Null),
        ("invalid_envelope", serde_json::Value::Null),
        ("unsupported_type", serde_json::Value::Null),
        ("unknown_request", serde_json::json!("missing")),
        ("invalid_endpoint", serde_json::json!("bad")),
        ("invalid_payload", serde_json::json!("nopayload")),
    ] {
        let error = next_json(&mut socket).await;
        assert_eq!(error["type"], "protocol.error", "{error}");
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(error["id"], id, "{error}");
    }

    // A plain envelope: start, output, completed.
    socket
        .send(send(
            serde_json::json!({"type":"request","id":"plain","payload":{
                "model":"ws-model","stream":false,"messages":[{"role":"user","content":"hi"}]
            }})
            .to_string(),
        ))
        .await
        .unwrap();
    let start = next_json(&mut socket).await;
    assert_eq!(start["type"], "response.start", "{start}");
    assert_eq!(start["id"], "plain");
    assert_eq!(start["status"], 200);
    assert_eq!(start["endpoint"], "/v1/chat/completions");
    let output = next_json(&mut socket).await;
    assert_eq!(output["type"], "response.output", "{output}");
    assert_eq!(
        output["body"]["choices"][0]["message"]["content"],
        "plain ws"
    );
    let completed = next_json(&mut socket).await;
    assert_eq!(completed["type"], "response.completed");
    assert_eq!(completed["ok"], true);

    // A streamed envelope (stream defaults to true): start, chunks, completed.
    socket
        .send(send(
            serde_json::json!({"type":"request","id":"streamed","payload":{
                "model":"ws-model","messages":[{"role":"user","content":"hi"}]
            }})
            .to_string(),
        ))
        .await
        .unwrap();
    let start = next_json(&mut socket).await;
    assert_eq!(start["type"], "response.start", "{start}");
    assert!(start["contentType"]
        .as_str()
        .unwrap()
        .contains("text/event-stream"));
    let mut streamed = String::new();
    let completed = loop {
        let frame = next_json(&mut socket).await;
        if frame["type"] == "response.chunk" {
            assert_eq!(frame["id"], "streamed");
            streamed.push_str(frame["chunk"].as_str().unwrap());
        } else {
            break frame;
        }
    };
    assert_eq!(completed["type"], "response.completed", "{completed}");
    assert!(streamed.contains("over ws"), "{streamed}");
    assert!(streamed.contains("[DONE]"), "{streamed}");
    socket.close(None).await.unwrap();
    gateway_task.abort();
    upstream_task.abort();
}

// Legacy `wsAuth` on (the `ws_auth` global setting): the handshake and the
// upgrade refuse without a valid client key, `401 ws_auth_required` with no
// credential and `403 ws_auth_invalid` with a wrong one.
#[tokio::test]
async fn websocket_auth_setting_requires_a_client_key() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("ws-auth.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let handshake: serde_json::Value = client
        .get(format!("{base}/v1/ws?handshake=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(handshake["wsAuth"], false);
    assert_eq!(handshake["ok"], true);
    assert_eq!(
        client
            .put(format!("{base}/api/admin/global-settings/ws_auth"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!(true))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let issued: serde_json::Value = client
        .post(format!("{base}/api/admin/client-keys"))
        .bearer_auth(ADMIN_KEY)
        .json(&serde_json::json!({"label":"WebSocket auth","scopes":["inference:chat"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();
    let response = client
        .get(format!("{base}/v1/ws?handshake=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({
            "error":{"message":"WebSocket auth required","type":"invalid_request","code":"ws_auth_required"},
            "wsAuth":true,"path":"/v1/ws"
        })
    );
    let response = client
        .get(format!("{base}/api/v1/ws?handshake=1&token=not-a-key"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let refused: serde_json::Value = response.json().await.unwrap();
    assert_eq!(refused["error"]["code"], "ws_auth_invalid");
    assert_eq!(refused["error"]["message"], "Invalid WebSocket credential");
    let response = client
        .get(format!("{base}/v1/ws"))
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade")
        .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let accepted: serde_json::Value = client
        .get(format!("{base}/v1/ws?handshake=1"))
        .bearer_auth(&key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(accepted["ok"], true);
    assert_eq!(accepted["wsAuth"], true);
    assert_eq!(accepted["authType"], "api_key");
    let upgrade_required: serde_json::Value = client
        .get(format!("{base}/v1/ws"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(upgrade_required["wsAuth"], true);
    gateway_task.abort();
}
