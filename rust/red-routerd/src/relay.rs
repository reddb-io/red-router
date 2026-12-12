//! The serverless relay proxy (legacy `/v1/relay/chat/completions`, its
//! `bifrost` sibling, `src/lib/db/relayProxies.ts`, `relaySecurity.ts`,
//! `routingBackend.ts`, `bifrostCooldown.ts` and `/api/relay/tokens`).
//!
//! A relay token (`relay_` and 48 hex characters, stored as its SHA-256 with
//! an `rl_` display prefix) lets an external consumer call chat completions
//! within the token's limits: an expiry, a per-(token, IP) minute limit
//! (`RELAY_IP_PER_MINUTE`, default 30), the token's own minute and day
//! request limits, the prompt injection guard and its allowed-model patterns.
//! The request then goes to the Bifrost sidecar (`BIFROST_BASE_URL`, routing
//! backend `bifrost`, or `auto` for a model whose provider the legacy plugin
//! manifest marks sidecar-eligible, with a failure cooldown) or runs through
//! the native chat path.
//!
//! Deliberate divergence (maintainer, 2026-12-02): the legacy inner call ran
//! anonymously (it only worked with `REQUIRE_API_KEY` off, and then with no
//! key policy at all). Every native relay token is bound to a client key
//! (`client_key_id`, required on create) and the inner chat runs as that key,
//! so the relay limits only narrow its policy. Other divergences: the GET and
//! PATCH answers omit the token hash; an unknown token is logged under the
//! token id `unknown` with status `auth_failed` and answers 401, as the
//! legacy intended (on its default better-sqlite3 driver the foreign key
//! failed that insert and the request answered 500).
//!
//! The sidecar receives the legacy `X-OmniRoute-Provider-Manifest-Url`
//! header (`OMNIROUTE_PROVIDER_MANIFEST_URL`, else the request origin's
//! `/api/v1/provider-plugin-manifest`), and a streamed sidecar answer is
//! logged when its body ends, fails or is dropped (legacy
//! `finalizeReadableStream`), not when its head arrives.
use super::*;
use crate::usage_store::UsageRow;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub(crate) const CREATE_TOKENS: &str = "CREATE TABLE IF NOT EXISTS redrouter_relay_tokens (id TEXT PRIMARY KEY, name TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE, token_prefix TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', combo_id TEXT, allowed_models TEXT NOT NULL DEFAULT '[]', max_tokens_per_request BIGINT NOT NULL DEFAULT 128000, max_requests_per_minute BIGINT NOT NULL DEFAULT 60, max_requests_per_day BIGINT NOT NULL DEFAULT 10000, max_cost_per_day REAL NOT NULL DEFAULT 0, enabled BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, expires_at BIGINT, last_used_at BIGINT, metadata TEXT NOT NULL DEFAULT '{}', client_key_id TEXT NOT NULL)";
pub(crate) const CREATE_RATE_LIMITS: &str = "CREATE TABLE IF NOT EXISTS redrouter_relay_rate_limits (token_id TEXT NOT NULL, window_start BIGINT NOT NULL, request_count BIGINT NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0, PRIMARY KEY (token_id, window_start))";
pub(crate) const CREATE_LOGS: &str = "CREATE TABLE IF NOT EXISTS redrouter_relay_logs (id INTEGER PRIMARY KEY AUTOINCREMENT, token_id TEXT NOT NULL, request_id TEXT, model TEXT, prompt_tokens BIGINT NOT NULL DEFAULT 0, completion_tokens BIGINT NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0, status TEXT NOT NULL, status_code BIGINT NOT NULL, latency_ms BIGINT NOT NULL, client_ip TEXT, user_agent TEXT, created_at BIGINT NOT NULL)";
pub(crate) const CREATE_LOGS_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_relay_logs_token ON redrouter_relay_logs (token_id, created_at)";

pub(crate) const CREATE_REMOTE_LOGS: &str = "CREATE TABLE IF NOT EXISTS redrouter_relay_logs (id BIGINT NOT NULL, token_id TEXT NOT NULL, request_id TEXT, model TEXT, prompt_tokens BIGINT NOT NULL DEFAULT 0, completion_tokens BIGINT NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0, status TEXT NOT NULL, status_code BIGINT NOT NULL, latency_ms BIGINT NOT NULL, client_ip TEXT, user_agent TEXT, created_at BIGINT NOT NULL, PRIMARY KEY (token_id, id))";
pub(crate) const PORTABLE_SCHEMA: &[&str] = &[
    CREATE_TOKENS,
    CREATE_RATE_LIMITS,
    CREATE_REMOTE_LOGS,
    CREATE_LOGS_INDEX,
];

// RedDB uses unique indexes for these two compound keys.
pub(crate) const REDDB_SCHEMA: &[&str] = &[
    CREATE_TOKENS,
    "CREATE TABLE IF NOT EXISTS redrouter_relay_rate_limits (token_id TEXT NOT NULL, window_start BIGINT NOT NULL, request_count BIGINT NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0)",
    "CREATE UNIQUE INDEX IF NOT EXISTS redrouter_relay_rate_unique ON redrouter_relay_rate_limits (token_id, window_start)",
    "CREATE TABLE IF NOT EXISTS redrouter_relay_logs (id BIGINT NOT NULL, token_id TEXT NOT NULL, request_id TEXT, model TEXT, prompt_tokens BIGINT NOT NULL DEFAULT 0, completion_tokens BIGINT NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0, status TEXT NOT NULL, status_code BIGINT NOT NULL, latency_ms BIGINT NOT NULL, client_ip TEXT, user_agent TEXT, created_at BIGINT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS redrouter_relay_log_unique ON redrouter_relay_logs (token_id, id)",
    CREATE_LOGS_INDEX,
];

const TOKEN_COLUMNS: &str = "id, name, token_prefix, description, combo_id, allowed_models, max_tokens_per_request, max_requests_per_minute, max_requests_per_day, max_cost_per_day, enabled, created_at, updated_at, expires_at, last_used_at, client_key_id";
const STORAGE_UNAVAILABLE: &str = "relay token storage unavailable";
const FALLBACK_PATH: &str = "/api/v1/relay/chat/completions";
const MAX_BODY: usize = 16 * 1024 * 1024;

/// One relay token, without its hash.
#[derive(Clone, Debug)]
pub(crate) struct RelayToken {
    id: String,
    name: String,
    token_prefix: String,
    description: String,
    combo_id: Option<String>,
    allowed_models: String,
    max_tokens_per_request: i64,
    max_requests_per_minute: i64,
    max_requests_per_day: i64,
    max_cost_per_day: f64,
    enabled: bool,
    created_at: i64,
    updated_at: i64,
    expires_at: Option<i64>,
    last_used_at: Option<i64>,
    client_key_id: String,
}

impl RelayToken {
    fn from_row(row: UsageRow) -> Result<Self, &'static str> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            token_prefix: row.get("token_prefix")?,
            description: row.get("description")?,
            combo_id: row.get("combo_id")?,
            allowed_models: row.get("allowed_models")?,
            max_tokens_per_request: row.get("max_tokens_per_request")?,
            max_requests_per_minute: row.get("max_requests_per_minute")?,
            max_requests_per_day: row.get("max_requests_per_day")?,
            max_cost_per_day: row.get("max_cost_per_day")?,
            enabled: row.get::<i64>("enabled")? == 1,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            expires_at: row.get("expires_at")?,
            last_used_at: row.get("last_used_at")?,
            client_key_id: row.get("client_key_id")?,
        })
    }

    /// The legacy camelCase token view.
    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "tokenPrefix": self.token_prefix,
            "description": self.description,
            "comboId": self.combo_id,
            "allowedModels": self.allowed_models,
            "maxTokensPerRequest": self.max_tokens_per_request,
            "maxRequestsPerMinute": self.max_requests_per_minute,
            "maxRequestsPerDay": self.max_requests_per_day,
            "maxCostPerDay": self.max_cost_per_day,
            "enabled": self.enabled,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "expiresAt": self.expires_at,
            "lastUsedAt": self.last_used_at,
            "clientKeyId": self.client_key_id,
        })
    }

    /// Legacy allowed-model check: `*` or an empty list allows all, a pattern
    /// ending in `*` matches by prefix, anything else exactly.
    fn model_allowed(&self, model: &str) -> bool {
        let patterns: Vec<String> = serde_json::from_str(&self.allowed_models).unwrap_or_default();
        patterns.is_empty()
            || patterns.iter().any(|pattern| pattern == "*")
            || patterns.iter().any(|pattern| {
                model == pattern
                    || pattern
                        .strip_suffix('*')
                        .is_some_and(|prefix| model.starts_with(prefix))
            })
    }
}

fn now_secs() -> Result<i64, &'static str> {
    Ok(unix_time_ms()? / 1_000)
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn random_hex(bytes: usize) -> Option<String> {
    let mut buffer = vec![0_u8; bytes];
    getrandom::fill(&mut buffer).ok()?;
    Some(hex::encode(buffer))
}

