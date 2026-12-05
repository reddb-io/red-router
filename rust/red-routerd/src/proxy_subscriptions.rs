//! Outbound proxy subscriptions (front 10, Track J2; legacy
//! `src/lib/proxySubscription/*` and the `/api/v1/management/proxy-subscriptions`
//! routes). A subscription is a URL whose body lists proxy nodes (base64,
//! Clash YAML or JSON, V2Ray JSON or URI lines). A sync fetches it through
//! the SSRF guard, keeps its HTTP, HTTPS and SOCKS5 nodes as registry entries
//! the subscription owns (`source = subscription`), removes the ones the feed
//! dropped and, while enabled, adds them to the global pool (`global` mode)
//! or to the selected providers' pools (`rule` mode). Enabled subscriptions
//! refresh on their interval.
//!
//! Not ported (declared gaps): nodes that need a local proxy core (`ss`,
//! `vmess`, `vless`, `trojan` and the rest are reported, never routed),
//! `localCoreEndpoint` and the Clash selector control (`controlUrl`,
//! `controlSecret`), which the routes refuse. The YAML reader covers the
//! Clash `proxies:`/`outbounds:` lists (block and flow mappings of scalars),
//! not the whole YAML language. The URL is stored encrypted.
use super::proxy_registry::{
    admin, detach_proxy, fence_proxy, fence_scope, insert_assignment, iso, password_aad,
    retire_proxy, unavailable, username_aad, Assignment, Fail, ProxyColumns, GLOBAL_SCOPE_ID,
};
use super::*;
use crate::usage_store::{transaction, Dialect, Query as DbQuery, Session, UsageRow};
use ::base64::Engine as _;
use axum::body::Bytes;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_proxy_subscriptions (id TEXT PRIMARY KEY, name TEXT NOT NULL, url_ciphertext TEXT NOT NULL, enabled BIGINT NOT NULL, mode TEXT NOT NULL, rule_providers TEXT, update_interval_minutes BIGINT NOT NULL, last_fetched_at TEXT, status TEXT NOT NULL, error TEXT, last_nodes TEXT, last_error_at TEXT, consecutive_failures BIGINT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)";
/// Which registry entries a subscription owns (legacy
/// `proxy_registry.subscription_id`).
pub(crate) const CREATE_MEMBERS: &str = "CREATE TABLE IF NOT EXISTS redrouter_proxy_subscription_members (proxy_id TEXT PRIMARY KEY, subscription_id TEXT NOT NULL)";
const REMOTE_CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_proxy_subscriptions (id TEXT PRIMARY KEY, name TEXT NOT NULL, url_ciphertext TEXT NOT NULL, enabled BIGINT NOT NULL, feed_mode TEXT NOT NULL, rule_providers TEXT, update_interval_minutes BIGINT NOT NULL, last_fetched_at TEXT, status TEXT NOT NULL, feed_error TEXT, last_nodes TEXT, last_error_at TEXT, consecutive_failures BIGINT NOT NULL, created_stamp TEXT NOT NULL, updated_stamp TEXT NOT NULL)";
pub(crate) const CREATE_MEMBERS_INDEX: &str = "CREATE INDEX IF NOT EXISTS redrouter_proxy_feed_members_by_subscription ON redrouter_proxy_subscription_members(subscription_id)";
pub(crate) const CREATE_LEASES: &str = "CREATE TABLE IF NOT EXISTS redrouter_proxy_feed_refresh (subscription_id TEXT PRIMARY KEY, claim_tag TEXT NOT NULL, lease_until_ms BIGINT NOT NULL)";
pub(crate) const REMOTE_SCHEMA: &[&str] = &[
    REMOTE_CREATE,
    CREATE_MEMBERS,
    CREATE_MEMBERS_INDEX,
    CREATE_LEASES,
];

const REFRESH_SCOPE: &str = "proxy-subscriptions";
// Each attempt can make two requests (one redirect). Bound the entire
// network operation, including DNS, and reserve time to commit the result.
const REFRESH_FETCH_BUDGET: Duration = Duration::from_secs(100);
const REFRESH_LEASE_MS: i64 = 120_000;
const STORAGE_ERROR: &str = "proxy subscription storage unavailable";
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;
const DIRECT_TYPES: [&str; 3] = ["http", "https", "socks5"];
const NEEDS_CORE: [&str; 10] = [
    "ss",
    "ssr",
    "vmess",
    "vless",
    "trojan",
    "tuic",
    "hysteria",
    "hysteria2",
    "wireguard",
    "snell",
];

pub(crate) fn url_aad(id: &str) -> String {
    format!("proxy-subscription:{id}:url")
}

/// A node the registry can use directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) host: String,
    pub(crate) port: i64,
    pub(crate) username: Option<String>,
    pub(crate) password: Option<String>,
}

/// A node that needs a local proxy core (legacy `NeedsCoreNode`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CoreNode {
    pub(crate) name: String,
    pub(crate) protocol: String,
    pub(crate) host: Option<String>,
    pub(crate) port: Option<i64>,
    pub(crate) detail: String,
}

/// Legacy `ParsedSubscription`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Parsed {
    pub(crate) nodes: Vec<Node>,
    pub(crate) needs_core: Vec<CoreNode>,
    pub(crate) format: &'static str,
}

enum ParsedNode {
    Direct(Node),
    Core(CoreNode),
}

impl Parsed {
    fn of(format: &'static str) -> Self {
        Self {
            format,
            ..Self::default()
        }
    }

    fn push(&mut self, node: Option<ParsedNode>) {
        match node {
            Some(ParsedNode::Direct(node)) => self.nodes.push(node),
            Some(ParsedNode::Core(node)) => self.needs_core.push(node),
            None => {}
        }
    }

    /// Legacy `redactedNodeSummary`: no credentials.
    pub(crate) fn summary(&self) -> Vec<Value> {
        let direct = self.nodes.iter().map(|node| {
            json!({
                "name": node.name,
                "type": node.kind,
                "host": node.host,
                "port": node.port,
                "rawProtocol": node.kind,
                "hasAuth": node.username.is_some() || node.password.is_some(),
            })
        });
        let core = self.needs_core.iter().map(|node| {
            let mut entry = Map::new();
            entry.insert("name".into(), Value::from(node.name.as_str()));
            entry.insert("rawProtocol".into(), Value::from(node.protocol.as_str()));
            if let Some(host) = &node.host {
                entry.insert("host".into(), Value::from(host.as_str()));
            }
            if let Some(port) = node.port {
                entry.insert("port".into(), Value::from(port));
            }
            entry.insert("detail".into(), Value::from(node.detail.as_str()));
            Value::Object(entry)
        });
        direct.chain(core).collect()
    }
}

/// `decodeURIComponent`, keeping the input when it is malformed (legacy
/// `decodeUserinfo`).
fn decode_component(value: &str) -> String {
    match ::percent_encoding::percent_decode_str(value).decode_utf8() {
        Ok(decoded) => decoded.into_owned(),
        Err(_) => value.to_owned(),
    }
}

