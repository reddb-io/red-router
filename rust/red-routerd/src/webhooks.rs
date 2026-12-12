//! Event webhooks: the legacy `src/lib/db/webhooks.ts`,
//! `src/lib/db/webhookDeliveries.ts`, `src/lib/webhookDispatcher.ts` and the
//! `/api/webhooks` routes, on the SQLite store like the request log.
//!
//! Ported: the Slack, Discord and Telegram kinds (one unsigned attempt with
//! the legacy message bodies of `webhook_integrations`; a Telegram webhook
//! keeps its chat id in `url` and its bot token in encrypted metadata), the
//! `custom` kind (a JSON `{event, timestamp, data}` body signed
//! with `X-Webhook-Signature: sha256=<HMAC-SHA256 hex>`, retried three times
//! after a 5xx or a network failure with 1, 2 and 4 s waits), the delivery
//! history (the newest 100 per webhook), the failure counter that disables a
//! webhook after 10 failures in a row, test pings and the
//! `connection.unavailable`, `provider.circuit_open`,
//! `provider.circuit_closed`, `request.completed`, `request.failed`,
//! `quota.low`, `budget.warning` and `quota.exceeded` (from the quota pools)
//! events. Not yet ported: the proxy events.
//!
//! Narrower than the legacy on purpose: the secret is stored encrypted and
//! never read back (the legacy lists its first ten characters), and a
//! redirect is not followed (the legacy follows three, revalidating each).

use super::*;
use crate::storage::Database;
use crate::usage_store::UsageRow;
use std::net::{IpAddr, SocketAddr};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_webhooks (id TEXT PRIMARY KEY, url TEXT NOT NULL, events_json TEXT NOT NULL, secret_ciphertext TEXT NOT NULL, enabled BIGINT NOT NULL, description TEXT NOT NULL, kind TEXT NOT NULL, created_at_unix_ms BIGINT NOT NULL, last_triggered_at_unix_ms BIGINT, last_status BIGINT, failure_count BIGINT NOT NULL)";
pub(crate) const CREATE_DELIVERIES: &str = "CREATE TABLE IF NOT EXISTS redrouter_webhook_deliveries (id TEXT PRIMARY KEY, webhook_id TEXT NOT NULL, event_type TEXT NOT NULL, status TEXT NOT NULL, http_status BIGINT, latency_ms BIGINT NOT NULL, error TEXT, payload_snapshot TEXT, created_at_unix_ms BIGINT NOT NULL)";
pub(crate) const CREATE_DELIVERIES_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_webhook_deliveries_webhook_time ON redrouter_webhook_deliveries (webhook_id, created_at_unix_ms DESC)";

pub(crate) const CREATE_METADATA: &str = "CREATE TABLE IF NOT EXISTS redrouter_webhook_metadata (webhook_id TEXT PRIMARY KEY, metadata_ciphertext TEXT NOT NULL)";

/// Tables shared by Postgres and remote RedDB. The SQLite schema also
/// carries its own FTS index and local insertion sequences.
pub(crate) const PORTABLE_SCHEMA: &[&str] = &[
    CREATE,
    CREATE_DELIVERIES,
    CREATE_DELIVERIES_INDEX,
    CREATE_METADATA,
    super::skill_registry::CREATE_PORTABLE,
    super::skill_registry::CREATE_KEY_INDEX,
    super::skill_registry::CREATE_EXECUTIONS_PORTABLE,
    super::skill_registry::CREATE_EXECUTIONS_INDEX,
    super::memories::CREATE_PORTABLE,
    super::memories::CREATE_KEY_INDEX,
    super::memories::CREATE_CREATED_INDEX,
];

const SELECT: &str = "SELECT id, url, events_json, secret_ciphertext, enabled, description, kind, created_at_unix_ms, last_triggered_at_unix_ms, last_status, failure_count FROM redrouter_webhooks";

/// Legacy `WEBHOOK_EVENT_VALUES`.
pub(crate) const EVENTS: [&str; 11] = [
    "request.completed",
    "request.failed",
    "quota.exceeded",
    "budget.warning",
    "provider.circuit_open",
    "provider.circuit_closed",
    "connection.unavailable",
    "quota.low",
    "proxy.set_aside",
    "proxy.pool.exhausted",
    "test.ping",
];
/// Legacy `MAX_DELIVERIES_PER_WEBHOOK`.
const MAX_DELIVERIES_PER_WEBHOOK: i64 = 100;
/// Legacy `disableWebhooksWithHighFailures(10)`.
const DISABLE_AFTER_FAILURES: i64 = 10;
/// Legacy `deliverWebhook` `maxRetries`.
const MAX_RETRIES: u32 = 3;
const TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = "OmniRoute-Webhook/1.0";
/// Legacy test route `MAX_RESPONSE_BODY`.
const MAX_RESPONSE_BODY: usize = 2048;
/// Legacy `payloadSnapshot` cut.
const MAX_SNAPSHOT: usize = 2000;
/// Legacy `ALERT_DEDUP_WINDOW_MS` and `MAX_TRACKED_KEYS`.
const ALERT_DEDUP_WINDOW_MS: i64 = 5 * 60_000;
const MAX_TRACKED_KEYS: usize = 2_000;
/// Legacy `QUOTA_LOW_THRESHOLD_PCT` and `QUOTA_LOW_REARM_PCT`.
const QUOTA_LOW_THRESHOLD_PCT: f64 = 10.0;
const QUOTA_LOW_REARM_PCT: f64 = 15.0;
const BLOCKED: &str = "Blocked private or invalid webhook URL";
/// Legacy Telegram failures (dispatch and test route).
const MISSING_BOT_TOKEN: &str = "Missing Telegram botToken in metadata";
const INVALID_BOT_TOKEN: &str = "Invalid Telegram bot token format (expected <id>:<secret>)";

/// The events the enabled webhooks subscribe to. A request event checks it
/// before any store read; every webhook change bumps the generation, so a
/// load that raced a change is not cached.
#[derive(Default)]
pub(crate) struct Subscriptions {
    generation: u64,
    events: Option<Arc<[String]>>,
}

/// A percentage from parts per million, whole numbers without a fraction
/// like the legacy JSON.
fn percentage_value(ppm: i64) -> serde_json::Value {
    if ppm % 10_000 == 0 {
        serde_json::Value::from(ppm / 10_000)
    } else {
        serde_json::Value::from(ppm as f64 / 10_000.0)
    }
}

/// A number as `JSON.stringify` writes it: whole values without a fraction.
pub(crate) fn js_number_value(value: f64) -> serde_json::Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        serde_json::Value::from(value as i64)
    } else {
        serde_json::Value::from(value)
    }
}

/// Legacy `budget.warning` data, in its key order.
fn budget_warning_data(alert: &crate::shared_budget::SoftAlert) -> String {
    ordered_object(&[
        (
            "budgetId",
            serde_json::Value::from(alert.budget_id.as_str()),
        ),
        (
            "budgetName",
            serde_json::Value::from(alert.budget_name.as_str()),
        ),
        ("scopeType", serde_json::Value::from("tenant")),
        (
            "scopeValue",
            serde_json::Value::from(alert.tenant_id.as_str()),
        ),
        ("spentUsd", js_number_value(alert.spent_usd)),
        ("softUsd", js_number_value(alert.soft_usd)),
        ("maxUsd", js_number_value(alert.max_usd)),
        ("duration", serde_json::Value::from(alert.duration.as_str())),
        (
            "windowStart",
            serde_json::Value::from(iso_timestamp(alert.window_start_unix_ms)),
        ),
        (
            "resetAt",
            alert
                .reset_at_unix_ms
                .map_or(serde_json::Value::Null, |reset| {
                    serde_json::Value::from(iso_timestamp(reset))
                }),
        ),
    ])
}

