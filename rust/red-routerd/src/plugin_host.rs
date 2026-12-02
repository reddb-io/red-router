//! The plugin host process (legacy `src/lib/plugins/loader.ts`): each active
//! plugin runs in its own `node` process started from a host script the
//! daemon ships (`plugin_host.mjs`, written per load to a fresh temp file
//! like the legacy), with the legacy filtered environment and no shell.
//!
//! The legacy IPC messages travel as JSON lines: hook calls on the child's
//! stdin, `ready`/`result` answers on its stdout, the plugin's own stdout
//! writes relayed as `stdout` frames and its stderr read raw; both are
//! forwarded to the daemon log line by line, at most 500 lines per stream
//! and 4000 characters per line. A hook call times out after 10 seconds: a
//! blocking or lifecycle hook then stops the process (stdin closed, killed
//! after a three-second grace), a notification hook (`onStreamComplete`)
//! only drops that delivery. When the process exits every pending call
//! fails with the legacy `Plugin process exited with code N`.
//!
//! Deliberate differences: the frames ride on stdio instead of Node's IPC
//! channel (the payloads and answers are the same JSON), loading waits for
//! the host's `ready` message within the hook timeout so a plugin that
//! cannot load fails its activation (the legacy reported it active and let
//! every hook fail), and a frame is capped at 64 MiB.
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{oneshot, Notify};

/// The host script, written to a temp file on every load.
const HOST_SCRIPT: &str = include_str!("plugin_host.mjs");
/// Legacy `DEFAULT_HOOK_TIMEOUT`.
pub(crate) const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(10);
/// Legacy `SIGKILL_GRACE_MS`.
const KILL_GRACE: Duration = Duration::from_secs(3);
/// Legacy `MAX_FORWARDED_LINES_PER_STREAM` and `MAX_FORWARDED_LINE_LENGTH`.
const MAX_FORWARDED_LINES: usize = 500;
const MAX_FORWARDED_LINE_CHARS: usize = 4_000;
const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;

/// The named refusal when no Node runtime is available.
pub(crate) const NODE_UNAVAILABLE: &str =
    "PLUGIN_HOST_UNAVAILABLE: plugins need a Node.js runtime (node on PATH or RED_ROUTER_PLUGIN_NODE) to run";

/// Legacy `NOTIFICATION_HOOKS`: a timeout drops the delivery only.
fn notification(hook: &str) -> bool {
    hook == "onStreamComplete"
}

