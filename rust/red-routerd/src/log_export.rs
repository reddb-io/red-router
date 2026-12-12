//! Log export destinations: the store and admin API of the legacy
//! `src/lib/db/logExportDestinations.ts`, `src/lib/logExport/{registry,
//! secrets,presenter}.ts` and the `/api/log-export/destinations` and
//! `/api/log-export/types` routes.
//!
//! SQLite keeps the legacy rowid cursor. Remote backends acknowledge each
//! attempt per destination after successful delivery. A stream can finish
//! after later requests, so a timestamp watermark alone would lose records.
//! The remote cursor counts acknowledgements, independent of log retention.
//!
//! Narrower than the legacy on purpose: secret fields are encrypted together
//! under the destination id (the daemon always has a storage key, so the
//! legacy plaintext refusal never applies) and never read back.

use super::*;
use crate::storage::Database;
use crate::usage_store::UsageRow;

#[path = "log_export_job.rs"]
mod job;

pub(crate) const CREATE_RECEIPTS: &str = "CREATE TABLE IF NOT EXISTS redrouter_log_export_receipts (destination_id TEXT NOT NULL, log_id TEXT NOT NULL, logged_ms BIGINT NOT NULL, PRIMARY KEY (destination_id, log_id))";
pub(crate) const CREATE_RECEIPT_TIME_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_log_receipt_time ON redrouter_log_export_receipts (logged_ms, log_id)";

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_log_export_destinations (id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL, enabled BIGINT NOT NULL, config_json TEXT NOT NULL, secret_ciphertext TEXT NOT NULL, batch_size BIGINT NOT NULL, include_bodies BIGINT NOT NULL, max_body_bytes BIGINT NOT NULL, max_rows_per_run BIGINT NOT NULL, cursor_row_id BIGINT NOT NULL, exported_total BIGINT NOT NULL, last_run_at_unix_ms BIGINT, last_status TEXT, last_error TEXT, created_at_unix_ms BIGINT NOT NULL, updated_at_unix_ms BIGINT NOT NULL)";

const COLUMNS: &str = "id, name, type, enabled, config_json, secret_ciphertext, batch_size, include_bodies, max_body_bytes, max_rows_per_run, cursor_row_id, exported_total, last_run_at_unix_ms, last_status, last_error, created_at_unix_ms, updated_at_unix_ms";

/// Legacy `SECRET_PLACEHOLDER`: a secret the caller did not retype.
const SECRET_PLACEHOLDER: &str = "__stored__";
const INVALID_CONFIG: &str = "Invalid destination configuration";

/// Legacy create and update schemas (unknown keys are ignored, like zod).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DestinationInput {
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub enabled: Option<bool>,
    pub config: Option<serde_json::Map<String, serde_json::Value>>,
    pub batch_size: Option<i64>,
    pub include_bodies: Option<bool>,
    pub max_body_bytes: Option<i64>,
    pub max_rows_per_run: Option<i64>,
}

/// One rejected config field (legacy `details[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigIssue {
    pub field: String,
    pub message: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DestinationError {
    NotFound,
    Invalid(&'static str),
    Config(Vec<ConfigIssue>),
    Storage(&'static str),
}

impl From<&'static str> for DestinationError {
    fn from(error: &'static str) -> Self {
        Self::Storage(error)
    }
}

/// Legacy `LogExportDestinationView`, secrets redacted.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DestinationView {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub type_label: String,
    pub type_available: bool,
    pub enabled: bool,
    pub config: serde_json::Value,
    pub batch_size: i64,
    pub include_bodies: bool,
    pub max_body_bytes: i64,
    pub max_rows_per_run: i64,
    pub cursor_row_id: i64,
    pub exported_total: i64,
    pub pending: i64,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

pub(crate) struct Stored {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) enabled: bool,
    pub(crate) config: serde_json::Map<String, serde_json::Value>,
    pub(crate) secret_ciphertext: String,
    pub(crate) batch_size: i64,
    pub(crate) include_bodies: bool,
    pub(crate) max_body_bytes: i64,
    pub(crate) max_rows_per_run: i64,
    pub(crate) cursor_row_id: i64,
    pub(crate) exported_total: i64,
    pub(crate) last_run_at_unix_ms: Option<i64>,
    pub(crate) last_status: Option<String>,
    pub(crate) last_error: Option<String>,
    pub(crate) created_at_unix_ms: i64,
    pub(crate) updated_at_unix_ms: i64,
}

fn stored(row: &UsageRow) -> Result<Stored, &'static str> {
    let invalid = |_| "invalid log export destination";
    let config: serde_json::Value =
        serde_json::from_str(&row.get::<String>("config_json").map_err(invalid)?)
            .map_err(|_| "invalid log export destination")?;
    Ok(Stored {
        id: row.get("id").map_err(invalid)?,
        name: row.get("name").map_err(invalid)?,
        kind: row.get("type").map_err(invalid)?,
        enabled: row.get::<i64>("enabled").map_err(invalid)? != 0,
        config: config
            .as_object()
            .cloned()
            .ok_or("invalid log export destination")?,
        secret_ciphertext: row.get("secret_ciphertext").map_err(invalid)?,
        batch_size: row.get("batch_size").map_err(invalid)?,
        include_bodies: row.get::<i64>("include_bodies").map_err(invalid)? != 0,
        max_body_bytes: row.get("max_body_bytes").map_err(invalid)?,
        max_rows_per_run: row.get("max_rows_per_run").map_err(invalid)?,
        cursor_row_id: row.get("cursor_row_id").map_err(invalid)?,
        exported_total: row.get("exported_total").map_err(invalid)?,
        last_run_at_unix_ms: row.get("last_run_at_unix_ms").map_err(invalid)?,
        last_status: row.get("last_status").map_err(invalid)?,
        last_error: row.get("last_error").map_err(invalid)?,
        created_at_unix_ms: row.get("created_at_unix_ms").map_err(invalid)?,
        updated_at_unix_ms: row.get("updated_at_unix_ms").map_err(invalid)?,
    })
}

pub(crate) async fn list(database: &Database) -> Result<Vec<Stored>, &'static str> {
    UsageQuery::new(format!(
        "SELECT {COLUMNS} FROM redrouter_log_export_destinations ORDER BY created_at_unix_ms ASC, id ASC"
    ))
    .fetch_all(&mut UsageSession::read(database).await?)
    .await
    .map_err(|_| "cannot read log export destinations")?
    .iter()
    .map(stored)
    .collect()
}

pub(crate) async fn get(database: &Database, id: &str) -> Result<Option<Stored>, &'static str> {
    UsageQuery::new(format!(
        "SELECT {COLUMNS} FROM redrouter_log_export_destinations WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(&mut UsageSession::read(database).await?)
    .await
    .map_err(|_| "cannot read log export destinations")?
    .as_ref()
    .map(stored)
    .transpose()
}

async fn upsert(database: &Database, destination: &Stored) -> Result<(), &'static str> {
    UsageQuery::new("INSERT INTO redrouter_log_export_destinations (id, name, type, enabled, config_json, secret_ciphertext, batch_size, include_bodies, max_body_bytes, max_rows_per_run, cursor_row_id, exported_total, last_run_at_unix_ms, last_status, last_error, created_at_unix_ms, updated_at_unix_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,NULL,NULL,NULL,$13,$14) ON CONFLICT (id) DO UPDATE SET name = $2, enabled = $4, config_json = $5, secret_ciphertext = $6, batch_size = $7, include_bodies = $8, max_body_bytes = $9, max_rows_per_run = $10, updated_at_unix_ms = $14")
        .bind(&destination.id)
        .bind(&destination.name)
        .bind(&destination.kind)
        .bind(i64::from(destination.enabled))
        .bind(serde_json::Value::Object(destination.config.clone()).to_string())
        .bind(&destination.secret_ciphertext)
        .bind(destination.batch_size)
        .bind(i64::from(destination.include_bodies))
        .bind(destination.max_body_bytes)
        .bind(destination.max_rows_per_run)
        .bind(destination.cursor_row_id)
        .bind(destination.exported_total)
        .bind(destination.created_at_unix_ms)
        .bind(destination.updated_at_unix_ms)
        .execute(&mut UsageSession::read(database).await?)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write log export destination")
}

// Join on the immutable attempt ID, not the client-visible request ID shared
// by fallback attempts. The same predicate drives the page and its count.
const UNDELIVERED: &str = "LEFT JOIN redrouter_log_export_receipts a ON a.log_id = l.id AND a.destination_id = $1 WHERE a.log_id IS NULL";
const RED_UNDELIVERED: &str = "WHERE NOT EXISTS (SELECT 1 FROM redrouter_log_export_receipts WHERE destination_id = $1 AND log_id = redrouter_request_log.id)";

async fn pending(database: &Database, id: &str, cursor: i64) -> Result<i64, &'static str> {
    let mut db = UsageSession::read(database).await?;
    let q = if db.dialect() == UsageDialect::Sqlite {
        UsageQuery::new("SELECT COUNT(*) AS remaining FROM redrouter_request_log WHERE rowid > $1")
            .bind(cursor)
    } else if db.dialect() == UsageDialect::Red {
        UsageQuery::new(format!(
            "SELECT COUNT(*) AS remaining FROM redrouter_request_log {RED_UNDELIVERED}"
        ))
        .bind(id)
    } else {
        UsageQuery::new(format!(
            "SELECT COUNT(*) AS remaining FROM redrouter_request_log l {UNDELIVERED}"
        ))
        .bind(id)
    };
    q.fetch_one(&mut db).await?.get("remaining")
}

/// A destination type (legacy `LogExportDestinationType` descriptor).
struct DestinationType {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    docs_url: &'static str,
    secret_fields: &'static [&'static str],
    fields: fn() -> serde_json::Value,
    /// The type's config schema: the normalized config or the rejected fields.
    parse: ParseConfig,
}

/// A config schema: the normalized config, or every rejected field.
pub(crate) type ParseConfig =
    fn(
        &serde_json::Map<String, serde_json::Value>,
        bool,
    ) -> Result<serde_json::Map<String, serde_json::Value>, Vec<ConfigIssue>>;

