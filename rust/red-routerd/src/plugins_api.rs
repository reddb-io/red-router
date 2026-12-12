//! Plugins (legacy `src/lib/plugins/{manager,scanner,hooks,marketplace}.ts`,
//! `src/lib/db/plugins.ts` and the `/api/plugins/*` routes).
//!
//! Instance admins install a plugin from a local directory (copied into the
//! plugin directory through a staging copy, `main` contained in it, a newer
//! version upgrading in place), scan the plugin directory, activate and
//! deactivate plugins, edit their configuration against the manifest's
//! `configSchema` and uninstall them (the directory removed only inside the
//! plugin root). Rows live in `redrouter_plugins` with the legacy columns;
//! the legacy `plugins` table imports at cutover. Active plugins reload when
//! the daemon starts.
//!
//! An active plugin runs in its own `node` process (`plugin_host`) with the
//! hooks its manifest declares registered in activation order: `onRequest`
//! may block (403) or rewrite the body of a chat request, `onResponse`
//! observes the answer without delaying it, `onError` hears request
//! translation failures, `onStreamComplete` hears finished streams, and the
//! lifecycle hooks (`onInstall`, `onActivate`, `onDeactivate`,
//! `onUninstall`) are emitted to every registered plugin like the legacy
//! registry. Hooks fail open and are rate limited to 100 calls per plugin per
//! second (`onResponse` excepted, like the legacy). Without a Node runtime
//! plugins are still stored, listed, configured and scanned, but activation
//! is refused with `PLUGIN_HOST_UNAVAILABLE` and the plugin is marked
//! `error`.
//!
//! Deliberate differences: install paths may be any absolute path of the
//! host (the legacy accepted POSIX paths only), symbolic links inside a
//! plugin are not copied, `onError` reaches the plugin as `{ctx, error}`
//! (the legacy loader read the message of a missing argument and never
//! called the plugin), `onResponse` also receives the response at the top
//! level beside the legacy `ctx.response`, credential headers are withheld
//! from the request context, active plugins reload at startup instead of on
//! the first request, the marketplace
//! lists the seed registry only (the legacy custom registry URL setting is
//! not ported) and its install answers a named refusal (the legacy
//! downloaded an archive it never extracted, so no install succeeded), and
//! the routes answer same-origin only.
use super::*;
use crate::plugin_host::{self, Launch, PluginProcess};
use crate::plugins;
use crate::usage_store::UsageRow;
use axum::body::Bytes;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex as StdMutex, RwLock as StdRwLock};

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_plugins (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, version TEXT NOT NULL, description TEXT, author TEXT, license TEXT NOT NULL, main TEXT NOT NULL, source TEXT NOT NULL, tags TEXT NOT NULL, status TEXT NOT NULL, enabled BIGINT NOT NULL, manifest TEXT NOT NULL, config TEXT NOT NULL, config_schema TEXT NOT NULL, hooks TEXT NOT NULL, permissions TEXT NOT NULL, plugin_dir TEXT NOT NULL, error_message TEXT, installed_at TEXT NOT NULL, updated_at TEXT NOT NULL, activated_at TEXT)";

pub(crate) const COLUMNS: &str = "id, name, version, description, author, license, main, source, tags, status, enabled, manifest, config, config_schema, hooks, permissions, plugin_dir, error_message, installed_at, updated_at, activated_at";

/// Where plugins live and what runs them.
#[derive(Clone, Debug)]
pub struct PluginHost {
    /// The Node executable; plugins cannot run without one.
    pub node: Option<PathBuf>,
    /// The plugin directory (legacy `getDefaultPluginDir`).
    pub dir: PathBuf,
    /// Legacy `DEFAULT_HOOK_TIMEOUT`.
    pub hook_timeout: Duration,
}

impl PluginHost {
    /// The process environment: `OMNIROUTE_PLUGINS_DIR` or the legacy home
    /// directory, and the Node executable from `RED_ROUTER_PLUGIN_NODE` or
    /// `PATH`.
    pub fn from_env() -> Self {
        Self {
            node: plugin_host::node_from_env(),
            dir: plugins::plugin_dir(|key| std::env::var(key).ok()),
            hook_timeout: plugin_host::DEFAULT_HOOK_TIMEOUT,
        }
    }
}

struct Registration {
    event: &'static str,
    plugin: String,
    process: Arc<PluginProcess>,
}

/// The plugin runtime of a control plane: the loaded processes and the hook
/// registry (legacy module state of `manager.ts` and `hooks.ts`).
pub(crate) struct Runtime {
    host: StdMutex<PluginHost>,
    loaded: tokio::sync::Mutex<HashMap<String, Arc<PluginProcess>>>,
    lifecycle: tokio::sync::Mutex<()>,
    registry: StdRwLock<Vec<Registration>>,
    rate: StdMutex<plugins::RateLimiter>,
}

impl Runtime {
    pub(crate) fn from_env() -> Self {
        Self {
            host: StdMutex::new(PluginHost::from_env()),
            loaded: tokio::sync::Mutex::new(HashMap::new()),
            lifecycle: tokio::sync::Mutex::new(()),
            registry: StdRwLock::new(Vec::new()),
            rate: StdMutex::new(plugins::RateLimiter::default()),
        }
    }
}

/// What the `onRequest` hooks decided.
pub(crate) enum RequestGate {
    /// Blocked: the 403 body to answer.
    Blocked(Value),
    /// Not blocked: the rewritten body, if any.
    Continue(Option<Value>),
}

/// A stored plugin row (legacy `PluginRow`).
struct PluginRow {
    id: String,
    name: String,
    version: String,
    description: Option<String>,
    author: Option<String>,
    license: String,
    main: String,
    source: String,
    tags: String,
    status: String,
    enabled: i64,
    manifest: String,
    config: String,
    config_schema: String,
    hooks: String,
    permissions: String,
    plugin_dir: String,
    error_message: Option<String>,
    installed_at: String,
    updated_at: String,
    activated_at: Option<String>,
}