/// Node's lenient `Buffer.from(text, "base64")`.
fn lenient_base64(text: &str) -> Vec<u8> {
    let cleaned: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/')
        .collect();
    let engine = ::base64::engine::GeneralPurpose::new(
        &::base64::alphabet::STANDARD,
        ::base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(::base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    // A lone trailing character carries no whole byte; Node drops it.
    let usable = if cleaned.len() % 4 == 1 {
        cleaned.len() - 1
    } else {
        cleaned.len()
    };
    engine.decode(&cleaned[..usable]).unwrap_or_default()
}

/// Legacy `tryDecodeBase64`: canonical base64 of text without control
/// characters, else none.
fn try_decode_base64(text: &str) -> Option<String> {
    if text.len() < 16
        || text.chars().any(char::is_whitespace)
        || !text
            .trim_end_matches('=')
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
        || text.len() - text.trim_end_matches('=').len() > 2
    {
        return None;
    }
    let bare = text.trim_end_matches('=');
    let decoded = ::base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(bare)
        .ok()?;
    let decoded = String::from_utf8_lossy(&decoded).into_owned();
    if decoded.is_empty()
        || decoded
            .chars()
            .any(|c| matches!(c, '\u{0}'..='\u{8}' | '\u{e}'..='\u{1f}'))
    {
        return None;
    }
    Some(decoded)
}

fn protocol_of(raw: Option<&str>) -> Option<String> {
    let name = raw?.trim().to_lowercase();
    (DIRECT_TYPES.contains(&name.as_str()) || NEEDS_CORE.contains(&name.as_str())).then_some(name)
}

/// JavaScript `Number(value)` for the port fields, as an integer.
fn js_port(value: &Value) -> i64 {
    let number = match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Value::Bool(true) => 1.0,
        Value::Bool(false) | Value::Null => 0.0,
        _ => f64::NAN,
    };
    if number.is_finite() && number.fract() == 0.0 && number.abs() < 9e15 {
        number as i64
    } else {
        0
    }
}

/// Legacy `nodeFromClashObject`.
fn node_from_object(object: &Map<String, Value>) -> Option<ParsedNode> {
    let text = |key: &str| object.get(key).and_then(Value::as_str).unwrap_or_default();
    let name = text("name");
    let kind = protocol_of(object.get("type").and_then(Value::as_str));
    let host = text("server");
    let port = object.get("port").map_or(0, js_port);
    if name.is_empty() || host.is_empty() || port == 0 {
        return None;
    }
    let kind = kind?;
    if DIRECT_TYPES.contains(&kind.as_str()) {
        let credential = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        return Some(ParsedNode::Direct(Node {
            name: name.to_owned(),
            kind,
            host: host.to_owned(),
            port,
            username: credential("username"),
            password: credential("password"),
        }));
    }
    Some(ParsedNode::Core(CoreNode {
        name: name.to_owned(),
        detail: format!("{kind}://{host}:{port}"),
        protocol: kind,
        host: Some(host.to_owned()),
        port: Some(port),
    }))
}

/// Legacy `nodeFromUri`.
fn node_from_uri(uri: &str) -> Option<ParsedNode> {
    let parsed = reqwest::Url::parse(uri).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    let hostname = parsed.host_str().unwrap_or_default().to_owned();
    let tag = decode_component(parsed.fragment().unwrap_or_default());
    if scheme == "vmess" {
        let blob = parsed.path().trim_start_matches('/').to_owned();
        let prefix: String = hostname.chars().take(8).collect();
        let name = if tag.is_empty() {
            format!("vmess-{}", if prefix.is_empty() { "node" } else { &prefix })
        } else {
            tag
        };
        let mut host = (!hostname.is_empty()).then_some(hostname);
        let mut port = parsed.port().map(i64::from);
        if !blob.is_empty() {
            if let Ok(value) = serde_json::from_slice::<Value>(&lenient_base64(&blob)) {
                if let Some(add) = value.get("add").and_then(Value::as_str) {
                    host = Some(add.to_owned());
                    let from_json = value.get("port").map_or(0, js_port);
                    if from_json != 0 {
                        port = Some(from_json);
                    }
                }
            }
        }
        let detail = match (&host, port) {
            (Some(host), Some(port)) if !host.is_empty() && port != 0 => {
                format!("vmess://{host}:{port}")
            }
            _ => format!("vmess://{}", blob.chars().take(16).collect::<String>()),
        };
        return Some(ParsedNode::Core(CoreNode {
            name,
            protocol: scheme,
            host,
            port,
            detail,
        }));
    }
    let name = if tag.is_empty() {
        hostname.clone()
    } else {
        tag
    };
    let port = parsed.port().map_or(0, i64::from);
    if hostname.is_empty() || port == 0 {
        return None;
    }
    if DIRECT_TYPES.contains(&scheme.as_str()) {
        let username = (!parsed.username().is_empty()).then(|| decode_component(parsed.username()));
        let password = parsed
            .password()
            .filter(|password| !password.is_empty())
            .map(decode_component);
        return Some(ParsedNode::Direct(Node {
            name,
            kind: scheme,
            host: hostname,
            port,
            username,
            password,
        }));
    }
    if NEEDS_CORE.contains(&scheme.as_str()) {
        return Some(ParsedNode::Core(CoreNode {
            name,
            detail: format!("{scheme}://{hostname}:{port}"),
            protocol: scheme,
            host: Some(hostname),
            port: Some(port),
        }));
    }
    None
}

/// Legacy `collectFromArray`.
fn collect(items: &[Value], format: &'static str) -> Parsed {
    let mut parsed = Parsed::of(format);
    for item in items {
        match item {
            Value::String(uri) => parsed.push(node_from_uri(uri.trim())),
            Value::Object(object) => parsed.push(node_from_object(object)),
            _ => {}
        }
    }
    parsed
}

/// A YAML scalar as JSON: quoted text is a string, plain integers, booleans
/// and nulls are typed like YAML 1.2's core schema, anything else is text.
fn yaml_scalar(raw: &str) -> Value {
    let raw = raw.trim();
    if let Some(inner) = raw
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return Value::from(inner.replace("''", "'"));
    }
    if let Some(inner) = raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return serde_json::from_str::<String>(&format!("\"{inner}\""))
            .map_or_else(|_| Value::from(inner), Value::from);
    }
    let plain = match raw.find(" #") {
        Some(comment) => raw[..comment].trim_end(),
        None => raw,
    };
    match plain {
        "" | "~" | "null" | "Null" | "NULL" => Value::Null,
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        _ => plain
            .parse::<i64>()
            .map_or_else(|_| Value::from(plain), Value::from),
    }
}

/// Split a flow collection's body at top-level commas.
fn split_flow(body: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start, mut quote) = (0_i32, 0, None);
    for (index, c) in body.char_indices() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '{' | '[') => depth += 1,
            (None, '}' | ']') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(&body[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&body[start..]);
    parts
}

/// A `key: value` pair; nested collections become null.
fn yaml_pair(text: &str) -> Option<(String, Value)> {
    let (key, value) = text.split_once(':')?;
    let key = match yaml_scalar(key) {
        Value::String(key) => key,
        other => other.to_string(),
    };
    let value = value.trim();
    let value = if value.starts_with('{') || value.starts_with('[') {
        Value::Null
    } else {
        yaml_scalar(value)
    };
    Some((key, value))
}

fn yaml_flow_mapping(text: &str) -> Option<Map<String, Value>> {
    let body = text
        .trim()
        .strip_prefix('{')?
        .trim_end()
        .strip_suffix('}')?;
    Some(
        split_flow(body)
            .into_iter()
            .filter_map(|part| yaml_pair(part.trim()))
            .collect(),
    )
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// The Clash `proxies:` (or `outbounds:`) list of a YAML document: a block
/// sequence of flow or block mappings of scalars; deeper nesting is skipped.
fn yaml_proxies(content: &str) -> Option<Vec<Value>> {
    let lines: Vec<&str> = content
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .collect();
    let key_at = ["proxies", "outbounds"].iter().find_map(|key| {
        lines.iter().position(|line| {
            indent_of(line) == 0
                && line
                    .strip_prefix(key)
                    .is_some_and(|rest| rest.trim_start().starts_with(':'))
        })
    })?;
    let header = lines[key_at].split_once(':')?.1.trim();
    if header.starts_with('[') {
        let body = header.strip_prefix('[')?.trim_end().strip_suffix(']')?;
        return Some(
            split_flow(body)
                .into_iter()
                .filter_map(|item| {
                    let item = item.trim();
                    if item.starts_with('{') {
                        yaml_flow_mapping(item).map(Value::Object)
                    } else {
                        (!item.is_empty()).then(|| yaml_scalar(item))
                    }
                })
                .collect(),
        );
    }
    let mut items = Vec::new();
    let mut current: Option<(usize, Map<String, Value>)> = None;
    for line in &lines[key_at + 1..] {
        let indent = indent_of(line);
        let trimmed = line.trim();
        if indent == 0 && !trimmed.starts_with('-') {
            break;
        }
        if let Some(item) = trimmed.strip_prefix('-').filter(|_| {
            current
                .as_ref()
                .is_none_or(|(content, _)| indent < *content)
        }) {
            if let Some((_, mapping)) = current.take() {
                items.push(Value::Object(mapping));
            }
            let item = item.trim_start();
            if item.starts_with('{') {
                if let Some(mapping) = yaml_flow_mapping(item) {
                    items.push(Value::Object(mapping));
                }
                continue;
            }
            let content = indent + (trimmed.len() - item.len());
            let mut mapping = Map::new();
            if let Some((key, value)) = yaml_pair(item) {
                mapping.insert(key, value);
            } else if !item.is_empty() {
                items.push(yaml_scalar(item));
                continue;
            }
            current = Some((content, mapping));
            continue;
        }
        if let Some((content, mapping)) = current.as_mut() {
            if indent == *content {
                if let Some((key, value)) = yaml_pair(trimmed) {
                    mapping.insert(key, value);
                }
            }
        }
    }
    if let Some((_, mapping)) = current {
        items.push(Value::Object(mapping));
    }
    Some(items)
}

fn cached_regex(
    pattern: &'static str,
    cell: &'static OnceLock<::regex::Regex>,
) -> &'static ::regex::Regex {
    cell.get_or_init(|| ::regex::Regex::new(pattern).unwrap_or_else(|_| unreachable!()))
}

