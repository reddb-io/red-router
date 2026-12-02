//! The legacy skill builtin handlers (`src/lib/skills/builtins.ts`), the
//! container sandbox they run code in (`sandbox.ts` and
//! `containerProvider.ts`) and the skill output projection
//! (`projectSkillOutputForBoundary` and the failure detection of
//! `executor.ts`), pinned to `skill_builtins_oracle.json`.
//!
//! A skill whose handler names a builtin runs it server-side with the
//! legacy safeguards:
//! - `file_read` and `file_write` stay inside the key's workspace,
//!   `<data dir>/skills/workspaces/<first 24 hex of sha256(key id)>`: an
//!   absolute path, a path leaving the workspace and a path with a
//!   restricted segment (`.env`, `.git`, `.ssh`, `.omniroute`, `.codex`,
//!   `secrets`) refuse; reads and writes are capped at
//!   `SKILLS_MAX_FILE_BYTES` (1 MiB).
//! - `http_request` only reaches public hosts: the URL host and every
//!   address it resolves to must be public (the legacy `public-only` guard,
//!   plus the reserved ranges the daemon's provider guard refuses), the
//!   connection is pinned to the checked address, no proxy is used,
//!   redirects are refused, credential and hop-by-hop request headers are
//!   dropped and the answer is capped at `SKILLS_MAX_HTTP_RESPONSE_BYTES`.
//! - `eval_code` and `execute_command` only run in a container: the
//!   runtime is `SKILLS_SANDBOX_RUNTIME` or the first one found for the
//!   platform (Docker when none is), the image must be allowed (the three
//!   defaults or `SKILLS_ALLOWED_SANDBOX_IMAGES`), the container has no
//!   network (unless both the call and `SKILLS_SANDBOX_NETWORK_ENABLED` ask
//!   for it), drops every capability, runs read-only with tmpfs scratch
//!   space, is killed at its timeout (`SKILLS_SANDBOX_TIMEOUT_MS`, at most
//!   60 s) and its output is capped at `SKILLS_MAX_SANDBOX_OUTPUT_CHARS`.
//!   Without a container runtime the call fails like the legacy one, with
//!   exit code -1 and the spawn error on stderr.
//!
//! Deliberate differences: a backslash separates workspace path segments
//! on every platform, a drive prefix counts as absolute, and a returned
//! workspace path uses `/`; a path that leaves the workspace and comes back
//! (`../<workspace>/x`) refuses; the HTTP response's status text is the
//! canonical one. `web_search` and `web_fetch` run the search and fetch
//! routes' executors for the calling key (`control_plane::search`,
//! `control_plane::web_fetch`).
use serde_json::{json, Map, Value};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The legacy builtin handler names.
pub(crate) const HANDLERS: [&str; 7] = [
    "file_read",
    "file_write",
    "http_request",
    "web_search",
    "web_fetch",
    "eval_code",
    "execute_command",
];

/// The builtin handlers ported so far (all of them).
pub(crate) fn is_ported(handler: &str) -> bool {
    HANDLERS.contains(&handler)
}

/// The control plane and client key a call runs for: the search and fetch
/// builtins use the key's tenant accounts and record its usage.
pub(crate) type Caller<'a> = (
    &'a crate::control_plane::ControlPlane,
    &'a crate::policy::ClientIdentity,
);

const FORBIDDEN_SEGMENTS: [&str; 6] = [".env", ".git", ".ssh", ".omniroute", ".codex", "secrets"];
const ALLOWED_HTTP_METHODS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
const BLOCKED_REQUEST_HEADERS: [&str; 7] = [
    "host",
    "connection",
    "content-length",
    "cookie",
    "set-cookie",
    "authorization",
    "proxy-authorization",
];
const DEFAULT_COMMAND_IMAGE: &str = "alpine:3.20";
const DEFAULT_JS_IMAGE: &str = "node:22-alpine";
const DEFAULT_PYTHON_IMAGE: &str = "python:3.12-alpine";
const MAX_SANDBOX_TIMEOUT_MS: f64 = 60_000.0;
const MAX_HTTP_TIMEOUT_MS: f64 = 60_000.0;
const DEFAULT_HTTP_TIMEOUT_MS: f64 = 10_000.0;
const PUBLIC_HOST_LOOKUP_TIMEOUT_MS: u64 = 5_000;
const BLOCKED_HOST: &str = "Blocked private or local provider URL";

/// The legacy builtin limits, read from the environment once.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Limits {
    pub(crate) max_file_bytes: i64,
    pub(crate) max_http_response_bytes: i64,
    pub(crate) max_sandbox_output_chars: i64,
    pub(crate) sandbox_timeout_ms: i64,
    pub(crate) sandbox_network_enabled: bool,
    pub(crate) allowed_images: Vec<String>,
}

/// JavaScript `Number.parseInt(text, 10)`: leading whitespace, a sign and
/// the leading digits.
fn js_parse_int(text: &str) -> Option<i64> {
    let trimmed = text.trim_start();
    let (negative, rest) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let value = digits.parse::<i64>().ok()?;
    Some(if negative { -value } else { value })
}

impl Limits {
    /// The legacy module constants: `Number.parseInt(env) || default`.
    pub(crate) fn from_env(var: impl Fn(&str) -> Option<String>) -> Self {
        let int = |name: &str, default: i64| {
            var(name)
                .and_then(|text| js_parse_int(&text))
                .filter(|value| *value != 0)
                .unwrap_or(default)
        };
        let network = var("SKILLS_SANDBOX_NETWORK_ENABLED");
        let mut allowed_images: Vec<String> = var("SKILLS_ALLOWED_SANDBOX_IMAGES")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|image| !image.is_empty())
            .map(str::to_owned)
            .collect();
        for image in [
            DEFAULT_COMMAND_IMAGE,
            DEFAULT_JS_IMAGE,
            DEFAULT_PYTHON_IMAGE,
        ] {
            if !allowed_images.iter().any(|allowed| allowed == image) {
                allowed_images.push(image.to_owned());
            }
        }
        Self {
            max_file_bytes: int("SKILLS_MAX_FILE_BYTES", 1_048_576),
            max_http_response_bytes: int("SKILLS_MAX_HTTP_RESPONSE_BYTES", 256_000),
            max_sandbox_output_chars: int("SKILLS_MAX_SANDBOX_OUTPUT_CHARS", 100_000),
            sandbox_timeout_ms: int("SKILLS_SANDBOX_TIMEOUT_MS", 10_000),
            sandbox_network_enabled: matches!(network.as_deref(), Some("1" | "true")),
            allowed_images,
        }
    }

    /// The process limits.
    pub(crate) fn process() -> &'static Limits {
        static LIMITS: std::sync::OnceLock<Limits> = std::sync::OnceLock::new();
        LIMITS.get_or_init(|| Limits::from_env(|name| std::env::var(name).ok()))
    }
}

/// What a builtin call runs with.
pub(crate) struct Context<'a> {
    pub(crate) api_key_id: &'a str,
    /// The workspaces directory (`<data dir>/skills/workspaces`).
    pub(crate) workspaces: PathBuf,
    pub(crate) limits: &'a Limits,
    /// The container runtime; `None` resolves the host's.
    pub(crate) sandbox: Option<SandboxHost>,
    /// The caller, for the search and fetch builtins.
    pub(crate) caller: Option<Caller<'a>>,
}