fn read_row(row: &UsageRow) -> Result<PluginRow, &'static str> {
    let invalid = |_| "cannot read plugin";
    Ok(PluginRow {
        id: row.get("id").map_err(invalid)?,
        name: row.get("name").map_err(invalid)?,
        version: row.get("version").map_err(invalid)?,
        description: row.get("description").map_err(invalid)?,
        author: row.get("author").map_err(invalid)?,
        license: row.get("license").map_err(invalid)?,
        main: row.get("main").map_err(invalid)?,
        source: row.get("source").map_err(invalid)?,
        tags: row.get("tags").map_err(invalid)?,
        status: row.get("status").map_err(invalid)?,
        enabled: row.get("enabled").map_err(invalid)?,
        manifest: row.get("manifest").map_err(invalid)?,
        config: row.get("config").map_err(invalid)?,
        config_schema: row.get("config_schema").map_err(invalid)?,
        hooks: row.get("hooks").map_err(invalid)?,
        permissions: row.get("permissions").map_err(invalid)?,
        plugin_dir: row.get("plugin_dir").map_err(invalid)?,
        error_message: row.get("error_message").map_err(invalid)?,
        installed_at: row.get("installed_at").map_err(invalid)?,
        updated_at: row.get("updated_at").map_err(invalid)?,
        activated_at: row.get("activated_at").map_err(invalid)?,
    })
}

fn parsed(text: &str, fallback: Value) -> Value {
    serde_json::from_str(text).unwrap_or(fallback)
}

impl PluginRow {
    /// Legacy `formatPlugin` of the list and install routes.
    fn summary(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "version": self.version,
            "description": self.description,
            "author": self.author,
            "status": self.status,
            "enabled": self.enabled == 1,
            "hooks": parsed(&self.hooks, json!([])),
            "permissions": parsed(&self.permissions, json!([])),
            "installedAt": self.installed_at,
            "updatedAt": self.updated_at,
            "activatedAt": self.activated_at,
        })
    }

    /// The `GET /api/plugins/{name}` view.
    fn detail(&self) -> Value {
        let mut view = self.summary();
        view["license"] = json!(self.license);
        view["main"] = json!(self.main);
        view["source"] = json!(self.source);
        view["tags"] = parsed(&self.tags, json!([]));
        view["config"] = parsed(&self.config, json!({}));
        view["configSchema"] = parsed(&self.config_schema, json!({}));
        view["pluginDir"] = json!(self.plugin_dir);
        view["errorMessage"] = json!(self.error_message);
        view
    }

    fn manifest(&self) -> Value {
        parsed(&self.manifest, json!({}))
    }
}

fn now_iso() -> String {
    memories::iso(memories::now_ms()).unwrap_or_default()
}

fn new_id() -> String {
    random_uuid_v4().unwrap_or_else(|_| {
        let mut bytes = [0_u8; 16];
        let _ = getrandom::fill(&mut bytes);
        hex::encode(bytes)
    })
}

/// A plugin found on disk (legacy `DiscoveredPlugin`).
#[derive(Debug)]
struct Discovered {
    manifest: Value,
    dir: PathBuf,
}

/// Legacy `scanPluginDir`: the valid plugins of a directory's visible
/// subdirectories and why the others were skipped.
/// The plugins a scan found and the skipped directories with their reason.
type Scan = (Vec<Discovered>, Vec<(String, String)>);

fn scan_dir(dir: &Path) -> Result<Scan, String> {
    let mut found = Vec::new();
    let mut errors = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((found, errors));
        }
        Err(error) => return Err(error.to_string()),
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    for name in names {
        let plugin_dir = dir.join(&name);
        let manifest_path = plugin_dir.join("plugin.json");
        match std::fs::metadata(&manifest_path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => {
                errors.push((name, "plugin.json is not a file".to_owned()));
                continue;
            }
            Err(_) => {
                errors.push((name, "no plugin.json found".to_owned()));
                continue;
            }
        }
        let raw = match std::fs::read(&manifest_path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                serde_json::from_slice::<Value>(&bytes).map_err(|error| error.to_string())
            }) {
            Ok(raw) => raw,
            Err(error) => {
                errors.push((name, format!("failed to read manifest: {error}")));
                continue;
            }
        };
        let manifest = match plugins::validate_manifest(&raw) {
            Ok(manifest) => manifest,
            Err(issues) => {
                errors.push((name, format!("invalid manifest: {}", issues.join("; "))));
                continue;
            }
        };
        let main = plugins::manifest_main(&manifest).to_owned();
        if std::fs::metadata(plugin_dir.join(&main)).is_err() {
            errors.push((name, format!("entry point not found: {main}")));
            continue;
        }
        found.push(Discovered {
            manifest,
            dir: plugin_dir,
        });
    }
    Ok((found, errors))
}