/// Legacy `parseSubscription`.
pub(crate) fn parse(body: &str) -> Parsed {
    static YAML: OnceLock<::regex::Regex> = OnceLock::new();
    static URI_LINE: OnceLock<::regex::Regex> = OnceLock::new();
    let text = body.trim();
    if text.is_empty() {
        return Parsed::of("empty");
    }
    let decoded = try_decode_base64(text);
    let base64_used = decoded.as_deref().is_some_and(|decoded| decoded != text);
    let content = decoded.as_deref().unwrap_or(text);
    if cached_regex(r"(?m)^\s*(proxies|proxy-providers|outbounds)\s*:", &YAML).is_match(content) {
        let mut parsed = match yaml_proxies(content) {
            Some(items) => collect(&items, "clash-yaml"),
            None => Parsed::of("unknown"),
        };
        if base64_used {
            parsed.format = "base64-lines";
        }
        return parsed;
    }
    if content.starts_with('{') || content.starts_with('[') {
        if let Ok(value) = serde_json::from_str::<Value>(content) {
            if let Some(items) = value.as_array() {
                return collect(items, "v2ray-json");
            }
            if let Some(items) = value.get("proxies").and_then(Value::as_array) {
                return collect(items, "clash-json");
            }
            if let Some(items) = value.get("outbounds").and_then(Value::as_array) {
                return collect(items, "v2ray-json");
            }
        }
    }
    let lines: Vec<&str> = content
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).trim())
        .filter(|line| !line.is_empty())
        .collect();
    if lines
        .iter()
        .any(|line| cached_regex(r"^[a-zA-Z][a-zA-Z0-9+.\-]*://", &URI_LINE).is_match(line))
    {
        let mut parsed = Parsed::of(if base64_used { "base64-lines" } else { "lines" });
        for line in lines {
            parsed.push(node_from_uri(line));
        }
        return parsed;
    }
    Parsed::of("unknown")
}

/// Legacy `isIpv4Blocked` / `isIpv6Blocked`: unspecified and link-local
/// (cloud metadata) always, loopback and private unless local targets are
/// allowed.
pub(crate) fn address_blocked(address: std::net::IpAddr, allow_local: bool) -> bool {
    match address {
        std::net::IpAddr::V4(v4) => {
            let octets = v4.octets();
            if octets[0] == 0 || (octets[0] == 169 && octets[1] == 254) {
                return true;
            }
            !allow_local
                && (octets[0] == 127
                    || octets[0] == 10
                    || (octets[0] == 172 && (16..32).contains(&octets[1]))
                    || (octets[0] == 192 && octets[1] == 168))
        }
        std::net::IpAddr::V6(v6) => {
            if v6.is_unspecified() {
                return true;
            }
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return address_blocked(std::net::IpAddr::V4(mapped), allow_local);
            }
            let first = v6.segments()[0];
            if (0xfe80..=0xfebf).contains(&first) {
                return true;
            }
            !allow_local && (v6.is_loopback() || (first & 0xfe00) == 0xfc00)
        }
    }
}

/// Legacy `isSubscriptionFetchUrlAllowed`: http or https, and an IP literal
/// host must not be blocked (a hostname is checked once resolved).
pub(crate) fn fetch_url_allowed(url: &reqwest::Url, allow_local: bool) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    match url.host() {
        Some(::url::Host::Ipv4(v4)) => !address_blocked(std::net::IpAddr::V4(v4), allow_local),
        Some(::url::Host::Ipv6(v6)) => !address_blocked(std::net::IpAddr::V6(v6), allow_local),
        Some(::url::Host::Domain(domain)) => !domain.is_empty(),
        None => false,
    }
}

/// Legacy `isSubscriptionDue`.
pub(crate) fn is_due(
    enabled: bool,
    last_fetched_at: Option<&str>,
    interval_minutes: i64,
    now_ms: i64,
) -> bool {
    if !enabled {
        return false;
    }
    let Some(last) = last_fetched_at
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.timestamp_millis())
    else {
        return true;
    };
    now_ms - last >= interval_minutes.max(0) * 60_000
}

/// Legacy `redactSubscriptionUrl`: no credentials in what the API returns.
pub(crate) fn redact_url(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut parsed) if !parsed.username().is_empty() || parsed.password().is_some() => {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.to_string()
        }
        _ => url.to_owned(),
    }
}

/// Legacy `subscriptionErrorCode`.
fn error_code(code: &str, detail: Option<&str>) -> String {
    match detail {
        Some(detail) => json!({"code": code, "detail": detail}).to_string(),
        None => json!({"code": code}).to_string(),
    }
}

/// One fetch attempt through the guard: the host is resolved and every
/// address checked, the connection pinned to them, and one redirect followed
/// after the same checks.
async fn fetch_once(url: &reqwest::Url, allow_local: bool) -> Result<String, String> {
    let mut target = url.clone();
    for hop in 0..2 {
        if !fetch_url_allowed(&target, allow_local) {
            return Err("Subscription URL is not allowed (scheme or host blocked)".to_owned());
        }
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(FETCH_TIMEOUT);
        if let Some(::url::Host::Domain(domain)) = target.host() {
            let port = target.port_or_known_default().unwrap_or(443);
            let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((domain, port))
                .await
                .map_err(|error| format!("Subscription host resolution failed: {error}"))?
                .collect();
            if addresses.is_empty() {
                return Err("Subscription host resolution failed: no address".to_owned());
            }
            if addresses
                .iter()
                .any(|address| address_blocked(address.ip(), allow_local))
            {
                return Err("Subscription host resolves to a blocked (internal) address".to_owned());
            }
            builder = builder.resolve_to_addrs(domain, &addresses);
        }
        let client = builder.build().map_err(|error| error.to_string())?;
        let mut response = client
            .get(target.clone())
            .header(header::USER_AGENT, "OmniRoute-ProxySubscription")
            .send()
            .await
            .map_err(|error| error.without_url().to_string())?;
        let status = response.status();
        if status.is_redirection() {
            if hop == 1 {
                return Err("Subscription fetch: too many redirects".to_owned());
            }
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| "Subscription fetch redirected without Location".to_owned())?;
            target = target
                .join(location)
                .map_err(|_| "Subscription fetch redirected without Location".to_owned())?;
            continue;
        }
        if !status.is_success() {
            return Err(format!(
                "Subscription fetch failed: HTTP {}",
                status.as_u16()
            ));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| error.without_url().to_string())?
        {
            if body.len() + chunk.len() > MAX_BODY_BYTES {
                return Err("Subscription fetch failed: body too large".to_owned());
            }
            body.extend_from_slice(&chunk);
        }
        return Ok(String::from_utf8_lossy(&body).into_owned());
    }
    Err("Subscription fetch: too many redirects".to_owned())
}