/// Legacy `request.completed` from the combo loop.
pub(crate) struct RequestCompleted {
    pub(crate) combo: String,
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) account_id: String,
    pub(crate) latency_ms: u64,
    pub(crate) fallback_count: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookInput {
    pub url: Option<String>,
    pub events: Option<Vec<String>>,
    pub secret: Option<String>,
    pub description: Option<String>,
    pub enabled: Option<bool>,
    pub kind: Option<String>,
    /// Legacy `metadata`, stored encrypted (a Telegram `botToken`).
    pub metadata: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebhookView {
    pub id: String,
    pub url: String,
    pub events: Vec<String>,
    pub has_secret: bool,
    /// Whether encrypted metadata is stored; it is never read back.
    pub has_metadata: bool,
    pub enabled: bool,
    pub description: String,
    pub kind: String,
    pub created_at_unix_ms: i64,
    pub last_triggered_at_unix_ms: Option<i64>,
    pub last_status: Option<i64>,
    pub failure_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliveryView {
    pub id: String,
    pub webhook_id: String,
    pub event_type: String,
    pub status: String,
    pub http_status: Option<i64>,
    pub latency_ms: i64,
    pub error: Option<String>,
    pub created_at_unix_ms: i64,
}

#[derive(Debug, Serialize)]
pub struct TestResult {
    pub delivered: bool,
    pub status: u16,
    pub latency_ms: i64,
    pub payload_sent: serde_json::Value,
    pub response_body: String,
    pub error: Option<&'static str>,
}

struct Stored {
    view: WebhookView,
    secret_ciphertext: String,
}

fn stored(
    row: &UsageRow,
    metadata: &std::collections::HashSet<String>,
) -> Result<Stored, &'static str> {
    let invalid = |_| "invalid webhook record";
    let events: Vec<String> =
        serde_json::from_str(&row.get::<String>("events_json").map_err(invalid)?)
            .map_err(|_| "invalid webhook record")?;
    let secret_ciphertext: String = row.get("secret_ciphertext").map_err(invalid)?;
    let id: String = row.get("id").map_err(invalid)?;
    Ok(Stored {
        view: WebhookView {
            has_metadata: metadata.contains(&id),
            id,
            url: row.get("url").map_err(invalid)?,
            events,
            has_secret: !secret_ciphertext.is_empty(),
            enabled: row.get::<i64>("enabled").map_err(invalid)? != 0,
            description: row.get("description").map_err(invalid)?,
            kind: row.get("kind").map_err(invalid)?,
            created_at_unix_ms: row.get("created_at_unix_ms").map_err(invalid)?,
            last_triggered_at_unix_ms: row.get("last_triggered_at_unix_ms").map_err(invalid)?,
            last_status: row.get("last_status").map_err(invalid)?,
            failure_count: row.get("failure_count").map_err(invalid)?,
        },
        secret_ciphertext,
    })
}

async fn metadata_ids(
    session: &mut UsageSession,
) -> Result<std::collections::HashSet<String>, &'static str> {
    UsageQuery::dashboard("SELECT webhook_id FROM redrouter_webhook_metadata")
        .fetch_all(session)
        .await?
        .iter()
        .map(|row| row.get("webhook_id"))
        .collect()
}

async fn list(pool: &Database, enabled_only: bool) -> Result<Vec<Stored>, &'static str> {
    let sql = format!(
        "{SELECT}{} ORDER BY created_at_unix_ms DESC, id ASC",
        if enabled_only {
            " WHERE enabled = 1"
        } else {
            ""
        }
    );
    let mut session = UsageSession::read(pool).await?;
    let rows = UsageQuery::dashboard(sql).fetch_all(&mut session).await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let metadata = metadata_ids(&mut session).await?;
    rows.iter().map(|row| stored(row, &metadata)).collect()
}

async fn get(pool: &Database, id: &str) -> Result<Option<Stored>, &'static str> {
    let mut session = UsageSession::read(pool).await?;
    let Some(row) = UsageQuery::dashboard(format!("{SELECT} WHERE id = $1"))
        .bind(id)
        .fetch_optional(&mut session)
        .await?
    else {
        return Ok(None);
    };
    stored(&row, &metadata_ids(&mut session).await?).map(Some)
}

async fn upsert(pool: &Database, webhook: &Stored) -> Result<(), &'static str> {
    let view = &webhook.view;
    UsageQuery::dashboard("INSERT INTO redrouter_webhooks (id, url, events_json, secret_ciphertext, enabled, description, kind, created_at_unix_ms, last_triggered_at_unix_ms, last_status, failure_count) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT (id) DO UPDATE SET url = $2, events_json = $3, secret_ciphertext = $4, enabled = $5, description = $6, kind = $7")
        .bind(&view.id)
        .bind(&view.url)
        .bind(serde_json::to_string(&view.events).map_err(|_| "invalid webhook events")?)
        .bind(&webhook.secret_ciphertext)
        .bind(i64::from(view.enabled))
        .bind(&view.description)
        .bind(&view.kind)
        .bind(view.created_at_unix_ms)
        .bind(view.last_triggered_at_unix_ms)
        .bind(view.last_status)
        .bind(view.failure_count)
        .execute(&mut UsageSession::read(pool).await?)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write webhook")
}

/// Legacy `recordWebhookDelivery`: a success resets the failure counter, a
/// failure adds one.
async fn record_result(
    pool: &Database,
    id: &str,
    status: u16,
    success: bool,
    now: i64,
) -> Result<(), &'static str> {
    let counter = if success { "0" } else { "failure_count + 1" };
    UsageQuery::dashboard(format!("UPDATE redrouter_webhooks SET last_triggered_at_unix_ms = $1, last_status = $2, failure_count = {counter} WHERE id = $3"))
        .bind(now)
        .bind(i64::from(status))
        .bind(id)
        .execute(&mut UsageSession::read(pool).await?)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write webhook")
}

/// Legacy `insertDelivery`: keeps the newest 100 deliveries of a webhook.
async fn insert_delivery(
    pool: &Database,
    delivery: &DeliveryView,
    snapshot: Option<&str>,
) -> Result<(), &'static str> {
    usage_transaction!(pool, async |transaction| {
    UsageQuery::dashboard("INSERT INTO redrouter_webhook_deliveries (id, webhook_id, event_type, status, http_status, latency_ms, error, payload_snapshot, created_at_unix_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(&delivery.id)
        .bind(&delivery.webhook_id)
        .bind(&delivery.event_type)
        .bind(&delivery.status)
        .bind(delivery.http_status)
        .bind(delivery.latency_ms)
        .bind(delivery.error.as_deref())
        .bind(snapshot)
        .bind(delivery.created_at_unix_ms)
        .execute(transaction)
        .await
        .map_err(|_| "cannot write webhook delivery")?;
    let stale = UsageQuery::dashboard("SELECT id FROM redrouter_webhook_deliveries WHERE webhook_id = $1 ORDER BY created_at_unix_ms DESC, id DESC LIMIT 1000 OFFSET $2")
        .bind(&delivery.webhook_id)
        .bind(MAX_DELIVERIES_PER_WEBHOOK)
        .fetch_all(transaction)
        .await?;
    for row in stale {
        UsageQuery::dashboard("DELETE FROM redrouter_webhook_deliveries WHERE webhook_id = $1 AND id = $2")
            .bind(&delivery.webhook_id)
            .bind(row.get::<String>("id")?)
            .execute(transaction)
            .await?;
    }
    Ok(())
    }).await
}

async fn deliveries(
    pool: &Database,
    id: &str,
    limit: i64,
) -> Result<Vec<DeliveryView>, &'static str> {
    let invalid = |_| "invalid webhook delivery";
    UsageQuery::dashboard("SELECT id, webhook_id, event_type, status, http_status, latency_ms, error, created_at_unix_ms FROM redrouter_webhook_deliveries WHERE webhook_id = $1 ORDER BY created_at_unix_ms DESC, id DESC LIMIT $2")
        .bind(id)
        .bind(limit)
        .fetch_all(&mut UsageSession::read(pool).await?)
        .await
        .map_err(|_| "cannot read webhook deliveries")?
        .iter()
        .map(|row| {
            Ok(DeliveryView {
                id: row.get("id").map_err(invalid)?,
                webhook_id: row.get("webhook_id").map_err(invalid)?,
                event_type: row.get("event_type").map_err(invalid)?,
                status: row.get("status").map_err(invalid)?,
                http_status: row.get("http_status").map_err(invalid)?,
                latency_ms: row.get("latency_ms").map_err(invalid)?,
                error: row.get("error").map_err(invalid)?,
                created_at_unix_ms: row.get("created_at_unix_ms").map_err(invalid)?,
            })
        })
        .collect()
}

