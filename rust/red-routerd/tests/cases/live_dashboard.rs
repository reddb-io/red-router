// Legacy live dashboard socket (`src/server/ws/liveServer.ts`): the origin
// and credential refusals with their close codes, the subscribe/welcome and
// ping/pong protocol, request lifecycle events from a proxied chat, and the
// loopback event intake.
#[tokio::test]
async fn live_dashboard_socket_streams_request_events() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as ClientMessage};
    type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;
    async fn next_frame(socket: &mut Socket) -> ClientMessage {
        tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }
    async fn next_json(socket: &mut Socket) -> serde_json::Value {
        loop {
            if let ClientMessage::Text(text) = next_frame(socket).await {
                return serde_json::from_str(text.as_str()).unwrap();
            }
        }
    }
    async fn open(address: std::net::SocketAddr, headers: &[(&str, &str)]) -> Socket {
        let mut request = format!("ws://{address}/live-ws")
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(
                header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        let stream = tokio::net::TcpStream::connect(address).await.unwrap();
        tokio_tungstenite::client_async(request, stream)
            .await
            .unwrap()
            .0
    }
    async fn refused(socket: &mut Socket) -> (serde_json::Value, u16) {
        let error = next_json(socket).await;
        match next_frame(socket).await {
            ClientMessage::Close(Some(frame)) => (error, u16::from(frame.code)),
            other => panic!("expected a close frame, got {other:?}"),
        }
    }

    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("live-dashboard.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let upstream = Router::new().route(
        "/live/v1/chat/completions",
        post(|| async {
            Json(serde_json::json!({
                "id":"chatcmpl-live","object":"chat.completion","created":1,"model":"live-model",
                "choices":[{"index":0,"message":{"role":"assistant","content":"live"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":1,"completion_tokens":2,"total_tokens":3}
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = ProxyState::new(
        "http://127.0.0.1:1/v1/chat/completions",
        CLIENT_KEY,
        "placeholder",
        true,
    )
    .await
    .unwrap()
    .with_control_plane(control);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let gateway_state = state.clone();
    let gateway_task =
        tokio::spawn(async move { axum::serve(listener, router(gateway_state)).await.unwrap() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let live = listener.local_addr().unwrap();
    let live_task = tokio::spawn(async move {
        red_routerd::live_events::serve(listener, state)
            .await
            .unwrap()
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .put(format!("{base}/api/admin/providers/live-provider"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{upstream_address}/live/v1/chat/completions"),
                "api_key":"live-secret"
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
            "label":"Live client","scopes":["inference:chat"],
            "allowed_models":["live-model"],"allowed_provider_ids":["live-provider"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = issued["key"].as_str().unwrap().to_owned();

    // Refusals: a foreign origin, then missing and unknown credentials.
    let mut socket = open(live, &[("origin", "https://evil.example")]).await;
    assert_eq!(
        refused(&mut socket).await,
        (
            serde_json::json!({"type":"error","code":"FORBIDDEN_ORIGIN","message":"Origin not allowed"}),
            4003
        )
    );
    let mut socket = open(live, &[]).await;
    assert_eq!(
        refused(&mut socket).await,
        (
            serde_json::json!({"type":"error","code":"UNAUTHORIZED","message":"Missing token"}),
            4001
        )
    );
    let mut socket = open(live, &[("authorization", "Bearer not-a-key")]).await;
    assert_eq!(
        refused(&mut socket).await,
        (
            serde_json::json!({"type":"error","code":"UNAUTHORIZED","message":"Invalid API key"}),
            4001
        )
    );

    // The management credential through the live header, from an allowed origin.
    let mut socket = open(
        live,
        &[
            ("x-live-ws-token", ADMIN_KEY),
            ("origin", "http://localhost:20128"),
        ],
    )
    .await;
    let send = |text: &str| ClientMessage::Text(text.to_owned().into());
    socket
        .send(send(
            r#"{"type":"subscribe","channels":["requests","combo"]}"#,
        ))
        .await
        .unwrap();
    let welcome = next_json(&mut socket).await;
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["version"], "1.0.0");
    assert_eq!(
        welcome["channels"],
        serde_json::json!(["requests", "combo"])
    );
    assert_eq!(welcome["sessionId"].as_str().unwrap().len(), 8);
    assert_eq!(
        welcome["backlog"].as_u64().unwrap() as usize,
        welcome["data"].as_array().unwrap().len()
    );
    socket.send(send(r#"{"type":"ping"}"#)).await.unwrap();
    assert_eq!(
        next_json(&mut socket).await,
        serde_json::json!({"type":"pong"})
    );
    socket.send(send("{")).await.unwrap();
    assert_eq!(
        next_json(&mut socket).await,
        serde_json::json!({"type":"error","code":"PARSE_ERROR","message":"Invalid JSON"})
    );

    // A client key of the default tenant is admitted too.
    let bearer = format!("Bearer {key}");
    let mut keyed = open(live, &[("authorization", bearer.as_str())]).await;
    keyed.send(send(r#"{"type":"ping"}"#)).await.unwrap();
    assert_eq!(
        next_json(&mut keyed).await,
        serde_json::json!({"type":"pong"})
    );

    // A proxied chat starts and completes one attempt.
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(&key)
        .json(&serde_json::json!({
            "model":"live-model","messages":[{"role":"user","content":"hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let started = loop {
        let frame = next_json(&mut socket).await;
        if frame["event"] == "request.started"
            && frame["data"]["model"]
                .as_str()
                .is_some_and(|model| model.contains("live-model"))
        {
            break frame;
        }
    };
    assert_eq!(started["type"], "event");
    assert_eq!(started["channel"], "requests");
    let id = started["data"]["id"].as_str().unwrap().to_owned();
    assert!(started["data"]["timestamp"].as_i64().is_some());
    let completed = loop {
        let frame = next_json(&mut socket).await;
        if frame["data"]["id"] == id.as_str() {
            break frame;
        }
    };
    assert_eq!(completed["event"], "request.completed");
    assert_eq!(completed["data"]["status"], "success");
    assert_eq!(completed["data"]["tokensInput"], 0);

    // The loopback event intake.
    let response = client
        .post(format!("http://{live}/__omniroute_event"))
        .json(&serde_json::json!({
            "event":"request.failed",
            "payload":{"id":"internal-live","error":"boom","latencyMs":1}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"ok":true})
    );
    let forwarded = loop {
        let frame = next_json(&mut socket).await;
        if frame["data"]["id"] == "internal-live" {
            break frame;
        }
    };
    assert_eq!(
        forwarded,
        serde_json::json!({
            "type":"event","channel":"requests","event":"request.failed",
            "data":{"id":"internal-live","error":"boom","latencyMs":1}
        })
    );
    let response = client
        .post(format!("http://{live}/__omniroute_event"))
        .json(&serde_json::json!({"event":"request.unknown"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = client.get(format!("http://{live}/")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    live_task.abort();
    gateway_task.abort();
    upstream_task.abort();
}
