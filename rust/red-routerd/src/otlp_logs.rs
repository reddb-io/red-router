//! OTLP/HTTP JSON log export: the request builder of the legacy
//! `src/lib/logExport/destinations/otlp.ts` and the presets of
//! `src/lib/logExport/otlpTemplates.ts`.
//!
//! One call log becomes one log record. Only metadata leaves the daemon:
//! provider, model, status, latency, token counts, cost and the request id;
//! never a prompt or a response body. Pinned to `otlp_oracle.json`, generated
//! from the legacy functions. The destination store and the runner that sends
//! these requests come with the log export destinations.

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use serde::Serialize;
use serde_json::{json, Value};

/// Legacy `MAX_HEADERS`.
const MAX_HEADERS: usize = 20;
/// Legacy `RESERVED_HEADERS`: set by the exporter itself.
const RESERVED_HEADERS: [&str; 4] = ["content-type", "content-length", "host", "connection"];
const LOG_PATH: &str = "/v1/logs";

/// A preset for an OTLP destination (legacy `OtlpTemplate`). It carries no
/// credential: `<placeholders>` stand for the operator's values.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OtlpTemplate {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    pub(crate) endpoint: &'static str,
    pub(crate) endpoint_is_full: bool,
    pub(crate) headers: &'static str,
    pub(crate) placeholders: &'static [&'static str],
    pub(crate) verified: bool,
    pub(crate) docs_url: &'static str,
    pub(crate) notes: &'static str,
}

/// Legacy `OTLP_TEMPLATES`.
pub(crate) const OTLP_TEMPLATES: [OtlpTemplate; 6] = [
    OtlpTemplate {
        id: "langfuse",
        label: "Langfuse",
        endpoint: "https://cloud.langfuse.com/api/public/otel",
        endpoint_is_full: false,
        headers: "Authorization: Basic <basic-auth>\nx-langfuse-ingestion-version: 4",
        placeholders: &["basic-auth"],
        verified: false,
        docs_url: "https://langfuse.com/docs/opentelemetry/get-started",
        notes: "<basic-auth> is base64(publicKey:secretKey); use langfuseHeaders(). EU cloud shown; US is https://us.cloud.langfuse.com/api/public/otel. Langfuse documents its OTLP endpoint for traces; whether it accepts /v1/logs is unconfirmed, so run the destination test before enabling.",
    },
    OtlpTemplate {
        id: "helicone",
        label: "Helicone",
        endpoint: "https://api.helicone.ai/otel",
        endpoint_is_full: false,
        headers: "Authorization: Bearer <api-key>",
        placeholders: &["api-key"],
        verified: false,
        docs_url: "https://docs.helicone.ai",
        notes: "Endpoint and path are not confirmed against Helicone's docs. Helicone's OpenTelemetry ingestion may be trace-oriented; confirm the URL there, then set endpointIsFull if it differs from the standard /v1/logs path.",
    },
    OtlpTemplate {
        id: "braintrust",
        label: "Braintrust",
        endpoint: "https://api.braintrust.dev/otel",
        endpoint_is_full: false,
        headers: "Authorization: Bearer <api-key>\nx-bt-parent: project_id:<project-id>",
        placeholders: &["api-key", "project-id"],
        verified: false,
        docs_url: "https://www.braintrust.dev/docs/guides/traces/integrations",
        notes: "Braintrust documents this endpoint for traces (/otel/v1/traces). Whether /otel/v1/logs is accepted is unconfirmed; run the destination test before enabling.",
    },
    OtlpTemplate {
        id: "grafana-cloud",
        label: "Grafana Cloud",
        endpoint: "https://otlp-gateway-<zone>.grafana.net/otlp",
        endpoint_is_full: false,
        headers: "Authorization: Basic <basic-auth>",
        placeholders: &["zone", "basic-auth"],
        verified: true,
        docs_url: "https://grafana.com/docs/grafana-cloud/send-data/otlp/send-data-otlp/",
        notes: "<zone> is your stack's region (for example prod-us-central-0). <basic-auth> is base64(instanceId:accessPolicyToken) with the logs:write scope; see basicAuthValue(). Logs land in Loki.",
    },
    OtlpTemplate {
        id: "honeycomb",
        label: "Honeycomb",
        endpoint: "https://api.honeycomb.io",
        endpoint_is_full: false,
        headers: "x-honeycomb-team: <api-key>",
        placeholders: &["api-key"],
        verified: true,
        docs_url: "https://docs.honeycomb.io/send-data/opentelemetry/",
        notes: "US region shown; EU is https://api.eu1.honeycomb.io. The API key needs permission to create datasets; the dataset comes from the service name.",
    },
    OtlpTemplate {
        id: "local-collector",
        label: "Local collector (http://localhost:4318)",
        endpoint: "http://localhost:4318",
        endpoint_is_full: false,
        headers: "",
        placeholders: &[],
        verified: true,
        docs_url: "https://opentelemetry.io/docs/collector/",
        notes: "The default OTLP/HTTP port of the OpenTelemetry Collector. A loopback collector is only reachable with the operator's private-URL opt-in (OMNIROUTE_ALLOW_PRIVATE_PROVIDER_URLS).",
    },
];

