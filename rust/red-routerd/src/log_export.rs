//! Log export destinations: the store and admin API of the legacy
//! `src/lib/db/logExportDestinations.ts`, `src/lib/logExport/{registry,
//! secrets,presenter}.ts` and the `/api/log-export/destinations` and
//! `/api/log-export/types` routes, on the SQLite store like the request log
//! they export.
//!
//! Ported type: `otlp`. The call-log BigQuery table (`bigquery`) is refused
//! until its slice. A destination's cursor is the request log `rowid`, the
//! insertion order, like the legacy `call_logs` rowid (a streamed answer's
//! row is written when its body ends, so `created_at` is not monotonic).
//!
//! Narrower than the legacy on purpose: secret fields are encrypted together
//! under the destination id (the daemon always has a storage key, so the
//! legacy plaintext refusal never applies) and never read back.

use super::*;
use sqlx::any::AnyRow;
use sqlx::AnyPool;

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

fn stored(row: &AnyRow) -> Result<Stored, &'static str> {
    let invalid = |_| "invalid log export destination";
    let config: serde_json::Value =
        serde_json::from_str(&row.try_get::<String, _>("config_json").map_err(invalid)?)
            .map_err(|_| "invalid log export destination")?;
    Ok(Stored {
        id: row.try_get("id").map_err(invalid)?,
        name: row.try_get("name").map_err(invalid)?,
        kind: row.try_get("type").map_err(invalid)?,
        enabled: row.try_get::<i64, _>("enabled").map_err(invalid)? != 0,
        config: config
            .as_object()
            .cloned()
            .ok_or("invalid log export destination")?,
        secret_ciphertext: row.try_get("secret_ciphertext").map_err(invalid)?,
        batch_size: row.try_get("batch_size").map_err(invalid)?,
        include_bodies: row.try_get::<i64, _>("include_bodies").map_err(invalid)? != 0,
        max_body_bytes: row.try_get("max_body_bytes").map_err(invalid)?,
        max_rows_per_run: row.try_get("max_rows_per_run").map_err(invalid)?,
        cursor_row_id: row.try_get("cursor_row_id").map_err(invalid)?,
        exported_total: row.try_get("exported_total").map_err(invalid)?,
        last_run_at_unix_ms: row.try_get("last_run_at_unix_ms").map_err(invalid)?,
        last_status: row.try_get("last_status").map_err(invalid)?,
        last_error: row.try_get("last_error").map_err(invalid)?,
        created_at_unix_ms: row.try_get("created_at_unix_ms").map_err(invalid)?,
        updated_at_unix_ms: row.try_get("updated_at_unix_ms").map_err(invalid)?,
    })
}

pub(crate) async fn list(pool: &AnyPool) -> Result<Vec<Stored>, &'static str> {
    sqlx::query(&format!(
        "SELECT {COLUMNS} FROM redrouter_log_export_destinations ORDER BY created_at_unix_ms ASC, id ASC"
    ))
    .fetch_all(pool)
    .await
    .map_err(|_| "cannot read log export destinations")?
    .iter()
    .map(stored)
    .collect()
}

pub(crate) async fn get(pool: &AnyPool, id: &str) -> Result<Option<Stored>, &'static str> {
    sqlx::query(&format!(
        "SELECT {COLUMNS} FROM redrouter_log_export_destinations WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|_| "cannot read log export destinations")?
    .as_ref()
    .map(stored)
    .transpose()
}

async fn upsert(pool: &AnyPool, destination: &Stored) -> Result<(), &'static str> {
    sqlx::query("INSERT INTO redrouter_log_export_destinations (id, name, type, enabled, config_json, secret_ciphertext, batch_size, include_bodies, max_body_bytes, max_rows_per_run, cursor_row_id, exported_total, last_run_at_unix_ms, last_status, last_error, created_at_unix_ms, updated_at_unix_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17) ON CONFLICT (id) DO UPDATE SET name = $2, enabled = $4, config_json = $5, secret_ciphertext = $6, batch_size = $7, include_bodies = $8, max_body_bytes = $9, max_rows_per_run = $10, updated_at_unix_ms = $17")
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
        .bind(destination.last_run_at_unix_ms)
        .bind(destination.last_status.as_deref())
        .bind(destination.last_error.as_deref())
        .bind(destination.created_at_unix_ms)
        .bind(destination.updated_at_unix_ms)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|_| "cannot write log export destination")
}