/// Legacy otlp `FIELDS`.
fn otlp_fields() -> serde_json::Value {
    serde_json::json!([
        {"key":"endpoint","labelFallback":"OTLP endpoint","type":"text","required":true,"placeholder":"https://otel-collector.example.com:4318","helpFallback":"Base URL of an OTLP/HTTP receiver; /v1/logs is appended. HTTPS only, except a loopback collector."},
        {"key":"headers","labelFallback":"Request headers","type":"textarea","secret":true,"placeholder":"Authorization: Bearer <token>","helpFallback":"One Name: value per line, for collector authentication. Stored encrypted, never returned."},
        {"key":"serviceName","labelFallback":"Service name","type":"text","placeholder":"red-router","helpFallback":"Reported as the service.name resource attribute."},
        {"key":"endpointIsFull","labelFallback":"Endpoint is the full logs URL","type":"boolean","defaultValue":false,"helpFallback":"Post to the endpoint exactly as written instead of appending /v1/logs. Leave off for a standard OTLP/HTTP receiver."}
    ])
}

/// Legacy registry, ported types only.
static TYPES: [DestinationType; 2] = [
    DestinationType {
        id: "bigquery",
        label: "Google BigQuery",
        description: "Stream call logs into a BigQuery table with a service account. Batches are inserted hourly.",
        docs_url: "https://cloud.google.com/bigquery/docs/streaming-data-into-bigquery",
        secret_fields: &["serviceAccountJson"],
        fields: bigquery_fields,
        parse: parse_bigquery,
    },
    DestinationType {
    id: "otlp",
    label: "OpenTelemetry (OTLP logs)",
    description: "Send call-log metadata (provider, model, status, latency, tokens, cost, request id) to an OTLP/HTTP collector as log records. Prompt and response bodies are never sent.",
    docs_url: "https://opentelemetry.io/docs/specs/otlp/#otlphttp",
    secret_fields: &["headers"],
    fields: otlp_fields,
    parse: parse_otlp,
},
];

fn destination_type(id: &str) -> Option<&'static DestinationType> {
    TYPES.iter().find(|kind| kind.id == id)
}

/// Legacy `describeLogExportDestinationTypes`.
pub(crate) fn describe_types() -> serde_json::Value {
    serde_json::Value::Array(
        TYPES
            .iter()
            .map(|kind| {
                serde_json::json!({
                    "id": kind.id,
                    "label": kind.label,
                    "description": kind.description,
                    "docsUrl": kind.docs_url,
                    "fields": (kind.fields)(),
                })
            })
            .collect(),
    )
}

fn loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host == "::1"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.octets()[0] == 127)
}