/// Legacy `isSubscriptionFetchRetryable`.
fn retryable(message: &str) -> bool {
    if message.contains("not allowed") || message.contains("blocked (internal)") {
        return false;
    }
    match message
        .split("HTTP ")
        .nth(1)
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse::<u16>().ok())
    {
        Some(code) => code == 429 || (500..600).contains(&code),
        None => true,
    }
}

/// Legacy `fetchSubscriptionContent`: three attempts, 500 ms then 1 s apart.
async fn fetch(url: &str, allow_local: bool) -> Result<String, String> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| "Subscription URL is not allowed (scheme or host blocked)".to_owned())?;
    let mut last = String::new();
    for attempt in 0..3_u32 {
        match fetch_once(&parsed, allow_local).await {
            Ok(body) => return Ok(body),
            Err(error) => {
                if attempt == 2 || !retryable(&error) {
                    return Err(error);
                }
                last = error;
                tokio::time::sleep(Duration::from_millis(500 << attempt)).await;
            }
        }
    }
    Err(last)
}

#[derive(Clone, Copy)]
struct SubscriptionColumns {
    mode: &'static str,
    error: &'static str,
    created: &'static str,
    updated: &'static str,
}

impl SubscriptionColumns {
    fn for_session(db: &Session) -> Self {
        let proxy = ProxyColumns::for_session(db);
        let (mode, error) = if db.dialect() == Dialect::Sqlite {
            ("mode", "error")
        } else {
            ("feed_mode", "feed_error")
        };
        Self {
            mode,
            error,
            created: proxy.created,
            updated: proxy.updated,
        }
    }

    fn select(self) -> String {
        format!("SELECT id, name, url_ciphertext, enabled, {}, rule_providers, update_interval_minutes, last_fetched_at, status, {}, last_nodes, last_error_at, consecutive_failures, {}, {} FROM redrouter_proxy_subscriptions", self.mode, self.error, self.created, self.updated)
    }
}

/// A stored subscription. Decrypt its URL only when fetching or displaying it.
struct Subscription {
    id: String,
    name: String,
    url_ciphertext: String,
    enabled: bool,
    mode: String,
    rule_providers: Option<Vec<String>>,
    interval_minutes: i64,
    last_fetched_at: Option<String>,
    status: String,
    error: Option<String>,
    last_nodes: Option<Value>,
    last_error_at: Option<String>,
    consecutive_failures: i64,
    created_at: String,
    updated_at: String,
}

impl Subscription {
    /// Legacy `ProxySubscriptionRecord` with the URL redacted.
    fn view(&self, url: &str) -> Value {
        let interval = if self.interval_minutes == 0 {
            60
        } else {
            self.interval_minutes
        };
        json!({
            "id": self.id,
            "name": self.name,
            "url": redact_url(url),
            "enabled": self.enabled,
            "mode": self.mode,
            "ruleProviders": self.rule_providers,
            "localCoreEndpoint": null,
            "updateIntervalMinutes": interval,
            "controlUrl": null,
            "hasControlSecret": false,
            "selectorMinGapSeconds": 60,
            "selectorLastSwitchAt": null,
            "selectorLastSwitchResult": null,
            "selectorLastSwitchMember": null,
            "lastFetchedAt": self.last_fetched_at,
            "status": self.status,
            "error": self.error,
            "lastNodes": self.last_nodes,
            "lastErrorAt": self.last_error_at,
            "consecutiveFailures": self.consecutive_failures,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }

    /// Legacy `resolveTargetScopes`.
    fn targets(&self) -> Vec<(&'static str, String)> {
        match &self.rule_providers {
            Some(providers) if self.mode == "rule" && !providers.is_empty() => providers
                .iter()
                .map(|provider| ("provider", provider.clone()))
                .collect(),
            _ => vec![("global", GLOBAL_SCOPE_ID.to_owned())],
        }
    }
}

/// The validated fields of a create or update body (legacy
/// `proxySubscriptionCreateSchema` / `proxySubscriptionUpdateSchema`).
#[derive(Default)]
struct Payload {
    name: Option<String>,
    url: Option<String>,
    mode: Option<&'static str>,
    rule_providers: Option<Vec<String>>,
    interval_minutes: Option<i64>,
    enabled: Option<bool>,
}

fn bad_request(message: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": message}))).into_response()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": "Subscription not found"})),
    )
        .into_response()
}

/// Local proxy cores and the Clash selector control are declared gaps.
fn refuse_gaps(body: &Map<String, Value>) -> Result<(), &'static str> {
    let filled = |key: &str| match body.get(key) {
        Some(Value::String(text)) => !text.trim().is_empty(),
        _ => false,
    };
    if filled("localCoreEndpoint") {
        return Err("localCoreEndpoint is not supported: local proxy cores are not available");
    }
    if filled("controlUrl") || filled("controlSecret") {
        return Err("controlUrl is not supported: Clash selector control is not available");
    }
    Ok(())
}

fn rule_providers_of(body: &Map<String, Value>) -> Option<Vec<String>> {
    body.get("ruleProviders")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
}

fn create_payload(body: &[u8]) -> Result<Payload, &'static str> {
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(body) else {
        return Err("Invalid JSON body");
    };
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned()
    };
    let (name, url) = (text("name"), text("url"));
    if name.is_empty() {
        return Err("name is required");
    }
    if url.is_empty() {
        return Err("url is required");
    }
    let mode = if body.get("mode").and_then(Value::as_str) == Some("rule") {
        "rule"
    } else {
        "global"
    };
    let rule_providers = rule_providers_of(&body);
    if mode == "rule" && rule_providers.as_ref().is_none_or(Vec::is_empty) {
        return Err("ruleProviders is required when mode is 'rule'");
    }
    refuse_gaps(&body)?;
    let interval = body.get("updateIntervalMinutes").map_or(0, js_port);
    Ok(Payload {
        name: Some(name),
        url: Some(url),
        mode: Some(mode),
        rule_providers,
        interval_minutes: Some(if interval == 0 { 60 } else { interval }),
        enabled: Some(body.get("enabled") == Some(&Value::Bool(true))),
    })
}

fn update_payload(body: &[u8]) -> Result<Payload, &'static str> {
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(body) else {
        return Err("Invalid JSON body");
    };
    refuse_gaps(&body)?;
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(|value| value.trim().to_owned())
    };
    Ok(Payload {
        name: text("name"),
        url: text("url"),
        mode: body.get("mode").and_then(Value::as_str).map(|mode| {
            if mode == "rule" {
                "rule"
            } else {
                "global"
            }
        }),
        rule_providers: rule_providers_of(&body),
        interval_minutes: body
            .get("updateIntervalMinutes")
            .and_then(Value::as_f64)
            .filter(|minutes| minutes.is_finite())
            .map(|minutes| minutes as i64),
        enabled: body.get("enabled").and_then(Value::as_bool),
    })
}

enum RefreshClaim {
    Missing,
    Skip,
    Busy,
    Granted(Zeroizing<String>),
}

async fn read_subscription(
    db: &mut Session,
    id: &str,
) -> Result<Option<Subscription>, &'static str> {
    let columns = SubscriptionColumns::for_session(db);
    DbQuery::new(format!("{} WHERE id = $1", columns.select()))
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(|row| decode_subscription(&row, columns))
        .transpose()
}

fn decode_subscription(
    row: &UsageRow,
    columns: SubscriptionColumns,
) -> Result<Subscription, &'static str> {
    Ok(Subscription {
        id: row.get("id")?,
        name: row.get("name")?,
        url_ciphertext: row.get("url_ciphertext")?,
        enabled: row.get::<i64>("enabled")? != 0,
        mode: if row.get::<String>(columns.mode)? == "rule" {
            "rule"
        } else {
            "global"
        }
        .to_owned(),
        rule_providers: row
            .get::<Option<String>>("rule_providers")?
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok()),
        interval_minutes: row.get("update_interval_minutes")?,
        last_fetched_at: row.get("last_fetched_at")?,
        status: row.get("status")?,
        error: row.get(columns.error)?,
        last_nodes: row
            .get::<Option<String>>("last_nodes")?
            .as_deref()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .filter(Value::is_array),
        last_error_at: row.get("last_error_at")?,
        consecutive_failures: row.get("consecutive_failures")?,
        created_at: row.get(columns.created)?,
        updated_at: row.get(columns.updated)?,
    })
}

