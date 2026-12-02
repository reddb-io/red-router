// Legacy modality bridge runtime status (src/app/api/modality-bridge/video/
// runtime/route.ts): only a loopback socket peer, then only an instance
// admin, learns whether ffmpeg and ffprobe answer on PATH. CI has no ffmpeg
// requirement: the status is either available with both versions or the
// named refusal.
#[tokio::test]
async fn the_video_runtime_status_answers_loopback_admins() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("modality.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Without a known socket peer the route refuses, as the legacy does for a
    // non-loopback peer.
    let (base, unknown_peer) = gateway(control.clone()).await;
    let refused = client
        .get(format!("{base}/api/modality-bridge/video/runtime"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    unknown_peer.abort();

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
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let runtime_url = format!("http://{address}/api/modality-bridge/video/runtime");
    let unauthenticated = client.get(&runtime_url).send().await.unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    let response = client
        .get(&runtime_url)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let status: serde_json::Value = response.json().await.unwrap();
    if status["available"] == true {
        assert!(status["ffmpegVersion"].is_string());
        assert!(status["ffprobeVersion"].is_string());
        assert!(status.get("reason").is_none());
    } else {
        assert_eq!(status["available"], false);
        assert!(status["reason"].is_string());
    }

    // Legacy stats route: management auth, in-memory counters per modality.
    let stats_url = format!("http://{address}/api/modality-bridge/stats");
    let unauthenticated = client.get(&stats_url).send().await.unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    let response = client
        .get(&stats_url)
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let stats: serde_json::Value = response.json().await.unwrap();
    // The counters are process-wide: other cases of this binary may have
    // bridged already, so only the video counters (no bridge yet) are zero.
    for modality in ["vision", "audio", "video"] {
        assert!(stats[modality]["attempts"].is_u64(), "{modality}");
        assert!(
            stats[modality]["averageLatencyMs"].is_number(),
            "{modality}"
        );
    }
    assert_eq!(stats["video"]["attempts"], 0);
    assert_eq!(stats["video"]["lastUsedAt"], serde_json::Value::Null);
    server.abort();
}