/// Legacy otlp `endpointIssue` and `egressUrlIssue`. A hostname is resolved
/// and checked again on every send.
fn endpoint_issue(value: &str, allow_private: bool) -> Option<String> {
    let Ok(url) = reqwest::Url::parse(value) else {
        return Some("Must be a valid URL".to_owned());
    };
    let host = url.host_str().unwrap_or_default();
    if url.scheme() == "http" && !loopback_host(host) {
        return Some(
            "Must use HTTPS (plain HTTP is only allowed for a loopback collector)".to_owned(),
        );
    }
    if !url.username().is_empty() || url.password().is_some() || url.host().is_none() {
        return Some("Must be a valid http(s) URL without embedded credentials".to_owned());
    }
    if !matches!(url.scheme(), "https" | "http") {
        return Some("Must use HTTPS or HTTP".to_owned());
    }
    let literal = match url.host() {
        Some(url::Host::Ipv4(ip)) => Some(std::net::IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(std::net::IpAddr::V6(ip)),
        _ => None,
    };
    let metadata = host.eq_ignore_ascii_case("metadata.google.internal")
        || literal.is_some_and(|ip| !crate::allowed_address(ip, true));
    if metadata {
        return Some("Cloud metadata endpoints are not allowed".to_owned());
    }
    let private = host.eq_ignore_ascii_case("localhost")
        || literal.is_some_and(|ip| !crate::allowed_address(ip, false));
    if private && !allow_private {
        return Some(
            "Private and local addresses are blocked (enable private provider URLs to allow them)"
                .to_owned(),
        );
    }
    None
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(|character: char| character.is_whitespace() || character == '\u{FEFF}')
}

/// Legacy `otlpConfigSchema`: the normalized config, or every rejected field.
pub(crate) fn parse_otlp(
    config: &serde_json::Map<String, serde_json::Value>,
    allow_private: bool,
) -> Result<serde_json::Map<String, serde_json::Value>, Vec<ConfigIssue>> {
    let mut issues = Vec::new();
    let mut issue = |field: &str, message: String| {
        issues.push(ConfigIssue {
            field: field.to_owned(),
            message,
        })
    };
    let mut out = serde_json::Map::new();
    match config.get("endpoint").map(|value| value.as_str()) {
        Some(Some(endpoint)) => {
            let endpoint = js_trim(endpoint);
            let length = endpoint.chars().count();
            if !(1..=2048).contains(&length) {
                issue(
                    "endpoint",
                    "Must contain between 1 and 2048 characters".to_owned(),
                );
            } else if let Some(problem) = endpoint_issue(endpoint, allow_private) {
                issue("endpoint", problem);
            } else {
                out.insert("endpoint".to_owned(), endpoint.into());
            }
        }
        Some(None) => issue("endpoint", "Expected a string".to_owned()),
        None => issue("endpoint", "Required".to_owned()),
    }
    match config.get("headers").map(|value| value.as_str()) {
        Some(Some(headers)) if headers.chars().count() > 8192 => {
            issue("headers", "Must contain at most 8192 characters".to_owned())
        }
        Some(Some(headers)) => match crate::otlp_logs::parse_headers(headers) {
            Ok(_) => {
                out.insert("headers".to_owned(), headers.into());
            }
            Err(problem) => issue("headers", problem),
        },
        Some(None) => issue("headers", "Expected a string".to_owned()),
        None => {
            out.insert("headers".to_owned(), "".into());
        }
    }
    match config.get("serviceName").map(|value| value.as_str()) {
        Some(Some(name)) => {
            let name = js_trim(name);
            if (1..=128).contains(&name.chars().count()) {
                out.insert("serviceName".to_owned(), name.into());
            } else {
                issue(
                    "serviceName",
                    "Must contain between 1 and 128 characters".to_owned(),
                );
            }
        }
        Some(None) => issue("serviceName", "Expected a string".to_owned()),
        None => {
            out.insert("serviceName".to_owned(), "red-router".into());
        }
    }
    match config.get("endpointIsFull") {
        Some(serde_json::Value::Bool(full)) => {
            out.insert("endpointIsFull".to_owned(), (*full).into());
        }
        Some(_) => issue("endpointIsFull", "Expected a boolean".to_owned()),
        None => {}
    }
    if issues.is_empty() {
        Ok(out)
    } else {
        Err(issues)
    }
}

pub(crate) fn secret_aad(id: &str) -> String {
    format!("log-export:{id}:secret")
}

/// Legacy `redactSecretFields`: a stored secret shows as the placeholder.
fn redacted(destination: &Stored) -> serde_json::Value {
    let mut config = destination.config.clone();
    if let Some(kind) = destination_type(&destination.kind) {
        for field in kind.secret_fields {
            config.remove(*field);
            if !destination.secret_ciphertext.is_empty() {
                config.insert((*field).to_owned(), SECRET_PLACEHOLDER.into());
            }
        }
    }
    serde_json::Value::Object(config)
}

fn iso(unix_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn validate_limits(input: &DestinationInput) -> Result<(), DestinationError> {
    let name_ok = input
        .name
        .as_ref()
        .is_none_or(|name| (1..=200).contains(&name.chars().count()));
    let in_range = |value: Option<i64>, range: std::ops::RangeInclusive<i64>| {
        value.is_none_or(|value| range.contains(&value))
    };
    if !name_ok
        || !in_range(input.batch_size, 1..=10_000)
        || !in_range(input.max_body_bytes, 1_024..=5_000_000)
        || !in_range(input.max_rows_per_run, 1..=1_000_000)
    {
        return Err(DestinationError::Invalid("invalid log export destination"));
    }
    Ok(())
}

impl ControlPlane {
    async fn log_export_store(&self) -> Result<&Database, &'static str> {
        if self.0.native_usage.read().await.is_none() {
            return Err("log export storage unavailable");
        }
        UsageDialect::of(&self.0.database)?;
        Ok(&self.0.database)
    }

    /// Legacy `toDestinationView`.
    async fn log_export_view(
        &self,
        database: &Database,
        destination: &Stored,
    ) -> Result<DestinationView, &'static str> {
        let kind = destination_type(&destination.kind);
        Ok(DestinationView {
            id: destination.id.clone(),
            name: destination.name.clone(),
            kind: destination.kind.clone(),
            type_label: kind.map_or(destination.kind.clone(), |kind| kind.label.to_owned()),
            type_available: kind.is_some(),
            enabled: destination.enabled,
            config: redacted(destination),
            batch_size: destination.batch_size,
            include_bodies: destination.include_bodies,
            max_body_bytes: destination.max_body_bytes,
            max_rows_per_run: destination.max_rows_per_run,
            cursor_row_id: destination.cursor_row_id,
            exported_total: destination.exported_total,
            pending: pending(database, &destination.id, destination.cursor_row_id).await?,
            last_run_at: destination.last_run_at_unix_ms.map(iso),
            last_status: destination.last_status.clone(),
            last_error: destination.last_error.clone(),
            created_at: iso(destination.created_at_unix_ms),
            updated_at: iso(destination.updated_at_unix_ms),
        })
    }

    pub(crate) async fn log_export_destinations(
        &self,
    ) -> Result<Vec<DestinationView>, &'static str> {
        let database = self.log_export_store().await?;
        let mut views = Vec::new();
        for destination in list(database).await? {
            views.push(self.log_export_view(database, &destination).await?);
        }
        Ok(views)
    }

    pub(crate) async fn log_export_destination(
        &self,
        id: &str,
    ) -> Result<DestinationView, DestinationError> {
        let database = self.log_export_store().await?;
        let destination = get(database, id).await?.ok_or(DestinationError::NotFound)?;
        Ok(self.log_export_view(database, &destination).await?)
    }

    /// The validated config split into its stored fields and the ciphertext
    /// of its secret fields.
    async fn log_export_config(
        &self,
        id: &str,
        kind: &DestinationType,
        config: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<(serde_json::Map<String, serde_json::Value>, String), DestinationError> {
        let mut parsed =
            (kind.parse)(config, self.0.allow_private).map_err(DestinationError::Config)?;
        let mut secrets = serde_json::Map::new();
        for field in kind.secret_fields {
            if let Some(value) = parsed.remove(*field) {
                if value.as_str().is_some_and(|value| !value.is_empty()) {
                    secrets.insert((*field).to_owned(), value);
                }
            }
        }
        let ciphertext = if secrets.is_empty() {
            String::new()
        } else {
            let plain = Zeroizing::new(serde_json::Value::Object(secrets).to_string());
            encrypt_async(
                plain.as_str(),
                &secret_aad(id),
                self.0.encryption_key.as_str(),
            )
            .await?
        };
        Ok((parsed, ciphertext))
    }

    /// The decrypted secret fields of a destination.
    pub(crate) async fn log_export_secrets(
        &self,
        destination: &Stored,
    ) -> Result<serde_json::Map<String, serde_json::Value>, &'static str> {
        if destination.secret_ciphertext.is_empty() {
            return Ok(serde_json::Map::new());
        }
        let plain = decrypt_async(
            &destination.secret_ciphertext,
            &secret_aad(&destination.id),
            self.0.encryption_key.as_str(),
        )
        .await?;
        serde_json::from_str::<serde_json::Value>(plain.as_str())
            .ok()
            .and_then(|value| value.as_object().cloned())
            .ok_or("invalid log export destination")
    }

    pub(crate) async fn create_log_export_destination(
        &self,
        input: DestinationInput,
        actor: &str,
    ) -> Result<DestinationView, DestinationError> {
        let database = self.log_export_store().await?;
        validate_limits(&input)?;
        let name = input
            .name
            .clone()
            .ok_or(DestinationError::Invalid("invalid log export destination"))?;
        let kind_id = input
            .kind
            .clone()
            .filter(|kind| (1..=64).contains(&kind.len()))
            .ok_or(DestinationError::Invalid("invalid log export destination"))?;
        let kind = destination_type(&kind_id).ok_or(DestinationError::Invalid(
            "unknown log export destination type",
        ))?;
        let id = random_uuid_v4()?;
        let (config, secret_ciphertext) = self
            .log_export_config(&id, kind, &input.config.clone().unwrap_or_default())
            .await?;
        let now = unix_time_ms()?;
        let destination = Stored {
            id,
            name,
            kind: kind_id,
            enabled: input.enabled.unwrap_or(false),
            config,
            secret_ciphertext,
            batch_size: input.batch_size.unwrap_or(500),
            include_bodies: input.include_bodies.unwrap_or(false),
            max_body_bytes: input.max_body_bytes.unwrap_or(262_144),
            max_rows_per_run: input.max_rows_per_run.unwrap_or(10_000),
            cursor_row_id: 0,
            exported_total: 0,
            last_run_at_unix_ms: None,
            last_status: None,
            last_error: None,
            created_at_unix_ms: now,
            updated_at_unix_ms: now,
        };
        upsert(database, &destination).await?;
        let view = self.log_export_view(database, &destination).await?;
        self.record_audit_event(
            AuditContext {
                action: "log_export.create",
                actor,
                tenant_id: "red",
                target: &view.id,
                resource_type: "log_export_destination",
            },
            None,
            Some(&view),
        )
        .await;
        Ok(view)
    }

    /// Legacy `PUT /api/log-export/destinations/{id}`: present fields replace
    /// the stored ones; a secret sent back as the placeholder, or left out,
    /// keeps the stored value (legacy `mergeSecretFields`).
    pub(crate) async fn update_log_export_destination(
        &self,
        id: &str,
        input: DestinationInput,
        actor: &str,
    ) -> Result<DestinationView, DestinationError> {
        let database = self.log_export_store().await?;
        let mut destination = get(database, id).await?.ok_or(DestinationError::NotFound)?;
        validate_limits(&input)?;
        let before = self.log_export_view(database, &destination).await?;
        if let Some(incoming) = input.config {
            let kind = destination_type(&destination.kind).ok_or(DestinationError::Invalid(
                "unknown log export destination type",
            ))?;
            let stored_secrets = self.log_export_secrets(&destination).await?;
            let mut merged = incoming;
            for field in kind.secret_fields {
                let keep = merged
                    .get(*field)
                    .is_none_or(|value| value.as_str() == Some(SECRET_PLACEHOLDER));
                if keep {
                    match stored_secrets.get(*field) {
                        Some(value) => {
                            merged.insert((*field).to_owned(), value.clone());
                        }
                        None => {
                            merged.remove(*field);
                        }
                    }
                }
            }
            let (config, secret_ciphertext) = self.log_export_config(id, kind, &merged).await?;
            destination.config = config;
            destination.secret_ciphertext = secret_ciphertext;
        }
        if let Some(name) = input.name {
            destination.name = name;
        }
        if let Some(enabled) = input.enabled {
            destination.enabled = enabled;
        }
        if let Some(batch_size) = input.batch_size {
            destination.batch_size = batch_size;
        }
        if let Some(include_bodies) = input.include_bodies {
            destination.include_bodies = include_bodies;
        }
        if let Some(max_body_bytes) = input.max_body_bytes {
            destination.max_body_bytes = max_body_bytes;
        }
        if let Some(max_rows_per_run) = input.max_rows_per_run {
            destination.max_rows_per_run = max_rows_per_run;
        }
        destination.updated_at_unix_ms = unix_time_ms()?;
        upsert(database, &destination).await?;
        let view = self.log_export_view(database, &destination).await?;
        self.record_audit_event(
            AuditContext {
                action: "log_export.update",
                actor,
                tenant_id: "red",
                target: id,
                resource_type: "log_export_destination",
            },
            Some(&before),
            Some(&view),
        )
        .await;
        Ok(view)
    }

    pub(crate) async fn delete_log_export_destination(
        &self,
        id: &str,
        actor: &str,
    ) -> Result<(), DestinationError> {
        let database = self.log_export_store().await?;
        let destination = get(database, id).await?.ok_or(DestinationError::NotFound)?;
        let before = self.log_export_view(database, &destination).await?;
        usage_transaction!(database, async |db| {
            UsageQuery::new("DELETE FROM redrouter_log_export_destinations WHERE id = $1")
                .bind(id)
                .execute(db)
                .await?;
            if db.dialect() != UsageDialect::Sqlite {
                UsageQuery::new(
                    "DELETE FROM redrouter_log_export_receipts WHERE destination_id = $1",
                )
                .bind(id)
                .execute(db)
                .await?;
            }
            Ok(())
        })
        .await?;
        self.record_audit_event(
            AuditContext {
                action: "log_export.delete",
                actor,
                tenant_id: "red",
                target: id,
                resource_type: "log_export_destination",
            },
            Some(&before),
            Option::<&DestinationView>::None,
        )
        .await;
        Ok(())
    }
}

fn destination_error(error: DestinationError) -> Response {
    match error {
        DestinationError::NotFound => {
            api_error(StatusCode::NOT_FOUND, "Log export destination not found")
        }
        DestinationError::Config(details) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": {"message": INVALID_CONFIG, "details": details}})),
        )
            .into_response(),
        DestinationError::Invalid("unknown log export destination type") => api_error(
            StatusCode::BAD_REQUEST,
            "Unknown log export destination type",
        ),
        DestinationError::Invalid(_) => {
            api_error(StatusCode::BAD_REQUEST, "Invalid log export destination")
        }
        DestinationError::Storage(_) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Log export storage unavailable",
        ),
    }
}

macro_rules! log_export_admin {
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

/// `GET /api/log-export/types`.
pub async fn list_types(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let _ = log_export_admin!(state, headers);
    Json(serde_json::json!({"types": describe_types()})).into_response()
}

/// `GET /api/log-export/destinations`.
pub async fn list_destinations(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = log_export_admin!(state, headers);
    match control.log_export_destinations().await {
        Ok(destinations) => Json(serde_json::json!({"destinations": destinations})).into_response(),
        Err(error) => destination_error(DestinationError::Storage(error)),
    }
}

/// `POST /api/log-export/destinations`.
pub async fn create_destination(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Json(input): Json<DestinationInput>,
) -> Response {
    let (control, actor) = log_export_admin!(state, headers);
    match control.create_log_export_destination(input, &actor).await {
        Ok(destination) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"destination": destination})),
        )
            .into_response(),
        Err(error) => destination_error(error),
    }
}

/// `GET /api/log-export/destinations/{id}`.
pub async fn get_destination(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = log_export_admin!(state, headers);
    match control.log_export_destination(&id).await {
        Ok(destination) => Json(serde_json::json!({"destination": destination})).into_response(),
        Err(error) => destination_error(error),
    }
}

/// `PUT /api/log-export/destinations/{id}`.
pub async fn update_destination(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<DestinationInput>,
) -> Response {
    let (control, actor) = log_export_admin!(state, headers);
    match control
        .update_log_export_destination(&id, input, &actor)
        .await
    {
        Ok(destination) => Json(serde_json::json!({"destination": destination})).into_response(),
        Err(error) => destination_error(error),
    }
}

/// `DELETE /api/log-export/destinations/{id}`.
pub async fn delete_destination(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, actor) = log_export_admin!(state, headers);
    match control.delete_log_export_destination(&id, &actor).await {
        Ok(()) => Json(serde_json::json!({"success": true})).into_response(),
        Err(error) => destination_error(error),
    }
}