/// Legacy install/upgrade discovery: the directory itself when it holds a
/// valid `plugin.json`, else the first plugin of its subdirectories.
fn discover(source: &Path) -> Result<Discovered, String> {
    let direct = std::fs::read(source.join("plugin.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|raw| plugins::validate_manifest(&raw).ok());
    if let Some(manifest) = direct {
        return Ok(Discovered {
            manifest,
            dir: source.to_path_buf(),
        });
    }
    let (mut found, errors) = scan_dir(source)?;
    if found.is_empty() {
        let reasons: Vec<String> = errors.into_iter().map(|(_, error)| error).collect();
        return Err(format!(
            "No valid plugin found in {}: {}",
            source.display(),
            reasons.join(", ")
        ));
    }
    Ok(found.remove(0))
}

/// Legacy `cp(src, dest, {recursive: true})`, without symbolic links.
fn copy_dir(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Copy a plugin into `<root>/<name>` through a staging directory (legacy
/// CRITICAL-3): `main` must stay inside it before anything is replaced.
/// `replace` removes the previous install (already checked inside the root)
/// right before the swap.
fn stage(root: &Path, found: &Discovered, replace: Option<&Path>) -> Result<PathBuf, String> {
    let name = plugins::manifest_name(&found.manifest);
    let destination = root.join(name);
    let staging = PathBuf::from(format!("{}.staging-{}", destination.display(), new_id()));
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    if replace.is_none() {
        if !plugins::within_root(root, &destination) {
            return Err(format!(
                "Refusing to delete a path outside the plugin directory: \"{}\" is not under \"{}\"",
                plugins::resolve(&destination).display(),
                plugins::resolve(root).display()
            ));
        }
        // Not registered, so a leftover directory is an orphan.
        let _ = std::fs::remove_dir_all(&destination);
    }
    copy_dir(&found.dir, &staging).map_err(|error| error.to_string())?;
    let swap = || -> Result<(), String> {
        let entry = staging.join(plugins::manifest_main(&found.manifest));
        if !plugins::entry_within(&staging, &entry) {
            return Err(format!(
                "Plugin manifest.main resolves outside plugin directory: \"{}\" escapes \"{}\"",
                plugins::resolve(&entry).display(),
                plugins::resolve(&staging).display()
            ));
        }
        if let Some(previous) = replace {
            if let Err(error) = std::fs::remove_dir_all(previous) {
                eprintln!("plugin upgrade could not remove the old directory: {error}");
            }
        }
        std::fs::rename(&staging, &destination).map_err(|error| error.to_string())
    };
    if let Err(error) = swap() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    Ok(destination)
}

/// How long `onStreamComplete` waits for the stream's usage settlement.
const STREAM_USAGE_ATTEMPTS: usize = 20;
const STREAM_USAGE_WAIT: Duration = Duration::from_millis(100);

/// A settled usage row (input, output, reasoning, cache read, cache
/// creation tokens) as the legacy `onStreamComplete` `usage`.
type LedgerTokens = (
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

fn stream_usage((input, output, reasoning, cache_read, cache_creation): LedgerTokens) -> Value {
    let mut usage = Map::new();
    for (key, value) in [
        ("prompt_tokens", input),
        ("completion_tokens", output),
        ("reasoning_tokens", reasoning),
        ("cache_read_input_tokens", cache_read),
        ("cache_creation_input_tokens", cache_creation),
    ] {
        if let Some(value) = value {
            usage.insert(key.to_owned(), json!(value));
        }
    }
    Value::Object(usage)
}

/// The legacy `onRequest` context of a chat attempt; credential headers are
/// withheld.
pub(crate) fn request_context(
    request_id: Option<&str>,
    body: &Value,
    model: &str,
    provider: Option<&str>,
    key: Option<(&str, &str)>,
    headers: &HeaderMap,
) -> Map<String, Value> {
    const WITHHELD: [&str; 6] = [
        "authorization",
        "proxy-authorization",
        "cookie",
        "x-api-key",
        "x-goog-api-key",
        "api-key",
    ];
    let mut client_headers = Map::new();
    for name in headers.keys() {
        if WITHHELD.contains(&name.as_str()) {
            continue;
        }
        let values: Vec<&str> = headers
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        client_headers.insert(name.as_str().to_owned(), json!(values.join(", ")));
    }
    let mut ctx = Map::new();
    ctx.insert("requestId".to_owned(), json!(request_id));
    ctx.insert("body".to_owned(), body.clone());
    ctx.insert("model".to_owned(), json!(model));
    ctx.insert("provider".to_owned(), json!(provider));
    if let Some((id, name)) = key {
        ctx.insert("apiKeyInfo".to_owned(), json!({"id": id, "name": name}));
    }
    ctx.insert("headers".to_owned(), Value::Object(client_headers));
    ctx.insert("metadata".to_owned(), json!({}));
    ctx
}

impl ControlPlane {
    fn plugin_host(&self) -> PluginHost {
        match self.0.plugins.host.lock() {
            Ok(host) => host.clone(),
            Err(_) => PluginHost::from_env(),
        }
    }

    /// Replace where plugins live and what runs them (the environment by
    /// default).
    pub fn set_plugin_host(&self, host: PluginHost) {
        if let Ok(mut current) = self.0.plugins.host.lock() {
            *current = host;
        }
    }

    async fn plugin_row(&self, name: &str) -> Result<Option<PluginRow>, &'static str> {
        UsageQuery::dashboard(format!(
            "SELECT {COLUMNS} FROM redrouter_plugins WHERE name = $1"
        ))
        .bind(name)
        .fetch_optional(&mut self.agent_session().await?)
        .await
        .map_err(|_| "cannot read plugin")?
        .as_ref()
        .map(read_row)
        .transpose()
    }

    async fn plugin_rows(&self, status: Option<&str>) -> Result<Vec<PluginRow>, &'static str> {
        let mut db = self.agent_session().await?;
        let rows = match status {
            Some(status) => {
                UsageQuery::dashboard(format!(
                    "SELECT {COLUMNS} FROM redrouter_plugins WHERE status = $1 ORDER BY name"
                ))
                .bind(status)
                .fetch_all(&mut db)
                .await
            }
            None => {
                UsageQuery::dashboard(format!(
                    "SELECT {COLUMNS} FROM redrouter_plugins ORDER BY name"
                ))
                .fetch_all(&mut db)
                .await
            }
        }
        .map_err(|_| "cannot read plugins")?;
        rows.iter().map(read_row).collect()
    }

    /// Legacy `insertPlugin`.
    async fn insert_plugin(&self, manifest: &Value, dir: &Path) -> Result<PluginRow, &'static str> {
        let name = plugins::manifest_name(manifest);
        let now = now_iso();
        let text = |key: &str| manifest.get(key).and_then(Value::as_str).map(str::to_owned);
        let enabled = manifest["enabledByDefault"].as_bool() == Some(true);
        UsageQuery::dashboard(format!(
            "INSERT INTO redrouter_plugins ({COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'installed', $10, $11, '{{}}', $12, $13, $14, $15, NULL, $16, $17, NULL)"
        ))
        .bind(new_id())
        .bind(name)
        .bind(plugins::manifest_version(manifest))
        .bind(text("description"))
        .bind(text("author"))
        .bind(text("license").unwrap_or_else(|| "MIT".to_owned()))
        .bind(plugins::manifest_main(manifest))
        .bind(text("source").unwrap_or_else(|| "local".to_owned()))
        .bind(manifest["tags"].to_string())
        .bind(i64::from(enabled))
        .bind(manifest.to_string())
        .bind(manifest["configSchema"].to_string())
        .bind(json!(plugins::hook_names(manifest)).to_string())
        .bind(json!(plugins::permissions(manifest)).to_string())
        .bind(dir.to_string_lossy().into_owned())
        .bind(&now)
        .bind(&now)
        .execute(&mut self.agent_session().await?)
        .await
        .map_err(|_| "cannot write plugin")?;
        self.plugin_row(name).await?.ok_or("cannot read plugin")
    }

    /// Legacy `updatePluginStatus`.
    async fn set_plugin_status(
        &self,
        name: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<(), &'static str> {
        let now = now_iso();
        let active = status == "active";
        let mut update = UsageQuery::dashboard("UPDATE redrouter_plugins SET status = $1, enabled = $2, error_message = $3, updated_at = $4")
            .bind(status)
            .bind(i64::from(active))
            .bind(error)
            .bind(&now);
        if active {
            update.push(", activated_at = ").push_bind(now);
        }
        update.push(" WHERE name = ").push_bind(name);
        update
            .execute(&mut self.agent_session().await?)
            .await
            .map(|_| ())
            .map_err(|_| "cannot write plugin")
    }

    async fn delete_plugin_row(&self, name: &str) -> Result<(), &'static str> {
        UsageQuery::dashboard("DELETE FROM redrouter_plugins WHERE name = $1")
            .bind(name)
            .execute(&mut self.agent_session().await?)
            .await
            .map(|_| ())
            .map_err(|_| "cannot write plugin")
    }

    /// Whether any loaded plugin listens to an event.
    pub(crate) fn plugins_listen(&self, event: &str) -> bool {
        self.0
            .plugins
            .registry
            .read()
            .is_ok_and(|registry| registry.iter().any(|entry| entry.event == event))
    }

    fn plugin_handlers(&self, event: &str) -> Vec<(String, Arc<PluginProcess>)> {
        self.0
            .plugins
            .registry
            .read()
            .map(|registry| {
                registry
                    .iter()
                    .filter(|entry| entry.event == event)
                    .map(|entry| (entry.plugin.clone(), entry.process.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn plugin_rate_limited(&self, plugin: &str) -> bool {
        self.0
            .plugins
            .rate
            .lock()
            .is_ok_and(|mut rate| rate.limited(plugin, memories::now_ms()))
    }

    /// One hook call through the loader wrapper: failures are logged and
    /// answer nothing.
    async fn call_plugin(
        plugin: &str,
        process: &PluginProcess,
        hook: &str,
        payload: &Value,
    ) -> Option<Value> {
        match process.call(hook, payload).await {
            Ok(result) => result,
            Err(error) => {
                eprintln!(
                    "plugin.{hook}_error name={plugin} error={}",
                    crate::error_sanitization::sanitize_error_message(&error)
                );
                None
            }
        }
    }

    /// Legacy `emitHook`: every registered handler, rate limited.
    async fn emit_plugin_hook(&self, event: &str, payload: &Value) {
        for (plugin, process) in self.plugin_handlers(event) {
            if self.plugin_rate_limited(&plugin) {
                eprintln!("hook.rate_limited event={event} pluginName={plugin}");
                continue;
            }
            Self::call_plugin(&plugin, &process, event, payload).await;
        }
    }

    /// Legacy `runOnRequest` (chatCore `runPluginOnRequestHook`).
    pub(crate) async fn plugin_on_request(&self, ctx: Map<String, Value>) -> RequestGate {
        let mut chain = plugins::BlockingChain::new(ctx);
        for (plugin, process) in self.plugin_handlers("onRequest") {
            if self.plugin_rate_limited(&plugin) {
                eprintln!("hook.blocking_rate_limited event=onRequest pluginName={plugin}");
                continue;
            }
            let result = Self::call_plugin(&plugin, &process, "onRequest", &chain.payload()).await;
            if let Some(blocked) = chain.apply(result.as_ref()) {
                eprintln!("plugin request blocked by {plugin}");
                let response = blocked
                    .get("response")
                    .filter(|value| plugins::js_truthy(value));
                return RequestGate::Blocked(match response {
                    Some(response) => response.clone(),
                    None => json!({
                        "error": {"message": "Request blocked by plugin", "type": "plugin_block"}
                    }),
                });
            }
        }
        let merged = chain.finish();
        let body = merged.get("body").filter(|body| plugins::js_truthy(body));
        RequestGate::Continue(body.cloned())
    }

    /// Legacy `runPluginOnResponseHook`: fire-and-forget, chained responses.
    pub(crate) fn plugin_on_response(&self, ctx: Map<String, Value>, response: Value) {
        let control = self.clone();
        tokio::spawn(async move {
            let mut current = response;
            for (plugin, process) in control.plugin_handlers("onResponse") {
                let mut seen = ctx.clone();
                seen.insert("response".to_owned(), current.clone());
                let payload = json!({ "ctx": seen, "response": current });
                let result = Self::call_plugin(&plugin, &process, "onResponse", &payload).await;
                current = plugins::chained_response(current, result.as_ref());
            }
        });
    }

    /// Legacy `runOnError`.
    pub(crate) async fn plugin_on_error(&self, mut ctx: Map<String, Value>, message: &str) {
        ctx.insert("error".to_owned(), json!(message));
        let payload = json!({ "ctx": ctx, "error": message });
        self.emit_plugin_hook("onError", &payload).await;
    }

    /// Legacy `runPluginOnStreamCompleteHook`: fire-and-forget, with the
    /// usage of the attempt's settled usage row when it has one.
    pub(crate) fn plugin_on_stream_complete(&self, mut payload: Value, usage_event_id: String) {
        let control = self.clone();
        tokio::spawn(async move {
            if !usage_event_id.is_empty() {
                if let Some(usage) = control.settled_stream_usage(&usage_event_id).await {
                    payload["usage"] = usage;
                }
            }
            control.emit_plugin_hook("onStreamComplete", &payload).await;
        });
    }

    /// The settled usage row of a stream, in the legacy `usage` shape. The
    /// settlement runs as the stream ends, so the row is awaited briefly.
    async fn settled_stream_usage(&self, event_id: &str) -> Option<Value> {
        for _ in 0..STREAM_USAGE_ATTEMPTS {
            let row = UsageQuery::dashboard(
                "SELECT tokens_input, tokens_output, tokens_reasoning, tokens_cache_read, tokens_cache_creation FROM redrouter_usage_ledger WHERE event_id = $1",
            )
            .bind(event_id)
            .fetch_optional(&mut self.agent_session().await.ok()?)
            .await.ok()?;
            if let Some(row) = row {
                return Some(stream_usage((
                    row.get("tokens_input").ok()?,
                    row.get("tokens_output").ok()?,
                    row.get("tokens_reasoning").ok()?,
                    row.get("tokens_cache_read").ok()?,
                    row.get("tokens_cache_creation").ok()?,
                )));
            }
            tokio::time::sleep(STREAM_USAGE_WAIT).await;
        }
        None
    }

    fn lifecycle_payload(manifest: &Value) -> Value {
        json!({
            "name": plugins::manifest_name(manifest),
            "version": plugins::manifest_version(manifest),
            "manifest": manifest,
        })
    }

    /// Legacy `refreshManifestFromDisk`: a valid `plugin.json` of the same
    /// plugin whose entry stays inside its directory replaces the stored
    /// snapshot; anything else keeps it.
    async fn refresh_plugin_manifest(&self, row: &PluginRow) -> Value {
        let stored = row.manifest();
        let dir = PathBuf::from(&row.plugin_dir);
        let fresh = std::fs::read(dir.join("plugin.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|raw| plugins::validate_manifest(&raw).ok())
            .filter(|fresh| plugins::manifest_name(fresh) == row.name)
            .filter(|fresh| plugins::entry_within(&dir, &dir.join(plugins::manifest_main(fresh))));
        let Some(fresh) = fresh else {
            return stored;
        };
        if fresh != stored {
            let updated = match self.agent_session().await {
                Ok(mut db) => UsageQuery::dashboard("UPDATE redrouter_plugins SET manifest = $1, hooks = $2, updated_at = $3 WHERE name = $4")
                    .bind(fresh.to_string())
                    .bind(json!(plugins::hook_names(&fresh)).to_string())
                    .bind(now_iso())
                    .bind(&row.name)
                    .execute(&mut db)
                    .await
                    .is_ok(),
                Err(_) => false,
            };
            if updated {
                eprintln!("plugin manifest refreshed name={}", row.name);
            }
        }
        fresh
    }

    /// Legacy `loadPlugin`: the integrity check, then the host process.
    async fn load_plugin(
        &self,
        name: &str,
        entry: &Path,
        manifest: &Value,
    ) -> Result<Arc<PluginProcess>, String> {
        if let Some(expected) = manifest
            .get("integrity")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            let source = std::fs::read(entry).map_err(|error| {
                format!("Plugin '{name}' integrity check failed: cannot read entry point — {error}")
            })?;
            let actual = plugins::integrity(&source);
            if actual != expected {
                return Err(format!(
                    "Plugin '{name}' integrity mismatch: expected {expected}, got {actual}"
                ));
            }
        }
        let host = self.plugin_host();
        let Some(node) = host.node else {
            return Err(plugin_host::NODE_UNAVAILABLE.to_owned());
        };
        PluginProcess::start(Launch {
            node: &node,
            name,
            entry,
            permissions: &plugins::permissions(manifest),
            timeout: host.hook_timeout,
        })
        .await
    }

    /// Legacy `PluginManager.activate`.
    async fn activate_plugin_locked(&self, name: &str) -> Result<(), String> {
        let row = self
            .plugin_row(name)
            .await?
            .ok_or_else(|| format!("Plugin '{name}' not found"))?;
        if row.status == "active" && self.0.plugins.loaded.lock().await.contains_key(name) {
            return Ok(());
        }
        let manifest = self.refresh_plugin_manifest(&row).await;
        let dir = PathBuf::from(&row.plugin_dir);
        let entry = dir.join(plugins::manifest_main(&manifest));
        let real_dir = std::fs::canonicalize(&dir)
            .map_err(|_| format!("Plugin directory '{}' does not exist", row.plugin_dir))?;
        let contained = std::fs::canonicalize(&entry)
            .ok()
            .is_some_and(|real_entry| real_entry.starts_with(&real_dir));
        if !contained {
            return Err(format!(
                "Plugin '{name}' entry point escapes plugin directory"
            ));
        }
        let process = match self.load_plugin(name, &entry, &manifest).await {
            Ok(process) => process,
            Err(error) => {
                let _ = self.set_plugin_status(name, "error", Some(&error)).await;
                eprintln!("plugin activation failed name={name} error={error}");
                return Err(error);
            }
        };
        if let Ok(mut registry) = self.0.plugins.registry.write() {
            for hook in plugins::hook_names(&manifest) {
                registry.push(Registration {
                    event: hook,
                    plugin: name.to_owned(),
                    process: process.clone(),
                });
            }
        }
        self.0
            .plugins
            .loaded
            .lock()
            .await
            .insert(name.to_owned(), process);
        self.set_plugin_status(name, "active", None).await?;
        if plugins::declares(&manifest, "onActivate") {
            self.emit_plugin_hook("onActivate", &Self::lifecycle_payload(&manifest))
                .await;
        }
        Ok(())
    }

    fn unregister_plugin(&self, name: &str) {
        if let Ok(mut registry) = self.0.plugins.registry.write() {
            registry.retain(|entry| entry.plugin != name);
        }
        if let Ok(mut rate) = self.0.plugins.rate.lock() {
            rate.forget(name);
        }
    }

    /// Legacy `PluginManager.deactivate`: `onDeactivate` fires while the
    /// plugin's own handlers are still registered.
    async fn deactivate_plugin_locked(&self, name: &str) -> Result<(), String> {
        let row = self.plugin_row(name).await?;
        if let Some(manifest) = row
            .as_ref()
            .map(PluginRow::manifest)
            .filter(|manifest| plugins::declares(manifest, "onDeactivate"))
        {
            self.emit_plugin_hook("onDeactivate", &Self::lifecycle_payload(&manifest))
                .await;
        }
        let loaded = self.0.plugins.loaded.lock().await.remove(name);
        if let Some(process) = loaded {
            self.unregister_plugin(name);
            process.terminate();
        }
        self.set_plugin_status(name, "inactive", None).await?;
        Ok(())
    }

    /// Legacy `PluginManager.install` (and `upgrade` for a newer version).
    async fn install_plugin(&self, source: &Path) -> Result<PluginRow, String> {
        let _guard = self.0.plugins.lifecycle.lock().await;
        let found = discover(source)?;
        let name = plugins::manifest_name(&found.manifest).to_owned();
        let version = plugins::manifest_version(&found.manifest).to_owned();
        let root = self.plugin_host().dir;
        let mut replace = None;
        if let Some(existing) = self.plugin_row(&name).await? {
            if plugins::compare_semver(&version, &existing.version).is_some_and(|order| order > 0) {
                if existing.status == "active" {
                    self.deactivate_plugin_locked(&name).await?;
                }
                if !plugins::within_root(&root, Path::new(&existing.plugin_dir)) {
                    return Err(format!(
                        "Refusing to delete a path outside the plugin directory: \"{}\" is not under \"{}\"",
                        plugins::resolve(Path::new(&existing.plugin_dir)).display(),
                        plugins::resolve(&root).display()
                    ));
                }
                replace = Some(PathBuf::from(&existing.plugin_dir));
            } else {
                return Err(format!(
                    "Plugin '{name}' is already installed ({}) and source version {version} is not newer",
                    existing.version
                ));
            }
        }
        let upgrading = replace.is_some();
        let (destination, found) = tokio::task::spawn_blocking(move || {
            stage(&root, &found, replace.as_deref()).map(|dir| (dir, found))
        })
        .await
        .map_err(|_| "plugin install interrupted".to_owned())??;
        if upgrading {
            self.delete_plugin_row(&name).await?;
        }
        let row = self.insert_plugin(&found.manifest, &destination).await?;
        eprintln!("plugin installed name={name} version={version}");
        if !upgrading && plugins::declares(&found.manifest, "onInstall") {
            self.emit_plugin_hook("onInstall", &Self::lifecycle_payload(&found.manifest))
                .await;
        }
        if found.manifest["enabledByDefault"].as_bool() == Some(true) {
            self.activate_plugin_locked(&name).await?;
            return self
                .plugin_row(&name)
                .await?
                .ok_or_else(|| format!("Plugin '{name}' not found"));
        }
        Ok(row)
    }

    /// Legacy `PluginManager.uninstall`.
    async fn uninstall_plugin(&self, name: &str) -> Result<(), String> {
        let _guard = self.0.plugins.lifecycle.lock().await;
        let row = self
            .plugin_row(name)
            .await?
            .ok_or_else(|| format!("Plugin '{name}' not found"))?;
        let manifest = row.manifest();
        if row.status == "active" {
            self.deactivate_plugin_locked(name).await?;
        }
        if plugins::declares(&manifest, "onUninstall") {
            self.emit_plugin_hook("onUninstall", &Self::lifecycle_payload(&manifest))
                .await;
        }
        let root = self.plugin_host().dir;
        let dir = PathBuf::from(&row.plugin_dir);
        if !plugins::within_root(&root, &dir) {
            return Err(format!(
                "Refusing to delete a path outside the plugin directory: \"{}\" is not under \"{}\"",
                plugins::resolve(&dir).display(),
                plugins::resolve(&root).display()
            ));
        }
        if let Err(error) = std::fs::remove_dir_all(&dir) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "plugin uninstall could not remove its directory name={name} error={error}"
                );
            }
        }
        self.delete_plugin_row(name).await?;
        Ok(())
    }

    /// Legacy `PluginManager.scan`: register the plugins of the plugin
    /// directory the store does not know yet, in place.
    async fn scan_plugins(&self) -> Result<(usize, Vec<(String, String)>), String> {
        let _guard = self.0.plugins.lifecycle.lock().await;
        let root = self.plugin_host().dir;
        let (found, mut errors) = tokio::task::spawn_blocking(move || scan_dir(&root))
            .await
            .map_err(|_| "plugin scan interrupted".to_owned())??;
        for plugin in &found {
            let name = plugins::manifest_name(&plugin.manifest);
            if self.plugin_row(name).await?.is_none() {
                if let Err(error) = self.insert_plugin(&plugin.manifest, &plugin.dir).await {
                    errors.push((name.to_owned(), format!("DB insert failed: {error}")));
                }
            }
        }
        Ok((found.len(), errors))
    }

    /// Legacy `PluginManager.loadAll`: reload the plugins left active.
    pub async fn load_active_plugins(&self) {
        let rows = match self.plugin_rows(Some("active")).await {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!("plugin reload skipped: {error}");
                return;
            }
        };
        let _guard = self.0.plugins.lifecycle.lock().await;
        for row in rows {
            if let Err(error) = self.activate_plugin_locked(&row.name).await {
                eprintln!("plugin reload failed name={} error={error}", row.name);
            }
        }
    }

    /// Reload the active plugins in the background (legacy
    /// `ensurePluginsLoaded`).
    pub fn spawn_plugin_reload(&self) {
        let control = self.clone();
        tokio::spawn(async move { control.load_active_plugins().await });
    }
}

macro_rules! plugin_admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = $state.control_plane.clone() else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        if control.authorized_admin_actor(&$headers).await.is_none() {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        }
        control
    }};
}