/// A relay usage row (legacy `recordRelayUsage`).
struct Usage<'a> {
    token_id: &'a str,
    request_id: Option<&'a str>,
    status: &'a str,
    status_code: u16,
    latency_ms: i64,
    client_ip: &'a str,
    user_agent: &'a str,
}

/// The validated fields of a create or update (legacy
/// `relayTokenInputSchema` and `relayTokenPatchSchema`).
#[derive(Default)]
struct TokenInput {
    name: Option<String>,
    description: Option<String>,
    combo_id: Option<String>,
    allowed_models: Option<Vec<String>>,
    max_tokens_per_request: Option<i64>,
    max_requests_per_minute: Option<i64>,
    max_requests_per_day: Option<i64>,
    max_cost_per_day: Option<f64>,
    expires_at: Option<i64>,
    metadata: Option<Map<String, Value>>,
    client_key_id: Option<String>,
    enabled: Option<bool>,
}

fn positive_int(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && number > 0.0 && number <= 9_007_199_254_740_991.0)
        .then_some(number as i64)
}

fn trimmed(value: &Value) -> Option<String> {
    let text = crate::audio_speech::js_trim(value.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

fn parse_input(body: &Value, create: bool) -> Result<TokenInput, &'static str> {
    let object = body.as_object().ok_or("Invalid request body")?;
    let mut input = TokenInput::default();
    for (field, value) in object {
        match field.as_str() {
            "name" => input.name = Some(trimmed(value).ok_or("name is required")?),
            "description" => {
                input.description = Some(value.as_str().ok_or("Invalid description")?.to_owned())
            }
            "comboId" => input.combo_id = Some(trimmed(value).ok_or("Invalid comboId")?),
            "allowedModels" => {
                let models = value
                    .as_array()
                    .ok_or("Invalid allowedModels")?
                    .iter()
                    .map(trimmed)
                    .collect::<Option<Vec<_>>>()
                    .ok_or("Invalid allowedModels")?;
                input.allowed_models = Some(models);
            }
            "maxTokensPerRequest" => {
                input.max_tokens_per_request =
                    Some(positive_int(value).ok_or("Invalid maxTokensPerRequest")?)
            }
            "maxRequestsPerMinute" => {
                input.max_requests_per_minute =
                    Some(positive_int(value).ok_or("Invalid maxRequestsPerMinute")?)
            }
            "maxRequestsPerDay" => {
                input.max_requests_per_day =
                    Some(positive_int(value).ok_or("Invalid maxRequestsPerDay")?)
            }
            "maxCostPerDay" => {
                input.max_cost_per_day = Some(
                    value
                        .as_f64()
                        .filter(|cost| *cost >= 0.0)
                        .ok_or("Invalid maxCostPerDay")?,
                )
            }
            "expiresAt" if create => {
                input.expires_at = Some(positive_int(value).ok_or("Invalid expiresAt")?)
            }
            "metadata" if create => {
                input.metadata = Some(value.as_object().ok_or("Invalid metadata")?.clone())
            }
            "clientKeyId" => {
                input.client_key_id = Some(trimmed(value).ok_or("Invalid clientKeyId")?)
            }
            "enabled" if !create => input.enabled = Some(value.as_bool().ok_or("Invalid enabled")?),
            // zod objects strip unknown keys.
            _ => {}
        }
    }
    if create && input.name.is_none() {
        return Err("name is required");
    }
    if create && input.client_key_id.is_none() {
        return Err("clientKeyId is required");
    }
    if !create
        && input.name.is_none()
        && input.description.is_none()
        && input.combo_id.is_none()
        && input.allowed_models.is_none()
        && input.max_tokens_per_request.is_none()
        && input.max_requests_per_minute.is_none()
        && input.max_requests_per_day.is_none()
        && input.max_cost_per_day.is_none()
        && input.client_key_id.is_none()
        && input.enabled.is_none()
    {
        return Err("At least one update field is required");
    }
    Ok(input)
}

impl ControlPlane {
    async fn relay_tokens(&self) -> Result<Vec<RelayToken>, &'static str> {
        UsageQuery::dashboard(format!(
            "SELECT {TOKEN_COLUMNS} FROM redrouter_relay_tokens ORDER BY created_at DESC, id ASC"
        ))
        .fetch_all(&mut UsageSession::read(&self.0.database).await?)
        .await
        .and_then(|rows| rows.into_iter().map(RelayToken::from_row).collect())
        .map_err(|_| STORAGE_UNAVAILABLE)
    }

    async fn relay_token(&self, id: &str) -> Result<Option<RelayToken>, &'static str> {
        UsageQuery::dashboard(format!(
            "SELECT {TOKEN_COLUMNS} FROM redrouter_relay_tokens WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&mut UsageSession::read(&self.0.database).await?)
        .await
        .and_then(|row| row.map(RelayToken::from_row).transpose())
        .map_err(|_| STORAGE_UNAVAILABLE)
    }

    /// Legacy `getRelayTokenByHash`: enabled tokens only.
    async fn relay_token_by_hash(&self, hash: &str) -> Result<Option<RelayToken>, &'static str> {
        UsageQuery::dashboard(format!(
            "SELECT {TOKEN_COLUMNS} FROM redrouter_relay_tokens WHERE token_hash = $1 AND enabled = 1"
        ))
        .bind(hash)
        .fetch_optional(&mut UsageSession::read(&self.0.database).await?)
        .await
        .and_then(|row| row.map(RelayToken::from_row).transpose())
        .map_err(|_| STORAGE_UNAVAILABLE)
    }

    /// Legacy `createRelayToken`: the secret is answered once.
    async fn create_relay_token(
        &self,
        input: &TokenInput,
    ) -> Result<(RelayToken, String), &'static str> {
        let id = format!(
            "rl_{}",
            random_hex(16).ok_or("cannot generate relay token")?
        );
        let secret = format!(
            "relay_{}",
            random_hex(24).ok_or("cannot generate relay token")?
        );
        let prefix = format!("rl_{}", &secret[6..14]);
        let now = now_secs()?;
        let allowed =
            serde_json::to_string(input.allowed_models.as_deref().unwrap_or(&["*".to_owned()]))
                .map_err(|_| STORAGE_UNAVAILABLE)?;
        let metadata = serde_json::to_string(&input.metadata.clone().unwrap_or_default())
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        UsageQuery::dashboard("INSERT INTO redrouter_relay_tokens (id, name, token_hash, token_prefix, description, combo_id, allowed_models, max_tokens_per_request, max_requests_per_minute, max_requests_per_day, max_cost_per_day, enabled, created_at, updated_at, expires_at, metadata, client_key_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1, $12, $13, $14, $15, $16)")
            .bind(&id)
            .bind(input.name.as_deref().unwrap_or_default())
            .bind(sha256_hex(&secret))
            .bind(&prefix)
            .bind(input.description.as_deref().unwrap_or_default())
            .bind(input.combo_id.as_deref())
            .bind(&allowed)
            .bind(input.max_tokens_per_request.unwrap_or(128_000))
            .bind(input.max_requests_per_minute.unwrap_or(60))
            .bind(input.max_requests_per_day.unwrap_or(10_000))
            .bind(input.max_cost_per_day.unwrap_or(0.0))
            .bind(now)
            .bind(now)
            .bind(input.expires_at)
            .bind(&metadata)
            .bind(input.client_key_id.as_deref().unwrap_or_default())
            .execute(&mut UsageSession::read(&self.0.database).await?)
            .await
            .map_err(|_| "cannot write relay token")?;
        let token = self.relay_token(&id).await?.ok_or(STORAGE_UNAVAILABLE)?;
        Ok((token, secret))
    }

    /// Legacy `toggleRelayToken` and `updateRelayToken`.
    async fn update_relay_token(
        &self,
        id: &str,
        input: &TokenInput,
    ) -> Result<Option<RelayToken>, &'static str> {
        let now = now_secs()?;
        let mut update =
            UsageQuery::dashboard("UPDATE redrouter_relay_tokens SET updated_at = $1").bind(now);
        if let Some(enabled) = input.enabled {
            update.push(", enabled = ").push_bind(i64::from(enabled));
        } else {
            // Use only the columns present in the PATCH. The statement never
            // needs an untyped NULL and leaves unrelated concurrent edits intact.
            if let Some(value) = &input.name {
                update.push(", name = ").push_bind(value);
            }
            if let Some(value) = &input.description {
                update.push(", description = ").push_bind(value);
            }
            if let Some(value) = &input.combo_id {
                update.push(", combo_id = ").push_bind(value);
            }
            if let Some(value) = &input.allowed_models {
                update
                    .push(", allowed_models = ")
                    .push_bind(serde_json::to_string(value).map_err(|_| STORAGE_UNAVAILABLE)?);
            }
            if let Some(value) = input.max_tokens_per_request {
                update.push(", max_tokens_per_request = ").push_bind(value);
            }
            if let Some(value) = input.max_requests_per_minute {
                update.push(", max_requests_per_minute = ").push_bind(value);
            }
            if let Some(value) = input.max_requests_per_day {
                update.push(", max_requests_per_day = ").push_bind(value);
            }
            if let Some(value) = input.max_cost_per_day {
                update.push(", max_cost_per_day = ").push_bind(value);
            }
            if let Some(value) = &input.client_key_id {
                update.push(", client_key_id = ").push_bind(value);
            }
        }
        update.push(" WHERE id = ").push_bind(id);
        update
            .execute(&mut UsageSession::read(&self.0.database).await?)
            .await
            .map_err(|_| "cannot write relay token")?;
        self.relay_token(id).await
    }

    /// Legacy `deleteRelayToken`, with its cascading counters and logs.
    async fn delete_relay_token(&self, id: &str) -> Result<(), &'static str> {
        let scope = format!("relay:{}", id);
        usage_transaction!(&self.0.database, &scope, async |transaction| {
            for statement in [
                "DELETE FROM redrouter_relay_rate_limits WHERE token_id = $1",
                "DELETE FROM redrouter_relay_logs WHERE token_id = $1",
                "DELETE FROM redrouter_relay_tokens WHERE id = $1",
            ] {
                UsageQuery::dashboard(statement)
                    .bind(id)
                    .execute(transaction)
                    .await
                    .map_err(|_| "cannot delete relay token")?;
            }
            Ok(())
        })
        .await
    }

    /// Legacy `checkRateLimit`: the token's minute then day request counts;
    /// the refusal answers the seconds until the window resets.
    async fn relay_rate_check(&self, token: &RelayToken) -> Result<Option<i64>, &'static str> {
        let now = now_secs()?;
        let minute = now.div_euclid(60) * 60;
        let day = now.div_euclid(86_400) * 86_400;
        let mut db = UsageSession::read(&self.0.database).await?;
        let minute_count = UsageQuery::dashboard("SELECT request_count FROM redrouter_relay_rate_limits WHERE token_id = $1 AND window_start = $2")
            .bind(&token.id)
            .bind(minute)
            .fetch_optional(&mut db).await?
            .map(|row| row.get::<i64>("request_count")).transpose()?.unwrap_or_default();
        if minute_count >= token.max_requests_per_minute {
            return Ok(Some(60 - now.rem_euclid(60)));
        }
        let total = db.dialect().sum("request_count");
        // On RedDB 1.48.10 a compound token + range lookup can miss
        // existing buckets. Keep the token lookup and filter the non-null
        // timestamp with the equivalent negated comparison on the server.
        let cutoff = if db.dialect() == UsageDialect::Red {
            "NOT (window_start < $2)"
        } else {
            "window_start >= $2"
        };
        let day_count = UsageQuery::dashboard(format!("SELECT {total} AS total_requests FROM redrouter_relay_rate_limits WHERE token_id = $1 AND {cutoff}"))
            .bind(&token.id)
            .bind(day)
            .fetch_optional(&mut db).await?
            .map(|row| row.sum("total_requests")).transpose()?.unwrap_or_default();
        if day_count >= token.max_requests_per_day {
            return Ok(Some(86_400 - now.rem_euclid(86_400)));
        }
        Ok(None)
    }

    /// Legacy `recordRelayUsage`: the minute counter, the last use and the log.
    async fn record_relay_usage(&self, usage: &Usage<'_>) -> Result<(), &'static str> {
        let now = now_secs()?;
        let minute = now.div_euclid(60) * 60;
        let scope = format!("relay:{}", usage.token_id);
        usage_transaction!(&self.0.database, &scope, async |transaction| {
            Self::write_relay_usage(transaction, usage, now, minute).await
        })
        .await
    }

    async fn write_relay_usage(
        transaction: &mut UsageSession,
        usage: &Usage<'_>,
        now: i64,
        minute: i64,
    ) -> Result<(), &'static str> {
        // A per-token transaction serializes writers from different replicas.
        let counter = UsageQuery::dashboard("SELECT request_count FROM redrouter_relay_rate_limits WHERE token_id = $1 AND window_start = $2")
            .bind(usage.token_id).bind(minute).fetch_optional(transaction).await?;
        if let Some(counter) = counter {
            let next = counter
                .get::<i64>("request_count")?
                .checked_add(1)
                .ok_or(STORAGE_UNAVAILABLE)?;
            UsageQuery::dashboard("UPDATE redrouter_relay_rate_limits SET request_count = $1 WHERE token_id = $2 AND window_start = $3")
                .bind(next).bind(usage.token_id).bind(minute).execute(transaction).await?;
        } else {
            UsageQuery::dashboard("INSERT INTO redrouter_relay_rate_limits (token_id, window_start, request_count, cost) VALUES ($1, $2, 1, 0)")
                .bind(usage.token_id).bind(minute).execute(transaction).await?;
        }
        UsageQuery::dashboard("UPDATE redrouter_relay_tokens SET last_used_at = $1 WHERE id = $2")
            .bind(now)
            .bind(usage.token_id)
            .execute(transaction)
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        let insert_log = if transaction.dialect() == UsageDialect::Sqlite {
            UsageQuery::dashboard("INSERT INTO redrouter_relay_logs (token_id, request_id, model, prompt_tokens, completion_tokens, cost, status, status_code, latency_ms, client_ip, user_agent, created_at) VALUES ($1, $2, NULL, 0, 0, 0, $3, $4, $5, $6, $7, $8)")
        } else {
            // Remote log IDs remain numeric and ordered for the same token.
            let last = UsageQuery::dashboard(
                "SELECT id FROM redrouter_relay_logs WHERE token_id = $1 ORDER BY id DESC LIMIT 1",
            )
            .bind(usage.token_id)
            .fetch_optional(transaction)
            .await?;
            let next = last
                .map(|row| row.get::<i64>("id"))
                .transpose()?
                .unwrap_or_default()
                .checked_add(1)
                .ok_or(STORAGE_UNAVAILABLE)?;
            UsageQuery::dashboard("INSERT INTO redrouter_relay_logs (id, token_id, request_id, model, prompt_tokens, completion_tokens, cost, status, status_code, latency_ms, client_ip, user_agent, created_at) VALUES ($1, $2, $3, NULL, 0, 0, 0, $4, $5, $6, $7, $8, $9)").bind(next)
        };
        insert_log
            .bind(usage.token_id)
            .bind(usage.request_id)
            .bind(usage.status)
            .bind(i64::from(usage.status_code))
            .bind(usage.latency_ms)
            .bind(usage.client_ip)
            .bind(usage.user_agent)
            .bind(now)
            .execute(transaction)
            .await
            .map_err(|_| STORAGE_UNAVAILABLE)?;
        Ok(())
    }

    /// Legacy `getRelayUsage` and `getRelayLogs` for a token's detail view.
    async fn relay_activity(&self, id: &str) -> Result<Value, &'static str> {
        let now = now_secs()?;
        let mut db = UsageSession::read(&self.0.database).await?;
        let mut usage = Map::new();
        for (name, since) in [("lastHour", now - 3_600), ("lastDay", now - 86_400)] {
            // Same compound-index constraint as relay_rate_check.
            let cutoff = if db.dialect() == UsageDialect::Red {
                "NOT (created_at < $2)"
            } else {
                "created_at >= $2"
            };
            let totals = UsageQuery::dashboard(format!("SELECT COUNT(*) AS requests, SUM(cost) AS total_cost FROM redrouter_relay_logs WHERE token_id = $1 AND {cutoff}"))
                .bind(id).bind(since).fetch_optional(&mut db).await?;
            let (count, cost) = if let Some(row) = totals {
                (
                    row.get::<i64>("requests")?,
                    row.get::<Option<f64>>("total_cost")?.unwrap_or_default(),
                )
            } else {
                (0, 0.0)
            };
            usage.insert(
                name.into(),
                json!({"requestCount": count, "totalCost": cost}),
            );
        }
        let rows = UsageQuery::dashboard("SELECT id, token_id, request_id, status, status_code, latency_ms, client_ip, user_agent, created_at FROM redrouter_relay_logs WHERE token_id = $1 ORDER BY created_at DESC, id DESC LIMIT 20")
            .bind(id).fetch_all(&mut db).await?;
        let mut logs = Vec::with_capacity(rows.len());
        for row in rows {
            logs.push(json!({
                "id": row.get::<i64>("id")?, "token_id": row.get::<String>("token_id")?,
                "request_id": row.get::<Option<String>>("request_id")?, "model": null,
                "prompt_tokens": 0, "completion_tokens": 0, "cost": 0,
                "status": row.get::<String>("status")?, "status_code": row.get::<i64>("status_code")?,
                "latency_ms": row.get::<i64>("latency_ms")?, "client_ip": row.get::<Option<String>>("client_ip")?,
                "user_agent": row.get::<Option<String>>("user_agent")?, "created_at": row.get::<i64>("created_at")?,
            }));
        }
        Ok(json!({"usage": usage, "logs": logs}))
    }
}