fn validate_url(url: &str, allow_private: bool) -> Result<(), &'static str> {
    if url.is_empty() || url.chars().count() > 2_000 {
        return Err("invalid webhook URL");
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| "invalid webhook URL")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("invalid webhook URL");
    }
    // A literal address is checked here; a hostname is resolved and checked
    // on every delivery.
    let literal = match parsed.host() {
        Some(url::Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
        _ => None,
    };
    if literal.is_some_and(|ip| !crate::allowed_address(ip, allow_private)) {
        return Err(BLOCKED);
    }
    Ok(())
}

pub(crate) fn validate_events(events: &[String]) -> Result<(), &'static str> {
    if events.len() > 32
        || events
            .iter()
            .any(|event| event != "*" && !EVENTS.contains(&event.as_str()))
    {
        return Err("invalid webhook events");
    }
    Ok(())
}

pub(crate) fn validate_kind(kind: &str) -> Result<(), &'static str> {
    match kind {
        "custom" | "slack" | "discord" | "telegram" => Ok(()),
        _ => Err("invalid webhook kind"),
    }
}

/// The `url` of a webhook: a Telegram webhook keeps its chat id there (the
/// legacy skips the URL check for it), every other kind a checked URL.
pub(crate) fn validate_target(
    kind: &str,
    url: &str,
    allow_private: bool,
) -> Result<(), &'static str> {
    if kind == "telegram" {
        if url.is_empty() || url.chars().count() > 2_000 {
            return Err("invalid webhook URL");
        }
        return Ok(());
    }
    validate_url(url, allow_private)
}

pub(crate) fn validate_metadata(metadata: &BTreeMap<String, String>) -> Result<(), &'static str> {
    if metadata.len() > 16
        || metadata.iter().any(|(key, value)| {
            key.is_empty() || key.chars().count() > 64 || value.chars().count() > 4_096
        })
    {
        return Err("invalid webhook metadata");
    }
    Ok(())
}

pub(crate) fn metadata_aad(id: &str) -> String {
    format!("webhook-metadata:{id}")
}

/// Legacy `whsec_` plus 24 random bytes in hex.
fn generated_secret() -> Result<String, &'static str> {
    let mut bytes = Zeroizing::new([0_u8; 24]);
    getrandom::fill(bytes.as_mut()).map_err(|_| "cannot generate webhook secret")?;
    Ok(format!("whsec_{}", hex::encode(bytes.as_slice())))
}

pub(crate) fn secret_aad(id: &str) -> String {
    format!("webhook:{id}")
}

/// Legacy `signPayload`.
fn signature(body: &[u8], secret: &str) -> String {
    format!(
        "sha256={}",
        hex::encode(crate::audit_export::hmac_sha256(secret.as_bytes(), body))
    )
}

/// The JSON of `fields` in their order (serde_json maps sort their keys, and
/// the legacy body keeps insertion order).
pub(crate) fn ordered_object(fields: &[(&str, serde_json::Value)]) -> String {
    let mut out = String::from("{");
    for (index, (key, value)) in fields.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::Value::from(*key).to_string());
        out.push(':');
        out.push_str(&value.to_string());
    }
    out.push('}');
    out
}

/// Legacy `WebhookPayload` body: `{event, timestamp, data}`.
fn payload_body(event: &str, timestamp: &str, data: &str) -> String {
    format!(
        "{{\"event\":{},\"timestamp\":{},\"data\":{data}}}",
        serde_json::Value::from(event),
        serde_json::Value::from(timestamp)
    )
}