/// Legacy `buildErrorBody` answer.
fn error_body(status: StatusCode, message: &str) -> Response {
    let body = crate::public_error::build_error_body(
        status.as_u16(),
        message,
        None,
        &crate::public_error::Classification::default(),
    );
    (status, Json(body)).into_response()
}

fn refused(status: StatusCode, message: &str, details: Value) -> Response {
    (
        status,
        Json(json!({ "error": message, "details": details })),
    )
        .into_response()
}

fn not_found(name: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("Plugin '{name}' not found") })),
    )
        .into_response()
}

#[derive(Default, Deserialize)]
pub struct ListQuery {
    pub status: Option<String>,
}

/// `GET /api/plugins`: the installed plugins, by status.
pub async fn list(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Response {
    let control = plugin_admin!(state, headers);
    if let Some(status) = query.status.as_deref() {
        if !plugins::STATUSES.contains(&status) {
            return refused(
                StatusCode::BAD_REQUEST,
                "Invalid status value",
                json!([{
                    "code": "invalid_value",
                    "values": plugins::STATUSES,
                    "path": [],
                    "message": "Invalid option: expected one of \"installed\"|\"active\"|\"inactive\"|\"error\""
                }]),
            );
        }
    }
    match control.plugin_rows(query.status.as_deref()).await {
        Ok(rows) => Json(json!({
            "plugins": rows.iter().map(PluginRow::summary).collect::<Vec<_>>()
        }))
        .into_response(),
        Err(_) => error_body(StatusCode::INTERNAL_SERVER_ERROR, "Failed to list plugins"),
    }
}

/// The install path rule: absolute on this host, no `..` or NUL.
fn install_path(body: &Value) -> Result<PathBuf, &'static str> {
    let Some(path) = body.get("path").and_then(Value::as_str) else {
        return Err("Invalid input: expected string, received undefined");
    };
    if path.is_empty() {
        return Err("Too small: expected string to have >=1 characters");
    }
    if !Path::new(path).is_absolute() {
        return Err("Path must be absolute");
    }
    if path.contains('\0') || path.contains("..") {
        return Err("Path must not contain traversal patterns or null bytes");
    }
    Ok(PathBuf::from(path))
}