// ── Management routes ───────────────────────────────────────────────────────

async fn admin(state: &ProxyState, headers: &HeaderMap) -> Result<ControlPlane, Box<Response>> {
    let Some(control) = &state.control_plane else {
        return Err(Box::new(crate::error(
            StatusCode::NOT_FOUND,
            "Management API is disabled",
        )));
    };
    match control.authorized_admin_actor(headers).await {
        Some(_) => Ok(control.clone()),
        None => Err(Box::new(crate::error(
            StatusCode::UNAUTHORIZED,
            "Invalid admin key",
        ))),
    }
}

fn bad_request(message: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": message}))).into_response()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": "Token not found"})),
    )
        .into_response()
}

fn unavailable() -> Response {
    crate::error(StatusCode::SERVICE_UNAVAILABLE, STORAGE_UNAVAILABLE)
}

/// The client key a token runs as must be an active stored key.
async fn client_key_exists(control: &ControlPlane, id: &str) -> Result<bool, &'static str> {
    let policies = control
        .client_policies()
        .await
        .map_err(|_| STORAGE_UNAVAILABLE)?;
    Ok(policies.is_some_and(|clients| {
        clients
            .by_owner(id)
            .is_some_and(|policy| policy.identity().is_some())
    }))
}

/// Legacy `GET /api/relay/tokens`.
pub async fn list_tokens(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = match admin(&state, &headers).await {
        Ok(control) => control,
        Err(refusal) => return *refusal,
    };
    match control.relay_tokens().await {
        Ok(tokens) => {
            Json(Value::Array(tokens.iter().map(RelayToken::view).collect())).into_response()
        }
        Err(_) => unavailable(),
    }
}

