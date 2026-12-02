use red_routerd::{
    legacy_keys,
    storage::{Backend, Database},
};
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use tempfile::TempDir;
use url::Url;

#[tokio::test]
async fn imported_model_patterns_gate_catalog_and_dispatch_and_survive_dashboard_edits() {
    use axum::{routing::post, Json, Router};
    use red_routerd::{control_plane::ControlPlane, router, ProxyState};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let (_dir, source, dest, url) = fixture().await;
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql(r#"
        UPDATE api_keys SET allowed_models='["openai/gpt-*","team"]',
          blocked_models='["openai/gpt-secret*"]', allowed_combos=NULL,
          allowed_connections='["models"]' WHERE id='first';
        INSERT INTO key_value VALUES ('settings','preferClaudeCodeForUnprefixedClaudeModels','true');
    "#).execute(&mut input).await.unwrap();
    input.close().await.unwrap();
    let original = tokio::fs::read(&source).await.unwrap();
    legacy_keys::import(&source, &dest).await.unwrap();
    assert_eq!(original, tokio::fs::read(&source).await.unwrap());
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    let mut key = db
        .client_keys()
        .await
        .unwrap()
        .into_iter()
        .find(|key| key.id == "first")
        .unwrap();
    assert!(!key.enabled);
    assert_eq!(key.allowed_combos_json, "null");
    assert_eq!(key.allowed_provider_ids_json, r#"["models"]"#);
    let grants: serde_json::Value = serde_json::from_str(&key.allowed_models_json).unwrap();
    assert_eq!(grants["schema"], "redrouter-model-permissions-v1");
    assert_eq!(grants["prefer_claude_code"], true);
    // Isolate authorization after activation; the importer itself never bypasses
    // the quota-adoption gate, covered separately by legacy_quota tests.
    key.enabled = true;
    db.upsert_client_key(&key).await.unwrap();
    db.close().await.unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let upstream_calls = calls.clone();
    let upstream = Router::new().route("/v1/chat/completions", post(move || {
        let calls = upstream_calls.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Json(serde_json::json!({"id":"fixture","object":"chat.completion","model":"fixture",
                "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(
        database.clone(),
        "legacy-schedule-admin-key-00000001",
        "0123456789abcdef0123456789abcdef",
        true,
    )
    .await
    .unwrap();
    let state = ProxyState::new(
        "http://127.0.0.1:1/v1/chat/completions",
        "fallback-client-00000001",
        "placeholder",
        true,
    )
    .await
    .unwrap()
    .with_control_plane(control);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for id in ["models", "other-connection"] {
        let response = client.put(format!("{base}/api/admin/providers/{id}"))
        .bearer_auth("legacy-schedule-admin-key-00000001").header("content-type", "application/json")
        .body(serde_json::json!({"provider":"openai","upstream_url":format!("http://{upstream_address}/v1/chat/completions"),"api_key":"fixture-provider-key"}).to_string())
        .send().await.unwrap();
        assert_eq!(
            response.status().as_u16(),
            200,
            "{}",
            response.text().await.unwrap()
        );
    }
    for (combo, model, connection) in [
        ("allowed", "gpt-4o", "models"),
        ("denied", "gpt-secret-mini", "models"),
        ("team", "other", "models"),
        ("unlisted", "other", "models"),
        ("wrong-connection", "gpt-4o", "other-connection"),
    ] {
        let response = client.put(format!("{base}/api/admin/combos/{combo}"))
            .bearer_auth("legacy-schedule-admin-key-00000001").header("content-type", "application/json")
            .body(serde_json::json!({"protocol":"openai","strategy":"priority","fallback":true,"targets":[{"provider_id":connection,"model":model}]}).to_string())
            .send().await.unwrap();
        assert_eq!(
            response.status().as_u16(),
            200,
            "{}",
            response.text().await.unwrap()
        );
    }
    for (combo, expected) in [
        ("allowed", 200),
        ("denied", 403),
        ("team", 200),
        ("unlisted", 403),
        ("wrong-connection", 403),
    ] {
        let response = client.post(format!("{base}/v1/chat/completions"))
            .bearer_auth("secret-credential-123456").header("content-type","application/json")
            .body(serde_json::json!({"model":combo,"messages":[{"role":"user","content":"hello"}],"stream":false}).to_string())
            .send().await.unwrap();
        assert_eq!(
            response.status().as_u16(),
            expected,
            "{combo}: {}",
            response.text().await.unwrap()
        );
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "denied models must never reach the provider"
    );
    let response = client
        .get(format!("{base}/v1/models"))
        .bearer_auth("secret-credential-123456")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let catalog: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    let ids: Vec<_> = catalog["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"allowed"));
    assert!(ids.contains(&"team"));
    assert!(ids.contains(&"openai/gpt-4o"));
    assert!(ids.iter().all(|id| *id == "allowed"
        || *id == "team"
        || (id.starts_with("openai/gpt-") && !id.starts_with("openai/gpt-secret"))));
    for (model, status) in [("openai/gpt-4o", 200), ("openai/gpt-secret-mini", 403)] {
        let response = client
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth("secret-credential-123456")
            .header("content-type", "application/json")
            .body(serde_json::json!({"model":model,"messages":[]}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), status);
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "blocked direct models must never reach the provider"
    );

    // The dashboard submits normal arrays; the persisted matcher is retained by
    // the backend so editing a label cannot reinterpret existing glob rules.
    let response = client.put(format!("{base}/api/admin/client-keys/first"))
        .bearer_auth("legacy-schedule-admin-key-00000001").header("content-type","application/json")
        .body(serde_json::json!({"label":"Renamed","enabled":false,"expires_at_unix":1893456000_u64,
            "model_access_mode":"restricted","allowed_models":["openai/gpt-*","team"],"blocked_models":["openai/gpt-secret*"],"allowed_combos":null,"allowed_provider_ids":["models"]}).to_string())
        .send().await.unwrap();
    assert_eq!(
        response.status().as_u16(),
        200,
        "{}",
        response.text().await.unwrap()
    );
    let response = client.put(format!("{base}/api/admin/client-keys/second"))
        .bearer_auth("legacy-schedule-admin-key-00000001").header("content-type", "application/json")
        .body(serde_json::json!({"label":"New model restrictions","enabled":false,"allowed_models":["*"]}).to_string())
        .send().await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let edited: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(edited["client_key"]["model_matching"], "legacy-v1");
    assert_eq!(edited["client_key"]["model_access_mode"], "restricted");
    assert!(
        edited["client_key"]["allowed_combos"].is_null(),
        "adding restrictions must not inherit an artificial all-combos grant"
    );
    task.abort();
    let _ = task.await;
    upstream_task.abort();
    let _ = upstream_task.await;
    database.close().await.unwrap();
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    let saved = db
        .client_keys()
        .await
        .unwrap()
        .into_iter()
        .find(|key| key.id == "first")
        .unwrap();
    assert_eq!(saved.label, "Renamed");
    assert_eq!(saved.allowed_models_json, key.allowed_models_json);
    assert_eq!(saved.blocked_models_json, key.blocked_models_json);
    assert_eq!(saved.allowed_combos_json, "null");
    assert_eq!(
        saved.allowed_provider_ids_json,
        key.allowed_provider_ids_json
    );
    db.close().await.unwrap();
}

pub async fn fixture() -> (TempDir, std::path::PathBuf, std::path::PathBuf, String) {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("legacy.sqlite");
    let dest = dir.path().join("rust.sqlite");
    let mut input = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(r#"
        CREATE TABLE api_keys (
          id TEXT PRIMARY KEY, name TEXT, key TEXT, machine_id TEXT, created_at TEXT,
          allowed_models TEXT DEFAULT '[]', model_access_mode TEXT DEFAULT 'all', blocked_models TEXT,
          allowed_combos TEXT, no_log INTEGER DEFAULT 0, allowed_connections TEXT, auto_resolve INTEGER DEFAULT 0,
          is_active INTEGER DEFAULT 1, access_schedule TEXT, max_requests_per_day INTEGER,
          max_requests_per_minute INTEGER, throttle_delay_ms INTEGER, max_sessions INTEGER DEFAULT 0,
          revoked_at TEXT, expires_at TEXT, last_used_at TEXT, key_prefix TEXT, ip_allowlist TEXT, scopes TEXT,
          rate_limits TEXT, is_banned INTEGER DEFAULT 0, key_hash TEXT, proxy_id TEXT, allowed_endpoints TEXT,
          allowed_quotas TEXT DEFAULT '[]', stream_default_mode TEXT DEFAULT 'legacy', cache_default_mode TEXT DEFAULT 'legacy',
          disable_non_public_models INTEGER DEFAULT 0, allow_usage_command INTEGER DEFAULT 0,
          usage_limit_enabled INTEGER DEFAULT 0, daily_usage_limit_usd REAL, weekly_usage_limit_usd REAL,
          chaos_mode_enabled INTEGER DEFAULT 0, compression_enabled INTEGER DEFAULT 1,
          allow_auto_combos INTEGER DEFAULT 1, catalog_scope TEXT DEFAULT 'all', tenant_id TEXT DEFAULT 'red'
        );
        CREATE TABLE key_value (namespace TEXT, key TEXT, value TEXT, PRIMARY KEY(namespace,key));
        CREATE TABLE api_key_quota_limits (api_key_id TEXT PRIMARY KEY,tpm_limit INTEGER,rpm_limit INTEGER,monthly_amount_usd REAL);
        INSERT INTO api_key_quota_limits VALUES ('first',200,5,0.01);
        CREATE TABLE api_key_token_limits (
          id TEXT PRIMARY KEY, api_key_id TEXT NOT NULL, scope_type TEXT NOT NULL,
          scope_value TEXT NOT NULL DEFAULT '', token_limit INTEGER NOT NULL,
          reset_interval TEXT NOT NULL DEFAULT 'monthly', reset_time TEXT,
          enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL
        );
        CREATE TABLE api_key_daily_token_limits (id TEXT);
        CREATE TABLE domain_budgets (id TEXT);
        CREATE TABLE budget_assignments (id TEXT);
        CREATE TABLE key_group_members (id TEXT);
        CREATE TABLE api_key_context_sources (id TEXT);
        CREATE TABLE api_key_usage_reservations (id TEXT);
        CREATE TABLE model_combo_mappings (id TEXT);
        INSERT INTO api_keys(id,name,key,allowed_combos,expires_at) VALUES
          ('first','Database A','secret-credential-123456','["combo/*"]','2030-01-01T00:00:00.000Z'),
          ('second','Database B','secret-credential-654321',NULL,NULL);
        UPDATE api_keys SET is_banned=1 WHERE id='second';
        INSERT INTO key_value VALUES ('api_key_id_format','first','flat'),('api_key_usage_attributes','first','{}');
    "#).execute(&mut input).await.unwrap();
    input.close().await.unwrap();
    let file = Url::from_file_path(&dest).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    Database::connect(Backend::Sqlite, &url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    (dir, source, dest, url)
}

#[tokio::test]
async fn connection_grants_preserve_dangling_ids_and_invalid_later_keys_roll_back() {
    for (raw, expected) in [
        (
            r#"["missing-connection","noauth"]"#,
            Some(r#"["missing-connection","noauth"]"#),
        ),
        ("null", Some("[]")),
        ("[]", Some("[]")),
        (r#"["*"]"#, None),
        (r#"["connection",42]"#, None),
        (r#"{"connection":true}"#, None),
    ] {
        let (_dir, source, dest, url) = fixture().await;
        let mut input =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
                .await
                .unwrap();
        sqlx::query("UPDATE api_keys SET allowed_connections=? WHERE id='second'")
            .bind(raw)
            .execute(&mut input)
            .await
            .unwrap();
        input.close().await.unwrap();
        let before = tokio::fs::read(&source).await.unwrap();
        let result = legacy_keys::import(&source, &dest).await;
        assert_eq!(before, tokio::fs::read(&source).await.unwrap());
        let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
        let keys = db.client_keys().await.unwrap();
        if let Some(expected) = expected {
            result.unwrap();
            let key = keys.iter().find(|key| key.id == "second").unwrap();
            assert_eq!(key.allowed_provider_ids_json, expected);
            assert!(!key.enabled);
        } else {
            assert!(result.is_err());
            assert!(
                keys.is_empty(),
                "later invalid restriction must roll back earlier keys"
            );
        }
        db.close().await.unwrap();
    }
}

#[tokio::test]
async fn imports_unrestricted_keys_as_hashes_and_preserves_status_tenant_and_format() {
    use sha2::{Digest, Sha256};
    let (_dir, source, dest, url) = fixture().await;
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql("INSERT INTO api_key_token_limits VALUES ('model-limit','first','model','gpt-4',500,'daily','00:00',1,datetime('now'),datetime('now')); UPDATE api_keys SET no_log=1,auto_resolve=1,compression_enabled=0,cache_default_mode='bypass',catalog_scope='models',allow_auto_combos=0,disable_non_public_models=1,stream_default_mode='json',ip_allowlist='[\"10.0.0.0/8\"]',max_requests_per_minute=30,max_requests_per_day=1000,allowed_endpoints='[\"chat\",\"models\",\"chat\"]' WHERE id='first'; UPDATE api_keys SET max_sessions=2,throttle_delay_ms=999999,max_requests_per_minute=99,rate_limits='[{\"limit\":5,\"window\":60},{\"limit\":3,\"window\":60},{\"limit\":50,\"window\":86400}]' WHERE id='second';")
        .execute(&mut input).await.unwrap();
    input.close().await.unwrap();
    let before = tokio::fs::read(&source).await.unwrap();
    let report = legacy_keys::import(&source, &dest).await.unwrap();
    assert_eq!(
        (report.imported, report.disabled, report.source_enabled),
        (2, 2, 1)
    );
    assert_eq!(before, tokio::fs::read(&source).await.unwrap());
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    let records = db.client_keys().await.unwrap();
    let first = records.iter().find(|key| key.id == "first").unwrap();
    assert_eq!(first.label, "Database A");
    assert_eq!(first.tenant_id, "red");
    assert_eq!(first.model_id_format, "flat");
    assert_eq!(first.expiry_unix, 1_893_456_000);
    // Legacy per-key request limits carry over as native limits.
    assert_eq!((first.max_rpm, first.max_rpd), (30, 1000));
    // The catalog scope and auto-combo listing carry over.
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&first.catalog_policy_json).unwrap(),
        serde_json::json!({"catalog_scope":"models","list_auto_combos":false,"public_models_only":true})
    );
    // The response cache and compression opt-outs carry over.
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&first.limits_json).unwrap(),
        serde_json::json!({"max_sessions":0,"throttle_delay_ms":0,"response_cache_bypass":true,"compression_disabled":true})
    );
    let second = records.iter().find(|key| key.id == "second").unwrap();
    // Custom rate rules replace the request-limit columns; the strictest rule
    // per window wins.
    assert_eq!((second.max_rpm, second.max_rpd), (3, 50));
    // The session cap carries over; the throttle keeps the legacy ceiling.
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&second.limits_json).unwrap(),
        serde_json::json!({"max_sessions":2,"throttle_delay_ms":300000})
    );
    // Endpoint categories keep the natively gated ones (models has no gate).
    assert_eq!(first.allowed_endpoints_json, r#"["chat"]"#);
    assert_eq!(second.allowed_endpoints_json, "[]");
    assert!(!first.enabled);
    assert_eq!(
        first.key_hash,
        hex::encode(Sha256::digest(b"secret-credential-123456"))
    );
    assert!(
        !records
            .iter()
            .find(|key| key.id == "second")
            .unwrap()
            .enabled
    );
    assert!(!format!("{records:?}").contains("secret-credential"));
    db.close().await.unwrap();
    let mut target = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&dest))
        .await
        .unwrap();
    let status: (i64, i64, Option<String>) = sqlx::query_as("SELECT source_is_active,source_is_banned,source_revoked_at FROM redrouter_legacy_key_migration WHERE key_id='second'").fetch_one(&mut target).await.unwrap();
    assert_eq!(status, (1, 1, None));
    target.close().await.unwrap();
    assert!(
        legacy_keys::import(&source, &dest).await.is_err(),
        "must not overwrite existing keys"
    );
    assert!(legacy_keys::import(&source, &source).await.is_err());
}

#[tokio::test]
async fn any_unsupported_policy_rolls_back_all_keys_and_unknown_schema_fails_closed() {
    let (_dir, source, dest, url) = fixture().await;
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    // no_log is a boolean; any other value is refused for every key.
    sqlx::query("UPDATE api_keys SET no_log=2 WHERE id='first'")
        .execute(&mut input)
        .await
        .unwrap();
    assert_eq!(
        legacy_keys::import(&source, &dest).await.err(),
        Some("invalid legacy key logging policy; no keys imported")
    );
    sqlx::query("UPDATE api_keys SET no_log=1 WHERE id='first'")
        .execute(&mut input)
        .await
        .unwrap();
    sqlx::query("UPDATE api_keys SET allowed_models='[42]' WHERE id='second'")
        .execute(&mut input)
        .await
        .unwrap();
    input.close().await.unwrap();
    assert!(legacy_keys::import(&source, &dest).await.is_err());
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    assert!(db.client_keys().await.unwrap().is_empty());
    db.close().await.unwrap();
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE api_keys SET allowed_models='[]'; INSERT INTO api_key_token_limits VALUES ('limit','first','provider','openai',100,'daily','00:00',1,datetime('now'),datetime('now'));").execute(&mut input).await.unwrap();
    input.close().await.unwrap();
    assert!(legacy_keys::import(&source, &dest).await.is_err());
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql(
        "DELETE FROM api_key_token_limits; ALTER TABLE api_keys ADD COLUMN new_policy TEXT;",
    )
    .execute(&mut input)
    .await
    .unwrap();
    input.close().await.unwrap();
    assert!(legacy_keys::import(&source, &dest).await.is_err());
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    assert!(db.client_keys().await.unwrap().is_empty());
    db.close().await.unwrap();
}

#[tokio::test]
async fn imported_schedules_survive_storage_reload_and_gate_native_authentication() {
    use red_routerd::{control_plane::ControlPlane, router, ProxyState};
    use std::sync::Arc;
    for enabled in [true, false] {
        let (_dir, source, dest, url) = fixture().await;
        // Empty days is a valid legacy deny-all schedule, not an absent policy.
        let schedule = serde_json::json!({"enabled":enabled,"from":"22:00","until":"06:00","days":[],"tz":"America/Sao_Paulo"});
        let mut input =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
                .await
                .unwrap();
        sqlx::query("UPDATE api_keys SET access_schedule=? WHERE id='first'")
            .bind(schedule.to_string())
            .execute(&mut input)
            .await
            .unwrap();
        input.close().await.unwrap();
        let before = tokio::fs::read(&source).await.unwrap();
        legacy_keys::import(&source, &dest).await.unwrap();
        assert_eq!(before, tokio::fs::read(&source).await.unwrap());
        let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
        let keys = db.client_keys().await.unwrap();
        let first = keys.iter().find(|key| key.id == "first").unwrap();
        assert!(
            !first.enabled,
            "import does not activate a key before quota adoption"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&first.access_schedule_json).unwrap(),
            schedule
        );
        db.close().await.unwrap();
        // Isolate schedule enforcement after activation. Quota adoption is
        // covered by legacy_quota tests and is not bypassed by the importer.
        let mut target =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&dest))
                .await
                .unwrap();
        sqlx::query("UPDATE redrouter_control_client_keys SET enabled=1 WHERE id='first'")
            .execute(&mut target)
            .await
            .unwrap();
        target.close().await.unwrap();
        let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
        let control = ControlPlane::new(
            database.clone(),
            "legacy-schedule-admin-key-00000001",
            "0123456789abcdef0123456789abcdef",
            true,
        )
        .await
        .unwrap();
        let state = ProxyState::new(
            "http://127.0.0.1:1/v1/chat/completions",
            "fallback-client-00000001",
            "placeholder",
            true,
        )
        .await
        .unwrap()
        .with_control_plane(control);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
        let response = reqwest::Client::new()
            .get(format!("http://{address}/v1/models"))
            .bearer_auth("secret-credential-123456")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), if enabled { 401 } else { 200 });
        task.abort();
        let _ = task.await;
        database.close().await.unwrap();
    }
}

#[tokio::test]
async fn malformed_schedule_rolls_back_preceding_keys_instead_of_dropping_the_restriction() {
    let valid = serde_json::json!({"enabled":true,"from":"08:00","until":"18:00","days":[1,2,3],"tz":"UTC"});
    for patch in [
        serde_json::json!({"tz":"Mars/Olympus"}),
        serde_json::json!({"from":"25:00"}),
        serde_json::json!({"days":[1,1]}),
        serde_json::json!({"days":[7]}),
        serde_json::json!({"enabled":"true"}),
        serde_json::json!({"futurePolicy":true}),
    ] {
        let (_dir, source, dest, url) = fixture().await;
        let mut invalid = valid.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let mut input =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
                .await
                .unwrap();
        sqlx::query("UPDATE api_keys SET access_schedule=CASE id WHEN 'first' THEN ? ELSE ? END")
            .bind(valid.to_string())
            .bind(invalid.to_string())
            .execute(&mut input)
            .await
            .unwrap();
        input.close().await.unwrap();
        assert!(legacy_keys::import(&source, &dest).await.is_err());
        let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
        assert!(db.client_keys().await.unwrap().is_empty());
        db.close().await.unwrap();
    }
}

#[tokio::test]
async fn restricted_empty_models_are_imported_without_granting_access() {
    for mode in ["restricted", "invalid-mode"] {
        let (_dir, source, dest, url) = fixture().await;
        let mut input =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
                .await
                .unwrap();
        sqlx::query("UPDATE api_keys SET model_access_mode=? WHERE id='second'")
            .bind(mode)
            .execute(&mut input)
            .await
            .unwrap();
        input.close().await.unwrap();
        let before = tokio::fs::read(&source).await.unwrap();
        let result = legacy_keys::import(&source, &dest).await;
        assert_eq!(before, tokio::fs::read(&source).await.unwrap());
        let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
        let keys = db.client_keys().await.unwrap();
        if mode == "restricted" {
            assert_eq!(result.unwrap().imported, 2);
            let key = keys.iter().find(|key| key.id == "second").unwrap();
            assert_eq!(key.model_access_mode, "restricted");
            let grants: serde_json::Value = serde_json::from_str(&key.allowed_models_json).unwrap();
            assert_eq!(grants["schema"], "redrouter-model-permissions-v1");
            assert_eq!(grants["patterns"], serde_json::json!([]));
            assert!(!key.enabled);
        } else {
            assert!(result.is_err());
            assert!(
                keys.is_empty(),
                "invalid second key must roll back the first key too"
            );
        }
        db.close().await.unwrap();
    }
}

#[tokio::test]
async fn combo_grants_migrate_independently_of_direct_model_access() {
    for (raw, expected) in [
        (None, Some(serde_json::Value::Null)),
        (Some("null"), Some(serde_json::Value::Null)),
        (Some("[]"), Some(serde_json::json!([]))),
        (Some(r#"["combo/*"]"#), Some(serde_json::json!(["combo/*"]))),
        (
            Some(r#"["combo/team","agents"]"#),
            Some(serde_json::json!(["combo/team", "agents"])),
        ),
        (Some(r#"["*"]"#), None),
    ] {
        let (_dir, source, dest, url) = fixture().await;
        let mut input =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
                .await
                .unwrap();
        sqlx::query("UPDATE api_keys SET model_access_mode='restricted', allowed_combos=? WHERE id='second'")
            .bind(raw).execute(&mut input).await.unwrap();
        input.close().await.unwrap();
        let before = tokio::fs::read(&source).await.unwrap();
        let result = legacy_keys::import(&source, &dest).await;
        assert_eq!(before, tokio::fs::read(&source).await.unwrap());
        let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
        let keys = db.client_keys().await.unwrap();
        if let Some(expected) = expected {
            result.unwrap();
            let key = keys.iter().find(|key| key.id == "second").unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&key.allowed_combos_json).unwrap(),
                expected
            );
            assert_eq!(key.model_access_mode, "restricted");
            assert!(!key.enabled);
        } else {
            assert!(result.is_err());
            assert!(keys.is_empty());
        }
        db.close().await.unwrap();
    }
}

/// Legacy daily and weekly USD limits are enforced only while the key's
/// usage limits are on and the amount is positive. Enforced ones become the
/// key's spend windows; dormant ones import as nothing; an amount beyond the
/// native range still refuses every key.
#[tokio::test]
async fn enforced_spend_limits_import_as_spend_windows_and_dormant_ones_as_nothing() {
    let (_dir, source, dest, url) = fixture().await;
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql(
        "UPDATE api_keys SET usage_limit_enabled=1, daily_usage_limit_usd=2000000 WHERE id='first'",
    )
    .execute(&mut input)
    .await
    .unwrap();
    assert_eq!(
        legacy_keys::import(&source, &dest).await.err(),
        Some("unsupported legacy spending limit; no keys imported")
    );
    sqlx::raw_sql("UPDATE api_keys SET usage_limit_enabled=1, daily_usage_limit_usd=2.5, weekly_usage_limit_usd=10 WHERE id='first'; UPDATE api_keys SET usage_limit_enabled=0, daily_usage_limit_usd=3, weekly_usage_limit_usd=0 WHERE id='second';")
        .execute(&mut input)
        .await
        .unwrap();
    input.close().await.unwrap();
    legacy_keys::import(&source, &dest).await.unwrap();
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    let keys = db.client_keys().await.unwrap();
    assert_eq!(keys.len(), 2);
    let limits = |id: &str| {
        let key = keys.iter().find(|key| key.id == id).unwrap();
        serde_json::from_str::<serde_json::Value>(&key.limits_json).unwrap()
    };
    let first = limits("first");
    assert_eq!(first["daily_spend_limit_microusd"], 2_500_000);
    assert_eq!(first["weekly_spend_limit_microusd"], 10_000_000);
    let second = limits("second");
    assert!(second.get("daily_spend_limit_microusd").is_none());
    assert!(second.get("weekly_spend_limit_microusd").is_none());
    db.close().await.unwrap();
}

#[tokio::test]
async fn key_groups_import_with_their_permissions_and_gate_dispatch_listing_and_admin_edits() {
    use axum::{routing::post, Json, Router};
    use red_routerd::{control_plane::ControlPlane, router, ProxyState};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let (_dir, source, dest, url) = fixture().await;
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql(
        r#"
        DROP TABLE key_group_members;
        CREATE TABLE key_groups (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', is_active INTEGER NOT NULL DEFAULT 1, created_at TEXT, updated_at TEXT);
        CREATE TABLE group_model_permissions (id TEXT PRIMARY KEY NOT NULL, group_id TEXT NOT NULL, model_pattern TEXT NOT NULL, provider TEXT, access_type TEXT NOT NULL DEFAULT 'allow', created_at TEXT);
        CREATE TABLE key_group_members (key_id TEXT NOT NULL, group_id TEXT NOT NULL, created_at TEXT, PRIMARY KEY (key_id, group_id));
        INSERT INTO key_groups (id, name, is_active) VALUES ('g-beta','Beta',1), ('g-alpha','Alpha',1), ('g-off','Aaa',0), ('g-empty','Empty',1);
        INSERT INTO group_model_permissions (id, group_id, model_pattern, provider, access_type) VALUES
          ('p1','g-alpha','*',NULL,'allow'),
          ('p2','g-beta','gpt-4o-mini*','openai','deny'),
          ('p3','g-off','*','','deny'),
          ('p4','gone','*',NULL,'deny');
        INSERT INTO key_group_members (key_id, group_id) VALUES ('first','g-beta'), ('first','g-alpha'), ('first','g-off'), ('second','g-empty'), ('gone','g-beta');
        UPDATE api_keys SET is_banned=0 WHERE id='second';
        UPDATE api_keys SET allowed_models='["openai/*"]', allowed_combos=NULL WHERE id='first';
        "#,
    )
    .execute(&mut input)
    .await
    .unwrap();
    input.close().await.unwrap();
    legacy_keys::import(&source, &dest).await.unwrap();
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    let mut keys = db.client_keys().await.unwrap();
    let limits = |id: &str| {
        let key = keys.iter().find(|key| key.id == id).unwrap();
        serde_json::from_str::<serde_json::Value>(&key.limits_json).unwrap()
    };
    // Every membership, by group name as the legacy lookup orders them; only
    // the active ones resolve.
    assert_eq!(
        limits("first")["groups"],
        serde_json::json!(["g-off", "g-alpha", "g-beta"])
    );
    assert_eq!(limits("second")["groups"], serde_json::json!(["g-empty"]));
    let stored = db.key_groups().await.unwrap().unwrap();
    let document: serde_json::Value = serde_json::from_str(&stored.config_json).unwrap();
    let names: Vec<_> = document["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Aaa", "Alpha", "Beta", "Empty"]);
    // An empty provider means every provider, as in the legacy reader.
    assert!(document["groups"][0]["permissions"][0]
        .get("provider")
        .is_none());
    for key in keys.iter_mut() {
        key.enabled = true;
        db.upsert_client_key(key).await.unwrap();
    }
    db.close().await.unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let upstream_calls = calls.clone();
    let upstream = Router::new().route("/v1/chat/completions", post(move || {
        let calls = upstream_calls.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Json(serde_json::json!({"id":"fixture","object":"chat.completion","model":"fixture",
                "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_address = listener.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let admin = "legacy-groups-admin-key-000000001";
    let control = ControlPlane::new(
        database.clone(),
        admin,
        "0123456789abcdef0123456789abcdef",
        true,
    )
    .await
    .unwrap();
    let state = ProxyState::new(
        "http://127.0.0.1:1/v1/chat/completions",
        "fallback-client-00000001",
        "placeholder",
        true,
    )
    .await
    .unwrap()
    .with_control_plane(control);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = client.put(format!("{base}/api/admin/providers/models"))
        .bearer_auth(admin).header("content-type", "application/json")
        .body(serde_json::json!({"provider":"openai","upstream_url":format!("http://{upstream_address}/v1/chat/completions"),"api_key":"fixture-provider-key"}).to_string())
        .send().await.unwrap();
    assert_eq!(
        response.status().as_u16(),
        200,
        "{}",
        response.text().await.unwrap()
    );
    let chat = |key: &'static str, model: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            client
                .post(format!("{base}/v1/chat/completions"))
                .bearer_auth(key)
                .header("content-type", "application/json")
                .body(serde_json::json!({"model":model,"messages":[{"role":"user","content":"hi"}],"stream":false}).to_string())
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    let listed = |key: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let response = client
                .get(format!("{base}/v1/models"))
                .bearer_auth(key)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), 200);
            let catalog: serde_json::Value =
                serde_json::from_str(&response.text().await.unwrap()).unwrap();
            catalog["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    let first = "secret-credential-123456";
    let second = "secret-credential-654321";
    // The active groups admit everything but the provider-scoped deny; the
    // inactive group's deny-all never applies.
    assert_eq!(chat(first, "openai/gpt-4o").await, 200);
    assert_eq!(chat(first, "openai/gpt-4o-mini").await, 403);
    let ids = listed(first).await;
    assert!(ids.iter().any(|id| id == "openai/gpt-4o"), "{ids:?}");
    assert!(
        !ids.iter().any(|id| id.starts_with("openai/gpt-4o-mini")),
        "{ids:?}"
    );
    // A key without its own model restrictions never consults the gate on
    // dispatch (legacy `hasModelRestrictions`), but its listing drops every
    // model its rule-less group denies.
    assert_eq!(chat(second, "openai/gpt-4o").await, 200);
    assert!(listed(second)
        .await
        .iter()
        .all(|id| !id.starts_with("openai/")));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "denied models never reach the provider"
    );

    let admin_call = |method: reqwest::Method, path: String, body: Option<serde_json::Value>| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let mut request = client
                .request(method, format!("{base}{path}"))
                .bearer_auth(admin);
            if let Some(body) = body {
                request = request
                    .header("content-type", "application/json")
                    .body(body.to_string());
            }
            let response = request.send().await.unwrap();
            let status = response.status().as_u16();
            let text = response.text().await.unwrap();
            (
                status,
                serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default(),
            )
        }
    };
    let (status, body) = admin_call(reqwest::Method::GET, "/api/keys/groups".into(), None).await;
    assert_eq!(status, 200);
    assert_eq!(body["groups"].as_array().unwrap().len(), 4);
    assert_eq!(body["groups"][0]["isActive"], false);
    let (status, body) =
        admin_call(reqwest::Method::GET, "/api/keys/groups/g-beta".into(), None).await;
    assert_eq!(status, 200);
    assert_eq!(body["group"]["memberCount"], 1);
    assert_eq!(body["members"][0]["keyId"], "first");
    assert_eq!(body["group"]["permissions"][0]["accessType"], "deny");
    assert_eq!(body["group"]["permissions"][0]["provider"], "openai");
    // Reactivating a group restores its stored membership and its deny-all.
    let (status, _) = admin_call(
        reqwest::Method::PUT,
        "/api/keys/groups/g-off".into(),
        Some(serde_json::json!({"isActive": true})),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(chat(first, "openai/gpt-4o").await, 403);
    // Deleting it drops the membership with it.
    let (status, _) = admin_call(
        reqwest::Method::DELETE,
        "/api/keys/groups/g-off".into(),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(chat(first, "openai/gpt-4o").await, 200);
    let (status, _) = admin_call(reqwest::Method::GET, "/api/keys/groups/g-off".into(), None).await;
    assert_eq!(status, 404);
    // Permissions and memberships edit through the legacy routes.
    let (status, body) = admin_call(
        reqwest::Method::POST,
        "/api/keys/groups/g-alpha/permissions".into(),
        Some(serde_json::json!({"modelPattern": "gpt-4o", "accessType": "deny"})),
    )
    .await;
    assert_eq!(status, 201);
    let permission = body["permission"]["id"].as_str().unwrap().to_owned();
    assert_eq!(chat(first, "openai/gpt-4o").await, 403);
    let (status, _) = admin_call(
        reqwest::Method::DELETE,
        format!("/api/keys/groups/g-alpha/permissions?permissionId={permission}"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(chat(first, "openai/gpt-4o").await, 200);
    let (status, _) = admin_call(
        reqwest::Method::POST,
        "/api/keys/groups/g-empty/keys".into(),
        Some(serde_json::json!({"keyId": "first"})),
    )
    .await;
    assert_eq!(status, 201);
    // Rule-less groups add no allow, so the other group's allow still admits.
    assert_eq!(chat(first, "openai/gpt-4o").await, 200);
    let (status, _) = admin_call(
        reqwest::Method::DELETE,
        "/api/keys/groups/g-alpha/keys?keyId=first".into(),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(chat(first, "openai/gpt-4o").await, 403);
    let (status, _) = admin_call(
        reqwest::Method::DELETE,
        "/api/keys/groups/g-alpha/keys?keyId=first".into(),
        None,
    )
    .await;
    assert_eq!(status, 404);
    let (status, body) = admin_call(
        reqwest::Method::POST,
        "/api/keys/groups".into(),
        Some(serde_json::json!({"name": "  Ops  "})),
    )
    .await;
    assert_eq!(status, 201);
    assert_eq!(body["group"]["name"], "Ops");
    assert_eq!(body["group"]["isActive"], true);
    let (status, _) = admin_call(
        reqwest::Method::POST,
        "/api/keys/groups".into(),
        Some(serde_json::json!({"name": " "})),
    )
    .await;
    assert_eq!(status, 400);
    task.abort();
    let _ = task.await;
    upstream_task.abort();
    let _ = upstream_task.await;
    database.close().await.unwrap();
}

#[tokio::test]
async fn invalid_legacy_group_permissions_roll_back_the_key_import() {
    let (_dir, source, dest, url) = fixture().await;
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql(
        r#"
        DROP TABLE key_group_members;
        CREATE TABLE key_groups (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', is_active INTEGER NOT NULL DEFAULT 1, created_at TEXT, updated_at TEXT);
        CREATE TABLE group_model_permissions (id TEXT PRIMARY KEY NOT NULL, group_id TEXT NOT NULL, model_pattern TEXT NOT NULL, provider TEXT, access_type TEXT NOT NULL DEFAULT 'allow', created_at TEXT);
        CREATE TABLE key_group_members (key_id TEXT NOT NULL, group_id TEXT NOT NULL, created_at TEXT, PRIMARY KEY (key_id, group_id));
        INSERT INTO key_groups (id, name) VALUES ('g-alpha','Alpha');
        INSERT INTO group_model_permissions (id, group_id, model_pattern, access_type) VALUES ('p1','g-alpha','*','maybe');
        INSERT INTO key_group_members (key_id, group_id) VALUES ('first','g-alpha');
        "#,
    )
    .execute(&mut input)
    .await
    .unwrap();
    input.close().await.unwrap();
    assert_eq!(
        legacy_keys::import(&source, &dest).await.err(),
        Some("invalid legacy key groups; no keys imported")
    );
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    assert!(db.client_keys().await.unwrap().is_empty());
    assert!(db.key_groups().await.unwrap().is_none());
    db.close().await.unwrap();
}

#[tokio::test]
async fn key_tags_and_creation_times_import_with_the_keys() {
    let (_dir, source, dest, url) = fixture().await;
    let mut input = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql(
        r#"
        UPDATE api_keys SET created_at='2025-03-04T05:06:07.890Z' WHERE id='first';
        INSERT INTO key_value VALUES ('api_key_tags','first','[" prod ","Prod","ci",""]'), ('api_key_tags','second','not json');
        "#,
    )
    .execute(&mut input)
    .await
    .unwrap();
    input.close().await.unwrap();
    legacy_keys::import(&source, &dest).await.unwrap();
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    let keys = db.client_keys().await.unwrap();
    let limits = |id: &str| {
        let key = keys.iter().find(|key| key.id == id).unwrap();
        serde_json::from_str::<serde_json::Value>(&key.limits_json).unwrap()
    };
    // Tags normalize like the legacy snapshot; created_at imports verbatim.
    assert_eq!(limits("first")["tags"], serde_json::json!(["prod", "ci"]));
    assert_eq!(limits("first")["created_at"], "2025-03-04T05:06:07.890Z");
    // A stored list that does not parse reads as no tags, as the legacy
    // getApiKeyTags does.
    assert!(limits("second").get("tags").is_none());
    assert!(limits("second").get("created_at").is_none());
    db.close().await.unwrap();
}