/// `POST /api/plugins`: install a plugin from a local directory.
pub async fn install(State(state): State<ProxyState>, headers: HeaderMap, body: Bytes) -> Response {
    let control = plugin_admin!(state, headers);
    let body = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    let path = match install_path(&body) {
        Ok(path) => path,
        Err(message) => {
            return refused(
                StatusCode::BAD_REQUEST,
                "Invalid request",
                json!([{ "path": ["path"], "message": message }]),
            )
        }
    };
    match control.install_plugin(&path).await {
        Ok(row) => (
            StatusCode::CREATED,
            Json(json!({ "plugin": row.summary() })),
        )
            .into_response(),
        Err(error) => {
            eprintln!(
                "plugin install failed: {}",
                crate::error_sanitization::sanitize_error_message(&error)
            );
            error_body(StatusCode::BAD_REQUEST, "Failed to install plugin")
        }
    }
}

/// `GET /api/plugins/{name}`: one plugin.
pub async fn detail(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let control = plugin_admin!(state, headers);
    match control.plugin_row(&name).await {
        Ok(Some(row)) => Json(json!({ "plugin": row.detail() })).into_response(),
        Ok(None) => not_found(&name),
        Err(_) => error_body(StatusCode::INTERNAL_SERVER_ERROR, "Failed to read plugin"),
    }
}