/// Legacy `POST /api/relay/tokens`, with the required `clientKeyId`.
pub async fn create_token(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match admin(&state, &headers).await {
        Ok(control) => control,
        Err(refusal) => return *refusal,
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return bad_request("Invalid JSON body");
    };
    let input = match parse_input(&body, true) {
        Ok(input) => input,
        Err(message) => return bad_request(message),
    };
    match client_key_exists(&control, input.client_key_id.as_deref().unwrap_or_default()).await {
        Ok(true) => {}
        Ok(false) => return bad_request("clientKeyId must name an active client key"),
        Err(_) => return unavailable(),
    }
    match control.create_relay_token(&input).await {
        Ok((token, secret)) => {
            let mut response = Json(json!({
                "id": token.id,
                "name": token.name,
                "rawToken": secret,
                "tokenPrefix": token.token_prefix,
                "clientKeyId": token.client_key_id,
            }))
            .into_response();
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(message) => bad_request(message),
    }
}

/// Legacy `GET /api/relay/tokens/{id}`: the token, its usage and last logs.
pub async fn get_token(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let control = match admin(&state, &headers).await {
        Ok(control) => control,
        Err(refusal) => return *refusal,
    };
    let token = match control.relay_token(&id).await {
        Ok(Some(token)) => token,
        Ok(None) => return not_found(),
        Err(_) => return unavailable(),
    };
    let Ok(activity) = control.relay_activity(&id).await else {
        return unavailable();
    };
    let mut view = token.view();
    if let (Some(view), Some(activity)) = (view.as_object_mut(), activity.as_object()) {
        for (name, value) in activity {
            view.insert(name.clone(), value.clone());
        }
    }
    Json(view).into_response()
}

/// Legacy `PATCH /api/relay/tokens/{id}`: `enabled` toggles, otherwise the
/// given fields change.
pub async fn update_token(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match admin(&state, &headers).await {
        Ok(control) => control,
        Err(refusal) => return *refusal,
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return bad_request("Invalid JSON body");
    };
    let input = match parse_input(&body, false) {
        Ok(input) => input,
        Err(message) => return bad_request(message),
    };
    if let Some(client_key_id) = input.client_key_id.as_deref() {
        match client_key_exists(&control, client_key_id).await {
            Ok(true) => {}
            Ok(false) => return bad_request("clientKeyId must name an active client key"),
            Err(_) => return unavailable(),
        }
    }
    match control.update_relay_token(&id, &input).await {
        Ok(Some(token)) => Json(token.view()).into_response(),
        Ok(None) => not_found(),
        Err(_) => unavailable(),
    }
}

/// Legacy `DELETE /api/relay/tokens/{id}`.
pub async fn delete_token(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let control = match admin(&state, &headers).await {
        Ok(control) => control,
        Err(refusal) => return *refusal,
    };
    match control.delete_relay_token(&id).await {
        Ok(()) => Json(json!({"success": true})).into_response(),
        Err(_) => unavailable(),
    }
}

// ── The relay chat route ────────────────────────────────────────────────────

/// Legacy `buildErrorBody` without routing headers.
fn relay_error(status: StatusCode, message: &str) -> Response {
    (status, Json(relay_error_body(status, message))).into_response()
}

fn relay_error_body(status: StatusCode, message: &str) -> Value {
    crate::public_error::build_error_body(
        status.as_u16(),
        &crate::error_sanitization::sanitize_error_message(message),
        None,
        &crate::public_error::Classification::default(),
    )
}

fn with_header(mut response: Response, name: &'static str, value: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().insert(name, value);
    }
    response
}

/// Legacy `sanitizeForensicHeader`: CR/LF become a space, at most 256
/// characters, `unknown` when absent.
fn forensic(value: Option<&str>) -> String {
    match value.filter(|value| !value.is_empty()) {
        None => "unknown".to_owned(),
        Some(value) => {
            let mut out = String::new();
            let mut in_break = false;
            for character in value.chars() {
                if character == '\r' || character == '\n' {
                    if !in_break {
                        out.push(' ');
                    }
                    in_break = true;
                } else {
                    out.push(character);
                    in_break = false;
                }
            }
            out.chars().take(256).collect()
        }
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// Legacy `getClientIp`.
fn client_ip(headers: &HeaderMap) -> String {
    let forwarded = header_str(headers, "x-forwarded-for")
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    forensic(forwarded.or_else(|| header_str(headers, "x-real-ip")))
}

/// Legacy `extractToken`: a bearer, else `X-Relay-Token`.
fn extract_token(headers: &HeaderMap) -> Option<String> {
    let authorization = header_str(headers, "authorization").unwrap_or_default();
    if authorization.len() > 7 && authorization[..7].eq_ignore_ascii_case("bearer ") {
        let rest = authorization[7..].trim_start();
        if !rest.is_empty() {
            return Some(rest.to_owned());
        }
    }
    header_str(headers, "x-relay-token").map(str::to_owned)
}

/// Legacy `checkIpRateLimit`: a per-(token, IP) minute window in memory.
fn ip_rate_check(token_id: &str, ip: &str, now: i64) -> Option<i64> {
    static BUCKETS: OnceLock<StdMutex<HashMap<String, (i64, i64)>>> = OnceLock::new();
    let limit = std::env::var("RELAY_IP_PER_MINUTE")
        .ok()
        .map_or(Some(30.0), |raw| {
            let raw = raw.trim();
            if raw.is_empty() {
                Some(30.0)
            } else {
                raw.parse::<f64>().ok()
            }
        })
        .filter(|limit| limit.is_finite() && *limit > 0.0)?;
    let window = now.div_euclid(60) * 60;
    let reset = 60 - now.rem_euclid(60);
    let mut buckets = BUCKETS
        .get_or_init(|| StdMutex::new(HashMap::new()))
        .lock()
        .ok()?;
    let key = format!("{token_id}|{ip}");
    match buckets.get_mut(&key) {
        Some((count, start)) if *start == window => {
            if (*count as f64) >= limit {
                return Some(reset);
            }
            *count += 1;
            None
        }
        _ => {
            buckets.insert(key, (1, window));
            if buckets.len() > 10_000 {
                let cutoff = window - 60;
                buckets.retain(|_, (_, start)| *start >= cutoff);
            }
            None
        }
    }
}

/// Legacy `RelayRoutingBackend`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    Native,
    Bifrost,
    Auto,
}

/// Legacy `getBifrostRoutingConfig` (without a supervised sidecar).
#[derive(Clone, Debug, PartialEq, Eq)]
struct BifrostConfig {
    base_url: String,
    api_key: Option<String>,
    timeout_ms: u64,
    streaming: bool,
    enabled: bool,
}

/// JavaScript `Number.parseInt` of a decimal setting.
fn parse_int(raw: &str) -> Option<i64> {
    let raw = raw.trim_start();
    let (sign, digits) = match raw.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, raw.strip_prefix('+').unwrap_or(raw)),
    };
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    digits[..end].parse::<i64>().ok().map(|value| sign * value)
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn bifrost_config() -> Option<BifrostConfig> {
    let base_url = env("BIFROST_BASE_URL")?;
    let base_url = base_url.strip_suffix('/').unwrap_or(&base_url).to_owned();
    if base_url.is_empty() {
        return None;
    }
    Some(BifrostConfig {
        base_url,
        api_key: env("BIFROST_API_KEY").or_else(|| env("OMNIROUTE_BIFROST_KEY")),
        timeout_ms: env("BIFROST_TIMEOUT_MS")
            .and_then(|raw| parse_int(&raw))
            .filter(|ms| *ms > 0)
            .map_or(30_000, |ms| ms as u64),
        streaming: env("BIFROST_STREAMING_ENABLED").as_deref() != Some("0"),
        enabled: env("BIFROST_ENABLED").as_deref() != Some("0"),
    })
}