/// Legacy `basicAuthValue`: the payload of `Authorization: Basic <value>`.
pub(crate) fn basic_auth_value(user: &str, secret: &str) -> String {
    BASE64_STANDARD.encode(format!("{user}:{secret}"))
}

/// Legacy `fillOtlpTemplate`: replaces `<name>` tokens (`[a-z][a-z0-9-]*`);
/// a token without a supplied value is left in place.
pub(crate) fn fill_template(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let name_len = after
            .char_indices()
            .take_while(|(index, character)| {
                if *index == 0 {
                    character.is_ascii_lowercase()
                } else {
                    character.is_ascii_lowercase()
                        || character.is_ascii_digit()
                        || *character == '-'
                }
            })
            .count();
        let name = &after[..name_len];
        if name_len > 0 && after[name_len..].starts_with('>') {
            match values.iter().find(|(key, _)| *key == name) {
                Some((_, value)) => out.push_str(value),
                None => out.push_str(&rest[open..open + name_len + 2]),
            }
            rest = &after[name_len + 1..];
        } else {
            out.push('<');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Legacy `langfuseHeaders`.
pub(crate) fn langfuse_headers(public_key: &str, secret_key: &str) -> String {
    fill_template(
        OTLP_TEMPLATES[0].headers,
        &[("basic-auth", &basic_auth_value(public_key, secret_key))],
    )
}

/// JavaScript `String#trim` whitespace.
fn js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn header_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&byte))
}

/// Legacy `parseOtlpHeaders`: one `Name: value` per line, in order (a repeated
/// name keeps its first position and its last value).
pub(crate) fn parse_headers(raw: &str) -> Result<Vec<(String, String)>, String> {
    let lines: Vec<&str> = raw
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .map(|line| line.trim_matches(js_whitespace))
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() > MAX_HEADERS {
        return Err(format!("At most {MAX_HEADERS} headers"));
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let Some(separator) = line.find(':').filter(|separator| *separator > 0) else {
            return Err("Each header must be written as Name: value".to_owned());
        };
        let name = line[..separator].trim_matches(js_whitespace);
        let value = line[separator + 1..].trim_matches(js_whitespace);
        if !header_name(name) {
            return Err("A header name is not valid".to_owned());
        }
        if RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
            return Err(format!(
                "{name} is set by the exporter and cannot be overridden"
            ));
        }
        if value
            .chars()
            .any(|character| character <= '\u{1f}' || character == '\u{7f}')
        {
            return Err("A header value contains control characters".to_owned());
        }
        match headers.iter_mut().find(|(existing, _)| existing == name) {
            Some(entry) => entry.1 = value.to_owned(),
            None => headers.push((name.to_owned(), value.to_owned())),
        }
    }
    Ok(headers)
}