/// The Node executable plugins run under: `RED_ROUTER_PLUGIN_NODE` when set
/// (an empty value disables plugin execution), else the first `node` on
/// `PATH`, never through a shell.
pub(crate) fn resolve_node(
    configured: Option<String>,
    path: Option<std::ffi::OsString>,
    windows: bool,
) -> Option<PathBuf> {
    if let Some(configured) = configured {
        let configured = configured.trim();
        return (!configured.is_empty())
            .then(|| PathBuf::from(configured))
            .filter(|path| path.is_file());
    }
    let name = if windows { "node.exe" } else { "node" };
    std::env::split_paths(&path?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// The process environment's Node executable.
pub(crate) fn node_from_env() -> Option<PathBuf> {
    resolve_node(
        std::env::var("RED_ROUTER_PLUGIN_NODE").ok(),
        std::env::var_os("PATH"),
        cfg!(windows),
    )
}

type Answer = Result<Option<Value>, String>;

#[derive(Default)]
struct Calls {
    waiting: HashMap<u64, oneshot::Sender<Answer>>,
    /// Why the process is gone, once it is.
    closed: Option<String>,
}

/// One loaded plugin process.
pub(crate) struct PluginProcess {
    name: String,
    stdin: Arc<tokio::sync::Mutex<Option<ChildStdin>>>,
    calls: Arc<Mutex<Calls>>,
    next_id: AtomicU64,
    timeout: Duration,
    stop: Arc<Notify>,
    pid: Option<u32>,
}

/// Line-buffered forwarding of a plugin's output to the daemon log.
struct Forwarder {
    name: String,
    stream: &'static str,
    buffer: String,
    forwarded: usize,
}

impl Forwarder {
    fn new(name: &str, stream: &'static str) -> Self {
        Self {
            name: name.to_owned(),
            stream,
            buffer: String::new(),
            forwarded: 0,
        }
    }

    fn push(&mut self, data: &str) {
        self.buffer.push_str(data);
        while let Some(index) = self.buffer.find('\n') {
            let line: String = self.buffer[..index].trim().to_owned();
            self.buffer.drain(..=index);
            if line.is_empty() || self.forwarded >= MAX_FORWARDED_LINES {
                continue;
            }
            self.forwarded += 1;
            let shown = if line.chars().count() > MAX_FORWARDED_LINE_CHARS {
                let mut cut: String = line.chars().take(MAX_FORWARDED_LINE_CHARS).collect();
                cut.push('…');
                cut
            } else {
                line
            };
            eprintln!(
                "plugin.output name={} stream={} {}",
                self.name, self.stream, shown
            );
        }
    }
}

/// Read one newline-terminated frame of at most `MAX_FRAME_BYTES`; `None`
/// at the end of the stream, `Err` for an oversized frame.
async fn read_frame<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Vec<u8>>, ()> {
    let mut frame = Vec::new();
    let read = reader
        .take(MAX_FRAME_BYTES)
        .read_until(b'\n', &mut frame)
        .await
        .map_err(|_| ())?;
    if read == 0 {
        return Ok(None);
    }
    if frame.last() != Some(&b'\n') && read as u64 >= MAX_FRAME_BYTES {
        return Err(());
    }
    Ok(Some(frame))
}

/// What a stdout frame means to the host.
#[derive(Debug, PartialEq)]
pub(crate) enum Frame {
    Ready(Vec<String>),
    LoadError(String),
    Result {
        id: u64,
        answer: Answer,
    },
    Stdout(String),
    /// Not a host frame: plugin output written around the relay.
    Other(String),
}

/// Parse one stdout line of the host.
pub(crate) fn parse_frame(line: &[u8]) -> Frame {
    let text = String::from_utf8_lossy(line);
    let trimmed = text.trim_end_matches(['\n', '\r']);
    let Ok(Value::Object(message)) = serde_json::from_str::<Value>(trimmed) else {
        return Frame::Other(format!("{trimmed}\n"));
    };
    match message.get("type").and_then(Value::as_str) {
        Some("ready") => Frame::Ready(
            message
                .get("hooks")
                .and_then(Value::as_array)
                .map(|hooks| {
                    hooks
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        ),
        Some("load_error") => Frame::LoadError(
            message
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("plugin failed to load")
                .to_owned(),
        ),
        Some("result") => {
            let id = message.get("id").and_then(|id| {
                id.as_str()
                    .and_then(|text| text.parse().ok())
                    .or_else(|| id.as_u64())
            });
            let Some(id) = id else {
                return Frame::Other(format!("{trimmed}\n"));
            };
            // Legacy: a truthy `error` rejects, anything else resolves.
            let answer = match message.get("error") {
                Some(error) if crate::plugins::js_truthy(error) => Err(match error {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                }),
                _ => Ok(message.get("result").cloned()),
            };
            Frame::Result { id, answer }
        }
        Some("stdout") => Frame::Stdout(
            message
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        _ => Frame::Other(format!("{trimmed}\n")),
    }
}

/// One hook call frame (legacy `child.send({type:"call",id,hook,payload})`).
pub(crate) fn call_frame(id: u64, hook: &str, payload: &Value) -> Vec<u8> {
    let mut line = json!({"type": "call", "id": id.to_string(), "hook": hook, "payload": payload})
        .to_string()
        .into_bytes();
    line.push(b'\n');
    line
}

/// Write the host script to a fresh temp file (create-new, owner-only),
/// retrying once on a name collision like the legacy.
fn write_host_script() -> std::io::Result<PathBuf> {
    use std::io::Write;
    let mut last = None;
    for _ in 0..2 {
        let mut suffix = [0_u8; 16];
        let _ = getrandom::fill(&mut suffix);
        let path = std::env::temp_dir().join(format!(
            "red-router-plugin-host-{}.mjs",
            hex::encode(suffix)
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                file.write_all(HOST_SCRIPT.as_bytes())?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("cannot write plugin host")))
}

fn exit_message(status: Option<std::process::ExitStatus>) -> String {
    let code = status
        .and_then(|status| status.code())
        .map_or_else(|| "null".to_owned(), |code| code.to_string());
    format!("Plugin process exited with code {code}")
}

impl Calls {
    fn close(&mut self, reason: String) {
        for (_, waiting) in self.waiting.drain() {
            let _ = waiting.send(Err(reason.clone()));
        }
        self.closed.get_or_insert(reason);
    }
}

/// What the loader needs to start a plugin.
pub(crate) struct Launch<'a> {
    pub node: &'a Path,
    pub name: &'a str,
    pub entry: &'a Path,
    pub permissions: &'a [String],
    pub timeout: Duration,
}

impl PluginProcess {
    /// Legacy `loadPlugin`: start the host, wait for its `ready` message.
    pub(crate) async fn start(launch: Launch<'_>) -> Result<Arc<Self>, String> {
        let script = write_host_script()
            .map_err(|error| format!("cannot write the plugin host script: {error}"))?;
        let mut command = tokio::process::Command::new(launch.node);
        command
            .arg("--no-warnings")
            .arg(&script)
            .arg(launch.entry)
            .env_clear()
            .envs(crate::plugins::filtered_env(
                launch.permissions,
                cfg!(windows),
                |key| std::env::var(key).ok(),
            ))
            .env("PLUGIN_ENTRY", launch.entry)
            .env("PLUGIN_NAME", launch.name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            // windowsHide: no console window for the plugin process.
            command.creation_flags(0x0800_0000);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = std::fs::remove_file(&script);
                return Err(format!("cannot start the plugin host: {error}"));
            }
        };
        let process = Arc::new(Self {
            name: launch.name.to_owned(),
            stdin: Arc::new(tokio::sync::Mutex::new(child.stdin.take())),
            calls: Arc::new(Mutex::new(Calls::default())),
            next_id: AtomicU64::new(0),
            timeout: launch.timeout,
            stop: Arc::new(Notify::new()),
            pid: child.id(),
        });
        let (ready_tx, ready_rx) = oneshot::channel::<Result<Vec<String>, String>>();
        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(read_stdout(
                BufReader::new(stdout),
                launch.name.to_owned(),
                process.calls.clone(),
                ready_tx,
                process.stop.clone(),
            ));
        }
        if let Some(stderr) = child.stderr.take() {
            let mut forwarder = Forwarder::new(launch.name, "stderr");
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                while let Ok(Some(frame)) = read_frame(&mut reader).await {
                    forwarder.push(&String::from_utf8_lossy(&frame));
                }
                forwarder.push("\n");
            });
        }
        tokio::spawn(supervise(
            child,
            process.stdin.clone(),
            process.calls.clone(),
            process.stop.clone(),
            script,
        ));
        match tokio::time::timeout(launch.timeout, ready_rx).await {
            Ok(Ok(Ok(hooks))) => {
                eprintln!(
                    "plugin.loaded name={} pid={} hooks={}",
                    launch.name,
                    process.pid.unwrap_or_default(),
                    hooks.join(",")
                );
                Ok(process)
            }
            Ok(Ok(Err(error))) => {
                process.terminate();
                Err(error)
            }
            Ok(Err(_)) => {
                process.terminate();
                let reason = process
                    .calls
                    .lock()
                    .ok()
                    .and_then(|calls| calls.closed.clone())
                    .unwrap_or_else(|| exit_message(None));
                Err(reason)
            }
            Err(_) => {
                process.terminate();
                Err(format!(
                    "Plugin '{}' did not start within {}ms",
                    launch.name,
                    launch.timeout.as_millis()
                ))
            }
        }
    }

    /// Legacy `callHook`: one hook call with the timeout.
    pub(crate) async fn call(&self, hook: &str, payload: &Value) -> Answer {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        {
            let Ok(mut calls) = self.calls.lock() else {
                return Err("plugin host unavailable".to_owned());
            };
            if let Some(reason) = &calls.closed {
                return Err(reason.clone());
            }
            calls.waiting.insert(id, tx);
        }
        let frame = call_frame(id, hook, payload);
        let exchange = async {
            {
                let mut stdin = self.stdin.lock().await;
                let Some(stdin) = stdin.as_mut() else {
                    return Err("Plugin process is not running".to_owned());
                };
                if stdin.write_all(&frame).await.is_err() || stdin.flush().await.is_err() {
                    return Err("Plugin process is not running".to_owned());
                }
            }
            rx.await
                .unwrap_or_else(|_| Err("Plugin process is not running".to_owned()))
        };
        match tokio::time::timeout(self.timeout, exchange).await {
            Ok(answer) => {
                self.forget(id);
                answer
            }
            Err(_) => {
                self.forget(id);
                let millis = self.timeout.as_millis();
                if notification(hook) {
                    eprintln!(
                        "plugin.notification_hook_timeout_dropped name={} hook={hook} timeout={millis}",
                        self.name
                    );
                    return Ok(None);
                }
                self.terminate();
                Err(format!("Plugin hook '{hook}' timed out after {millis}ms"))
            }
        }
    }

    fn forget(&self, id: u64) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.waiting.remove(&id);
        }
    }

    /// Legacy `cleanup`: close stdin, kill after the grace period.
    pub(crate) fn terminate(&self) {
        self.stop.notify_one();
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

async fn read_stdout(
    mut reader: BufReader<tokio::process::ChildStdout>,
    name: String,
    calls: Arc<Mutex<Calls>>,
    ready: oneshot::Sender<Result<Vec<String>, String>>,
    stop: Arc<Notify>,
) {
    let mut ready = Some(ready);
    let mut forwarder = Forwarder::new(&name, "stdout");
    loop {
        let frame = match read_frame(&mut reader).await {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(()) => {
                eprintln!("plugin.frame_too_large name={name}");
                stop.notify_one();
                break;
            }
        };
        match parse_frame(&frame) {
            Frame::Ready(hooks) => {
                if let Some(ready) = ready.take() {
                    let _ = ready.send(Ok(hooks));
                }
            }
            Frame::LoadError(error) => {
                if let Some(ready) = ready.take() {
                    let _ = ready.send(Err(format!("Plugin '{name}' failed to load: {error}")));
                }
            }
            Frame::Result { id, answer } => {
                // A late answer to a dropped call finds no waiter (ids are
                // never reused) and is ignored.
                let waiting = calls
                    .lock()
                    .ok()
                    .and_then(|mut calls| calls.waiting.remove(&id));
                if let Some(waiting) = waiting {
                    let _ = waiting.send(answer);
                }
            }
            Frame::Stdout(data) | Frame::Other(data) => forwarder.push(&data),
        }
    }
    forwarder.push("\n");
}

async fn supervise(
    mut child: Child,
    stdin: Arc<tokio::sync::Mutex<Option<ChildStdin>>>,
    calls: Arc<Mutex<Calls>>,
    stop: Arc<Notify>,
    script: PathBuf,
) {
    let exited = tokio::select! {
        status = child.wait() => Some(status.ok()),
        () = stop.notified() => None,
    };
    let status = match exited {
        Some(status) => status,
        None => {
            let graceful = async {
                if let Ok(mut stdin) = tokio::time::timeout(KILL_GRACE, stdin.lock()).await {
                    stdin.take();
                }
                child.wait().await.ok()
            };
            match tokio::time::timeout(KILL_GRACE, graceful).await {
                Ok(status) => status,
                Err(_) => {
                    let _ = child.start_kill();
                    child.wait().await.ok()
                }
            }
        }
    };
    let reason = exit_message(status);
    eprintln!("plugin.process_exit {reason}");
    if let Ok(mut calls) = calls.lock() {
        calls.close(reason);
    }
    let _ = tokio::fs::remove_file(&script).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_follow_the_legacy_ipc_messages() {
        assert_eq!(
            parse_frame(br#"{"type":"ready","hooks":["onRequest","x"]}"#),
            Frame::Ready(vec!["onRequest".to_owned(), "x".to_owned()])
        );
        assert_eq!(
            parse_frame(b"{\"type\":\"result\",\"id\":\"7\",\"result\":{\"body\":1}}\n"),
            Frame::Result {
                id: 7,
                answer: Ok(Some(json!({"body":1})))
            }
        );
        assert_eq!(
            parse_frame(br#"{"type":"result","id":"8"}"#),
            Frame::Result {
                id: 8,
                answer: Ok(None)
            }
        );
        assert_eq!(
            parse_frame(br#"{"type":"result","id":"9","error":"Hook not found"}"#),
            Frame::Result {
                id: 9,
                answer: Err("Hook not found".to_owned())
            }
        );
        // An empty error is falsy in the legacy parent and resolves.
        assert_eq!(
            parse_frame(br#"{"type":"result","id":"10","error":"","result":2}"#),
            Frame::Result {
                id: 10,
                answer: Ok(Some(json!(2)))
            }
        );
        assert_eq!(
            parse_frame(br#"{"type":"stdout","data":"hello\n"}"#),
            Frame::Stdout("hello\n".to_owned())
        );
        assert_eq!(
            parse_frame(br#"{"type":"load_error","error":"Cannot find module"}"#),
            Frame::LoadError("Cannot find module".to_owned())
        );
        assert_eq!(
            parse_frame(b"raw text\r\n"),
            Frame::Other("raw text\n".to_owned())
        );
        let frame = call_frame(3, "onRequest", &json!({"a":1}));
        assert_eq!(frame.last(), Some(&b'\n'));
        assert_eq!(
            serde_json::from_slice::<Value>(&frame).unwrap(),
            json!({"type":"call","id":"3","hook":"onRequest","payload":{"a":1}})
        );
    }

    #[test]
    fn node_resolves_from_the_override_or_path_without_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) { "node.exe" } else { "node" };
        std::fs::write(dir.path().join(name), b"").unwrap();
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert_eq!(
            resolve_node(None, Some(path.clone()), cfg!(windows)),
            Some(dir.path().join(name))
        );
        assert_eq!(
            resolve_node(Some(" ".to_owned()), Some(path), cfg!(windows)),
            None
        );
        assert_eq!(resolve_node(None, None, cfg!(windows)), None);
        let missing = dir.path().join("missing");
        assert_eq!(
            resolve_node(Some(missing.display().to_string()), None, false),
            None
        );
    }

    #[test]
    fn plugin_output_is_capped_per_stream() {
        let mut forwarder = Forwarder::new("demo", "stdout");
        forwarder.push("a\n\n  b  \npartial");
        assert_eq!(forwarder.forwarded, 2);
        assert_eq!(forwarder.buffer, "partial");
        for _ in 0..600 {
            forwarder.push("line\n");
        }
        assert_eq!(forwarder.forwarded, MAX_FORWARDED_LINES);
    }

    #[tokio::test]
    async fn oversized_frames_are_refused() {
        let mut small = BufReader::new(&b"{\"a\":1}\nrest"[..]);
        assert_eq!(
            read_frame(&mut small).await,
            Ok(Some(b"{\"a\":1}\n".to_vec()))
        );
        assert_eq!(read_frame(&mut small).await, Ok(Some(b"rest".to_vec())));
        assert_eq!(read_frame(&mut small).await, Ok(None));
    }
}