pub(crate) fn iso_timestamp(unix_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn cut(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

enum SendError {
    /// The target is not allowed; retrying cannot help.
    Blocked,
    Network(&'static str),
}

struct Sent {
    status: u16,
    /// The target resolved to a private address the operator allowed.
    private: bool,
    body: String,
}

/// One POST to a resolved and checked address, without redirects.
async fn send(
    url: &str,
    allow_private: bool,
    body: Vec<u8>,
    headers: &[(&'static str, String)],
    read_body: bool,
) -> Result<Sent, SendError> {
    let parsed = reqwest::Url::parse(url).map_err(|_| SendError::Blocked)?;
    let port = parsed.port_or_known_default().ok_or(SendError::Blocked)?;
    let (domain, addresses): (Option<String>, Vec<SocketAddr>) = match parsed.host() {
        Some(url::Host::Ipv4(ip)) => (None, vec![SocketAddr::new(IpAddr::V4(ip), port)]),
        Some(url::Host::Ipv6(ip)) => (None, vec![SocketAddr::new(IpAddr::V6(ip), port)]),
        Some(url::Host::Domain(domain)) => (
            Some(domain.to_owned()),
            tokio::net::lookup_host((domain, port))
                .await
                .map_err(|_| SendError::Network("Webhook host cannot be resolved"))?
                .collect(),
        ),
        None => return Err(SendError::Blocked),
    };
    if addresses.is_empty() {
        return Err(SendError::Network("Webhook host cannot be resolved"));
    }
    if addresses
        .iter()
        .any(|address| !crate::allowed_address(address.ip(), allow_private))
    {
        return Err(SendError::Blocked);
    }
    let private = addresses
        .iter()
        .any(|address| !crate::allowed_address(address.ip(), false));
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT);
    if let Some(domain) = domain.as_deref() {
        builder = builder.resolve_to_addrs(domain, &addresses);
    }
    let client = builder
        .build()
        .map_err(|_| SendError::Network("Network error"))?;
    let mut request = client
        .post(parsed)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::USER_AGENT, USER_AGENT)
        .body(body);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = request.send().await.map_err(|error| {
        SendError::Network(if error.is_timeout() {
            "The operation was aborted due to timeout"
        } else {
            "Network error"
        })
    })?;
    let status = response.status().as_u16();
    let body = if read_body && !private {
        let text = response.text().await.unwrap_or_default();
        if text.chars().count() > MAX_RESPONSE_BODY {
            format!("{}…", cut(&text, MAX_RESPONSE_BODY))
        } else {
            text
        }
    } else {
        String::new()
    };
    Ok(Sent {
        status,
        private,
        body,
    })
}

struct Outcome {
    success: bool,
    status: u16,
    error: Option<&'static str>,
}

/// Legacy `deliverRaw` for the Slack, Discord and Telegram kinds: one
/// unsigned attempt, no retries.
async fn deliver_raw(url: &str, allow_private: bool, payload: &serde_json::Value) -> Outcome {
    match send(
        url,
        allow_private,
        payload.to_string().into_bytes(),
        &[],
        false,
    )
    .await
    {
        Ok(sent) => Outcome {
            success: (200..300).contains(&sent.status),
            status: sent.status,
            error: None,
        },
        Err(SendError::Blocked) => Outcome {
            success: false,
            status: 0,
            error: Some(BLOCKED),
        },
        Err(SendError::Network(error)) => Outcome {
            success: false,
            status: 0,
            error: Some(error),
        },
    }
}

/// Legacy `deliverWebhook`: a 2xx or any status below 500 ends the attempt;
/// a 5xx or a network failure is retried with 1, 2 and 4 s waits, and a
/// blocked target fails at once.
async fn deliver_custom(
    url: &str,
    allow_private: bool,
    body: &str,
    event: &str,
    timestamp: &str,
    secret: Option<&str>,
) -> Outcome {
    let mut headers = vec![
        ("x-webhook-event", event.to_owned()),
        ("x-webhook-timestamp", timestamp.to_owned()),
    ];
    if let Some(secret) = secret {
        headers.push(("x-webhook-signature", signature(body.as_bytes(), secret)));
    }
    for attempt in 0..=MAX_RETRIES {
        match send(
            url,
            allow_private,
            body.as_bytes().to_vec(),
            &headers,
            false,
        )
        .await
        {
            Ok(sent) if sent.status < 500 => {
                return Outcome {
                    success: (200..300).contains(&sent.status),
                    status: sent.status,
                    error: None,
                }
            }
            Ok(_) => {}
            Err(SendError::Blocked) => {
                return Outcome {
                    success: false,
                    status: 0,
                    error: Some(BLOCKED),
                }
            }
            Err(SendError::Network(error)) if attempt == MAX_RETRIES => {
                return Outcome {
                    success: false,
                    status: 0,
                    error: Some(error),
                }
            }
            Err(SendError::Network(_)) => {}
        }
        if attempt < MAX_RETRIES {
            tokio::time::sleep(Duration::from_millis(1_000 << attempt)).await;
        }
    }
    Outcome {
        success: false,
        status: 0,
        error: Some("Max retries exceeded"),
    }
}

/// Legacy `alertEvents.claim`: one emission per key per five minutes.
#[derive(Default)]
pub(crate) struct AlertDedup {
    last: HashMap<String, i64>,
    /// Quota windows in the low band, so a steady low reading alerts once.
    low_quota: HashSet<String>,
}

impl AlertDedup {
    pub(crate) fn claim(&mut self, key: &str, now: i64) -> bool {
        if self
            .last
            .get(key)
            .is_some_and(|last| now - last < ALERT_DEDUP_WINDOW_MS)
        {
            return false;
        }
        if self.last.len() >= MAX_TRACKED_KEYS {
            self.last.retain(|_, at| now - *at < ALERT_DEDUP_WINDOW_MS);
            if self.last.len() >= MAX_TRACKED_KEYS {
                self.last.clear();
            }
        }
        self.last.insert(key.to_owned(), now);
        true
    }

    /// Legacy `notifyQuotaSnapshot`: a window alerts when it enters the low
    /// band and again only after it recovered above the re-arm level.
    pub(crate) fn enter_low_quota(&mut self, key: &str, remaining: f64, exhausted: bool) -> bool {
        if remaining > QUOTA_LOW_REARM_PCT {
            self.low_quota.remove(key);
            return false;
        }
        if (remaining > QUOTA_LOW_THRESHOLD_PCT && !exhausted) || self.low_quota.contains(key) {
            return false;
        }
        if self.low_quota.len() >= MAX_TRACKED_KEYS {
            self.low_quota.clear();
        }
        self.low_quota.insert(key.to_owned());
        true
    }
}

impl ControlPlane {
    async fn webhook_pool(&self) -> Result<&Database, &'static str> {
        let db = self.0.database.as_ref();
        UsageDialect::of(db).map_err(|_| "webhook storage unavailable")?;
        Ok(db)
    }

    async fn webhook_secret(&self, webhook: &Stored) -> Result<Option<String>, &'static str> {
        if webhook.secret_ciphertext.is_empty() {
            return Ok(None);
        }
        decrypt_async(
            &webhook.secret_ciphertext,
            &secret_aad(&webhook.view.id),
            self.0.encryption_key.as_str(),
        )
        .await
        .map(|secret| Some(secret.as_str().to_owned()))
    }

    /// Store (or with `None` remove) the encrypted metadata of a webhook.
    async fn write_webhook_metadata(
        &self,
        pool: &Database,
        id: &str,
        metadata: Option<&BTreeMap<String, String>>,
    ) -> Result<(), &'static str> {
        let Some(metadata) = metadata else {
            return UsageQuery::dashboard(
                "DELETE FROM redrouter_webhook_metadata WHERE webhook_id = $1",
            )
            .bind(id)
            .execute(&mut UsageSession::read(pool).await?)
            .await
            .map(|_| ())
            .map_err(|_| "cannot write webhook");
        };
        let plain = Zeroizing::new(
            serde_json::to_string(metadata).map_err(|_| "invalid webhook metadata")?,
        );
        let ciphertext = encrypt_async(
            plain.as_str(),
            &metadata_aad(id),
            self.0.encryption_key.as_str(),
        )
        .await?;
        UsageQuery::dashboard("INSERT INTO redrouter_webhook_metadata (webhook_id, metadata_ciphertext) VALUES ($1, $2) ON CONFLICT (webhook_id) DO UPDATE SET metadata_ciphertext = $2")
            .bind(id)
            .bind(ciphertext)
            .execute(&mut UsageSession::read(pool).await?)
            .await
            .map(|_| ())
            .map_err(|_| "cannot write webhook")
    }

    /// The Telegram `botToken` of a webhook's metadata.
    async fn webhook_bot_token(
        &self,
        pool: &Database,
        id: &str,
    ) -> Result<Option<Zeroizing<String>>, &'static str> {
        let ciphertext: Option<String> = UsageQuery::dashboard(
            "SELECT metadata_ciphertext FROM redrouter_webhook_metadata WHERE webhook_id = $1",
        )
        .bind(id)
        .fetch_optional(&mut UsageSession::read(pool).await?)
        .await
        .map_err(|_| "cannot read webhooks")?
        .map(|row| row.get("metadata_ciphertext"))
        .transpose()?;
        let Some(ciphertext) = ciphertext else {
            return Ok(None);
        };
        let plain = decrypt_async(
            &ciphertext,
            &metadata_aad(id),
            self.0.encryption_key.as_str(),
        )
        .await?;
        let metadata: BTreeMap<String, String> =
            serde_json::from_str(plain.as_str()).map_err(|_| "invalid webhook record")?;
        Ok(metadata
            .get("botToken")
            .filter(|token| !token.is_empty())
            .map(|token| Zeroizing::new(token.clone())))
    }

    /// Target and body of a Slack, Discord or Telegram delivery (legacy
    /// `dispatchEvent` kind routing). `data` is the event JSON object.
    async fn integration_request(
        &self,
        pool: &Database,
        webhook: &WebhookView,
        event: &str,
        data: &str,
    ) -> Result<(String, serde_json::Value), &'static str> {
        let data: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
        let now = iso_timestamp(unix_time_ms()?);
        match webhook.kind.as_str() {
            "slack" => Ok((
                webhook.url.clone(),
                crate::webhook_integrations::slack_payload(event, &data, &now),
            )),
            "discord" => Ok((
                webhook.url.clone(),
                crate::webhook_integrations::discord_payload(event, &data, &now),
            )),
            _ => {
                let token = self
                    .webhook_bot_token(pool, &webhook.id)
                    .await?
                    .ok_or(MISSING_BOT_TOKEN)?;
                let url =
                    crate::webhook_integrations::telegram_url(&token).ok_or(INVALID_BOT_TOKEN)?;
                Ok((
                    url,
                    crate::webhook_integrations::telegram_payload(event, &data, &webhook.url, &now),
                ))
            }
        }
    }

    pub(crate) async fn list_webhooks(&self) -> Result<Vec<WebhookView>, &'static str> {
        Ok(list(self.webhook_pool().await?, false)
            .await?
            .into_iter()
            .map(|webhook| webhook.view)
            .collect())
    }

    pub(crate) async fn get_webhook(&self, id: &str) -> Result<WebhookView, &'static str> {
        get(self.webhook_pool().await?, id)
            .await?
            .map(|webhook| webhook.view)
            .ok_or("webhook not found")
    }

    /// Legacy `createWebhook`. Returns the webhook and its secret, which is
    /// only shown here.
    pub(crate) async fn create_webhook(
        &self,
        input: WebhookInput,
        actor: &str,
    ) -> Result<(WebhookView, String), &'static str> {
        let pool = self.webhook_pool().await?;
        if input.enabled.is_some() {
            return Err("invalid webhook configuration");
        }
        let url = input.url.ok_or("invalid webhook URL")?;
        let events = input.events.unwrap_or_else(|| vec!["*".to_owned()]);
        validate_events(&events)?;
        let kind = input.kind.unwrap_or_else(|| "custom".to_owned());
        validate_kind(&kind)?;
        validate_target(&kind, &url, self.0.allow_private)?;
        let metadata = input.metadata.filter(|metadata| !metadata.is_empty());
        if let Some(metadata) = &metadata {
            validate_metadata(metadata)?;
        }
        let description = input.description.unwrap_or_default();
        if description.chars().count() > 1_000 {
            return Err("invalid webhook description");
        }
        let secret = match input.secret.filter(|secret| !secret.is_empty()) {
            Some(secret) if secret.chars().count() > 500 => return Err("invalid webhook secret"),
            Some(secret) => secret,
            None => generated_secret()?,
        };
        let id = random_uuid_v4()?;
        let webhook = Stored {
            secret_ciphertext: encrypt_async(
                &secret,
                &secret_aad(&id),
                self.0.encryption_key.as_str(),
            )
            .await?,
            view: WebhookView {
                id,
                url,
                events,
                has_secret: true,
                has_metadata: metadata.is_some(),
                enabled: true,
                description,
                kind,
                created_at_unix_ms: unix_time_ms()?,
                last_triggered_at_unix_ms: None,
                last_status: None,
                failure_count: 0,
            },
        };
        // The metadata goes first: a failed webhook write leaves at most an
        // unreachable metadata row under a fresh id.
        self.write_webhook_metadata(pool, &webhook.view.id, metadata.as_ref())
            .await?;
        upsert(pool, &webhook).await?;
        self.forget_webhook_subscriptions();
        self.record_audit_event(
            AuditContext {
                action: "webhook.create",
                actor,
                tenant_id: "red",
                target: &webhook.view.id,
                resource_type: "webhook",
            },
            None,
            Some(&webhook.view),
        )
        .await;
        Ok((webhook.view, secret))
    }

    /// Legacy `PUT /api/webhooks/{id}`: each present field replaces the
    /// stored one; an empty secret removes the signature.
    pub(crate) async fn update_webhook(
        &self,
        id: &str,
        input: WebhookInput,
        actor: &str,
    ) -> Result<WebhookView, &'static str> {
        let pool = self.webhook_pool().await?;
        let mut webhook = get(pool, id).await?.ok_or("webhook not found")?;
        let before = webhook.view.clone();
        let retarget = input.url.is_some() || input.kind.is_some();
        if let Some(url) = input.url {
            webhook.view.url = url;
        }
        if let Some(events) = input.events {
            validate_events(&events)?;
            webhook.view.events = events;
        }
        if let Some(kind) = input.kind {
            validate_kind(&kind)?;
            webhook.view.kind = kind;
        }
        // A kind change revalidates the stored target too (the legacy only
        // checks a new URL).
        if retarget {
            validate_target(&webhook.view.kind, &webhook.view.url, self.0.allow_private)?;
        }
        if let Some(metadata) = &input.metadata {
            validate_metadata(metadata)?;
        }
        if let Some(description) = input.description {
            if description.chars().count() > 1_000 {
                return Err("invalid webhook description");
            }
            webhook.view.description = description;
        }
        if let Some(enabled) = input.enabled {
            webhook.view.enabled = enabled;
        }
        if let Some(secret) = input.secret {
            if secret.chars().count() > 500 {
                return Err("invalid webhook secret");
            }
            webhook.secret_ciphertext = if secret.is_empty() {
                String::new()
            } else {
                encrypt_async(&secret, &secret_aad(id), self.0.encryption_key.as_str()).await?
            };
            webhook.view.has_secret = !secret.is_empty();
        }
        // Present metadata replaces the stored one; an empty map removes it.
        if let Some(metadata) = &input.metadata {
            let metadata = (!metadata.is_empty()).then_some(metadata);
            self.write_webhook_metadata(pool, id, metadata).await?;
            webhook.view.has_metadata = metadata.is_some();
        }
        upsert(pool, &webhook).await?;
        self.forget_webhook_subscriptions();
        self.record_audit_event(
            AuditContext {
                action: "webhook.update",
                actor,
                tenant_id: "red",
                target: id,
                resource_type: "webhook",
            },
            Some(&before),
            Some(&webhook.view),
        )
        .await;
        Ok(webhook.view)
    }

    pub(crate) async fn delete_webhook(&self, id: &str, actor: &str) -> Result<(), &'static str> {
        let pool = self.webhook_pool().await?;
        let webhook = get(pool, id).await?.ok_or("webhook not found")?;
        usage_transaction!(pool, async |transaction| {
            for statement in [
                "DELETE FROM redrouter_webhook_deliveries WHERE webhook_id = $1",
                "DELETE FROM redrouter_webhook_metadata WHERE webhook_id = $1",
                "DELETE FROM redrouter_webhooks WHERE id = $1",
            ] {
                UsageQuery::dashboard(statement)
                    .bind(id)
                    .execute(transaction)
                    .await
                    .map_err(|_| "cannot delete webhook")?;
            }
            Ok(())
        })
        .await?;
        self.forget_webhook_subscriptions();
        self.record_audit_event(
            AuditContext {
                action: "webhook.delete",
                actor,
                tenant_id: "red",
                target: id,
                resource_type: "webhook",
            },
            Some(&webhook.view),
            None,
        )
        .await;
        Ok(())
    }

    pub(crate) async fn webhook_deliveries(
        &self,
        id: &str,
        limit: i64,
    ) -> Result<Vec<DeliveryView>, &'static str> {
        let pool = self.webhook_pool().await?;
        get(pool, id).await?.ok_or("webhook not found")?;
        deliveries(pool, id, limit.clamp(1, MAX_DELIVERIES_PER_WEBHOOK)).await
    }

    async fn log_delivery(
        &self,
        pool: &Database,
        webhook: &WebhookView,
        event: &str,
        outcome: &Outcome,
        latency_ms: i64,
        snapshot: Option<&str>,
    ) {
        let now = unix_time_ms().unwrap_or_default();
        let delivery = DeliveryView {
            id: random_uuid_v4().unwrap_or_else(|_| format!("{}:{now}", webhook.id)),
            webhook_id: webhook.id.clone(),
            event_type: event.to_owned(),
            status: if outcome.success { "success" } else { "failed" }.to_owned(),
            http_status: (outcome.status != 0).then_some(i64::from(outcome.status)),
            latency_ms,
            error: outcome.error.map(str::to_owned),
            created_at_unix_ms: now,
        };
        let snapshot = snapshot.map(|body| cut(body, MAX_SNAPSHOT));
        if let Err(error) = insert_delivery(pool, &delivery, snapshot.as_deref()).await {
            eprintln!("Rust webhook delivery log failed: {error}");
        }
        if let Err(error) =
            record_result(pool, &webhook.id, outcome.status, outcome.success, now).await
        {
            eprintln!("Rust webhook result write failed: {error}");
        }
    }

    /// Legacy `POST /api/webhooks/{id}/test`: one `test.ping` without retries,
    /// returning the answer for diagnostics (not for a private target).
    pub(crate) async fn test_webhook(&self, id: &str) -> Result<TestResult, &'static str> {
        let pool = self.webhook_pool().await?;
        let webhook = get(pool, id).await?.ok_or("webhook not found")?;
        let custom = webhook.view.kind == "custom";
        let secret = if custom {
            self.webhook_secret(&webhook).await?
        } else {
            None
        };
        let started = std::time::Instant::now();
        let timestamp = iso_timestamp(unix_time_ms()?);
        let data = ordered_object(&[
            (
                "message",
                serde_json::Value::from("Test webhook delivery from RedRouter"),
            ),
            (
                "webhookId",
                serde_json::Value::from(webhook.view.id.as_str()),
            ),
        ]);
        let (url, body) = if custom {
            (
                webhook.view.url.clone(),
                payload_body("test.ping", &timestamp, &data),
            )
        } else {
            let (url, payload) = self
                .integration_request(pool, &webhook.view, "test.ping", &data)
                .await?;
            (url, payload.to_string())
        };
        // The legacy test route sends the event headers only with a secret.
        let headers = match secret.as_deref() {
            Some(secret) => vec![
                ("x-webhook-signature", signature(body.as_bytes(), secret)),
                ("x-webhook-event", "test.ping".to_owned()),
                ("x-webhook-timestamp", timestamp.clone()),
            ],
            None => Vec::new(),
        };
        let sent = send(
            &url,
            self.0.allow_private,
            body.clone().into_bytes(),
            &headers,
            true,
        )
        .await;
        let latency_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let (outcome, response_body) = match sent {
            Ok(sent) => (
                Outcome {
                    success: (200..300).contains(&sent.status),
                    status: sent.status,
                    error: None,
                },
                if sent.private {
                    "<redacted: private target>".to_owned()
                } else {
                    sent.body
                },
            ),
            Err(SendError::Blocked) => (
                Outcome {
                    success: false,
                    status: 0,
                    error: Some(BLOCKED),
                },
                String::new(),
            ),
            Err(SendError::Network(error)) => (
                Outcome {
                    success: false,
                    status: 0,
                    error: Some(error),
                },
                String::new(),
            ),
        };
        // Legacy: only a custom delivery keeps its payload snapshot.
        self.log_delivery(
            pool,
            &webhook.view,
            "test.ping",
            &outcome,
            latency_ms,
            custom.then_some(body.as_str()),
        )
        .await;
        Ok(TestResult {
            delivered: outcome.success,
            status: outcome.status,
            latency_ms,
            payload_sent: serde_json::from_str(&body).unwrap_or_default(),
            response_body,
            error: outcome.error,
        })
    }

    /// Legacy `dispatchEvent`: every enabled webhook subscribed to the event
    /// (or to `*`) gets it, then webhooks failing 10 times in a row are
    /// disabled. `data` is the JSON object of the event.
    pub(crate) async fn dispatch_webhook_event(&self, event: &'static str, data: String) {
        let Ok(pool) = self.webhook_pool().await else {
            return;
        };
        let Ok(webhooks) = list(pool, true).await else {
            return;
        };
        let timestamp = iso_timestamp(unix_time_ms().unwrap_or_default());
        let body = payload_body(event, &timestamp, &data);
        let deliveries = webhooks
            .iter()
            .filter(|webhook| {
                webhook
                    .view
                    .events
                    .iter()
                    .any(|subscribed| subscribed == "*" || subscribed == event)
            })
            .map(|webhook| async {
                let started = std::time::Instant::now();
                let outcome = if webhook.view.kind != "custom" {
                    match self
                        .integration_request(pool, &webhook.view, event, &data)
                        .await
                    {
                        Ok((url, payload)) => {
                            deliver_raw(&url, self.0.allow_private, &payload).await
                        }
                        Err(error) => Outcome {
                            success: false,
                            status: 0,
                            error: Some(error),
                        },
                    }
                } else {
                    match self.webhook_secret(webhook).await {
                        Ok(secret) => {
                            deliver_custom(
                                &webhook.view.url,
                                self.0.allow_private,
                                &body,
                                event,
                                &timestamp,
                                secret.as_deref(),
                            )
                            .await
                        }
                        Err(_) => Outcome {
                            success: false,
                            status: 0,
                            error: Some("Dispatch error"),
                        },
                    }
                };
                let latency_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
                self.log_delivery(
                    pool,
                    &webhook.view,
                    event,
                    &outcome,
                    latency_ms,
                    (webhook.view.kind == "custom").then_some(body.as_str()),
                )
                .await;
            });
        futures_util::future::join_all(deliveries).await;
        let Ok(mut session) = UsageSession::read(pool).await else {
            return;
        };
        match UsageQuery::dashboard(
            "UPDATE redrouter_webhooks SET enabled = 0 WHERE failure_count >= $1 AND enabled = 1",
        )
        .bind(DISABLE_AFTER_FAILURES)
        .execute(&mut session)
        .await
        {
            Ok(done) if done > 0 => self.forget_webhook_subscriptions(),
            Ok(_) => {}
            Err(error) => eprintln!("Rust webhook disable sweep failed: {error}"),
        }
    }

    fn forget_webhook_subscriptions(&self) {
        if let Ok(mut subscriptions) = self.0.webhook_subscriptions.lock() {
            subscriptions.generation = subscriptions.generation.wrapping_add(1);
            subscriptions.events = None;
        }
    }

    /// Whether an enabled webhook takes this event, so a request with no
    /// subscriber pays no store read.
    async fn webhook_subscribed(&self, event: &str) -> bool {
        let (generation, cached) = match self.0.webhook_subscriptions.lock() {
            Ok(subscriptions) => (subscriptions.generation, subscriptions.events.clone()),
            Err(_) => return false,
        };
        let events = match cached {
            Some(events) => events,
            None => {
                let Ok(pool) = self.webhook_pool().await else {
                    return false;
                };
                let Ok(webhooks) = list(pool, true).await else {
                    return false;
                };
                let events: Arc<[String]> = webhooks
                    .into_iter()
                    .flat_map(|webhook| webhook.view.events)
                    .collect();
                if let Ok(mut subscriptions) = self.0.webhook_subscriptions.lock() {
                    if subscriptions.generation == generation {
                        subscriptions.events = Some(events.clone());
                    }
                }
                events
            }
        };
        events
            .iter()
            .any(|subscribed| subscribed == "*" || subscribed == event)
    }

    /// Legacy `quota.low` for a recorded quota: a session or weekly window
    /// at 10% or less (or exhausted) alerts once until it recovers above 15%.
    /// Per-model windows are not reported yet.
    pub(crate) fn notify_quota_record(&self, provider: &str, record: &StoredProviderQuota) {
        let now = unix_time_ms().unwrap_or_default();
        for (window, ppm, reset) in [
            (
                "session",
                record.session_remaining_ppm,
                record.session_reset_unix_ms,
            ),
            (
                "weekly",
                record.weekly_remaining_ppm,
                record.weekly_reset_unix_ms,
            ),
        ] {
            if ppm < 0 {
                continue;
            }
            let remaining = ppm as f64 / 10_000.0;
            let exhausted = ppm == 0;
            let key = format!("{provider}:{}:{window}", record.provider_id);
            let entered = self
                .0
                .webhook_alerts
                .lock()
                .is_ok_and(|mut alerts| alerts.enter_low_quota(&key, remaining, exhausted));
            if !entered {
                continue;
            }
            let data = ordered_object(&[
                ("provider", serde_json::Value::from(provider)),
                (
                    "connectionId",
                    serde_json::Value::from(record.provider_id.as_str()),
                ),
                ("window", serde_json::Value::from(window)),
                ("remainingPercentage", percentage_value(ppm)),
                ("exhausted", serde_json::Value::from(exhausted)),
                (
                    "nextResetAt",
                    if reset > 0 {
                        serde_json::Value::from(iso_timestamp(reset))
                    } else {
                        serde_json::Value::Null
                    },
                ),
                ("at", serde_json::Value::from(iso_timestamp(now))),
            ]);
            let control = self.clone();
            tokio::spawn(async move {
                if control.webhook_subscribed("quota.low").await {
                    control.dispatch_webhook_event("quota.low", data).await;
                }
            });
        }
    }

    /// Legacy `quota.exceeded`: the quota pool gate refused an attempt.
    /// Sent on every refusal, like the legacy `enforceQuotaShare`, with the
    /// legacy data (the model of a model cap, the schedule of a window).
    pub(crate) fn notify_quota_exceeded(
        &self,
        attempt: super::quota_pools::Attempt<'_>,
        block: &super::quota_pools::PoolBlock,
    ) {
        let mut fields = vec![
            ("apiKeyId", serde_json::Value::from(attempt.api_key_id)),
            ("provider", serde_json::Value::from(attempt.provider)),
            (
                "connectionId",
                serde_json::Value::from(attempt.connection_id),
            ),
            ("reason", serde_json::Value::from(block.reason)),
        ];
        if let Some(model) = &block.model {
            fields.push(("model", serde_json::Value::from(model.as_str())));
        }
        if let Some(schedule_id) = &block.schedule_id {
            fields.push(("scheduleId", serde_json::Value::from(schedule_id.as_str())));
        }
        let data = ordered_object(&fields);
        let control = self.clone();
        tokio::spawn(async move {
            if control.webhook_subscribed("quota.exceeded").await {
                control.dispatch_webhook_event("quota.exceeded", data).await;
            }
        });
    }

    /// Legacy `budget.warning` after settled spend: each shared budget of the
    /// request whose window spend reached 80% of its cap, once per window.
    /// Native budgets span their organization, so the scope is the tenant.
    pub(crate) fn notify_budget_spend(
        &self,
        tenant_id: &str,
        key_id: &str,
        attribution: &crate::native_usage::UsageAttribution,
    ) {
        let control = self.clone();
        let tenant_id = tenant_id.to_owned();
        let key_id = key_id.to_owned();
        let attribution = attribution.clone();
        tokio::spawn(async move {
            if !control.webhook_subscribed("budget.warning").await {
                return;
            }
            let Ok(now) = unix_time_ms() else {
                return;
            };
            let alerts = match crate::shared_budget::crossed_soft_thresholds(
                &control.0.database,
                &tenant_id,
                &key_id,
                &attribution,
                now,
            )
            .await
            {
                Ok(alerts) => alerts,
                Err(error) => {
                    eprintln!("Rust budget warning check failed: {error}");
                    return;
                }
            };
            for alert in alerts {
                control
                    .dispatch_webhook_event("budget.warning", budget_warning_data(&alert))
                    .await;
            }
        });
    }

    /// Legacy `request.completed`: a combo target answered. The daemon's
    /// combo steps carry no label, so `account` is empty like a legacy step
    /// without one; `fallbackCount` is the number of attempts before it.
    pub(crate) fn notify_request_completed(&self, completed: RequestCompleted) {
        let control = self.clone();
        tokio::spawn(async move {
            if !control.webhook_subscribed("request.completed").await {
                return;
            }
            let data = ordered_object(&[
                ("combo", serde_json::Value::from(completed.combo)),
                ("provider", serde_json::Value::from(completed.provider)),
                ("model", serde_json::Value::from(completed.model)),
                ("account", serde_json::Value::from("")),
                ("accountId", serde_json::Value::from(completed.account_id)),
                ("latencyMs", serde_json::Value::from(completed.latency_ms)),
                (
                    "fallbackCount",
                    serde_json::Value::from(completed.fallback_count),
                ),
            ]);
            control
                .dispatch_webhook_event("request.completed", data)
                .await;
        });
    }

    /// Legacy `request.failed`: a combo that reached no upstream, because
    /// every target was skipped (`ALL_TARGETS_SKIPPED`) or every account
    /// was unavailable (`ALL_ACCOUNTS_INACTIVE`). The daemon has no global
    /// combo timeout, so `COMBO_TIMEOUT` is never sent.
    pub(crate) fn notify_request_failed(
        &self,
        combo: String,
        reason: &'static str,
        latency_ms: u64,
    ) {
        let control = self.clone();
        tokio::spawn(async move {
            if !control.webhook_subscribed("request.failed").await {
                return;
            }
            let data = ordered_object(&[
                ("combo", serde_json::Value::from(combo)),
                ("reason", serde_json::Value::from(reason)),
                ("latencyMs", serde_json::Value::from(latency_ms)),
                ("fallbackCount", serde_json::Value::from(0)),
            ]);
            control.dispatch_webhook_event("request.failed", data).await;
        });
    }

    /// Emit `connection.unavailable` when this account enters a terminal state.
    pub(crate) fn watch_availability(
        &self,
        provider_id: &str,
        availability: &crate::availability::ProviderAvailability,
    ) {
        let weak = Arc::downgrade(&self.0);
        let provider_id = provider_id.to_owned();
        availability.set_terminal_listener(Arc::new(move |status| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let provider_id = provider_id.clone();
            tokio::spawn(async move {
                ControlPlane(inner)
                    .notify_connection_unavailable(&provider_id, status)
                    .await;
            });
        }));
    }

    /// Emit the circuit events when this account's breaker changes state.
    pub(crate) fn watch_circuit(
        &self,
        provider_id: &str,
        circuit: &crate::circuit::ProviderCircuit,
    ) {
        let weak = Arc::downgrade(&self.0);
        let provider_id = provider_id.to_owned();
        circuit.set_transition_listener(Arc::new(move |from, to, reason| {
            let Some(event) = circuit_event(from, to) else {
                return;
            };
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let provider_id = provider_id.clone();
            tokio::spawn(async move {
                ControlPlane(inner)
                    .notify_circuit_transition(&provider_id, event, from, to, reason)
                    .await;
            });
        }));
    }

    /// Wire the availability and breaker state restored at startup.
    pub(crate) async fn watch_restored(&self) {
        for (id, availability) in self.0.availability.read().await.iter() {
            self.watch_availability(id, availability);
        }
        for (id, circuit) in self.0.breakers.read().await.iter() {
            self.watch_circuit(id, circuit);
        }
    }

    async fn provider_name(&self, provider_id: &str) -> Option<String> {
        self.0
            .database
            .providers()
            .await
            .ok()?
            .into_iter()
            .find(|provider| provider.id == provider_id)
            .map(|provider| provider.provider)
    }

    fn claim_alert(&self, key: &str, now: i64) -> bool {
        self.0
            .webhook_alerts
            .lock()
            .is_ok_and(|mut alerts| alerts.claim(key, now))
    }

    /// Legacy `notifyCircuitTransition`, once per account and event per five
    /// minutes. The daemon's breakers are per account, so the payload also
    /// carries the account id next to the legacy provider name.
    async fn notify_circuit_transition(
        &self,
        provider_id: &str,
        event: &'static str,
        from: &'static str,
        to: &'static str,
        reason: Option<&'static str>,
    ) {
        let now = unix_time_ms().unwrap_or_default();
        if !self.claim_alert(&format!("{event}:{provider_id}"), now) {
            return;
        }
        let provider = self.provider_name(provider_id).await;
        let data = ordered_object(&[
            (
                "provider",
                provider.map_or(serde_json::Value::Null, serde_json::Value::from),
            ),
            ("connectionId", serde_json::Value::from(provider_id)),
            ("state", serde_json::Value::from(to)),
            ("previousState", serde_json::Value::from(from)),
            (
                "reason",
                reason.map_or(serde_json::Value::Null, serde_json::Value::from),
            ),
            ("at", serde_json::Value::from(iso_timestamp(now))),
        ]);
        self.dispatch_webhook_event(event, data).await;
    }

    /// Legacy `notifyConnectionStatusChange`: an account that just entered a
    /// terminal state (banned, expired, credits exhausted) emits
    /// `connection.unavailable`, once per account and state per five minutes.
    /// The reason is the daemon's terminal label; the payload never carries
    /// credentials or account names.
    pub(crate) async fn notify_connection_unavailable(
        &self,
        provider_id: &str,
        status: crate::availability::TerminalStatus,
    ) {
        let now = unix_time_ms().unwrap_or_default();
        let state = status.label();
        let claimed = self.0.webhook_alerts.lock().is_ok_and(|mut alerts| {
            alerts.claim(
                &format!("connection.unavailable:{provider_id}:{state}"),
                now,
            )
        });
        if !claimed {
            return;
        }
        let provider = self
            .0
            .database
            .providers()
            .await
            .ok()
            .and_then(|providers| {
                providers
                    .into_iter()
                    .find(|provider| provider.id == provider_id)
                    .map(|provider| provider.provider)
            });
        let data = ordered_object(&[
            (
                "provider",
                provider.map_or(serde_json::Value::Null, serde_json::Value::from),
            ),
            ("connectionId", serde_json::Value::from(provider_id)),
            ("state", serde_json::Value::from(state)),
            ("previousState", serde_json::Value::from("active")),
            ("reason", serde_json::Value::from(state)),
            (
                "errorCode",
                serde_json::Value::from(status.http_status().as_u16()),
            ),
            ("at", serde_json::Value::from(iso_timestamp(now))),
        ]);
        self.dispatch_webhook_event("connection.unavailable", data)
            .await;
    }
}