/// The fields of one exported call log the OTLP record reads (legacy
/// `LogExportRecord`).
#[derive(Debug, Clone, Default)]
pub(crate) struct CallLogRecord {
    pub(crate) id: String,
    pub(crate) timestamp_unix_ms: Option<i64>,
    pub(crate) status: Option<i64>,
    pub(crate) provider: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) duration_ms: Option<i64>,
    pub(crate) tokens_in: Option<i64>,
    pub(crate) tokens_out: Option<i64>,
    pub(crate) cost_usd: Option<f64>,
    /// Read by the BigQuery row only; the OTLP record never carries them.
    pub(crate) requested_model: Option<String>,
    pub(crate) connection_id: Option<String>,
    pub(crate) api_key_id: Option<String>,
    pub(crate) api_key_name: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) protocol: Option<String>,
}

/// Legacy `severityForStatus`: OTLP INFO 9, WARN 13, ERROR 17, UNSPECIFIED 0.
fn severity(status: Option<i64>) -> (i64, &'static str) {
    match status {
        None => (0, "UNSPECIFIED"),
        Some(status) if status >= 500 => (17, "ERROR"),
        Some(status) if status >= 400 => (13, "WARN"),
        Some(_) => (9, "INFO"),
    }
}

/// Nanoseconds since the epoch as the decimal string OTLP JSON requires.
fn unix_nano(unix_ms: i64) -> String {
    (i128::from(unix_ms) * 1_000_000).to_string()
}

