//! Plugin manifests and the hook registry semantics (legacy
//! `src/lib/plugins/{manifest,manager,hooks,loader,scanner,marketplace}.ts`),
//! pinned to `plugins_oracle.json`.
//!
//! The pure half of the plugin port: the `plugin.json` schema with the
//! legacy Zod messages and defaults, the install/upgrade semver comparison,
//! the entry integrity hash, the per-plugin hook rate limit, the blocking
//! (`onRequest`) and response (`onResponse`) chains, the plugin host's
//! filtered environment, the plugin directory and the seed marketplace. The
//! storage, routes and the Node host live in `control_plane::plugins_api`
//! and `plugin_host`.
use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// Legacy `BUILTIN_EVENTS`, in registration order.
pub(crate) const HOOKS: [&str; 8] = [
    "onRequest",
    "onResponse",
    "onError",
    "onInstall",
    "onActivate",
    "onDeactivate",
    "onUninstall",
    "onStreamComplete",
];

/// Legacy `PermissionSchema`.
const PERMISSIONS: [&str; 5] = ["network", "file-read", "file-write", "env", "exec"];
const SOURCES: [&str; 2] = ["local", "marketplace"];
const CONFIG_TYPES: [&str; 4] = ["string", "number", "boolean", "select"];

/// Legacy `RATE_LIMIT_MAX` calls per plugin per `RATE_LIMIT_WINDOW_MS`.
const RATE_LIMIT_MAX: u32 = 100;
const RATE_LIMIT_WINDOW_MS: i64 = 1000;

/// The legacy plugin statuses (`plugins.status`).
pub(crate) const STATUSES: [&str; 4] = ["installed", "active", "inactive", "error"];

/// Zod's name of a JSON value's type.
fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

struct Issues {
    list: Vec<String>,
}

impl Issues {
    fn push(&mut self, path: &[String], message: impl AsRef<str>) {
        self.list
            .push(format!("{}: {}", path.join("."), message.as_ref()));
    }

    fn expected(&mut self, path: &[String], kind: &str, value: Option<&Value>) {
        self.push(
            path,
            format!(
                "Invalid input: expected {kind}, received {}",
                received(value)
            ),
        );
    }
}

fn child(path: &[String], key: impl Into<String>) -> Vec<String> {
    let mut path = path.to_vec();
    path.push(key.into());
    path
}

/// JavaScript string length in UTF-16 units.
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A Zod string with optional length bounds and a pattern; `None` when the
/// value is not a string (the type issue is recorded).
fn string(
    issues: &mut Issues,
    path: &[String],
    value: Option<&Value>,
    min: Option<usize>,
    max: Option<usize>,
) -> Option<String> {
    let Some(Value::String(text)) = value else {
        issues.expected(path, "string", value);
        return None;
    };
    let length = js_len(text);
    if let Some(min) = min.filter(|min| length < *min) {
        issues.push(
            path,
            format!("Too small: expected string to have >={min} characters"),
        );
    }
    if let Some(max) = max.filter(|max| length > *max) {
        issues.push(
            path,
            format!("Too big: expected string to have <={max} characters"),
        );
    }
    Some(text.clone())
}

fn optional_string(
    issues: &mut Issues,
    path: &[String],
    object: &Map<String, Value>,
    key: &str,
    max: Option<usize>,
    out: &mut Map<String, Value>,
) {
    if let Some(value) = object.get(key) {
        if let Some(text) = string(issues, &child(path, key), Some(value), None, max) {
            out.insert(key.to_owned(), Value::String(text));
        }
    }
}

fn option(issues: &mut Issues, path: &[String], value: Option<&Value>, options: &[&str]) -> bool {
    if value
        .and_then(Value::as_str)
        .is_some_and(|text| options.contains(&text))
    {
        return true;
    }
    let listed: Vec<String> = options
        .iter()
        .map(|option| format!("\"{option}\""))
        .collect();
    issues.push(
        path,
        format!("Invalid option: expected one of {}", listed.join("|")),
    );
    false
}

fn string_array(issues: &mut Issues, path: &[String], value: &Value) -> Option<Value> {
    let Value::Array(items) = value else {
        issues.expected(path, "array", Some(value));
        return None;
    };
    let mut valid = true;
    for (index, item) in items.iter().enumerate() {
        if !item.is_string() {
            issues.expected(&child(path, index.to_string()), "string", Some(item));
            valid = false;
        }
    }
    valid.then(|| value.clone())
}