impl<'a> Context<'a> {
    /// The legacy context of a client key: the data directory's workspaces
    /// and the process limits.
    pub(crate) fn for_key(api_key_id: &'a str, caller: Option<Caller<'a>>) -> Self {
        let data_dir = crate::data_paths::resolve_data_dir(
            &crate::data_paths::DataDirEnv::from_process(),
            false,
        );
        Self {
            api_key_id,
            workspaces: data_dir.join("skills").join("workspaces"),
            limits: Limits::process(),
            sandbox: None,
            caller,
        }
    }
}

/// Runs a ported builtin handler: `None` when the handler is not one, else
/// its result or the error it throws.
pub(crate) async fn run(
    handler: &str,
    input: &Value,
    context: &Context<'_>,
) -> Option<Result<Value, String>> {
    Some(match handler {
        "file_read" => file_read(input, context).await,
        "file_write" => file_write(input, context).await,
        "http_request" => http_request(input, context).await,
        "web_search" => web_search(input, context).await,
        "web_fetch" => web_fetch(input, context).await,
        "eval_code" => match plan_eval_code(input, context.limits) {
            Ok(plan) => Ok(run_plan(plan, context).await),
            Err(error) => Err(error),
        },
        "execute_command" => match plan_execute_command(input, context.limits) {
            Ok(plan) => Ok(run_plan(plan, context).await),
            Err(error) => Err(error),
        },
        _ => return None,
    })
}

// ----- JavaScript value helpers -----

/// JavaScript truthiness.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// JavaScript `Number(value)`.
fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Value::Array(items) if items.is_empty() => 0.0,
        Value::Array(items) if items.len() == 1 => match &items[0] {
            Value::Array(_) | Value::Object(_) => f64::NAN,
            item => js_number(&Value::String(js_string(item))),
        },
        _ => f64::NAN,
    }
}

/// JavaScript `String(number)`.
fn js_number_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let magnitude = value.abs();
    if (1e-6..1e21).contains(&magnitude) {
        return format!("{value}");
    }
    let text = format!("{value:e}");
    match text.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => text,
    }
}

/// JavaScript `String(value)` for a primitive.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match (number.as_i64(), number.as_u64()) {
            (Some(int), _) => int.to_string(),
            (_, Some(int)) => int.to_string(),
            _ => js_number_string(number.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

/// Legacy `normalizePositiveInteger`.
fn positive_integer(value: Option<&Value>, fallback: f64, max: f64) -> f64 {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return fallback;
    };
    let parsed = js_number(value);
    if parsed.fract() != 0.0 || !parsed.is_finite() || parsed <= 0.0 {
        return fallback;
    }
    parsed.min(max)
}

/// A non-empty string field.
fn required_text<'v>(input: &'v Value, field: &str) -> Option<&'v str> {
    input
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// JavaScript `text.length` in UTF-16 units.
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// JavaScript `text.slice(0, units)`, ending on a character boundary.
fn js_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, ch) in text.char_indices() {
        used += ch.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

// ----- Workspace files -----

/// Legacy `getContextId`: the first 24 hex digits of the key id's SHA-256.
pub(crate) fn context_id(api_key_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let key = if api_key_id.is_empty() {
        "anonymous"
    } else {
        api_key_id
    };
    hex::encode(Sha256::digest(key.as_bytes()))[..24].to_owned()
}

/// Legacy `resolveWorkspacePath`: the file inside the key's workspace and
/// its workspace-relative path.
pub(crate) fn resolve_workspace_path(
    workspaces: &Path,
    api_key_id: &str,
    input: &str,
) -> Result<(PathBuf, String), &'static str> {
    let drive = input.len() >= 2
        && input.as_bytes()[0].is_ascii_alphabetic()
        && input.as_bytes()[1] == b':';
    if input.starts_with(['/', '\\']) || drive || Path::new(input).is_absolute() {
        return Err("Skill file paths must be relative to the skill workspace");
    }
    let segments: Vec<&str> = input
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments
        .iter()
        .any(|segment| FORBIDDEN_SEGMENTS.contains(&segment.to_lowercase().as_str()))
    {
        return Err("Skill file path contains a restricted segment");
    }
    const ESCAPES: &str = "Skill file path escapes the skill workspace";
    let mut kept: Vec<&str> = Vec::new();
    for segment in segments {
        match segment {
            "." => {}
            ".." => {
                kept.pop().ok_or(ESCAPES)?;
            }
            segment => kept.push(segment),
        }
    }
    if kept.first().is_none_or(|first| first.starts_with("..")) {
        return Err(ESCAPES);
    }
    let mut resolved = workspaces.join(context_id(api_key_id));
    for segment in &kept {
        resolved.push(segment);
    }
    Ok((resolved, kept.join("/")))
}

/// A Node `fs` error message.
fn fs_error(error: &std::io::Error, syscall: &str, path: &Path) -> String {
    let path = path.display();
    match error.kind() {
        std::io::ErrorKind::NotFound => {
            format!("ENOENT: no such file or directory, {syscall} '{path}'")
        }
        std::io::ErrorKind::AlreadyExists => {
            format!("EEXIST: file already exists, {syscall} '{path}'")
        }
        std::io::ErrorKind::PermissionDenied => {
            format!("EACCES: permission denied, {syscall} '{path}'")
        }
        _ => format!("{error}, {syscall} '{path}'"),
    }
}

async fn file_read(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    let Some(path) = required_text(input, "path") else {
        return Err("Missing required field: path".to_owned());
    };
    let encoding = match input.get("encoding") {
        None => "utf8",
        Some(Value::String(text)) if text == "utf8" || text == "base64" => text.as_str(),
        Some(_) => return Err("Unsupported encoding. Use utf8 or base64.".to_owned()),
    };
    let (resolved, relative) =
        resolve_workspace_path(&context.workspaces, context.api_key_id, path)?;
    let metadata = tokio::fs::metadata(&resolved)
        .await
        .map_err(|error| fs_error(&error, "stat", &resolved))?;
    if !metadata.is_file() {
        return Err("Skill file path must point to a file".to_owned());
    }
    let size = metadata.len();
    if i128::from(size) > i128::from(context.limits.max_file_bytes) {
        return Err(format!(
            "Skill file exceeds the {} byte read limit",
            context.limits.max_file_bytes
        ));
    }
    let bytes = tokio::fs::read(&resolved)
        .await
        .map_err(|error| fs_error(&error, "open", &resolved))?;
    let content = if encoding == "base64" {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Ok(json!({
        "success": true,
        "path": relative,
        "content": content,
        "bytesRead": size,
        "encoding": encoding,
        "context": context.api_key_id,
    }))
}

async fn file_write(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    let (Some(path), Some(content)) = (
        required_text(input, "path"),
        input.get("content").and_then(Value::as_str),
    ) else {
        return Err("Missing required fields: path, content".to_owned());
    };
    let append = input.get("append").is_some_and(truthy);
    let overwrite = input.get("overwrite").is_none_or(truthy);
    let bytes = content.len();
    if i128::try_from(bytes).unwrap_or(i128::MAX) > i128::from(context.limits.max_file_bytes) {
        return Err(format!(
            "Skill file write exceeds the {} byte limit",
            context.limits.max_file_bytes
        ));
    }
    let (resolved, relative) =
        resolve_workspace_path(&context.workspaces, context.api_key_id, path)?;
    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| fs_error(&error, "mkdir", parent))?;
    }
    let mut options = tokio::fs::OpenOptions::new();
    if append {
        options.append(true).create(true);
    } else if overwrite {
        options.write(true).create(true).truncate(true);
    } else {
        options.write(true).create_new(true);
    }
    let mut file = options
        .open(&resolved)
        .await
        .map_err(|error| fs_error(&error, "open", &resolved))?;
    use tokio::io::AsyncWriteExt as _;
    file.write_all(content.as_bytes())
        .await
        .map_err(|error| fs_error(&error, "write", &resolved))?;
    file.flush()
        .await
        .map_err(|error| fs_error(&error, "write", &resolved))?;
    Ok(json!({
        "success": true,
        "path": relative,
        "bytesWritten": bytes,
        "context": context.api_key_id,
    }))
}

