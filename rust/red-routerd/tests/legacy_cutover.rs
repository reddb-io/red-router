use red_routerd::{
    legacy_cutover, legacy_tenant_users,
    storage::{Backend, Database},
};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use tempfile::{tempdir, TempDir};
use url::Url;

const STORAGE_KEY: &str = "0123456789abcdef0123456789abcdef";

// A legacy profile whose owner is no longer an enabled admin of the tenant
// is imported without an owner and reported as a warning, not refused.
#[tokio::test]
async fn a_profile_owner_that_is_no_longer_an_admin_is_dropped_with_a_warning() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let destination = directory.path().join("rust.sqlite");
    let url = format!(
        "{}?mode=rwc",
        Url::from_file_path(&destination)
            .unwrap()
            .as_str()
            .replacen("file:", "sqlite:", 1)
    );
    drop(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(r#"
        CREATE TABLE tenant_users (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, email TEXT NOT NULL UNIQUE, display_name TEXT, role TEXT NOT NULL, password_hash TEXT, disabled INTEGER NOT NULL DEFAULT 0, last_login_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, session_version INTEGER NOT NULL DEFAULT 0);
        INSERT INTO tenant_users VALUES ('former-admin', 'red', 'bruno@red.example', NULL, 'admin', NULL, 1, NULL, '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z', 0);
        CREATE TABLE tenant_profiles (tenant_id TEXT PRIMARY KEY, owner_user_id TEXT, owner_email TEXT NOT NULL DEFAULT '', technical_email TEXT NOT NULL DEFAULT '', billing_email TEXT NOT NULL DEFAULT '', description TEXT NOT NULL DEFAULT '', metadata TEXT NOT NULL DEFAULT '{}', updated_at TEXT NOT NULL);
        INSERT INTO tenant_profiles VALUES ('red', 'former-admin', '', '', '', 'Main', '{}', '2026-01-02T03:04:05.678Z');
    "#).execute(&mut db).await.unwrap();
    db.close().await.unwrap();
    let report = legacy_tenant_users::import(&source, &destination)
        .await
        .unwrap();
    assert_eq!((report.users, report.profiles), (1, 1));
    assert_eq!(report.warnings.len(), 1);
    assert!(report.warnings[0].starts_with("tenant red:"));
    let mut saved =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
            .await
            .unwrap();
    let profile = sqlx::query(
        "SELECT owner_user_id, description FROM redrouter_tenant_profiles WHERE tenant_id = 'red'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(profile.get::<Option<String>, _>("owner_user_id"), None);
    assert_eq!(profile.get::<String, _>("description"), "Main");
    saved.close().await.unwrap();
}

async fn model_fixture(model: &str) -> (TempDir, std::path::PathBuf, std::path::PathBuf, String) {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let destination = directory.path().join("rust.sqlite");
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(r#"
        CREATE TABLE api_keys (
          id TEXT PRIMARY KEY, name TEXT, key TEXT, machine_id TEXT, created_at TEXT,
          allowed_models TEXT, model_access_mode TEXT, blocked_models TEXT,
          allowed_combos TEXT, no_log INTEGER, allowed_connections TEXT, auto_resolve INTEGER,
          is_active INTEGER, access_schedule TEXT, max_requests_per_day INTEGER,
          max_requests_per_minute INTEGER, throttle_delay_ms INTEGER, max_sessions INTEGER,
          revoked_at TEXT, expires_at TEXT, last_used_at TEXT, key_prefix TEXT, ip_allowlist TEXT, scopes TEXT,
          rate_limits TEXT, is_banned INTEGER, key_hash TEXT, proxy_id TEXT, allowed_endpoints TEXT,
          allowed_quotas TEXT, stream_default_mode TEXT, cache_default_mode TEXT,
          disable_non_public_models INTEGER, allow_usage_command INTEGER,
          usage_limit_enabled INTEGER, daily_usage_limit_usd REAL, weekly_usage_limit_usd REAL,
          chaos_mode_enabled INTEGER, compression_enabled INTEGER,
          allow_auto_combos INTEGER, catalog_scope TEXT, tenant_id TEXT
        );
        CREATE TABLE key_value (namespace TEXT, key TEXT, value TEXT, PRIMARY KEY(namespace,key));
        INSERT INTO key_value VALUES ('pricing','snapshot','new-price');
        CREATE TABLE api_key_token_limits (id TEXT, api_key_id TEXT, scope_type TEXT, scope_value TEXT, token_limit INTEGER, reset_interval TEXT, reset_time TEXT, enabled INTEGER, created_at TEXT, updated_at TEXT);
        CREATE TABLE domain_budgets (id TEXT);
        CREATE TABLE budget_assignments (id TEXT);
        CREATE TABLE key_group_members (id TEXT);
        CREATE TABLE api_key_context_sources (id TEXT);
        CREATE TABLE model_combo_mappings (id TEXT);
        CREATE TABLE provider_nodes (id TEXT PRIMARY KEY,type TEXT,name TEXT,prefix TEXT,base_url TEXT);
        INSERT INTO provider_nodes VALUES ('openai-compatible-chat-12345678-1234-1234-1234-123456789abc','openai-compatible','Gateway','cutover-gateway','https://gateway.example/v1');
        CREATE TABLE provider_connections (id TEXT PRIMARY KEY);
        CREATE TABLE usage_history (id INTEGER PRIMARY KEY);
        CREATE TABLE request_cost_ledger (id INTEGER PRIMARY KEY);
    "#).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO key_value VALUES ('customModels','openai-compatible-chat-12345678-1234-1234-1234-123456789abc',?)").bind(model).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO key_value VALUES ('modelAliases','router-model',?)")
        .bind(r#""openrouter/vendor/model""#)
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    let file = Url::from_file_path(&destination).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    Database::connect(Backend::Sqlite, &url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    (directory, source, destination, url)
}

#[tokio::test]
async fn cutover_imports_models_after_their_provider_definitions() {
    let (dir, source, destination, url) =
        model_fixture(r#"[{"id":"custom-model","source":"manual","inputTokenLimit":16000}]"#).await;
    let mut source_db =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
            .await
            .unwrap();
    let original_inventory =
        r#"[{"id":"private-model","supportsVision":true,"futureMetadata":{"keep":"exactly"}}]"#;
    sqlx::query("INSERT INTO key_value VALUES ('syncedAvailableModels',?,?)")
        .bind("openrouter:account-123")
        .bind(original_inventory)
        .execute(&mut source_db)
        .await
        .unwrap();
    // Legacy webhooks: a signed custom one and a Telegram one whose bot token
    // sits in plaintext metadata (legacy passthrough without a storage key).
    sqlx::raw_sql(r#"
        CREATE TABLE webhooks (
          id TEXT PRIMARY KEY, url TEXT NOT NULL, events TEXT NOT NULL DEFAULT '["*"]',
          secret TEXT, enabled INTEGER DEFAULT 1, description TEXT DEFAULT '',
          created_at TEXT DEFAULT (datetime('now')), last_triggered_at TEXT,
          last_status INTEGER, failure_count INTEGER DEFAULT 0,
          kind TEXT NOT NULL DEFAULT 'custom', metadata_encrypted BLOB);
        INSERT INTO webhooks (id, url, events, secret, enabled, description, created_at, last_triggered_at, last_status, failure_count)
          VALUES ('hook-custom', 'https://hooks.example.com/red', '["request.failed","quota.low"]', 'whsec_legacy-plain-secret', 1, 'Ops', '2026-01-02 03:04:05', '2026-01-03 00:00:00', 500, 2);
        INSERT INTO webhooks (id, url, events, enabled, kind, metadata_encrypted)
          VALUES ('hook-telegram', '-100123', '["*"]', 0, 'telegram', '{"botToken":"123456:legacy-bot-token-value-abcdefghijklmnop"}');
        CREATE TABLE log_export_destinations (
          id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0,
          config TEXT NOT NULL DEFAULT '{}', batch_size INTEGER NOT NULL DEFAULT 500,
          include_bodies INTEGER NOT NULL DEFAULT 0, max_body_bytes INTEGER NOT NULL DEFAULT 262144,
          max_rows_per_run INTEGER NOT NULL DEFAULT 10000, cursor_row_id INTEGER NOT NULL DEFAULT 0,
          exported_total INTEGER NOT NULL DEFAULT 0, last_run_at TEXT, last_status TEXT, last_error TEXT,
          created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        INSERT INTO log_export_destinations (id, name, type, enabled, config, cursor_row_id, exported_total, last_run_at, last_status, created_at, updated_at)
          VALUES ('collector', 'Collector', 'otlp', 1, '{"endpoint":"https://otel.example.com","headers":"Authorization: Bearer legacy-otlp-token","serviceName":"legacy","stale":1}', 4200, 4200, '2026-01-03T00:00:00.000Z', 'success', '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z');
        INSERT INTO key_value VALUES ('settings', 'transparentModels', 'false');
        INSERT INTO key_value VALUES ('settings', 'providerPriority', '["beta-api"," alpha-api ","BETA-API"]');
        INSERT INTO key_value VALUES ('settings', 'delegateRoutingToTenants', 'true');
        CREATE TABLE routing_profiles (id TEXT PRIMARY KEY, name TEXT NOT NULL, transparent INTEGER, priority TEXT, updated_at TEXT NOT NULL);
        INSERT INTO routing_profiles VALUES ('night', ' Night ', 0, '["alpha-api"]', '2026-01-02T03:04:05.678Z');
        CREATE TABLE routing_profile_bindings (scope TEXT PRIMARY KEY, tenant_id TEXT, profile_id TEXT NOT NULL, transparent_override INTEGER, priority_override TEXT);
        INSERT INTO routing_profile_bindings VALUES ('instance', NULL, 'night', 1, NULL);
        CREATE TABLE tenant_routing_policy (tenant_id TEXT PRIMARY KEY, owner_transparent INTEGER, owner_priority TEXT, tenant_transparent INTEGER, tenant_priority TEXT, updated_at TEXT NOT NULL);
        INSERT INTO tenant_routing_policy VALUES ('red', NULL, '["alpha-api"]', 0, NULL, '2026-01-02T03:04:05.678Z');
        CREATE TABLE tenant_users (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, email TEXT NOT NULL UNIQUE, display_name TEXT, role TEXT NOT NULL, password_hash TEXT, disabled INTEGER NOT NULL DEFAULT 0, last_login_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, session_version INTEGER NOT NULL DEFAULT 0);
        INSERT INTO tenant_users VALUES ('invited-user', 'red', 'bruno@red.example', NULL, 'user', NULL, 0, NULL, '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z', 0);
        CREATE TABLE skills (id TEXT PRIMARY KEY, api_key_id TEXT NOT NULL, name TEXT NOT NULL, version TEXT NOT NULL DEFAULT '1.0.0', description TEXT, schema TEXT NOT NULL, handler TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL DEFAULT (datetime('now')), updated_at TEXT NOT NULL DEFAULT (datetime('now')), mode TEXT NOT NULL DEFAULT 'auto', source_provider TEXT, tags TEXT, install_count INTEGER NOT NULL DEFAULT 0);
        INSERT INTO skills VALUES ('skill-1', 'key-a', 'lint', '1.2.0', 'Lints code', '{"input":{"path":"string"},"output":{}}', 'lint-handler', 1, '2026-01-02T03:04:05.678Z', '2026-01-02 03:04:05', 'on', NULL, '["dev",3]', 0);
        INSERT INTO skills VALUES ('skill-2', 'system', 'docs', '1.0.0', NULL, '{"input":{"content":"string"},"output":{"result":"string"}}', '// SKILL.md', 1, '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z', 'weird', 'github', NULL, 4);
        INSERT INTO skills VALUES ('skill-3', 'key-a', 'read', '1.0.0', 'Reads a workspace file', '{"input":{"path":"string"}}', 'file_read', 1, '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z', 'on', NULL, NULL, 0);
        CREATE TABLE files (id TEXT PRIMARY KEY, bytes INTEGER NOT NULL, created_at INTEGER NOT NULL, filename TEXT NOT NULL, purpose TEXT NOT NULL, content BLOB, mime_type TEXT, api_key_id TEXT, deleted_at INTEGER, status TEXT DEFAULT 'validating', expires_at INTEGER);
        INSERT INTO files (id, bytes, created_at, filename, purpose, content, mime_type, api_key_id, expires_at) VALUES ('file-in', 3, 1767323045, 'in.jsonl', 'batch', X'7B7D0A', 'application/jsonl', NULL, 1769915045);
        INSERT INTO files (id, bytes, created_at, filename, purpose, content, mime_type, api_key_id) VALUES ('file-out', 2, 1767323100, 'batch_b1_output.jsonl', 'batch_output', X'7B7D', NULL, NULL);
        CREATE TABLE batches (id TEXT PRIMARY KEY, endpoint TEXT NOT NULL, completion_window TEXT NOT NULL, status TEXT NOT NULL, input_file_id TEXT NOT NULL, output_file_id TEXT, error_file_id TEXT, created_at INTEGER NOT NULL, in_progress_at INTEGER, expires_at INTEGER, finalizing_at INTEGER, completed_at INTEGER, failed_at INTEGER, expired_at INTEGER, cancelling_at INTEGER, cancelled_at INTEGER, request_counts_total INTEGER DEFAULT 0, request_counts_completed INTEGER DEFAULT 0, request_counts_failed INTEGER DEFAULT 0, metadata TEXT, api_key_id TEXT, errors TEXT, model TEXT, usage TEXT, output_expires_after_seconds INTEGER, output_expires_after_anchor TEXT);
        INSERT INTO batches (id, endpoint, completion_window, status, input_file_id, output_file_id, created_at, completed_at, request_counts_total, request_counts_completed, metadata, model) VALUES ('batch_b1', '/v1/chat/completions', '24h', 'completed', 'file-in', 'file-out', 1767323045, 1767323100, 1, 1, '{"team":"red"}', 'gpt-x');
        CREATE TABLE batch_item_checkpoints (batch_id TEXT NOT NULL, line_number INTEGER NOT NULL, custom_id TEXT, status TEXT NOT NULL, result_json TEXT, error_json TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY (batch_id, line_number));
        INSERT INTO batch_item_checkpoints VALUES ('batch_b1', 1, 'a', 'completed', '{"response":{"status_code":200}}', NULL, 1767323045, 1767323100);
        CREATE TABLE video_jobs (id TEXT PRIMARY KEY, owner_hash TEXT NOT NULL, idempotency_hash TEXT, request_hash TEXT NOT NULL, action TEXT NOT NULL CHECK (action IN ('generations', 'edits', 'extensions')), provider TEXT NOT NULL, model TEXT NOT NULL, connection_id TEXT NOT NULL, upstream_request_id TEXT, state TEXT NOT NULL CHECK (state IN ('reserved', 'submitted', 'uncertain', 'failed')), created_at TEXT NOT NULL, updated_at TEXT NOT NULL, UNIQUE (owner_hash, idempotency_hash));
        INSERT INTO video_jobs VALUES ('job-legacy-1', 'cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc', 'dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd', 'eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee', 'generations', 'xai', 'grok-imagine-video', 'conn-b', 'xai-req-legacy', 'submitted', '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:06.678Z');
        CREATE TABLE exclusive_connection_leases (id INTEGER PRIMARY KEY AUTOINCREMENT, lease_owner_hash TEXT NOT NULL, api_key_id TEXT NOT NULL, provider TEXT NOT NULL, connection_id TEXT NOT NULL, generation INTEGER NOT NULL, state TEXT NOT NULL, acquired_at TEXT NOT NULL, renewed_at TEXT NOT NULL, expires_at TEXT NOT NULL, ended_at TEXT, end_reason TEXT);
        INSERT INTO exclusive_connection_leases VALUES (1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'key-a', 'openai', 'conn-a', 1, 'RELEASED', '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z', '2026-01-02T03:06:05.678Z', '2026-01-02T03:05:00.000Z', 'OWNER_EXIT');
        INSERT INTO exclusive_connection_leases VALUES (2, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'key-a', 'openai', 'conn-a', 2, 'ACTIVE', '2026-01-02T03:06:00.000Z', '2026-01-02T03:06:00.000Z', '2026-01-02T03:08:00.000Z', NULL, NULL);
        CREATE TABLE memories (id TEXT PRIMARY KEY, api_key_id TEXT NOT NULL, session_id TEXT, type TEXT NOT NULL CHECK(type IN ('factual', 'episodic', 'procedural', 'semantic')), key TEXT, content TEXT NOT NULL, metadata TEXT, created_at TEXT NOT NULL DEFAULT (datetime('now')), updated_at TEXT NOT NULL DEFAULT (datetime('now')), expires_at TEXT, memory_id INTEGER, needs_reindex INTEGER NOT NULL DEFAULT 0, access_count INTEGER NOT NULL DEFAULT 0, last_accessed_at TEXT);
        INSERT INTO memories VALUES ('mem-1', 'key-a', 's1', 'factual', 'preference:tea', 'green tea', '{"category":"preference"}', '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z', NULL, 1, 0, 2, '2026-01-03T00:00:00.000Z');
        INSERT INTO memories VALUES ('mem-2', 'key-a', '', 'episodic', 'decision:rust', 'Rust', 'not json', '2026-01-02 03:04:05', '2026-01-02 03:04:05', '2027-01-01T00:00:00.000Z', 2, 1, 0, NULL);
        CREATE TABLE tenant_invites (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, user_id TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE, expires_at TEXT NOT NULL, accepted_at TEXT, created_by TEXT NOT NULL, created_at TEXT NOT NULL);
        INSERT INTO tenant_invites VALUES ('invite-1', 'red', 'invited-user', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '2099-01-01T00:00:00.000Z', NULL, 'owner', '2026-01-02T03:04:05.678Z');
        CREATE TABLE quota_groups (id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now')));
        INSERT INTO quota_groups (id, name, created_at) VALUES ('group-demo', 'GroupDemo', '2026-01-01 00:00:00'), ('group-team', 'Team', '2026-01-02 00:00:00');
        CREATE TABLE quota_pools (id TEXT PRIMARY KEY, connection_id TEXT NOT NULL, name TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, group_id TEXT);
        INSERT INTO quota_pools VALUES ('pool-1', 'conn-b', 'Shared', '2026-01-02 03:04:05', 'group-team');
        CREATE TABLE quota_pool_connections (pool_id TEXT NOT NULL, connection_id TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now')), PRIMARY KEY (pool_id, connection_id));
        INSERT INTO quota_pool_connections VALUES ('pool-1', 'conn-b', '2026-01-02 03:04:05'), ('pool-1', 'conn-a', '2026-01-02 03:04:06');
        CREATE TABLE quota_allocations (pool_id TEXT NOT NULL, api_key_id TEXT NOT NULL, weight REAL NOT NULL, cap_value REAL, cap_unit TEXT, policy TEXT NOT NULL DEFAULT 'hard', PRIMARY KEY (pool_id, api_key_id));
        INSERT INTO quota_allocations VALUES ('pool-1', 'key-a', 60, NULL, NULL, 'soft'), ('pool-1', 'key-b', 40, 1000, 'tokens', 'hard'), ('pool-gone', 'key-c', 10, NULL, NULL, 'hard');
        CREATE TABLE provider_plans (connection_id TEXT PRIMARY KEY, provider TEXT NOT NULL, dimensions_json TEXT NOT NULL, source TEXT NOT NULL DEFAULT 'manual', updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
        INSERT INTO provider_plans VALUES ('conn-b', 'kimi', '[{"unit":"requests","window":"hourly","limit":900}]', 'manual', '2026-01-02 03:04:05');
        CREATE TABLE quota_allocation_model_caps (pool_id TEXT NOT NULL, api_key_id TEXT NOT NULL, model TEXT NOT NULL, cap_value REAL NOT NULL CHECK (cap_value > 0), cap_unit TEXT NOT NULL, PRIMARY KEY (pool_id, api_key_id, model));
        CREATE TABLE quota_schedules (id TEXT PRIMARY KEY, pool_id TEXT NOT NULL, label TEXT, days TEXT NOT NULL, start_minute INTEGER NOT NULL, end_minute INTEGER NOT NULL, timezone TEXT, mode TEXT NOT NULL DEFAULT 'allow', reserves TEXT, budget_value REAL, budget_unit TEXT, budget_window TEXT NOT NULL DEFAULT 'daily', priority INTEGER NOT NULL DEFAULT 0, enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
        INSERT INTO quota_schedules (id, pool_id, label, days, start_minute, end_minute, timezone, mode, reserves, budget_value, budget_unit, budget_window, priority, enabled) VALUES ('sched-a', 'pool-1', 'Office', '5,1,9,1', 540, 1080, 'America/Sao_Paulo', 'allow', '[{"window":"weekly","percent":30},{"window":"bogus","percent":5}]', 100, 'requests', 'daily', 2, 1), ('sched-gone', 'pool-gone', NULL, '1', 0, 60, NULL, 'block', NULL, NULL, NULL, 'daily', 0, 1);
        INSERT INTO quota_allocation_model_caps VALUES ('pool-1', 'key-a', 'kimi-k2', 50, 'requests'), ('pool-gone', 'key-c', 'kimi-k2', 5, 'tokens');
        CREATE TABLE tenant_profiles (tenant_id TEXT PRIMARY KEY, owner_user_id TEXT, owner_email TEXT NOT NULL DEFAULT '', technical_email TEXT NOT NULL DEFAULT '', billing_email TEXT NOT NULL DEFAULT '', description TEXT NOT NULL DEFAULT '', metadata TEXT NOT NULL DEFAULT '{}', updated_at TEXT NOT NULL);
        INSERT INTO tenant_profiles VALUES ('red', 'signed-user', ' ops@red.example ', '', '', ' Main tenant ', '{" region ":"eu"}', '2026-01-02T03:04:05.678Z');
        CREATE TABLE cli_access_tokens (id TEXT PRIMARY KEY, token_hash TEXT NOT NULL UNIQUE, token_prefix TEXT NOT NULL, name TEXT NOT NULL, scope TEXT NOT NULL DEFAULT 'read', created_at TEXT NOT NULL DEFAULT (datetime('now')), last_used_at TEXT, expires_at TEXT, revoked_at TEXT);
        INSERT INTO cli_access_tokens VALUES ('tok_1', 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 'oma_live_abcdef', 'remote-cli', 'admin', '2026-01-02T03:04:05.678Z', NULL, NULL, NULL);
    "#).execute(&mut source_db).await.unwrap();
    sqlx::query("INSERT INTO tenant_users VALUES ('signed-user', 'red', 'Ana@Red.Example', ' Ana ', 'admin', ?, 0, '2026-01-03T00:00:00.000Z', '2026-01-02T03:04:05.678Z', '2026-01-02T03:04:05.678Z', 3)")
        .bind(bcrypt::hash("correct horse battery staple", 4).unwrap())
        .execute(&mut source_db)
        .await
        .unwrap();
    source_db.close().await.unwrap();
    let before = tokio::fs::read(&source).await.unwrap();
    let backup = dir.path().join("rollback.sqlite");
    let report = legacy_cutover::migrate(&source, &destination, &backup, STORAGE_KEY)
        .await
        .unwrap();
    assert_eq!(report.version, 5);
    assert_eq!(report.webhooks.imported, 2);
    assert_eq!(report.webhooks.signed, 1);
    assert_eq!(report.webhooks.with_metadata, 1);
    assert_eq!(report.webhooks.disabled, 1);
    assert_eq!(report.log_exports.imported, 1);
    assert_eq!(report.log_exports.disabled, 0);
    assert_eq!(
        (
            report.quota_pools.groups,
            report.quota_pools.pools,
            report.quota_pools.allocations,
            report.quota_pools.skipped_allocations,
            report.quota_pools.plans
        ),
        (2, 1, 2, 1, 1)
    );
    assert_eq!(
        (
            report.quota_pools.model_caps,
            report.quota_pools.skipped_model_caps
        ),
        (1, 1)
    );
    assert_eq!(
        (
            report.quota_pools.schedules,
            report.quota_pools.skipped_schedules
        ),
        (1, 1)
    );
    assert_eq!(report.routing.profiles, 1);
    assert_eq!(
        (
            report.batches.files,
            report.batches.batches,
            report.batches.checkpoints
        ),
        (2, 1, 1)
    );
    assert_eq!(report.video_jobs.imported, 1);
    assert_eq!(
        (report.session_leases.imported, report.session_leases.active),
        (2, 1)
    );
    assert_eq!(
        (
            report.tenant_users.users,
            report.tenant_users.with_password,
            report.tenant_users.invites,
            report.tenant_users.profiles
        ),
        (2, 1, 1, 1)
    );
    assert_eq!(report.skills.skills, 3);
    assert_eq!(report.routing.bindings, 1);
    assert_eq!(report.memories.memories, 2);
    assert_eq!(
        (report.cli_tokens.imported, report.cli_tokens.revoked),
        (1, 0)
    );
    assert_eq!(report.routing.tenant_policies, 1);
    assert!(!report.settings.runtime_settings_imported);
    assert_eq!(report.provider_nodes.imported, 1);
    assert_eq!(report.custom_models.imported, 1);
    assert_eq!(report.model_aliases.imported, 1);
    assert_eq!(report.synced_models.staged, 1);
    assert_eq!(report.synced_models.already_present, 0);
    assert_eq!(report.synced_models.visibility_staged, 1);
    assert!(report.activation_required);
    assert!(report.follow_up.iter().any(|item| item.contains("aliases")));
    assert!(report
        .follow_up
        .iter()
        .any(|item| item.contains("synced model")));
    let db = Database::connect(Backend::Sqlite, &url).await.unwrap();
    let models = db.provider_models().await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].provider, "cutover-gateway");
    assert_eq!(
        models[0].metadata.limit.as_ref().unwrap().input,
        Some(16000)
    );
    let aliases = db.model_aliases().await.unwrap();
    assert_eq!(aliases.len(), 1);
    assert_eq!(aliases[0].provider, "openrouter");
    assert_eq!(aliases[0].model, "vendor/model");
    db.close().await.unwrap();
    let mut saved =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
            .await
            .unwrap();
    let staged: String = sqlx::query_scalar(
        "SELECT value FROM redrouter_legacy_synced_model_records WHERE legacy_key=?",
    )
    .bind("openrouter:account-123")
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(staged, original_inventory);
    let memories: Vec<String> = sqlx::query_scalar(
        "SELECT id || '|' || created_at || '|' || COALESCE(metadata, '-') || '|' || access_count || '|' || COALESCE(expires_at, '-') FROM redrouter_memories ORDER BY seq",
    )
    .fetch_all(&mut saved)
    .await
    .unwrap();
    assert_eq!(
        memories,
        [
            "mem-1|2026-01-02T03:04:05.678Z|{\"category\":\"preference\"}|2|-",
            "mem-2|2026-01-02 03:04:05|-|0|2027-01-01T00:00:00.000Z",
        ]
    );
    let indexed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM redrouter_memory_fts WHERE redrouter_memory_fts MATCH '\"tea\"'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(indexed, 1);
    let members: Vec<String> = sqlx::query_scalar(
        "SELECT connection_id FROM redrouter_quota_pool_connections WHERE pool_id = 'pool-1' ORDER BY position",
    )
    .fetch_all(&mut saved)
    .await
    .unwrap();
    assert_eq!(members, ["conn-b", "conn-a"]);
    let skills: Vec<String> = sqlx::query_scalar(
        "SELECT id || '|' || api_key_id || '|' || mode || '|' || COALESCE(source_provider, '-') || '|' || tags || '|' || install_count || '|' || updated_at FROM redrouter_skills ORDER BY seq",
    )
    .fetch_all(&mut saved)
    .await
    .unwrap();
    assert_eq!(
        skills,
        [
            "skill-1|key-a|on|-|[\"dev\"]|0|2026-01-02T03:04:05.000Z",
            "skill-2|system|on|local|[]|4|2026-01-02T03:04:05.678Z",
            "skill-3|key-a|on|-|[]|0|2026-01-02T03:04:05.678Z",
        ]
    );
    // Lease history keeps its ids and generations, so the owner's next
    // lease continues the count.
    let leases: Vec<(i64, i64, String, String)> = sqlx::query_as(
        "SELECT id, generation, state, connection_id FROM redrouter_session_leases ORDER BY id",
    )
    .fetch_all(&mut saved)
    .await
    .unwrap();
    assert_eq!(
        leases,
        vec![
            (1, 1, "RELEASED".to_owned(), "conn-a".to_owned()),
            (2, 2, "ACTIVE".to_owned(), "conn-a".to_owned()),
        ]
    );
    let job: (String, String, Option<String>, String, String) = sqlx::query_as(
        "SELECT owner_hash, connection_id, upstream_request_id, state, created_at FROM redrouter_video_jobs WHERE id = 'job-legacy-1'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(
        job,
        (
            "c".repeat(64),
            "conn-b".to_owned(),
            Some("xai-req-legacy".to_owned()),
            "submitted".to_owned(),
            "2026-01-02T03:04:05.678Z".to_owned()
        )
    );
    let schedule = sqlx::query(
        "SELECT days, reserves, budget_value, timezone FROM redrouter_quota_schedules WHERE id = 'sched-a'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(schedule.get::<String, _>("days"), "1,5");
    assert_eq!(
        schedule.get::<String, _>("reserves"),
        r#"[{"percent":30.0,"window":"weekly"}]"#
    );
    assert_eq!(schedule.get::<f64, _>("budget_value"), 100.0);
    let allocations = sqlx::query(
        "SELECT api_key_id, weight, cap_value, cap_unit, policy FROM redrouter_quota_allocations WHERE pool_id = 'pool-1' ORDER BY api_key_id",
    )
    .fetch_all(&mut saved)
    .await
    .unwrap();
    assert_eq!(allocations.len(), 2);
    assert_eq!(allocations[0].get::<String, _>("policy"), "soft");
    assert_eq!(allocations[1].get::<f64, _>("cap_value"), 1000.0);
    assert_eq!(allocations[1].get::<String, _>("cap_unit"), "tokens");
    let plan: String = sqlx::query_scalar(
        "SELECT dimensions_json FROM redrouter_quota_plans WHERE connection_id = 'conn-b'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(
        plan,
        r#"[{"unit":"requests","window":"hourly","limit":900.0}]"#
    );
    let hooks = sqlx::query(
        "SELECT id, url, events_json, secret_ciphertext, enabled, created_at_unix_ms, last_triggered_at_unix_ms, failure_count FROM redrouter_webhooks ORDER BY id",
    )
    .fetch_all(&mut saved)
    .await
    .unwrap();
    assert_eq!(hooks.len(), 2);
    let custom = &hooks[0];
    assert_eq!(custom.get::<String, _>("id"), "hook-custom");
    assert_eq!(
        custom.get::<String, _>("url"),
        "https://hooks.example.com/red"
    );
    assert_eq!(
        custom.get::<String, _>("events_json"),
        r#"["request.failed","quota.low"]"#
    );
    // The plaintext legacy secret is re-encrypted.
    let secret = custom.get::<String, _>("secret_ciphertext");
    assert!(!secret.is_empty() && !secret.contains("legacy-plain-secret"));
    assert_eq!(custom.get::<i64, _>("enabled"), 1);
    assert_eq!(
        custom.get::<i64, _>("created_at_unix_ms"),
        1_767_323_045_000
    );
    assert_eq!(
        custom.get::<Option<i64>, _>("last_triggered_at_unix_ms"),
        Some(1_767_398_400_000)
    );
    assert_eq!(custom.get::<i64, _>("failure_count"), 2);
    let telegram = &hooks[1];
    assert_eq!(telegram.get::<String, _>("id"), "hook-telegram");
    assert_eq!(telegram.get::<String, _>("url"), "-100123");
    assert_eq!(telegram.get::<String, _>("secret_ciphertext"), "");
    assert_eq!(telegram.get::<i64, _>("enabled"), 0);
    let metadata: String = sqlx::query_scalar(
        "SELECT metadata_ciphertext FROM redrouter_webhook_metadata WHERE webhook_id='hook-telegram'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert!(!metadata.contains("legacy-bot-token"));
    // The routing settings land on the native global setting, normalized.
    let routing: String = sqlx::query_scalar(
        "SELECT value_json FROM redrouter_control_global_settings WHERE setting_key = 'routing_policy'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&routing).unwrap(),
        serde_json::json!({"transparent":false,"providerPriority":["beta-api","alpha-api"],"delegated":true})
    );
    // The legacy response cache is on unless the store turned it off.
    let response_cache: String = sqlx::query_scalar(
        "SELECT value_json FROM redrouter_control_global_settings WHERE setting_key = 'response_cache'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(response_cache, r#"{"enabled":true}"#);
    // Tenant users keep their bcrypt hash (verified, then replaced with
    // scrypt at the next sign-in), session version and normalized address.
    let ana = sqlx::query("SELECT email, display_name, role, password_hash, session_version, last_login_at FROM redrouter_tenant_users WHERE id = 'signed-user'")
        .fetch_one(&mut saved)
        .await
        .unwrap();
    assert_eq!(ana.get::<String, _>("email"), "ana@red.example");
    assert_eq!(
        ana.get::<Option<String>, _>("display_name").as_deref(),
        Some("Ana")
    );
    assert_eq!(ana.get::<String, _>("role"), "admin");
    assert!(ana.get::<String, _>("password_hash").starts_with("$2b$04$"));
    assert_eq!(ana.get::<i64, _>("session_version"), 3);
    assert_eq!(
        ana.get::<Option<String>, _>("last_login_at").as_deref(),
        Some("2026-01-03T00:00:00.000Z")
    );
    let invite: String =
        sqlx::query_scalar("SELECT user_id FROM redrouter_tenant_invites WHERE id = 'invite-1'")
            .fetch_one(&mut saved)
            .await
            .unwrap();
    assert_eq!(invite, "invited-user");
    // The profile is stored as the legacy schema parses it, owner kept.
    let profile = sqlx::query("SELECT owner_user_id, owner_email, description, metadata FROM redrouter_tenant_profiles WHERE tenant_id = 'red'")
        .fetch_one(&mut saved)
        .await
        .unwrap();
    assert_eq!(
        profile.get::<Option<String>, _>("owner_user_id").as_deref(),
        Some("signed-user")
    );
    assert_eq!(profile.get::<String, _>("owner_email"), "ops@red.example");
    assert_eq!(profile.get::<String, _>("description"), "Main tenant");
    assert_eq!(profile.get::<String, _>("metadata"), r#"{"region":"eu"}"#);
    let profile = sqlx::query("SELECT name, transparent, priority_json, updated_at_unix_ms FROM redrouter_routing_profiles WHERE id = 'night'")
        .fetch_one(&mut saved)
        .await
        .unwrap();
    assert_eq!(profile.get::<String, _>("name"), "Night");
    assert_eq!(profile.get::<Option<i64>, _>("transparent"), Some(0));
    assert_eq!(
        profile.get::<Option<String>, _>("priority_json").as_deref(),
        Some(r#"["alpha-api"]"#)
    );
    assert_eq!(
        profile.get::<i64, _>("updated_at_unix_ms"),
        1_767_323_045_678
    );
    let binding = sqlx::query("SELECT profile_id, transparent_override FROM redrouter_routing_profile_bindings WHERE scope = 'instance'")
        .fetch_one(&mut saved)
        .await
        .unwrap();
    assert_eq!(binding.get::<String, _>("profile_id"), "night");
    assert_eq!(
        binding.get::<Option<i64>, _>("transparent_override"),
        Some(1)
    );
    let pinned = sqlx::query("SELECT owner_priority_json, tenant_transparent FROM redrouter_tenant_routing_policy WHERE tenant_id = 'red'")
        .fetch_one(&mut saved)
        .await
        .unwrap();
    assert_eq!(
        pinned
            .get::<Option<String>, _>("owner_priority_json")
            .as_deref(),
        Some(r#"["alpha-api"]"#)
    );
    assert_eq!(pinned.get::<Option<i64>, _>("tenant_transparent"), Some(0));
    let exported = sqlx::query("SELECT config_json, secret_ciphertext, cursor_row_id, exported_total, last_run_at_unix_ms, last_status, created_at_unix_ms FROM redrouter_log_export_destinations WHERE id = 'collector'")
        .fetch_one(&mut saved)
        .await
        .unwrap();
    // Unknown keys are dropped and the secret headers re-encrypted.
    assert_eq!(
        exported.get::<String, _>("config_json"),
        r#"{"endpoint":"https://otel.example.com","serviceName":"legacy"}"#
    );
    let headers = exported.get::<String, _>("secret_ciphertext");
    assert!(!headers.is_empty() && !headers.contains("legacy-otlp-token"));
    // The legacy cursor pointed into call_logs: the request log starts over.
    assert_eq!(exported.get::<i64, _>("cursor_row_id"), 0);
    assert_eq!(exported.get::<i64, _>("exported_total"), 4200);
    assert_eq!(
        exported.get::<Option<i64>, _>("last_run_at_unix_ms"),
        Some(1_767_398_400_000)
    );
    assert_eq!(
        exported.get::<Option<String>, _>("last_status").as_deref(),
        Some("success")
    );
    assert_eq!(
        exported.get::<i64, _>("created_at_unix_ms"),
        1_767_323_045_678
    );
    saved.close().await.unwrap();
    assert_eq!(before, tokio::fs::read(&source).await.unwrap());
    assert!(backup.exists());
}

#[tokio::test]
async fn cutover_restores_prior_stages_when_alias_behavior_is_unsupported() {
    let (dir, source, destination, _) =
        model_fixture(r#"[{"id":"custom-model","source":"manual"}]"#).await;
    let mut source_db =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
            .await
            .unwrap();
    // A settings alias without a string destination has no Rust equivalent.
    sqlx::query("INSERT INTO key_value VALUES ('settings','modelAliases','{\"router-alias\":42}')")
        .execute(&mut source_db)
        .await
        .unwrap();
    source_db.close().await.unwrap();
    let before = tokio::fs::read(&destination).await.unwrap();
    let backup = dir.path().join("rollback.sqlite");
    let error = match legacy_cutover::migrate(&source, &destination, &backup, STORAGE_KEY).await {
        Ok(_) => panic!("unsupported aliases must abort cutover"),
        Err(error) => error,
    };
    assert!(
        error.contains("migration failed during model aliases"),
        "{error}"
    );
    assert!(error.contains("destination restored"), "{error}");
    assert_eq!(before, tokio::fs::read(&destination).await.unwrap());
    assert_eq!(before, tokio::fs::read(&backup).await.unwrap());
}

#[tokio::test]
async fn cutover_restores_every_prior_stage_if_model_cannot_be_migrated() {
    let (dir, source, destination, _) =
        model_fixture(r#"[{"id":"custom-model","targetFormat":"claude"}]"#).await;
    let before = tokio::fs::read(&destination).await.unwrap();
    let backup = dir.path().join("rollback.sqlite");
    let error = match legacy_cutover::migrate(&source, &destination, &backup, STORAGE_KEY).await {
        Ok(_) => panic!("unsupported model setting must abort cutover"),
        Err(error) => error,
    };
    assert!(
        error.contains("migration failed during custom models"),
        "{error}"
    );
    assert!(error.contains("destination restored"), "{error}");
    assert_eq!(before, tokio::fs::read(&destination).await.unwrap());
    assert_eq!(before, tokio::fs::read(&backup).await.unwrap());
}

#[tokio::test]
async fn orchestrated_migration_restores_destination_when_a_later_slice_fails() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let destination = directory.path().join("rust.sqlite");
    let rollback = directory.path().join("rust.before-cutover.sqlite");

    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql("CREATE TABLE key_value(namespace TEXT NOT NULL,key TEXT NOT NULL,value TEXT NOT NULL,PRIMARY KEY(namespace,key)); INSERT INTO key_value VALUES('pricing','snapshot','new-price');")
        .execute(&mut legacy)
        .await
        .unwrap();
    legacy.close().await.unwrap();

    let mut rust = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&destination)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql("CREATE TABLE key_value(namespace TEXT NOT NULL,key TEXT NOT NULL,value TEXT NOT NULL,PRIMARY KEY(namespace,key)); INSERT INTO key_value VALUES('existing','sentinel','unchanged');")
        .execute(&mut rust)
        .await
        .unwrap();
    rust.close().await.unwrap();

    let error = match legacy_cutover::migrate(&source, &destination, &rollback, STORAGE_KEY).await {
        Ok(_) => panic!("incomplete legacy schema must fail"),
        Err(error) => error,
    };
    assert!(error.contains("migration failed during client keys"));
    assert!(error.contains("destination restored"));
    assert!(rollback.exists());

    let mut restored = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&destination)
            .read_only(true),
    )
    .await
    .unwrap();
    let sentinel: String = sqlx::query_scalar(
        "SELECT value FROM key_value WHERE namespace='existing' AND key='sentinel'",
    )
    .fetch_one(&mut restored)
    .await
    .unwrap();
    let imported: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM key_value WHERE namespace='pricing'")
            .fetch_one(&mut restored)
            .await
            .unwrap();
    assert_eq!(sentinel, "unchanged");
    assert_eq!(imported, 0);
}

/// The database a fresh legacy install creates (`fixtures/legacy_reference`,
/// generated from the legacy bootstrap and migrations) goes through the whole
/// offline cutover with no refusal, and the legacy file is left untouched.
#[tokio::test]
async fn a_fresh_legacy_install_cuts_over_without_refusals() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let destination = directory.path().join("rust.sqlite");
    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "fixtures/legacy_reference/legacy_reference.sql"
    ))
    .execute(&mut legacy)
    .await
    .unwrap();
    // Every store carries the seeded detailed-logging flag (legacy migration 014).
    let seeded: String = sqlx::query_scalar(
        "SELECT value FROM key_value WHERE namespace='settings' AND key='call_log_pipeline_enabled'",
    )
    .fetch_one(&mut legacy)
    .await
    .unwrap();
    assert_eq!(seeded, "0");
    let api_key_columns: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('api_keys')")
            .fetch_one(&mut legacy)
            .await
            .unwrap();
    assert_eq!(api_key_columns, 42);
    legacy.close().await.unwrap();
    let file = Url::from_file_path(&destination).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    Database::connect(Backend::Sqlite, &url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    let before = tokio::fs::read(&source).await.unwrap();
    let rollback = directory.path().join("rollback.sqlite");

    let report = legacy_cutover::migrate(&source, &destination, &rollback, STORAGE_KEY)
        .await
        .unwrap();

    assert!(report.activation_required);
    assert!(!report.settings.runtime_settings_imported);
    assert_eq!(report.keys.imported, 0);
    assert_eq!(report.providers.staged, 0);
    assert!(report.providers.keyless_disabled.is_empty());
    assert_eq!(before, tokio::fs::read(&source).await.unwrap());
    assert!(rollback.exists());
}

#[tokio::test]
async fn cutover_creates_only_evidenced_keyless_accounts_and_keeps_them_disabled() {
    let (dir, source, destination, _) =
        model_fixture(r#"[{"id":"custom-model","source":"manual","inputTokenLimit":16000}]"#).await;
    let mut legacy = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql(
        r#"INSERT INTO key_value VALUES ('settings','enabledNoAuthProviders','["unc","uncloseai"]');
        CREATE TABLE call_logs (id TEXT PRIMARY KEY, method TEXT, path TEXT, status INTEGER,
                               provider TEXT, api_key_id TEXT);
        INSERT INTO call_logs VALUES
          ('a','POST','/v1/audio/speech',200,'google-tts',NULL),
          ('b','POST','/v1/audio/speech',200,'gtts',NULL),
          ('c','POST','/v1/audio/speech',200,'edge-tts',NULL),
          ('d','POST','/v1/audio/speech',200,'local-device',NULL),
          ('e','POST','/v1/audio/speech',200,'coqui',NULL),
          ('f','POST','/v1/audio/speech',200,'gtts','deleted');"#,
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    legacy.close().await.unwrap();
    let before = tokio::fs::read(&source).await.unwrap();
    let report = legacy_cutover::migrate(
        &source,
        &destination,
        &dir.path().join("rollback.sqlite"),
        STORAGE_KEY,
    )
    .await
    .unwrap();
    assert_eq!(before, tokio::fs::read(&source).await.unwrap());
    assert!(report.activation_required);
    assert_eq!(report.providers.staged, 0);
    assert_eq!(report.providers.keyless_disabled.len(), 3);
    assert_eq!(report.providers.keyless_review.unassigned_speech_calls, 1);
    assert!(report.follow_up.iter().any(|item| item.contains("keyless accounts")));
    assert!(report.follow_up.iter().any(|item| item.contains("identifiable owner")));
    let mut db = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
        .await
        .unwrap();
    let rows = sqlx::query(
        "SELECT p.id,p.provider,p.upstream_url,p.credential_ciphertext,p.enabled,
                o.tenant_id,a.auth_scheme,t.protocol FROM redrouter_control_providers p
         JOIN redrouter_control_provider_ownership o ON o.provider_id=p.id
         JOIN redrouter_control_provider_auth a ON a.provider_id=p.id
         JOIN redrouter_control_provider_protocols t ON t.provider_id=p.id
         ORDER BY p.provider",
    )
    .fetch_all(&mut db)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3);
    let expected = [
        ("edge-tts", "openai-speech", "https://www.bing.com/tfettts"),
        (
            "gtts",
            "openai-speech",
            "https://translate.google.com/_/TranslateWebserverUi/data/batchexecute",
        ),
        ("uncloseai", "openai", "https://hermes.ai.unturf.com/v1/chat/completions"),
    ];
    for (row, (provider, protocol, url)) in rows.iter().zip(expected) {
        let id: String = row.get("id");
        assert!(report.providers.keyless_disabled.contains(&id));
        assert_eq!(row.get::<String, _>("provider"), provider);
        assert_eq!(row.get::<String, _>("protocol"), protocol);
        assert_eq!(row.get::<String, _>("upstream_url"), url);
        assert_eq!(row.get::<String, _>("auth_scheme"), "none");
        assert_eq!(row.get::<String, _>("tenant_id"), "red");
        assert_eq!(row.get::<i64, _>("enabled"), 0);
        assert!(row.get::<String, _>("credential_ciphertext").starts_with("rr:v1:"));
    }
    db.close().await.unwrap();
}

/// Legacy combos are staged losslessly in the archive for adoption once
/// their providers are adopted: a fresh legacy install plus one combo cuts
/// over, and the combo row is kept exactly.
#[tokio::test]
async fn legacy_combos_are_archived_for_adoption() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let destination = directory.path().join("rust.sqlite");
    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "fixtures/legacy_reference/legacy_reference.sql"
    ))
    .execute(&mut legacy)
    .await
    .unwrap();
    let data = r#"{"id":"combo-1","name":"my-combo","models":[{"provider":"openai","model":"gpt-5.6"}],"strategy":"priority","config":{}}"#;
    sqlx::query("INSERT INTO combos (id, name, data, sort_order, created_at, updated_at, context_cache_protection) VALUES ('combo-1', 'my-combo', ?, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0)")
        .bind(data)
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::query("INSERT INTO key_value VALUES ('mitmAlias', 'antigravity', '{\"a\":\"b\"}')")
        .execute(&mut legacy)
        .await
        .unwrap();
    legacy.close().await.unwrap();
    let file = Url::from_file_path(&destination).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    Database::connect(Backend::Sqlite, &url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();

    let report = legacy_cutover::migrate(
        &source,
        &destination,
        &directory.path().join("rollback.sqlite"),
        STORAGE_KEY,
    )
    .await
    .unwrap();

    assert!(report
        .usage_archive
        .tables
        .iter()
        .any(|table| table.source == "combos" && table.rows == Some(1)));
    assert!(report.follow_up.iter().any(|item| item.contains("combos")));
    let mut saved =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
            .await
            .unwrap();
    let archived: String =
        sqlx::query_scalar("SELECT data FROM redrouter_legacy_combos WHERE id = 'combo-1'")
            .fetch_one(&mut saved)
            .await
            .unwrap();
    assert_eq!(archived, data);
    let staged: String = sqlx::query_scalar(
        "SELECT value FROM redrouter_legacy_key_value_staged WHERE namespace = 'mitmAlias' AND key = 'antigravity'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(staged, r#"{"a":"b"}"#);
    saved.close().await.unwrap();
}

/// The table inventory over a fresh legacy install: its seeded rows pass; a
/// configured seed or an unknown table with rows does not.
#[tokio::test]
async fn the_table_inventory_accepts_seeds_and_refuses_configuration() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "fixtures/legacy_reference/legacy_reference.sql"
    ))
    .execute(&mut legacy)
    .await
    .unwrap();
    // The seeded rows of a fresh install are accepted.
    legacy.close().await.unwrap();
    assert_eq!(
        red_routerd::legacy_tables::refusal(&source).await.unwrap(),
        None
    );

    let mut legacy = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET enabled = 1 WHERE id = 'warmup'")
        .execute(&mut legacy)
        .await
        .unwrap();
    legacy.close().await.unwrap();
    let refusal = red_routerd::legacy_tables::refusal(&source)
        .await
        .unwrap()
        .unwrap();
    assert!(refusal.contains("background jobs (jobs)"), "{refusal}");

    let mut legacy = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE jobs SET enabled = 0 WHERE id = 'warmup'; CREATE TABLE future_feature (id TEXT); INSERT INTO future_feature VALUES ('x');")
        .execute(&mut legacy)
        .await
        .unwrap();
    legacy.close().await.unwrap();
    let refusal = red_routerd::legacy_tables::refusal(&source)
        .await
        .unwrap()
        .unwrap();
    assert!(
        refusal.contains("future_feature is not in the migration inventory"),
        "{refusal}"
    );
}

/// key_value namespaces follow the same inventory: process secrets pass, a
/// configured seed, a feature without an importer and an unknown namespace
/// refuse.
#[tokio::test]
async fn key_value_namespaces_have_explicit_cutover_decisions() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "fixtures/legacy_reference/legacy_reference.sql"
    ))
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query("INSERT INTO key_value VALUES ('secrets', 'jwtSecret', '\"generated\"')")
        .execute(&mut legacy)
        .await
        .unwrap();
    legacy.close().await.unwrap();
    assert_eq!(
        red_routerd::legacy_tables::refusal(&source).await.unwrap(),
        None
    );

    for (setup, expected) in [
        (
            "UPDATE key_value SET value = '30' WHERE namespace = 'databaseSettings' AND key = 'usageHistory'",
            "database settings (key_value namespace databaseSettings)",
        ),
        (
            "INSERT INTO key_value VALUES ('feature_flags', 'SOME_FLAG', 'true')",
            "feature flag overrides (key_value namespace feature_flags)",
        ),
        (
            "INSERT INTO key_value VALUES ('futureNamespace', 'k', 'v')",
            "key_value namespace futureNamespace is not in the migration inventory",
        ),
    ] {
        let copy = directory.path().join("copy.sqlite");
        std::fs::copy(&source, &copy).unwrap();
        let mut legacy =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&copy))
                .await
                .unwrap();
        sqlx::query(setup).execute(&mut legacy).await.unwrap();
        legacy.close().await.unwrap();
        let refusal = red_routerd::legacy_tables::refusal(&copy)
            .await
            .unwrap()
            .unwrap();
        assert!(refusal.contains(expected), "{setup}: {refusal}");
        std::fs::remove_file(&copy).unwrap();
    }
}

/// The legacy `compression` namespace is imported onto the native
/// `compression` setting at cutover (the seeded caveman settings and the
/// default combo included); what the native plan cannot honor (an unported
/// mode or stage) refuses the cutover.
#[tokio::test]
async fn legacy_compression_settings_import_onto_the_native_setting() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "fixtures/legacy_reference/legacy_reference.sql"
    ))
    .execute(&mut legacy)
    .await
    .unwrap();
    legacy.close().await.unwrap();

    for (setup, expected) in [
        (
            "UPDATE key_value SET value = '\"omniglyph\"' WHERE namespace = 'compression' AND key = 'defaultMode'",
            "compression mode omniglyph (defaultMode) is not ported",
        ),
        (
            "INSERT INTO key_value VALUES ('compression', 'liveZone', '{\"enabled\":true}')",
            "the live zone (liveZone) is not ported",
        ),
    ] {
        let copy = directory.path().join("copy.sqlite");
        std::fs::copy(&source, &copy).unwrap();
        let mut legacy =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&copy))
                .await
                .unwrap();
        sqlx::raw_sql(setup).execute(&mut legacy).await.unwrap();
        legacy.close().await.unwrap();
        let refusal = red_routerd::legacy_tables::refusal(&copy)
            .await
            .unwrap()
            .unwrap();
        assert!(refusal.contains("key_value namespace compression"), "{refusal}");
        assert!(refusal.contains(expected), "{setup}: {refusal}");
        std::fs::remove_file(&copy).unwrap();
    }

    // A stacked default on the seeded RTK + Caveman combo imports too.
    let copy = directory.path().join("copy.sqlite");
    std::fs::copy(&source, &copy).unwrap();
    let mut legacy = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&copy))
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE key_value SET value = 'true' WHERE namespace = 'compression' AND key = 'enabled'; UPDATE key_value SET value = '\"stacked\"' WHERE namespace = 'compression' AND key = 'defaultMode'")
        .execute(&mut legacy)
        .await
        .unwrap();
    legacy.close().await.unwrap();
    assert_eq!(
        red_routerd::legacy_tables::refusal(&copy).await.unwrap(),
        None
    );
    std::fs::remove_file(&copy).unwrap();

    // Enabled with the lossless default combo, a stacked default, the lite
    // and dedup limits and exclusions.
    let mut legacy = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    sqlx::raw_sql(
        r#"UPDATE key_value SET value = 'true' WHERE namespace = 'compression' AND key = 'enabled';
        UPDATE key_value SET value = '"stacked"' WHERE namespace = 'compression' AND key = 'defaultMode';
        INSERT INTO key_value VALUES ('compression', 'lite', '{"compressToolResults":true,"maxToolLength":3000}');
        INSERT INTO key_value VALUES ('compression', 'sessionDedup', '{"minBlockChars":100,"fuzzy":false}');
        INSERT INTO key_value VALUES ('compression', 'exclusions', '["Claude-*"]');
        UPDATE compression_combos SET description = 'Default lossless dedup and whitespace compression', pipeline = '[{"engine":"session-dedup"},{"engine":"lite"}]' WHERE id = 'default-caveman';"#,
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    legacy.close().await.unwrap();
    assert_eq!(
        red_routerd::legacy_tables::refusal(&source).await.unwrap(),
        None
    );
    let destination = directory.path().join("rust.sqlite");
    let file = Url::from_file_path(&destination).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    Database::connect(Backend::Sqlite, &url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    let rollback = directory.path().join("rollback.sqlite");
    legacy_cutover::migrate(&source, &destination, &rollback, STORAGE_KEY)
        .await
        .unwrap();
    let mut saved =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
            .await
            .unwrap();
    let compression: String = sqlx::query_scalar(
        "SELECT value_json FROM redrouter_control_global_settings WHERE setting_key = 'compression'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    let compression = serde_json::from_str::<serde_json::Value>(&compression).unwrap();
    assert_eq!(compression["enabled"], true);
    assert_eq!(compression["defaultMode"], "stacked");
    assert_eq!(compression["engines"], serde_json::Value::Null);
    assert_eq!(compression["defaultCombo"], "lossless");
    assert_eq!(
        compression["lite"],
        serde_json::json!({"compressToolResults": true, "maxToolLength": 3000})
    );
    assert_eq!(
        compression["sessionDedup"],
        serde_json::json!({"minBlockChars": 100})
    );
    assert_eq!(
        compression["caveman"],
        serde_json::json!({
            "enabled": true, "compressRoles": ["user"], "skipRules": [],
            "minMessageLength": 50, "preservePatterns": [], "intensity": "lite"
        })
    );
    assert_eq!(compression["exclusions"], serde_json::json!(["claude-*"]));
    saved.close().await.unwrap();
}

/// Legacy A2A task history (`a2a_tasks`, `a2a_task_events`) and the
/// `a2aEnabled` switch import onto the native task store and setting; events
/// of a purged task are dropped and counted. The Conductor bridge cursor
/// imports onto the native bridge state.
#[tokio::test]
async fn legacy_a2a_tasks_import_with_their_events() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy.sqlite");
    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "fixtures/legacy_reference/legacy_reference.sql"
    ))
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::raw_sql(
        r#"PRAGMA foreign_keys = OFF;
        INSERT INTO key_value VALUES ('settings', 'a2aEnabled', 'true');
        INSERT INTO key_value VALUES ('conductor', 'last_event_id', '"evt-42"');
        INSERT INTO cloud_agent_credentials (provider_id, api_key_encrypted, base_url, updated_at) VALUES ('jules', 'jules-plain-key', NULL, '2026-01-01 00:00:00');
        CREATE TABLE cloud_agent_tasks (id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, external_id TEXT, status TEXT NOT NULL DEFAULT 'queued', prompt TEXT NOT NULL, source TEXT NOT NULL, options TEXT DEFAULT '{}', result TEXT, activities TEXT DEFAULT '[]', error TEXT, created_at TEXT NOT NULL DEFAULT (datetime('now')), updated_at TEXT NOT NULL DEFAULT (datetime('now')), completed_at TEXT);
        INSERT INTO cloud_agent_tasks (id, provider_id, external_id, status, prompt, source, created_at, updated_at) VALUES ('task_1_abc', 'jules', 's-1', 'running', 'fix it', '{"repoName":"r","repoUrl":"https://github.com/a/r"}', '2026-01-01T00:00:00.000Z', '2026-01-01 00:00:05');
        INSERT INTO plugins (id, name, version, status, enabled, manifest, config, hooks, plugin_dir, installed_at, updated_at) VALUES ('p-1', 'audit-log', '1.2.0', 'inactive', 0, '{"name":"audit-log","version":"1.2.0","license":"MIT","main":"index.js","source":"local","tags":[],"requires":{"permissions":[]},"hooks":{"onRequest":true,"onResponse":false,"onError":false,"onInstall":false,"onActivate":false,"onDeactivate":false,"onUninstall":false,"onStreamComplete":false},"skills":[],"enabledByDefault":false,"configSchema":{}}', '{"level":"debug"}', '["onRequest"]', '/srv/plugins/audit-log', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
        INSERT INTO key_value VALUES ('settings', 'customAgents', '[{"id":"mine","name":"Mine","binary":"mine","versionCommand":"mine --version","providerAlias":"mine","spawnArgs":[],"protocol":"stdio"}]');
        INSERT INTO a2a_tasks (id, state, skill_id, input_json, output_json, api_key_id, created_at, updated_at, completed_at, expires_at)
          VALUES ('task-done', 'completed', 'smart-routing', '{"skill":"smart-routing","messages":[{"role":"user","content":"hi"}]}', '[{"type":"text","content":"hello"}]', 'abc123', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:02.000Z', '2026-01-01T00:00:02.000Z', '2026-01-01T00:05:00.000Z');
        INSERT INTO a2a_tasks (id, state, skill_id, input_json, created_at, updated_at)
          VALUES ('task-open', 'working', 'smart-routing', 'not json', '2026-01-02 03:04:05', '2026-01-02 03:04:06');
        INSERT INTO a2a_task_events (task_id, event_type, data_json, created_at) VALUES
          ('task-done', 'state:submitted', NULL, '2026-01-01 00:00:00'),
          ('task-done', 'memory_hits', '[{"id":"m1","key":"k","type":"factual","snippet":"s"}]', '2026-01-01 00:00:01'),
          ('task-done', 'state:completed', NULL, '2026-01-01 00:00:02'),
          ('purged-task', 'state:submitted', NULL, '2026-01-01 00:00:00');"#,
    )
    .execute(&mut legacy)
    .await
    .unwrap();
    legacy.close().await.unwrap();
    assert_eq!(
        red_routerd::legacy_tables::refusal(&source).await.unwrap(),
        None
    );
    let destination = directory.path().join("rust.sqlite");
    let file = Url::from_file_path(&destination).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    Database::connect(Backend::Sqlite, &url)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    let rollback = directory.path().join("rollback.sqlite");
    let report = legacy_cutover::migrate(&source, &destination, &rollback, STORAGE_KEY)
        .await
        .unwrap();
    assert_eq!(
        (
            report.a2a_tasks.tasks,
            report.a2a_tasks.events,
            report.a2a_tasks.orphan_events_dropped
        ),
        (2, 3, 1)
    );
    assert!(report.a2a_tasks.conductor_cursor);
    assert_eq!(
        (report.cloud_agents.credentials, report.cloud_agents.tasks),
        (1, 1)
    );
    let mut saved =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&destination))
            .await
            .unwrap();
    let rows = sqlx::query(
        "SELECT id, state, input_json, output_json, api_key_id, created_at, expires_at FROM redrouter_a2a_tasks ORDER BY id",
    )
    .fetch_all(&mut saved)
    .await
    .unwrap();
    let done = &rows[0];
    assert_eq!(done.get::<String, _>("id"), "task-done");
    assert_eq!(done.get::<String, _>("api_key_id"), "abc123");
    assert_eq!(
        done.get::<String, _>("output_json"),
        r#"[{"type":"text","content":"hello"}]"#
    );
    let open = &rows[1];
    assert_eq!(open.get::<String, _>("state"), "working");
    assert_eq!(
        open.get::<String, _>("created_at"),
        "2026-01-02T03:04:05.000Z"
    );
    // A missing expiry is the last update; unparsable input is replaced.
    assert_eq!(
        open.get::<String, _>("expires_at"),
        "2026-01-02T03:04:06.000Z"
    );
    assert_eq!(
        open.get::<String, _>("input_json"),
        r#"{"messages":[],"skill":"smart-routing"}"#
    );
    let event_times: Vec<String> = sqlx::query_scalar(
        "SELECT created_at FROM redrouter_a2a_task_events WHERE task_id = 'task-done' ORDER BY seq",
    )
    .fetch_all(&mut saved)
    .await
    .unwrap();
    assert_eq!(
        event_times,
        [
            "2026-01-01T00:00:00.000Z",
            "2026-01-01T00:00:01.000Z",
            "2026-01-01T00:00:02.000Z"
        ]
    );
    let cursor: String = sqlx::query_scalar(
        "SELECT value FROM redrouter_conductor_state WHERE name = 'last_event_id'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(cursor, "evt-42");
    let stored_key: String = sqlx::query_scalar(
        "SELECT api_key_encrypted FROM redrouter_cloud_agent_credentials WHERE provider_id = 'jules'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert!(!stored_key.contains("jules-plain-key"));
    let task_updated: String = sqlx::query_scalar(
        "SELECT updated_at FROM redrouter_cloud_agent_tasks WHERE id = 'task_1_abc'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(task_updated, "2026-01-01T00:00:05.000Z");
    let enabled: String = sqlx::query_scalar(
        "SELECT value_json FROM redrouter_control_global_settings WHERE setting_key = 'a2a_enabled'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert_eq!(enabled, "true");
    let agents: String = sqlx::query_scalar(
        "SELECT value_json FROM redrouter_control_global_settings WHERE setting_key = 'acp_custom_agents'",
    )
    .fetch_one(&mut saved)
    .await
    .unwrap();
    assert!(agents.contains("\"versionCommand\":\"mine --version\""));
    // Legacy plugins keep their row, configuration and directory.
    assert_eq!(report.plugins.plugins, 1);
    let (status, config, dir, manifest, installed): (String, String, String, String, String) =
        sqlx::query_as(
            "SELECT status, config, plugin_dir, manifest, installed_at FROM redrouter_plugins WHERE name = 'audit-log'",
        )
        .fetch_one(&mut saved)
        .await
        .unwrap();
    assert_eq!(status, "inactive");
    assert_eq!(config, r#"{"level":"debug"}"#);
    assert_eq!(dir, "/srv/plugins/audit-log");
    assert!(manifest.contains("\"onRequest\":true"));
    assert_eq!(installed, "2026-01-01T00:00:00.000Z");
    saved.close().await.unwrap();
}