/// Legacy `resolveRelayRoutingBackend`: the configured backend, else `auto`
/// with an enabled sidecar, else the native path (`ts`).
fn routing_backend(config: Option<&BifrostConfig>) -> Backend {
    match env("OMNIROUTE_RELAY_BACKEND")
        .or_else(|| env("RELAY_ROUTING_BACKEND"))
        .as_deref()
    {
        Some("ts") => Backend::Native,
        Some("bifrost") => Backend::Bifrost,
        Some("auto") => Backend::Auto,
        _ if config.is_some_and(|config| config.enabled) => Backend::Auto,
        _ => Backend::Native,
    }
}

/// The legacy provider plugin manifest's sidecar eligibility, generated from
/// the legacy registry (`relay_sidecar_oracle.json`).
struct Sidecar {
    providers: HashMap<String, bool>,
    aliases: HashMap<String, String>,
    bare: HashMap<String, String>,
}

fn sidecar() -> &'static Sidecar {
    static SIDECAR: OnceLock<Sidecar> = OnceLock::new();
    SIDECAR.get_or_init(|| {
        let raw: Value =
            serde_json::from_str(include_str!("relay_sidecar_oracle.json")).unwrap_or_default();
        let map = |name: &str| {
            raw.get(name)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        Sidecar {
            providers: map("providers")
                .into_iter()
                .filter_map(|(id, eligible)| eligible.as_bool().map(|eligible| (id, eligible)))
                .collect(),
            aliases: map("aliases")
                .into_iter()
                .filter_map(|(alias, id)| id.as_str().map(|id| (alias, id.to_owned())))
                .collect(),
            bare: map("bare")
                .into_iter()
                .filter_map(|(model, id)| id.as_str().map(|id| (model, id.to_owned())))
                .collect(),
        }
    })
}

/// Legacy `getProviderPluginManifestEntryForModel(model)?.sidecar.eligible`:
/// none when no provider is known for the model.
fn sidecar_eligible(model: Option<&str>) -> Option<bool> {
    let model = model.filter(|model| !model.is_empty())?;
    let table = sidecar();
    if let Some((prefix, _)) = model.split_once('/') {
        let provider = table
            .providers
            .get_key_value(prefix)
            .map(|(id, _)| id.as_str())
            .or_else(|| table.aliases.get(prefix).map(String::as_str));
        if let Some(eligible) = provider.and_then(|id| table.providers.get(id)) {
            return Some(*eligible);
        }
    }
    table
        .bare
        .get(model)
        .and_then(|id| table.providers.get(id))
        .copied()
}

/// Legacy `shouldTryBifrostForRequest`: whether to try the sidecar, and the
/// fallback reason when `auto` declines it.
fn bifrost_decision(
    backend: Backend,
    config: Option<&BifrostConfig>,
    model: Option<&str>,
) -> (bool, Option<&'static str>) {
    if backend == Backend::Native || !config.is_some_and(|config| config.enabled) {
        return (false, None);
    }
    if backend == Backend::Bifrost {
        return (true, None);
    }
    match sidecar_eligible(model) {
        Some(true) => (true, None),
        Some(false) => (false, Some("bifrost-ineligible")),
        None => (false, Some("bifrost-provider-unknown")),
    }
}

/// Legacy `bifrostCooldown`: a failed sidecar is skipped for
/// `OMNIROUTE_BIFROST_FAILURE_COOLDOWN_MS` (default 5000) in `auto`.
fn cooldowns() -> &'static StdMutex<HashMap<String, i64>> {
    static COOLDOWNS: OnceLock<StdMutex<HashMap<String, i64>>> = OnceLock::new();
    COOLDOWNS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn active_cooldown(base_url: &str, now_ms: i64) -> Option<i64> {
    let mut cooldowns = cooldowns().lock().ok()?;
    let until = *cooldowns.get(base_url)?;
    if until <= now_ms {
        cooldowns.remove(base_url);
        return None;
    }
    Some(until - now_ms)
}

fn record_bifrost_failure(base_url: &str, now_ms: i64) {
    let cooldown = env("OMNIROUTE_BIFROST_FAILURE_COOLDOWN_MS")
        .and_then(|raw| parse_int(&raw))
        .filter(|ms| *ms >= 0)
        .unwrap_or(5_000);
    if let Ok(mut cooldowns) = cooldowns().lock() {
        if cooldown <= 0 {
            cooldowns.remove(base_url);
        } else {
            cooldowns.insert(base_url.to_owned(), now_ms + cooldown);
        }
    }
}

fn clear_bifrost_failure(base_url: &str) {
    if let Ok(mut cooldowns) = cooldowns().lock() {
        cooldowns.remove(base_url);
    }
}

/// Legacy `stripSensitiveResponseHeaders` with the stale encoding headers.
fn forwarded_headers(upstream: &reqwest::header::HeaderMap) -> HeaderMap {
    const DROPPED: [&str; 11] = [
        "content-encoding",
        "content-length",
        "transfer-encoding",
        "connection",
        "authorization",
        "proxy-authorization",
        "x-api-key",
        "x-goog-api-key",
        "api-key",
        "cookie",
        "set-cookie",
    ];
    let mut headers = HeaderMap::new();
    for (name, value) in upstream {
        if !DROPPED.contains(&name.as_str()) {
            headers.append(name.clone(), value.clone());
        }
    }
    headers
}

/// Why the sidecar could not answer (the relay falls back or answers 502/504).
enum SidecarFailure {
    Timeout(u64),
    Unreachable(String),
}

impl SidecarFailure {
    fn message(&self) -> String {
        match self {
            Self::Timeout(ms) => format!("Bifrost sidecar timed out after {ms}ms"),
            Self::Unreachable(reason) => format!("Bifrost sidecar unreachable: {reason}"),
        }
    }
}

/// The request facts every relay usage row and sidecar call carries.
struct RelayCall<'a> {
    control: &'a ControlPlane,
    token: &'a RelayToken,
    request_id: Option<&'a str>,
    client_ip: &'a str,
    user_agent: &'a str,
    started: Instant,
}

fn latency_ms(started: Instant) -> i64 {
    started.elapsed().as_millis().min(i64::MAX as u128) as i64
}

/// The owned facts of a relay call, for the usage row written when a
/// streamed sidecar answer ends.
struct OwnedCall {
    control: ControlPlane,
    token_id: String,
    request_id: Option<String>,
    client_ip: String,
    user_agent: String,
    started: Instant,
}

impl OwnedCall {
    async fn record(&self, status: &str, status_code: u16) {
        let _ = self
            .control
            .record_relay_usage(&Usage {
                token_id: &self.token_id,
                request_id: self.request_id.as_deref(),
                status,
                status_code,
                latency_ms: latency_ms(self.started),
                client_ip: &self.client_ip,
                user_agent: &self.user_agent,
            })
            .await;
    }
}

/// What ended a streamed sidecar answer (legacy `finalizeReadableStream`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamEnd {
    Done,
    Failed { timeout: bool },
    Dropped,
}

/// Runs `finish` once with how the stream ended; a stream dropped before
/// its end (the client went away) counts as [`StreamEnd::Dropped`].
struct StreamFinalizer<F: FnOnce(StreamEnd)> {
    end: StreamEnd,
    finish: Option<F>,
}

impl<F: FnOnce(StreamEnd)> Drop for StreamFinalizer<F> {
    fn drop(&mut self) {
        if let Some(finish) = self.finish.take() {
            finish(self.end);
        }
    }
}

/// Legacy `finalizeReadableStream`: passes the upstream chunks through and
/// calls `finish` once when the body ends, fails or is cancelled.
fn finalized_stream<S, E, F>(
    upstream: S,
    is_timeout: fn(&E) -> bool,
    finish: F,
) -> impl futures_util::Stream<Item = Result<bytes::Bytes, E>> + Send + 'static
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, E>> + Send + 'static,
    E: Send + 'static,
    F: FnOnce(StreamEnd) + Send + 'static,
{
    let guard = StreamFinalizer {
        end: StreamEnd::Dropped,
        finish: Some(finish),
    };
    futures_util::stream::unfold(Some((Box::pin(upstream), guard)), move |state| async move {
        let (mut upstream, mut guard) = state?;
        match futures_util::StreamExt::next(&mut upstream).await {
            Some(Ok(chunk)) => Some((Ok(chunk), Some((upstream, guard)))),
            Some(Err(error)) => {
                guard.end = StreamEnd::Failed {
                    timeout: is_timeout(&error),
                };
                drop(guard);
                Some((Err(error), None))
            }
            None => {
                guard.end = StreamEnd::Done;
                None
            }
        }
    })
}

const MANIFEST_HEADER: &str = "x-omniroute-provider-manifest-url";
const MANIFEST_PATH: &str = "/api/v1/provider-plugin-manifest";