// ----- HTTP -----

/// An `http_request` call after the legacy input checks.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HttpPlan {
    pub(crate) url: String,
    pub(crate) method: String,
    /// The sanitized request headers; `None` when none is left.
    pub(crate) headers: Option<Vec<(String, String)>>,
    pub(crate) body: Option<String>,
    pub(crate) timeout_ms: u64,
    pub(crate) limit: usize,
}

/// Legacy `sanitizeHeaders`.
fn sanitize_headers(headers: Option<&Value>) -> Option<Vec<(String, String)>> {
    let headers = headers?.as_object()?;
    let sanitized: Vec<(String, String)> = headers
        .iter()
        .filter_map(|(key, value)| {
            let key = key.trim();
            if key.is_empty() || BLOCKED_REQUEST_HEADERS.contains(&key.to_lowercase().as_str()) {
                return None;
            }
            matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
                .then(|| (key.to_owned(), js_string(value)))
        })
        .collect();
    (!sanitized.is_empty()).then_some(sanitized)
}

/// Legacy `normalizeBody`: an object becomes JSON and, when headers are
/// sent without a content type, gains `Content-Type: application/json`.
fn normalize_body(
    body: Option<&Value>,
    headers: &mut Option<Vec<(String, String)>>,
) -> Option<String> {
    match body? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        value @ (Value::Array(_) | Value::Object(_)) => {
            if let Some(headers) = headers {
                if !headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                {
                    headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
                }
            }
            Some(value.to_string())
        }
        value => Some(js_string(value)),
    }
}

/// The legacy `http_request` input checks.
pub(crate) fn plan_http_request(input: &Value, limits: &Limits) -> Result<HttpPlan, String> {
    let Some(url) = required_text(input, "url") else {
        return Err("Missing required field: url".to_owned());
    };
    let method = match input.get("method") {
        None => "GET".to_owned(),
        Some(Value::String(method)) => method.to_uppercase(),
        Some(_) => return Err("method.toUpperCase is not a function".to_owned()),
    };
    if !ALLOWED_HTTP_METHODS.contains(&method.as_str()) {
        let shown = input.get("method").map_or_else(String::new, js_string);
        return Err(format!("Unsupported HTTP method: {shown}"));
    }
    let mut headers = sanitize_headers(input.get("headers"));
    let body = if method == "GET" || method == "HEAD" {
        None
    } else {
        normalize_body(input.get("body"), &mut headers)
    };
    let max = limits.max_http_response_bytes as f64;
    Ok(HttpPlan {
        url: url.to_owned(),
        method,
        headers,
        body,
        timeout_ms: positive_integer(
            input.get("timeoutMs"),
            DEFAULT_HTTP_TIMEOUT_MS,
            MAX_HTTP_TIMEOUT_MS,
        ) as u64,
        limit: positive_integer(input.get("maxBytes"), max, max).max(0.0) as usize,
    })
}

/// The IPv4 address an IPv6 address carries (mapped, compatible, NAT64,
/// 6to4).
fn embedded_ipv4(segments: [u16; 8]) -> Option<std::net::Ipv4Addr> {
    let from = |high: u16, low: u16| {
        std::net::Ipv4Addr::new(
            (high >> 8) as u8,
            (high & 0xff) as u8,
            (low >> 8) as u8,
            (low & 0xff) as u8,
        )
    };
    match segments {
        // IPv4-mapped and IPv4-compatible.
        [0, 0, 0, 0, 0, 0xffff, high, low] | [0, 0, 0, 0, 0, 0, high, low] => Some(from(high, low)),
        // NAT64.
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => Some(from(high, low)),
        // 6to4.
        [0x2002, high, low, ..] => Some(from(high, low)),
        _ => None,
    }
}

/// Legacy `isPrivateHost` for an address.
fn legacy_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();
            a == 0
                || a == 10
                || a == 127
                || (a == 169 && b == 254)
                || (a == 192 && b == 168)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (224..=239).contains(&a)
                || (a == 168 && b == 63 && c == 129 && d == 16)
        }
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            if segments[..6] == [0, 0, 0, 0, 0, 0xffff] {
                return true;
            }
            if embedded_ipv4(segments).is_some_and(|v4| legacy_private_ip(IpAddr::V4(v4))) {
                return true;
            }
            let first = segments[0];
            (segments[..7].iter().all(|group| *group == 0) && segments[7] <= 1)
                || first & 0xfe00 == 0xfc00
                || first & 0xffc0 == 0xfe80
                || first & 0xffc0 == 0xfec0
                || first >> 8 == 0xff
        }
    }
}

/// The public-only verdict for an address: the legacy private ranges and
/// the reserved ranges the provider guard refuses.
pub(crate) fn private_ip(ip: IpAddr) -> bool {
    legacy_private_ip(ip) || !crate::allowed_address(ip, false)
}

/// Legacy `isPrivateHost` for a URL host.
pub(crate) fn private_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(name) => {
            let lowered = name.trim().to_lowercase();
            let name = lowered.strip_suffix('.').unwrap_or(&lowered);
            name.is_empty()
                || name == "localhost"
                || name.ends_with(".localhost")
                || name.ends_with(".local")
                || name.ends_with(".internal")
                || name.parse::<IpAddr>().is_ok_and(private_ip)
        }
        url::Host::Ipv4(ip) => private_ip(IpAddr::V4(*ip)),
        url::Host::Ipv6(ip) => private_ip(IpAddr::V6(*ip)),
    }
}