fn string_attribute(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn int_attribute(key: &str, value: i64) -> Value {
    json!({"key": key, "value": {"intValue": value.to_string()}})
}

/// Legacy `toAttributes`: null fields are omitted; no body field is read.
fn attributes(record: &CallLogRecord) -> Vec<Value> {
    let mut attributes = Vec::new();
    if let Some(provider) = record.provider.as_deref().filter(|value| !value.is_empty()) {
        attributes.push(string_attribute("provider", provider));
    }
    if let Some(model) = record.model.as_deref().filter(|value| !value.is_empty()) {
        attributes.push(string_attribute("model", model));
    }
    if let Some(status) = record.status {
        attributes.push(int_attribute("status", status));
    }
    if let Some(duration) = record.duration_ms {
        attributes.push(int_attribute("latency_ms", duration));
    }
    if let Some(tokens) = record.tokens_in {
        attributes.push(int_attribute("tokens_in", tokens));
    }
    if let Some(tokens) = record.tokens_out {
        attributes.push(int_attribute("tokens_out", tokens));
    }
    if record.tokens_in.is_some() || record.tokens_out.is_some() {
        attributes.push(int_attribute(
            "tokens",
            record
                .tokens_in
                .unwrap_or(0)
                .saturating_add(record.tokens_out.unwrap_or(0)),
        ));
    }
    if let Some(cost) = record.cost_usd.filter(|cost| cost.is_finite()) {
        // JSON.stringify writes a whole double without a fraction.
        let cost = if cost.fract() == 0.0 && cost.abs() < 9_007_199_254_740_992.0 {
            Value::from(cost as i64)
        } else {
            Value::from(cost)
        };
        attributes.push(json!({"key": "cost_usd", "value": {"doubleValue": cost}}));
    }
    attributes.push(string_attribute("request_id", &record.id));
    attributes
}

/// Legacy `buildOtlpLogsRequest`. A record without a timestamp takes `now`.
pub(crate) fn logs_request(
    records: &[CallLogRecord],
    service_name: &str,
    version: &str,
    now_unix_ms: i64,
) -> Value {
    let observed = unix_nano(now_unix_ms);
    let log_records: Vec<Value> = records
        .iter()
        .map(|record| {
            let (number, text) = severity(record.status);
            json!({
                "timeUnixNano": unix_nano(record.timestamp_unix_ms.unwrap_or(now_unix_ms)),
                "observedTimeUnixNano": observed,
                "severityNumber": number,
                "severityText": text,
                // A fixed marker: the detail lives in the attributes.
                "body": {"stringValue": "call_log"},
                "attributes": attributes(record),
            })
        })
        .collect();
    json!({
        "resourceLogs": [{
            "resource": {"attributes": [
                string_attribute("service.name", service_name),
                string_attribute("service.version", version),
            ]},
            "scopeLogs": [{
                "scope": {"name": "red-router.call-logs", "version": version},
                "logRecords": log_records,
            }],
        }],
    })
}

/// Legacy `otlpLogsUrl`: `/v1/logs` appended once unless the endpoint is the
/// full logs URL.
pub(crate) fn logs_url(endpoint: &str, endpoint_is_full: bool) -> String {
    let trimmed = endpoint.trim_matches(js_whitespace);
    if endpoint_is_full {
        return trimmed.to_owned();
    }
    let base = trimmed.trim_end_matches('/');
    if base.ends_with(LOG_PATH) {
        base.to_owned()
    } else {
        format!("{base}{LOG_PATH}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("otlp_oracle.json")).unwrap()
    }

    fn record(value: &Value) -> CallLogRecord {
        let int = |key: &str| value[key].as_i64();
        CallLogRecord {
            id: value["id"].as_str().unwrap().to_owned(),
            // The legacy parses an ISO string; an unparsable one takes now.
            timestamp_unix_ms: value["timestamp"]
                .as_str()
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|time| time.timestamp_millis()),
            status: int("status"),
            provider: value["provider"].as_str().map(str::to_owned),
            model: value["model"].as_str().map(str::to_owned),
            duration_ms: int("duration"),
            tokens_in: int("tokensIn"),
            tokens_out: int("tokensOut"),
            cost_usd: value["costUsd"].as_f64(),
            ..CallLogRecord::default()
        }
    }

    #[test]
    fn otlp_requests_match_the_legacy_builder() {
        let oracle = oracle();
        let records: Vec<_> = oracle["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(record)
            .collect();
        assert_eq!(
            logs_request(&records, "red-router", "VERSION", 1_767_323_045_678),
            oracle["request"]
        );
        for row in oracle["severities"].as_array().unwrap() {
            // JSON has no NaN; the legacy maps it like a missing status.
            let status = row["status"].as_i64();
            let (number, text) = severity(status);
            assert_eq!(
                (json!(number), json!(text)),
                (row["number"].clone(), row["text"].clone()),
                "{row}"
            );
        }
        for row in oracle["urls"].as_array().unwrap() {
            assert_eq!(
                logs_url(
                    row["endpoint"].as_str().unwrap(),
                    row["full"].as_bool().unwrap()
                ),
                row["url"].as_str().unwrap(),
                "{row}"
            );
        }
    }

    #[test]
    fn otlp_headers_parse_like_the_legacy() {
        for row in oracle()["headers"].as_array().unwrap() {
            let parsed = parse_headers(row["raw"].as_str().unwrap());
            match row["error"].as_str() {
                Some(error) => assert_eq!(parsed, Err(error.to_owned()), "{row}"),
                None => {
                    let headers: serde_json::Map<String, Value> = parsed
                        .unwrap()
                        .into_iter()
                        .map(|(name, value)| (name, Value::from(value)))
                        .collect();
                    assert_eq!(Value::Object(headers), row["headers"], "{row}");
                }
            }
        }
    }

    #[test]
    fn otlp_templates_match_the_legacy_presets() {
        let oracle = oracle();
        assert_eq!(
            serde_json::to_value(OTLP_TEMPLATES).unwrap(),
            oracle["templates"]
        );
        for row in oracle["fills"].as_array().unwrap() {
            let values: Vec<(String, String)> = row["values"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_owned()))
                .collect();
            let values: Vec<(&str, &str)> = values
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            assert_eq!(
                fill_template(row["text"].as_str().unwrap(), &values),
                row["filled"].as_str().unwrap(),
                "{row}"
            );
        }
        assert_eq!(basic_auth_value("pk-lf-1", "sk-lf-2"), oracle["basicAuth"]);
        assert_eq!(
            langfuse_headers("pk-lf-1", "sk-lf-2"),
            oracle["langfuseHeaders"]
        );
    }
}
