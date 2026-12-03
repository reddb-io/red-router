CREATE TABLE IF NOT EXISTS redrouter_usage_reservations (
    event_id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    quota_model TEXT NOT NULL,
    reserved_tokens INTEGER NOT NULL,
    reserved_microusd INTEGER NOT NULL,
    created_at_unix_ms TIMESTAMP_MS NOT NULL,
    state TEXT NOT NULL,
    end_user TEXT,
    tags_json JSON NOT NULL
);

CREATE TABLE IF NOT EXISTS redrouter_usage_ledger (
    event_id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    key_name TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    quota_model TEXT NOT NULL,
    usage_kind TEXT NOT NULL,
    search_units INTEGER NOT NULL,
    tokens_input INTEGER NOT NULL,
    tokens_output INTEGER NOT NULL,
    tokens_cache_read INTEGER NOT NULL,
    tokens_cache_creation INTEGER NOT NULL,
    tokens_reasoning INTEGER NOT NULL,
    amount_microusd INTEGER NOT NULL,
    pricing_known INTEGER NOT NULL,
    pricing_snapshot JSON,
    created_at_unix_ms TIMESTAMP_MS NOT NULL,
    end_user TEXT,
    tags_json JSON NOT NULL,
    service_tier TEXT NOT NULL,
    utc_day INTEGER NOT NULL
) APPEND ONLY;

CREATE TABLE IF NOT EXISTS redrouter_usage_counters (
    id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    minute_bucket INTEGER NOT NULL,
    consumed_tokens INTEGER NOT NULL,
    updated_at_unix_ms TIMESTAMP_MS NOT NULL
);

CREATE TABLE IF NOT EXISTS redrouter_legacy_quota_baselines (
    key_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    day_start_unix_ms TIMESTAMP_MS NOT NULL,
    daily_tokens INTEGER NOT NULL,
    month_start_unix_ms TIMESTAMP_MS NOT NULL,
    monthly_microusd INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS redrouter_legacy_model_token_baselines (
    id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    model TEXT NOT NULL,
    reset_interval TEXT NOT NULL,
    window_start_unix_ms TIMESTAMP_MS NOT NULL,
    tokens_used INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS redrouter_client_model_token_limits (
    id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    model TEXT NOT NULL,
    reset_interval TEXT NOT NULL,
    reset_minutes INTEGER NOT NULL,
    token_limit INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS redrouter_request_rate_counters (
    id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    window_seconds INTEGER NOT NULL,
    bucket_index INTEGER NOT NULL,
    consumed_requests INTEGER NOT NULL,
    updated_at_unix_ms TIMESTAMP_MS NOT NULL
);

CREATE TABLE IF NOT EXISTS redrouter_control_budgets (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    name TEXT NOT NULL,
    max_microusd INTEGER NOT NULL,
    reservation_microusd INTEGER NOT NULL,
    soft_microusd INTEGER,
    duration TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    key_ids_json JSON NOT NULL,
    tags_json JSON NOT NULL,
    users_json JSON NOT NULL,
    revision INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS redrouter_control_budget_alerts (
    id TEXT PRIMARY KEY,
    budget_id TEXT NOT NULL,
    window_start_unix_ms TIMESTAMP_MS NOT NULL,
    alerted_at_unix_ms TIMESTAMP_MS NOT NULL
);

CREATE INDEX IF NOT EXISTS redrouter_control_budgets_tenant ON redrouter_control_budgets (tenant_id, enabled, id);

CREATE INDEX IF NOT EXISTS redrouter_usage_reservations_key_time ON redrouter_usage_reservations (key_id, created_at_unix_ms);

CREATE INDEX IF NOT EXISTS redrouter_usage_reservations_tenant_time ON redrouter_usage_reservations (tenant_id, created_at_unix_ms);

CREATE INDEX IF NOT EXISTS redrouter_usage_ledger_key_time ON redrouter_usage_ledger (key_id, created_at_unix_ms, event_id);

CREATE INDEX IF NOT EXISTS redrouter_usage_ledger_tenant_time ON redrouter_usage_ledger (tenant_id, created_at_unix_ms, event_id);

CREATE INDEX IF NOT EXISTS redrouter_usage_ledger_tenant_key_time ON redrouter_usage_ledger (tenant_id, key_id, created_at_unix_ms, event_id);