/// Legacy `resolveProviderPluginManifestUrl(new URL(request.url).origin)`:
/// the configured URL, else the manifest path on the request's origin.
fn manifest_url(headers: &HeaderMap, uri: &axum::http::Uri) -> String {
    if let Some(configured) = std::env::var("OMNIROUTE_PROVIDER_MANIFEST_URL")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return configured;
    }
    let host = header_str(headers, "host")
        .or_else(|| uri.authority().map(|authority| authority.as_str()))
        .filter(|host| !host.is_empty());
    if let Some(host) = host {
        let https =
            header_str(headers, "x-forwarded-proto").is_some_and(|proto| proto.contains("https"));
        let scheme = if https { "https" } else { "http" };
        return format!("{scheme}://{host}{MANIFEST_PATH}");
    }
    let host = env("HOST").unwrap_or_else(|| "127.0.0.1".to_owned());
    let port = env("PORT")
        .or_else(|| env("DASHBOARD_PORT"))
        .or_else(|| env("API_PORT"))
        .unwrap_or_else(|| "20128".to_owned());
    let scheme = env("OMNIROUTE_PUBLIC_PROTOCOL").unwrap_or_else(|| "http".to_owned());
    format!("{scheme}://{host}:{port}{MANIFEST_PATH}")
}

impl RelayCall<'_> {
    async fn record(&self, status: &str, status_code: u16) {
        let _ = self
            .control
            .record_relay_usage(&Usage {
                token_id: &self.token.id,
                request_id: self.request_id,
                status,
                status_code,
                latency_ms: latency_ms(self.started),
                client_ip: self.client_ip,
                user_agent: self.user_agent,
            })
            .await;
    }

    fn owned(&self) -> OwnedCall {
        OwnedCall {
            control: self.control.clone(),
            token_id: self.token.id.clone(),
            request_id: self.request_id.map(str::to_owned),
            client_ip: self.client_ip.to_owned(),
            user_agent: self.user_agent.to_owned(),
            started: self.started,
        }
    }

    /// Legacy `forwardToBifrost`: the body to the sidecar's chat endpoint;
    /// a failed answer is normalized to the legacy error body. A streamed
    /// answer is logged when its body ends; with `cooldown_base` (the `auto`
    /// backend) a failed stream also starts the sidecar's failure cooldown.
    async fn forward(
        &self,
        state: &ProxyState,
        config: &BifrostConfig,
        body: &Value,
        manifest_url: &str,
        cooldown_base: Option<&str>,
    ) -> Result<Response, SidecarFailure> {
        let wants_stream =
            body.get("stream").and_then(Value::as_bool) == Some(true) && config.streaming;
        let mut request = state
            .client
            .post(format!("{}/v1/chat/completions", config.base_url))
            .timeout(Duration::from_millis(config.timeout_ms))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-relay-token-id", &self.token.id)
            .header("x-relay-client-ip", self.client_ip)
            .body(body.to_string());
        if let Ok(value) = HeaderValue::from_str(manifest_url) {
            request = request.header(MANIFEST_HEADER, value);
        }
        if let Some(request_id) = self.request_id {
            request = request.header("x-request-id", request_id);
        }
        if let Some(key) = &config.api_key {
            request = request.bearer_auth(key);
        }
        let upstream = request.send().await.map_err(|error| {
            if error.is_timeout() {
                SidecarFailure::Timeout(config.timeout_ms)
            } else {
                SidecarFailure::Unreachable(error.to_string())
            }
        })?;
        let status =
            StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let mut headers = forwarded_headers(upstream.headers());
        headers.insert("x-routed-by", HeaderValue::from_static("bifrost"));
        headers.insert("x-routing-backend", HeaderValue::from_static("bifrost"));
        if let Ok(value) = HeaderValue::from_str(&format!("{}...", self.token.token_prefix)) {
            headers.insert("x-relay-token", value);
        }
        if !status.is_success() {
            let retry_after = upstream
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok())
                .filter(|seconds| *seconds > 0);
            let text = upstream.text().await.unwrap_or_default();
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|body| {
                    body.pointer("/error/message")
                        .or_else(|| body.get("message"))
                        .or_else(|| body.get("error"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    if text.trim().is_empty() {
                        format!("Upstream error: {}", status.as_u16())
                    } else {
                        text
                    }
                });
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            if let Some(seconds) = retry_after {
                headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
            }
            self.record("error", status.as_u16()).await;
            let mut response = relay_error(status, &message);
            *response.headers_mut() = headers;
            return Ok(response);
        }
        if !wants_stream {
            let content_type = upstream
                .headers()
                .get(header::CONTENT_TYPE)
                .cloned()
                .unwrap_or_else(|| HeaderValue::from_static("application/json"));
            headers.insert(header::CONTENT_TYPE, content_type);
        }
        let body = if wants_stream {
            let call = self.owned();
            let cooldown_base = cooldown_base.map(str::to_owned);
            let upstream_status = status.as_u16();
            let stream = finalized_stream(
                upstream.bytes_stream(),
                reqwest::Error::is_timeout,
                move |end| {
                    let (failed, status_code) = match end {
                        StreamEnd::Done => (false, upstream_status),
                        StreamEnd::Failed { timeout: true } => (true, 504),
                        StreamEnd::Failed { timeout: false } | StreamEnd::Dropped => {
                            (true, upstream_status)
                        }
                    };
                    if let (true, Some(base_url)) = (failed, cooldown_base.as_deref()) {
                        record_bifrost_failure(base_url, unix_time_ms().unwrap_or_default());
                    }
                    let status = if failed || status_code >= 500 {
                        "error"
                    } else {
                        "success"
                    };
                    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                        runtime.spawn(async move { call.record(status, status_code).await });
                    }
                },
            );
            axum::body::Body::from_stream(stream)
        } else {
            self.record(
                if status.as_u16() < 500 {
                    "success"
                } else {
                    "error"
                },
                status.as_u16(),
            )
            .await;
            axum::body::Body::from_stream(upstream.bytes_stream())
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        Ok(response)
    }
}

/// The checks both relay routes run before routing (legacy steps 1 and 2):
/// the token, its expiry, the IP and token limits.
async fn admit(
    state: &ProxyState,
    headers: &HeaderMap,
    started: Instant,
) -> Result<(ControlPlane, RelayToken), Box<Response>> {
    let Some(control) = state.control_plane.clone() else {
        return Err(Box::new(crate::error(
            StatusCode::NOT_FOUND,
            "Management API is disabled",
        )));
    };
    let Some(raw) = extract_token(headers) else {
        return Err(Box::new(relay_error(
            StatusCode::UNAUTHORIZED,
            "Missing relay token",
        )));
    };
    let token = match control.relay_token_by_hash(&sha256_hex(&raw)).await {
        Ok(Some(token)) => token,
        Ok(None) => {
            // Legacy `recordRelayUsage("unknown", { status: "auth_failed" })`.
            let ip = client_ip(headers);
            let user_agent = forensic(header_str(headers, "user-agent"));
            let _ = control
                .record_relay_usage(&Usage {
                    token_id: "unknown",
                    request_id: header_str(headers, "x-request-id").filter(|id| !id.is_empty()),
                    status: "auth_failed",
                    status_code: 401,
                    latency_ms: latency_ms(started),
                    client_ip: &ip,
                    user_agent: &user_agent,
                })
                .await;
            return Err(Box::new(relay_error(
                StatusCode::UNAUTHORIZED,
                "Invalid relay token",
            )));
        }
        Err(_) => return Err(Box::new(unavailable())),
    };
    let now = now_secs().map_err(|_| Box::new(unavailable()))?;
    if token
        .expires_at
        .is_some_and(|expiry| expiry != 0 && now > expiry)
    {
        return Err(Box::new(relay_error(
            StatusCode::UNAUTHORIZED,
            "Relay token expired",
        )));
    }
    let ip = client_ip(headers);
    let user_agent = forensic(header_str(headers, "user-agent"));
    let call = RelayCall {
        control: &control,
        token: &token,
        request_id: header_str(headers, "x-request-id").filter(|id| !id.is_empty()),
        client_ip: &ip,
        user_agent: &user_agent,
        started,
    };
    if let Some(reset) = ip_rate_check(&token.id, &ip, now) {
        call.record("rate_limited", 429).await;
        let response = relay_error(StatusCode::TOO_MANY_REQUESTS, "Per-IP rate limit exceeded");
        let response = with_header(response, "retry-after", &reset.to_string());
        return Err(Box::new(with_header(response, "x-ratelimit-scope", "ip")));
    }
    match control.relay_rate_check(&token).await {
        Ok(None) => {}
        Ok(Some(reset)) => {
            call.record("rate_limited", 429).await;
            let response = relay_error(StatusCode::TOO_MANY_REQUESTS, "Rate limit exceeded");
            let response = with_header(response, "retry-after", &reset.to_string());
            return Err(Box::new(with_header(
                response,
                "x-ratelimit-remaining",
                "0",
            )));
        }
        Err(_) => return Err(Box::new(unavailable())),
    }
    Ok((control, token))
}