/// Legacy `notifyCircuitTransition` filter: an opening breaker, or one that
/// closed after being open.
fn circuit_event(from: &str, to: &str) -> Option<&'static str> {
    match (from, to) {
        (from, "OPEN") if from != "OPEN" => Some("provider.circuit_open"),
        ("OPEN" | "HALF_OPEN", "CLOSED") => Some("provider.circuit_closed"),
        _ => None,
    }
}

fn webhook_error(error: &'static str) -> Response {
    match error {
        "webhook not found" => api_error(StatusCode::NOT_FOUND, "Webhook not found"),
        "webhook storage unavailable" => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Webhooks require the SQLite store",
        ),
        MISSING_BOT_TOKEN => api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Missing Telegram botToken",
        ),
        INVALID_BOT_TOKEN => api_error(StatusCode::UNPROCESSABLE_ENTITY, INVALID_BOT_TOKEN),
        BLOCKED => api_error(StatusCode::BAD_REQUEST, BLOCKED),
        error if is_runtime_error(error) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Webhook storage unavailable",
        ),
        _ => api_error(StatusCode::BAD_REQUEST, "Invalid webhook configuration"),
    }
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

macro_rules! admin_actor {
    ($state:expr, $headers:expr) => {{
        let Some(control) = &$state.control_plane else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        let Some(actor) = control.authorized_admin_actor(&$headers).await else {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        };
        (control, actor)
    }};
}

