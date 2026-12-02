// Legacy skill builtin handlers (src/lib/skills/builtins.ts) on the request
// path: a skill whose handler is a builtin runs it server-side with the
// legacy safeguards, and its run is recorded. These calls stop at the
// safeguards (a path leaving the workspace, a private URL, an image that is
// not allowed), so the test touches no file, network or container runtime.
/// The web fetch builtin without a provider account (the provider list
/// follows the message).
const NO_FETCH_ACCOUNT: &str = "No credentials configured for any web-fetch provider.";

fn fetch_refusal(text: String) -> String {
    if text.starts_with(NO_FETCH_ACCOUNT) {
        NO_FETCH_ACCOUNT.to_owned()
    } else {
        text
    }
}

#[tokio::test]
async fn builtin_skill_handlers_run_server_side_behind_the_legacy_safeguards() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("skill-builtins.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| async move {
            let skills: Vec<String> = body["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|tool| tool["function"]["name"].as_str())
                .filter(|name| name.starts_with("omr_skill_"))
                .map(str::to_owned)
                .collect();
            // Each skill gets the arguments for its handler, by its decoded
            // name.
            let calls: Vec<serde_json::Value> = skills
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let decoded = URL_SAFE_NO_PAD
                        .decode(name.trim_start_matches("omr_skill_"))
                        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                        .unwrap_or_default();
                    let arguments = if decoded.starts_with("a-") {
                        r#"{"path":"../outside.txt","content":"x"}"#
                    } else if decoded.starts_with("b-") {
                        r#"{"url":"http://127.0.0.1:9/secret"}"#
                    } else if decoded.starts_with("d-") {
                        r#"{"url":"https://example.com/page"}"#
                    } else {
                        r#"{"code":"1","image":"ubuntu:latest"}"#
                    };
                    serde_json::json!({
                        "id": format!("call_{index}"),
                        "type": "function",
                        "function": {"name": name, "arguments": arguments}
                    })
                })
                .collect();
            Json(serde_json::json!({
                "id":"chat-1",
                "object":"chat.completion",
                "model":"skill-model",
                "choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":calls},"finish_reason":"tool_calls"}],
                "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
            }))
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
            "/api/admin/providers/builtins",
            serde_json::json!({
                "provider":"openai-compatible",
                "upstream_url":format!("http://{address}/v1/chat/completions"),
                "api_key":"builtins-secret"
            }),
        ),
        (
            "/api/admin/client-keys/builtin-client",
            serde_json::json!({"label":"Builtins", "api_key":RUST_CLIENT_KEY, "enabled":true}),
        ),
        (
            "/api/admin/combos/builtin-combo",
            serde_json::json!({
                "strategy":"priority",
                "targets":[{"provider_id":"builtins","model":"skill-model"}]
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
    for (name, handler) in [
        ("a-save", "file_write"),
        ("b-fetch", "http_request"),
        ("c-run", "eval_code"),
        ("d-read", "web_fetch"),
    ] {
        let installed = admin(
            reqwest::Method::POST,
            "/api/admin/skills/install",
            serde_json::json!({
                "name": name,
                "description": "Builtin skill",
                "schema": {"input": {}},
                "handlerCode": handler,
                "apiKeyId": "builtin-client"
            }),
        )
        .await
        .unwrap();
        assert_eq!(installed.status(), StatusCode::OK, "{name}");
    }
    let answer: serde_json::Value = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(RUST_CLIENT_KEY)
        .json(&serde_json::json!({
            "model":"builtin-combo",
            "messages":[{"role":"user","content":"save, fetch and run"}]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut outputs: Vec<(String, String)> = answer["tool_results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| {
            (
                result["tool_call_id"].as_str().unwrap().to_owned(),
                result["output"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    outputs.sort();
    let expected = [
        "Skill file path escapes the skill workspace",
        "Blocked private or local provider URL",
        "Sandbox image is not allowed: ubuntu:latest",
        NO_FETCH_ACCOUNT,
    ];
    assert_eq!(outputs.len(), 4, "{answer}");
    let mut seen: Vec<String> = outputs
        .iter()
        .map(|(_, output)| {
            serde_json::from_str::<serde_json::Value>(output).unwrap()["error"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .map(fetch_refusal)
        .collect();
    seen.sort();
    let mut wanted: Vec<String> = expected.iter().map(|text| (*text).to_owned()).collect();
    wanted.sort();
    assert_eq!(seen, wanted);
    let history: serde_json::Value = client
        .get(format!(
            "{base}/api/admin/skills/executions?apiKeyId=builtin-client"
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(history["total"], 4);
    let mut errors: Vec<String> = history["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| {
            assert_eq!(run["status"], "error");
            assert_eq!(run["output"], serde_json::Value::Null);
            run["errorMessage"].as_str().unwrap().to_owned()
        })
        .map(fetch_refusal)
        .collect();
    errors.sort();
    assert_eq!(errors, wanted);
    gateway_task.abort();
    upstream_task.abort();
}