async fn invalidate_refresh(db: &mut Session, id: &str) -> Result<(), &'static str> {
    DbQuery::new("UPDATE redrouter_proxy_feed_refresh SET claim_tag = '', lease_until_ms = 0 WHERE subscription_id = $1")
        .bind(id).execute(db).await?;
    Ok(())
}

async fn set_subscription_status(
    db: &mut Session,
    id: &str,
    status: &str,
    error: Option<&str>,
    nodes: Option<&Value>,
    failures: i64,
    stamp: &str,
) -> Result<(), &'static str> {
    let columns = SubscriptionColumns::for_session(db);
    DbQuery::new(format!("UPDATE redrouter_proxy_subscriptions SET status = $1, {} = $2, last_nodes = $3, last_fetched_at = $4, last_error_at = $5, consecutive_failures = $6, {} = $4 WHERE id = $7", columns.error, columns.updated))
        .bind(status)
        .bind(error)
        .bind(nodes.map(Value::to_string))
        .bind(stamp)
        .bind((failures > 0).then_some(stamp))
        .bind(failures)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

async fn owned_proxies(db: &mut Session, id: &str) -> Result<Vec<String>, &'static str> {
    DbQuery::new("SELECT proxy_id FROM redrouter_proxy_subscription_members WHERE subscription_id = $1 ORDER BY proxy_id")
        .bind(id).fetch_all(db).await?.iter().map(|row| row.get("proxy_id")).collect()
}

async fn drop_subscription_proxy(db: &mut Session, id: &str) -> Result<(), &'static str> {
    if fence_proxy(db, id).await? {
        retire_proxy(db, id).await?;
    }
    DbQuery::new("DELETE FROM redrouter_proxy_subscription_members WHERE proxy_id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

async fn set_proxy_switch(db: &mut Session, enabled: bool) -> Result<(), &'static str> {
    let ProxyColumns {
        setting_name: name,
        setting_value: value,
        ..
    } = ProxyColumns::for_session(db);
    DbQuery::new(format!("INSERT INTO redrouter_proxy_settings ({name}, {value}) VALUES ('enabled', $1) ON CONFLICT ({name}) DO UPDATE SET {value} = $1"))
        .bind(if enabled { "true" } else { "false" }).execute(db).await?;
    Ok(())
}

async fn apply_subscription(
    db: &mut Session,
    subscription: &Subscription,
    ids: &[String],
    stamp: &str,
) -> Result<(), &'static str> {
    let active = ProxyColumns::for_session(db).active_member;
    let mut targets = subscription.targets();
    targets.sort();
    targets.dedup();
    for (scope, scope_id) in targets {
        let assignment = Assignment { scope, scope_id };
        fence_scope(db, &assignment, stamp).await?;
        let members = DbQuery::new(format!("SELECT proxy_id, position FROM redrouter_proxy_assignments WHERE scope = $1 AND scope_id = $2 AND {active} ORDER BY position DESC"))
            .bind(scope).bind(&assignment.scope_id).fetch_all(db).await?;
        let present = members
            .iter()
            .map(|row| row.get::<String>("proxy_id"))
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        let mut next = match members.first() {
            Some(row) => row.get::<i64>("position")?.saturating_add(1),
            None => 0,
        };
        for id in ids {
            if !present.contains(id) {
                insert_assignment(db, &assignment, id, next, stamp).await?;
                next = next.saturating_add(1);
            }
        }
    }
    set_proxy_switch(db, true).await
}

async fn recompute_proxy_switch(db: &mut Session) -> Result<(), &'static str> {
    let active = ProxyColumns::for_session(db).active_member;
    let assigned = DbQuery::new(format!(
        "SELECT scope, proxy_id FROM redrouter_proxy_assignments WHERE {active}"
    ))
    .fetch_all(db)
    .await?;
    if assigned.is_empty() {
        return set_proxy_switch(db, false).await;
    }

    // RedWire does not consistently return rows from filtered outer or
    // multi-table joins on this schema. Read the two small ownership sets
    // inside the same transaction.
    let owners =
        DbQuery::new("SELECT proxy_id, subscription_id FROM redrouter_proxy_subscription_members")
            .fetch_all(db)
            .await?
            .iter()
            .map(|row| {
                Ok((
                    row.get::<String>("proxy_id")?,
                    row.get::<String>("subscription_id")?,
                ))
            })
            .collect::<Result<std::collections::HashMap<_, _>, &'static str>>()?;
    let enabled = DbQuery::new("SELECT id FROM redrouter_proxy_subscriptions WHERE enabled = 1")
        .fetch_all(db)
        .await?
        .iter()
        .map(|row| row.get::<String>("id"))
        .collect::<Result<std::collections::HashSet<_>, _>>()?;
    for row in assigned {
        let proxy_id: String = row.get("proxy_id")?;
        match owners.get(&proxy_id) {
            Some(id) if enabled.contains(id) => return set_proxy_switch(db, true).await,
            None if row.get::<String>("scope")? == "global" => {
                return set_proxy_switch(db, true).await
            }
            _ => {}
        }
    }
    set_proxy_switch(db, false).await
}

async fn unapply_subscription(db: &mut Session, id: &str) -> Result<(), &'static str> {
    for proxy_id in owned_proxies(db, id).await? {
        if fence_proxy(db, &proxy_id).await? {
            detach_proxy(db, &proxy_id).await?;
        }
    }
    recompute_proxy_switch(db).await
}

impl ControlPlane {
    async fn subscriptions(&self) -> Result<Vec<Subscription>, Fail> {
        let mut db = self.proxy_session().await?;
        let columns = SubscriptionColumns::for_session(&db);
        DbQuery::new(format!(
            "{} ORDER BY {} DESC, name ASC",
            columns.select(),
            columns.updated
        ))
        .fetch_all(&mut db)
        .await
        .map_err(|_| unavailable())?
        .iter()
        .map(|row| decode_subscription(row, columns).map_err(|_| unavailable()))
        .collect()
    }

    async fn subscription(&self, id: &str) -> Result<Option<Subscription>, Fail> {
        read_subscription(&mut self.proxy_session().await?, id)
            .await
            .map_err(|_| unavailable())
    }

    async fn subscription_url(
        &self,
        subscription: &Subscription,
    ) -> Result<Zeroizing<String>, Fail> {
        self.decrypt_credential(&subscription.url_ciphertext, &url_aad(&subscription.id))
            .await
            .map_err(|_| unavailable())
    }

    async fn subscription_view(&self, subscription: &Subscription) -> Result<Value, Fail> {
        Ok(subscription.view(&self.subscription_url(subscription).await?))
    }

