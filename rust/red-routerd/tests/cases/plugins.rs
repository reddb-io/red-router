// Legacy plugins (src/lib/plugins and src/app/api/plugins): an instance
// admin installs a plugin from a local directory, configures it against its
// schema, upgrades, scans and uninstalls it; without a Node runtime the
// plugin is kept but activation is refused by name. With Node (CI installs
// it), an active plugin's onRequest hook blocks or rewrites chat requests in
// its own process, its onResponse hook hears the answer, and a hook that
// never answers times out and fails open.

fn plugin_store(name: &str) -> (TempDir, String) {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join(name)).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    (directory, url)
}

fn write_plugin(dir: &std::path::Path, manifest: serde_json::Value, source: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("index.mjs"), source).unwrap();
}

fn node_on_path() -> Option<std::path::PathBuf> {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

#[tokio::test]
async fn plugins_are_stored_configured_and_refused_without_node() {
    let (directory, url) = plugin_store("plugins.sqlite");
    exercise_plugins_dashboard(Backend::Sqlite, &url, directory).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_dashboard_plugins() {
    let (backend, url) = disposable_dashboard_backend();
    exercise_plugins_dashboard(backend, &url, TempDir::new().unwrap()).await;
}

async fn exercise_plugins_dashboard(backend: Backend, url: &str, directory: TempDir) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let root = directory.path().join("plugins");
    control.set_plugin_host(red_routerd::control_plane::plugins_api::PluginHost {
        node: None,
        dir: root.clone(),
        hook_timeout: Duration::from_secs(10),
    });
    let source = directory.path().join("source").join("guard");
    let manifest = |version: &str| {
        serde_json::json!({
            "name":"guard","version":version,"description":"Guards requests","main":"index.mjs",
            "hooks":{"onRequest":true},
            "requires":{"permissions":["env"]},
            "configSchema":{"limit":{"type":"number","min":1,"max":5},"mode":{"type":"select","enum":["a","b"]}}
        })
    };
    write_plugin(&source, manifest("1.0.0"), "export default {};\n");
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let call = |method: reqwest::Method, path: &str, body: Option<serde_json::Value>| {
        let request = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY);
        let request = match body {
            Some(body) => request.json(&body),
            None => request,
        };
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            (status, body)
        }
    };

    let refused = client
        .get(format!("{base}/api/plugins"))
        .bearer_auth(CLIENT_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/plugins",
        Some(serde_json::json!({"path":"relative/guard"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid request");

    // Install copies the plugin into the plugin directory.
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/plugins",
        Some(serde_json::json!({"path": source.display().to_string()})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["plugin"]["name"], "guard");
    assert_eq!(body["plugin"]["status"], "installed");
    assert_eq!(body["plugin"]["enabled"], false);
    assert_eq!(body["plugin"]["hooks"], serde_json::json!(["onRequest"]));
    assert_eq!(body["plugin"]["permissions"], serde_json::json!(["env"]));
    assert!(root.join("guard").join("index.mjs").is_file());
    let (status, again) = call(
        reqwest::Method::POST,
        "/api/plugins",
        Some(serde_json::json!({"path": source.display().to_string()})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(again["error"]["message"], "Failed to install plugin");
    let (_, listed) = call(reqwest::Method::GET, "/api/plugins", None).await;
    assert_eq!(listed["plugins"].as_array().unwrap().len(), 1);
    let (status, _) = call(reqwest::Method::GET, "/api/plugins?status=bogus", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, detail) = call(reqwest::Method::GET, "/api/plugins/guard", None).await;
    assert_eq!(detail["plugin"]["main"], "index.mjs");
    assert_eq!(
        detail["plugin"]["pluginDir"],
        root.join("guard").display().to_string()
    );
    let (status, _) = call(reqwest::Method::GET, "/api/plugins/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Configuration follows the stored schema.
    let (status, body) = call(
        reqwest::Method::PUT,
        "/api/plugins/guard/config",
        Some(serde_json::json!({"config":{"limit":9}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["message"], "Config 'limit' must be <= 5");
    let (status, body) = call(
        reqwest::Method::PUT,
        "/api/plugins/guard/config",
        Some(serde_json::json!({"config":{"mode":"c"}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"]["message"],
        "Config 'mode' must be one of: a, b"
    );
    let (status, _) = call(
        reqwest::Method::PUT,
        "/api/plugins/guard/config",
        Some(serde_json::json!({"config":{"limit":3,"extra":true}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, config) = call(reqwest::Method::GET, "/api/plugins/guard/config", None).await;
    assert_eq!(
        config["config"],
        serde_json::json!({"limit":3,"extra":true})
    );
    assert_eq!(config["configSchema"]["limit"]["max"], 5);

    // Without Node the plugin cannot run: activation is refused by name and
    // the plugin is marked as failed.
    let (status, body) = call(reqwest::Method::POST, "/api/plugins/guard/activate", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_ne!(body["error"]["message"], "Failed to activate plugin");
    let (_, detail) = call(reqwest::Method::GET, "/api/plugins/guard", None).await;
    assert_eq!(detail["plugin"]["status"], "error");
    assert!(detail["plugin"]["errorMessage"]
        .as_str()
        .unwrap()
        .starts_with("PLUGIN_HOST_UNAVAILABLE"));
    let (status, body) = call(reqwest::Method::POST, "/api/plugins/nope/activate", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["message"], "Failed to activate plugin");
    let (status, _) = call(reqwest::Method::POST, "/api/plugins/guard/deactivate", None).await;
    assert_eq!(status, StatusCode::OK);

    // A newer version upgrades in place with a fresh configuration.
    write_plugin(&source, manifest("1.1.0"), "export default {};\n");
    let (status, body) = call(
        reqwest::Method::POST,
        "/api/plugins",
        Some(serde_json::json!({"path": source.display().to_string()})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["plugin"]["version"], "1.1.0");
    let (_, config) = call(reqwest::Method::GET, "/api/plugins/guard/config", None).await;
    assert_eq!(config["config"], serde_json::json!({}));

    // A scan registers the plugins of the plugin directory in place.
    write_plugin(
        &root.join("extra"),
        serde_json::json!({"name":"extra","version":"0.1.0","main":"index.mjs"}),
        "export default {};\n",
    );
    std::fs::create_dir_all(root.join("broken")).unwrap();
    let (status, body) = call(reqwest::Method::POST, "/api/plugins/scan", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["discovered"], 2);
    assert_eq!(
        body["errors"],
        serde_json::json!([{"name":"broken","error":"no plugin.json found"}])
    );
    let (_, listed) = call(reqwest::Method::GET, "/api/plugins", None).await;
    assert_eq!(listed["plugins"].as_array().unwrap().len(), 2);

    let (_, market) = call(reqwest::Method::GET, "/api/plugins/marketplace", None).await;
    assert_eq!(market["plugins"].as_array().unwrap().len(), 4);
    let (status, _) = call(
        reqwest::Method::POST,
        "/api/plugins/marketplace/install",
        Some(serde_json::json!({"name":"rate-limiter"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Uninstall removes the directory and the row.
    let (status, _) = call(reqwest::Method::DELETE, "/api/plugins/guard", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!root.join("guard").exists());
    let (status, _) = call(reqwest::Method::GET, "/api/plugins/guard", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    gateway_task.abort();
}

#[tokio::test]
async fn active_plugins_block_and_rewrite_chat_requests_in_node() {
    let Some(node) = node_on_path() else {
        eprintln!("node is not on PATH; the plugin host round trip is not exercised");
        return;
    };
    let (directory, url) = plugin_store("plugin-host.sqlite");
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let root = directory.path().join("plugins");
    control.set_plugin_host(red_routerd::control_plane::plugins_api::PluginHost {
        node: Some(node),
        dir: root.clone(),
        hook_timeout: Duration::from_secs(3),
    });
    let seen = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let record = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            record.lock().unwrap().push(body);
            async {
                Json(serde_json::json!({
                    "id":"chat-1","object":"chat.completion","model":"plugin-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin = |method: reqwest::Method, path: &str, body: serde_json::Value| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(ADMIN_KEY)
            .json(&body)
            .send()
    };
    for (path, body) in [
        (
            "/api/admin/providers/plugins",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"plugins-secret"
            }),
        ),
        (
            "/api/admin/client-keys/plugin-client",
            serde_json::json!({"label":"Plugins", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/combos/plugin-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"plugins","model":"plugin-model"}]
            }),
        ),
    ] {
        assert_eq!(
            admin(reqwest::Method::PUT, path, body)
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "{path}"
        );
    }
    let answers = directory.path().join("answers.log");
    let guard_source = format!(
        r#"import {{ appendFileSync }} from "node:fs";
export default {{
  async onRequest(ctx) {{
    if (ctx.headers && ctx.headers.authorization) return {{ blocked: true, response: {{ error: {{ message: "saw credentials" }} }} }};
    if (JSON.stringify(ctx.body).includes("forbidden")) {{
      return {{ blocked: true, response: {{ error: {{ message: "nope from plugin" }} }} }};
    }}
    console.log("guard saw", ctx.model, ctx.provider);
    const messages = [...ctx.body.messages, {{ role: "user", content: "added by plugin" }}];
    return {{ body: {{ ...ctx.body, messages }}, metadata: {{ seen: true }} }};
  }},
  async onResponse(payload) {{
    appendFileSync({answers}, JSON.stringify(payload.response.data.id) + "\n");
  }},
}};
"#,
        answers = serde_json::json!(answers.display().to_string())
    );
    let guard_dir = directory.path().join("source").join("guard");
    write_plugin(
        &guard_dir,
        serde_json::json!({
            "name":"guard","version":"1.0.0","main":"index.mjs","enabledByDefault":true,
            "hooks":{"onRequest":true,"onResponse":true}
        }),
        &guard_source,
    );
    let response = admin(
        reqwest::Method::POST,
        "/api/plugins",
        serde_json::json!({"path": guard_dir.display().to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["plugin"]["status"], "active", "{body}");
    let chat = |content: &str| {
        client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(RUST_CLIENT_KEY)
            .json(&serde_json::json!({
                "model":"plugin-combo",
                "messages":[{"role":"user","content":content}]
            }))
            .send()
    };

    // The plugin rewrites the body the upstream receives.
    let answer = chat("hello").await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let _ = answer.text().await.unwrap();
    {
        let seen = seen.lock().unwrap();
        let last = &seen.last().unwrap()["messages"];
        assert_eq!(last.as_array().unwrap().len(), 2, "{last}");
        assert_eq!(last[1]["content"], "added by plugin");
    }
    // Its onResponse hook hears the answer once it has been read.
    let mut heard = String::new();
    for _ in 0..50 {
        heard = std::fs::read_to_string(&answers).unwrap_or_default();
        if !heard.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(heard.trim(), "\"chat-1\"");

    // A blocked request never reaches the upstream.
    let calls = seen.lock().unwrap().len();
    let blocked = chat("this is forbidden").await.unwrap();
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
    let body: serde_json::Value = blocked.json().await.unwrap();
    assert_eq!(body["error"]["message"], "nope from plugin");
    assert_eq!(seen.lock().unwrap().len(), calls);

    // A deactivated plugin no longer runs.
    let response = admin(
        reqwest::Method::POST,
        "/api/plugins/guard/deactivate",
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let answer = chat("forbidden but unguarded").await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let _ = answer.text().await.unwrap();
    assert_eq!(
        seen.lock().unwrap().last().unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A hook that never answers times out and the request goes on.
    let slow_dir = directory.path().join("source").join("slow");
    write_plugin(
        &slow_dir,
        serde_json::json!({
            "name":"slow","version":"1.0.0","main":"index.mjs","enabledByDefault":true,
            "hooks":{"onRequest":true}
        }),
        "export default { onRequest() { return new Promise(() => {}); } };\n",
    );
    let response = admin(
        reqwest::Method::POST,
        "/api/plugins",
        serde_json::json!({"path": slow_dir.display().to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let started = std::time::Instant::now();
    let answer = chat("wait for me").await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert!(started.elapsed() >= Duration::from_secs(3));
    let _ = answer.text().await.unwrap();

    // A plugin whose module cannot load fails its activation.
    let broken_dir = directory.path().join("source").join("broken");
    write_plugin(
        &broken_dir,
        serde_json::json!({"name":"broken","version":"1.0.0","main":"index.mjs","hooks":{"onRequest":true}}),
        "throw new Error('cannot start');\n",
    );
    let response = admin(
        reqwest::Method::POST,
        "/api/plugins",
        serde_json::json!({"path": broken_dir.display().to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let response = admin(
        reqwest::Method::POST,
        "/api/plugins/broken/activate",
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let detail: serde_json::Value = admin(
        reqwest::Method::GET,
        "/api/plugins/broken",
        serde_json::json!({}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(detail["plugin"]["status"], "error");
    assert!(detail["plugin"]["errorMessage"]
        .as_str()
        .unwrap()
        .contains("cannot start"));
    gateway_task.abort();
    upstream_task.abort();
}