// --- runner (legacy logExport/runner.ts, the OTLP client and the hourly job) ---

/// Legacy `OTLP_CHUNK_SIZE`, `RETRYABLE_STATUSES`, `MAX_ATTEMPTS`,
/// `RETRY_BASE_DELAY_MS` and `MAX_RETRY_AFTER_MS`.
const OTLP_CHUNK_SIZE: usize = 500;
const OTLP_RETRYABLE: [u16; 6] = [408, 429, 500, 502, 503, 504];
const OTLP_MAX_ATTEMPTS: u32 = 3;
const RETRY_BASE_DELAY_MS: u64 = 500;
const MAX_RETRY_AFTER_MS: u64 = 5_000;
/// Legacy `SEND_TIMEOUT_MS` and `DETAIL_LIMIT`.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const DETAIL_LIMIT: usize = 200;
/// One drain of a destination at a time, across processes too (legacy
/// `inFlight`, which only covered one process).
const RUN_LEASE_MS: i64 = 15 * 60_000;
const JOB_RUN_HISTORY: usize = 20;
const BLOCKED: &str = "Destination blocked by the egress policy";

/// Scheduled runs of this process, newest first (legacy job run history).
static JOB_RUNS: std::sync::Mutex<std::collections::VecDeque<serde_json::Value>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

fn cut(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

/// Legacy `remoteDetail`: capped and sanitized.
fn remote_detail(text: &str) -> String {
    cut(
        &crate::error_sanitization::sanitize_error_message(&cut(text, DETAIL_LIMIT * 2)),
        DETAIL_LIMIT,
    )
}

/// Legacy `DestinationRunResult`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub destination_id: String,
    pub destination_name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub exported: i64,
    pub batches: i64,
    pub cursor_row_id: i64,
    pub pending_after_run: i64,
    pub success: bool,
    pub error: Option<String>,
    pub skipped: bool,
}

struct OtlpClient {
    url: String,
    headers: Vec<(String, String)>,
    service_name: String,
    allow_private: bool,
}

impl OtlpClient {
    /// Legacy `createClientForDestination`: the stored config is checked
    /// again, so a stricter egress policy applies to sends too.
    fn new(
        destination: &Stored,
        secrets: &serde_json::Map<String, serde_json::Value>,
        allow_private: bool,
    ) -> Result<Self, String> {
        let mut config = destination.config.clone();
        config.extend(secrets.clone());
        let config = parse_otlp(&config, allow_private).map_err(|_| {
            format!(
                "Stored configuration for \"{}\" is invalid or incomplete",
                destination.name
            )
        })?;
        let text = |key: &str| {
            config
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Ok(Self {
            url: crate::otlp_logs::logs_url(
                &text("endpoint"),
                config
                    .get("endpointIsFull")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            ),
            headers: crate::otlp_logs::parse_headers(&text("headers")).unwrap_or_default(),
            service_name: text("serviceName"),
            allow_private,
        })
    }

    /// One POST to a resolved and checked address, without redirects.
    async fn post(&self, body: &[u8]) -> Result<reqwest::Response, &'static str> {
        let parsed = reqwest::Url::parse(&self.url).map_err(|_| BLOCKED)?;
        let port = parsed.port_or_known_default().ok_or(BLOCKED)?;
        let (domain, addresses): (Option<String>, Vec<std::net::SocketAddr>) = match parsed.host() {
            Some(url::Host::Ipv4(ip)) => (None, vec![(ip, port).into()]),
            Some(url::Host::Ipv6(ip)) => (None, vec![(ip, port).into()]),
            Some(url::Host::Domain(domain)) => (
                Some(domain.to_owned()),
                tokio::net::lookup_host((domain, port))
                    .await
                    .map_err(|_| "Request failed")?
                    .collect(),
            ),
            None => return Err(BLOCKED),
        };
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|address| !crate::allowed_address(address.ip(), self.allow_private))
        {
            return Err(BLOCKED);
        }
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(SEND_TIMEOUT);
        if let Some(domain) = domain.as_deref() {
            builder = builder.resolve_to_addrs(domain, &addresses);
        }
        let client = builder.build().map_err(|_| "Request failed")?;
        let mut request = client
            .post(parsed)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_vec());
        for (name, value) in &self.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        request.send().await.map_err(|error| {
            if error.is_timeout() {
                "Timed out after 10s"
            } else {
                "Request failed"
            }
        })
    }

    fn body(&self, records: &[crate::otlp_logs::CallLogRecord]) -> Vec<u8> {
        crate::otlp_logs::logs_request(
            records,
            &self.service_name,
            env!("CARGO_PKG_VERSION"),
            unix_time_ms().unwrap_or_default(),
        )
        .to_string()
        .into_bytes()
    }

    /// Legacy `OtlpClient.test`: an empty export.
    async fn test(&self) -> (bool, String) {
        match self.post(&self.body(&[])).await {
            Ok(response) if response.status().is_success() => (
                true,
                format!(
                    "Collector accepted an empty export (HTTP {}).",
                    response.status().as_u16()
                ),
            ),
            Ok(response) => {
                let status = response.status().as_u16();
                let detail = remote_detail(&response.text().await.unwrap_or_default());
                (
                    false,
                    if detail.is_empty() {
                        format!("Collector answered HTTP {status}")
                    } else {
                        format!("Collector answered HTTP {status}: {detail}")
                    },
                )
            }
            Err(error) => (false, error.to_owned()),
        }
    }

    /// Legacy `OtlpClient.send`: chunks of 500, each retried on a retryable
    /// status or a transport error.
    async fn send(&self, records: &[crate::otlp_logs::CallLogRecord]) -> Result<(), String> {
        for chunk in records.chunks(OTLP_CHUNK_SIZE) {
            self.send_chunk(chunk).await?;
        }
        Ok(())
    }

    async fn send_chunk(&self, chunk: &[crate::otlp_logs::CallLogRecord]) -> Result<(), String> {
        let body = self.body(chunk);
        let mut attempt = 1;
        loop {
            match self.post(&body).await {
                Err(error) => {
                    if attempt >= OTLP_MAX_ATTEMPTS || error == BLOCKED {
                        return Err(error.to_owned());
                    }
                    tokio::time::sleep(Duration::from_millis(RETRY_BASE_DELAY_MS << (attempt - 1)))
                        .await;
                }
                Ok(response) if response.status().is_success() => {
                    // A partial success is not retried (OTLP spec): the batch
                    // counts as delivered, as in the legacy.
                    return Ok(());
                }
                Ok(response) => {
                    let status = response.status().as_u16();
                    if !OTLP_RETRYABLE.contains(&status) || attempt >= OTLP_MAX_ATTEMPTS {
                        let detail = remote_detail(&response.text().await.unwrap_or_default());
                        return Err(if detail.is_empty() {
                            format!("OTLP collector answered HTTP {status}")
                        } else {
                            format!("OTLP collector answered HTTP {status}: {detail}")
                        });
                    }
                    let retry_after = response
                        .headers()
                        .get(header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.trim().parse::<f64>().ok())
                        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0);
                    let wait = match retry_after {
                        Some(seconds) => ((seconds * 1_000.0) as u64).min(MAX_RETRY_AFTER_MS),
                        None => RETRY_BASE_DELAY_MS << (attempt - 1),
                    };
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                }
            }
            attempt += 1;
        }
    }
}

struct LogEntry {
    sqlite_cursor: i64,
    log_id: String,
    record: crate::otlp_logs::CallLogRecord,
}

// RedDB 1.54 supports the correlated filter on a single relation, but its
// JOIN parser rejects additional ON predicates. Select bounded ID pages,
// then attach the ledger in batches. No per-record round trips.
async fn red_export_rows(
    db: &mut UsageSession,
    destination_id: &str,
    limit: i64,
) -> Result<Vec<UsageRow>, &'static str> {
    let ids = UsageQuery::new(format!("SELECT id FROM redrouter_request_log {RED_UNDELIVERED} ORDER BY created_at_unix_ms ASC, id ASC LIMIT $2"))
        .bind(destination_id).bind(limit).fetch_all(db).await?;
    let mut rows = Vec::with_capacity(ids.len());
    for page in ids.chunks(100) {
        let mut read = UsageQuery::new("SELECT l.id AS log_id, l.request_id AS request_id, l.created_at_unix_ms AS created_at_unix_ms, l.status AS status, l.provider AS provider, l.model AS model, l.duration_ms AS duration_ms, l.requested_model AS requested_model, l.provider_id AS provider_id, l.key_id AS key_id, l.error AS error, l.protocol AS protocol, u.key_name AS key_name, u.tokens_input AS tokens_input, u.tokens_output AS tokens_output, u.amount_microusd AS amount_microusd, u.pricing_known AS pricing_known FROM redrouter_request_log l LEFT JOIN redrouter_usage_ledger u ON u.event_id = l.usage_event_id WHERE l.id IN (");
        for (i, row) in page.iter().enumerate() {
            if i > 0 {
                read.push(",");
            }
            read.push_bind(row.get::<String>("id")?);
        }
        read.push(") ORDER BY l.created_at_unix_ms ASC, l.id ASC");
        rows.extend(read.fetch_all(db).await?);
    }
    Ok(rows)
}