    /// Legacy `upsertProxy` with `claimOwnership: false`: the entry with the
    /// node's host, port and username, if this subscription owns it (updated,
    /// an `error` status healed), else a new owned entry; none when another
    /// owner holds it.
    async fn upsert_subscription_node(
        &self,
        db: &mut Session,
        subscription: &Subscription,
        node: &Node,
        stamp: &str,
    ) -> Result<Option<String>, &'static str> {
        let host = node.host.trim();
        let username = node.username.as_deref().unwrap_or_default().trim();
        let columns = ProxyColumns::for_session(db);
        let candidates = DbQuery::new(format!("SELECT id, username_ciphertext, status FROM redrouter_proxy_registry WHERE host = $1 AND port = $2 AND {}", columns.visible_proxy))
            .bind(host).bind(node.port).fetch_all(db).await?;
        let name = if node.name.is_empty() {
            format!("{} ({}:{})", subscription.name, node.host, node.port)
        } else {
            node.name.clone()
        };
        for candidate in candidates {
            let id: String = candidate.get("id")?;
            let ciphertext: String = candidate.get("username_ciphertext")?;
            let status: String = candidate.get("status")?;
            let Ok(stored) = self
                .decrypt_credential(&ciphertext, &username_aad(&id))
                .await
            else {
                continue;
            };
            if stored.as_str() != username {
                continue;
            }
            let owner = DbQuery::new("SELECT subscription_id FROM redrouter_proxy_subscription_members WHERE proxy_id = $1")
                .bind(&id).fetch_optional(db).await?
                .map(|row| row.get::<String>("subscription_id")).transpose()?;
            if owner.as_deref() != Some(subscription.id.as_str()) || !fence_proxy(db, &id).await? {
                return Ok(None);
            }
            let status = if status == "error" {
                "active".to_owned()
            } else {
                status
            };
            DbQuery::new(format!("UPDATE redrouter_proxy_registry SET name = $1, type = $2, status = $3, {} = $4 WHERE id = $5", columns.updated))
                .bind(&name)
                .bind(&node.kind)
                .bind(&status)
                .bind(stamp)
                .bind(&id)
                .execute(db)
                .await?;
            if let Some(password) = &node.password {
                let sealed = self
                    .encrypt_credential(password, &password_aad(&id))
                    .await
                    .map_err(|_| STORAGE_ERROR)?;
                DbQuery::new(
                    "UPDATE redrouter_proxy_registry SET password_ciphertext = $1 WHERE id = $2",
                )
                .bind(&sealed)
                .bind(&id)
                .execute(db)
                .await?;
            }
            return Ok(Some(id));
        }
        let id = random_uuid_v4().map_err(|_| STORAGE_ERROR)?;
        let username = self
            .encrypt_credential(username, &username_aad(&id))
            .await
            .map_err(|_| STORAGE_ERROR)?;
        let password = self
            .encrypt_credential(
                node.password.as_deref().unwrap_or_default(),
                &password_aad(&id),
            )
            .await
            .map_err(|_| STORAGE_ERROR)?;
        DbQuery::new(format!("INSERT INTO redrouter_proxy_registry (id, name, type, host, port, username_ciphertext, password_ciphertext, region, notes, status, source, family, {}, {}) VALUES ($1, $2, $3, $4, $5, $6, $7, NULL, NULL, 'active', 'subscription', 'auto', $8, $8)", columns.created, columns.updated))
            .bind(&id)
            .bind(&name)
            .bind(&node.kind)
            .bind(host)
            .bind(node.port)
            .bind(&username)
            .bind(&password)
            .bind(stamp)
            .execute(db)
            .await?;
        DbQuery::new("INSERT INTO redrouter_proxy_subscription_members (proxy_id, subscription_id) VALUES ($1, $2)")
            .bind(&id)
            .bind(&subscription.id)
            .execute(db)
            .await?;
        Ok(Some(id))
    }

    /// Claim before fetching so only one replica refreshes a feed at a time.
    /// The transaction is released before contacting the feed.
    async fn claim_subscription(
        &self,
        id: &str,
        token: &str,
        scheduled: bool,
    ) -> Result<RefreshClaim, Fail> {
        transaction!(&self.0.database, REFRESH_SCOPE, async |db| {
            let Some(subscription) = read_subscription(db, id).await? else {
                return Ok(RefreshClaim::Missing);
            };
            let now = unix_time_ms().unwrap_or_default();
            if scheduled && !is_due(
                subscription.enabled, subscription.last_fetched_at.as_deref(),
                subscription.interval_minutes, now,
            ) {
                return Ok(RefreshClaim::Skip);
            }
            let claim = DbQuery::new("SELECT subscription_id FROM redrouter_proxy_feed_refresh WHERE subscription_id = $1 AND lease_until_ms > $2")
                .bind(id).bind(now).fetch_optional(db).await?;
            if claim.is_some() {
                return Ok(if scheduled { RefreshClaim::Skip } else { RefreshClaim::Busy });
            }
            let url = self.subscription_url(&subscription).await.map_err(|_| STORAGE_ERROR)?;
            DbQuery::new("INSERT INTO redrouter_proxy_feed_refresh (subscription_id, claim_tag, lease_until_ms) VALUES ($1, $2, $3) ON CONFLICT (subscription_id) DO UPDATE SET claim_tag = $2, lease_until_ms = $3")
                .bind(id).bind(token).bind(now.saturating_add(REFRESH_LEASE_MS))
                .execute(db).await?;
            Ok(RefreshClaim::Granted(url))
        }).await.map_err(|_| unavailable())
    }

    async fn sync_subscription(&self, id: &str, scheduled: bool) -> Result<Value, Fail> {
        let result = |status: &str, error: Option<&str>| json!({"subscriptionId": id, "nodes": 0, "needsCore": 0, "boundProxies": 0, "status": status, "error": error, "applied": false});
        let token = random_uuid_v4().map_err(|_| unavailable())?;
        let url = match self.claim_subscription(id, &token, scheduled).await? {
            RefreshClaim::Missing => return Ok(result("error", Some("not found"))),
            RefreshClaim::Skip => return Ok(Value::Null),
            RefreshClaim::Busy => {
                return Err(Fail::new(
                    StatusCode::CONFLICT,
                    "Proxy subscription is already refreshing",
                ))
            }
            RefreshClaim::Granted(url) => url,
        };
        let fetched = tokio::time::timeout(REFRESH_FETCH_BUDGET, fetch(&url, self.0.allow_private))
            .await
            .unwrap_or_else(|_| Err("Subscription fetch timed out".to_owned()));
        let parsed = fetched.as_ref().ok().map(|body| parse(body));
        let _mutation = self.0.mutation.lock().await;
        let completed = transaction!(&self.0.database, REFRESH_SCOPE, async |db| {
            let now = unix_time_ms().unwrap_or_default();
            let owns_claim = DbQuery::new("SELECT subscription_id FROM redrouter_proxy_feed_refresh WHERE subscription_id = $1 AND claim_tag = $2 AND lease_until_ms > $3")
                .bind(id).bind(&token).bind(now).fetch_optional(db).await?.is_some();
            if !owns_claim {
                return Ok(None);
            }
            let Some(subscription) = read_subscription(db, id).await? else {
                return Ok(None);
            };
            let stamp = iso(now);
            let result = match (&fetched, &parsed) {
                (Err(error), _) => {
                    let detail = format!("Fetch failed: {error}");
                    set_subscription_status(db, id, "error", Some(&detail), subscription.last_nodes.as_ref(), subscription.consecutive_failures.saturating_add(1), &stamp).await?;
                    result("error", Some(error))
                }
                (_, Some(parsed)) if parsed.format != "unknown" => {
                    self.store_subscription_nodes(db, &subscription, parsed, &stamp).await?
                }
                _ => {
                    let error = error_code("NO_USABLE_NODES", None);
                    set_subscription_status(db, id, "error", Some(&error), subscription.last_nodes.as_ref(), subscription.consecutive_failures.saturating_add(1), &stamp).await?;
                    result("error", Some(&error))
                }
            };
            invalidate_refresh(db, id).await?;
            Ok(Some(result))
        }).await.map_err(|_| unavailable())?;
        match completed {
            Some(value) => Ok(value),
            None if scheduled => Ok(Value::Null),
            None => Err(Fail::new(
                StatusCode::CONFLICT,
                "Proxy subscription changed during refresh",
            )),
        }
    }

    async fn store_subscription_nodes(
        &self,
        db: &mut Session,
        subscription: &Subscription,
        parsed: &Parsed,
        stamp: &str,
    ) -> Result<Value, &'static str> {
        let mut kept = Vec::new();
        for node in &parsed.nodes {
            if (1..=65_535).contains(&node.port) {
                if let Some(id) = self
                    .upsert_subscription_node(db, subscription, node, stamp)
                    .await?
                {
                    kept.push(id);
                }
            }
        }
        kept.sort();
        kept.dedup();
        let mut removed = false;
        for owned in owned_proxies(db, &subscription.id).await? {
            if kept.binary_search(&owned).is_err() {
                drop_subscription_proxy(db, &owned).await?;
                removed = true;
            }
        }
        let warning = (!parsed.needs_core.is_empty()).then(|| {
            let nodes = parsed
                .needs_core
                .iter()
                .map(|node| {
                    format!(
                        "{}://{}{}",
                        node.protocol,
                        node.host.as_deref().unwrap_or_default(),
                        node.port.map(|port| format!(":{port}")).unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            error_code("NEEDS_CORE_NOT_CONFIGURED", Some(&nodes))
        });
        let (status, error) = if kept.is_empty() {
            (
                "error",
                Some(warning.unwrap_or_else(|| error_code("NO_USABLE_NODES", None))),
            )
        } else {
            ("ok", warning)
        };
        let failures = if status == "error" {
            subscription.consecutive_failures.saturating_add(1)
        } else {
            0
        };
        let nodes = Value::Array(parsed.summary());
        set_subscription_status(
            db,
            &subscription.id,
            status,
            error.as_deref(),
            Some(&nodes),
            failures,
            stamp,
        )
        .await?;
        let applied = subscription.enabled && !kept.is_empty();
        if applied {
            apply_subscription(db, subscription, &kept, stamp).await?;
        } else if removed {
            recompute_proxy_switch(db).await?;
        }
        Ok(json!({
            "subscriptionId": subscription.id,
            "nodes": parsed.nodes.len(),
            "needsCore": parsed.needs_core.len(),
            "boundProxies": if applied { kept.len() } else { 0 },
            "status": status,
            "error": error,
            "applied": applied,
        }))
    }

    async fn refresh_after_edit(&self, id: &str) -> Result<(), Fail> {
        // If another replica already claimed the latest configuration, let that
        // refresh finish. A racing update or delete also takes precedence.
        match self.sync_subscription(id, false).await {
            Err(error) if error.is_conflict() => Ok(()),
            result => result.map(|_| ()),
        }
    }

    async fn create_subscription(&self, payload: Payload, actor: &str) -> Result<Value, Fail> {
        let id = random_uuid_v4().map_err(|_| unavailable())?;
        let url = self
            .encrypt_credential(payload.url.as_deref().unwrap_or_default(), &url_aad(&id))
            .await?;
        let stamp = iso(unix_time_ms().unwrap_or_default());
        let enabled = payload.enabled == Some(true);
        {
            let mut db = self.proxy_session().await?;
            let columns = SubscriptionColumns::for_session(&db);
            DbQuery::new(format!("INSERT INTO redrouter_proxy_subscriptions (id, name, url_ciphertext, enabled, {}, rule_providers, update_interval_minutes, last_fetched_at, status, {}, last_nodes, last_error_at, consecutive_failures, {}, {}) VALUES ($1, $2, $3, $4, $5, $6, $7, NULL, 'empty', NULL, NULL, NULL, 0, $8, $8)", columns.mode, columns.error, columns.created, columns.updated))
                .bind(&id).bind(payload.name.as_deref().unwrap_or_default())
                .bind(&url).bind(i64::from(enabled)).bind(payload.mode.unwrap_or("global"))
                .bind(payload.rule_providers.as_ref().map(|providers| json!(providers).to_string()))
                .bind(payload.interval_minutes.unwrap_or(60)).bind(&stamp)
                .execute(&mut db).await.map_err(|_| unavailable())?;
        }
        self.audit_proxy("proxy.subscription.create", actor, &id, None)
            .await;
        if enabled {
            self.refresh_after_edit(&id).await?;
        }
        let subscription = self.subscription(&id).await?.ok_or_else(unavailable)?;
        self.subscription_view(&subscription).await
    }

    async fn update_subscription(
        &self,
        id: &str,
        payload: Payload,
        actor: &str,
    ) -> Result<Option<Value>, Fail> {
        let new_url = match &payload.url {
            Some(url) => Some(self.encrypt_credential(url, &url_aad(id)).await?),
            None => None,
        };
        let mutation = self.0.mutation.lock().await;
        let updated = transaction!(&self.0.database, REFRESH_SCOPE, async |db| {
            let Some(existing) = read_subscription(db, id).await? else {
                return Ok(None);
            };
            let enabled = payload.enabled.unwrap_or(existing.enabled);
            let targets_changed = payload.mode.is_some() || payload.rule_providers.is_some();
            let refresh = new_url.is_some() || enabled != existing.enabled || targets_changed;
            let rule_providers = payload.rule_providers.as_ref().or(existing.rule_providers.as_ref());
            let columns = SubscriptionColumns::for_session(db);
            DbQuery::new(format!("UPDATE redrouter_proxy_subscriptions SET name = $1, url_ciphertext = $2, enabled = $3, {} = $4, rule_providers = $5, update_interval_minutes = $6, {} = $7 WHERE id = $8", columns.mode, columns.updated))
                .bind(payload.name.as_deref().unwrap_or(&existing.name))
                .bind(new_url.as_ref().unwrap_or(&existing.url_ciphertext))
                .bind(i64::from(enabled)).bind(payload.mode.unwrap_or(existing.mode.as_str()))
                .bind(rule_providers.map(|providers| json!(providers).to_string()))
                .bind(payload.interval_minutes.unwrap_or(existing.interval_minutes))
                .bind(iso(unix_time_ms().unwrap_or_default())).bind(id)
                .execute(db).await?;
            if refresh {
                invalidate_refresh(db, id).await?;
            }
            if !enabled || targets_changed {
                unapply_subscription(db, id).await?;
            }
            Ok(Some(enabled && refresh))
        }).await.map_err(|_| unavailable())?;
        drop(mutation);
        let Some(refresh) = updated else {
            return Ok(None);
        };
        self.audit_proxy("proxy.subscription.update", actor, id, None)
            .await;
        if refresh {
            self.refresh_after_edit(id).await?;
        }
        match self.subscription(id).await? {
            Some(subscription) => Ok(Some(self.subscription_view(&subscription).await?)),
            None => Ok(None),
        }
    }

    async fn delete_subscription(&self, id: &str, actor: &str) -> Result<bool, Fail> {
        let mutation = self.0.mutation.lock().await;
        let deleted = transaction!(&self.0.database, REFRESH_SCOPE, async |db| {
            if read_subscription(db, id).await?.is_none() {
                return Ok(false);
            }
            for owned in owned_proxies(db, id).await? {
                drop_subscription_proxy(db, &owned).await?;
            }
            DbQuery::new("DELETE FROM redrouter_proxy_subscriptions WHERE id = $1")
                .bind(id)
                .execute(db)
                .await?;
            DbQuery::new("DELETE FROM redrouter_proxy_feed_refresh WHERE subscription_id = $1")
                .bind(id)
                .execute(db)
                .await?;
            recompute_proxy_switch(db).await?;
            Ok(true)
        })
        .await
        .map_err(|_| unavailable())?;
        drop(mutation);
        if deleted {
            self.audit_proxy("proxy.subscription.delete", actor, id, None)
                .await;
        }
        Ok(deleted)
    }

    /// Refresh due subscriptions once per interval, across all replicas.
    pub fn spawn_proxy_subscriptions(&self) {
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let plane = ControlPlane(inner);
                let Ok(subscriptions) = plane.subscriptions().await else {
                    continue;
                };
                let now = unix_time_ms().unwrap_or_default();
                for subscription in subscriptions {
                    if is_due(
                        subscription.enabled,
                        subscription.last_fetched_at.as_deref(),
                        subscription.interval_minutes,
                        now,
                    ) && plane
                        .sync_subscription(&subscription.id, true)
                        .await
                        .is_err()
                    {
                        eprintln!(
                            "Proxy subscription refresh failed for {}: storage unavailable",
                            subscription.id
                        );
                    }
                }
            }
        });
    }
}