/// Legacy `parseAndValidatePublicUrl`.
pub(crate) fn parse_public_url(input: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(input).map_err(|_| format!("Invalid outbound URL: {input}"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(format!("Invalid outbound URL protocol for {url}"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Blocked outbound URL with embedded credentials".to_owned());
    }
    match url.host() {
        Some(host) if !private_host(&host) => Ok(url),
        _ => Err(BLOCKED_HOST.to_owned()),
    }
}

/// Legacy `resolvePublicHost` with a pinned connection (fail closed): the
/// address the request connects to.
async fn resolve_public_host(url: &url::Url, timeout_ms: u64) -> Result<SocketAddr, String> {
    let host = url
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = url.port_or_known_default().unwrap_or(80);
    let unresolved = || format!("Host \"{host}\" could not be resolved to check it");
    let deadline = Duration::from_millis(timeout_ms.min(PUBLIC_HOST_LOOKUP_TIMEOUT_MS));
    let addresses: Vec<SocketAddr> =
        tokio::time::timeout(deadline, tokio::net::lookup_host((host.as_str(), port)))
            .await
            .map_err(|_| unresolved())?
            .map_err(|_| unresolved())?
            .collect();
    if addresses.is_empty() {
        return Err(unresolved());
    }
    if addresses.iter().any(|address| private_ip(address.ip())) {
        return Err(format!(
            "Host \"{host}\" resolves to a private or local address"
        ));
    }
    Ok(addresses
        .iter()
        .find(|address| address.is_ipv4())
        .copied()
        .unwrap_or(addresses[0]))
}

/// The legacy `http_request` answer.
pub(crate) fn http_result(
    plan: &HttpPlan,
    status: u16,
    status_text: &str,
    headers: &[(String, String)],
    body: &[u8],
    truncated: bool,
    api_key_id: &str,
) -> Value {
    let mut fields = Map::new();
    for (name, value) in headers {
        let name = name.to_lowercase();
        match fields.get_mut(&name) {
            Some(Value::String(existing)) if name != "set-cookie" => {
                existing.push_str(", ");
                existing.push_str(value);
            }
            _ => {
                fields.insert(name, Value::from(value.as_str()));
            }
        }
    }
    json!({
        "success": (200..300).contains(&status),
        "url": plan.url,
        "method": plan.method,
        "status": status,
        "statusText": status_text,
        "headers": fields,
        "body": String::from_utf8_lossy(body),
        "truncated": truncated,
        "context": api_key_id,
    })
}

async fn http_request(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    let plan = plan_http_request(input, context.limits)?;
    let url = parse_public_url(&plan.url)?;
    let address = resolve_public_host(&url, plan.timeout_ms).await?;
    let host = url.host_str().unwrap_or_default().to_owned();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(plan.timeout_ms))
        .resolve_to_addrs(&host, &[address])
        .build()
        .map_err(|_| "fetch failed".to_owned())?;
    let method = reqwest::Method::from_bytes(plan.method.as_bytes())
        .map_err(|_| "fetch failed".to_owned())?;
    let mut request = client.request(method, url.clone());
    for (name, value) in plan.headers.iter().flatten() {
        request = request.header(name.as_str(), value.as_str());
    }
    if let Some(body) = &plan.body {
        request = request.body(body.clone());
    }
    let timed_out = || format!("Request to {url} timed out after {}ms", plan.timeout_ms);
    let mut response = request.send().await.map_err(|error| {
        if error.is_timeout() {
            timed_out()
        } else {
            "fetch failed".to_owned()
        }
    })?;
    let status = response.status();
    if status.is_redirection() {
        return Err(format!(
            "Redirect blocked for {} {url} ({})",
            plan.method,
            status.as_u16()
        ));
    }
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    let mut body = Vec::new();
    let mut truncated = false;
    if plan.method != "HEAD" {
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            if error.is_timeout() {
                timed_out()
            } else {
                "fetch failed".to_owned()
            }
        })? {
            let remaining = plan.limit.saturating_sub(body.len());
            if chunk.len() > remaining {
                body.extend_from_slice(&chunk[..remaining]);
                truncated = true;
                break;
            }
            body.extend_from_slice(&chunk);
        }
    }
    Ok(http_result(
        &plan,
        status.as_u16(),
        status.canonical_reason().unwrap_or_default(),
        &headers,
        &body,
        truncated,
        context.api_key_id,
    ))
}

// ----- Web search and fetch -----

/// The fields of an input that are set (not `undefined`).
fn picked(input: &Value, fields: &[&str]) -> Value {
    Value::Object(
        fields
            .iter()
            .filter_map(|field| {
                input
                    .get(*field)
                    .map(|value| ((*field).to_owned(), value.clone()))
            })
            .collect(),
    )
}

/// A route answer's JSON, else the error message it carries (legacy
/// executors throw it).
async fn route_answer(response: axum::response::Response, fallback: &str) -> Result<Value, String> {
    let ok = response.status().is_success();
    let bytes = axum::body::to_bytes(response.into_body(), 8 << 20)
        .await
        .map_err(|_| fallback.to_owned())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| fallback.to_owned())?;
    if ok {
        return Ok(value);
    }
    Err(value
        .pointer("/error/message")
        .or_else(|| value.get("error"))
        .or_else(|| value.get("message"))
        .and_then(Value::as_str)
        .unwrap_or(fallback)
        .to_owned())
}

/// Legacy `web_search` over `executeWebSearch` (`control_plane::search`):
/// the key's tenant accounts, cache and usage.
async fn web_search(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    if !input.get("query").is_some_and(truthy) {
        return Err("Missing required field: query".to_owned());
    }
    let Some((control, identity)) = context.caller else {
        return Err("Web search is unavailable".to_owned());
    };
    let body = picked(
        input,
        &[
            "query",
            "provider",
            "limit",
            "max_results",
            "search_type",
            "country",
            "language",
            "time_range",
            "offset",
            "filters",
            "content",
            "provider_options",
            "strict_filters",
        ],
    );
    let response =
        crate::control_plane::search::run(control, &identity.tenant_id, Some(identity), &body)
            .await;
    let data = route_answer(response, "Web search failed").await?;
    Ok(json!({
        "success": true,
        "provider": data.get("provider").cloned().unwrap_or(Value::Null),
        "query": data.get("query").cloned().unwrap_or(Value::Null),
        "results": data.get("results").cloned().unwrap_or(Value::Null),
        "answer": data.get("answer").cloned().unwrap_or(Value::Null),
        "usage": data.get("usage").cloned().unwrap_or(Value::Null),
        "metrics": data.get("metrics").cloned().unwrap_or(Value::Null),
        "cached": data.get("cached").cloned().unwrap_or(Value::Bool(false)),
        "context": context.api_key_id,
    }))
}

/// Legacy `web_fetch` over `executeWebFetch` (`control_plane::web_fetch`).
async fn web_fetch(input: &Value, context: &Context<'_>) -> Result<Value, String> {
    if required_text(input, "url").is_none() {
        return Err("Missing required field: url".to_owned());
    }
    let Some((control, identity)) = context.caller else {
        return Err("Web fetch is unavailable".to_owned());
    };
    let body = picked(
        input,
        &[
            "url",
            "format",
            "depth",
            "wait_for_selector",
            "include_metadata",
            "provider",
        ],
    );
    let response =
        crate::control_plane::web_fetch::run(control, &identity.tenant_id, &body, None).await;
    let fetched = route_answer(response, "Web fetch failed").await?;
    let field = |key: &str| fetched.get(key).cloned().unwrap_or(Value::Null);
    Ok(json!({
        "success": true,
        "provider": field("provider"),
        "url": field("url"),
        "content": field("content"),
        "links": field("links"),
        "metadata": field("metadata"),
        "screenshot_url": field("screenshot_url"),
        "context": context.api_key_id,
    }))
}

// ----- Container sandbox -----

/// A container runtime (legacy `ContainerProvider`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Runtime {
    Docker,
    Apple,
    Wsl,
    OrbStack,
    Podman,
}