/// Legacy `getCallLogsForExport` and `attachExportCosts` over the request
/// log: one record per attempt row, its tokens and priced cost from the usage
/// ledger row it settled.
async fn records_after(
    database: &Database,
    destination_id: &str,
    cursor: i64,
    limit: i64,
) -> Result<Vec<LogEntry>, &'static str> {
    let mut db = UsageSession::read(database).await?;
    let sqlite = db.dialect() == UsageDialect::Sqlite;
    let rows = if db.dialect() == UsageDialect::Red {
        red_export_rows(&mut db, destination_id, limit).await?
    } else {
        let position = if sqlite { "l.rowid AS row_id," } else { "" };
        let filter = if sqlite {
            "WHERE l.rowid > $1 ORDER BY l.rowid ASC LIMIT $2".to_owned()
        } else {
            format!("{UNDELIVERED} ORDER BY l.created_at_unix_ms ASC, l.id ASC LIMIT $2")
        };
        let query = UsageQuery::new(format!(
        "SELECT {position} l.id AS log_id, l.request_id, l.created_at_unix_ms, l.status, l.provider, l.model, l.duration_ms, l.requested_model, l.provider_id, l.key_id, l.error, l.protocol, u.key_name, u.tokens_input, u.tokens_output, u.amount_microusd, u.pricing_known FROM redrouter_request_log l LEFT JOIN redrouter_usage_ledger u ON u.event_id = l.usage_event_id AND l.usage_event_id <> '' {filter}"
    ));
        let query = if sqlite {
            query.bind(cursor)
        } else {
            query.bind(destination_id)
        };
        query.bind(limit).fetch_all(&mut db).await?
    };
    rows.iter()
        .map(|row| {
            let invalid = |_| "invalid request log row";
            let text = |key: &str| -> Result<Option<String>, &'static str> {
                row.get::<String>(key)
                    .map_err(invalid)
                    .map(|value| (!value.is_empty()).then_some(value))
            };
            let priced = row.get::<Option<i64>>("pricing_known").map_err(invalid)? == Some(1);
            Ok(LogEntry {
                log_id: row.get("log_id")?,
                sqlite_cursor: if sqlite { row.get("row_id")? } else { 0 },
                record: crate::otlp_logs::CallLogRecord {
                    id: row.get("request_id").map_err(invalid)?,
                    timestamp_unix_ms: Some(row.get("created_at_unix_ms").map_err(invalid)?),
                    status: Some(row.get("status").map_err(invalid)?),
                    provider: text("provider")?,
                    model: text("model")?,
                    duration_ms: Some(row.get("duration_ms").map_err(invalid)?),
                    tokens_in: row.get("tokens_input").map_err(invalid)?,
                    tokens_out: row.get("tokens_output").map_err(invalid)?,
                    cost_usd: row
                        .get::<Option<i64>>("amount_microusd")
                        .map_err(invalid)?
                        .filter(|_| priced)
                        .map(|microusd| microusd as f64 / 1_000_000.0),
                    requested_model: text("requested_model")?,
                    connection_id: text("provider_id")?,
                    api_key_id: text("key_id")?,
                    api_key_name: row
                        .get::<Option<String>>("key_name")
                        .map_err(invalid)?
                        .filter(|name| !name.is_empty()),
                    error: text("error")?,
                    protocol: text("protocol")?,
                },
            })
        })
        .collect()
}

async fn max_row_id(database: &Database) -> Result<i64, &'static str> {
    let mut db = UsageSession::read(database).await?;
    let column = if db.dialect() == UsageDialect::Sqlite {
        "COALESCE(MAX(rowid), 0)"
    } else {
        "COUNT(*)"
    };
    UsageQuery::new(format!(
        "SELECT {column} AS newest FROM redrouter_request_log"
    ))
    .fetch_one(&mut db)
    .await?
    .get("newest")
}

// Never hold a database transaction open while a sink does network I/O.
// A failed send leaves both the receipts and the cursor untouched.
async fn acknowledge(
    database: &Database,
    id: &str,
    cursor: i64,
    batch: &[LogEntry],
) -> Result<i64, &'static str> {
    let count = i64::try_from(batch.len()).map_err(|_| "log export batch too large")?;
    usage_transaction!(database, async |db| {
        let next = if db.dialect() == UsageDialect::Sqlite {
            batch.last().ok_or("empty log export batch")?.sqlite_cursor
        } else {
            for chunk in batch.chunks(100) {
                let mut insert = UsageQuery::new("INSERT INTO redrouter_log_export_receipts (destination_id, log_id, logged_ms) VALUES ");
                for (i, entry) in chunk.iter().enumerate() {
                    if i > 0 { insert.push(","); }
                    insert.push("(").push_bind(id).push(",").push_bind(&entry.log_id)
                        .push(",").push_bind(entry.record.timestamp_unix_ms.ok_or("missing log time")?).push(")");
                }
                insert.execute(db).await?;
            }
            cursor.checked_add(count).ok_or("log export cursor overflow")?
        };
        let changed = UsageQuery::new("UPDATE redrouter_log_export_destinations SET cursor_row_id = $1, exported_total = exported_total + $2 WHERE id = $3 AND cursor_row_id = $4")
            .bind(next).bind(count).bind(id).bind(cursor).execute(db).await?;
        if changed != 1 { return Err("log export cursor changed"); }
        Ok(next)
    }).await
}

impl ControlPlane {
    /// Legacy `runDestinationExport`. Never fails for a destination's own
    /// failure: it is recorded on the destination and returned.
    pub(crate) async fn run_log_export(&self, id: &str) -> Result<Option<RunResult>, &'static str> {
        let database = self.log_export_store().await?;
        let Some(destination) = get(database, id).await? else {
            return Ok(None);
        };
        let mut result = RunResult {
            destination_id: destination.id.clone(),
            destination_name: destination.name.clone(),
            kind: destination.kind.clone(),
            exported: 0,
            batches: 0,
            cursor_row_id: destination.cursor_row_id,
            pending_after_run: 0,
            success: true,
            error: None,
            skipped: false,
        };
        let lease = format!("log-export-{id}");
        let owner = random_token(12)?;
        let now = unix_time_ms()?;
        if !self
            .0
            .database
            .acquire_audit_sink_lease(&lease, &owner, now, now.saturating_add(RUN_LEASE_MS))
            .await?
        {
            result.skipped = true;
            result.pending_after_run =
                pending(database, &destination.id, destination.cursor_row_id).await?;
            return Ok(Some(result));
        }
        let execute = async {
            // A peer may have committed a batch between the first read and our lease.
            let outcome = match get(database, id).await {
                Ok(Some(current)) => self.drain_log_export(database, &current, &mut result).await,
                _ => Err("cannot reload log export destination".to_owned()),
            };
            if let Err(error) = outcome {
                result.success = false;
                result.error = Some(crate::error_sanitization::sanitize_error_message(&error));
            }
            result.pending_after_run = pending(database, id, result.cursor_row_id).await?;
            UsageQuery::new("UPDATE redrouter_log_export_destinations SET last_run_at_unix_ms = $2, last_status = $3, last_error = $4 WHERE id = $1")
            .bind(id)
            .bind(unix_time_ms()?)
            .bind(if result.success { "success" } else { "failure" })
            .bind(result.error.as_deref())
            .execute(&mut UsageSession::read(database).await?)
            .await
            .map_err(|_| "cannot write log export destination")?;
            Ok(Some(result))
        };
        // A slow collector can take longer than one lease. Renew while
        // sending and recording status, without keeping a SQL session open.
        tokio::pin!(execute);
        let mut renew = tokio::time::interval(Duration::from_millis((RUN_LEASE_MS / 3) as u64));
        renew.tick().await;
        let mut expires = now.saturating_add(RUN_LEASE_MS);
        let outcome = loop {
            tokio::select! {
                biased;
                _ = renew.tick() => {
                    let Ok(time) = unix_time_ms() else { break Err("cannot renew log export lease"); };
                    let next = time.saturating_add(RUN_LEASE_MS);
                    if time >= expires || !matches!(database.acquire_audit_sink_lease(&lease, &owner, time, next).await, Ok(true)) {
                        break Err("log export lease lost");
                    }
                    expires = next;
                }
                done = &mut execute => break done,
            }
        };
        let _ = database
            .release_audit_sink_lease(&lease, &owner, unix_time_ms().unwrap_or(now))
            .await;
        outcome
    }

    async fn drain_log_export(
        &self,
        database: &Database,
        destination: &Stored,
        result: &mut RunResult,
    ) -> Result<(), String> {
        if destination_type(&destination.kind).is_none() {
            return Err(format!(
                "Unknown log export destination type \"{}\"",
                destination.kind
            ));
        }
        let secrets = self
            .log_export_secrets(destination)
            .await
            .map_err(str::to_owned)?;
        let client = ExportClient::new(destination, &secrets, self.0.allow_private)?;
        let mut prepared = false;
        // Legacy reconcileCursor: a cursor above the newest row means the
        // request log was pruned and its rowids restarted.
        let mut cursor = destination.cursor_row_id;
        if UsageDialect::of(database)? == UsageDialect::Sqlite
            && cursor > max_row_id(database).await?
        {
            cursor = 0;
            UsageQuery::new(
                "UPDATE redrouter_log_export_destinations SET cursor_row_id = 0 WHERE id = $1",
            )
            .bind(&destination.id)
            .execute(&mut UsageSession::read(database).await?)
            .await
            .map_err(|_| "cannot write log export destination".to_owned())?;
        }
        result.cursor_row_id = cursor;
        let batch_size = destination.batch_size.clamp(1, 10_000);
        let max_rows = destination.max_rows_per_run.max(batch_size);
        // One acknowledgement per accepted OTLP request, even when the
        // operator configured a larger logical batch.
        let batch_size = if matches!(&client, ExportClient::Otlp(_)) {
            batch_size.min(OTLP_CHUNK_SIZE as i64)
        } else {
            batch_size
        };
        while result.exported < max_rows {
            let batch = records_after(
                database,
                &destination.id,
                cursor,
                batch_size.min(max_rows - result.exported),
            )
            .await
            .map_err(str::to_owned)?;
            if batch.is_empty() {
                break;
            }
            // Legacy: the destination is prepared once, before its first batch.
            if !prepared {
                client.prepare().await?;
                prepared = true;
            }
            client.send(&batch).await?;
            let count = i64::try_from(batch.len()).unwrap_or(i64::MAX);
            cursor = acknowledge(database, &destination.id, cursor, &batch).await?;
            result.exported += count;
            result.batches += 1;
            result.cursor_row_id = cursor;
            if count < batch_size {
                break;
            }
        }
        Ok(())
    }

    /// Legacy `POST /api/log-export/destinations/{id}/test`.
    pub(crate) async fn test_log_export(
        &self,
        id: &str,
    ) -> Result<Option<(bool, String)>, &'static str> {
        let database = self.log_export_store().await?;
        let Some(destination) = get(database, id).await? else {
            return Ok(None);
        };
        let secrets = self.log_export_secrets(&destination).await?;
        Ok(Some(
            match ExportClient::new(&destination, &secrets, self.0.allow_private) {
                Ok(client) => client.test().await,
                Err(error) => (false, error),
            },
        ))
    }

    /// Legacy `runAllLogExports`: the enabled destinations, one after the
    /// other.
    async fn run_all_log_exports(&self) -> Result<Vec<RunResult>, &'static str> {
        let database = self.log_export_store().await?;
        let mut results = Vec::new();
        for destination in list(database).await? {
            if destination.enabled {
                if let Some(result) = self.run_log_export(&destination.id).await? {
                    results.push(result);
                }
            }
        }
        Ok(results)
    }

    /// Legacy `GET /api/log-export/status`.
    async fn log_export_status(&self) -> Result<serde_json::Value, &'static str> {
        let database = self.log_export_store().await?;
        let cron = job::configured_cron();
        let runs: Vec<serde_json::Value> = JOB_RUNS
            .lock()
            .map(|runs| runs.iter().cloned().collect())
            .unwrap_or_default();
        Ok(serde_json::json!({
            "job": {"id": job::LOG_EXPORT_JOB_ID, "enabled": job::next_run(&cron, unix_time_ms()?).is_some(), "cron": cron, "timezone": "UTC"},
            "runs": runs,
            "maxCallLogRowId": max_row_id(database).await?,
            "destinations": self.log_export_destinations().await?,
        }))
    }
}