/// `DELETE /api/plugins/{name}`: uninstall a plugin.
pub async fn uninstall(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let control = plugin_admin!(state, headers);
    match control.uninstall_plugin(&name).await {
        Ok(()) => Json(json!({
            "success": true,
            "message": format!("Plugin '{name}' uninstalled")
        }))
        .into_response(),
        Err(error) => {
            eprintln!("plugin uninstall failed name={name} error={error}");
            error_body(StatusCode::BAD_REQUEST, "Failed to uninstall plugin")
        }
    }
}

/// `POST /api/plugins/{name}/activate`.
pub async fn activate(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let control = plugin_admin!(state, headers);
    let result = {
        let _guard = control.0.plugins.lifecycle.lock().await;
        control.activate_plugin_locked(&name).await
    };
    match result {
        Ok(()) => Json(json!({
            "success": true,
            "message": format!("Plugin '{name}' activated")
        }))
        .into_response(),
        // The named refusal is the one activation failure the caller sees.
        Err(error) if error == plugin_host::NODE_UNAVAILABLE => {
            error_body(StatusCode::BAD_REQUEST, &error)
        }
        Err(error) => {
            eprintln!("plugin activation failed name={name} error={error}");
            error_body(StatusCode::BAD_REQUEST, "Failed to activate plugin")
        }
    }
}