impl Runtime {
    pub(crate) const ALL: [Runtime; 5] = [
        Runtime::Docker,
        Runtime::Apple,
        Runtime::Wsl,
        Runtime::OrbStack,
        Runtime::Podman,
    ];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Runtime::Docker => "docker",
            Runtime::Apple => "apple",
            Runtime::Wsl => "wsl",
            Runtime::OrbStack => "orbstack",
            Runtime::Podman => "podman",
        }
    }

    /// The command line program.
    pub(crate) fn program(self) -> &'static str {
        match self {
            Runtime::Docker => "docker",
            Runtime::Apple => "container",
            Runtime::Wsl => "wslc",
            Runtime::OrbStack => "orbstack",
            Runtime::Podman => "podman",
        }
    }

    /// Legacy `normaliseRuntimeOverride` of `SKILLS_SANDBOX_RUNTIME`.
    pub(crate) fn from_override(raw: Option<&str>) -> Option<Self> {
        let lowered = raw.filter(|raw| !raw.is_empty() && *raw != "auto")?;
        let lowered = lowered.to_lowercase();
        Self::ALL
            .into_iter()
            .find(|runtime| runtime.id() == lowered.trim())
    }

    /// Legacy `platformPriority` for a Node platform name.
    pub(crate) fn priority(platform: &str) -> &'static [Runtime] {
        match platform {
            "darwin" => &[
                Runtime::Apple,
                Runtime::OrbStack,
                Runtime::Podman,
                Runtime::Docker,
            ],
            "win32" => &[Runtime::Wsl, Runtime::Docker, Runtime::Podman],
            _ => &[Runtime::Podman, Runtime::Docker],
        }
    }

    /// Legacy `buildRun`: the runtime's arguments for one sandboxed run.
    pub(crate) fn run_args(
        self,
        image: &str,
        command: &[String],
        name: &str,
        config: &SandboxConfig,
    ) -> Vec<String> {
        let cpus = match self {
            Runtime::Docker | Runtime::Podman => {
                js_number_string(f64::from(config.cpu_limit) / 100.0)
            }
            _ => config.cpu_limit.to_string(),
        };
        let memory = format!("{}m", config.memory_limit);
        let mut args: Vec<String> = [
            "run",
            "--rm",
            "--name",
            name,
            "--cpus",
            cpus.as_str(),
            "--memory",
            memory.as_str(),
            "--network",
            if config.network_enabled {
                "bridge"
            } else {
                "none"
            },
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        if matches!(self, Runtime::Docker | Runtime::Apple | Runtime::Podman) {
            args.extend(
                ["--cap-drop", "ALL", "--security-opt", "no-new-privileges"].map(str::to_owned),
            );
        }
        if self == Runtime::Docker {
            args.extend(["--pids-limit", "100"].map(str::to_owned));
        }
        args.extend(
            [
                "--tmpfs",
                "/tmp:rw,noexec,nosuid,size=64m",
                "--tmpfs",
                "/workspace:rw,noexec,nosuid,size=64m",
                "--workdir",
                "/workspace",
            ]
            .map(str::to_owned),
        );
        if config.read_only {
            args.push("--read-only".to_owned());
        }
        args.push(image.to_owned());
        args.extend(command.iter().cloned());
        args
    }

    /// Legacy `detect`: on the path and answering `--version`.
    async fn detect(self) -> bool {
        use std::process::Stdio;
        let locator = if cfg!(windows) { "where" } else { "which" };
        let found = tokio::process::Command::new(locator)
            .arg(self.program())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success());
        if !found {
            return false;
        }
        let marker = if self == Runtime::Apple { "c" } else { "v" };
        tokio::process::Command::new(self.program())
            .arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .await
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout)
                        .trim()
                        .contains(marker)
            })
    }
}

/// Legacy `SandboxConfig`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SandboxConfig {
    pub(crate) cpu_limit: u32,
    pub(crate) memory_limit: u32,
    pub(crate) timeout_ms: u64,
    pub(crate) network_enabled: bool,
    pub(crate) read_only: bool,
}

/// The runtime a sandboxed run uses and the program it spawns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SandboxHost {
    pub(crate) runtime: Runtime,
    pub(crate) program: String,
}

impl SandboxHost {
    /// Legacy `resolveProvider`: the override, else the first runtime found
    /// for the platform, else Docker. Resolved once per process.
    async fn resolve() -> SandboxHost {
        static HOST: std::sync::OnceLock<SandboxHost> = std::sync::OnceLock::new();
        if let Some(host) = HOST.get() {
            return host.clone();
        }
        let runtime =
            match Runtime::from_override(std::env::var("SKILLS_SANDBOX_RUNTIME").ok().as_deref()) {
                Some(runtime) => runtime,
                None => {
                    let platform = match std::env::consts::OS {
                        "macos" => "darwin",
                        "windows" => "win32",
                        other => other,
                    };
                    let mut chosen = Runtime::Docker;
                    for runtime in Runtime::priority(platform) {
                        if runtime.detect().await {
                            chosen = *runtime;
                            break;
                        }
                    }
                    chosen
                }
            };
        HOST.get_or_init(|| SandboxHost {
            runtime,
            program: runtime.program().to_owned(),
        })
        .clone()
    }
}

/// One finished sandboxed run (legacy `SandboxResult`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SandboxRun {
    pub(crate) exit_code: Option<i64>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) duration_ms: u64,
    pub(crate) killed: bool,
}

/// Stops the container when its run is abandoned before it finished.
struct ContainerGuard {
    program: String,
    name: String,
    armed: bool,
}

impl ContainerGuard {
    fn kill(&self) {
        let _ = std::process::Command::new(&self.program)
            .args(["kill", self.name.as_str()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        if self.armed {
            self.kill();
        }
    }
}

/// A Node `spawn` error message.
fn spawn_error(program: &str, error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => format!("spawn {program} ENOENT"),
        std::io::ErrorKind::PermissionDenied => format!("spawn {program} EACCES"),
        _ => format!("spawn {program} {error}"),
    }
}

/// A random sandbox id.
fn sandbox_id() -> String {
    let mut value = [0_u8; 16];
    if getrandom::fill(&mut value).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        value = nanos.to_le_bytes();
    }
    value[6] = (value[6] & 0x0f) | 0x40;
    value[8] = (value[8] & 0x3f) | 0x80;
    let hex = hex::encode(value);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Collects a child pipe to its end.
fn read_pipe<R>(pipe: Option<R>) -> tokio::task::JoinHandle<Vec<u8>>
where
    R: tokio::io::AsyncRead + Send + Unpin + 'static,
{
    use tokio::io::AsyncReadExt as _;
    tokio::spawn(async move {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buffer).await;
        }
        buffer
    })
}

/// Legacy `SandboxRunner.run`: the container runs to completion or is
/// killed at the timeout (the run then reports no exit code and `killed`).
pub(crate) async fn run_sandbox(
    host: &SandboxHost,
    image: &str,
    command: &[String],
    config: &SandboxConfig,
) -> SandboxRun {
    use std::process::Stdio;
    let name = format!("omniroute-{}", sandbox_id());
    let args = host.runtime.run_args(image, command, &name, config);
    let started = Instant::now();
    let elapsed =
        |started: Instant| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut child = match tokio::process::Command::new(&host.program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return SandboxRun {
                exit_code: Some(-1),
                stdout: String::new(),
                stderr: spawn_error(&host.program, &error),
                duration_ms: elapsed(started),
                killed: false,
            }
        }
    };
    let mut guard = ContainerGuard {
        program: host.program.clone(),
        name,
        armed: true,
    };
    let stdout = read_pipe(child.stdout.take());
    let stderr = read_pipe(child.stderr.take());
    let waited = tokio::time::timeout(Duration::from_millis(config.timeout_ms), child.wait()).await;
    let status = match waited {
        Ok(status) => status.ok(),
        Err(_) => {
            let _ = child.start_kill();
            guard.kill();
            let _ = child.wait().await;
            None
        }
    };
    guard.armed = false;
    let stdout = stdout.await.unwrap_or_default();
    let stderr = stderr.await.unwrap_or_default();
    let exit_code = status.and_then(|status| status.code()).map(i64::from);
    SandboxRun {
        exit_code,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        duration_ms: elapsed(started),
        killed: exit_code.is_none(),
    }
}