/// Legacy `GET /api/v1/management/proxy-subscriptions`.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    match control.subscriptions().await {
        Ok(items) => {
            let mut views = Vec::with_capacity(items.len());
            for item in items {
                match control.subscription_view(&item).await {
                    Ok(view) => views.push(view),
                    Err(fail) => return fail.response(),
                }
            }
            Json(json!({"items": views})).into_response()
        }
        Err(fail) => fail.response(),
    }
}

/// Legacy `POST /api/v1/management/proxy-subscriptions`.
pub async fn create(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let payload = match create_payload(&body) {
        Ok(payload) => payload,
        Err(message) => return bad_request(message),
    };
    match control.create_subscription(payload, &actor).await {
        Ok(view) => (StatusCode::CREATED, Json(view)).into_response(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `GET /api/v1/management/proxy-subscriptions/{id}`.
pub async fn get_one(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    match control.subscription(&id).await {
        Ok(Some(subscription)) => match control.subscription_view(&subscription).await {
            Ok(view) => Json(view).into_response(),
            Err(fail) => fail.response(),
        },
        Ok(None) => not_found(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `PATCH /api/v1/management/proxy-subscriptions/{id}`.
pub async fn update(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    let payload = match update_payload(&body) {
        Ok(payload) => payload,
        Err(message) => return bad_request(message),
    };
    match control.update_subscription(&id, payload, &actor).await {
        Ok(Some(view)) => Json(view).into_response(),
        Ok(None) => not_found(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `DELETE /api/v1/management/proxy-subscriptions/{id}`.
pub async fn remove(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, actor) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    match control.delete_subscription(&id, &actor).await {
        Ok(true) => Json(json!({"deleted": true})).into_response(),
        Ok(false) => not_found(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `POST /api/v1/management/proxy-subscriptions/{id}/refresh`.
pub async fn refresh(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    match control.sync_subscription(&id, false).await {
        Ok(result) => Json(result).into_response(),
        Err(fail) => fail.response(),
    }
}

/// Legacy `GET /api/v1/management/proxy-subscriptions/{id}/nodes`.
pub async fn nodes(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (control, _) = match admin(&state, &headers).await {
        Ok(found) => found,
        Err(fail) => return fail.response(),
    };
    match control.subscription(&id).await {
        Ok(Some(subscription)) => Json(json!({
            "id": subscription.id,
            "name": subscription.name,
            "mode": subscription.mode,
            "enabled": subscription.enabled,
            "status": subscription.status,
            "error": subscription.error,
            "lastFetchedAt": subscription.last_fetched_at,
            "nodes": subscription.last_nodes.unwrap_or_else(|| json!([])),
        }))
        .into_response(),
        Ok(None) => not_found(),
        Err(fail) => fail.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed_json(parsed: &Parsed) -> Value {
        let nodes: Vec<Value> = parsed
            .nodes
            .iter()
            .map(|node| {
                let mut entry = Map::new();
                entry.insert("name".into(), Value::from(node.name.as_str()));
                entry.insert("type".into(), Value::from(node.kind.as_str()));
                entry.insert("host".into(), Value::from(node.host.as_str()));
                entry.insert("port".into(), Value::from(node.port));
                if let Some(username) = &node.username {
                    entry.insert("username".into(), Value::from(username.as_str()));
                }
                if let Some(password) = &node.password {
                    entry.insert("password".into(), Value::from(password.as_str()));
                }
                entry.insert("rawProtocol".into(), Value::from(node.kind.as_str()));
                Value::Object(entry)
            })
            .collect();
        let core: Vec<Value> = parsed
            .needs_core
            .iter()
            .map(|node| {
                let mut entry = Map::new();
                entry.insert("name".into(), Value::from(node.name.as_str()));
                entry.insert("rawProtocol".into(), Value::from(node.protocol.as_str()));
                if let Some(host) = &node.host {
                    entry.insert("host".into(), Value::from(host.as_str()));
                }
                if let Some(port) = node.port {
                    entry.insert("port".into(), Value::from(port));
                }
                entry.insert("detail".into(), Value::from(node.detail.as_str()));
                Value::Object(entry)
            })
            .collect();
        json!({"nodes": nodes, "needsCore": core, "format": parsed.format})
    }

    // Generated from the legacy parser, fetch guard, due rule and URL
    // redaction (scripts/legacy-oracle/oracles/proxy-subscription-oracle.mjs).
    #[test]
    fn subscriptions_parse_guard_and_schedule_like_the_legacy() {
        let oracle: Value =
            serde_json::from_str(include_str!("proxy_subscription_oracle.json")).unwrap();
        for case in oracle["parsed"].as_array().unwrap() {
            let body = case[0].as_str().unwrap();
            // The oracle has no YAML reader: a YAML body is pinned below.
            if body.starts_with("proxies:") {
                continue;
            }
            let parsed = parse(body);
            assert_eq!(parsed_json(&parsed), case[1], "{body}");
            assert_eq!(Value::Array(parsed.summary()), case[2], "{body}");
        }
        for case in oracle["guards"].as_array().unwrap() {
            let url = case[0].as_str().unwrap();
            let allowed = |local: bool| {
                reqwest::Url::parse(url).is_ok_and(|parsed| fetch_url_allowed(&parsed, local))
            };
            assert_eq!(Value::from(allowed(true)), case[1], "{url}");
            assert_eq!(Value::from(allowed(false)), case[2], "{url}");
        }
        let now = oracle["dueNow"].as_i64().unwrap();
        for case in oracle["due"].as_array().unwrap() {
            assert_eq!(
                Value::from(is_due(
                    case[0].as_bool().unwrap(),
                    case[1].as_str(),
                    case[2].as_i64().unwrap(),
                    now
                )),
                case[3],
                "{case}"
            );
        }
        for case in oracle["redactions"].as_array().unwrap() {
            assert_eq!(
                redact_url(case[0].as_str().unwrap()),
                case[1].as_str().unwrap()
            );
        }
    }

    #[test]
    fn clash_yaml_lists_parse_in_block_and_flow_style() {
        let parsed = parse(
            "port: 7890\nproxies:\n  - name: \"Block A\"\n    type: socks5\n    server: a.example\n    port: 1080\n    username: user\n    password: '12345'\n    ws-opts:\n      path: /x\n  - {name: Flow B, type: HTTP, server: b.example, port: \"8080\", password: 42}\n  - name: Core C\n    type: vmess\n    server: c.example\n    port: 443\n  - name: Missing port\n    type: http\n    server: d.example\nproxy-groups:\n  - name: g\n",
        );
        assert_eq!(parsed.format, "clash-yaml");
        assert_eq!(
            parsed.nodes,
            vec![
                Node {
                    name: "Block A".into(),
                    kind: "socks5".into(),
                    host: "a.example".into(),
                    port: 1080,
                    username: Some("user".into()),
                    password: Some("12345".into()),
                },
                Node {
                    name: "Flow B".into(),
                    kind: "http".into(),
                    host: "b.example".into(),
                    port: 8080,
                    username: None,
                    password: None,
                },
            ]
        );
        assert_eq!(parsed.needs_core.len(), 1);
        assert_eq!(parsed.needs_core[0].detail, "vmess://c.example:443");
        let flow = parse("proxies: [{name: X, type: socks5, server: x.example, port: 1}]");
        assert_eq!(flow.nodes.len(), 1);
        assert_eq!(parse("proxy-providers:\n  p: {}\n").format, "unknown");
        let base64 = ::base64::engine::general_purpose::STANDARD
            .encode("proxies:\n- {name: Y, type: socks5, server: y.example, port: 1080}");
        let wrapped = parse(&base64);
        assert_eq!((wrapped.format, wrapped.nodes.len()), ("base64-lines", 1));
    }

    #[test]
    fn retries_follow_the_legacy_classification() {
        assert!(retryable("Subscription fetch failed: HTTP 503"));
        assert!(retryable("Subscription fetch failed: HTTP 429"));
        assert!(!retryable("Subscription fetch failed: HTTP 404"));
        assert!(!retryable(
            "Subscription URL is not allowed (scheme or host blocked)"
        ));
        assert!(!retryable(
            "Subscription host resolves to a blocked (internal) address"
        ));
        assert!(retryable("connection refused"));
    }
}