/// `POST /api/log-export/destinations/{id}/run`.
pub async fn run_destination(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = log_export_admin!(state, headers);
    match control.run_log_export(&id).await {
        Ok(Some(result)) => Json(serde_json::json!({"result": result})).into_response(),
        Ok(None) => destination_error(DestinationError::NotFound),
        Err(error) => destination_error(DestinationError::Storage(error)),
    }
}

/// `POST /api/log-export/destinations/{id}/test`: a failed probe is a valid
/// answer, reported as a 200 with `ok: false`.
pub async fn test_destination(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = log_export_admin!(state, headers);
    match control.test_log_export(&id).await {
        Ok(Some((ok, detail))) => Json(serde_json::json!({
            "ok": ok,
            "detail": crate::error_sanitization::sanitize_error_message(&detail),
        }))
        .into_response(),
        Ok(None) => destination_error(DestinationError::NotFound),
        Err(error) => destination_error(DestinationError::Storage(error)),
    }
}

/// `GET /api/log-export/status`.
pub async fn status(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = log_export_admin!(state, headers);
    match control.log_export_status().await {
        Ok(status) => Json(status).into_response(),
        Err(error) => destination_error(DestinationError::Storage(error)),
    }
}

// --- BigQuery call-log table (legacy logExport/destinations/bigquery.ts) ---

/// Legacy `INSERT_CHUNK_SIZE`, `MAX_INSERT_REQUEST_BYTES`,
/// `MAX_INSERT_ATTEMPTS`, `MAX_FRESH_TABLE_ATTEMPTS` and `FRESH_TABLE_DELAY_MS`.
const BIGQUERY_CHUNK_ROWS: usize = 500;
const BIGQUERY_CHUNK_BYTES: usize = 9 * 1024 * 1024;
const BIGQUERY_MAX_ATTEMPTS: u32 = 3;
const BIGQUERY_FRESH_TABLE_ATTEMPTS: u32 = 6;
const BIGQUERY_FRESH_TABLE_DELAY: Duration = Duration::from_secs(2);
/// Legacy `BIGQUERY_CLUSTERING_FIELDS`, most-filtered first.
const BIGQUERY_CLUSTERING_FIELDS: [&str; 4] = ["api_key_name", "provider", "model", "status"];

/// Legacy `BIGQUERY_TABLE_SCHEMA`: one column per Logs dashboard field.
const BIGQUERY_COLUMNS: [(&str, &str, &str); 47] = [
    ("id", "STRING", "REQUIRED"),
    ("timestamp", "TIMESTAMP", "NULLABLE"),
    ("method", "STRING", "NULLABLE"),
    ("path", "STRING", "NULLABLE"),
    ("status", "INT64", "NULLABLE"),
    ("model", "STRING", "NULLABLE"),
    ("requested_model", "STRING", "NULLABLE"),
    ("provider", "STRING", "NULLABLE"),
    ("provider_display", "STRING", "NULLABLE"),
    ("account", "STRING", "NULLABLE"),
    ("connection_id", "STRING", "NULLABLE"),
    ("duration_ms", "INT64", "NULLABLE"),
    ("tokens_in", "INT64", "NULLABLE"),
    ("tokens_out", "INT64", "NULLABLE"),
    ("tokens_cache_read", "INT64", "NULLABLE"),
    ("tokens_cache_write", "INT64", "NULLABLE"),
    ("tokens_reasoning", "INT64", "NULLABLE"),
    ("tokens_compressed", "INT64", "NULLABLE"),
    ("cache_source", "STRING", "NULLABLE"),
    ("request_type", "STRING", "NULLABLE"),
    ("source_format", "STRING", "NULLABLE"),
    ("target_format", "STRING", "NULLABLE"),
    ("api_key_id", "STRING", "NULLABLE"),
    ("api_key_name", "STRING", "NULLABLE"),
    ("combo_name", "STRING", "NULLABLE"),
    ("combo_step_id", "STRING", "NULLABLE"),
    ("combo_execution_key", "STRING", "NULLABLE"),
    ("error_summary", "STRING", "NULLABLE"),
    ("error_type", "STRING", "NULLABLE"),
    ("correlation_id", "STRING", "NULLABLE"),
    ("session_tag", "STRING", "NULLABLE"),
    ("model_pinned", "BOOL", "NULLABLE"),
    ("detail_state", "STRING", "NULLABLE"),
    ("has_request_body", "BOOL", "NULLABLE"),
    ("has_response_body", "BOOL", "NULLABLE"),
    ("has_pipeline_details", "BOOL", "NULLABLE"),
    ("request_body", "STRING", "NULLABLE"),
    ("response_body", "STRING", "NULLABLE"),
    ("pipeline_route_decision", "STRING", "NULLABLE"),
    ("pipeline_client_request", "STRING", "NULLABLE"),
    ("pipeline_openai_request", "STRING", "NULLABLE"),
    ("pipeline_provider_request", "STRING", "NULLABLE"),
    ("pipeline_provider_response", "STRING", "NULLABLE"),
    ("pipeline_client_response", "STRING", "NULLABLE"),
    ("pipeline_error", "STRING", "NULLABLE"),
    ("bodies_truncated", "BOOL", "NULLABLE"),
    ("exported_at", "TIMESTAMP", "NULLABLE"),
];

fn bigquery_schema() -> serde_json::Value {
    serde_json::json!({
        "fields": BIGQUERY_COLUMNS
            .iter()
            .map(|(name, kind, mode)| serde_json::json!({"name": name, "type": kind, "mode": mode}))
            .collect::<Vec<_>>()
    })
}

/// Legacy `toBigQueryRow`. The daemon's request log has no method, path,
/// account, combo, cache or payload columns, so those stay null (and the
/// body flags false): no prompt or answer is ever exported.
fn bigquery_row(record: &crate::otlp_logs::CallLogRecord, exported_at: &str) -> serde_json::Value {
    let mut row = serde_json::Map::new();
    for (name, kind, _) in BIGQUERY_COLUMNS {
        let value = if kind == "BOOL" {
            false.into()
        } else {
            serde_json::Value::Null
        };
        row.insert(name.to_owned(), value);
    }
    let text = |value: &Option<String>| value.clone().map_or(serde_json::Value::Null, Into::into);
    let number = |value: Option<i64>| value.map_or(serde_json::Value::Null, Into::into);
    for (name, value) in [
        ("id", serde_json::Value::from(record.id.as_str())),
        (
            "timestamp",
            record
                .timestamp_unix_ms
                .map_or(serde_json::Value::Null, |ms| iso(ms).into()),
        ),
        ("status", number(record.status)),
        ("model", text(&record.model)),
        ("requested_model", text(&record.requested_model)),
        ("provider", text(&record.provider)),
        ("connection_id", text(&record.connection_id)),
        ("duration_ms", number(record.duration_ms)),
        ("tokens_in", number(record.tokens_in)),
        ("tokens_out", number(record.tokens_out)),
        ("request_type", text(&record.protocol)),
        ("api_key_id", text(&record.api_key_id)),
        ("api_key_name", text(&record.api_key_name)),
        ("error_summary", text(&record.error)),
        ("exported_at", exported_at.into()),
    ] {
        row.insert(name.to_owned(), value);
    }
    serde_json::Value::Object(row)
}