/// `GET /api/admin/webhooks`.
pub async fn list_webhooks(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = admin_actor!(state, headers);
    match control.list_webhooks().await {
        Ok(webhooks) => no_store(
            Json(serde_json::json!({"total": webhooks.len(), "webhooks": webhooks}))
                .into_response(),
        ),
        Err(error) => webhook_error(error),
    }
}

/// `POST /api/admin/webhooks`.
pub async fn create_webhook(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Json(input): Json<WebhookInput>,
) -> Response {
    let (control, actor) = admin_actor!(state, headers);
    match control.create_webhook(input, &actor).await {
        Ok((webhook, secret)) => no_store(
            (
                StatusCode::CREATED,
                Json(serde_json::json!({"webhook": webhook, "secret": secret})),
            )
                .into_response(),
        ),
        Err(error) => webhook_error(error),
    }
}

/// `GET /api/admin/webhooks/{id}`.
pub async fn get_webhook(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = admin_actor!(state, headers);
    match control.get_webhook(&id).await {
        Ok(webhook) => no_store(Json(serde_json::json!({"webhook": webhook})).into_response()),
        Err(error) => webhook_error(error),
    }
}

/// `PUT /api/admin/webhooks/{id}`.
pub async fn update_webhook(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<WebhookInput>,
) -> Response {
    let (control, actor) = admin_actor!(state, headers);
    match control.update_webhook(&id, input, &actor).await {
        Ok(webhook) => no_store(Json(serde_json::json!({"webhook": webhook})).into_response()),
        Err(error) => webhook_error(error),
    }
}