/// What a sandbox handler runs, after the legacy input checks.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SandboxPlan {
    pub(crate) image: String,
    pub(crate) command: Vec<String>,
    pub(crate) config: SandboxConfig,
    /// The answer fields before the run's (`language`, or `command` and
    /// `args`).
    pub(crate) fields: Map<String, Value>,
}

/// Legacy `normalizeImage`.
fn normalize_image(
    image: Option<&Value>,
    fallback: &str,
    limits: &Limits,
) -> Result<String, String> {
    let selected = image
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|image| !image.is_empty())
        .unwrap_or(fallback);
    if !limits
        .allowed_images
        .iter()
        .any(|allowed| allowed == selected)
    {
        return Err(format!("Sandbox image is not allowed: {selected}"));
    }
    Ok(selected.to_owned())
}

/// Legacy `sandboxConfig` over the runner defaults.
fn sandbox_config(input: &Value, limits: &Limits) -> SandboxConfig {
    SandboxConfig {
        cpu_limit: 100,
        memory_limit: 256,
        timeout_ms: positive_integer(
            input.get("timeoutMs"),
            limits.sandbox_timeout_ms as f64,
            MAX_SANDBOX_TIMEOUT_MS,
        ) as u64,
        network_enabled: input.get("networkEnabled") == Some(&Value::Bool(true))
            && limits.sandbox_network_enabled,
        read_only: true,
    }
}

/// The legacy `eval_code` input checks.
pub(crate) fn plan_eval_code(input: &Value, limits: &Limits) -> Result<SandboxPlan, String> {
    let Some(code) = required_text(input, "code") else {
        return Err("Missing required field: code".to_owned());
    };
    let language = match input.get("language") {
        None => "javascript".to_owned(),
        Some(Value::String(language)) => language.to_lowercase(),
        Some(_) => return Err("language.toLowerCase is not a function".to_owned()),
    };
    let (image, command) = match language.as_str() {
        "javascript" | "js" => (
            normalize_image(input.get("image"), DEFAULT_JS_IMAGE, limits)?,
            ["node", "--eval", code],
        ),
        "python" | "py" => (
            normalize_image(input.get("image"), DEFAULT_PYTHON_IMAGE, limits)?,
            ["python", "-c", code],
        ),
        _ => {
            let shown = input.get("language").map_or_else(String::new, js_string);
            return Err(format!("Unsupported code language: {shown}"));
        }
    };
    let mut fields = Map::new();
    fields.insert("language".to_owned(), Value::from(language));
    Ok(SandboxPlan {
        image,
        command: command.map(str::to_owned).to_vec(),
        config: sandbox_config(input, limits),
        fields,
    })
}

/// The legacy `execute_command` input checks.
pub(crate) fn plan_execute_command(input: &Value, limits: &Limits) -> Result<SandboxPlan, String> {
    let Some(command) = required_text(input, "command") else {
        return Err("Missing required field: command".to_owned());
    };
    let args: Vec<String> = match input.get("args") {
        None => Vec::new(),
        Some(Value::Array(args)) => args
            .iter()
            .map(|arg| match arg {
                Value::String(_) | Value::Number(_) | Value::Bool(_) => Ok(js_string(arg)),
                _ => Err("Command arguments must be strings, numbers, or booleans".to_owned()),
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("Field args must be an array".to_owned()),
    };
    let image = normalize_image(input.get("image"), DEFAULT_COMMAND_IMAGE, limits)?;
    let mut fields = Map::new();
    fields.insert("command".to_owned(), Value::from(command));
    fields.insert(
        "args".to_owned(),
        Value::Array(args.iter().cloned().map(Value::from).collect()),
    );
    let mut line = vec![command.to_owned()];
    line.extend(args);
    Ok(SandboxPlan {
        image,
        command: line,
        config: sandbox_config(input, limits),
        fields,
    })
}

/// The legacy sandbox handler answer for a finished run.
pub(crate) fn sandbox_result(
    plan: &SandboxPlan,
    run: &SandboxRun,
    limits: &Limits,
    api_key_id: &str,
) -> Value {
    let max = usize::try_from(limits.max_sandbox_output_chars).unwrap_or(0);
    let truncate = |text: &str| {
        if js_len(text) <= max {
            (text.to_owned(), false)
        } else {
            (js_prefix(text, max).to_owned(), true)
        }
    };
    let (stdout, stdout_truncated) = truncate(&run.stdout);
    let (stderr, stderr_truncated) = truncate(&run.stderr);
    let mut answer = Map::new();
    answer.insert("success".to_owned(), Value::Bool(run.exit_code == Some(0)));
    answer.extend(plan.fields.clone());
    answer.insert("image".to_owned(), Value::from(plan.image.as_str()));
    answer.insert(
        "exitCode".to_owned(),
        run.exit_code.map_or(Value::Null, Value::from),
    );
    answer.insert("stdout".to_owned(), Value::from(stdout.as_str()));
    answer.insert("stderr".to_owned(), Value::from(stderr));
    answer.insert("output".to_owned(), Value::from(stdout));
    answer.insert(
        "truncated".to_owned(),
        Value::Bool(stdout_truncated || stderr_truncated),
    );
    answer.insert("durationMs".to_owned(), Value::from(run.duration_ms));
    answer.insert("killed".to_owned(), Value::Bool(run.killed));
    answer.insert("context".to_owned(), Value::from(api_key_id));
    Value::Object(answer)
}

async fn run_plan(plan: SandboxPlan, context: &Context<'_>) -> Value {
    let host = match &context.sandbox {
        Some(host) => host.clone(),
        None => SandboxHost::resolve().await,
    };
    let run = run_sandbox(&host, &plan.image, &plan.command, &plan.config).await;
    sandbox_result(&plan, &run, context.limits, context.api_key_id)
}

// ----- Output projection -----

/// Legacy `isSkillErrorKey`.
fn is_error_key(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|ch| *ch != '-' && *ch != '_')
        .collect::<String>()
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "error" | "errors" | "warning" | "warnings"
    )
}

/// Legacy `isFailureDiscriminator`.
fn failure_discriminator(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|text| {
        matches!(
            text.trim().to_lowercase().as_str(),
            "error" | "failed" | "failure"
        )
    })
}

/// Legacy `isSkillFailureOutput`.
pub(crate) fn is_failure_output(output: &Map<String, Value>) -> bool {
    output.get("success") == Some(&Value::Bool(false))
        || output
            .get("status")
            .and_then(Value::as_f64)
            .is_some_and(|status| status >= 400.0)
        || ["status", "type", "event", "kind"]
            .iter()
            .any(|key| failure_discriminator(output.get(*key)))
}