/// Legacy `send` chunking: a chunk closes at 500 rows or 9 MB, whichever
/// comes first; a single larger row still ships on its own.
fn bigquery_chunks(rows: Vec<serde_json::Value>) -> Vec<Vec<serde_json::Value>> {
    let mut chunks = Vec::new();
    let mut chunk: Vec<serde_json::Value> = Vec::new();
    let mut bytes = 0;
    for row in rows {
        let size = row.to_string().len();
        if !chunk.is_empty()
            && (bytes + size > BIGQUERY_CHUNK_BYTES || chunk.len() >= BIGQUERY_CHUNK_ROWS)
        {
            chunks.push(std::mem::take(&mut chunk));
            bytes = 0;
        }
        bytes += size;
        chunk.push(row);
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    chunks
}

/// Legacy `describeFailure`.
fn bigquery_failure(status: u16, body: &serde_json::Value) -> String {
    body["error"]["message"]
        .as_str()
        .filter(|message| !message.is_empty())
        .map_or_else(
            || format!("BigQuery request failed with HTTP {status}"),
            str::to_owned,
        )
}

/// Legacy `bigQueryConfigSchema`.
pub(crate) fn parse_bigquery(
    config: &serde_json::Map<String, serde_json::Value>,
    _allow_private: bool,
) -> Result<serde_json::Map<String, serde_json::Value>, Vec<ConfigIssue>> {
    let mut issues = Vec::new();
    let mut out = serde_json::Map::new();
    let mut text = |field: &str, max: usize, default: Option<&str>, name_only: bool| match config
        .get(field)
        .map(|value| value.as_str())
    {
        Some(Some(value)) => {
            let length = value.chars().count();
            if !(1..=max).contains(&length) {
                issues.push(ConfigIssue {
                    field: field.to_owned(),
                    message: format!("Must contain between 1 and {max} characters"),
                });
            } else if name_only
                && !value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                issues.push(ConfigIssue {
                    field: field.to_owned(),
                    message: if field == "datasetId" {
                        "Dataset id must match [A-Za-z0-9_]+"
                    } else {
                        "Table id must match [A-Za-z0-9_]+"
                    }
                    .to_owned(),
                });
            } else {
                out.insert(field.to_owned(), value.into());
            }
        }
        Some(None) => issues.push(ConfigIssue {
            field: field.to_owned(),
            message: "Expected a string".to_owned(),
        }),
        None => match default {
            Some(default) => {
                out.insert(field.to_owned(), default.into());
            }
            None => issues.push(ConfigIssue {
                field: field.to_owned(),
                message: "Required".to_owned(),
            }),
        },
    };
    text("projectId", 200, None, false);
    text("datasetId", 1024, None, true);
    text("tableId", 1024, None, true);
    text("location", 64, Some("EU"), false);
    text("serviceAccountJson", usize::MAX, None, false);
    match config.get("autoCreate") {
        Some(serde_json::Value::Bool(auto_create)) => {
            out.insert("autoCreate".to_owned(), (*auto_create).into());
        }
        Some(_) => issues.push(ConfigIssue {
            field: "autoCreate".to_owned(),
            message: "Expected a boolean".to_owned(),
        }),
        None => {
            out.insert("autoCreate".to_owned(), true.into());
        }
    }
    match config.get("partitionExpirationDays") {
        Some(value) => match value.as_i64().filter(|days| (0..=3_650).contains(days)) {
            Some(days) => {
                out.insert("partitionExpirationDays".to_owned(), days.into());
            }
            None => issues.push(ConfigIssue {
                field: "partitionExpirationDays".to_owned(),
                message: "Must be a whole number from 0 to 3650".to_owned(),
            }),
        },
        None => {
            out.insert("partitionExpirationDays".to_owned(), 0.into());
        }
    }
    if issues.is_empty() {
        Ok(out)
    } else {
        Err(issues)
    }
}

/// Legacy `bigQueryDestination` form fields.
fn bigquery_fields() -> serde_json::Value {
    serde_json::json!([
        {"key":"projectId","labelFallback":"GCP project id","type":"text","required":true,"placeholder":"my-gcp-project"},
        {"key":"datasetId","labelFallback":"Dataset id","type":"text","required":true,"placeholder":"omniroute"},
        {"key":"tableId","labelFallback":"Table id","type":"text","required":true,"placeholder":"call_logs"},
        {"key":"location","labelFallback":"Dataset location","type":"text","required":true,"placeholder":"EU","helpFallback":"Only used when the dataset has to be created."},
        {"key":"serviceAccountJson","labelFallback":"Service account key (JSON)","type":"textarea","required":true,"secret":true,"helpFallback":"Needs BigQuery Data Editor on the dataset. Stored encrypted, never returned."},
        {"key":"autoCreate","labelFallback":"Create dataset and table if missing","type":"boolean"},
        {"key":"partitionExpirationDays","labelFallback":"Partition retention (days)","type":"number","helpFallback":"0 keeps every partition. Applied when the table is created; clustering is always api_key_name, provider, model, status."}
    ])
}

struct BigQueryClient {
    sink: crate::audit_export::BigQueryAuditSink,
    project_id: String,
    dataset_id: String,
    table_id: String,
    location: String,
    auto_create: bool,
    partition_expiration_days: i64,
    /// Set when this run created the table (legacy `createdTableThisRun`).
    created_table: std::sync::atomic::AtomicBool,
}