fn record(issues: &mut Issues, path: &[String], value: &Value) -> Option<Value> {
    if value.is_object() {
        Some(value.clone())
    } else {
        issues.expected(path, "record", Some(value));
        None
    }
}

fn object<'a>(
    issues: &mut Issues,
    path: &[String],
    value: &'a Value,
) -> Option<&'a Map<String, Value>> {
    match value {
        Value::Object(object) => Some(object),
        _ => {
            issues.expected(path, "object", Some(value));
            None
        }
    }
}

fn requires(issues: &mut Issues, path: &[String], value: &Value) -> Option<Value> {
    let input = object(issues, path, value)?;
    let mut out = Map::new();
    optional_string(issues, path, input, "omniroute", None, &mut out);
    if let Some(permissions) = input.get("permissions") {
        let at = child(path, "permissions");
        match permissions {
            Value::Array(items) => {
                let mut valid = true;
                for (index, item) in items.iter().enumerate() {
                    valid &= option(
                        issues,
                        &child(&at, index.to_string()),
                        Some(item),
                        &PERMISSIONS,
                    );
                }
                if valid {
                    out.insert("permissions".to_owned(), permissions.clone());
                }
            }
            other => issues.expected(&at, "array", Some(other)),
        }
    }
    Some(Value::Object(out))
}

fn hooks(issues: &mut Issues, path: &[String], value: &Value) -> Option<Value> {
    let input = object(issues, path, value)?;
    let mut out = Map::new();
    for hook in HOOKS {
        match input.get(hook) {
            None => {}
            Some(Value::Bool(flag)) => {
                out.insert(hook.to_owned(), Value::Bool(*flag));
            }
            Some(other) => issues.expected(&child(path, hook), "boolean", Some(other)),
        }
    }
    Some(Value::Object(out))
}

fn skills(issues: &mut Issues, path: &[String], value: &Value) -> Option<Value> {
    let Value::Array(items) = value else {
        issues.expected(path, "array", Some(value));
        return None;
    };
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let at = child(path, index.to_string());
        let Some(input) = object(issues, &at, item) else {
            continue;
        };
        let mut skill = Map::new();
        if let Some(name) = string(
            issues,
            &child(&at, "name"),
            input.get("name"),
            Some(1),
            Some(100),
        ) {
            skill.insert("name".to_owned(), Value::String(name));
        }
        optional_string(issues, &at, input, "description", Some(500), &mut skill);
        for key in ["input", "output"] {
            if let Some(value) = input.get(key) {
                if let Some(value) = record(issues, &child(&at, key), value) {
                    skill.insert(key.to_owned(), value);
                }
            }
        }
        out.push(Value::Object(skill));
    }
    Some(Value::Array(out))
}

fn config_schema(issues: &mut Issues, path: &[String], value: &Value) -> Option<Value> {
    let Value::Object(input) = value else {
        issues.expected(path, "record", Some(value));
        return None;
    };
    let mut out = Map::new();
    for (key, field) in input {
        let at = child(path, key.clone());
        let Some(field) = object(issues, &at, field) else {
            continue;
        };
        let mut parsed = Map::new();
        if option(
            issues,
            &child(&at, "type"),
            field.get("type"),
            &CONFIG_TYPES,
        ) {
            parsed.insert("type".to_owned(), field["type"].clone());
        }
        if let Some(default) = field.get("default") {
            parsed.insert("default".to_owned(), default.clone());
        }
        for bound in ["min", "max"] {
            match field.get(bound) {
                None => {}
                Some(Value::Number(number)) => {
                    parsed.insert(bound.to_owned(), Value::Number(number.clone()));
                }
                Some(other) => issues.expected(&child(&at, bound), "number", Some(other)),
            }
        }
        if let Some(values) = field.get("enum") {
            if let Some(values) = string_array(issues, &child(&at, "enum"), values) {
                parsed.insert("enum".to_owned(), values);
            }
        }
        optional_string(issues, &at, field, "description", None, &mut parsed);
        out.insert(key.clone(), Value::Object(parsed));
    }
    Some(Value::Object(out))
}