/// Legacy `toSafeSkillErrorMessage`.
pub(crate) fn safe_error(message: &str) -> String {
    let safe = crate::error_sanitization::sanitize_error_message(message);
    if safe.is_empty() {
        "Skill execution failed".to_owned()
    } else {
        safe
    }
}

/// Legacy `skillFailureMessage`.
pub(crate) fn failure_message(output: &Map<String, Value>) -> String {
    ["message", "reason", "statusText", "error"]
        .iter()
        .find_map(|key| output.get(*key).and_then(Value::as_str))
        .map_or_else(|| "Skill execution failed".to_owned(), safe_error)
}

/// The strings under error keys.
fn collect_sensitive(
    value: &Value,
    sensitive: &mut std::collections::HashSet<String>,
    marking: bool,
) {
    match value {
        Value::String(text) if marking => {
            sensitive.insert(text.clone());
        }
        Value::Array(items) => {
            for item in items {
                collect_sensitive(item, sensitive, marking);
            }
        }
        Value::Object(fields) => {
            for (key, entry) in fields {
                collect_sensitive(entry, sensitive, marking || is_error_key(key));
            }
        }
        _ => {}
    }
}

fn project_nested(value: &Value, sensitive: &std::collections::HashSet<String>) -> Value {
    match value {
        Value::String(text) if sensitive.contains(text) => {
            Value::from(crate::error_sanitization::sanitize_error_message(text))
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| project_nested(item, sensitive))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, entry)| {
                    let projected = if is_error_key(key) {
                        crate::error_sanitization::sanitize_upstream_details(entry)
                    } else {
                        project_nested(entry, sensitive)
                    };
                    (key.clone(), projected)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Legacy `projectSkillOutputForBoundary` (and
/// `projectSkillResultForPublicResponse`, which leaves non-objects alone):
/// a failure is sanitized whole; otherwise error and warning subtrees are,
/// and so is every copy of a string found under one.
pub(crate) fn project_for_boundary(output: &Value) -> Value {
    let Some(fields) = output.as_object() else {
        return output.clone();
    };
    if is_failure_output(fields) {
        let projected = crate::error_sanitization::sanitize_upstream_details(output);
        return if projected.is_object() {
            projected
        } else {
            json!({"success": false, "error": "Skill execution failed"})
        };
    }
    let mut sensitive = std::collections::HashSet::new();
    collect_sensitive(output, &mut sensitive, false);
    project_nested(output, &sensitive)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("skill_builtins_oracle.json")).unwrap()
    }

    fn limits() -> Limits {
        Limits::from_env(|name| match name {
            "SKILLS_MAX_FILE_BYTES" => Some("64".to_owned()),
            "SKILLS_MAX_HTTP_RESPONSE_BYTES" => Some("16".to_owned()),
            "SKILLS_MAX_SANDBOX_OUTPUT_CHARS" => Some("10".to_owned()),
            "SKILLS_ALLOWED_SANDBOX_IMAGES" => Some("busybox:1.36, ".to_owned()),
            _ => None,
        })
    }

    #[test]
    fn limits_follow_the_legacy_environment_parsing() {
        let defaults = Limits::from_env(|_| None);
        assert_eq!(defaults.max_file_bytes, 1_048_576);
        assert_eq!(defaults.max_http_response_bytes, 256_000);
        assert_eq!(defaults.max_sandbox_output_chars, 100_000);
        assert_eq!(defaults.sandbox_timeout_ms, 10_000);
        assert!(!defaults.sandbox_network_enabled);
        assert_eq!(
            defaults.allowed_images,
            ["alpine:3.20", "node:22-alpine", "python:3.12-alpine"]
        );
        let set = Limits::from_env(|name| match name {
            "SKILLS_MAX_FILE_BYTES" => Some(" 12kb".to_owned()),
            "SKILLS_SANDBOX_TIMEOUT_MS" => Some("0".to_owned()),
            "SKILLS_SANDBOX_NETWORK_ENABLED" => Some("true".to_owned()),
            _ => None,
        });
        assert_eq!(set.max_file_bytes, 12);
        assert_eq!(set.sandbox_timeout_ms, 10_000);
        assert!(set.sandbox_network_enabled);
        assert_eq!(limits().allowed_images[0], "busybox:1.36");
    }

    #[test]
    fn javascript_numbers_print_like_node() {
        for (value, text) in [
            (1.0, "1"),
            (1.5, "1.5"),
            (-0.0, "0"),
            (1e21, "1e+21"),
            (1.5e-7, "1.5e-7"),
            (0.1, "0.1"),
            (123456789012.0, "123456789012"),
        ] {
            assert_eq!(js_number_string(value), text);
        }
    }

    #[tokio::test]
    async fn file_handlers_match_the_legacy_workspace_rules() {
        let directory = tempfile::TempDir::new().unwrap();
        let limits = limits();
        let context = Context {
            api_key_id: "key-a",
            workspaces: directory.path().join("skills").join("workspaces"),
            limits: &limits,
            sandbox: None,
            caller: None,
        };
        let base = directory.path().display().to_string().replace('\\', "/");
        for (index, case) in oracle()["files"].as_array().unwrap().iter().enumerate() {
            let handler = case[0].as_str().unwrap();
            if case[1]["path"] == "huge.txt" {
                let workspace = context.workspaces.join(context_id("key-a"));
                std::fs::create_dir_all(&workspace).unwrap();
                std::fs::write(workspace.join("huge.txt"), "y".repeat(65)).unwrap();
            }
            let got = match run(handler, &case[1], &context).await.unwrap() {
                Ok(value) => json!({"ok": value}),
                Err(error) => {
                    json!({"error": error.replace('\\', "/").replace(&base, "<workspace>")})
                }
            };
            let mut expected = case[2].clone();
            if let Some(path) = expected.pointer_mut("/ok/path") {
                *path = Value::from(path.as_str().unwrap().replace('\\', "/"));
            }
            assert_eq!(got, expected, "case {index}: {}", case[1]);
        }
    }

    #[test]
    fn sandbox_handlers_match_the_legacy_checks_and_answers() {
        let limits = limits();
        for (index, case) in oracle()["sandbox"].as_array().unwrap().iter().enumerate() {
            let input = &case[1];
            let plan = match case[0].as_str().unwrap() {
                "eval_code" => plan_eval_code(input, &limits),
                _ => plan_execute_command(input, &limits),
            };
            match plan {
                Err(error) => assert_eq!(json!({"error": error}), case[4], "case {index}"),
                Ok(plan) => {
                    let recorded = &case[3];
                    assert_eq!(plan.image, recorded["image"], "case {index}");
                    assert_eq!(Value::from(plan.command.clone()), recorded["command"]);
                    assert_eq!(plan.config.timeout_ms, recorded["config"]["timeout"]);
                    assert_eq!(
                        plan.config.network_enabled,
                        recorded["config"]["networkEnabled"]
                    );
                    assert!(plan.config.read_only);
                    let canned = &case[2];
                    let run = SandboxRun {
                        exit_code: canned["exitCode"].as_i64(),
                        stdout: canned["stdout"].as_str().unwrap().to_owned(),
                        stderr: canned["stderr"].as_str().unwrap().to_owned(),
                        duration_ms: canned["duration"].as_u64().unwrap(),
                        killed: canned["killed"].as_bool().unwrap(),
                    };
                    assert_eq!(
                        json!({"ok": sandbox_result(&plan, &run, &limits, "key-a")}),
                        case[4],
                        "case {index}"
                    );
                }
            }
        }
    }

    #[test]
    fn container_command_lines_match_the_legacy_providers() {
        let oracle = oracle();
        for case in oracle["commands"].as_array().unwrap() {
            let runtime = Runtime::ALL
                .into_iter()
                .find(|runtime| runtime.id() == case[0])
                .unwrap();
            let config = SandboxConfig {
                cpu_limit: case[1]["cpuLimit"].as_u64().unwrap() as u32,
                memory_limit: case[1]["memoryLimit"].as_u64().unwrap() as u32,
                timeout_ms: case[1]["timeout"].as_u64().unwrap(),
                network_enabled: case[1]["networkEnabled"].as_bool().unwrap(),
                read_only: case[1]["readOnly"].as_bool().unwrap(),
            };
            let command = ["node", "--eval", "1"].map(str::to_owned);
            assert_eq!(runtime.program(), case[2]);
            assert_eq!(
                Value::from(runtime.run_args(
                    "node:22-alpine",
                    &command,
                    "omniroute-sbx-1",
                    &config
                )),
                case[3],
                "{}",
                case[0]
            );
            assert_eq!(runtime.program(), case[4]);
        }
        for case in oracle["priority"].as_array().unwrap() {
            let ids: Vec<&str> = Runtime::priority(case[0].as_str().unwrap())
                .iter()
                .map(|runtime| runtime.id())
                .collect();
            assert_eq!(Value::from(ids), case[1]);
        }
        assert_eq!(
            Runtime::from_override(Some("Podman")),
            Some(Runtime::Podman)
        );
        assert_eq!(Runtime::from_override(Some(" wsl ")), Some(Runtime::Wsl));
        assert_eq!(Runtime::from_override(Some("auto")), None);
        assert_eq!(Runtime::from_override(Some("lxc")), None);
        assert_eq!(Runtime::from_override(None), None);
    }

    // No container runtime in CI: a missing runtime fails like the legacy
    // spawn error, with exit code -1, and no container is started.
    #[tokio::test]
    async fn a_missing_container_runtime_fails_the_call_like_the_legacy() {
        let limits = limits();
        let context = Context {
            api_key_id: "key-a",
            workspaces: PathBuf::from("unused"),
            limits: &limits,
            sandbox: Some(SandboxHost {
                runtime: Runtime::Docker,
                program: "red-router-track-u-missing-runtime".to_owned(),
            }),
            caller: None,
        };
        let answer = run("execute_command", &json!({"command": "ls"}), &context)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer["success"], false);
        assert_eq!(answer["exitCode"], -1);
        assert_eq!(answer["stderr"], "spawn red-");
        assert_eq!(answer["truncated"], true);
        assert_eq!(answer["killed"], false);
        let answer = run(
            "eval_code",
            &json!({"code": "1", "image": "ubuntu"}),
            &context,
        )
        .await
        .unwrap();
        assert_eq!(
            answer,
            Err("Sandbox image is not allowed: ubuntu".to_owned())
        );
    }

    #[test]
    fn http_requests_match_the_legacy_checks_and_answers() {
        let limits = limits();
        for (index, case) in oracle()["http"].as_array().unwrap().iter().enumerate() {
            let plan = plan_http_request(&case[0], &limits);
            let answer = &case[3];
            let plan = match plan {
                Err(error) => {
                    assert_eq!(json!({"error": error}), *answer, "case {index}");
                    continue;
                }
                Ok(plan) => plan,
            };
            let options = &case[2]["options"];
            assert_eq!(plan.url, case[2]["url"], "case {index}");
            assert_eq!(plan.method, options["method"], "case {index}");
            let headers = plan.headers.as_ref().map(|headers| {
                Value::Object(
                    headers
                        .iter()
                        .map(|(name, value)| (name.clone(), Value::from(value.as_str())))
                        .collect(),
                )
            });
            assert_eq!(
                headers.unwrap_or(Value::Null),
                options.get("headers").cloned().unwrap_or(Value::Null),
                "case {index}"
            );
            assert_eq!(
                plan.body.clone().map_or(Value::Null, Value::from),
                options.get("body").cloned().unwrap_or(Value::Null),
                "case {index}"
            );
            assert_eq!(plan.timeout_ms, options["timeoutMs"], "case {index}");
            let response = &case[1];
            let body = response["body"].as_str().unwrap().as_bytes();
            let (body, truncated) = if plan.method == "HEAD" {
                (&b""[..], false)
            } else if body.len() > plan.limit {
                (&body[..plan.limit], true)
            } else {
                (body, false)
            };
            let headers: Vec<(String, String)> = answer["ok"]["headers"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, value)| (name.to_uppercase(), value.as_str().unwrap().to_owned()))
                .collect();
            let got = http_result(
                &plan,
                response["status"].as_u64().unwrap() as u16,
                response["statusText"].as_str().unwrap(),
                &headers,
                body,
                truncated,
                "key-a",
            );
            assert_eq!(json!({"ok": got}), *answer, "case {index}");
        }
    }

    #[test]
    fn the_public_only_guard_matches_the_legacy_one() {
        // The legacy guard lets these reserved addresses through; the
        // daemon's provider guard does not.
        let stricter = ["http://240.0.0.1/"];
        for case in oracle()["urlGuard"].as_array().unwrap() {
            let url = case[0].as_str().unwrap();
            let got = parse_public_url(url).err();
            if stricter.contains(&url) {
                assert_eq!(got.as_deref(), Some(BLOCKED_HOST), "{url}");
                continue;
            }
            assert_eq!(got.map_or(Value::Null, Value::from), case[1], "{url}");
        }
        assert!(private_ip("10.0.0.1".parse().unwrap()));
        assert!(private_ip("::ffff:8.8.8.8".parse().unwrap()));
        assert!(!private_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn skill_output_projection_matches_the_legacy_boundary() {
        for case in oracle()["projection"].as_array().unwrap() {
            let output = case[0].as_object().unwrap();
            assert_eq!(is_failure_output(output), case[1], "{}", case[0]);
            assert_eq!(failure_message(output), case[2], "{}", case[0]);
            assert_eq!(project_for_boundary(&case[0]), case[3], "{}", case[0]);
        }
        assert_eq!(project_for_boundary(&json!("text")), json!("text"));
    }

    #[test]
    fn workspace_paths_stay_inside_the_key_workspace() {
        let base = Path::new("base");
        let (resolved, relative) = resolve_workspace_path(base, "key-a", "a/./b/../c.txt").unwrap();
        assert_eq!(relative, "a/c.txt");
        assert_eq!(
            resolved,
            base.join(context_id("key-a")).join("a").join("c.txt")
        );
        for path in ["C:/x", "\\\\server\\share", "/x"] {
            assert_eq!(
                resolve_workspace_path(base, "key-a", path),
                Err("Skill file paths must be relative to the skill workspace")
            );
        }
        assert_eq!(context_id(""), context_id("anonymous"));
        assert_eq!(context_id("key-a"), "f10f781241e2246678b6b45c");
    }
}
