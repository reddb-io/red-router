#[tokio::test]
async fn sqlite_playground_history_is_shared_and_private() {
    let dir = TempDir::new().unwrap();
    let url = Url::from_file_path(dir.path().join("playground.sqlite")).unwrap();
    exercise_playground_history(
        Backend::Sqlite,
        &format!("{}?mode=rwc", url.as_str().replacen("file:", "sqlite:", 1)),
    )
    .await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL or RedDB server"]
async fn remote_playground_history_is_shared_and_private() {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
        Ok(url) => exercise_playground_history(Backend::Postgres, &url).await,
        Err(_) => {
            exercise_playground_history(
                Backend::ReddbRemote,
                &std::env::var("RED_ROUTER_TEST_REDDB_URL").unwrap(),
            )
            .await
        }
    }
}

async fn exercise_playground_history(backend: Backend, url: &str) {
    use reqwest::Method;
    use serde_json::{json, Value};

    let start = || async {
        let db = Arc::new(Database::connect(backend, url).await.unwrap());
        gateway(
            ControlPlane::new(db, ADMIN_KEY, STORAGE_KEY, false)
                .await
                .unwrap(),
        )
        .await
    };
    let (leader, leader_task) = start().await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let api = "/api/admin/playground/sessions";
    let route = format!("{api}/my-session");
    let foreign_key = "playground-other-owner-fixture-key";
    let res = client
        .put(format!("{leader}/api/admin/client-keys/playground-foreign"))
        .bearer_auth(ADMIN_KEY)
        .json(&json!({"label":"Other playground owner","api_key":foreign_key,"scopes":["manage"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let (follower, follower_task) = start().await;
    let request = |base: &str, method: Method, path: &str, key: &str| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(key)
    };
    assert_eq!(
        client
            .get(format!("{leader}{api}"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let image = format!("data:image/png;base64,{}", "QUFB".repeat(1_500_000));
    let mut data = json!({
        "title":"Reusable conversation","model":"openai/gpt-4o","system":"Local fixture",
        "messages":[
            {"role":"user","content":"Look","images":[image]},
            {"role":"assistant","content":"","reasoning":"fixture reasoning","toolCalls":[{"id":"t1","name":"weather","arguments":"{}"}]},
            {"role":"tool","content":"Cloudy","toolCallId":"t1"},
            {"role":"assistant","content":"It is cloudy.","metrics":{"model":"openai/gpt-4o","latencyMs":42,"promptTokens":3}}
        ],
    });
    let response = request(&leader, Method::PUT, &route, ADMIN_KEY)
        .json(&data)
        .send()
        .await
        .unwrap();
    let status = response.status();
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        if status.is_success() {
            String::new()
        } else {
            response.text().await.unwrap()
        }
    );
    let response = request(&follower, Method::GET, &route, ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let saved: Value = response.error_for_status().unwrap().json().await.unwrap();
    assert_eq!(saved["messages"], data["messages"]);
    assert_eq!(saved["system"], "Local fixture");
    let version = saved["version"].as_str().unwrap();
    assert_eq!(
        request(&follower, Method::GET, &route, foreign_key)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let foreign: Value = request(&follower, Method::GET, api, foreign_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(foreign["data"], json!([]));
    let compact =
        json!({"title":"Independent","model":"m","messages":[{"role":"user","content":"Other"}]});
    assert_eq!(
        request(&follower, Method::PUT, &route, foreign_key)
            .json(&compact)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        request(&leader, Method::PUT, &route, ADMIN_KEY)
            .json(&compact)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(request(&leader, Method::PUT, &format!("{api}/invalid"), ADMIN_KEY)
        .json(&json!({"title":"Bad","model":"m","messages":[{"role":"user","content":"x","images":["https://invalid.example/image.png"]}]}))
        .send().await.unwrap().status(), StatusCode::BAD_REQUEST);

    let second = format!("{api}/second");
    request(&leader, Method::PUT, &second, ADMIN_KEY)
        .json(&compact)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let list = format!("{api}?limit=1");
    let first_page: Value = request(&follower, Method::GET, &list, ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first_page["data"].as_array().unwrap().len(), 1);
    assert!(first_page["data"][0].get("messages").is_none());
    let next: Value = request(&follower, Method::GET, &list, ADMIN_KEY)
        .query(&[("after", first_page["nextCursor"].as_str().unwrap())])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(first_page["data"][0]["id"], next["data"][0]["id"]);
    assert!(next["nextCursor"].is_null());

    data["messages"] = compact["messages"].clone();
    data["version"] = json!(version);
    let mut alternative = data.clone();
    alternative["title"] = json!("Competing transcript");
    let (first, second) = tokio::join!(
        request(&leader, Method::PUT, &route, ADMIN_KEY)
            .json(&data)
            .send(),
        request(&follower, Method::PUT, &route, ADMIN_KEY)
            .json(&alternative)
            .send(),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    let statuses = [first.status(), second.status()];
    assert!(
        statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::CONFLICT),
        "{statuses:?}"
    );
    let accepted: Value = if first.status().is_success() {
        first
    } else {
        second
    }
    .json()
    .await
    .unwrap();

    leader_task.abort();
    follower_task.abort();
    let (restored, restored_task) = start().await;
    let restored_data: Value = request(&restored, Method::GET, &route, ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored_data, accepted);
    assert_eq!(
        request(&restored, Method::DELETE, &route, ADMIN_KEY)
            .query(&[("version", version)])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(&restored, Method::DELETE, &route, ADMIN_KEY)
            .query(&[("version", accepted["version"].as_str().unwrap())])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(&restored, Method::GET, &route, ADMIN_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let own: Value = request(&restored, Method::GET, &route, foreign_key)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(own["title"], "Independent");
    restored_task.abort();
}