fn semver_shape(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn kebab_case(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Legacy `safeValidateManifest`: the manifest with the legacy defaults, or
/// the Zod issues as `path: message`.
pub(crate) fn validate_manifest(raw: &Value) -> Result<Value, Vec<String>> {
    let mut issues = Issues { list: Vec::new() };
    let root: Vec<String> = Vec::new();
    let Some(input) = object(&mut issues, &root, raw) else {
        return Err(issues.list);
    };
    let mut out = Map::new();
    let name_path = child(&root, "name");
    if let Some(name) = string(
        &mut issues,
        &name_path,
        input.get("name"),
        Some(1),
        Some(100),
    ) {
        if !kebab_case(&name) {
            issues.push(
                &name_path,
                "Name must be kebab-case (lowercase, hyphens only)",
            );
        }
        out.insert("name".to_owned(), Value::String(name));
    }
    let version_path = child(&root, "version");
    if let Some(version) = string(&mut issues, &version_path, input.get("version"), None, None) {
        if !semver_shape(&version) {
            issues.push(&version_path, "Version must be semver (e.g. 1.0.0)");
        }
        out.insert("version".to_owned(), Value::String(version));
    }
    optional_string(
        &mut issues,
        &root,
        input,
        "description",
        Some(500),
        &mut out,
    );
    optional_string(&mut issues, &root, input, "author", Some(200), &mut out);
    optional_string(&mut issues, &root, input, "license", None, &mut out);
    optional_string(&mut issues, &root, input, "main", None, &mut out);
    if let Some(source) = input.get("source") {
        if option(&mut issues, &child(&root, "source"), Some(source), &SOURCES) {
            out.insert("source".to_owned(), source.clone());
        }
    }
    if let Some(tags) = input.get("tags") {
        if let Some(tags) = string_array(&mut issues, &child(&root, "tags"), tags) {
            out.insert("tags".to_owned(), tags);
        }
    }
    type Part = fn(&mut Issues, &[String], &Value) -> Option<Value>;
    let parts: [(&str, Part); 3] = [("requires", requires), ("hooks", hooks), ("skills", skills)];
    for (key, parse) in parts {
        if let Some(value) = input.get(key) {
            if let Some(value) = parse(&mut issues, &child(&root, key), value) {
                out.insert(key.to_owned(), value);
            }
        }
    }
    match input.get("enabledByDefault") {
        None => {}
        Some(Value::Bool(flag)) => {
            out.insert("enabledByDefault".to_owned(), Value::Bool(*flag));
        }
        Some(other) => issues.expected(&child(&root, "enabledByDefault"), "boolean", Some(other)),
    }
    if let Some(schema) = input.get("configSchema") {
        if let Some(schema) = config_schema(&mut issues, &child(&root, "configSchema"), schema) {
            out.insert("configSchema".to_owned(), schema);
        }
    }
    optional_string(&mut issues, &root, input, "integrity", None, &mut out);
    if !issues.list.is_empty() {
        return Err(issues.list);
    }
    Ok(apply_defaults(out))
}

/// Legacy `applyDefaults`.
fn apply_defaults(mut manifest: Map<String, Value>) -> Value {
    let mut set_default = |key: &str, value: Value| {
        manifest.entry(key.to_owned()).or_insert(value);
    };
    set_default("license", json!("MIT"));
    set_default("main", json!("index.js"));
    set_default("source", json!("local"));
    set_default("tags", json!([]));
    set_default("skills", json!([]));
    set_default("enabledByDefault", json!(false));
    set_default("configSchema", json!({}));
    let requires = manifest.get("requires").cloned().unwrap_or(json!({}));
    let mut defaulted_requires = Map::new();
    if let Some(range) = requires.get("omniroute") {
        defaulted_requires.insert("omniroute".to_owned(), range.clone());
    }
    defaulted_requires.insert(
        "permissions".to_owned(),
        requires.get("permissions").cloned().unwrap_or(json!([])),
    );
    manifest.insert("requires".to_owned(), Value::Object(defaulted_requires));
    let declared = manifest.get("hooks").cloned().unwrap_or(json!({}));
    let mut defaulted_hooks = Map::new();
    for hook in HOOKS {
        defaulted_hooks.insert(
            hook.to_owned(),
            Value::Bool(declared.get(hook).and_then(Value::as_bool) == Some(true)),
        );
    }
    manifest.insert("hooks".to_owned(), Value::Object(defaulted_hooks));
    Value::Object(manifest)
}

/// A validated manifest's `name`.
pub(crate) fn manifest_name(manifest: &Value) -> &str {
    manifest["name"].as_str().unwrap_or_default()
}

/// A validated manifest's `version`.
pub(crate) fn manifest_version(manifest: &Value) -> &str {
    manifest["version"].as_str().unwrap_or_default()
}

/// A validated manifest's `main` (default `index.js`).
pub(crate) fn manifest_main(manifest: &Value) -> &str {
    manifest["main"].as_str().unwrap_or("index.js")
}

/// Whether a manifest declares a hook.
pub(crate) fn declares(manifest: &Value, hook: &str) -> bool {
    manifest["hooks"][hook].as_bool() == Some(true)
}

/// The legacy `hooks` column: the declared hooks, in registry order.
pub(crate) fn hook_names(manifest: &Value) -> Vec<&'static str> {
    HOOKS
        .into_iter()
        .filter(|hook| declares(manifest, hook))
        .collect()
}

/// The legacy `permissions` column.
pub(crate) fn permissions(manifest: &Value) -> Vec<String> {
    manifest["requires"]["permissions"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Legacy `compareSemver` (pre-release suffix stripped, non-numeric
/// segments as zero); `None` where the legacy comparison is `NaN` (a
/// missing segment), which compares as neither newer nor older.
pub(crate) fn compare_semver(a: &str, b: &str) -> Option<i64> {
    fn parse(version: &str) -> Vec<Option<f64>> {
        let stripped = version.split_once('-').map_or(version, |(head, _)| head);
        stripped.split('.').map(js_number).collect()
    }
    let (a, b) = (parse(a), parse(b));
    for index in 0..3 {
        let left = a.get(index).copied().flatten();
        let right = b.get(index).copied().flatten();
        match (left, right) {
            (Some(left), Some(right)) => {
                if left.partial_cmp(&right) != Some(std::cmp::Ordering::Equal) {
                    return Some((left - right) as i64);
                }
            }
            _ => return None,
        }
    }
    Some(0)
}

/// `Number(segment)` with `NaN` as zero (legacy `compareSemver`); `None`
/// only for a segment that does not exist.
fn js_number(segment: &str) -> Option<f64> {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return Some(0.0);
    }
    Some(
        trimmed
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .unwrap_or(0.0),
    )
}

/// Legacy `computeIntegrity`: `sha256-<base64>` of the entry source read
/// as UTF-8.
pub(crate) fn integrity(source: &[u8]) -> String {
    let text = String::from_utf8_lossy(source);
    let digest = Sha256::digest(text.as_bytes());
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    )
}

/// The `PUT /api/plugins/{name}/config` checks against the stored
/// `configSchema`: extra keys pass, numbers respect their bounds, a select
/// value must be one of its options.
pub(crate) fn check_config(config: &Map<String, Value>, schema: &Value) -> Result<(), String> {
    let Some(schema) = schema.as_object().filter(|schema| !schema.is_empty()) else {
        return Ok(());
    };
    for (key, value) in config {
        let Some(field) = schema.get(key) else {
            continue;
        };
        let kind = field.get("type").and_then(Value::as_str);
        if let (Some("number"), Some(number)) = (kind, value.as_f64()) {
            if let Some(min) = field.get("min").and_then(Value::as_f64) {
                if number < min {
                    return Err(format!(
                        "Config '{key}' must be >= {}",
                        js_display(&field["min"])
                    ));
                }
            }
            if let Some(max) = field.get("max").and_then(Value::as_f64) {
                if number > max {
                    return Err(format!(
                        "Config '{key}' must be <= {}",
                        js_display(&field["max"])
                    ));
                }
            }
        }
        if kind == Some("select") {
            if let Some(options) = field.get("enum").and_then(Value::as_array) {
                let text = js_string(value);
                if !options.iter().any(|option| option.as_str() == Some(&text)) {
                    let listed: Vec<String> = options.iter().map(js_string).collect();
                    return Err(format!(
                        "Config '{key}' must be one of: {}",
                        listed.join(", ")
                    ));
                }
            }
        }
    }
    Ok(())
}

/// A JSON number as JavaScript prints it.
fn js_display(value: &Value) -> String {
    // Rust prints integral floats without a fraction, like JavaScript.
    value
        .as_f64()
        .map_or_else(|| value.to_string(), |number| number.to_string())
}

/// JavaScript `String(value)` for a JSON value.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(_) => js_display(value),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// Legacy `isRateLimited`: at most 100 hook calls per plugin per one-second
/// window that starts at the window's first call.
#[derive(Default)]
pub(crate) struct RateLimiter {
    windows: HashMap<String, (u32, i64)>,
}

impl RateLimiter {
    /// Count a call; `true` when the plugin is over its limit.
    pub(crate) fn limited(&mut self, plugin: &str, now_ms: i64) -> bool {
        if let Some((count, start)) = self.windows.get_mut(plugin) {
            if now_ms - *start < RATE_LIMIT_WINDOW_MS {
                *count += 1;
                return *count > RATE_LIMIT_MAX;
            }
        }
        self.windows.insert(plugin.to_owned(), (1, now_ms));
        false
    }

    /// Legacy `unregisterHooks` evicts the plugin's window.
    pub(crate) fn forget(&mut self, plugin: &str) {
        self.windows.remove(plugin);
    }
}

/// Legacy `emitHookBlocking`: the body and metadata threaded through the
/// `onRequest` handlers, stopping at the first that blocks.
pub(crate) struct BlockingChain {
    ctx: Map<String, Value>,
    body: Value,
    metadata: Map<String, Value>,
}

impl BlockingChain {
    pub(crate) fn new(ctx: Map<String, Value>) -> Self {
        let body = ctx.get("body").cloned().unwrap_or(Value::Null);
        let metadata = ctx
            .get("metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        Self {
            ctx,
            body,
            metadata,
        }
    }

    /// The payload the next handler sees.
    pub(crate) fn payload(&self) -> Value {
        let mut payload = self.ctx.clone();
        payload.insert("body".to_owned(), self.body.clone());
        payload.insert("metadata".to_owned(), Value::Object(self.metadata.clone()));
        Value::Object(payload)
    }

    /// Fold one handler result in; `Some` (the final answer) when it blocks.
    /// A failed or empty handler result is `None` and changes nothing.
    pub(crate) fn apply(&mut self, result: Option<&Value>) -> Option<Value> {
        let Some(Value::Object(result)) = result else {
            return None;
        };
        if let Some(body) = result.get("body") {
            self.body = body.clone();
        }
        if let Some(Value::Object(metadata)) = result.get("metadata") {
            for (key, value) in metadata {
                self.metadata.insert(key.clone(), value.clone());
            }
        }
        if result.get("blocked").is_some_and(js_truthy) {
            // Legacy `result.body ?? mergedBody`: the merged body already
            // holds a non-null result body.
            let mut answer = result.clone();
            answer.insert("body".to_owned(), self.body.clone());
            answer.insert("metadata".to_owned(), Value::Object(self.metadata.clone()));
            return Some(Value::Object(answer));
        }
        None
    }

    /// The merged answer when no handler blocked.
    pub(crate) fn finish(self) -> Value {
        json!({ "body": self.body, "metadata": self.metadata })
    }
}

/// JavaScript truthiness of a JSON value.
pub(crate) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n.abs() > 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Legacy `runOnResponse`: the response a handler result passes on.
pub(crate) fn chained_response(current: Value, result: Option<&Value>) -> Value {
    match result {
        Some(Value::Object(result)) if result.contains_key("response") => {
            result["response"].clone()
        }
        _ => current,
    }
}

/// Legacy `getFilteredEnv`: the environment allowlist of a plugin process
/// (`SystemRoot`/`windir` on Windows, whose CSPRNG Node needs; `PORT`,
/// `HOSTNAME`, `TZ` and `TMPDIR` with the `env` permission).
pub(crate) fn filtered_env(
    permissions: &[String],
    windows: bool,
    lookup: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let mut keys = vec!["PATH", "HOME", "USER", "LANG", "LC_ALL", "NODE_ENV"];
    if windows {
        keys.extend(["SystemRoot", "windir"]);
    }
    if permissions.iter().any(|permission| permission == "env") {
        keys.extend(["PORT", "HOSTNAME", "TZ", "TMPDIR"]);
    }
    keys.into_iter()
        .filter_map(|key| lookup(key).map(|value| (key.to_owned(), value)))
        .collect()
}

/// Legacy `getDefaultPluginDir`: `OMNIROUTE_PLUGINS_DIR` (blank counts as
/// unset), else `<HOME|USERPROFILE>/.omniroute/plugins`, else
/// `/tmp/.omniroute/plugins`.
pub(crate) fn plugin_dir(lookup: impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(dir) = lookup("OMNIROUTE_PLUGINS_DIR")
        .map(|dir| dir.trim().to_owned())
        .filter(|dir| !dir.is_empty())
    {
        return PathBuf::from(dir);
    }
    let home = lookup("HOME")
        .filter(|home| !home.is_empty())
        .or_else(|| lookup("USERPROFILE").filter(|home| !home.is_empty()))
        .unwrap_or_else(|| "/tmp".to_owned());
    Path::new(&home).join(".omniroute").join("plugins")
}

/// A lexically normalized absolute path (legacy `path.resolve`).
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Legacy `assertWithinPluginDir`: the target is the root or below it.
pub(crate) fn within_root(root: &Path, target: &Path) -> bool {
    resolve(target).starts_with(resolve(root))
}

/// Legacy `assertEntryPointWithinDest`: the entry is strictly below the
/// plugin directory.
pub(crate) fn entry_within(dir: &Path, entry: &Path) -> bool {
    let (dir, entry) = (resolve(dir), resolve(entry));
    entry != dir && entry.starts_with(&dir)
}

/// Legacy `SEED_REGISTRY` of the plugin marketplace.
pub(crate) fn seed_marketplace() -> Value {
    let entry = |name: &str, description: &str, tags: &[&str], rating: u8, updated: &str| {
        json!({
            "name": name,
            "version": "1.0.0",
            "description": description,
            "author": "omniroute",
            "license": "MIT",
            "downloadUrl": "",
            "tags": tags,
            "downloads": 0,
            "rating": rating,
            "verified": true,
            "lastUpdated": updated,
        })
    };
    json!([
        entry(
            "request-logger",
            "Logs all requests and responses with timing",
            &["logging", "debugging"],
            5,
            "2026-05-29"
        ),
        entry(
            "rate-limiter",
            "Per-model rate limiting with sliding window",
            &["rate-limit", "security"],
            5,
            "2026-05-29"
        ),
        entry(
            "cost-tracker",
            "Track token costs per request and per model",
            &["analytics", "cost"],
            4,
            "2026-05-29"
        ),
        entry(
            "theme-manager",
            "Dynamic UI theme management via CSS variable injection",
            &["theme", "ui", "css", "customization"],
            5,
            "2026-06-09"
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Value {
        serde_json::from_str(include_str!("plugins_oracle.json")).unwrap()
    }

    #[test]
    fn manifests_validate_with_the_legacy_messages_and_defaults() {
        for case in oracle()["manifests"].as_array().unwrap() {
            let input = &case["input"];
            let expected = &case["output"];
            match validate_manifest(input) {
                Ok(manifest) => {
                    assert_eq!(expected["success"], true, "{input}");
                    assert_eq!(&manifest, &expected["data"], "{input}");
                }
                Err(mut errors) => {
                    assert_eq!(expected["success"], false, "{input}: {errors:?}");
                    let mut want: Vec<String> = expected["errors"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|error| error.as_str().unwrap().to_owned())
                        .collect();
                    // Object keys iterate sorted here, in insertion order
                    // in the legacy; compare the issue sets.
                    errors.sort();
                    want.sort();
                    assert_eq!(errors, want, "{input}");
                }
            }
        }
    }

    #[test]
    fn semver_comparison_follows_the_legacy_manager() {
        for case in oracle()["semver"].as_array().unwrap() {
            let a = case["a"].as_str().unwrap();
            let b = case["b"].as_str().unwrap();
            let got = compare_semver(a, b);
            match case["output"].as_f64() {
                Some(want) => assert_eq!(
                    got.map(|n| n.signum()),
                    Some((want as i64).signum()),
                    "{a} {b}"
                ),
                None => assert_eq!(got, None, "{a} {b}"),
            }
        }
    }

    #[test]
    fn integrity_hashes_match_the_legacy_loader() {
        for case in oracle()["integrity"].as_array().unwrap() {
            let source = case["source"].as_str().unwrap();
            assert_eq!(integrity(source.as_bytes()), case["output"], "{source}");
        }
    }

    #[test]
    fn blocking_and_response_chains_match_the_legacy_registry() {
        let oracle = oracle();
        for case in oracle["blocking"].as_array().unwrap() {
            let mut chain = BlockingChain::new(case["ctx"].as_object().unwrap().clone());
            let mut seen = Vec::new();
            let mut answer = None;
            for result in case["results"].as_array().unwrap() {
                seen.push(chain.payload());
                let result = (result != "throw").then_some(result);
                if let Some(blocked) = chain.apply(result) {
                    answer = Some(blocked);
                    break;
                }
            }
            let answer = answer.unwrap_or_else(|| chain.finish());
            assert_eq!(Value::Array(seen), case["seen"], "{case}");
            assert_eq!(answer, case["output"], "{case}");
        }
        for case in oracle["responses"].as_array().unwrap() {
            let mut current = case["response"].clone();
            for result in case["results"].as_array().unwrap() {
                let result = (result != "throw").then_some(result);
                current = chained_response(current, result);
            }
            assert_eq!(current, case["output"], "{case}");
        }
    }

    #[test]
    fn hook_calls_are_rate_limited_per_plugin_window() {
        let oracle = oracle();
        let mut limiter = RateLimiter::default();
        let mut calls = 0;
        let mut at = |limiter: &mut RateLimiter, now: i64| {
            if !limiter.limited("busy", now) {
                calls += 1;
            }
            calls
        };
        for _ in 0..104 {
            at(&mut limiter, 0);
        }
        assert_eq!(at(&mut limiter, 0), oracle["rate"][0]["calls"]);
        assert_eq!(at(&mut limiter, 999), oracle["rate"][1]["calls"]);
        assert_eq!(at(&mut limiter, 1000), oracle["rate"][2]["calls"]);
        limiter.forget("busy");
        assert!(!limiter.limited("busy", 1001));
    }

    #[test]
    fn config_updates_respect_the_stored_schema() {
        let schema = json!({
            "limit": {"type":"number","min":1,"max":10},
            "mode": {"type":"select","enum":["a","b"]},
            "flag": {"type":"boolean"}
        });
        let check = |config: Value| check_config(config.as_object().unwrap(), &schema);
        assert_eq!(
            check(json!({"limit":5,"mode":"a","extra":1,"flag":"x"})),
            Ok(())
        );
        assert_eq!(
            check(json!({"limit":0})),
            Err("Config 'limit' must be >= 1".to_owned())
        );
        assert_eq!(
            check(json!({"limit":10.5})),
            Err("Config 'limit' must be <= 10".to_owned())
        );
        assert_eq!(check(json!({"limit":"0"})), Ok(()));
        assert_eq!(
            check(json!({"mode":"c"})),
            Err("Config 'mode' must be one of: a, b".to_owned())
        );
        assert_eq!(
            check_config(json!({"x":1}).as_object().unwrap(), &json!({})),
            Ok(())
        );
    }

    #[test]
    fn plugin_paths_and_environment_follow_the_legacy_loader() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        assert_eq!(
            plugin_dir(env(&[
                ("OMNIROUTE_PLUGINS_DIR", " /srv/plugins "),
                ("HOME", "/h")
            ])),
            PathBuf::from("/srv/plugins")
        );
        assert_eq!(
            plugin_dir(env(&[("OMNIROUTE_PLUGINS_DIR", "  "), ("HOME", "/h")])),
            Path::new("/h").join(".omniroute").join("plugins")
        );
        assert_eq!(
            plugin_dir(env(&[("USERPROFILE", "/u")])),
            Path::new("/u").join(".omniroute").join("plugins")
        );
        assert_eq!(
            plugin_dir(env(&[])),
            Path::new("/tmp").join(".omniroute").join("plugins")
        );
        let lookup = env(&[
            ("PATH", "/bin"),
            ("SECRET", "x"),
            ("TZ", "UTC"),
            ("SystemRoot", "C:\\Windows"),
        ]);
        assert_eq!(
            filtered_env(&[], false, &lookup),
            vec![("PATH".to_owned(), "/bin".to_owned())]
        );
        let extended = filtered_env(&["env".to_owned()], true, &lookup);
        assert_eq!(
            extended,
            vec![
                ("PATH".to_owned(), "/bin".to_owned()),
                ("SystemRoot".to_owned(), "C:\\Windows".to_owned()),
                ("TZ".to_owned(), "UTC".to_owned()),
            ]
        );
        let root = std::env::temp_dir().join("track-plugins-root");
        assert!(within_root(&root, &root.join("demo")));
        assert!(within_root(&root, &root));
        assert!(!within_root(&root, &root.join("..").join("other")));
        assert!(entry_within(&root, &root.join("index.js")));
        assert!(!entry_within(&root, &root));
        assert!(!entry_within(&root, &root.join("..").join("evil.js")));
        assert_eq!(seed_marketplace().as_array().unwrap().len(), 4);
    }
}
