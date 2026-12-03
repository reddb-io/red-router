CREATE TABLE IF NOT EXISTS redrouter_usage_ledger (
    event_id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    key_name TEXT NOT NULL DEFAULT '',
    tenant_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    quota_model TEXT NOT NULL DEFAULT '',
    usage_kind TEXT NOT NULL DEFAULT 'tokens',
    search_units BIGINT NOT NULL DEFAULT 0,
    tokens_input BIGINT NOT NULL,
    tokens_output BIGINT NOT NULL,
    tokens_cache_read BIGINT NOT NULL,
    tokens_cache_creation BIGINT NOT NULL,
    tokens_reasoning BIGINT NOT NULL,
    amount_microusd BIGINT NOT NULL,
    pricing_known BIGINT NOT NULL,
    pricing_snapshot JSONB,
    created_at_unix_ms BIGINT NOT NULL,
    end_user TEXT,
    tags_json JSONB NOT NULL DEFAULT '[]',
    service_tier TEXT NOT NULL DEFAULT 'standard'
);

CREATE TABLE IF NOT EXISTS redrouter_usage_reservations (
    event_id TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    quota_model TEXT NOT NULL DEFAULT '',
    reserved_tokens BIGINT NOT NULL,
    reserved_microusd BIGINT NOT NULL,
    created_at_unix_ms BIGINT NOT NULL,
    state TEXT NOT NULL,
    end_user TEXT,
    tags_json JSONB NOT NULL DEFAULT '[]'
);

CREATE TABLE IF NOT EXISTS redrouter_control_budgets (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    name TEXT NOT NULL,
    max_microusd BIGINT NOT NULL,
    reservation_microusd BIGINT NOT NULL,
    soft_microusd BIGINT,
    duration TEXT NOT NULL,
    enabled BIGINT NOT NULL,
    key_ids_json JSONB NOT NULL,
    tags_json JSONB NOT NULL DEFAULT '[]',
    users_json JSONB NOT NULL DEFAULT '[]',
    revision BIGINT NOT NULL
);