/// `DELETE /api/admin/webhooks/{id}`.
pub async fn delete_webhook(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, actor) = admin_actor!(state, headers);
    match control.delete_webhook(&id, &actor).await {
        Ok(()) => Json(serde_json::json!({"success": true})).into_response(),
        Err(error) => webhook_error(error),
    }
}

#[derive(Deserialize)]
pub struct DeliveriesParams {
    limit: Option<i64>,
}

/// `GET /api/admin/webhooks/{id}/deliveries?limit=` (1 to 100, default 20).
pub async fn get_webhook_deliveries(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    Query(params): Query<DeliveriesParams>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = admin_actor!(state, headers);
    match control
        .webhook_deliveries(&id, params.limit.unwrap_or(20))
        .await
    {
        Ok(deliveries) => {
            no_store(Json(serde_json::json!({"deliveries": deliveries})).into_response())
        }
        Err(error) => webhook_error(error),
    }
}

/// `POST /api/admin/webhooks/{id}/test`.
pub async fn test_webhook(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = admin_actor!(state, headers);
    match control.test_webhook(&id).await {
        Ok(result) => no_store(Json(result).into_response()),
        Err(error) => webhook_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_matches_the_legacy_hmac() {
        // node -e 'console.log(require("crypto").createHmac("sha256","whsec_test").update("{\"event\":\"test.ping\"}").digest("hex"))'
        assert_eq!(
            signature(br#"{"event":"test.ping"}"#, "whsec_test"),
            "sha256=bbfb5d612cd86c897b16ceebf9813bf01f0a56a17f32984de8a05d5c10264123"
        );
    }

    #[test]
    fn the_body_keeps_the_legacy_key_order() {
        let data = ordered_object(&[
            ("message", serde_json::Value::from("hi")),
            ("webhookId", serde_json::Value::from("w1")),
        ]);
        assert_eq!(
            payload_body("test.ping", "2026-11-28T12:00:00.000Z", &data),
            r#"{"event":"test.ping","timestamp":"2026-11-28T12:00:00.000Z","data":{"message":"hi","webhookId":"w1"}}"#
        );
        assert_eq!(iso_timestamp(1_764_331_200_123), "2025-11-28T12:00:00.123Z");
    }

    #[test]
    fn urls_events_and_kinds_follow_the_legacy_schema() {
        assert!(validate_url("https://hooks.example.com/a?b=c", false).is_ok());
        assert!(validate_url("http://hooks.example.com/a", false).is_ok());
        assert_eq!(
            validate_url("ftp://hooks.example.com", false),
            Err("invalid webhook URL")
        );
        assert_eq!(
            validate_url("https://user:pw@hooks.example.com", false),
            Err("invalid webhook URL")
        );
        assert_eq!(validate_url("http://127.0.0.1:9/a", false), Err(BLOCKED));
        assert!(validate_url("http://127.0.0.1:9/a", true).is_ok());
        assert_eq!(
            validate_url("http://169.254.169.254/latest", true),
            Err(BLOCKED)
        );
        assert_eq!(
            validate_url(&format!("https://e.com/{}", "a".repeat(2_000)), false),
            Err("invalid webhook URL")
        );
        assert!(validate_events(&["*".to_owned(), "test.ping".to_owned()]).is_ok());
        assert!(validate_events(&[]).is_ok());
        assert_eq!(
            validate_events(&["request.started".to_owned()]),
            Err("invalid webhook events")
        );
        let data = budget_warning_data(&crate::shared_budget::SoftAlert {
            budget_id: "budget-team".to_owned(),
            budget_name: "Team".to_owned(),
            tenant_id: "red".to_owned(),
            spent_usd: 80.4,
            soft_usd: 80.0,
            max_usd: 100.0,
            duration: "monthly".to_owned(),
            window_start_unix_ms: 1_788_220_800_000,
            reset_at_unix_ms: None,
        });
        assert_eq!(
            data,
            r#"{"budgetId":"budget-team","budgetName":"Team","scopeType":"tenant","scopeValue":"red","spentUsd":80.4,"softUsd":80,"maxUsd":100,"duration":"monthly","windowStart":"2026-09-01T00:00:00.000Z","resetAt":null}"#
        );
        for kind in ["custom", "slack", "discord", "telegram"] {
            assert!(validate_kind(kind).is_ok());
        }
        assert_eq!(validate_kind("email"), Err("invalid webhook kind"));
        // A Telegram webhook keeps its chat id in url.
        assert!(validate_target("telegram", "-100123", false).is_ok());
        assert_eq!(
            validate_target("slack", "-100123", false),
            Err("invalid webhook URL")
        );
        assert_eq!(
            validate_target("telegram", "", false),
            Err("invalid webhook URL")
        );
        let secret = generated_secret().unwrap();
        assert!(
            secret.starts_with("whsec_") && secret.len() == 54,
            "{secret}"
        );
    }

    #[test]
    fn circuit_events_follow_the_legacy_transitions() {
        assert_eq!(
            circuit_event("CLOSED", "OPEN"),
            Some("provider.circuit_open")
        );
        assert_eq!(
            circuit_event("DEGRADED", "OPEN"),
            Some("provider.circuit_open")
        );
        assert_eq!(
            circuit_event("HALF_OPEN", "OPEN"),
            Some("provider.circuit_open")
        );
        assert_eq!(
            circuit_event("HALF_OPEN", "CLOSED"),
            Some("provider.circuit_closed")
        );
        assert_eq!(
            circuit_event("OPEN", "CLOSED"),
            Some("provider.circuit_closed")
        );
        assert_eq!(circuit_event("DEGRADED", "CLOSED"), None);
        assert_eq!(circuit_event("OPEN", "HALF_OPEN"), None);
        assert_eq!(circuit_event("CLOSED", "DEGRADED"), None);
    }

    #[test]
    fn alerts_are_deduplicated_for_five_minutes() {
        let mut alerts = AlertDedup::default();
        assert!(alerts.claim("connection.unavailable:a:banned", 0));
        assert!(!alerts.claim("connection.unavailable:a:banned", ALERT_DEDUP_WINDOW_MS - 1));
        assert!(alerts.claim("connection.unavailable:a:expired", 1));
        assert!(alerts.claim("connection.unavailable:a:banned", ALERT_DEDUP_WINDOW_MS));
    }
}