/// Legacy relay injection guard and allowed-model check on a parsed body.
async fn body_checks(call: &RelayCall<'_>, body: &Value) -> Option<Response> {
    let settings = call.control.guardrail_settings().await;
    let decision = crate::guardrail_filters::evaluate_injection(
        body,
        settings.injection_guard_mode(),
        crate::guardrail_filters::block_threshold(),
    );
    if decision.blocked {
        call.record("error", 400).await;
        let mut payload = relay_error_body(
            StatusCode::BAD_REQUEST,
            "Request blocked: potential prompt injection detected",
        );
        payload["detections"] = json!(decision.detections.len());
        return Some((StatusCode::BAD_REQUEST, Json(payload)).into_response());
    }
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !call.token.model_allowed(model) {
        return Some(relay_error(
            StatusCode::FORBIDDEN,
            &format!("Model \"{model}\" not allowed by this relay token"),
        ));
    }
    None
}

/// JavaScript truthiness of a parsed body.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// `POST /v1/relay/chat/completions` (legacy `postHandler`).
pub async fn chat_completions(State(state): State<ProxyState>, request: Request) -> Response {
    let started = Instant::now();
    let (parts, body) = request.into_parts();
    let (control, token) = match admit(&state, &parts.headers, started).await {
        Ok(admitted) => admitted,
        Err(refusal) => return *refusal,
    };
    let Ok(bytes) = to_bytes(body, MAX_BODY).await else {
        return relay_error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let ip = client_ip(&parts.headers);
    let user_agent = forensic(header_str(&parts.headers, "user-agent"));
    let call = RelayCall {
        control: &control,
        token: &token,
        request_id: header_str(&parts.headers, "x-request-id").filter(|id| !id.is_empty()),
        client_ip: &ip,
        user_agent: &user_agent,
        started,
    };
    let parsed = serde_json::from_slice::<Value>(&bytes).ok().filter(truthy);
    if let Some(body) = &parsed {
        if let Some(refusal) = body_checks(&call, body).await {
            return refusal;
        }
    }
    let config = bifrost_config();
    let backend = routing_backend(config.as_ref());
    let model = parsed
        .as_ref()
        .and_then(|body| body.get("model"))
        .and_then(Value::as_str);
    let (try_bifrost, mut fallback) = bifrost_decision(backend, config.as_ref(), model);
    let mut fallback_detail = fallback.map(str::to_owned);
    if let (true, Some(config)) = (try_bifrost, config.as_ref()) {
        let now_ms = unix_time_ms().unwrap_or_default();
        match active_cooldown(&config.base_url, now_ms).filter(|_| backend == Backend::Auto) {
            Some(remaining) => {
                fallback = Some("bifrost-cooldown");
                fallback_detail = Some(format!("bifrost-cooldown; remaining={remaining}"));
            }
            None => {
                let body = parsed.clone().unwrap_or(Value::Null);
                let manifest = manifest_url(&parts.headers, &parts.uri);
                let cooldown_base = (backend == Backend::Auto).then_some(config.base_url.as_str());
                match call
                    .forward(&state, config, &body, &manifest, cooldown_base)
                    .await
                {
                    Ok(response) => {
                        clear_bifrost_failure(&config.base_url);
                        return response;
                    }
                    Err(failure) if backend == Backend::Bifrost => {
                        call.record("error", 502).await;
                        return with_header(
                            relay_error(StatusCode::BAD_GATEWAY, &failure.message()),
                            "x-bifrost-fallback",
                            FALLBACK_PATH,
                        );
                    }
                    Err(_) => {
                        record_bifrost_failure(&config.base_url, now_ms);
                        fallback = Some("bifrost-error");
                        fallback_detail = Some("bifrost-error".to_owned());
                    }
                }
            }
        }
    }
    // The native chat path, as the client key the token is bound to: the
    // relay credentials are removed and the in-process principal set.
    let mut inner = Request::new(axum::body::Body::from(bytes));
    *inner.method_mut() = axum::http::Method::POST;
    *inner.uri_mut() = axum::http::Uri::from_static("/v1/chat/completions");
    let mut headers = parts.headers.clone();
    for name in [
        "authorization",
        "x-relay-token",
        "x-api-key",
        "x-goog-api-key",
    ] {
        headers.remove(name);
    }
    *inner.headers_mut() = headers;
    inner
        .extensions_mut()
        .insert(super::batches_api::BatchPrincipal(Arc::from(
            token.client_key_id.as_str(),
        )));
    let response = crate::chat(State(state.clone()), inner).await;
    let status = response.status().as_u16();
    call.record(if status < 500 { "success" } else { "error" }, status)
        .await;
    let response = with_header(
        response,
        "x-relay-token",
        &format!("{}...", token.token_prefix),
    );
    let mut response = with_header(response, "x-routing-backend", "ts");
    if backend == Backend::Auto && config.as_ref().is_some_and(|config| config.enabled) {
        let detail = fallback_detail.unwrap_or_else(|| "bifrost".to_owned());
        response = with_header(response, "x-routing-fallback", &detail);
        if let Some(code) = fallback {
            response = with_header(response, "x-routing-fallback-reason", code);
        }
    }
    response
}

/// Legacy `BifrostRequestSchema`: a model and a non-empty message list.
fn sidecar_body_issue(body: &Value) -> Option<&'static str> {
    let Some(object) = body.as_object() else {
        return Some("Invalid request body");
    };
    match object.get("model") {
        Some(Value::String(model)) if model.is_empty() => return Some("model is required"),
        Some(Value::String(_)) => {}
        _ => return Some("Invalid request body"),
    }
    match object.get("messages") {
        Some(Value::Array(messages)) if messages.is_empty() => {
            return Some("messages must be a non-empty array")
        }
        Some(Value::Array(_)) => {}
        _ => return Some("Invalid request body"),
    }
    match object.get("stream") {
        None | Some(Value::Bool(_)) => None,
        Some(_) => Some("Invalid request body"),
    }
}

