// Legacy `/v1/files`: a client key uploads a batch input file, lists, reads
// and downloads its own files only, and deletes them (the row stays, the
// content goes); a key restricted to other endpoint categories is refused,
// and a `manage` key sees every owner's files.
#[tokio::test]
async fn client_keys_upload_and_read_their_own_files() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("files-api.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    exercise_files_api(Backend::Sqlite, &url).await;
}

async fn exercise_files_api(backend: Backend, url: &str) {
    let database = Arc::new(Database::connect(backend, url).await.unwrap());
    let control = ControlPlane::new(database, ADMIN_KEY, STORAGE_KEY, false)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let keys = [
        (
            "files-owner",
            "files-owner-key-1234567890123456",
            serde_json::json!([]),
            serde_json::json!(["inference:chat"]),
        ),
        (
            "files-other",
            "files-other-key-1234567890123456",
            serde_json::json!(["files"]),
            serde_json::json!(["inference:chat"]),
        ),
        (
            "files-chat",
            "files-chat-key-12345678901234567",
            serde_json::json!(["chat"]),
            serde_json::json!(["inference:chat"]),
        ),
        (
            "files-manager",
            "files-manager-key-123456789012345",
            serde_json::json!([]),
            serde_json::json!(["manage"]),
        ),
    ];
    for (id, secret, endpoints, scopes) in &keys {
        let response = client
            .put(format!("{base}/api/admin/client-keys/{id}"))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":id,"api_key":secret,"scopes":scopes,"allowed_endpoints":endpoints
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(status, StatusCode::OK, "{}", response.text().await.unwrap());
    }
    let (owner, other, chat_only, manager) = (keys[0].1, keys[1].1, keys[2].1, keys[3].1);
    let upload = |key: &'static str, name: &str, purpose: Option<&str>, extra: &[(&str, &str)]| {
        let mut body = String::new();
        body.push_str(&format!(
            "--files-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/jsonl\r\n\r\n{{\"custom_id\":\"1\"}}\n\r\n"
        ));
        if let Some(purpose) = purpose {
            body.push_str(&format!(
                "--files-boundary\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\n{purpose}\r\n"
            ));
        }
        for (field, value) in extra {
            body.push_str(&format!(
                "--files-boundary\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n{value}\r\n"
            ));
        }
        body.push_str("--files-boundary--\r\n");
        client
            .post(format!("{base}/v1/files"))
            .bearer_auth(key)
            .header(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=files-boundary",
            )
            .body(body)
            .send()
    };
    let read = |key: &'static str, path: String| {
        client.get(format!("{base}{path}")).bearer_auth(key).send()
    };

    let response = upload(owner, "input.jsonl", Some("batch"), &[])
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let uploaded: serde_json::Value = response.json().await.unwrap();
    let id = uploaded["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("file-") && id.len() == 29, "{id}");
    assert_eq!(uploaded["object"], "file");
    assert_eq!(uploaded["bytes"], 18);
    assert_eq!(uploaded["filename"], "input.jsonl");
    assert_eq!(uploaded["purpose"], "batch");
    // A batch file expires after 30 days by default.
    assert_eq!(
        uploaded["expires_at"].as_i64().unwrap() - uploaded["created_at"].as_i64().unwrap(),
        30 * 24 * 60 * 60
    );
    let custom: serde_json::Value = upload(
        owner,
        "notes.txt",
        Some("user_data"),
        &[
            ("expires_after[anchor]", "created_at"),
            ("expires_after[seconds]", "3600"),
        ],
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(
        custom["expires_at"].as_i64().unwrap() - custom["created_at"].as_i64().unwrap(),
        3600
    );
    let plain: serde_json::Value = upload(owner, "plain.txt", Some("assistants"), &[])
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(plain["expires_at"].is_null());

    // The legacy refusals.
    let missing = upload(owner, "x.jsonl", None, &[]).await.unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    let missing: serde_json::Value = missing.json().await.unwrap();
    assert_eq!(missing["error"]["message"], "Missing file or purpose");
    assert_eq!(missing["error"]["type"], "invalid_request_error");
    let denied = upload(chat_only, "x.jsonl", Some("batch"), &[])
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(denied
        .text()
        .await
        .unwrap()
        .contains("Endpoint category \\\"files\\\" is not allowed for this API key"));
    assert_eq!(
        client
            .get(format!("{base}/v1/files"))
            .bearer_auth("not-a-real-client-key-123456789012")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // Listing: newest first, paged, filtered, owner scoped.
    let listed: serde_json::Value = read(owner, "/v1/files?limit=2".to_owned())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["object"], "list");
    assert_eq!(listed["data"].as_array().unwrap().len(), 2);
    assert_eq!(listed["has_more"], true);
    assert_eq!(listed["total_count"], 3);
    let last = listed["last_id"].as_str().unwrap().to_owned();
    let rest: serde_json::Value = read(owner, format!("/v1/files?limit=2&after={last}"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rest["data"].as_array().unwrap().len(), 1);
    assert_eq!(rest["has_more"], false);
    let batches: serde_json::Value = read(owner, "/v1/files?purpose=batch".to_owned())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(batches["data"][0]["id"], id.as_str());
    assert_eq!(batches["total_count"], 1);
    let bad = read(owner, "/v1/files?limit=0".to_owned()).await.unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let foreign: serde_json::Value = read(other, "/v1/files".to_owned())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(foreign["total_count"], 0);
    let everyone: serde_json::Value = read(manager, "/v1/files".to_owned())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(everyone["total_count"], 3);

    // Reading one file and its content; another key gets 404.
    let one = read(owner, format!("/v1/files/{id}")).await.unwrap();
    assert_eq!(one.status(), StatusCode::OK);
    assert_eq!(
        read(other, format!("/v1/files/{id}"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let content = read(owner, format!("/v1/files/{id}/content"))
        .await
        .unwrap();
    assert_eq!(content.status(), StatusCode::OK);
    assert_eq!(content.headers()[header::CONTENT_TYPE], "application/jsonl");
    assert_eq!(
        content.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"input.jsonl\"; filename*=UTF-8''input.jsonl"
    );
    assert_eq!(content.text().await.unwrap(), "{\"custom_id\":\"1\"}\n");

    // Deleting: another key cannot, the owner can, and the file is gone.
    let attempt = client
        .delete(format!("{base}/v1/files/{id}"))
        .bearer_auth(other)
        .send()
        .await
        .unwrap();
    assert_eq!(attempt.status(), StatusCode::NOT_FOUND);
    let deleted: serde_json::Value = client
        .delete(format!("{base}/v1/files/{id}"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        deleted,
        serde_json::json!({"id":id,"object":"file","deleted":true})
    );
    assert_eq!(
        read(owner, format!("/v1/files/{id}"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(owner, format!("/v1/files/{id}/content"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    let binary: Vec<u8> = (0..(2 * 1024 * 1024 + 27))
        .map(|index| (index % 251) as u8)
        .collect();
    let mut form = b"--file-bytes\r\nContent-Disposition: form-data; name=\"file\"; filename=\"payload.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n".to_vec();
    form.extend_from_slice(&binary);
    form.extend_from_slice(b"\r\n--file-bytes\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nuser_data\r\n--file-bytes--\r\n");
    let response = client
        .post(format!("{base}/v1/files"))
        .bearer_auth(owner)
        .header(
            header::CONTENT_TYPE,
            "multipart/form-data; boundary=file-bytes",
        )
        .body(form)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let uploaded: serde_json::Value = response.json().await.unwrap();
    assert_eq!(uploaded["bytes"], binary.len());
    let binary_id = uploaded["id"].as_str().unwrap();
    let reopened = ControlPlane::new(
        Arc::new(Database::connect(backend, url).await.unwrap()),
        ADMIN_KEY,
        STORAGE_KEY,
        false,
    )
    .await
    .unwrap();
    let (new_base, new_gateway) = gateway(reopened).await;
    let download_url = format!("{new_base}/v1/files/{binary_id}/content");
    let content = client
        .get(&download_url)
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(content.as_ref(), binary.as_slice());
    let delete = client
        .delete(format!("{new_base}/v1/files/{binary_id}"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap();
    assert_eq!(delete.status(), StatusCode::OK);
    assert_eq!(
        client
            .get(&download_url)
            .bearer_auth(owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    new_gateway.abort();

    gateway_task.abort();
}