/// `POST /api/plugins/{name}/deactivate`.
pub async fn deactivate(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let control = plugin_admin!(state, headers);
    let result = {
        let _guard = control.0.plugins.lifecycle.lock().await;
        control.deactivate_plugin_locked(&name).await
    };
    match result {
        Ok(()) => Json(json!({
            "success": true,
            "message": format!("Plugin '{name}' deactivated")
        }))
        .into_response(),
        Err(error) => {
            eprintln!("plugin deactivation failed name={name} error={error}");
            error_body(StatusCode::BAD_REQUEST, "Failed to deactivate plugin")
        }
    }
}

/// `GET /api/plugins/{name}/config`.
pub async fn config(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let control = plugin_admin!(state, headers);
    match control.plugin_row(&name).await {
        Ok(Some(row)) => Json(json!({
            "config": parsed(&row.config, json!({})),
            "configSchema": parsed(&row.config_schema, json!({})),
        }))
        .into_response(),
        Ok(None) => error_body(StatusCode::NOT_FOUND, &format!("Plugin '{name}' not found")),
        Err(_) => error_body(StatusCode::INTERNAL_SERVER_ERROR, "Failed to read plugin"),
    }
}

/// `PUT /api/plugins/{name}/config`: replace the configuration.
pub async fn update_config(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
    body: Bytes,
) -> Response {
    let control = plugin_admin!(state, headers);
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return error_body(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let Some(config) = body.get("config").and_then(Value::as_object) else {
        return error_body(StatusCode::BAD_REQUEST, "Invalid request");
    };
    let row = match control.plugin_row(&name).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            return error_body(StatusCode::NOT_FOUND, &format!("Plugin '{name}' not found"))
        }
        Err(_) => return error_body(StatusCode::INTERNAL_SERVER_ERROR, "Failed to read plugin"),
    };
    if let Err(message) = plugins::check_config(config, &parsed(&row.config_schema, json!({}))) {
        return error_body(StatusCode::BAD_REQUEST, &message);
    }
    let mut db = match control.agent_session().await {
        Ok(pool) => pool,
        Err(error) => return error_body(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let saved = UsageQuery::dashboard(
        "UPDATE redrouter_plugins SET config = $1, updated_at = $2 WHERE name = $3",
    )
    .bind(Value::Object(config.clone()).to_string())
    .bind(now_iso())
    .bind(&name)
    .execute(&mut db)
    .await;
    if saved.is_err() {
        return error_body(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save plugin config",
        );
    }
    Json(json!({ "success": true, "config": config })).into_response()
}

/// `POST /api/plugins/scan`.
pub async fn scan(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = plugin_admin!(state, headers);
    match control.scan_plugins().await {
        Ok((discovered, errors)) => Json(json!({
            "discovered": discovered,
            "errors": errors
                .into_iter()
                .map(|(name, error)| json!({ "name": name, "error": error }))
                .collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(error) => {
            eprintln!("plugin scan failed: {error}");
            error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to scan plugin directory",
            )
        }
    }
}

/// `GET /api/plugins/marketplace`: the seed registry.
pub async fn marketplace(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let _control = plugin_admin!(state, headers);
    Json(json!({ "plugins": plugins::seed_marketplace() })).into_response()
}

/// `POST /api/plugins/marketplace/install`: refused by name.
pub async fn marketplace_install(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let _control = plugin_admin!(state, headers);
    let name = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|body| {
            body.get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .map(str::to_owned)
        })
        .filter(|name| !name.is_empty());
    let Some(name) = name else {
        return error_body(StatusCode::BAD_REQUEST, "Missing or invalid 'name' field");
    };
    let listed = plugins::seed_marketplace()
        .as_array()
        .is_some_and(|entries| entries.iter().any(|entry| entry["name"] == name.as_str()));
    if !listed {
        return error_body(
            StatusCode::BAD_REQUEST,
            &format!("Plugin '{name}' not found in marketplace"),
        );
    }
    error_body(
        StatusCode::BAD_REQUEST,
        &format!("Plugin '{name}' has no installable archive; install it from a local directory"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn plugins_are_discovered_and_staged_inside_the_root() {
        let source = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        write(
            &source.path().join("good").join("plugin.json"),
            r#"{"name":"good","version":"1.0.0"}"#,
        );
        write(
            &source.path().join("good").join("index.js"),
            "export default {};",
        );
        write(&source.path().join("good").join("lib").join("x.js"), "1");
        write(
            &source.path().join("bad").join("plugin.json"),
            r#"{"name":"Bad","version":"1"}"#,
        );
        write(
            &source.path().join("noentry").join("plugin.json"),
            r#"{"name":"noentry","version":"1.0.0","main":"gone.js"}"#,
        );
        write(&source.path().join("broken").join("plugin.json"), "{");
        std::fs::create_dir_all(source.path().join("empty")).unwrap();
        std::fs::create_dir_all(source.path().join(".hidden")).unwrap();
        let (found, errors) = scan_dir(source.path()).unwrap();
        assert_eq!(found.len(), 1);
        let errors: HashMap<String, String> = errors.into_iter().collect();
        assert_eq!(errors.len(), 4);
        assert!(errors["bad"].starts_with("invalid manifest: name: Name must be kebab-case"));
        assert_eq!(errors["noentry"], "entry point not found: gone.js");
        assert!(errors["broken"].starts_with("failed to read manifest: "));
        assert_eq!(errors["empty"], "no plugin.json found");
        let discovered = discover(source.path()).unwrap();
        assert_eq!(plugins::manifest_name(&discovered.manifest), "good");
        let installed = stage(root.path(), &discovered, None).unwrap();
        assert_eq!(installed, root.path().join("good"));
        assert!(installed.join("lib").join("x.js").is_file());
        let escaping = Discovered {
            manifest: json!({"name":"evil","version":"1.0.0","main":"../outside.js"}),
            dir: source.path().join("good"),
        };
        assert!(stage(root.path(), &escaping, None)
            .unwrap_err()
            .starts_with("Plugin manifest.main resolves outside plugin directory"));
        assert!(!root.path().join("evil").exists());
        let missing = discover(&source.path().join("empty")).unwrap_err();
        assert!(missing.starts_with("No valid plugin found in "));
    }

    #[test]
    fn settled_usage_takes_the_legacy_stream_shape() {
        assert_eq!(
            stream_usage((Some(10), Some(4), None, Some(2), Some(0))),
            json!({
                "prompt_tokens": 10,
                "completion_tokens": 4,
                "cache_read_input_tokens": 2,
                "cache_creation_input_tokens": 0
            })
        );
    }

    #[test]
    fn request_contexts_withhold_credentials() {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", HeaderValue::from_static("Bearer secret"));
        headers.insert("x-trace-id", HeaderValue::from_static("t-1"));
        let ctx = request_context(
            Some("req-1"),
            &json!({"model":"m"}),
            "m",
            Some("openai"),
            Some(("k1", "Key one")),
            &headers,
        );
        assert_eq!(ctx["requestId"], "req-1");
        assert_eq!(ctx["apiKeyInfo"], json!({"id":"k1","name":"Key one"}));
        assert_eq!(ctx["headers"], json!({"x-trace-id":"t-1"}));
        assert_eq!(ctx["metadata"], json!({}));
        assert_eq!(
            install_path(&json!({"path":"relative/dir"})),
            Err("Path must be absolute")
        );
        let absolute = std::env::temp_dir().join("a").join("..").join("b");
        assert_eq!(
            install_path(&json!({"path": absolute.display().to_string()})),
            Err("Path must not contain traversal patterns or null bytes")
        );
    }
}