impl BigQueryClient {
    fn new(config: &serde_json::Map<String, serde_json::Value>) -> Result<Self, String> {
        let text = |key: &str| {
            config
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let sink =
            crate::audit_export::BigQueryAuditSink::new(crate::audit_export::BigQueryAuditConfig {
                sink_id: "log-export".to_owned(),
                project_id: text("projectId"),
                dataset_id: text("datasetId"),
                table_id: text("tableId"),
                service_account_json: Zeroizing::new(text("serviceAccountJson")),
                batch_size: BIGQUERY_CHUNK_ROWS,
                interval: Duration::from_secs(1),
                tenant_id: None,
                api_key_ids: Vec::new(),
            })
            .map_err(str::to_owned)?;
        Ok(Self {
            sink,
            project_id: text("projectId"),
            dataset_id: text("datasetId"),
            table_id: text("tableId"),
            location: text("location"),
            auto_create: config
                .get("autoCreate")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            partition_expiration_days: config
                .get("partitionExpirationDays")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
            created_table: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn dataset_path(&self) -> String {
        format!("projects/{}/datasets/{}", self.project_id, self.dataset_id)
    }

    fn table_path(&self) -> String {
        format!("{}/tables/{}", self.dataset_path(), self.table_id)
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<(u16, serde_json::Value), String> {
        self.sink
            .call(method, path, body.map(|body| body.to_string().into_bytes()))
            .await
            .map_err(str::to_owned)
    }

    /// Legacy `BigQueryClient.test`.
    async fn test(&self) -> (bool, String) {
        let email = self.sink.client_email().to_owned();
        let dataset = match self
            .call(reqwest::Method::GET, &self.dataset_path(), None)
            .await
        {
            Ok(dataset) => dataset,
            Err(error) => return (false, error),
        };
        if !(200..300).contains(&dataset.0) {
            if dataset.0 == 404 {
                return if self.auto_create {
                    (true, format!("Authenticated as {email}. Dataset {} does not exist yet and will be created on the first export.", self.dataset_id))
                } else {
                    (
                        false,
                        format!(
                            "Dataset {} not found and auto-create is off.",
                            self.dataset_id
                        ),
                    )
                };
            }
            return (false, bigquery_failure(dataset.0, &dataset.1));
        }
        let table = match self
            .call(reqwest::Method::GET, &self.table_path(), None)
            .await
        {
            Ok(table) => table,
            Err(error) => return (false, error),
        };
        if (200..300).contains(&table.0) {
            return (
                true,
                format!(
                    "Authenticated as {email}. Table {}.{} is reachable.",
                    self.dataset_id, self.table_id
                ),
            );
        }
        if table.0 == 404 {
            return if self.auto_create {
                (
                    true,
                    format!(
                        "Authenticated as {email}. Table {} will be created on the first export.",
                        self.table_id
                    ),
                )
            } else {
                (
                    false,
                    format!("Table {} not found and auto-create is off.", self.table_id),
                )
            };
        }
        (false, bigquery_failure(table.0, &table.1))
    }

    /// Legacy `prepare`: create the dataset and the day-partitioned,
    /// clustered table when missing (409 means another run won the race).
    async fn prepare(&self) -> Result<(), String> {
        let (status, body) = self
            .call(reqwest::Method::GET, &self.table_path(), None)
            .await?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if status != 404 {
            return Err(bigquery_failure(status, &body));
        }
        if !self.auto_create {
            return Err(format!(
                "Table {}.{} does not exist and auto-create is off",
                self.dataset_id, self.table_id
            ));
        }
        let (status, body) = self
            .call(reqwest::Method::GET, &self.dataset_path(), None)
            .await?;
        if !(200..300).contains(&status) {
            if status != 404 {
                return Err(bigquery_failure(status, &body));
            }
            let (status, body) = self
                .call(
                    reqwest::Method::POST,
                    &format!("projects/{}/datasets", self.project_id),
                    Some(serde_json::json!({
                        "datasetReference": {"projectId": self.project_id, "datasetId": self.dataset_id},
                        "location": self.location,
                    })),
                )
                .await?;
            if !(200..300).contains(&status) && status != 409 {
                return Err(bigquery_failure(status, &body));
            }
        }
        let (status, body) = self
            .call(
                reqwest::Method::POST,
                &format!("{}/tables", self.dataset_path()),
                Some(bigquery_table(
                    &self.project_id,
                    &self.dataset_id,
                    &self.table_id,
                    self.partition_expiration_days,
                )),
            )
            .await?;
        if !(200..300).contains(&status) && status != 409 {
            return Err(bigquery_failure(status, &body));
        }
        self.created_table
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Fallback attempts share a request ID but have distinct stable log IDs.
    /// A retry reuses the same insertId without suppressing a sibling attempt.
    async fn send(&self, records: &[LogEntry]) -> Result<(), String> {
        if records.is_empty() {
            return Ok(());
        }
        let exported_at = iso(unix_time_ms().map_err(str::to_owned)?);
        let rows = records
            .iter()
            .map(|entry| {
                serde_json::json!({"insertId": entry.log_id, "json": bigquery_row(&entry.record, &exported_at)})
            })
            .collect();
        for chunk in bigquery_chunks(rows) {
            self.insert(chunk).await?;
        }
        Ok(())
    }

    async fn insert(&self, rows: Vec<serde_json::Value>) -> Result<(), String> {
        let count = rows.len();
        let body = serde_json::json!({
            "kind": "bigquery#tableDataInsertAllRequest",
            "skipInvalidRows": false,
            "ignoreUnknownValues": false,
            "rows": rows,
        });
        let path = format!("{}/insertAll", self.table_path());
        let mut fresh_table_attempts = 0;
        let mut attempt = 1;
        loop {
            let (status, response) = self
                .call(reqwest::Method::POST, &path, Some(body.clone()))
                .await?;
            if !(200..300).contains(&status) {
                // A table created moments ago is not yet visible to streaming.
                if status == 404
                    && self
                        .created_table
                        .load(std::sync::atomic::Ordering::Relaxed)
                    && fresh_table_attempts < BIGQUERY_FRESH_TABLE_ATTEMPTS
                {
                    // The legacy loop counts these attempts too.
                    fresh_table_attempts += 1;
                    attempt += 1;
                    tokio::time::sleep(BIGQUERY_FRESH_TABLE_DELAY).await;
                    continue;
                }
                if !OTLP_RETRYABLE.contains(&status) || attempt >= BIGQUERY_MAX_ATTEMPTS {
                    return Err(bigquery_failure(status, &response));
                }
                tokio::time::sleep(Duration::from_millis(RETRY_BASE_DELAY_MS << (attempt - 1)))
                    .await;
                attempt += 1;
                continue;
            }
            // A partial failure is HTTP 200 with insertErrors: the cursor must
            // not move past rows BigQuery never accepted.
            if let Some(errors) = response["insertErrors"]
                .as_array()
                .filter(|errors| !errors.is_empty())
            {
                let first = errors[0]["errors"][0]["message"]
                    .as_str()
                    .unwrap_or("unknown insert error");
                return Err(format!(
                    "BigQuery rejected {} of {count} rows: {first}",
                    errors.len()
                ));
            }
            return Ok(());
        }
    }
}

/// The table the legacy `prepare` creates.
fn bigquery_table(
    project_id: &str,
    dataset_id: &str,
    table_id: &str,
    partition_expiration_days: i64,
) -> serde_json::Value {
    let mut partitioning = serde_json::json!({"type": "DAY", "field": "timestamp"});
    if partition_expiration_days > 0 {
        partitioning["expirationMs"] = (partition_expiration_days * 86_400_000).to_string().into();
    }
    serde_json::json!({
        "tableReference": {"projectId": project_id, "datasetId": dataset_id, "tableId": table_id},
        "schema": bigquery_schema(),
        "timePartitioning": partitioning,
        "clustering": {"fields": BIGQUERY_CLUSTERING_FIELDS},
    })
}

/// The client of a destination type (legacy `LogExportClient`).
enum ExportClient {
    Otlp(OtlpClient),
    BigQuery(Box<BigQueryClient>),
}

impl ExportClient {
    fn new(
        destination: &Stored,
        secrets: &serde_json::Map<String, serde_json::Value>,
        allow_private: bool,
    ) -> Result<Self, String> {
        if destination.kind != "bigquery" {
            return OtlpClient::new(destination, secrets, allow_private).map(Self::Otlp);
        }
        let mut config = destination.config.clone();
        config.extend(secrets.clone());
        let config = parse_bigquery(&config, allow_private).map_err(|_| {
            format!(
                "Stored configuration for \"{}\" is invalid or incomplete",
                destination.name
            )
        })?;
        BigQueryClient::new(&config).map(|client| Self::BigQuery(Box::new(client)))
    }

    async fn test(&self) -> (bool, String) {
        match self {
            Self::Otlp(client) => client.test().await,
            Self::BigQuery(client) => client.test().await,
        }
    }

    async fn prepare(&self) -> Result<(), String> {
        match self {
            Self::Otlp(_) => Ok(()),
            Self::BigQuery(client) => client.prepare().await,
        }
    }

    async fn send(&self, records: &[LogEntry]) -> Result<(), String> {
        match self {
            Self::Otlp(client) => {
                let logs: Vec<_> = records.iter().map(|entry| entry.record.clone()).collect();
                client.send(&logs).await
            }
            Self::BigQuery(client) => client.send(records).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn otlp_configs_are_checked_like_the_legacy_schema() {
        let parsed = parse_otlp(
            &config(serde_json::json!({"endpoint": "  https://otel.example.com ", "extra": 1})),
            false,
        )
        .unwrap();
        // Unknown keys are dropped and defaults applied.
        assert_eq!(
            serde_json::Value::Object(parsed),
            serde_json::json!({"endpoint": "https://otel.example.com", "headers": "", "serviceName": "red-router"})
        );
        let message = |value: serde_json::Value, allow_private: bool| {
            parse_otlp(&config(value), allow_private).unwrap_err()[0]
                .message
                .clone()
        };
        assert_eq!(
            message(
                serde_json::json!({"endpoint": "http://otel.example.com"}),
                false
            ),
            "Must use HTTPS (plain HTTP is only allowed for a loopback collector)"
        );
        assert_eq!(
            message(
                serde_json::json!({"endpoint": "http://localhost:4318"}),
                false
            ),
            "Private and local addresses are blocked (enable private provider URLs to allow them)"
        );
        assert!(parse_otlp(
            &config(serde_json::json!({"endpoint": "http://127.0.0.1:4318"})),
            true
        )
        .is_ok());
        assert_eq!(
            message(
                serde_json::json!({"endpoint": "https://169.254.169.254/v1"}),
                true
            ),
            "Cloud metadata endpoints are not allowed"
        );
        assert_eq!(
            message(
                serde_json::json!({"endpoint": "https://user:pw@otel.example.com"}),
                false
            ),
            "Must be a valid http(s) URL without embedded credentials"
        );
        assert_eq!(
            message(
                serde_json::json!({"endpoint": "https://otel.example.com", "headers": "Host: x"}),
                false
            ),
            "Host is set by the exporter and cannot be overridden"
        );
        let issues = parse_otlp(
            &config(serde_json::json!({"serviceName": "", "endpointIsFull": "yes"})),
            false,
        )
        .unwrap_err();
        let fields: Vec<_> = issues.iter().map(|issue| issue.field.as_str()).collect();
        assert_eq!(fields, ["endpoint", "serviceName", "endpointIsFull"]);
    }

    #[test]
    fn destination_types_describe_their_forms() {
        let types = describe_types();
        let ids: Vec<_> = types
            .as_array()
            .unwrap()
            .iter()
            .map(|kind| kind["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["bigquery", "otlp"]);
        assert_eq!(types[0]["fields"][4]["key"], "serviceAccountJson");
        assert_eq!(types[1]["fields"][1]["secret"], true);
    }

    #[test]
    fn bigquery_configs_tables_and_rows_follow_the_legacy_destination() {
        let parsed = parse_bigquery(
            &config(serde_json::json!({
                "projectId": "proj", "datasetId": "logs", "tableId": "calls",
                "serviceAccountJson": "{}", "extra": true
            })),
            false,
        )
        .unwrap();
        assert_eq!(
            serde_json::Value::Object(parsed),
            serde_json::json!({
                "projectId": "proj", "datasetId": "logs", "tableId": "calls", "location": "EU",
                "serviceAccountJson": "{}", "autoCreate": true, "partitionExpirationDays": 0
            })
        );
        let issues = parse_bigquery(
            &config(serde_json::json!({
                "projectId": "proj", "datasetId": "my-logs", "tableId": "calls",
                "partitionExpirationDays": 3651
            })),
            false,
        )
        .unwrap_err();
        assert_eq!(
            issues,
            [
                ConfigIssue {
                    field: "datasetId".into(),
                    message: "Dataset id must match [A-Za-z0-9_]+".into()
                },
                ConfigIssue {
                    field: "serviceAccountJson".into(),
                    message: "Required".into()
                },
                ConfigIssue {
                    field: "partitionExpirationDays".into(),
                    message: "Must be a whole number from 0 to 3650".into()
                },
            ]
        );

        let table = bigquery_table("proj", "logs", "calls", 30);
        assert_eq!(table["schema"]["fields"].as_array().unwrap().len(), 47);
        assert_eq!(
            table["schema"]["fields"][0],
            serde_json::json!({"name":"id","type":"STRING","mode":"REQUIRED"})
        );
        assert_eq!(
            table["timePartitioning"],
            serde_json::json!({"type": "DAY", "field": "timestamp", "expirationMs": "2592000000"})
        );
        assert_eq!(
            table["clustering"]["fields"],
            serde_json::json!(["api_key_name", "provider", "model", "status"])
        );
        assert!(
            bigquery_table("proj", "logs", "calls", 0)["timePartitioning"]
                .get("expirationMs")
                .is_none()
        );

        let record = crate::otlp_logs::CallLogRecord {
            id: "rq_1".into(),
            timestamp_unix_ms: Some(1_767_323_045_678),
            status: Some(200),
            provider: Some("openai".into()),
            model: Some("gpt-5".into()),
            requested_model: Some("team-combo".into()),
            api_key_name: Some("Team key".into()),
            tokens_in: Some(10),
            ..Default::default()
        };
        let row = bigquery_row(&record, "2026-01-02T03:04:06.000Z");
        let row = row.as_object().unwrap();
        assert_eq!(row.len(), 47);
        assert_eq!(row["timestamp"], "2026-01-02T03:04:05.678Z");
        assert_eq!(row["requested_model"], "team-combo");
        assert_eq!(row["api_key_name"], "Team key");
        assert_eq!(row["tokens_out"], serde_json::Value::Null);
        assert_eq!(row["has_request_body"], false);
        assert_eq!(row["request_body"], serde_json::Value::Null);
        assert_eq!(row["exported_at"], "2026-01-02T03:04:06.000Z");

        // Chunks close at 500 rows or 9 MB, whichever comes first.
        let small = vec![serde_json::json!({"x": 1}); 1_001];
        let sizes: Vec<_> = bigquery_chunks(small).iter().map(Vec::len).collect();
        assert_eq!(sizes, [500, 500, 1]);
        let big = vec![serde_json::json!({"x": "a".repeat(4 * 1024 * 1024)}); 3];
        let sizes: Vec<_> = bigquery_chunks(big).iter().map(Vec::len).collect();
        assert_eq!(sizes, [2, 1]);
        assert_eq!(
            bigquery_failure(
                403,
                &serde_json::json!({"error": {"message": "Access Denied"}})
            ),
            "Access Denied"
        );
        assert_eq!(
            bigquery_failure(500, &serde_json::Value::Null),
            "BigQuery request failed with HTTP 500"
        );
    }
}