/// Request log rows after a cursor (legacy `countCallLogsAfterRowId`).
pub(crate) async fn pending(pool: &AnyPool, cursor_row_id: i64) -> Result<i64, &'static str> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM redrouter_request_log WHERE rowid > $1")
        .bind(cursor_row_id)
        .fetch_one(pool)
        .await
        .map_err(|_| "cannot read the request log")
}

/// A destination type (legacy `LogExportDestinationType` descriptor).
struct DestinationType {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    docs_url: &'static str,
    secret_fields: &'static [&'static str],
    fields: fn() -> serde_json::Value,
}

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
static TYPES: [DestinationType; 1] = [DestinationType {
    id: "otlp",
    label: "OpenTelemetry (OTLP logs)",
    description: "Send call-log metadata (provider, model, status, latency, tokens, cost, request id) to an OTLP/HTTP collector as log records. Prompt and response bodies are never sent.",
    docs_url: "https://opentelemetry.io/docs/specs/otlp/#otlphttp",
    secret_fields: &["headers"],
    fields: otlp_fields,
}];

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
fn parse_otlp(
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

fn secret_aad(id: &str) -> String {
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
    async fn log_export_pool(&self) -> Result<&AnyPool, &'static str> {
        if self.0.native_usage.read().await.is_none() {
            return Err("log export storage unavailable");
        }
        self.0
            .database
            .sql_pool()
            .ok_or("log export storage unavailable")
    }

    /// Legacy `toDestinationView`.
    async fn log_export_view(
        &self,
        pool: &AnyPool,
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
            pending: pending(pool, destination.cursor_row_id).await?,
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
        let pool = self.log_export_pool().await?;
        let mut views = Vec::new();
        for destination in list(pool).await? {
            views.push(self.log_export_view(pool, &destination).await?);
        }
        Ok(views)
    }

    pub(crate) async fn log_export_destination(
        &self,
        id: &str,
    ) -> Result<DestinationView, DestinationError> {
        let pool = self.log_export_pool().await?;
        let destination = get(pool, id).await?.ok_or(DestinationError::NotFound)?;
        Ok(self.log_export_view(pool, &destination).await?)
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
            parse_otlp(config, self.0.allow_private).map_err(DestinationError::Config)?;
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
        let pool = self.log_export_pool().await?;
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
        let kind = destination_type(&kind_id).ok_or(if kind_id == "bigquery" {
            DestinationError::Invalid("log export type is not supported yet")
        } else {
            DestinationError::Invalid("unknown log export destination type")
        })?;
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
        upsert(pool, &destination).await?;
        let view = self.log_export_view(pool, &destination).await?;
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
        let pool = self.log_export_pool().await?;
        let mut destination = get(pool, id).await?.ok_or(DestinationError::NotFound)?;
        validate_limits(&input)?;
        let before = self.log_export_view(pool, &destination).await?;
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
        upsert(pool, &destination).await?;
        let view = self.log_export_view(pool, &destination).await?;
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
        let pool = self.log_export_pool().await?;
        let destination = get(pool, id).await?.ok_or(DestinationError::NotFound)?;
        let before = self.log_export_view(pool, &destination).await?;
        sqlx::query("DELETE FROM redrouter_log_export_destinations WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .map_err(|_| "cannot delete log export destination")?;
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
        DestinationError::Invalid("log export type is not supported yet") => api_error(
            StatusCode::BAD_REQUEST,
            "The BigQuery log export is not ported yet; only otlp destinations are supported",
        ),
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
    fn destination_types_describe_the_otlp_form() {
        let types = describe_types();
        assert_eq!(types[0]["id"], "otlp");
        assert_eq!(types[0]["fields"][1]["secret"], true);
        assert_eq!(types.as_array().unwrap().len(), 1);
    }
}