/// `POST /v1/relay/chat/completions/bifrost` (legacy sidecar route): the
/// relay checks, then the sidecar only; a missing, disabled or failed
/// sidecar names the native relay route in `X-Bifrost-Fallback`.
pub async fn bifrost_chat_completions(
    State(state): State<ProxyState>,
    request: Request,
) -> Response {
    let started = Instant::now();
    let fallback = |response: Response| with_header(response, "x-bifrost-fallback", FALLBACK_PATH);
    let enabled = env("BIFROST_ENABLED").as_deref() != Some("0");
    if !enabled {
        let response = fallback(relay_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bifrost sidecar disabled via BIFROST_ENABLED=0. Use /api/v1/relay/chat/completions for the TS path.",
        ));
        return with_header(response, "x-bifrost-killswitch", "BIFROST_ENABLED=0");
    }
    let Some(config) = bifrost_config() else {
        return fallback(relay_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bifrost sidecar not configured. Set BIFROST_BASE_URL or use /api/v1/relay/chat/completions for the TS path.",
        ));
    };
    let (parts, body) = request.into_parts();
    let (control, token) = match admit(&state, &parts.headers, started).await {
        Ok(admitted) => admitted,
        Err(refusal) => return *refusal,
    };
    let parsed = match to_bytes(body, MAX_BODY).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok().filter(truthy),
        Err(_) => None,
    };
    let Some(body) = parsed else {
        return relay_error(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    if let Some(issue) = sidecar_body_issue(&body) {
        return relay_error(StatusCode::BAD_REQUEST, issue);
    }
    let ip = client_ip(&parts.headers);
    let user_agent = forensic(header_str(&parts.headers, "user-agent"));
    let call = RelayCall {
        control: &control,
        token: &token,
        request_id: header_str(&parts.headers, "x-request-id").filter(|id| !id.is_empty()),
        client_ip: &ip,
        user_agent: &user_agent,
        started,
    };
    if let Some(refusal) = body_checks(&call, &body).await {
        return refusal;
    }
    let manifest = manifest_url(&parts.headers, &parts.uri);
    match call.forward(&state, &config, &body, &manifest, None).await {
        Ok(mut response) => {
            response.headers_mut().remove("x-routing-backend");
            response
        }
        Err(failure) => {
            let status = match failure {
                SidecarFailure::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
                SidecarFailure::Unreachable(_) => StatusCode::BAD_GATEWAY,
            };
            fallback(relay_error(status, &failure.message()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(allowed: &str) -> RelayToken {
        RelayToken {
            id: "rl_1".into(),
            name: "t".into(),
            token_prefix: "rl_abc".into(),
            description: String::new(),
            combo_id: None,
            allowed_models: allowed.into(),
            max_tokens_per_request: 1,
            max_requests_per_minute: 1,
            max_requests_per_day: 1,
            max_cost_per_day: 0.0,
            enabled: true,
            created_at: 0,
            updated_at: 0,
            expires_at: None,
            last_used_at: None,
            client_key_id: "key".into(),
        }
    }

    #[test]
    fn allowed_models_follow_the_legacy_patterns() {
        assert!(token("[]").model_allowed("anything"));
        assert!(token(r#"["*"]"#).model_allowed("anything"));
        assert!(token(r#"["claude-*"]"#).model_allowed("claude-3"));
        assert!(!token(r#"["claude-*"]"#).model_allowed("gpt-4o"));
        assert!(token(r#"["gpt-4o"]"#).model_allowed("gpt-4o"));
        assert!(!token(r#"["gpt-4o"]"#).model_allowed("gpt-4o-mini"));
        assert!(!token(r#"["gpt-4o"]"#).model_allowed(""));
    }

    #[test]
    fn tokens_come_from_a_bearer_or_the_relay_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(extract_token(&headers), None);
        headers.insert("x-relay-token", HeaderValue::from_static("relay_x"));
        assert_eq!(extract_token(&headers).as_deref(), Some("relay_x"));
        headers.insert("authorization", HeaderValue::from_static("bearer  relay_y"));
        assert_eq!(extract_token(&headers).as_deref(), Some("relay_y"));
    }

    #[test]
    fn forensic_headers_are_sanitized_like_the_legacy() {
        assert_eq!(forensic(None), "unknown");
        assert_eq!(forensic(Some("")), "unknown");
        assert_eq!(forensic(Some("a\r\n\nb")), "a b");
        assert_eq!(forensic(Some(&"x".repeat(300))).len(), 256);
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static(" 1.2.3.4 , 5.6.7.8"),
        );
        headers.insert("x-real-ip", HeaderValue::from_static("9.9.9.9"));
        assert_eq!(client_ip(&headers), "1.2.3.4");
        headers.remove("x-forwarded-for");
        assert_eq!(client_ip(&headers), "9.9.9.9");
    }

    #[test]
    fn the_ip_window_admits_thirty_requests_per_minute() {
        for _ in 0..30 {
            assert_eq!(ip_rate_check("ip-test", "1.1.1.1", 120), None);
        }
        assert_eq!(ip_rate_check("ip-test", "1.1.1.1", 125), Some(55));
        assert_eq!(ip_rate_check("ip-test", "2.2.2.2", 125), None);
        assert_eq!(ip_rate_check("ip-test", "1.1.1.1", 180), None);
    }

    #[test]
    fn sidecar_eligibility_comes_from_the_legacy_manifest() {
        let table = sidecar();
        assert!(table.providers.len() > 100);
        let eligible = table
            .providers
            .iter()
            .find(|(_, eligible)| **eligible)
            .map(|(id, _)| id.clone())
            .unwrap();
        assert_eq!(
            sidecar_eligible(Some(&format!("{eligible}/some-model"))),
            Some(true)
        );
        assert_eq!(sidecar_eligible(Some("no-such-provider-model-xyz")), None);
        assert_eq!(sidecar_eligible(None), None);
        let config = BifrostConfig {
            base_url: "http://127.0.0.1:1".into(),
            api_key: None,
            timeout_ms: 1,
            streaming: true,
            enabled: true,
        };
        assert_eq!(
            bifrost_decision(Backend::Native, Some(&config), None),
            (false, None)
        );
        assert_eq!(
            bifrost_decision(Backend::Bifrost, Some(&config), None),
            (true, None)
        );
        assert_eq!(
            bifrost_decision(
                Backend::Auto,
                Some(&config),
                Some("no-such-provider-model-xyz")
            ),
            (false, Some("bifrost-provider-unknown"))
        );
        assert_eq!(bifrost_decision(Backend::Auto, None, None), (false, None));
    }

    #[test]
    fn token_inputs_follow_the_legacy_schemas() {
        let create = |body: Value| parse_input(&body, true).map(|input| input.name);
        assert_eq!(
            create(json!({"name":" Edge ","clientKeyId":"key"})),
            Ok(Some("Edge".into()))
        );
        assert_eq!(
            create(json!({"name":"Edge"})),
            Err("clientKeyId is required")
        );
        assert_eq!(
            create(json!({"clientKeyId":"key"})),
            Err("name is required")
        );
        assert!(create(json!({"name":"e","clientKeyId":"k","maxRequestsPerMinute":0})).is_err());
        assert!(create(json!({"name":"e","clientKeyId":"k","allowedModels":[" "]})).is_err());
        assert!(parse_input(&json!({}), false).is_err());
        assert_eq!(
            parse_input(&json!({"enabled":false}), false).map(|input| input.enabled),
            Ok(Some(false))
        );
    }

    #[test]
    fn sidecar_bodies_need_a_model_and_messages() {
        assert_eq!(
            sidecar_body_issue(&json!({"model":"m","messages":[{}]})),
            None
        );
        assert_eq!(
            sidecar_body_issue(&json!({"model":"","messages":[{}]})),
            Some("model is required")
        );
        assert_eq!(
            sidecar_body_issue(&json!({"model":"m","messages":[]})),
            Some("messages must be a non-empty array")
        );
        assert_eq!(
            sidecar_body_issue(&json!({"model":"m","messages":[{}],"stream":"yes"})),
            Some("Invalid request body")
        );
    }

    type Ends = Arc<StdMutex<Vec<StreamEnd>>>;

    fn io_timeout(error: &std::io::Error) -> bool {
        error.kind() == std::io::ErrorKind::TimedOut
    }

    fn recorder() -> (Ends, impl FnOnce(StreamEnd) + Send + 'static) {
        let ends: Ends = Arc::new(StdMutex::new(Vec::new()));
        let sink = ends.clone();
        (ends, move |end| sink.lock().unwrap().push(end))
    }

    fn chunks(
        items: Vec<Result<&'static str, std::io::ErrorKind>>,
    ) -> impl futures_util::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send + 'static
    {
        futures_util::stream::iter(items.into_iter().map(|item| {
            item.map(|text| bytes::Bytes::from_static(text.as_bytes()))
                .map_err(std::io::Error::from)
        }))
    }

    #[tokio::test]
    async fn a_streamed_answer_is_finalized_when_its_body_ends() {
        let (ends, finish) = recorder();
        let mut stream = Box::pin(finalized_stream(
            chunks(vec![Ok("a"), Ok("b")]),
            io_timeout,
            finish,
        ));
        assert_eq!(
            futures_util::StreamExt::next(&mut stream)
                .await
                .unwrap()
                .unwrap(),
            "a"
        );
        assert!(ends.lock().unwrap().is_empty());
        assert_eq!(
            futures_util::StreamExt::next(&mut stream)
                .await
                .unwrap()
                .unwrap(),
            "b"
        );
        assert!(futures_util::StreamExt::next(&mut stream).await.is_none());
        assert_eq!(*ends.lock().unwrap(), vec![StreamEnd::Done]);
        drop(stream);
        assert_eq!(*ends.lock().unwrap(), vec![StreamEnd::Done]);
    }

    #[tokio::test]
    async fn a_failed_or_dropped_stream_is_finalized_once() {
        let (ends, finish) = recorder();
        let mut stream = Box::pin(finalized_stream(
            chunks(vec![Ok("a"), Err(std::io::ErrorKind::TimedOut), Ok("b")]),
            io_timeout,
            finish,
        ));
        assert!(futures_util::StreamExt::next(&mut stream)
            .await
            .unwrap()
            .is_ok());
        assert!(futures_util::StreamExt::next(&mut stream)
            .await
            .unwrap()
            .is_err());
        assert!(futures_util::StreamExt::next(&mut stream).await.is_none());
        drop(stream);
        assert_eq!(
            *ends.lock().unwrap(),
            vec![StreamEnd::Failed { timeout: true }]
        );

        let (ends, finish) = recorder();
        let stream = finalized_stream(
            chunks(vec![Err(std::io::ErrorKind::ConnectionReset)]),
            io_timeout,
            finish,
        );
        let collected: Vec<_> = futures_util::StreamExt::collect(stream).await;
        assert_eq!(collected.len(), 1);
        assert_eq!(
            *ends.lock().unwrap(),
            vec![StreamEnd::Failed { timeout: false }]
        );

        let (ends, finish) = recorder();
        let mut stream = Box::pin(finalized_stream(
            chunks(vec![Ok("a"), Ok("b")]),
            io_timeout,
            finish,
        ));
        assert!(futures_util::StreamExt::next(&mut stream).await.is_some());
        drop(stream);
        assert_eq!(*ends.lock().unwrap(), vec![StreamEnd::Dropped]);
    }

    #[test]
    fn the_manifest_url_follows_the_request_origin() {
        if std::env::var_os("OMNIROUTE_PROVIDER_MANIFEST_URL").is_some() {
            return;
        }
        let uri: axum::http::Uri = "/v1/relay/chat/completions".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("router.example:20128"));
        assert_eq!(
            manifest_url(&headers, &uri),
            "http://router.example:20128/api/v1/provider-plugin-manifest"
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert_eq!(
            manifest_url(&headers, &uri),
            "https://router.example:20128/api/v1/provider-plugin-manifest"
        );
        let absolute: axum::http::Uri = "http://h2.example/v1/relay/chat/completions"
            .parse()
            .unwrap();
        assert_eq!(
            manifest_url(&HeaderMap::new(), &absolute),
            "http://h2.example/api/v1/provider-plugin-manifest"
        );
    }
}
